use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use thiserror::Error;
use tokio::process::Command;

/// Request payload for SyncTeX forward synchronization (source line -> PDF box).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTexForwardRequest {
    pub pdf_path: PathBuf,
    pub project_root: PathBuf,
    pub source_file: PathBuf,
    pub line: u32,
    pub column: u32,
}

/// Highlight box in PDF page coordinates (72 dpi points, top-left origin).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncTexForwardBox {
    pub page: usize, // 1-based page number
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Parsed result of `synctex view`.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncTexForwardResult {
    pub primary: SyncTexForwardBox,
    pub boxes: Vec<SyncTexForwardBox>,
}

/// Request payload for SyncTeX inverse synchronization (PDF point -> source file/line).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncTexInverseRequest {
    pub pdf_path: PathBuf,
    pub project_root: PathBuf,
    pub page: usize, // 1-based page number
    pub x: f64,
    pub y: f64,
}

/// Resolved source target returned by `synctex edit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTexTarget {
    pub file: PathBuf,
    pub line: u32,
    pub column: u32,
}

/// Errors raised during SyncTeX forward or inverse synchronization.
#[derive(Debug, Error)]
pub enum SyncTexError {
    #[error("required 'synctex' binary was not found in PATH")]
    MissingBinary,
    #[error("missing PDF or .synctex.gz archive for '{0}' (compile with SyncTeX first)")]
    MissingSyncTexArchive(PathBuf),
    #[error("no SyncTeX match found for this location")]
    NoMatch,
    #[error("failed to parse SyncTeX output: {0}")]
    ParseError(String),
    #[error("SyncTeX I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Runs `synctex view` asynchronously with `.kill_on_drop(true)`.
///
/// Tries relative path to `project_root` first (matching how `latexmk` records TeX inputs),
/// falling back to the full `source_file` path if needed.
pub async fn forward_search(
    request: &SyncTexForwardRequest,
) -> Result<SyncTexForwardResult, SyncTexError> {
    verify_synctex_archive(&request.pdf_path)?;

    let mut candidates = Vec::new();
    if let Ok(rel) = request.source_file.strip_prefix(&request.project_root) {
        candidates.push(rel.to_path_buf());
    }
    candidates.push(request.source_file.clone());

    for candidate in candidates {
        let input_arg = format!(
            "{}:{}:{}",
            request.line.max(1),
            request.column,
            candidate.to_string_lossy()
        );

        let stdout = run_synctex_command(
            &request.project_root,
            &[
                "view",
                "-i",
                &input_arg,
                "-o",
                &request.pdf_path.to_string_lossy(),
            ],
        )
        .await?;

        if let Ok(parsed) = parse_forward_output(&stdout) {
            return Ok(parsed);
        }
    }

    Err(SyncTexError::NoMatch)
}

/// Runs `synctex edit` asynchronously with `.kill_on_drop(true)`.
pub async fn inverse_search(
    request: &SyncTexInverseRequest,
) -> Result<SyncTexTarget, SyncTexError> {
    verify_synctex_archive(&request.pdf_path)?;

    let output_arg = format!(
        "{}:{:.3}:{:.3}:{}",
        request.page.max(1),
        request.x.max(0.0),
        request.y.max(0.0),
        request.pdf_path.to_string_lossy()
    );

    let stdout = run_synctex_command(&request.project_root, &["edit", "-o", &output_arg]).await?;

    parse_inverse_output(&stdout, &request.project_root)
}

fn verify_synctex_archive(pdf_path: &Path) -> Result<(), SyncTexError> {
    if !pdf_path.is_file() {
        return Err(SyncTexError::MissingSyncTexArchive(pdf_path.to_path_buf()));
    }
    let gz_path = pdf_path.with_extension("synctex.gz");
    let raw_path = pdf_path.with_extension("synctex");
    if !gz_path.is_file() && !raw_path.is_file() {
        return Err(SyncTexError::MissingSyncTexArchive(pdf_path.to_path_buf()));
    }
    Ok(())
}

async fn run_synctex_command(cwd: &Path, args: &[&str]) -> Result<String, SyncTexError> {
    let mut cmd = Command::new("synctex");
    crate::compiler::runner::configure_background_command(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if cwd.is_dir() {
        cmd.current_dir(cwd);
    }

    let output = match cmd.output().await {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SyncTexError::MissingBinary);
        }
        Err(err) => return Err(SyncTexError::Io(err)),
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.to_ascii_lowercase().contains("no synctex") {
            return Err(SyncTexError::NoMatch);
        }
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Parses stdout from `synctex view` into bounding boxes in PDF page points.
pub fn parse_forward_output(stdout: &str) -> Result<SyncTexForwardResult, SyncTexError> {
    #[derive(Default)]
    struct RecordBuilder {
        page: Option<usize>,
        x: Option<f64>,
        y: Option<f64>,
        h: Option<f64>,
        v: Option<f64>,
        w: Option<f64>,
        height: Option<f64>,
    }

    impl RecordBuilder {
        fn finish(self) -> Option<SyncTexForwardBox> {
            let page = self.page?;
            let box_w = self.w.unwrap_or(0.0).max(0.0);
            let box_h = self.height.unwrap_or(0.0).max(0.0);

            // SyncTeX reports box origin (h, v) with H counted bottom-to-top from v.
            let (bx, by, bw, bh) = if let (Some(h), Some(v)) = (self.h, self.v)
                && box_w > 0.0
                && box_h > 0.0
            {
                (h, (v - box_h).max(0.0), box_w, box_h)
            } else {
                let px = self.x.or(self.h)?;
                let py = self.y.or(self.v)?;
                (px, (py - 12.0).max(0.0), box_w.max(180.0), box_h.max(16.0))
            };

            Some(SyncTexForwardBox {
                page,
                x: bx,
                y: by,
                width: bw,
                height: bh,
            })
        }
    }

    let mut in_result = false;
    let mut current = RecordBuilder::default();
    let mut boxes = Vec::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line == "SyncTeX result begin" {
            in_result = true;
            current = RecordBuilder::default();
            continue;
        }
        if line == "SyncTeX result end" {
            if let Some(b) = current.finish() {
                boxes.push(b);
            }
            current = RecordBuilder::default();
            in_result = false;
            continue;
        }
        if !in_result {
            continue;
        }

        if let Some(val) = line.strip_prefix("Page:") {
            // A single SyncTeX block may list multiple records starting with `Page:`.
            if current.page.is_some()
                && let Some(b) = std::mem::take(&mut current).finish()
            {
                boxes.push(b);
            }
            current.page = val.trim().parse::<usize>().ok();
        } else if let Some(val) = line.strip_prefix("x:") {
            current.x = val.trim().parse::<f64>().ok();
        } else if let Some(val) = line.strip_prefix("y:") {
            current.y = val.trim().parse::<f64>().ok();
        } else if let Some(val) = line.strip_prefix("h:") {
            current.h = val.trim().parse::<f64>().ok();
        } else if let Some(val) = line.strip_prefix("v:") {
            current.v = val.trim().parse::<f64>().ok();
        } else if let Some(val) = line.strip_prefix("W:") {
            current.w = val.trim().parse::<f64>().ok();
        } else if let Some(val) = line.strip_prefix("H:") {
            current.height = val.trim().parse::<f64>().ok();
        }
    }

    let Some(primary) = boxes.first().cloned() else {
        return Err(SyncTexError::NoMatch);
    };

    Ok(SyncTexForwardResult { primary, boxes })
}

/// Parses stdout from `synctex edit` and resolves the source file path against `project_root`.
pub fn parse_inverse_output(
    stdout: &str,
    project_root: &Path,
) -> Result<SyncTexTarget, SyncTexError> {
    let mut in_result = false;
    let mut input_raw: Option<String> = None;
    let mut line_num: Option<u32> = None;
    let mut column_num: u32 = 0;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line == "SyncTeX result begin" {
            in_result = true;
            continue;
        }
        if line == "SyncTeX result end" {
            break;
        }
        if !in_result {
            continue;
        }

        if let Some(val) = line.strip_prefix("Input:") {
            if input_raw.is_none() {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    input_raw = Some(trimmed.to_string());
                }
            }
        } else if let Some(val) = line.strip_prefix("Line:") {
            if line_num.is_none() {
                line_num = val.trim().parse::<u32>().ok();
            }
        } else if let Some(val) = line.strip_prefix("Column:")
            && let Ok(parsed_col) = val.trim().parse::<i32>()
        {
            column_num = u32::try_from(parsed_col.max(0)).unwrap_or(0);
        }
    }

    let Some(raw_input) = input_raw else {
        return Err(SyncTexError::NoMatch);
    };
    let Some(line) = line_num else {
        return Err(SyncTexError::ParseError(
            "missing Line: field in synctex edit output".to_string(),
        ));
    };

    let resolved = resolve_synctex_input_path(&raw_input, project_root);

    Ok(SyncTexTarget {
        file: resolved,
        line: line.max(1),
        column: column_num,
    })
}

fn resolve_synctex_input_path(raw: &str, project_root: &Path) -> PathBuf {
    let normalized_raw = if cfg!(windows) {
        raw.to_string()
    } else {
        raw.replace('\\', "/")
    };
    let candidate = Path::new(&normalized_raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        project_root.join(candidate)
    };
    normalize_lexical_path(&joined)
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component);
                }
            }
            other => normalized.push(other),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synctex_view_stdout_with_multiple_boxes() {
        let sample = "\
This is SyncTeX command line utility, version 1.5
SyncTeX result begin
Output:/home/user/laporan-pp-latex (Copy)/.build/main.pdf
Page:4
x:148.712
y:230.100
h:134.000
v:234.000
W:345.500
H:12.000
Page:4
x:148.712
y:244.000
h:134.000
v:248.000
W:290.000
H:12.000
before:
offset:0
middle:
after:
SyncTeX result end
";

        let parsed = parse_forward_output(sample).expect("parse forward output");
        assert_eq!(parsed.boxes.len(), 2);
        assert_eq!(parsed.primary.page, 4);
        assert!((parsed.primary.x - 134.0).abs() < 1e-6);
        assert!((parsed.primary.y - 222.0).abs() < 1e-6);
        assert!((parsed.primary.width - 345.5).abs() < 1e-6);
        assert!((parsed.primary.height - 12.0).abs() < 1e-6);
    }

    #[test]
    fn parses_synctex_edit_stdout_with_spaces_parentheses_and_relative_paths() {
        let root = Path::new("/home/marshal/Projects/laporan-pp-latex (Copy)");
        let sample = "\
SyncTeX result begin
Output:/home/marshal/Projects/laporan-pp-latex (Copy)/.build/main.pdf
Input:./chapters/../chapters/BAB 1 (Pendahuluan).tex
Line:88
Column:-1
Offset:0
Context:
SyncTeX result end
";

        let target = parse_inverse_output(sample, root).expect("parse inverse output");
        assert_eq!(
            target.file,
            PathBuf::from(
                "/home/marshal/Projects/laporan-pp-latex (Copy)/chapters/BAB 1 (Pendahuluan).tex"
            )
        );
        assert_eq!(target.line, 88);
        assert_eq!(target.column, 0);
    }

    #[test]
    fn normalizes_windows_backslash_subpaths_in_synctex_edit() {
        let root = Path::new("/tmp/report");
        let sample = "\
SyncTeX result begin
Input:.\\chapters\\bab1.tex
Line:19
Column:4
SyncTeX result end
";
        let target = parse_inverse_output(sample, root).expect("parse backslash path");
        assert_eq!(target.file, PathBuf::from("/tmp/report/chapters/bab1.tex"));
        assert_eq!(target.line, 19);
        assert_eq!(target.column, 4);
    }

    #[test]
    fn handles_empty_synctex_no_match_cleanly() {
        let empty = "SyncTeX result begin\nSyncTeX result end\n";
        assert!(matches!(
            parse_forward_output(empty),
            Err(SyncTexError::NoMatch)
        ));
        assert!(matches!(
            parse_inverse_output(empty, Path::new("/tmp")),
            Err(SyncTexError::NoMatch)
        ));
    }

    #[tokio::test]
    async fn forward_search_errors_when_synctex_archive_missing() {
        let req = SyncTexForwardRequest {
            pdf_path: PathBuf::from("/nonexistent_texide_synctex/main.pdf"),
            project_root: PathBuf::from("/nonexistent_texide_synctex"),
            source_file: PathBuf::from("/nonexistent_texide_synctex/main.tex"),
            line: 10,
            column: 1,
        };
        let res = forward_search(&req).await;
        assert!(matches!(res, Err(SyncTexError::MissingSyncTexArchive(_))));
    }

    #[tokio::test]
    async fn round_trips_forward_and_inverse_synctex_in_path_with_spaces() {
        let has_latexmk = std::process::Command::new("which")
            .arg("latexmk")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let has_synctex = std::process::Command::new("which")
            .arg("synctex")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !has_latexmk || !has_synctex {
            return;
        }

        let unique = format!(
            "texide synctex (Copy) {}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let chap_dir = dir.join("chapters");
        std::fs::create_dir_all(&chap_dir).expect("mkdir chapters");

        let main_tex = dir.join("main.tex");
        let sub_tex = chap_dir.join("intro.tex");
        std::fs::write(
            &main_tex,
            "\\documentclass{article}\n\\begin{document}\n\\input{chapters/intro.tex}\n\\end{document}\n",
        )
        .expect("write main.tex");
        std::fs::write(&sub_tex, "Hello SyncTeX World from subfile.\n").expect("write intro.tex");

        let req = crate::compiler::runner::BuildRequest::new(
            1,
            main_tex.clone(),
            crate::app::state::CompilerEngine::PdfLatex,
        );
        let build_res =
            crate::compiler::runner::run_build(&req, tokio_util::sync::CancellationToken::new())
                .await
                .expect("build succeeds");

        let pdf_path = build_res.pdf_path.expect("pdf built");
        assert!(build_res.synctex_path.is_some());

        let fwd = forward_search(&SyncTexForwardRequest {
            pdf_path: pdf_path.clone(),
            project_root: dir.clone(),
            source_file: sub_tex.clone(),
            line: 1,
            column: 1,
        })
        .await
        .expect("forward search finds subfile line");

        assert_eq!(fwd.primary.page, 1);

        let inv = inverse_search(&SyncTexInverseRequest {
            pdf_path,
            project_root: dir.clone(),
            page: fwd.primary.page,
            x: fwd.primary.x + 2.0,
            y: fwd.primary.y + (fwd.primary.height * 0.5),
        })
        .await
        .expect("inverse search resolves subfile");

        assert_eq!(inv.file, sub_tex);
        assert_eq!(inv.line, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
