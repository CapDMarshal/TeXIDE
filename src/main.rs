mod app;
mod cli;
mod compiler;
mod lsp;
mod pdf;
mod synctex;
mod ui;

use std::process::ExitCode;

use clap::Parser;
use gtk4::gio;
use gtk4::prelude::*;

use crate::app::config::AppConfig;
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
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                eprintln!("error: failed to initialize headless runtime: {err}");
                return ExitCode::FAILURE;
            }
        };
        return runtime.block_on(compiler::runner::run_headless_convert(&args));
    }

    let (config, config_warning) = AppConfig::load_or_default();

    let (layout_mode, initial_file) = if let Some(view_file) = cli.view {
        (LayoutMode::ViewerOnly, Some(view_file))
    } else {
        (config.default_layout_mode, cli.input)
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
    let config_cell = std::cell::RefCell::new(Some((config, config_warning)));
    application.connect_activate(move |app| {
        gtk4::Window::set_default_icon_name(APP_ID);
        if let Some(display) = gtk4::gdk::Display::default() {
            let local_icons = std::path::Path::new("assets/icons");
            if local_icons.is_dir() {
                gtk4::IconTheme::for_display(&display).add_search_path(local_icons);
            }
        }

        if let Some(rx) = evt_rx_cell.borrow_mut().take() {
            let (cfg, warn) = config_cell
                .borrow_mut()
                .take()
                .unwrap_or_else(|| (AppConfig::default(), None));
            MainWindow::build(
                app,
                initial_file.clone(),
                layout_mode,
                cfg,
                warn,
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
