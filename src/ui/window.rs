use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4::{gio, glib};

use crate::app::events::{AppCommand, AppEvent};
use crate::app::state::{AppState, BuildStatus, CompilerEngine, LayoutMode};
use crate::app::worker::is_compilable_project_file;
use crate::compiler::runner::BuildRequest;
use crate::synctex::bridge::{SyncTexForwardRequest, SyncTexInverseRequest};
use crate::ui::diagnostics::DiagnosticsPanel;
use crate::ui::editor::EditorPane;
use crate::ui::pdf_view::PdfViewerPane;
use crate::ui::shortcuts::{ShortcutHandlers, attach_window_shortcuts};
use crate::ui::sidebar::{ProjectSidebar, is_editable_source_file};

const AUTO_COMPILE_DEBOUNCE_MS: u64 = 500;
const SELF_SAVE_WATCH_SUPPRESS_MS: u64 = 1500;
const DEFAULT_SIDEBAR_WIDTH: i32 = 260;

/// Thin GTK4 layout coordinator managing HeaderBar, Sidebar, Paned workspace, PDF preview, and worker events.
#[derive(Clone)]
pub struct MainWindow {
    window: gtk4::ApplicationWindow,
    editor: EditorPane,
    pdf_view: PdfViewerPane,
    sidebar: ProjectSidebar,
    outer_paned: gtk4::Paned,
    left_pane: gtk4::Box,
    diagnostics: DiagnosticsPanel,
    status_label: gtk4::Label,
    build_spinner: gtk4::Spinner,
    sidebar_toggle_btn: gtk4::ToggleButton,
    diag_toggle_btn: gtk4::ToggleButton,
    quick_export_btn: gtk4::Button,
    auto_export_btn: gtk4::ToggleButton,
    split_btn: gtk4::ToggleButton,
    editor_only_btn: gtk4::ToggleButton,
    viewer_only_btn: gtk4::ToggleButton,
    syncing_layout: Rc<Cell<bool>>,
    syncing_sidebar: Rc<Cell<bool>>,
    saved_sidebar_width: Rc<Cell<i32>>,
    last_internal_save: Rc<Cell<Option<Instant>>>,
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
        let (initial_engine_idx, initial_auto_compile) = {
            let st = state.borrow();
            (st.engine.dropdown_index(), st.auto_compile)
        };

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

        let sidebar_toggle_btn = gtk4::ToggleButton::builder()
            .label("Files")
            .active(false)
            .tooltip_text("Toggle Project Sidebar (Ctrl+\\)")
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
        engine_dropdown.set_selected(initial_engine_idx);
        engine_dropdown.set_tooltip_text(Some("Select LaTeX compiler engine"));

        let auto_compile_btn = gtk4::ToggleButton::builder()
            .label("Auto")
            .active(initial_auto_compile)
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
        header.pack_start(&sidebar_toggle_btn);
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

        let controller_slot: Rc<RefCell<Option<MainWindow>>> = Rc::new(RefCell::new(None));

        let slot_diag = Rc::clone(&controller_slot);
        let diagnostics = DiagnosticsPanel::new(move |file, line| {
            let mw = { slot_diag.borrow().clone() };
            if let Some(mw) = mw {
                mw.open_file_in_editor(&file, Some(line.max(1)), true);
            }
        });

        let slot_inv = Rc::clone(&controller_slot);
        let pdf_view =
            PdfViewerPane::new(layout_mode == LayoutMode::ViewerOnly, move |page, x, y| {
                let mw = { slot_inv.borrow().clone() };
                if let Some(mw) = mw {
                    mw.dispatch_inverse_sync(page, x, y);
                }
            });

        let slot_sb_open = Rc::clone(&controller_slot);
        let slot_sb_folder = Rc::clone(&controller_slot);
        let slot_sb_root = Rc::clone(&controller_slot);
        let sidebar = ProjectSidebar::new(
            move |path| {
                let mw = { slot_sb_open.borrow().clone() };
                if let Some(mw) = mw {
                    if is_editable_source_file(&path) {
                        mw.open_file_in_editor(&path, None, true);
                    } else {
                        mw.set_status(&format!("Asset file: {}", path.display()));
                    }
                }
            },
            move || {
                let mw = { slot_sb_folder.borrow().clone() };
                if let Some(mw) = mw {
                    mw.prompt_open_folder();
                }
            },
            move |new_root| {
                let mw = { slot_sb_root.borrow().clone() };
                if let Some(mw) = mw {
                    mw.set_main_root_tex(&new_root);
                }
            },
        );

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

        let outer_paned = gtk4::Paned::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .wide_handle(true)
            .hexpand(true)
            .vexpand(true)
            .start_child(sidebar.widget())
            .end_child(&paned)
            .position(DEFAULT_SIDEBAR_WIDTH)
            .shrink_start_child(true)
            .resize_start_child(false)
            .build();

        let root_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .build();
        root_box.append(&outer_paned);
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
            sidebar,
            outer_paned,
            left_pane,
            diagnostics,
            status_label,
            build_spinner,
            sidebar_toggle_btn,
            diag_toggle_btn,
            quick_export_btn,
            auto_export_btn,
            split_btn,
            editor_only_btn,
            viewer_only_btn,
            syncing_layout: Rc::new(Cell::new(false)),
            syncing_sidebar: Rc::new(Cell::new(false)),
            saved_sidebar_width: Rc::new(Cell::new(DEFAULT_SIDEBAR_WIDTH)),
            last_internal_save: Rc::new(Cell::new(None)),
            state,
            cmd_tx,
            debounce_source: Rc::new(RefCell::new(None)),
        };

        *controller_slot.borrow_mut() = Some(controller.clone());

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
            let has_root = { controller.state.borrow().root_tex.is_some() };
            if has_root {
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
            if this.editor.is_loading() {
                return;
            }
            let modified = buf.is_modified();
            {
                this.state.borrow_mut().dirty = modified;
            }
            this.refresh_title();
        });

        let this = self.clone();
        self.editor.buffer().connect_changed(move |_| {
            if this.editor.is_loading() {
                return;
            }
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
            {
                this.state.borrow_mut().engine = engine;
            }
            this.set_status(&format!("Compiler engine set to {}", engine.latexmk_flag()));
        });

        let this = self.clone();
        auto_compile_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            {
                this.state.borrow_mut().auto_compile = active;
            }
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
            let custom = {
                let mut st = this.state.borrow_mut();
                st.auto_export_pdf = enabled;
                st.custom_pdf_output.clone()
            };
            if enabled {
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
        self.sidebar_toggle_btn.connect_toggled(move |btn| {
            if !this.syncing_sidebar.get() {
                this.set_sidebar_visible(btn.is_active());
            }
        });

        let this = self.clone();
        self.diag_toggle_btn.connect_toggled(move |btn| {
            let visible = btn.is_active();
            {
                this.state.borrow_mut().diagnostics_visible = visible;
            }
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
        let sidebar_cb = self.clone();
        let fwd_sync_cb = self.clone();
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
                on_toggle_sidebar: Box::new(move || {
                    let next = { !sidebar_cb.state.borrow().sidebar_visible };
                    sidebar_cb.set_sidebar_visible(next);
                }),
                on_forward_sync: Box::new(move || fwd_sync_cb.dispatch_forward_sync()),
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
            let allow = { *allow_close_handler.borrow() };
            if allow || !this.editor.is_modified() {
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

    fn set_sidebar_visible(&self, visible: bool) {
        self.syncing_sidebar.set(true);
        let currently_visible = { self.sidebar.widget().is_visible() };
        if !visible && currently_visible {
            let pos = self.outer_paned.position();
            if pos > 40 {
                self.saved_sidebar_width.set(pos);
            }
        }
        {
            self.state.borrow_mut().sidebar_visible = visible;
        }
        self.sidebar.widget().set_visible(visible);
        if visible {
            self.outer_paned
                .set_position(self.saved_sidebar_width.get().max(200));
        }
        self.sidebar_toggle_btn.set_active(visible);
        self.syncing_sidebar.set(false);
    }

    fn apply_layout_mode(&self, mode: LayoutMode) {
        self.syncing_layout.set(true);
        {
            self.state.borrow_mut().layout_mode = mode;
        }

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
        let candidate = { self.state.borrow().expected_build_pdf() };
        if let Some(pdf_path) = candidate
            && pdf_path.is_file()
        {
            match self.pdf_view.reload_pdf(&pdf_path) {
                Ok(pages) => {
                    let synctex = pdf_path.with_extension("synctex.gz");
                    {
                        let mut st = self.state.borrow_mut();
                        st.last_pdf_path = Some(pdf_path);
                        st.last_synctex_path = synctex.is_file().then_some(synctex);
                    }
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
                let is_stale = {
                    let mut st = self.state.borrow_mut();
                    if build_id < st.active_build_id {
                        true
                    } else {
                        st.build_status = BuildStatus::Building { build_id };
                        false
                    }
                };
                if is_stale {
                    return;
                }
                self.build_spinner.set_visible(true);
                self.build_spinner.set_spinning(true);
                self.set_status("Compiling with latexmk...");
            }
            AppEvent::BuildFinished(result) => {
                let is_stale = { result.build_id < self.state.borrow().active_build_id };
                if is_stale {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);

                let (errors, warnings) = self.diagnostics.set_diagnostics(&result.diagnostics);
                self.update_diagnostics_badge(errors, warnings);

                if result.success {
                    {
                        let mut st = self.state.borrow_mut();
                        st.build_status = BuildStatus::Succeeded {
                            warning_count: warnings,
                        };
                        st.last_synctex_path = result.synctex_path.clone();
                        if let Some(ref pdf_path) = result.pdf_path {
                            st.last_pdf_path = Some(pdf_path.clone());
                        }
                    }

                    if errors == 0 && warnings == 0 {
                        self.diagnostics.set_visible(false);
                    }

                    let mut status_msg = format!(
                        "Build succeeded in {} ms ({warnings} warnings)",
                        result.duration_ms
                    );

                    if let Some(ref pdf_path) = result.pdf_path {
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
                    {
                        self.state.borrow_mut().build_status = BuildStatus::Failed {
                            error_count: errors.max(1),
                        };
                    }
                    self.diagnostics.set_visible(true);
                    self.set_status(&format!(
                        "Build failed ({errors} errors, {warnings} warnings) in {} ms",
                        result.duration_ms
                    ));
                }
            }
            AppEvent::BuildCancelled { build_id } => {
                let is_stale = {
                    let mut st = self.state.borrow_mut();
                    if build_id < st.active_build_id {
                        true
                    } else {
                        st.build_status = BuildStatus::Idle;
                        false
                    }
                };
                if is_stale {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);
                self.set_status("Build cancelled");
            }
            AppEvent::BuildTimedOut {
                build_id,
                timeout_secs,
            } => {
                let is_stale = {
                    let mut st = self.state.borrow_mut();
                    if build_id < st.active_build_id {
                        true
                    } else {
                        st.build_status = BuildStatus::Failed { error_count: 1 };
                        false
                    }
                };
                if is_stale {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);
                self.set_status(&format!(
                    "Build timed out after {timeout_secs}s and was terminated"
                ));
            }
            AppEvent::BuildFailedToSpawn { build_id, reason } => {
                let is_stale = {
                    let mut st = self.state.borrow_mut();
                    if build_id < st.active_build_id {
                        true
                    } else {
                        st.build_status = BuildStatus::Failed { error_count: 1 };
                        false
                    }
                };
                if is_stale {
                    return;
                }
                self.build_spinner.set_spinning(false);
                self.build_spinner.set_visible(false);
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
            AppEvent::ForwardSyncResolved(result) => {
                let is_editor_only = { self.state.borrow().layout_mode == LayoutMode::EditorOnly };
                if is_editor_only {
                    self.apply_layout_mode(LayoutMode::Split);
                }
                let page = result.primary.page;
                self.pdf_view.scroll_to_and_highlight(&result);
                self.set_status(&format!("Forward SyncTeX -> Page {page}"));
            }
            AppEvent::InverseSyncResolved(target) => {
                let is_viewer_only = { self.state.borrow().layout_mode == LayoutMode::ViewerOnly };
                if is_viewer_only {
                    self.apply_layout_mode(LayoutMode::Split);
                }
                if target.file.is_file() {
                    self.open_file_in_editor(&target.file, Some(target.line), true);
                    self.set_status(&format!(
                        "Inverse SyncTeX -> {}:{}",
                        target.file.display(),
                        target.line
                    ));
                } else {
                    self.set_status(&format!(
                        "Inverse SyncTeX target not found: {}",
                        target.file.display()
                    ));
                }
            }
            AppEvent::SyncTexError(reason) => {
                self.set_status(&format!("SyncTeX: {reason}"));
            }
            AppEvent::ProjectFilesChanged { paths } => {
                self.sync_sidebar_from_state();

                let recently_saved = self.last_internal_save.get().is_some_and(|ts| {
                    ts.elapsed() < Duration::from_millis(SELF_SAVE_WATCH_SUPPRESS_MS)
                });

                if recently_saved {
                    return;
                }

                let (should_rebuild, active_file) = {
                    let st = self.state.borrow();
                    let rebuild = st.auto_compile
                        && st.root_tex.is_some()
                        && paths.iter().any(|p| is_compilable_project_file(p));
                    (rebuild, st.active_file.clone())
                };

                if should_rebuild {
                    // Reload active buffer from disk only if it has no unsaved local edits.
                    // The state borrow above has already dropped before calling `load_file`.
                    if !self.editor.is_modified()
                        && let Some(active) = active_file
                        && paths.iter().any(|p| paths_equivalent(p, &active))
                    {
                        let _ = self.editor.load_file(&active);
                    }
                    self.dispatch_build();
                }
            }
        }
    }

    fn dispatch_forward_sync(&self) {
        let sync_req = {
            let st = self.state.borrow();
            let pdf_path = st.last_pdf_path.clone().or_else(|| st.expected_build_pdf());
            let source_file = st.active_file.clone();
            let project_root = st
                .root_tex
                .as_deref()
                .and_then(|p| p.parent())
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .or_else(|| st.project_dir.clone())
                .unwrap_or_else(|| PathBuf::from("."));
            (pdf_path, source_file, project_root)
        };

        let Some(pdf_path) = sync_req.0 else {
            self.set_status("Compile the document before using Forward SyncTeX (Ctrl+J)");
            return;
        };
        let Some(source_file) = sync_req.1 else {
            self.set_status("Open or save a .tex file before using Forward SyncTeX");
            return;
        };

        let (line, column) = self.editor.cursor_position();
        if let Err(err) = self
            .cmd_tx
            .try_send(AppCommand::ForwardSync(SyncTexForwardRequest {
                pdf_path,
                project_root: sync_req.2,
                source_file,
                line,
                column,
            }))
        {
            self.set_status(&format!("Failed to queue Forward SyncTeX: {err}"));
        }
    }

    fn dispatch_inverse_sync(&self, page: usize, x: f64, y: f64) {
        let (pdf_path, project_root) = {
            let st = self.state.borrow();
            let pdf_path = st.last_pdf_path.clone().or_else(|| st.expected_build_pdf());
            let project_root = st
                .root_tex
                .as_deref()
                .and_then(|p| p.parent())
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .or_else(|| st.project_dir.clone())
                .unwrap_or_else(|| PathBuf::from("."));
            (pdf_path, project_root)
        };

        let Some(pdf_path) = pdf_path else {
            return;
        };

        if let Err(err) = self
            .cmd_tx
            .try_send(AppCommand::InverseSync(SyncTexInverseRequest {
                pdf_path,
                project_root,
                page,
                x,
                y,
            }))
        {
            self.set_status(&format!("Failed to queue Inverse SyncTeX: {err}"));
        }
    }

    fn set_main_root_tex(&self, path: &Path) {
        if !path.is_file() {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            st.root_tex = Some(path.to_path_buf());
            st.last_pdf_path = None;
            st.last_synctex_path = None;
        }
        self.sync_sidebar_from_state();
        self.refresh_export_tooltip();
        self.try_load_existing_build_pdf();
        self.set_status(&format!("Main root set to {}", path.display()));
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
        let can_schedule = {
            let st = self.state.borrow();
            st.auto_compile && st.root_tex.is_some() && st.active_file.is_some()
        };
        if !can_schedule || !self.editor.is_modified() {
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

        let active_path = { self.state.borrow().active_file.clone() };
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
        let active_path = { self.state.borrow().active_file.clone() };
        if let Some(path) = active_path {
            if self.editor.is_modified() && !self.write_to_path(&path) {
                return;
            }
            self.dispatch_build();
        }
    }

    fn dispatch_build(&self) {
        let maybe_req = {
            let mut st = self.state.borrow_mut();
            let root = st.root_tex.clone().or_else(|| st.active_file.clone());
            root.map(|root_tex| {
                let build_id = st.next_build_id();
                (root_tex, st.engine, build_id)
            })
        };

        let Some((root_tex, engine, build_id)) = maybe_req else {
            self.set_status("Save a .tex file before building");
            return;
        };

        let request = BuildRequest::new(build_id, root_tex, engine);
        if let Err(err) = self.cmd_tx.try_send(AppCommand::StartBuild(request)) {
            self.set_status(&format!("Failed to queue build: {err}"));
        }
    }

    fn current_exportable_pdf(&self) -> Option<PathBuf> {
        let (last_pdf, expected_pdf) = {
            let st = self.state.borrow();
            (st.last_pdf_path.clone(), st.expected_build_pdf())
        };
        if let Some(p) = last_pdf
            && p.is_file()
        {
            return Some(p);
        }
        expected_pdf.filter(|p| p.is_file())
    }

    fn trigger_quick_export(&self) {
        let Some(source_pdf) = self.current_exportable_pdf() else {
            self.set_status("No compiled PDF available yet; press Ctrl+B to build first");
            return;
        };
        let dest = { self.state.borrow().resolve_quick_export_destination() };
        let Some(destination_pdf) = dest else {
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
                {
                    this.state.borrow_mut().custom_pdf_output = Some(path.clone());
                }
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
        let dest = { self.state.borrow().resolve_quick_export_destination() };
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
                self.open_folder(&path);
            } else {
                self.open_path(&path, false);
            }
        } else {
            self.editor.clear_new();
            {
                let mut st = self.state.borrow_mut();
                st.set_active_file(Some(path.clone()));
                st.dirty = false;
            }
            self.sync_sidebar_and_watcher();
            self.refresh_title();
            self.refresh_export_tooltip();
            self.set_status(&format!("New file: {}", path.display()));
        }
    }

    fn open_folder(&self, dir: &Path) {
        let abs_dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let main_candidate = abs_dir.join("main.tex");
        let root_tex = if main_candidate.is_file() {
            Some(main_candidate)
        } else {
            find_first_tex_in_dir(&abs_dir)
        };

        {
            let mut st = self.state.borrow_mut();
            st.project_dir = Some(abs_dir.clone());
            st.root_tex = root_tex.clone();
            st.last_pdf_path = None;
            st.last_synctex_path = None;
        }

        if let Some(ref tex) = root_tex {
            self.open_path(tex, true);
        } else {
            self.sync_sidebar_and_watcher();
        }
        self.set_sidebar_visible(true);
        self.set_status(&format!("Opened project folder {}", abs_dir.display()));
    }

    fn prompt_open_folder(&self) {
        let dialog = gtk4::FileDialog::builder()
            .title("Open LaTeX Project Folder")
            .modal(true)
            .build();

        let current_dir = { self.state.borrow().project_dir.clone() };
        if let Some(dir) = current_dir
            && dir.is_dir()
        {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }

        let this = self.clone();
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(folder) = res
                && let Some(path) = folder.path()
            {
                if this.editor.is_modified() {
                    let this_inner = this.clone();
                    this.confirm_discard_or_save(
                        "Save changes before opening project folder?",
                        move || {
                            this_inner.open_folder(&path);
                        },
                    );
                } else {
                    this.open_folder(&path);
                }
            }
        });
    }

    fn open_file_in_editor(&self, path: &Path, jump_line: Option<u32>, preserve_root: bool) {
        let already_active = {
            self.state
                .borrow()
                .active_file
                .as_deref()
                .is_some_and(|act| paths_equivalent(act, path))
        };

        if already_active {
            if let Some(line) = jump_line {
                self.editor.jump_to_line(line);
            }
            return;
        }

        let target = path.to_path_buf();
        if self.editor.is_modified() {
            let this = self.clone();
            self.confirm_discard_or_save("Save changes before switching files?", move || {
                this.open_path(&target, preserve_root);
                if let Some(line) = jump_line {
                    this.editor.jump_to_line(line);
                }
            });
        } else {
            self.open_path(&target, preserve_root);
            if let Some(line) = jump_line {
                self.editor.jump_to_line(line);
            }
        }
    }

    fn open_path(&self, path: &Path, preserve_root: bool) {
        self.cancel_debounce_timer();
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match self.editor.load_file(&canonical) {
            Ok(()) => {
                {
                    let mut st = self.state.borrow_mut();
                    if st.project_dir.is_none() || !preserve_root {
                        st.project_dir = canonical
                            .parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .map(PathBuf::from);
                    }
                    if !preserve_root || st.root_tex.is_none() {
                        st.root_tex = Some(canonical.clone());
                        st.last_pdf_path = None;
                        st.last_synctex_path = None;
                    }
                    st.active_file = Some(canonical.clone());
                    st.dirty = false;
                }

                self.sync_sidebar_and_watcher();
                self.refresh_title();
                self.refresh_export_tooltip();
                if !preserve_root {
                    self.try_load_existing_build_pdf();
                }
                self.set_status(&format!("Opened {}", canonical.display()));
            }
            Err(err) => {
                self.set_status(&err.to_string());
            }
        }
    }

    fn sync_sidebar_from_state(&self) {
        let (dir, root_tex, active_file) = {
            let st = self.state.borrow();
            (
                st.project_dir.clone(),
                st.root_tex.clone(),
                st.active_file.clone(),
            )
        };
        self.sidebar
            .set_project(dir.as_deref(), root_tex.as_deref(), active_file.as_deref());
    }

    fn sync_sidebar_and_watcher(&self) {
        self.sync_sidebar_from_state();
        let dir_opt = { self.state.borrow().project_dir.clone() };
        if let Some(dir) = dir_opt {
            let _ = self
                .cmd_tx
                .try_send(AppCommand::WatchProject { root_dir: dir });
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

        let current_dir = { self.state.borrow().project_dir.clone() };
        if let Some(dir) = current_dir
            && dir.is_dir()
        {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }

        let this = self.clone();
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                let in_project = {
                    this.state
                        .borrow()
                        .project_dir
                        .as_deref()
                        .is_some_and(|dir| path.starts_with(dir))
                };
                this.open_path(&path, in_project);
            }
        });
    }

    fn save_current_or_prompt(&self) {
        self.cancel_debounce_timer();
        let active_path = { self.state.borrow().active_file.clone() };
        if let Some(path) = active_path {
            if self.write_to_path(&path) {
                let auto_compile = { self.state.borrow().auto_compile };
                if auto_compile {
                    self.dispatch_build();
                }
            }
        } else {
            self.prompt_save_as();
        }
    }

    fn save_current_then(&self, on_saved: Rc<dyn Fn() + 'static>) {
        let active_path = { self.state.borrow().active_file.clone() };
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

        let active_opt = { self.state.borrow().active_file.clone() };
        if let Some(active) = active_opt {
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
        self.last_internal_save.set(Some(Instant::now()));
        match self.editor.save_file(path) {
            Ok(()) => {
                {
                    let mut st = self.state.borrow_mut();
                    st.set_active_file(Some(path.to_path_buf()));
                    st.dirty = false;
                }
                self.sync_sidebar_and_watcher();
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
        let title = { self.state.borrow().window_title() };
        self.window.set_title(Some(&title));
    }

    fn set_status(&self, msg: &str) {
        self.status_label.set_label(msg);
    }
}

fn find_first_tex_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"))
        })
        .collect();
    entries.sort();
    entries.into_iter().next()
}

fn paths_equivalent(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}
