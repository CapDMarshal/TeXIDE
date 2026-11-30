use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gio, glib};

use crate::app::events::{AppCommand, AppEvent};
use crate::app::state::{AppState, BuildStatus, CompilerEngine, LayoutMode};
use crate::compiler::runner::BuildRequest;
use crate::ui::diagnostics::DiagnosticsPanel;
use crate::ui::editor::EditorPane;
use crate::ui::pdf_view::PdfViewerPane;
use crate::ui::shortcuts::{ShortcutHandlers, attach_window_shortcuts};

const AUTO_COMPILE_DEBOUNCE_MS: u64 = 500;

/// Thin GTK4 layout coordinator managing HeaderBar, Paned workspace, PDF preview, and async worker events.
#[derive(Clone)]
pub struct MainWindow {
    window: gtk4::ApplicationWindow,
    editor: EditorPane,
    pdf_view: PdfViewerPane,
    left_pane: gtk4::Box,
    diagnostics: DiagnosticsPanel,
    status_label: gtk4::Label,
    build_spinner: gtk4::Spinner,
    diag_toggle_btn: gtk4::ToggleButton,
    quick_export_btn: gtk4::Button,
    auto_export_btn: gtk4::ToggleButton,
    split_btn: gtk4::ToggleButton,
    editor_only_btn: gtk4::ToggleButton,
    viewer_only_btn: gtk4::ToggleButton,
    syncing_layout: Rc<Cell<bool>>,
    state: Rc<RefCell<AppState>>,
    cmd_tx: async_channel::Sender<AppCommand>,
    debounce_source: Rc<RefCell<Option<glib::SourceId>>>,
}

impl MainWindow {
    /// Builds and shows the main TeXIDE window wired to the background Tokio worker channels.
    pub fn build(
        app: &gtk4::Application,
        initial_file: Option<PathBuf>,
        layout_mode: LayoutMode,
        cmd_tx: async_channel::Sender<AppCommand>,
        evt_rx: async_channel::Receiver<AppEvent>,
    ) {
        let state = Rc::new(RefCell::new(AppState::new(
            layout_mode,
            initial_file.clone(),
        )));
        let editor = EditorPane::new();
        let pdf_view = PdfViewerPane::new(layout_mode == LayoutMode::ViewerOnly);

        let status_label = gtk4::Label::builder()
            .label("Ready")
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .hexpand(true)
            .margin_start(10)
            .margin_end(10)
            .margin_top(4)
            .margin_bottom(4)
            .build();

        let open_btn = gtk4::Button::builder()
            .label("Open")
            .tooltip_text("Open file (Ctrl+O)")
            .build();
        let save_btn = gtk4::Button::builder()
            .label("Save")
            .tooltip_text("Save file (Ctrl+S)")
            .build();
        let save_as_btn = gtk4::Button::builder()
            .label("Save As")
            .tooltip_text("Save file as... (Ctrl+Shift+S)")
            .build();

        // Segmented layout mode selector (Split / Editor / Viewer).
        let split_btn = gtk4::ToggleButton::builder()
            .label("Split")
            .tooltip_text("Split view (Ctrl+1)")
            .build();
        let editor_only_btn = gtk4::ToggleButton::builder()
            .label("Editor")
            .tooltip_text("Editor-Only mode (Ctrl+2)")
            .build();
        let viewer_only_btn = gtk4::ToggleButton::builder()
            .label("Viewer")
            .tooltip_text("Viewer-Only mode (Ctrl+3)")
            .build();
        editor_only_btn.set_group(Some(&split_btn));
        viewer_only_btn.set_group(Some(&split_btn));

        let layout_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["linked"])
            .build();
        layout_box.append(&split_btn);
        layout_box.append(&editor_only_btn);
        layout_box.append(&viewer_only_btn);

        let build_btn = gtk4::Button::builder()
            .label("Build")
            .tooltip_text("Compile LaTeX project (Ctrl+B)")
            .build();
        let build_spinner = gtk4::Spinner::builder()
            .spinning(false)
            .visible(false)
            .build();
        let engine_dropdown = gtk4::DropDown::from_strings(&["pdflatex", "xelatex", "lualatex"]);
        engine_dropdown.set_selected(state.borrow().engine.dropdown_index());
        engine_dropdown.set_tooltip_text(Some("Select LaTeX compiler engine"));

        let auto_compile_btn = gtk4::ToggleButton::builder()
            .label("Auto")
            .active(state.borrow().auto_compile)
            .tooltip_text("Toggle debounced auto-compile on edit (500 ms)")
            .build();

        let quick_export_btn = gtk4::Button::builder()
            .label("Export")
            .tooltip_text("Quick Export PDF (Ctrl+Shift+E)")
            .build();
        let export_as_btn = gtk4::Button::builder()
            .label("Export As...")
            .tooltip_text("Choose custom PDF output directory and filename (Ctrl+E)")
            .build();
        let auto_export_btn = gtk4::ToggleButton::builder()
            .label("Auto-Export")
            .active(false)
            .tooltip_text(
                "Automatically export PDF to custom output path after each successful build",
            )
            .build();

        let export_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["linked"])
            .build();
        export_box.append(&quick_export_btn);
        export_box.append(&export_as_btn);

        let diag_toggle_btn = gtk4::ToggleButton::builder()
            .label("Diagnostics")
            .active(false)
            .tooltip_text("Toggle build diagnostics panel")
            .build();

        let header = gtk4::HeaderBar::new();
        header.pack_start(&open_btn);
        header.pack_start(&save_btn);
        header.pack_start(&save_as_btn);
        header.set_title_widget(Some(&layout_box));

        header.pack_end(&diag_toggle_btn);
        header.pack_end(&auto_export_btn);
        header.pack_end(&export_box);
        header.pack_end(&auto_compile_btn);
        header.pack_end(&engine_dropdown);
        header.pack_end(&build_spinner);
        header.pack_end(&build_btn);

        let editor_jump = editor.clone();
        let state_jump = Rc::clone(&state);
        let status_jump = status_label.clone();
        let diagnostics = DiagnosticsPanel::new(move |file, line| {
            let active = state_jump.borrow().active_file.clone();
            let same_file = active.as_ref().is_some_and(|act| {
                act == &file || act.file_name().is_some() && act.file_name() == file.file_name()
            });
            if same_file {
                editor_jump.jump_to_line(line.max(1));
            } else {
                status_jump.set_label(&format!(
                    "Diagnostic in {}:{} (multi-file opening arrives in Phase 4)",
                    file.display(),
                    line
                ));
            }
        });

        let left_pane = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        left_pane.append(editor.widget());
        left_pane.append(diagnostics.widget());

        let paned = gtk4::Paned::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .wide_handle(true)
            .hexpand(true)
            .vexpand(true)
            .start_child(&left_pane)
            .end_child(pdf_view.widget())
            .position(640)
            .build();

        let root_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .build();
        root_box.append(&paned);
        root_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        root_box.append(&status_label);

        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("Untitled — TeXIDE")
            .default_width(1280)
            .default_height(820)
            .child(&root_box)
            .build();
        window.set_titlebar(Some(&header));

        let controller = Self {
            window,
            editor,
            pdf_view,
            left_pane,
            diagnostics,
            status_label,
            build_spinner,
            diag_toggle_btn,
            quick_export_btn,
            auto_export_btn,
            split_btn,
            editor_only_btn,
            viewer_only_btn,
            syncing_layout: Rc::new(Cell::new(false)),
            state,
            cmd_tx,
            debounce_source: Rc::new(RefCell::new(None)),
        };

        controller.wire_signals(
            &open_btn,
            &save_btn,
            &save_as_btn,
            &build_btn,
            &engine_dropdown,
            &auto_compile_btn,
            &export_as_btn,
        );
        controller.spawn_event_pump(evt_rx);
        controller.apply_layout_mode(layout_mode);
        controller.load_initial_file(initial_file);
        controller.refresh_export_tooltip();
        controller.refresh_title();
        controller.window.present();

        // In --view mode, immediately display any staged PDF in .build/ and trigger a fresh build.
        if layout_mode == LayoutMode::ViewerOnly {
            controller.try_load_existing_build_pdf();
            if controller.state.borrow().root_tex.is_some() {
                controller.dispatch_build();
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn wire_signals(
        &self,
        open_btn: &gtk4::Button,
        save_btn: &gtk4::Button,
        save_as_btn: &gtk4::Button,
        build_btn: &gtk4::Button,
        engine_dropdown: &gtk4::DropDown,
        auto_compile_btn: &gtk4::ToggleButton,
        export_as_btn: &gtk4::Button,
    ) {
        let this = self.clone();
        self.editor.buffer().connect_modified_changed(move |buf| {
            this.state.borrow_mut().dirty = buf.is_modified();
            this.refresh_title();
        });

        let this = self.clone();
        self.editor.buffer().connect_changed(move |_| {
            this.schedule_auto_compile();
        });

        let this = self.clone();
        open_btn.connect_clicked(move |_| {
            this.prompt_open_file();
        });

        let this = self.clone();
        save_btn.connect_clicked(move |_| {
            this.save_current_or_prompt();
        });

        let this = self.clone();
        save_as_btn.connect_clicked(move |_| {
            this.prompt_save_as();
        });

        let this = self.clone();
        build_btn.connect_clicked(move |_| {
            this.trigger_build_interactive();
        });

        let this = self.clone();
        engine_dropdown.connect_selected_notify(move |dd| {
            let engine = CompilerEngine::from_dropdown_index(dd.selected());
            this.state.borrow_mut().engine = engine;
            this.set_status(&format!("Compiler engine set to {}", engine.latexmk_flag()));
        });

        let this = self.clone();
        auto_compile_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            this.state.borrow_mut().auto_compile = active;
            if !active {
                this.cancel_debounce_timer();
            }
        });

        let this = self.clone();
        self.quick_export_btn.connect_clicked(move |_| {
            this.trigger_quick_export();
        });

        let this = self.clone();
        export_as_btn.connect_clicked(move |_| {
            this.prompt_export_as();
        });

        let this = self.clone();
        self.auto_export_btn.connect_toggled(move |btn| {
            let enabled = btn.is_active();
            this.state.borrow_mut().auto_export_pdf = enabled;
            if enabled {
                let custom = this.state.borrow().custom_pdf_output.clone();
                if let Some(dest) = custom {
                    this.set_status(&format!("Auto-Export enabled -> {}", dest.display()));
                } else {
                    this.set_status(
                        "Auto-Export enabled (use Export As Ctrl+E to choose custom PDF output)",
                    );
                }
            } else {
                this.set_status("Auto-Export disabled");
            }
        });

        let this = self.clone();
        self.split_btn.connect_toggled(move |btn| {
            if btn.is_active() && !this.syncing_layout.get() {
                this.apply_layout_mode(LayoutMode::Split);
            }
        });

        let this = self.clone();
        self.editor_only_btn.connect_toggled(move |btn| {
            if btn.is_active() && !this.syncing_layout.get() {
                this.apply_layout_mode(LayoutMode::EditorOnly);
            }
        });

        let this = self.clone();
        self.viewer_only_btn.connect_toggled(move |btn| {
            if btn.is_active() && !this.syncing_layout.get() {
                this.apply_layout_mode(LayoutMode::ViewerOnly);
            }
        });

        let this = self.clone();
        self.diag_toggle_btn.connect_toggled(move |btn| {
            let visible = btn.is_active();
            this.state.borrow_mut().diagnostics_visible = visible;
            this.diagnostics.set_visible(visible);
        });

        let diag_btn = self.diag_toggle_btn.clone();
        self.diagnostics
            .widget()
            .connect_reveal_child_notify(move |rev| {
                let revealed = rev.reveals_child();
                if diag_btn.is_active() != revealed {
                    diag_btn.set_active(revealed);
                }
            });

        let open_cb = self.clone();
        let save_cb = self.clone();
        let save_as_cb = self.clone();
        let build_cb = self.clone();
        let quick_export_cb = self.clone();
        let export_as_cb = self.clone();
        let split_cb = self.clone();
        let editor_cb = self.clone();
        let viewer_cb = self.clone();
        let zoom_in_cb = self.clone();
        let zoom_out_cb = self.clone();
        let fit_width_cb = self.clone();
        let find_cb = self.clone();
        let replace_cb = self.clone();
        let escape_cb = self.clone();

        attach_window_shortcuts(
            &self.window,
            ShortcutHandlers {
                on_open: Box::new(move || open_cb.prompt_open_file()),
                on_save: Box::new(move || save_cb.save_current_or_prompt()),
                on_save_as: Box::new(move || save_as_cb.prompt_save_as()),
                on_build: Box::new(move || build_cb.trigger_build_interactive()),
                on_quick_export: Box::new(move || quick_export_cb.trigger_quick_export()),
                on_export_as: Box::new(move || export_as_cb.prompt_export_as()),
                on_layout_split: Box::new(move || split_cb.apply_layout_mode(LayoutMode::Split)),
                on_layout_editor: Box::new(move || {
                    editor_cb.apply_layout_mode(LayoutMode::EditorOnly)
                }),
                on_layout_viewer: Box::new(move || {
                    viewer_cb.apply_layout_mode(LayoutMode::ViewerOnly)
                }),
                on_zoom_in: Box::new(move || zoom_in_cb.pdf_view.zoom_in()),
                on_zoom_out: Box::new(move || zoom_out_cb.pdf_view.zoom_out()),
                on_fit_width: Box::new(move || fit_width_cb.pdf_view.set_fit_width()),
                on_find: Box::new(move || find_cb.editor.show_find(false)),
                on_replace: Box::new(move || replace_cb.editor.show_find(true)),
                on_escape: Box::new(move || escape_cb.editor.hide_find()),
            },
        );

        let allow_close = Rc::new(RefCell::new(false));
        let this = self.clone();
        let allow_close_handler = Rc::clone(&allow_close);
        self.window.connect_close_request(move |win| {
            if *allow_close_handler.borrow() || !this.editor.is_modified() {
                this.cancel_debounce_timer();
                let _ = this.cmd_tx.try_send(AppCommand::Shutdown);
                return glib::Propagation::Proceed;
            }

            let allow_flag = Rc::clone(&allow_close_handler);
            let win_clone = win.clone();
            let this_close = this.clone();
            this.confirm_discard_or_save("Save changes before closing?", move || {
                this_close.cancel_debounce_timer();
                let _ = this_close.cmd_tx.try_send(AppCommand::Shutdown);
                *allow_flag.borrow_mut() = true;
                win_clone.close();
            });
            glib::Propagation::Stop
        });
    }

    fn apply_layout_mode(&self, mode: LayoutMode) {
        self.syncing_layout.set(true);
        self.state.borrow_mut().layout_mode = mode;

        match mode {
            LayoutMode::Split => {
                self.left_pane.set_visible(true);
                self.pdf_view.widget().set_visible(true);
                self.split_btn.set_active(true);
            }
            LayoutMode::EditorOnly => {
                self.left_pane.set_visible(true);
                self.pdf_view.widget().set_visible(false);
                self.editor_only_btn.set_active(true);
            }
            LayoutMode::ViewerOnly => {
                self.left_pane.set_visible(false);
                self.pdf_view.widget().set_visible(true);
                self.viewer_only_btn.set_active(true);
            }
        }

        self.syncing_layout.set(false);
    }

    fn try_load_existing_build_pdf(&self) {
        let candidate = self.state.borrow().expected_build_pdf();
        if let Some(pdf_path) = candidate
            && pdf_path.is_file()
        {
            match self.pdf_view.reload_pdf(&pdf_path) {
                Ok(pages) => {
                    self.state.borrow_mut().last_pdf_path = Some(pdf_path);
                    self.set_status(&format!("Loaded staged PDF ({pages} pages)"));
                }
                Err(err) => {
                    self.set_status(&format!("Could not open staged PDF: {err}"));
                }
            }
        }
    }

    fn spawn_event_pump(&self, evt_rx: async_channel::Receiver<AppEvent>) {
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Ok(event) = evt_rx.recv().await {
                this.handle_worker_event(event);
            }
        });
    }

    fn handle_worker_event(&self, event: AppEvent) {
        match event {
            AppEvent::BuildStarted { build_id } => {
                if build_id < self.state.borrow().active_build_id {
                    return;
                }
                self.state.borrow_mut().build_status = BuildStatus::Building { build_id };
                self.build_spinner.set_visible(true);
                self.build_spinner.set_spinning(true);
                self.set_status("Compiling with latexmk...");
            }
            AppEvent::BuildFinished(result) => {
                if result.build_id < self.state.borrow().active_build_id {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);

                let (errors, warnings) = self.diagnostics.set_diagnostics(&result.diagnostics);
                self.update_diagnostics_badge(errors, warnings);

                if result.success {
                    self.state.borrow_mut().build_status = BuildStatus::Succeeded {
                        warning_count: warnings,
                    };
                    if errors == 0 && warnings == 0 {
                        self.diagnostics.set_visible(false);
                    }

                    let mut status_msg = format!(
                        "Build succeeded in {} ms ({warnings} warnings)",
                        result.duration_ms
                    );

                    if let Some(ref pdf_path) = result.pdf_path {
                        self.state.borrow_mut().last_pdf_path = Some(pdf_path.clone());
                        if let Err(err) = self.pdf_view.reload_pdf(pdf_path) {
                            status_msg = format!("Built, but PDF preview failed: {err}");
                        } else {
                            let auto_export_dest = {
                                let st = self.state.borrow();
                                if st.auto_export_pdf {
                                    st.custom_pdf_output.clone()
                                } else {
                                    None
                                }
                            };
                            if let Some(destination_pdf) = auto_export_dest {
                                self.dispatch_export(pdf_path.clone(), destination_pdf);
                            }
                        }
                    }

                    self.set_status(&status_msg);
                } else {
                    self.state.borrow_mut().build_status = BuildStatus::Failed {
                        error_count: errors.max(1),
                    };
                    self.diagnostics.set_visible(true);
                    self.set_status(&format!(
                        "Build failed ({errors} errors, {warnings} warnings) in {} ms",
                        result.duration_ms
                    ));
                }
            }
            AppEvent::BuildCancelled { build_id } => {
                if build_id < self.state.borrow().active_build_id {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);
                self.state.borrow_mut().build_status = BuildStatus::Idle;
                self.set_status("Build cancelled");
            }
            AppEvent::BuildTimedOut {
                build_id,
                timeout_secs,
            } => {
                if build_id < self.state.borrow().active_build_id {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);
                self.state.borrow_mut().build_status = BuildStatus::Failed { error_count: 1 };
                self.set_status(&format!(
                    "Build timed out after {timeout_secs}s and was terminated"
                ));
            }
            AppEvent::BuildFailedToSpawn { build_id, reason } => {
                if build_id < self.state.borrow().active_build_id {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);
                self.state.borrow_mut().build_status = BuildStatus::Failed { error_count: 1 };
                self.set_status(&format!("Build error: {reason}"));
            }
            AppEvent::ExportFinished { destination_pdf } => {
                self.set_status(&format!("Exported PDF to {}", destination_pdf.display()));
            }
            AppEvent::ExportFailed {
                destination_pdf,
                reason,
            } => {
                self.set_status(&format!(
                    "Export to {} failed: {reason}",
                    destination_pdf.display()
                ));
            }
        }
    }

    fn update_diagnostics_badge(&self, errors: usize, warnings: usize) {
        if errors > 0 {
            self.diag_toggle_btn
                .set_label(&format!("Diagnostics ({errors}E/{warnings}W)"));
        } else if warnings > 0 {
            self.diag_toggle_btn
                .set_label(&format!("Diagnostics ({warnings}W)"));
        } else {
            self.diag_toggle_btn.set_label("Diagnostics");
        }
    }

    fn schedule_auto_compile(&self) {
        if !self.state.borrow().auto_compile || !self.editor.is_modified() {
            return;
        }
        if self.state.borrow().root_tex.is_none() || self.state.borrow().active_file.is_none() {
            return;
        }

        self.cancel_debounce_timer();

        let this = self.clone();
        let source_id = glib::timeout_add_local_once(
            Duration::from_millis(AUTO_COMPILE_DEBOUNCE_MS),
            move || {
                this.debounce_source.borrow_mut().take();
                this.trigger_build_if_saved_on_disk();
            },
        );
        *self.debounce_source.borrow_mut() = Some(source_id);
    }

    fn cancel_debounce_timer(&self) {
        if let Some(source_id) = self.debounce_source.borrow_mut().take() {
            source_id.remove();
        }
    }

    fn trigger_build_interactive(&self) {
        self.cancel_debounce_timer();

        let active_path = self.state.borrow().active_file.clone();
        if let Some(path) = active_path {
            if self.editor.is_modified() && !self.write_to_path(&path) {
                return;
            }
            self.dispatch_build();
        } else {
            let this = self.clone();
            self.prompt_save_as_then(Some(Rc::new(move || {
                this.dispatch_build();
            })));
        }
    }

    fn trigger_build_if_saved_on_disk(&self) {
        let active_path = self.state.borrow().active_file.clone();
        if let Some(path) = active_path {
            if self.editor.is_modified() && !self.write_to_path(&path) {
                return;
            }
            self.dispatch_build();
        }
    }

    fn dispatch_build(&self) {
        let (root_tex, engine, build_id) = {
            let mut st = self.state.borrow_mut();
            let Some(root_tex) = st.root_tex.clone().or_else(|| st.active_file.clone()) else {
                self.set_status("Save a .tex file before building");
                return;
            };
            let build_id = st.next_build_id();
            (root_tex, st.engine, build_id)
        };

        let request = BuildRequest::new(build_id, root_tex, engine);
        if let Err(err) = self.cmd_tx.try_send(AppCommand::StartBuild(request)) {
            self.set_status(&format!("Failed to queue build: {err}"));
        }
    }

    fn current_exportable_pdf(&self) -> Option<PathBuf> {
        let st = self.state.borrow();
        if let Some(ref p) = st.last_pdf_path
            && p.is_file()
        {
            return Some(p.clone());
        }
        st.expected_build_pdf().filter(|p| p.is_file())
    }

    fn trigger_quick_export(&self) {
        let Some(source_pdf) = self.current_exportable_pdf() else {
            self.set_status("No compiled PDF available yet; press Ctrl+B to build first");
            return;
        };
        let Some(destination_pdf) = self.state.borrow().resolve_quick_export_destination() else {
            self.prompt_export_as();
            return;
        };
        self.dispatch_export(source_pdf, destination_pdf);
    }

    fn prompt_export_as(&self) {
        let pdf_filter = gtk4::FileFilter::new();
        pdf_filter.set_name(Some("PDF Document (*.pdf)"));
        pdf_filter.add_pattern("*.pdf");

        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&pdf_filter);

        let dialog = gtk4::FileDialog::builder()
            .title("Export PDF As")
            .modal(true)
            .filters(&filters)
            .default_filter(&pdf_filter)
            .build();

        let (custom_out, root_tex, project_dir) = {
            let st = self.state.borrow();
            (
                st.custom_pdf_output.clone(),
                st.root_tex.clone(),
                st.project_dir.clone(),
            )
        };

        if let Some(ref custom) = custom_out {
            if let Some(name) = custom.file_name().and_then(|n| n.to_str()) {
                dialog.set_initial_name(Some(name));
            }
            if let Some(parent) = custom.parent().filter(|p| p.is_dir()) {
                dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
            }
        } else {
            let stem = root_tex
                .as_deref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("document");
            dialog.set_initial_name(Some(&format!("{stem}.pdf")));
            if let Some(dir) = project_dir.filter(|d| d.is_dir()) {
                dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
            }
        }

        let this = self.clone();
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(mut path) = file.path()
            {
                if path.extension().is_none() {
                    path.set_extension("pdf");
                }
                this.state.borrow_mut().custom_pdf_output = Some(path.clone());
                this.refresh_export_tooltip();

                if let Some(source_pdf) = this.current_exportable_pdf() {
                    this.dispatch_export(source_pdf, path);
                } else {
                    this.set_status(&format!(
                        "PDF output set to {} (build with Ctrl+B to export)",
                        path.display()
                    ));
                }
            }
        });
    }

    fn dispatch_export(&self, source_pdf: PathBuf, destination_pdf: PathBuf) {
        self.set_status(&format!(
            "Exporting PDF to {}...",
            destination_pdf.display()
        ));
        if let Err(err) = self.cmd_tx.try_send(AppCommand::ExportPdf {
            source_pdf,
            destination_pdf,
        }) {
            self.set_status(&format!("Failed to queue export: {err}"));
        }
    }

    fn refresh_export_tooltip(&self) {
        let dest = self.state.borrow().resolve_quick_export_destination();
        match dest {
            Some(path) => {
                self.quick_export_btn.set_tooltip_text(Some(&format!(
                    "Quick Export PDF to {} (Ctrl+Shift+E)",
                    path.display()
                )));
            }
            None => {
                self.quick_export_btn
                    .set_tooltip_text(Some("Quick Export PDF (Ctrl+Shift+E)"));
            }
        }
    }

    fn load_initial_file(&self, initial_file: Option<PathBuf>) {
        let Some(path) = initial_file else {
            return;
        };

        if path.exists() {
            if path.is_dir() {
                self.state.borrow_mut().project_dir = Some(path.clone());
                self.set_status(&format!("Opened folder {}", path.display()));
            } else {
                self.open_path(&path);
            }
        } else {
            self.editor.clear_new();
            let mut st = self.state.borrow_mut();
            st.set_active_file(Some(path.clone()));
            st.dirty = false;
            drop(st);
            self.refresh_title();
            self.refresh_export_tooltip();
            self.set_status(&format!("New file: {}", path.display()));
        }
    }

    fn open_path(&self, path: &Path) {
        self.cancel_debounce_timer();
        match self.editor.load_file(path) {
            Ok(()) => {
                let mut st = self.state.borrow_mut();
                st.project_dir = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(PathBuf::from);
                st.root_tex = Some(path.to_path_buf());
                st.active_file = Some(path.to_path_buf());
                st.last_pdf_path = None;
                st.dirty = false;
                drop(st);
                self.refresh_title();
                self.refresh_export_tooltip();
                self.try_load_existing_build_pdf();
                self.set_status(&format!("Opened {}", path.display()));
            }
            Err(err) => {
                self.set_status(&err.to_string());
            }
        }
    }

    fn prompt_open_file(&self) {
        let this = self.clone();
        if self.editor.is_modified() {
            self.confirm_discard_or_save("Save changes before opening another file?", move || {
                this.show_open_dialog();
            });
        } else {
            self.show_open_dialog();
        }
    }

    fn show_open_dialog(&self) {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some("LaTeX Files (*.tex, *.bib, *.cls, *.sty)"));
        filter.add_pattern("*.tex");
        filter.add_pattern("*.bib");
        filter.add_pattern("*.cls");
        filter.add_pattern("*.sty");

        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);

        let dialog = gtk4::FileDialog::builder()
            .title("Open LaTeX File")
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();

        if let Some(dir) = self.state.borrow().project_dir.clone()
            && dir.is_dir()
        {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }

        let this = self.clone();
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                this.open_path(&path);
            }
        });
    }

    fn save_current_or_prompt(&self) {
        self.cancel_debounce_timer();
        let active_path = self.state.borrow().active_file.clone();
        if let Some(path) = active_path {
            if self.write_to_path(&path) && self.state.borrow().auto_compile {
                self.dispatch_build();
            }
        } else {
            self.prompt_save_as();
        }
    }

    fn save_current_then(&self, on_saved: Rc<dyn Fn() + 'static>) {
        let active_path = self.state.borrow().active_file.clone();
        if let Some(path) = active_path {
            if self.write_to_path(&path) {
                on_saved();
            }
        } else {
            self.prompt_save_as_then(Some(on_saved));
        }
    }

    fn prompt_save_as(&self) {
        self.prompt_save_as_then(None);
    }

    fn prompt_save_as_then(&self, on_saved: Option<Rc<dyn Fn() + 'static>>) {
        let dialog = gtk4::FileDialog::builder()
            .title("Save LaTeX File As")
            .modal(true)
            .initial_name("untitled.tex")
            .build();

        if let Some(active) = self.state.borrow().active_file.clone() {
            if let Some(name) = active.file_name().and_then(|n| n.to_str()) {
                dialog.set_initial_name(Some(name));
            }
            if let Some(parent) = active.parent().filter(|p| p.is_dir()) {
                dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
            }
        }

        let this = self.clone();
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
                && this.write_to_path(&path)
                && let Some(ref cb) = on_saved
            {
                cb();
            }
        });
    }

    fn write_to_path(&self, path: &Path) -> bool {
        match self.editor.save_file(path) {
            Ok(()) => {
                let mut st = self.state.borrow_mut();
                st.set_active_file(Some(path.to_path_buf()));
                st.dirty = false;
                drop(st);
                self.refresh_title();
                self.refresh_export_tooltip();
                self.set_status(&format!("Saved {}", path.display()));
                true
            }
            Err(err) => {
                self.set_status(&err.to_string());
                false
            }
        }
    }

    fn confirm_discard_or_save<F>(&self, message: &str, proceed: F)
    where
        F: Fn() + 'static,
    {
        let dialog = gtk4::AlertDialog::builder()
            .modal(true)
            .message(message)
            .detail("Unsaved edits will be lost if you do not save.")
            .buttons(["Save", "Discard", "Cancel"])
            .default_button(0)
            .cancel_button(2)
            .build();

        let proceed: Rc<dyn Fn() + 'static> = Rc::new(proceed);
        let this = self.clone();
        dialog.choose(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |choice| match choice {
                Ok(0) => this.save_current_then(Rc::clone(&proceed)),
                Ok(1) => proceed(),
                _ => {}
            },
        );
    }

    fn refresh_title(&self) {
        let title = self.state.borrow().window_title();
        self.window.set_title(Some(&title));
    }

    fn set_status(&self, msg: &str) {
        self.status_label.set_label(msg);
    }
}
