mod app;
mod cli;
mod compiler;
mod pdf;
mod synctex;
mod ui;

use std::process::ExitCode;

use clap::Parser;
use gtk4::gio;
use gtk4::prelude::*;

use crate::app::events::{AppCommand, AppEvent};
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

    // Dedicated Tokio runtime for non-blocking background workers.
    let runtime = match tokio::runtime::Builder::new_multi_thread()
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

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AppCommand>();
    let (evt_tx, evt_rx) = async_channel::unbounded::<AppEvent>();
    let _worker_handle = runtime.spawn(app::worker::run_worker(cmd_rx, evt_tx));

    let application = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let cmd_tx_activate = cmd_tx.clone();
    let evt_rx_cell = std::cell::RefCell::new(Some(evt_rx));
    application.connect_activate(move |app| {
        if let Some(rx) = evt_rx_cell.borrow_mut().take() {
            MainWindow::build(
                app,
                initial_file.clone(),
                layout_mode,
                cmd_tx_activate.clone(),
                rx,
            );
        }
    });

    let empty_args: [&str; 0] = [];
    let status = application.run_with_args(&empty_args);

    let _ = cmd_tx.try_send(AppCommand::Shutdown);
    drop(cmd_tx);
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));

    if status == gtk4::glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
