use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gio, glib};

use crate::app::state::{AppState, LayoutMode};
use crate::ui::editor::EditorPane;
use crate::ui::shortcuts::{ShortcutHandlers, attach_window_shortcuts};

/// Thin GTK4 layout coordinator managing HeaderBar, Paned workspace, file dialogs, and shortcuts.
#[derive(Clone)]
pub struct MainWindow {
    window: gtk4::ApplicationWindow,
    editor: EditorPane,
    status_label: gtk4::Label,
    state: Rc<RefCell<AppState>>,
}

impl MainWindow {
    /// Builds and shows the main TeXIDE window for the active GTK application.
    pub fn build(app: &gtk4::Application, initial_file: Option<PathBuf>, layout_mode: LayoutMode) {
        let state = Rc::new(RefCell::new(AppState::new(
            layout_mode,
            initial_file.clone(),
        )));
        let editor = EditorPane::new();

        let status_label = gtk4::Label::builder()
            .label("Ready")
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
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

        let header = gtk4::HeaderBar::new();
        header.pack_start(&open_btn);
        header.pack_start(&save_btn);
        header.pack_start(&save_as_btn);

        let initial_layout = state.borrow().layout_mode;
        let pdf_placeholder = Self::build_pdf_placeholder(initial_layout);

        let paned = gtk4::Paned::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .wide_handle(true)
            .hexpand(true)
            .vexpand(true)
            .start_child(editor.widget())
            .end_child(&pdf_placeholder)
            .position(640)
            .build();

        if initial_layout == LayoutMode::ViewerOnly {
            editor.widget().set_visible(false);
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
            status_label,
            state,
        };

        controller.wire_signals(&open_btn, &save_btn, &save_as_btn);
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
                _ => "Compile & native Poppler HiDPI PDF viewer arrive in Phases 2–3.",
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
    ) {
        let this = self.clone();
        self.editor.buffer().connect_modified_changed(move |buf| {
            this.state.borrow_mut().dirty = buf.is_modified();
            this.refresh_title();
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
        let open_cb = this.clone();
        let save_cb = this.clone();
        let save_as_cb = this.clone();
        let find_cb = this.clone();
        let replace_cb = this.clone();
        let escape_cb = this.clone();

        attach_window_shortcuts(
            &self.window,
            ShortcutHandlers {
                on_open: Box::new(move || open_cb.prompt_open_file()),
                on_save: Box::new(move || save_cb.save_current_or_prompt()),
                on_save_as: Box::new(move || save_as_cb.prompt_save_as()),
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
                return glib::Propagation::Proceed;
            }

            let allow_flag = Rc::clone(&allow_close_handler);
            let win_clone = win.clone();
            this.confirm_discard_or_save("Save changes before closing?", move || {
                *allow_flag.borrow_mut() = true;
                win_clone.close();
            });
            glib::Propagation::Stop
        });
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
            // Nonexistent CLI path binds the buffer to that target path for Save.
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
        match self.editor.load_file(path) {
            Ok(()) => {
                let mut st = self.state.borrow_mut();
                st.set_active_file(Some(path.to_path_buf()));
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
        let active_path = self.state.borrow().active_file.clone();
        if let Some(path) = active_path {
            self.write_to_path(&path);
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
