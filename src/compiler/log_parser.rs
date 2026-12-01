use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// Severity level for a parsed compiler diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

/// Structured LaTeX compiler diagnostic mapped to a source file and 1-based line number.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    pub file: PathBuf,
    pub line: u32,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

static FILE_LINE_ERROR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(.+?):(\d+):\s+(.+)$").ok());

static LATEX_LINE_NUM_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^l\.(\d+)").ok());

static WARNING_LINE_NUM_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"on input line (\d+)").ok());

/// Parses `latexmk` stdout/stderr and optional `.log` output into deduplicated diagnostics.
pub fn parse_diagnostics(
    stdout: &str,
    stderr: &str,
    log_text: Option<&str>,
    root_dir: &Path,
    default_root_file: &Path,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut seen: HashSet<Diagnostic> = HashSet::new();

    let mut push_unique = |diag: Diagnostic| {
        if seen.insert(diag.clone()) {
            diagnostics.push(diag);
        }
    };

    // Pass 1: parse `-file-line-error` entries from stdout/stderr first (usually highest signal).
    for stream in [stdout, stderr] {
        for diag in parse_file_line_errors(stream, root_dir) {
            push_unique(diag);
        }
    }

    // Pass 2: parse `.log` (or stdout fallback) for `! ...` / `l.<line>` and warnings with file stack.
    let primary_log = log_text.unwrap_or(stdout);
    for diag in parse_log_stream(primary_log, root_dir, default_root_file) {
        push_unique(diag);
    }

    // Also inspect stdout/stderr warnings if `.log` was absent or incomplete.
    if log_text.is_some() {
        for stream in [stdout, stderr] {
            for diag in parse_log_stream(stream, root_dir, default_root_file) {
                push_unique(diag);
            }
        }
    }

    diagnostics.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.line.cmp(&b.line))
    });
    diagnostics
}

fn parse_file_line_errors(text: &str, root_dir: &Path) -> Vec<Diagnostic> {
    let Some(re) = FILE_LINE_ERROR_RE.as_ref() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line_trimmed = raw_line.trim_end();
        let Some(caps) = re.captures(line_trimmed) else {
            continue;
        };
        let raw_file = caps[1].trim();
        // Skip non-file prefixes such as `Latexmk:` or timestamps.
        if raw_file.is_empty()
            || raw_file.starts_with("Latexmk")
            || raw_file.starts_with("Rc files")
            || raw_file.contains("://")
        {
            continue;
        }
        if !looks_like_tex_path(raw_file) {
            continue;
        }
        let Ok(line_num) = caps[2].parse::<u32>() else {
            continue;
        };
        let msg = caps[3].trim();
        let severity = if msg.to_ascii_lowercase().contains("warning") {
            DiagnosticSeverity::Warning
        } else {
            DiagnosticSeverity::Error
        };
        out.push(Diagnostic {
            file: resolve_path(raw_file, root_dir),
            line: line_num,
            severity,
            message: msg.to_string(),
        });
    }
    out
}

fn parse_log_stream(text: &str, root_dir: &Path, default_root_file: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut file_stack: Vec<PathBuf> = vec![default_root_file.to_path_buf()];
    let mut pending_bang_error: Option<(PathBuf, String)> = None;

    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0;

    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim();

        // Update file stack from parenthesized TeX file tokens on lines that don't start with `!`.
        if !trimmed.starts_with('!') {
            update_file_stack(trimmed, root_dir, &mut file_stack);
        }

        let current_file = file_stack
            .last()
            .cloned()
            .unwrap_or_else(|| default_root_file.to_path_buf());

        // Also capture `-file-line-error` entries if present inside `.log`.
        if let Some(re) = FILE_LINE_ERROR_RE.as_ref()
            && let Some(caps) = re.captures(trimmed)
        {
            let raw_file = caps[1].trim();
            if looks_like_tex_path(raw_file)
                && let Ok(line_num) = caps[2].parse::<u32>()
            {
                let msg = caps[3].trim();
                let severity = if msg.to_ascii_lowercase().contains("warning") {
                    DiagnosticSeverity::Warning
                } else {
                    DiagnosticSeverity::Error
                };
                out.push(Diagnostic {
                    file: resolve_path(raw_file, root_dir),
                    line: line_num,
                    severity,
                    message: msg.to_string(),
                });
                pending_bang_error = None;
                idx += 1;
                continue;
            }
        }

        // Traditional TeX error starting with `! `.
        if let Some(err_body) = trimmed.strip_prefix("! ") {
            // Flush any previous `!` block that lacked an `l.<num>` line.
            if let Some((prev_file, prev_msg)) = pending_bang_error.take() {
                out.push(Diagnostic {
                    file: prev_file,
                    line: 0,
                    severity: DiagnosticSeverity::Error,
                    message: prev_msg,
                });
            }
            pending_bang_error = Some((current_file, err_body.trim().to_string()));
            idx += 1;
            continue;
        }

        // Line indicator `l.42 ...` completing a pending `!` error.
        if let Some(line_re) = LATEX_LINE_NUM_RE.as_ref()
            && let Some(caps) = line_re.captures(trimmed)
            && let Ok(line_num) = caps[1].parse::<u32>()
            && let Some((err_file, err_msg)) = pending_bang_error.take()
        {
            out.push(Diagnostic {
                file: err_file,
                line: line_num,
                severity: DiagnosticSeverity::Error,
                message: err_msg,
            });
            idx += 1;
            continue;
        }

        // LaTeX / Package / Class warnings (which may wrap onto indented continuation lines).
        if is_warning_start(trimmed) {
            let mut full_msg = trimmed.to_string();
            let mut lookahead = idx + 1;
            while lookahead < lines.len() {
                let next_line = lines[lookahead];
                let next_trimmed = next_line.trim();
                if next_trimmed.is_empty()
                    || next_trimmed.starts_with('!')
                    || is_warning_start(next_trimmed)
                    || next_trimmed.starts_with("Overfull ")
                    || next_trimmed.starts_with("Underfull ")
                {
                    break;
                }
                if next_line.starts_with(' ') || next_line.starts_with('\t') {
                    full_msg.push(' ');
                    full_msg.push_str(next_trimmed);
                    lookahead += 1;
                } else {
                    break;
                }
            }

            let line_num = WARNING_LINE_NUM_RE
                .as_ref()
                .and_then(|re| re.captures(&full_msg))
                .and_then(|caps| caps[1].parse::<u32>().ok())
                .unwrap_or(0);

            out.push(Diagnostic {
                file: current_file,
                line: line_num,
                severity: DiagnosticSeverity::Warning,
                message: full_msg,
            });
            idx = lookahead;
            continue;
        }

        idx += 1;
    }

    if let Some((prev_file, prev_msg)) = pending_bang_error {
        out.push(Diagnostic {
            file: prev_file,
            line: 0,
            severity: DiagnosticSeverity::Error,
            message: prev_msg,
        });
    }

    out
}

fn is_warning_start(line: &str) -> bool {
    line.starts_with("LaTeX Warning:")
        || (line.starts_with("Package ") && line.contains(" Warning:"))
        || (line.starts_with("Class ") && line.contains(" Warning:"))
}

fn looks_like_tex_path(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.ends_with(".tex")
        || lower.ends_with(".bib")
        || lower.ends_with(".cls")
        || lower.ends_with(".sty")
        || raw.starts_with("./")
        || raw.starts_with(".\\")
        || raw.starts_with('/')
        || is_windows_drive_path(raw)
}

fn is_windows_drive_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

fn resolve_path(raw: &str, root_dir: &Path) -> PathBuf {
    let normalized_raw = if cfg!(windows) {
        raw.to_string()
    } else {
        raw.replace('\\', "/")
    };
    let candidate = Path::new(&normalized_raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root_dir.join(candidate)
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

fn update_file_stack(line: &str, root_dir: &Path, stack: &mut Vec<PathBuf>) {
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '(' => {
                i += 1;
                let start = i;
                while i < chars.len() && !chars[i].is_whitespace() && chars[i] != ')' {
                    i += 1;
                }
                let token: String = chars[start..i].iter().collect();
                if looks_like_tex_path(&token) {
                    stack.push(resolve_path(&token, root_dir));
                }
            }
            ')' => {
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_line_error_and_normalizes_relative_paths() {
        let root_dir = Path::new("/tmp/paper");
        let root_tex = Path::new("/tmp/paper/main.tex");
        let stdout = "\
Latexmk: Run number 1 of rule 'pdflatex'
./chapters/intro.tex:42: Undefined control sequence.
./main.tex:15: Missing $ inserted.
";
        let diags = parse_diagnostics(stdout, "", None, root_dir, root_tex);
        assert_eq!(diags.len(), 2);
        assert_eq!(
            diags[0],
            Diagnostic {
                file: PathBuf::from("/tmp/paper/main.tex"),
                line: 15,
                severity: DiagnosticSeverity::Error,
                message: "Missing $ inserted.".to_string(),
            }
        );
        assert_eq!(
            diags[1],
            Diagnostic {
                file: PathBuf::from("/tmp/paper/chapters/intro.tex"),
                line: 42,
                severity: DiagnosticSeverity::Error,
                message: "Undefined control sequence.".to_string(),
            }
        );
    }

    #[test]
    fn parses_log_file_stack_and_multiline_warnings() {
        let root_dir = Path::new("/proj");
        let root_tex = Path::new("/proj/main.tex");
        let log = "\
This is pdfTeX, Version 3.141592653
(./main.tex
(./sections/methods.tex
! Undefined control sequence.
l.88 \\badmacro
               {arg}
LaTeX Warning: Reference `fig:pipeline' on page 2 undefined on input line 91.
)
Package biblatex Warning: Please (re)run Biber on the file:
                (biblatex) main
                (biblatex) and rerun LaTeX afterwards.
)
";

        let diags = parse_diagnostics("", "", Some(log), root_dir, root_tex);
        assert_eq!(diags.len(), 3);

        assert_eq!(diags[0].severity, DiagnosticSeverity::Error);
        assert_eq!(diags[0].line, 88);
        assert_eq!(diags[0].file, PathBuf::from("/proj/sections/methods.tex"));
        assert_eq!(diags[0].message, "Undefined control sequence.");

        assert_eq!(diags[1].severity, DiagnosticSeverity::Warning);
        assert_eq!(diags[1].line, 0);
        assert_eq!(diags[1].file, PathBuf::from("/proj/main.tex"));
        assert!(diags[1].message.contains("Package biblatex Warning:"));
        assert!(diags[1].message.contains("and rerun LaTeX afterwards."));

        assert_eq!(diags[2].severity, DiagnosticSeverity::Warning);
        assert_eq!(diags[2].line, 91);
        assert_eq!(diags[2].file, PathBuf::from("/proj/sections/methods.tex"));
    }

    #[test]
    fn deduplicates_identical_diagnostics_across_stdout_and_log() {
        let root_dir = Path::new("/proj");
        let root_tex = Path::new("/proj/main.tex");
        let stdout = "./main.tex:12: Emergency stop.\n";
        let log = "./main.tex:12: Emergency stop.\n";

        let diags = parse_diagnostics(stdout, "", Some(log), root_dir, root_tex);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].line, 12);
        assert_eq!(diags[0].severity, DiagnosticSeverity::Error);
    }

    #[test]
    fn normalizes_windows_backslash_paths_in_file_line_errors() {
        let root_dir = Path::new("/tmp/report");
        let root_tex = Path::new("/tmp/report/main.tex");
        let stdout = ".\\chapters\\bab1.tex:27: Missing $ inserted.\n";

        let diags = parse_diagnostics(stdout, "", None, root_dir, root_tex);
        assert_eq!(diags.len(), 1);
        assert_eq!(
            diags[0].file,
            PathBuf::from("/tmp/report/chapters/bab1.tex")
        );
        assert_eq!(diags[0].line, 27);
    }
}
