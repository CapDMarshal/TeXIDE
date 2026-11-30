mod app;
mod cli;
mod ui;

use std::process::ExitCode;

use clap::Parser;
use gtk4::gio;
use gtk4::prelude::*;

use crate::app::state::LayoutMode;
use crate::cli::{Cli, Commands};
use crate::ui::window::MainWindow;

const APP_ID: &str = "io.github.capdmarshal.TeXIDE";

fn main() -> ExitCode {
    // Parse CLI arguments strictly before initializing GTK4 so headless commands
    // never touch display servers or Wayland sockets.
    let cli = Cli::parse();

    if let Some(Commands::Convert(args)) = cli.command {
        eprintln!(
            "texide convert ({:?} -> {:?}): headless conversion will be enabled in Phase 5.",
            args.input, args.engine
        );
        return ExitCode::from(2);
    }

    let (layout_mode, initial_file) = if let Some(view_file) = cli.view {
        (LayoutMode::ViewerOnly, Some(view_file))
    } else {
        (LayoutMode::Split, cli.input)
    };

    // Dedicated Tokio runtime for non-blocking background workers (Phases 2–5).
    let _runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to initialize background runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    let application = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    application.connect_activate(move |app| {
        MainWindow::build(app, initial_file.clone(), layout_mode);
    });

    let empty_args: [&str; 0] = [];
    let status = application.run_with_args(&empty_args);
    if status == gtk4::glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
