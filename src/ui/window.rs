use std::cell::RefCell;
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
use crate::ui::shortcuts::{ShortcutHandlers, attach_window_shortcuts};

const AUTO_COMPILE_DEBOUNCE_MS: u64 = 500;

/// Thin GTK4 layout coordinator managing HeaderBar, Paned workspace, async build events, and dialogs.
#[derive(Clone)]
pub struct MainWindow {
    window: gtk4::ApplicationWindow,
    editor: EditorPane,
    diagnostics: DiagnosticsPanel,
    status_label: gtk4::Label,
    build_spinner: gtk4::Spinner,
    diag_toggle_btn: gtk4::ToggleButton,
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

        let diag_toggle_btn = gtk4::ToggleButton::builder()
            .label("Diagnostics")
            .active(false)
            .tooltip_text("Toggle build diagnostics panel")
            .build();

        let header = gtk4::HeaderBar::new();
        header.pack_start(&open_btn);
        header.pack_start(&save_btn);
        header.pack_start(&save_as_btn);

        header.pack_end(&diag_toggle_btn);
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

        let initial_layout = state.borrow().layout_mode;
        let pdf_placeholder = Self::build_pdf_placeholder(initial_layout);

        let paned = gtk4::Paned::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .wide_handle(true)
            .hexpand(true)
            .vexpand(true)
            .start_child(&left_pane)
            .end_child(&pdf_placeholder)
            .position(640)
            .build();

        if initial_layout == LayoutMode::ViewerOnly {
            left_pane.set_visible(false);
        }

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
            diagnostics,
            status_label,
            build_spinner,
            diag_toggle_btn,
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
        );
        controller.spawn_event_pump(evt_rx);
        controller.load_initial_file(initial_file);
        controller.refresh_title();
        controller.window.present();
    }

    fn build_pdf_placeholder(layout_mode: LayoutMode) -> gtk4::Box {
        let icon = gtk4::Image::builder()
            .icon_name("application-pdf-symbolic")
            .pixel_size(48)
            .build();
        let heading = gtk4::Label::builder()
            .label("PDF Preview")
            .css_classes(["title-2"])
            .build();
        let detail = gtk4::Label::builder()
            .label(match layout_mode {
                LayoutMode::ViewerOnly => {
                    "Viewer-Only mode selected (--view). Native Poppler HiDPI renderer arrives in Phase 3."
                }
                _ => "Native Poppler HiDPI PDF viewer arrives in Phase 3. Builds compile to .build/.",
            })
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .css_classes(["dim-label"])
            .build();

        let box_view = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .valign(gtk4::Align::Center)
            .halign(gtk4::Align::Center)
            .spacing(10)
            .margin_start(24)
            .margin_end(24)
            .hexpand(true)
            .vexpand(true)
            .build();
        box_view.append(&icon);
        box_view.append(&heading);
        box_view.append(&detail);
        box_view
    }

    fn wire_signals(
        &self,
        open_btn: &gtk4::Button,
        save_btn: &gtk4::Button,
        save_as_btn: &gtk4::Button,
        build_btn: &gtk4::Button,
        engine_dropdown: &gtk4::DropDown,
        auto_compile_btn: &gtk4::ToggleButton,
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
                    self.set_status(&format!(
                        "Build succeeded in {} ms ({warnings} warnings)",
                        result.duration_ms
                    ));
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
                st.dirty = false;
                drop(st);
                self.refresh_title();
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
