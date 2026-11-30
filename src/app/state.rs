use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Supported LaTeX compiler drivers invoked via `latexmk`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, clap::ValueEnum, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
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

impl CompilerEngine {
    /// Returns the `latexmk` flag corresponding to this engine.
    pub fn latexmk_flag(self) -> &'static str {
        match self {
            Self::PdfLatex => "-pdf",
            Self::XeLatex => "-xelatex",
            Self::LuaLatex => "-lualatex",
        }
    }

    /// Maps a UI dropdown index back to a `CompilerEngine`.
    pub fn from_dropdown_index(index: u32) -> Self {
        match index {
            1 => Self::XeLatex,
            2 => Self::LuaLatex,
            _ => Self::PdfLatex,
        }
    }

    /// Returns the UI dropdown index for this engine.
    pub fn dropdown_index(self) -> u32 {
        match self {
            Self::PdfLatex => 0,
            Self::XeLatex => 1,
            Self::LuaLatex => 2,
        }
    }
}

/// Active pane visibility mode in the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    #[default]
    Split,
    EditorOnly,
    ViewerOnly,
}

/// Current background build lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuildStatus {
    #[default]
    Idle,
    Building {
        build_id: u64,
    },
    Succeeded {
        warning_count: usize,
    },
    Failed {
        error_count: usize,
    },
}

/// Shared application state tracked by the GUI coordinator.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    pub active_file: Option<PathBuf>,
    pub root_tex: Option<PathBuf>,
    pub project_dir: Option<PathBuf>,
    pub layout_mode: LayoutMode,
    pub sidebar_visible: bool,
    pub diagnostics_visible: bool,
    pub dirty: bool,
    pub auto_compile: bool,
    pub engine: CompilerEngine,
    pub build_status: BuildStatus,
    pub active_build_id: u64,
    pub last_pdf_path: Option<PathBuf>,
    pub last_synctex_path: Option<PathBuf>,
    pub custom_pdf_output: Option<PathBuf>,
    pub auto_export_pdf: bool,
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
            auto_compile: true,
            ..Self::default()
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

    /// Generates and stores the next monotonically increasing build ID.
    pub fn next_build_id(&mut self) -> u64 {
        self.active_build_id = self.active_build_id.saturating_add(1);
        self.active_build_id
    }

    /// Resolves the default `.build/<stem>.pdf` staging path for `root_tex` when available.
    pub fn expected_build_pdf(&self) -> Option<PathBuf> {
        let root = self.root_tex.as_deref()?;
        let stem = root.file_stem()?.to_str()?;
        let dir = root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        Some(dir.join(".build").join(format!("{stem}.pdf")))
    }

    /// Resolves Quick Export destination: `custom_pdf_output` if set, otherwise `<source_dir>/<stem>.pdf`.
    pub fn resolve_quick_export_destination(&self) -> Option<PathBuf> {
        if let Some(ref custom) = self.custom_pdf_output {
            return Some(custom.clone());
        }
        let root = self.root_tex.as_deref()?;
        let stem = root.file_stem()?.to_str()?;
        let dir = root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        Some(dir.join(format!("{stem}.pdf")))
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

    #[test]
    fn resolves_quick_export_and_custom_pdf_output() {
        let mut state = AppState::new(LayoutMode::Split, Some(PathBuf::from("/tmp/doc/paper.tex")));
        assert_eq!(
            state.expected_build_pdf(),
            Some(PathBuf::from("/tmp/doc/.build/paper.pdf"))
        );
        assert_eq!(
            state.resolve_quick_export_destination(),
            Some(PathBuf::from("/tmp/doc/paper.pdf"))
        );

        let custom = PathBuf::from("/tmp/exports/Thesis_Final.pdf");
        state.custom_pdf_output = Some(custom.clone());
        assert_eq!(state.resolve_quick_export_destination(), Some(custom));
    }

    #[test]
    fn compiler_engine_maps_to_expected_latexmk_flags() {
        assert_eq!(CompilerEngine::PdfLatex.latexmk_flag(), "-pdf");
        assert_eq!(CompilerEngine::XeLatex.latexmk_flag(), "-xelatex");
        assert_eq!(CompilerEngine::LuaLatex.latexmk_flag(), "-lualatex");
        assert_eq!(
            CompilerEngine::from_dropdown_index(CompilerEngine::XeLatex.dropdown_index()),
            CompilerEngine::XeLatex
        );
    }
}
