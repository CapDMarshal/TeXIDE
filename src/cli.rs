use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::app::state::CompilerEngine;

/// Command-line interface for TeXIDE (`texide`), parsed before GTK4 initialization.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = "texide",
    version,
    about = "Offline 3-in-1 LaTeX Editor, Viewer & Converter"
)]
pub struct Cli {
    /// Open directly in Viewer-Only mode and trigger background compilation
    #[arg(long, value_name = "FILE", conflicts_with = "input")]
    pub view: Option<PathBuf>,

    /// Optional .tex file or project directory to open in Split mode
    #[arg(value_name = "PATH")]
    pub input: Option<PathBuf>,

    /// Optional subcommand (e.g. headless PDF conversion)
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Supported CLI subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Commands {
    /// Headless LaTeX-to-PDF conversion without starting GTK4
    Convert(ConvertArgs),
}

/// Arguments for the headless `texide convert` subcommand.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConvertArgs {
    /// Root .tex file to compile
    #[arg(value_name = "INPUT_TEX")]
    pub input: PathBuf,

    /// TeX engine to pass to latexmk
    #[arg(long, value_enum, default_value_t = CompilerEngine::PdfLatex)]
    pub engine: CompilerEngine,

    /// Destination PDF path (defaults to <input_stem>.pdf beside input file)
    #[arg(short = 'o', long = "output", value_name = "OUTPUT_PDF")]
    pub output: Option<PathBuf>,

    /// Retain the .build/ intermediate directory after export
    #[arg(long, default_value_t = false)]
    pub keep_build: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_empty_invocation() {
        let cli = Cli::try_parse_from(["texide"]).expect("parse empty args");
        assert!(cli.view.is_none());
        assert!(cli.input.is_none());
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_positional_tex_file() {
        let cli = Cli::try_parse_from(["texide", "paper.tex"]).expect("parse positional path");
        assert_eq!(cli.input, Some(PathBuf::from("paper.tex")));
        assert!(cli.view.is_none());
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_view_flag() {
        let cli = Cli::try_parse_from(["texide", "--view", "slides.tex"]).expect("parse --view");
        assert_eq!(cli.view, Some(PathBuf::from("slides.tex")));
        assert!(cli.input.is_none());
        assert!(cli.command.is_none());
    }

    #[test]
    fn rejects_view_combined_with_positional_input() {
        let err = Cli::try_parse_from(["texide", "--view", "a.tex", "b.tex"]);
        assert!(err.is_err());
    }

    #[test]
    fn parses_convert_subcommand_defaults_and_flags() {
        let cli = Cli::try_parse_from([
            "texide",
            "convert",
            "main.tex",
            "--engine",
            "xelatex",
            "-o",
            "out/paper.pdf",
            "--keep-build",
        ])
        .expect("parse convert subcommand");

        assert_eq!(
            cli.command,
            Some(Commands::Convert(ConvertArgs {
                input: PathBuf::from("main.tex"),
                engine: CompilerEngine::XeLatex,
                output: Some(PathBuf::from("out/paper.pdf")),
                keep_build: true,
            }))
        );
    }

    #[test]
    fn parses_convert_subcommand_minimal_defaults() {
        let cli = Cli::try_parse_from(["texide", "convert", "paper.tex"])
            .expect("parse minimal convert subcommand");

        assert_eq!(
            cli.command,
            Some(Commands::Convert(ConvertArgs {
                input: PathBuf::from("paper.tex"),
                engine: CompilerEngine::PdfLatex,
                output: None,
                keep_build: false,
            }))
        );
    }

    #[test]
    fn rejects_unknown_engine_in_convert() {
        let err = Cli::try_parse_from(["texide", "convert", "main.tex", "--engine", "pdftex"]);
        assert!(err.is_err());
    }
}
