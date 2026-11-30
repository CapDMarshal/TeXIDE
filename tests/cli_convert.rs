use std::path::PathBuf;
use std::process::{Command, Stdio};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let unique = format!(
            "texide_int_{prefix}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).expect("create temp integration dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn has_latexmk() -> bool {
    Command::new("which")
        .arg("latexmk")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn headless_convert_succeeds_without_display_and_preserves_existing_build_dir() {
    if !has_latexmk() {
        return;
    }

    let temp = TempDirGuard::new("convert_ok");
    let tex_path = temp.path.join("paper.tex");
    std::fs::write(
        &tex_path,
        "\\documentclass{article}\n\\begin{document}\nHeadless TeXIDE test.\n\\end{document}\n",
    )
    .expect("write valid tex");

    // Pre-existing .build/ marker must survive `--keep-build=false` untouched.
    let existing_build = temp.path.join(".build");
    std::fs::create_dir_all(&existing_build).expect("mkdir .build");
    let marker = existing_build.join("keep_me.txt");
    std::fs::write(&marker, "user-staged").expect("write marker");

    let out_pdf = temp.path.join("dist").join("final_paper.pdf");

    let output = Command::new(env!("CARGO_BIN_EXE_texide"))
        .arg("convert")
        .arg(&tex_path)
        .arg("--engine")
        .arg("pdflatex")
        .arg("-o")
        .arg(&out_pdf)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("execute texide convert");

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}; stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let pdf_bytes = std::fs::read(&out_pdf).expect("read exported pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-"));

    // Source directory must remain free of intermediate LaTeX artifacts.
    assert!(!temp.path.join("paper.aux").exists());
    assert!(!temp.path.join("paper.log").exists());
    assert!(!temp.path.join("paper.synctex.gz").exists());

    // Pre-existing .build/ directory was not touched or deleted.
    assert!(marker.is_file());
    assert_eq!(
        std::fs::read_to_string(&marker).expect("read marker"),
        "user-staged"
    );
}

#[test]
fn headless_convert_exits_nonzero_with_diagnostics_on_broken_tex() {
    if !has_latexmk() {
        return;
    }

    let temp = TempDirGuard::new("convert_err");
    let broken_tex = temp.path.join("broken.tex");
    std::fs::write(
        &broken_tex,
        "\\documentclass{article}\n\\begin{document}\n\\nonexistentcommandxyz\n\\end{document}\n",
    )
    .expect("write broken tex");

    let out_pdf = temp.path.join("broken_out.pdf");

    let output = Command::new(env!("CARGO_BIN_EXE_texide"))
        .arg("convert")
        .arg(&broken_tex)
        .arg("-o")
        .arg(&out_pdf)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("execute texide convert on broken tex");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[ERROR]") || stderr.contains("Undefined control sequence"),
        "expected formatted error diagnostic on stderr, got: {stderr}"
    );
    assert!(!out_pdf.exists());
}

#[test]
fn headless_convert_exits_2_for_missing_input_file() {
    let output = Command::new(env!("CARGO_BIN_EXE_texide"))
        .arg("convert")
        .arg("/nonexistent_texide_cli/missing.tex")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("execute texide convert on missing file");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("does not exist"));
}
