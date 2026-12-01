use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

static EXPORT_SEQ: AtomicU64 = AtomicU64::new(0);

use crate::app::state::CompilerEngine;
use crate::cli::ConvertArgs;
use crate::compiler::log_parser::{Diagnostic, DiagnosticSeverity, parse_diagnostics};

/// Default build timeout guard (60 seconds) against runaway/infinite LaTeX macros.
pub const DEFAULT_BUILD_TIMEOUT_SECS: u64 = 60;

/// Default build directory relative to the root `.tex` file's parent directory.
pub const DEFAULT_BUILD_DIR: &str = ".build";

/// Input specification for an asynchronous `latexmk` compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    pub build_id: u64,
    pub root_tex: PathBuf,
    pub engine: CompilerEngine,
    pub build_dir_name: String,
    pub timeout_secs: u64,
}

impl BuildRequest {
    /// Creates a build request targeting `.build/` with the default 60s timeout.
    pub fn new(build_id: u64, root_tex: PathBuf, engine: CompilerEngine) -> Self {
        Self {
            build_id,
            root_tex,
            engine,
            build_dir_name: DEFAULT_BUILD_DIR.to_string(),
            timeout_secs: DEFAULT_BUILD_TIMEOUT_SECS,
        }
    }
}

/// Output summary produced by a completed `latexmk` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildResult {
    pub build_id: u64,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub pdf_path: Option<PathBuf>,
    pub synctex_path: Option<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    pub duration_ms: u64,
}

/// Domain errors returned by the headless compiler runner.
#[derive(Debug, Error)]
pub enum CompilerError {
    #[error("required compiler binary '{0}' was not found in PATH")]
    MissingBinary(String),
    #[error("invalid root LaTeX file '{0}'")]
    InvalidRootFile(PathBuf),
    #[error("build was cancelled")]
    Cancelled,
    #[error("build timed out after {0}s")]
    TimedOut(u64),
    #[error("failed to export PDF from '{src}' to '{dst}': {source}")]
    ExportFailed {
        src: PathBuf,
        dst: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("compiler I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Computes the working directory and exact `latexmk` argument vector for `request`.
pub fn build_latexmk_args(request: &BuildRequest) -> Result<(PathBuf, Vec<String>), CompilerError> {
    if !request.root_tex.is_file() {
        return Err(CompilerError::InvalidRootFile(request.root_tex.clone()));
    }

    let root_dir = request
        .root_tex
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let file_name = request
        .root_tex
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CompilerError::InvalidRootFile(request.root_tex.clone()))?;

    let args = vec![
        request.engine.latexmk_flag().to_string(),
        "-synctex=1".to_string(),
        "-interaction=nonstopmode".to_string(),
        "-file-line-error".to_string(),
        format!("-outdir={}", request.build_dir_name),
        file_name.to_string(),
    ];

    Ok((root_dir, args))
}

/// Runs `latexmk` asynchronously inside `.build/`, supporting cancellation and timeout guards.
pub async fn run_build(
    request: &BuildRequest,
    cancel: CancellationToken,
) -> Result<BuildResult, CompilerError> {
    let started = Instant::now();
    if cancel.is_cancelled() {
        return Err(CompilerError::Cancelled);
    }
    let (root_dir, args) = build_latexmk_args(request)?;

    let out_dir = if Path::new(&request.build_dir_name).is_absolute() {
        PathBuf::from(&request.build_dir_name)
    } else {
        root_dir.join(&request.build_dir_name)
    };
    tokio::fs::create_dir_all(&out_dir).await?;

    if cancel.is_cancelled() {
        return Err(CompilerError::Cancelled);
    }

    let mut cmd = Command::new("latexmk");
    configure_background_command(&mut cmd);
    cmd.args(&args)
        .current_dir(&root_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CompilerError::MissingBinary("latexmk".to_string()));
        }
        Err(err) => return Err(CompilerError::Io(err)),
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_task = tokio::spawn(async move { read_pipe(stdout_pipe).await });
    let stderr_task = tokio::spawn(async move { read_pipe(stderr_pipe).await });

    let timeout_duration = Duration::from_secs(request.timeout_secs.max(1));

    let status = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(CompilerError::Cancelled);
        }
        wait_res = tokio::time::timeout(timeout_duration, child.wait()) => {
            match wait_res {
                Ok(inner) => inner?,
                Err(_elapsed) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    return Err(CompilerError::TimedOut(request.timeout_secs));
                }
            }
        }
    };

    let stdout_text = stdout_task.await.unwrap_or_default();
    let stderr_text = stderr_task.await.unwrap_or_default();

    let stem = request
        .root_tex
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");

    let log_path = out_dir.join(format!("{stem}.log"));
    let log_text = tokio::fs::read_to_string(&log_path).await.ok();

    let diagnostics = parse_diagnostics(
        &stdout_text,
        &stderr_text,
        log_text.as_deref(),
        &root_dir,
        &request.root_tex,
    );

    let candidate_pdf = out_dir.join(format!("{stem}.pdf"));
    let pdf_path = tokio::fs::try_exists(&candidate_pdf)
        .await
        .ok()
        .filter(|&exists| exists)
        .map(|_| candidate_pdf);

    let candidate_synctex = out_dir.join(format!("{stem}.synctex.gz"));
    let synctex_path = tokio::fs::try_exists(&candidate_synctex)
        .await
        .ok()
        .filter(|&exists| exists)
        .map(|_| candidate_synctex);

    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(BuildResult {
        build_id: request.build_id,
        success: status.success(),
        exit_code: status.code(),
        pdf_path,
        synctex_path,
        diagnostics,
        duration_ms,
    })
}

/// Discovers bundled TeX Live and LSP toolchain directories relative to the TeXIDE install root
/// (`<install_dir>\bin\texide.exe` -> `<install_dir>\toolchain\texlive\bin\windows` and `<install_dir>\toolchain\bin`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn discover_bundled_toolchain_dirs(exe_path: &Path) -> Vec<PathBuf> {
    let Some(exe_parent) = exe_path.parent() else {
        return Vec::new();
    };
    let install_dir = if exe_parent
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
    {
        exe_parent.parent().unwrap_or(exe_parent)
    } else {
        exe_parent
    };

    let candidates = [
        install_dir
            .join("toolchain")
            .join("texlive")
            .join("bin")
            .join("windows"),
        install_dir.join("toolchain").join("bin"),
    ];
    candidates.into_iter().filter(|p| p.is_dir()).collect()
}

/// Prepends `prepend_dirs` ahead of any existing `PATH` entries using platform path separators.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn build_prepended_path(
    prepend_dirs: &[PathBuf],
    existing_path: Option<&std::ffi::OsStr>,
) -> Option<std::ffi::OsString> {
    if prepend_dirs.is_empty() {
        return None;
    }
    let mut combined: Vec<PathBuf> = prepend_dirs.to_vec();
    if let Some(sys_path) = existing_path {
        combined.extend(std::env::split_paths(sys_path).filter(|p| !p.as_os_str().is_empty()));
    }
    std::env::join_paths(combined).ok()
}

/// Applies Windows console suppression (`CREATE_NO_WINDOW`) and prepends any bundled TinyTeX /
/// `texlab` directories to child `PATH` while preserving existing system tools.
pub fn configure_background_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW (0x0800_0000) prevents flashing console windows during GUI builds/LSP.
        cmd.creation_flags(0x0800_0000);
        if let Ok(exe_path) = std::env::current_exe() {
            let bundled = discover_bundled_toolchain_dirs(&exe_path);
            if let Some(new_path) =
                build_prepended_path(&bundled, std::env::var_os("PATH").as_deref())
            {
                cmd.env("PATH", new_path);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

async fn read_pipe<R>(pipe: Option<R>) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    let Some(mut reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf).await;
    String::from_utf8_lossy(&buf).into_owned()
}

/// Atomically exports `source_pdf` to `destination_pdf` via a sibling temp file and rename.
///
/// Works safely across filesystems (e.g., `.build/` on `/home` exported to `/tmp` or external mounts)
/// and cleans up the staging temp file on any I/O error.
pub async fn export_pdf(source_pdf: &Path, destination_pdf: &Path) -> Result<(), CompilerError> {
    let mut src_file =
        tokio::fs::File::open(source_pdf)
            .await
            .map_err(|source| CompilerError::ExportFailed {
                src: source_pdf.to_path_buf(),
                dst: destination_pdf.to_path_buf(),
                source,
            })?;

    let dest_dir = destination_pdf
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    tokio::fs::create_dir_all(dest_dir)
        .await
        .map_err(|source| CompilerError::ExportFailed {
            src: source_pdf.to_path_buf(),
            dst: destination_pdf.to_path_buf(),
            source,
        })?;

    let seq = EXPORT_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".texide-export-{}-{seq}.tmp", std::process::id());
    let tmp_path = dest_dir.join(tmp_name);

    let write_res: std::io::Result<()> = async {
        let mut tmp_file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .await?;
        tokio::io::copy(&mut src_file, &mut tmp_file).await?;
        tmp_file.flush().await?;
        tmp_file.sync_all().await?;
        drop(tmp_file);
        tokio::fs::rename(&tmp_path, destination_pdf).await?;
        Ok(())
    }
    .await;

    if let Err(source) = write_res {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(CompilerError::ExportFailed {
            src: source_pdf.to_path_buf(),
            dst: destination_pdf.to_path_buf(),
            source,
        });
    }

    Ok(())
}

struct TempConvertDirGuard {
    path: PathBuf,
}

impl TempConvertDirGuard {
    fn new() -> Result<Self, std::io::Error> {
        let seq = EXPORT_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "texide-convert-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempConvertDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Runs the purely headless `texide convert` pipeline without touching GTK4 or display servers.
///
/// When `args.keep_build` is `false`, intermediates are isolated in a unique temporary directory
/// under `std::env::temp_dir()` so any existing `.build/` folder in the user's project is never
/// touched or deleted.
pub async fn run_headless_convert(args: &ConvertArgs) -> std::process::ExitCode {
    use std::process::ExitCode;

    if !args.input.is_file() {
        eprintln!(
            "error: input LaTeX file '{}' does not exist or is not a file",
            args.input.display()
        );
        return ExitCode::from(2);
    }

    let abs_input = match std::fs::canonicalize(&args.input) {
        Ok(p) => p,
        Err(_) => match std::env::current_dir() {
            Ok(cwd) => cwd.join(&args.input),
            Err(err) => {
                eprintln!("error: cannot resolve working directory: {err}");
                return ExitCode::from(2);
            }
        },
    };

    let stem = abs_input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let input_dir = abs_input
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let destination_pdf = match &args.output {
        Some(out) if out.is_absolute() => out.clone(),
        Some(out) => match std::env::current_dir() {
            Ok(cwd) => cwd.join(out),
            Err(_) => out.clone(),
        },
        None => input_dir.join(format!("{stem}.pdf")),
    };

    let mut _temp_guard: Option<TempConvertDirGuard> = None;
    let build_dir_name = if args.keep_build {
        DEFAULT_BUILD_DIR.to_string()
    } else {
        match TempConvertDirGuard::new() {
            Ok(guard) => {
                let dir_str = guard.path.to_string_lossy().into_owned();
                _temp_guard = Some(guard);
                dir_str
            }
            Err(err) => {
                eprintln!("error: failed to create temporary build directory: {err}");
                return ExitCode::from(1);
            }
        }
    };

    let request = BuildRequest {
        build_id: 1,
        root_tex: abs_input,
        engine: args.engine,
        build_dir_name,
        timeout_secs: DEFAULT_BUILD_TIMEOUT_SECS,
    };

    match run_build(&request, CancellationToken::new()).await {
        Ok(result) if result.success => {
            let Some(staged_pdf) = result.pdf_path else {
                eprintln!("error: compilation succeeded but produced no PDF artifact");
                return ExitCode::from(1);
            };
            if let Err(err) = export_pdf(&staged_pdf, &destination_pdf).await {
                eprintln!("error: {err}");
                return ExitCode::from(1);
            }
            println!("{}", destination_pdf.display());
            ExitCode::SUCCESS
        }
        Ok(result) => {
            if result.diagnostics.is_empty() {
                eprintln!(
                    "error: latexmk failed with exit code {:?}",
                    result.exit_code
                );
            } else {
                for diag in &result.diagnostics {
                    let level = match diag.severity {
                        DiagnosticSeverity::Error => "ERROR",
                        DiagnosticSeverity::Warning => "WARNING",
                        DiagnosticSeverity::Info => "INFO",
                    };
                    eprintln!(
                        "{}:{}: [{level}] {}",
                        diag.file.display(),
                        diag.line,
                        diag.message
                    );
                }
            }
            ExitCode::from(1)
        }
        Err(CompilerError::MissingBinary(bin)) => {
            eprintln!("error: required compiler binary '{bin}' was not found in PATH");
            ExitCode::from(2)
        }
        Err(CompilerError::InvalidRootFile(path)) => {
            eprintln!("error: invalid input file '{}'", path.display());
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let unique = format!(
                "texide_test_{prefix}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn builds_expected_latexmk_args_for_each_engine() {
        let temp = TempDirGuard::new("args");
        let tex_path = temp.path.join("paper.tex");
        std::fs::write(&tex_path, "\\documentclass{article}").expect("write fixture");

        for (engine, flag) in [
            (CompilerEngine::PdfLatex, "-pdf"),
            (CompilerEngine::XeLatex, "-xelatex"),
            (CompilerEngine::LuaLatex, "-lualatex"),
        ] {
            let req = BuildRequest::new(1, tex_path.clone(), engine);
            let (dir, args) = build_latexmk_args(&req).expect("build args");
            assert_eq!(dir, temp.path);
            assert_eq!(
                args,
                vec![
                    flag,
                    "-synctex=1",
                    "-interaction=nonstopmode",
                    "-file-line-error",
                    "-outdir=.build",
                    "paper.tex"
                ]
            );
        }
    }

    #[tokio::test]
    async fn rejects_missing_root_file() {
        let req = BuildRequest::new(
            1,
            PathBuf::from("/nonexistent_texide_path/missing.tex"),
            CompilerEngine::PdfLatex,
        );
        let res = run_build(&req, CancellationToken::new()).await;
        assert!(matches!(res, Err(CompilerError::InvalidRootFile(_))));
    }

    #[tokio::test]
    async fn cancels_build_when_token_is_cancelled() {
        let temp = TempDirGuard::new("cancel");
        let tex_path = temp.path.join("main.tex");
        std::fs::write(
            &tex_path,
            "\\documentclass{article}\n\\begin{document}\nHello TeXIDE\n\\end{document}\n",
        )
        .expect("write fixture");

        let req = BuildRequest::new(7, tex_path, CompilerEngine::PdfLatex);
        let token = CancellationToken::new();
        token.cancel();

        let res = run_build(&req, token).await;
        assert!(matches!(res, Err(CompilerError::Cancelled)));
    }

    #[tokio::test]
    async fn compiles_minimal_tex_into_isolated_build_dir_when_latexmk_present() {
        let has_latexmk = std::process::Command::new("which")
            .arg("latexmk")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !has_latexmk {
            return;
        }

        let temp = TempDirGuard::new("compile");
        let tex_path = temp.path.join("hello.tex");
        std::fs::write(
            &tex_path,
            "\\documentclass{article}\n\\begin{document}\nHello TeXIDE.\n\\end{document}\n",
        )
        .expect("write minimal tex");

        let req = BuildRequest::new(42, tex_path, CompilerEngine::PdfLatex);
        let result = run_build(&req, CancellationToken::new())
            .await
            .expect("latexmk run");

        assert!(result.success);
        assert_eq!(result.build_id, 42);
        let pdf = result.pdf_path.expect("pdf generated in .build");
        assert!(pdf.starts_with(temp.path.join(".build")));
        assert!(pdf.is_file());
        // Source directory remains clean (no .aux or .log outside .build/).
        assert!(!temp.path.join("hello.aux").exists());
        assert!(!temp.path.join("hello.log").exists());
    }

    #[tokio::test]
    async fn enforces_build_timeout_on_infinite_tex_loop() {
        let has_latexmk = std::process::Command::new("which")
            .arg("latexmk")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !has_latexmk {
            return;
        }

        let temp = TempDirGuard::new("timeout");
        let tex_path = temp.path.join("infinite.tex");
        std::fs::write(
            &tex_path,
            "\\documentclass{article}\n\\begin{document}\n\\newcount\\n\\loop\\ifnum\\n<1\\repeat\n\\end{document}\n",
        )
        .expect("write infinite loop fixture");

        let mut req = BuildRequest::new(99, tex_path, CompilerEngine::PdfLatex);
        req.timeout_secs = 1;

        let res = run_build(&req, CancellationToken::new()).await;
        assert!(matches!(res, Err(CompilerError::TimedOut(1))));
    }

    #[tokio::test]
    async fn export_pdf_atomically_creates_dirs_overwrites_and_leaves_no_tmp_files() {
        let temp = TempDirGuard::new("export");
        let src_pdf = temp.path.join(".build").join("paper.pdf");
        std::fs::create_dir_all(src_pdf.parent().expect("parent")).expect("mkdir .build");
        std::fs::write(&src_pdf, b"%PDF-1.5\nnew-content").expect("write source pdf");

        let dest_dir = temp.path.join("nested").join("out");
        let dest_pdf = dest_dir.join("Custom_Title.pdf");
        std::fs::create_dir_all(&dest_dir).expect("mkdir dest");
        std::fs::write(&dest_pdf, b"stale-pdf").expect("write stale pdf");

        export_pdf(&src_pdf, &dest_pdf)
            .await
            .expect("atomic export");

        assert_eq!(
            std::fs::read(&dest_pdf).expect("read exported pdf"),
            b"%PDF-1.5\nnew-content"
        );

        let leftovers: Vec<_> = std::fs::read_dir(&dest_dir)
            .expect("read dest dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[tokio::test]
    async fn export_pdf_returns_error_for_missing_source_without_creating_dest() {
        let temp = TempDirGuard::new("export_missing");
        let missing = temp.path.join("missing.pdf");
        let dest_pdf = temp.path.join("out").join("doc.pdf");

        let res = export_pdf(&missing, &dest_pdf).await;
        assert!(matches!(res, Err(CompilerError::ExportFailed { .. })));
        assert!(!dest_pdf.exists());
    }

    #[test]
    fn discovers_bundled_toolchain_dirs_and_prepends_to_path() {
        let temp = TempDirGuard::new("toolchain");
        let bin_dir = temp.path.join("bin");
        let exe_path = bin_dir.join("texide.exe");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::write(&exe_path, b"").expect("touch exe");

        // No bundled dirs initially -> empty discovery and unchanged PATH.
        assert!(discover_bundled_toolchain_dirs(&exe_path).is_empty());
        assert!(build_prepended_path(&[], Some(std::ffi::OsStr::new("/usr/bin"))).is_none());

        let texlive_bin = temp
            .path
            .join("toolchain")
            .join("texlive")
            .join("bin")
            .join("windows");
        let tools_bin = temp.path.join("toolchain").join("bin");
        std::fs::create_dir_all(&texlive_bin).expect("mkdir texlive bin");
        std::fs::create_dir_all(&tools_bin).expect("mkdir tools bin");

        let found = discover_bundled_toolchain_dirs(&exe_path);
        assert_eq!(found, vec![texlive_bin.clone(), tools_bin.clone()]);

        let sys_dirs = [temp.path.join("sys1"), temp.path.join("sys2")];
        let sys_path = std::env::join_paths(&sys_dirs).expect("join sys paths");
        let combined = build_prepended_path(&found, Some(&sys_path)).expect("prepend paths");
        let split: Vec<PathBuf> = std::env::split_paths(&combined).collect();
        assert_eq!(
            split,
            vec![
                texlive_bin,
                tools_bin,
                sys_dirs[0].clone(),
                sys_dirs[1].clone()
            ]
        );
    }
}
