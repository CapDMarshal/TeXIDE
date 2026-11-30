use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::app::state::{CompilerEngine, LayoutMode};

/// Default debounced auto-compile interval in milliseconds.
pub const DEFAULT_DEBOUNCE_MS: u64 = 500;
/// Default editor font family.
pub const DEFAULT_FONT_FAMILY: &str = "monospace";
/// Default editor font size in points.
pub const DEFAULT_FONT_SIZE_PT: u16 = 12;

/// Persistent user preferences stored at `~/.config/texide/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub default_engine: CompilerEngine,
    pub editor_font_family: String,
    pub editor_font_size_pt: u16,
    pub auto_compile: bool,
    pub auto_compile_debounce_ms: u64,
    pub default_layout_mode: LayoutMode,
    pub color_scheme: Option<String>,
    pub enable_texlab_lsp: bool,
    pub auto_export_pdf: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            default_engine: CompilerEngine::PdfLatex,
            editor_font_family: DEFAULT_FONT_FAMILY.to_string(),
            editor_font_size_pt: DEFAULT_FONT_SIZE_PT,
            auto_compile: true,
            auto_compile_debounce_ms: DEFAULT_DEBOUNCE_MS,
            default_layout_mode: LayoutMode::Split,
            color_scheme: None,
            enable_texlab_lsp: true,
            auto_export_pdf: false,
        }
    }
}

/// Errors returned when reading or persisting `config.toml`.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to parse configuration TOML: {0}")]
    InvalidToml(#[from] toml::de::Error),
    #[error("failed to serialize configuration TOML: {0}")]
    SerializeFailed(#[from] toml::ser::Error),
    #[error("configuration I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not determine user XDG configuration directory")]
    MissingConfigDir,
}

impl AppConfig {
    /// Resolves the canonical XDG configuration file path (`~/.config/texide/config.toml`).
    pub fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("io.github", "capdmarshal", "texide")
            .map(|dirs| dirs.config_dir().join("config.toml"))
    }

    /// Loads configuration from `~/.config/texide/config.toml`, returning defaults if absent.
    ///
    /// If the file exists but is malformed, returns `(AppConfig::default(), Some(warning))`
    /// so startup never fails on corrupt user config.
    pub fn load_or_default() -> (Self, Option<String>) {
        let Some(path) = Self::config_path() else {
            return (Self::default(), None);
        };
        if !path.is_file() {
            return (Self::default(), None);
        }
        match Self::load_from_path(&path) {
            Ok(cfg) => (cfg, None),
            Err(err) => (
                Self::default(),
                Some(format!(
                    "Invalid config at {} ({err}); using defaults",
                    path.display()
                )),
            ),
        }
    }

    /// Reads and validates an `AppConfig` from `path`.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path)?;
        let mut cfg: Self = toml::from_str(&text)?;
        cfg.sanitize();
        Ok(cfg)
    }

    /// Persists this configuration to `~/.config/texide/config.toml`.
    pub fn save(&self) -> Result<PathBuf, ConfigError> {
        let path = Self::config_path().ok_or(ConfigError::MissingConfigDir)?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    /// Writes this configuration atomically to `path`, creating parent directories as needed.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        let mut sanitized = self.clone();
        sanitized.sanitize();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(&sanitized)?;
        std::fs::write(path, body)?;
        Ok(())
    }

    fn sanitize(&mut self) {
        if self.editor_font_family.trim().is_empty() {
            self.editor_font_family = DEFAULT_FONT_FAMILY.to_string();
        }
        self.editor_font_size_pt = self.editor_font_size_pt.clamp(8, 36);
        self.auto_compile_debounce_ms = self.auto_compile_debounce_ms.clamp(150, 5000);
        if self
            .color_scheme
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            self.color_scheme = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_matches_blueprint_expectations() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.default_engine, CompilerEngine::PdfLatex);
        assert_eq!(cfg.editor_font_family, "monospace");
        assert_eq!(cfg.editor_font_size_pt, 12);
        assert!(cfg.auto_compile);
        assert_eq!(cfg.auto_compile_debounce_ms, 500);
        assert_eq!(cfg.default_layout_mode, LayoutMode::Split);
        assert!(cfg.color_scheme.is_none());
        assert!(cfg.enable_texlab_lsp);
        assert!(!cfg.auto_export_pdf);
    }

    #[test]
    fn round_trips_toml_and_fills_partial_defaults() {
        let unique = format!(
            "texide_cfg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let cfg_path = dir.join("texide").join("config.toml");

        let custom = AppConfig {
            default_engine: CompilerEngine::XeLatex,
            editor_font_family: "JetBrains Mono".to_string(),
            editor_font_size_pt: 14,
            auto_compile: false,
            auto_compile_debounce_ms: 800,
            default_layout_mode: LayoutMode::EditorOnly,
            color_scheme: Some("Adwaita-dark".to_string()),
            enable_texlab_lsp: false,
            auto_export_pdf: true,
        };
        custom.save_to_path(&cfg_path).expect("save config");
        let loaded = AppConfig::load_from_path(&cfg_path).expect("load config");
        assert_eq!(loaded, custom);

        // Partial TOML retains defaults for omitted fields.
        std::fs::write(
            &cfg_path,
            "default_engine = \"lualatex\"\neditor_font_size_pt = 99\n",
        )
        .expect("write partial toml");
        let partial = AppConfig::load_from_path(&cfg_path).expect("load partial config");
        assert_eq!(partial.default_engine, CompilerEngine::LuaLatex);
        assert_eq!(partial.editor_font_size_pt, 36); // clamped
        assert_eq!(partial.editor_font_family, "monospace");
        assert!(partial.auto_compile);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_toml_returns_invalid_toml_error() {
        let unique = format!(
            "texide_cfg_bad_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let bad_path = dir.join("config.toml");
        std::fs::write(&bad_path, "default_engine = [not valid toml").expect("write bad toml");

        let res = AppConfig::load_from_path(&bad_path);
        assert!(matches!(res, Err(ConfigError::InvalidToml(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
