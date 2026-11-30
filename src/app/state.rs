use std::path::PathBuf;

/// Supported LaTeX compiler drivers invoked via `latexmk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, clap::ValueEnum)]
#[allow(clippy::enum_variant_names)]
pub enum CompilerEngine {
    #[default]
    #[value(name = "pdflatex")]
    PdfLatex,
    #[value(name = "xelatex")]
    XeLatex,
    #[value(name = "lualatex")]
    LuaLatex,
}

/// Active pane visibility mode in the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutMode {
    #[default]
    Split,
    #[expect(dead_code, reason = "Enabled in Phase 3 layout mode controls")]
    EditorOnly,
    ViewerOnly,
}

/// Shared application state tracked by the GUI coordinator.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    pub active_file: Option<PathBuf>,
    pub root_tex: Option<PathBuf>,
    pub project_dir: Option<PathBuf>,
    pub layout_mode: LayoutMode,
    pub dirty: bool,
}

impl AppState {
    /// Creates initial application state for a given layout mode and optional file path.
    pub fn new(layout_mode: LayoutMode, initial_file: Option<PathBuf>) -> Self {
        let project_dir = initial_file
            .as_deref()
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .map(PathBuf::from);
        Self {
            active_file: initial_file.clone(),
            root_tex: initial_file,
            project_dir,
            layout_mode,
            dirty: false,
        }
    }

    /// Updates active file and derives project directory when unset.
    pub fn set_active_file(&mut self, path: Option<PathBuf>) {
        if let Some(ref p) = path
            && self.project_dir.is_none()
        {
            self.project_dir = p
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(PathBuf::from);
        }
        if self.root_tex.is_none() {
            self.root_tex = path.clone();
        }
        self.active_file = path;
    }

    /// Returns a human-readable window title reflecting active file and dirty status.
    pub fn window_title(&self) -> String {
        let name = self
            .active_file
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled");
        if self.dirty {
            format!("*{name} — TeXIDE")
        } else {
            format!("{name} — TeXIDE")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_title_reflects_dirty_state_and_filename() {
        let mut state = AppState::new(LayoutMode::Split, None);
        assert_eq!(state.window_title(), "Untitled — TeXIDE");

        state.dirty = true;
        assert_eq!(state.window_title(), "*Untitled — TeXIDE");

        state.set_active_file(Some(PathBuf::from("/tmp/thesis/main.tex")));
        assert_eq!(state.window_title(), "*main.tex — TeXIDE");
        assert_eq!(state.project_dir, Some(PathBuf::from("/tmp/thesis")));
        assert_eq!(state.root_tex, Some(PathBuf::from("/tmp/thesis/main.tex")));
    }
}
