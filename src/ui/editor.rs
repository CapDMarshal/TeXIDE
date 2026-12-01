use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use sourceview5::prelude::*;
use thiserror::Error;

use crate::lsp::texlab::CompletionCandidate;

/// Errors returned by editor file I/O operations.
#[derive(Debug, Error)]
pub enum EditorError {
    #[error("failed to read '{path}': {source}")]
    ReadFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to write '{path}': {source}")]
    WriteFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Self-contained `GtkSourceView 5` LaTeX editor pane with Find & Replace, theme/font styling,
/// and lightweight LSP completion popup.
#[derive(Clone)]
pub struct EditorPane {
    root: gtk4::Box,
    view: sourceview5::View,
    buffer: sourceview5::Buffer,
    font_css: gtk4::CssProvider,
    color_scheme_override: Rc<RefCell<Option<String>>>,
    search_settings: sourceview5::SearchSettings,
    search_context: sourceview5::SearchContext,
    find_revealer: gtk4::Revealer,
    find_entry: gtk4::SearchEntry,
    replace_row: gtk4::Box,
    replace_entry: gtk4::Entry,
    match_label: gtk4::Label,
    completion_popover: gtk4::Popover,
    completion_scroll: gtk4::ScrolledWindow,
    completion_list: gtk4::ListBox,
    completion_raw_items: Rc<RefCell<Vec<CompletionCandidate>>>,
    completion_items: Rc<RefCell<Vec<CompletionCandidate>>>,
    completion_active: Rc<Cell<bool>>,
    completion_suppressed: Rc<Cell<bool>>,
    completion_inserting: Rc<Cell<bool>>,
    loading: Rc<Cell<bool>>,
}

impl EditorPane {
    /// Constructs a new LaTeX-configured `GtkSourceView 5` pane with Find & Replace controls.
    pub fn new() -> Self {
        let buffer = sourceview5::Buffer::new(None::<&gtk4::TextTagTable>);
        let lang_manager = sourceview5::LanguageManager::default();
        if let Some(latex_lang) = lang_manager.language("latex") {
            buffer.set_language(Some(&latex_lang));
        }
        buffer.set_highlight_syntax(true);

        let color_scheme_override: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        apply_preferred_style_scheme(&buffer, None);

        if let Some(settings) = gtk4::Settings::default() {
            let buf_dark = buffer.clone();
            let ov_dark = Rc::clone(&color_scheme_override);
            settings.connect_gtk_application_prefer_dark_theme_notify(move |_| {
                let ov = { ov_dark.borrow().clone() };
                apply_preferred_style_scheme(&buf_dark, ov.as_deref());
            });
            let buf_theme = buffer.clone();
            let ov_theme = Rc::clone(&color_scheme_override);
            settings.connect_gtk_theme_name_notify(move |_| {
                let ov = { ov_theme.borrow().clone() };
                apply_preferred_style_scheme(&buf_theme, ov.as_deref());
            });
        }

        let view = sourceview5::View::with_buffer(&buffer);
        view.set_show_line_numbers(true);
        view.set_auto_indent(true);
        view.set_indent_width(2);
        view.set_tab_width(2);
        view.set_insert_spaces_instead_of_tabs(true);
        view.set_smart_backspace(true);
        view.set_highlight_current_line(true);
        view.set_monospace(true);
        view.set_wrap_mode(gtk4::WrapMode::WordChar);
        view.set_vexpand(true);
        view.set_hexpand(true);
        view.add_css_class("texide-editor");

        let font_css = gtk4::CssProvider::new();
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &font_css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let completion_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .activate_on_single_click(true)
            .hexpand(true)
            .can_focus(false)
            .focusable(false)
            .focus_on_click(false)
            .build();
        let completion_scroll = gtk4::ScrolledWindow::builder()
            .min_content_width(260)
            .max_content_width(420)
            .min_content_height(36)
            .max_content_height(240)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .can_focus(false)
            .focusable(false)
            .child(&completion_list)
            .build();
        let completion_popover = gtk4::Popover::builder()
            .autohide(false)
            .can_focus(false)
            .focusable(false)
            .has_arrow(false)
            .position(gtk4::PositionType::Bottom)
            .child(&completion_scroll)
            .build();
        completion_popover.set_parent(&view);

        let scrolled = gtk4::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&view)
            .build();

        let search_settings = sourceview5::SearchSettings::new();
        search_settings.set_wrap_around(true);
        search_settings.set_case_sensitive(false);

        let search_context = sourceview5::SearchContext::new(&buffer, Some(&search_settings));
        search_context.set_highlight(true);

        let find_entry = gtk4::SearchEntry::builder()
            .placeholder_text("Find...")
            .hexpand(true)
            .build();
        let match_label = gtk4::Label::builder()
            .label("")
            .width_chars(9)
            .xalign(0.5)
            .build();
        let prev_btn = gtk4::Button::from_icon_name("go-up-symbolic");
        prev_btn.set_tooltip_text(Some("Previous match"));
        let next_btn = gtk4::Button::from_icon_name("go-down-symbolic");
        next_btn.set_tooltip_text(Some("Next match"));
        let case_btn = gtk4::ToggleButton::builder()
            .label("Aa")
            .tooltip_text("Match case")
            .build();
        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.set_tooltip_text(Some("Close Find & Replace (Esc)"));

        let find_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        find_row.append(&find_entry);
        find_row.append(&match_label);
        find_row.append(&prev_btn);
        find_row.append(&next_btn);
        find_row.append(&case_btn);
        find_row.append(&close_btn);

        let replace_entry = gtk4::Entry::builder()
            .placeholder_text("Replace with...")
            .hexpand(true)
            .build();
        let replace_btn = gtk4::Button::with_label("Replace");
        let replace_all_btn = gtk4::Button::with_label("Replace All");

        let replace_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .visible(false)
            .build();
        replace_row.append(&replace_entry);
        replace_row.append(&replace_btn);
        replace_row.append(&replace_all_btn);

        let bar_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(8)
            .margin_end(8)
            .build();
        bar_box.append(&find_row);
        bar_box.append(&replace_row);

        let find_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideUp)
            .reveal_child(false)
            .child(&bar_box)
            .build();

        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        root.append(&scrolled);
        root.append(&find_revealer);

        let pane = Self {
            root,
            view,
            buffer,
            font_css,
            color_scheme_override,
            search_settings,
            search_context,
            find_revealer,
            find_entry,
            replace_row,
            replace_entry,
            match_label,
            completion_popover,
            completion_scroll,
            completion_list,
            completion_raw_items: Rc::new(RefCell::new(Vec::new())),
            completion_items: Rc::new(RefCell::new(Vec::new())),
            completion_active: Rc::new(Cell::new(false)),
            completion_suppressed: Rc::new(Cell::new(false)),
            completion_inserting: Rc::new(Cell::new(false)),
            loading: Rc::new(Cell::new(false)),
        };

        pane.wire_search_signals(
            &prev_btn,
            &next_btn,
            &case_btn,
            &close_btn,
            &replace_btn,
            &replace_all_btn,
        );
        pane.wire_completion_signals();
        pane
    }

    fn wire_completion_signals(&self) {
        let pane = self.clone();
        self.completion_list.connect_row_activated(move |_, row| {
            let Ok(idx) = usize::try_from(row.index()) else {
                return;
            };
            let candidate = { pane.completion_items.borrow().get(idx).cloned() };
            if let Some(item) = candidate {
                pane.accept_completion_candidate(&item);
            } else {
                pane.hide_completions();
            }
        });

        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let pane_key = self.clone();
        key_ctrl.connect_key_pressed(move |_, key, _keycode, modifiers| {
            if !pane_key.completion_popover.is_visible() {
                return glib::Propagation::Proceed;
            }
            if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                || modifiers.contains(gdk::ModifierType::ALT_MASK)
            {
                return glib::Propagation::Proceed;
            }

            match key {
                gdk::Key::Down | gdk::Key::KP_Down => {
                    pane_key.move_completion_selection(1);
                    glib::Propagation::Stop
                }
                gdk::Key::Up | gdk::Key::KP_Up => {
                    pane_key.move_completion_selection(-1);
                    glib::Propagation::Stop
                }
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab | gdk::Key::Return | gdk::Key::KP_Enter => {
                    if pane_key.accept_selected_completion() {
                        glib::Propagation::Stop
                    } else {
                        pane_key.hide_completions();
                        glib::Propagation::Proceed
                    }
                }
                gdk::Key::Escape => {
                    pane_key.dismiss_completions_by_user();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.view.add_controller(key_ctrl);

        let focus_ctrl = gtk4::EventControllerFocus::new();
        let pane_focus = self.clone();
        focus_ctrl.connect_leave(move |_| {
            pane_focus.hide_completions();
        });
        self.view.add_controller(focus_ctrl);

        let pane_cursor = self.clone();
        self.buffer.connect_cursor_position_notify(move |_| {
            if pane_cursor.loading.get() || pane_cursor.completion_inserting.get() {
                return;
            }
            if pane_cursor.completion_popover.is_visible()
                && pane_cursor.active_completion_prefix().is_none()
            {
                pane_cursor.hide_completions();
            }
        });
    }

    fn wire_search_signals(
        &self,
        prev_btn: &gtk4::Button,
        next_btn: &gtk4::Button,
        case_btn: &gtk4::ToggleButton,
        close_btn: &gtk4::Button,
        replace_btn: &gtk4::Button,
        replace_all_btn: &gtk4::Button,
    ) {
        let pane = self.clone();
        self.find_entry.connect_search_changed(move |entry| {
            let text = entry.text();
            if text.is_empty() {
                pane.search_settings.set_search_text(None);
                pane.match_label.set_label("");
            } else {
                pane.search_settings.set_search_text(Some(text.as_str()));
                pane.find_next_from_cursor(true);
            }
        });

        let pane = self.clone();
        self.find_entry.connect_activate(move |_| {
            pane.find_next();
        });

        let pane = self.clone();
        self.search_context
            .connect_occurrences_count_notify(move |_| {
                pane.refresh_match_label();
            });

        let pane = self.clone();
        next_btn.connect_clicked(move |_| {
            pane.find_next();
        });

        let pane = self.clone();
        prev_btn.connect_clicked(move |_| {
            pane.find_previous();
        });

        let settings = self.search_settings.clone();
        let pane = self.clone();
        case_btn.connect_toggled(move |btn| {
            settings.set_case_sensitive(btn.is_active());
            pane.refresh_match_label();
        });

        let pane = self.clone();
        close_btn.connect_clicked(move |_| {
            pane.hide_find();
        });

        let pane = self.clone();
        replace_btn.connect_clicked(move |_| {
            pane.replace_current();
        });

        let pane = self.clone();
        replace_all_btn.connect_clicked(move |_| {
            pane.replace_all();
        });
    }

    /// Returns the root GTK widget for embedding into the main paned layout.
    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    /// Returns the underlying `sourceview5::Buffer`.
    pub fn buffer(&self) -> &sourceview5::Buffer {
        &self.buffer
    }

    /// Moves keyboard focus into the `GtkSourceView 5` editor.
    pub fn focus(&self) {
        self.view.grab_focus();
    }

    /// Applies editor font family and point size via scoped CSS.
    pub fn apply_font(&self, family: &str, size_pt: u16) {
        let escaped = family.replace('"', "\\\"");
        let css = format!(
            ".texide-editor {{ font-family: \"{escaped}\", monospace; font-size: {size_pt}pt; }}"
        );
        self.font_css.load_from_string(&css);
    }

    /// Applies a `GtkSourceView 5` color scheme override, or follows system dark/light preference when `None`.
    pub fn apply_color_scheme(&self, scheme_override: Option<&str>) {
        {
            *self.color_scheme_override.borrow_mut() = scheme_override.map(str::to_string);
        }
        apply_preferred_style_scheme(&self.buffer, scheme_override);
    }

    /// Returns `true` while a programmatic buffer load is in progress.
    pub fn is_loading(&self) -> bool {
        self.loading.get()
    }

    /// Loads UTF-8 text from disk into the editor buffer and clears its modified flag.
    pub fn load_file(&self, path: &Path) -> Result<(), EditorError> {
        let contents = std::fs::read_to_string(path).map_err(|source| EditorError::ReadFailed {
            path: path.to_path_buf(),
            source,
        })?;
        self.hide_completions();
        self.completion_suppressed.set(false);
        self.loading.set(true);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(&contents);
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
        let start = self.buffer.start_iter();
        self.buffer.place_cursor(&start);
        self.loading.set(false);
        Ok(())
    }

    /// Clears the buffer to an empty, unmodified document.
    pub fn clear_new(&self) {
        self.hide_completions();
        self.completion_suppressed.set(false);
        self.loading.set(true);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text("");
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
        self.loading.set(false);
    }

    /// Writes the current buffer text to `path` and resets the modified flag.
    pub fn save_file(&self, path: &Path) -> Result<(), EditorError> {
        let text = self.text();
        std::fs::write(path, text.as_bytes()).map_err(|source| EditorError::WriteFailed {
            path: path.to_path_buf(),
            source,
        })?;
        self.buffer.set_modified(false);
        Ok(())
    }

    /// Returns the full text currently in the buffer.
    pub fn text(&self) -> String {
        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.buffer.text(&start, &end, true).to_string()
    }

    /// Returns `true` if the buffer has unsaved edits.
    pub fn is_modified(&self) -> bool {
        self.buffer.is_modified()
    }

    /// Returns the 1-based `(line, column)` of the editor's insert cursor (for SyncTeX).
    pub fn cursor_position(&self) -> (u32, u32) {
        let mark = self.buffer.get_insert();
        let iter = self.buffer.iter_at_mark(&mark);
        let line = u32::try_from(iter.line().max(0)).unwrap_or(0) + 1;
        let col = u32::try_from(iter.line_offset().max(0)).unwrap_or(0) + 1;
        (line, col)
    }

    /// Returns the 0-based `(line, character)` of the insert cursor (for LSP).
    pub fn cursor_lsp_position(&self) -> (u32, u32) {
        let mark = self.buffer.get_insert();
        let iter = self.buffer.iter_at_mark(&mark);
        let line = u32::try_from(iter.line().max(0)).unwrap_or(0);
        let col = u32::try_from(iter.line_offset().max(0)).unwrap_or(0);
        (line, col)
    }

    fn line_text_before_cursor(&self) -> String {
        let mark = self.buffer.get_insert();
        let cursor = self.buffer.iter_at_mark(&mark);
        let mut line_start = cursor;
        line_start.set_line_offset(0);
        self.buffer.text(&line_start, &cursor, false).to_string()
    }

    /// Returns the active completion query prefix before the cursor (`""` right after `\` or `\cmd{`),
    /// or `None` when the cursor is not inside a LaTeX completion context.
    pub fn active_completion_prefix(&self) -> Option<String> {
        let before = self.line_text_before_cursor();
        extract_completion_prefix(&before).map(str::to_string)
    }

    /// Returns `true` while the completion popover is currently visible.
    pub fn is_completion_visible(&self) -> bool {
        self.completion_popover.is_visible()
    }

    /// Arms completion state for a manual completion shortcut (`Ctrl+Space`).
    pub fn prepare_manual_completion(&self) {
        self.completion_suppressed.set(false);
        self.completion_active.set(true);
    }

    /// Updates completion filtering on buffer edits and returns `true` when `window.rs`
    /// should request updated candidates from `texlab`.
    pub fn handle_buffer_change_for_completion(&self) -> bool {
        if self.completion_inserting.get() {
            return false;
        }
        let before = self.line_text_before_cursor();
        let Some(query) = extract_completion_prefix(&before) else {
            self.completion_suppressed.set(false);
            self.hide_completions();
            return false;
        };

        if is_fresh_completion_trigger(&before) {
            self.completion_suppressed.set(false);
            self.completion_active.set(true);
            return true;
        }

        if self.completion_active.get() && !self.completion_suppressed.get() {
            self.apply_filtered_completions(query, true);
            return true;
        }

        false
    }

    /// Stores `texlab` completion candidates, filters & ranks them against the active prefix,
    /// and updates the non-focus-stealing completion popover.
    pub fn show_completions(&self, items: &[CompletionCandidate]) {
        if !self.completion_active.get() || self.completion_suppressed.get() || items.is_empty() {
            self.hide_completions();
            return;
        }

        let query = self.active_completion_prefix().unwrap_or_default();
        {
            *self.completion_raw_items.borrow_mut() = items.to_vec();
        }
        self.apply_filtered_completions(&query, false);
    }

    fn apply_filtered_completions(&self, query: &str, keep_active_if_empty: bool) {
        let filtered = {
            let raw = self.completion_raw_items.borrow();
            filter_and_rank_completions(&raw, query)
        };

        while let Some(child) = self.completion_list.first_child() {
            self.completion_list.remove(&child);
        }

        if filtered.is_empty() {
            {
                self.completion_items.borrow_mut().clear();
            }
            if !keep_active_if_empty {
                self.completion_active.set(false);
            }
            if self.completion_popover.is_visible() {
                self.completion_popover.popdown();
            }
            return;
        }

        let displayed: Vec<CompletionCandidate> = filtered.into_iter().take(30).collect();
        for item in &displayed {
            let label = gtk4::Label::builder()
                .label(&item.label)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .css_classes(["monospace"])
                .build();
            let row_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .margin_start(8)
                .margin_end(8)
                .margin_top(4)
                .margin_bottom(4)
                .hexpand(true)
                .can_focus(false)
                .focusable(false)
                .build();
            row_box.append(&label);

            if let Some(detail) = item
                .detail
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let detail_lbl = gtk4::Label::builder()
                    .label(detail)
                    .xalign(1.0)
                    .css_classes(["caption", "dim-label"])
                    .ellipsize(gtk4::pango::EllipsizeMode::End)
                    .max_width_chars(24)
                    .build();
                row_box.append(&detail_lbl);
            }

            let row = gtk4::ListBoxRow::new();
            row.set_can_focus(false);
            row.set_focusable(false);
            row.set_focus_on_click(false);
            row.set_child(Some(&row_box));
            self.completion_list.append(&row);
        }

        {
            *self.completion_items.borrow_mut() = displayed;
        }

        if let Some(first_row) = self.completion_list.row_at_index(0) {
            self.completion_list.select_row(Some(&first_row));
            self.completion_scroll.vadjustment().set_value(0.0);
        }

        let iter = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let loc = self.view.iter_location(&iter);
        let (wx, wy) =
            self.view
                .buffer_to_window_coords(gtk4::TextWindowType::Widget, loc.x(), loc.y());
        self.completion_popover
            .set_pointing_to(Some(&gtk4::gdk::Rectangle::new(
                wx,
                wy,
                1,
                loc.height().max(1),
            )));
        if !self.completion_popover.is_visible() {
            self.completion_popover.popup();
        }
    }

    fn move_completion_selection(&self, delta: i32) {
        let len = { self.completion_items.borrow().len() };
        if len == 0 {
            return;
        }
        let current = self
            .completion_list
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok())
            .unwrap_or(0);
        let next = if delta >= 0 {
            (current + 1) % len
        } else if current == 0 {
            len - 1
        } else {
            current - 1
        };
        if let Some(row) = self
            .completion_list
            .row_at_index(i32::try_from(next).unwrap_or(0))
        {
            self.completion_list.select_row(Some(&row));
            self.scroll_completion_row_into_view(&row);
        }
    }

    fn scroll_completion_row_into_view(&self, row: &gtk4::ListBoxRow) {
        let Some(bounds) = row.compute_bounds(&self.completion_list) else {
            return;
        };
        let vadj = self.completion_scroll.vadjustment();
        let row_top = f64::from(bounds.y());
        let row_bottom = row_top + f64::from(bounds.height());
        let view_top = vadj.value();
        let page_size = vadj.page_size();
        if row_top < view_top {
            vadj.set_value(row_top);
        } else if page_size > 0.0 && row_bottom > view_top + page_size {
            vadj.set_value(row_bottom - page_size);
        }
    }

    fn accept_selected_completion(&self) -> bool {
        let idx = self
            .completion_list
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok())
            .unwrap_or(0);
        let candidate = { self.completion_items.borrow().get(idx).cloned() };
        let Some(item) = candidate else {
            return false;
        };
        self.accept_completion_candidate(&item);
        true
    }

    fn accept_completion_candidate(&self, item: &CompletionCandidate) {
        self.completion_inserting.set(true);
        self.completion_suppressed.set(false);
        self.hide_completions();
        self.insert_completion(item);
        self.completion_inserting.set(false);
    }

    /// Dismisses completions on explicit `Esc` and keeps them suppressed until the next trigger.
    pub fn dismiss_completions_by_user(&self) -> bool {
        self.completion_suppressed.set(true);
        self.hide_completions()
    }

    /// Hides the completion popup if currently open, returning `true` if it was visible.
    pub fn hide_completions(&self) -> bool {
        let was_visible = self.completion_popover.is_visible();
        self.completion_active.set(false);
        {
            self.completion_raw_items.borrow_mut().clear();
            self.completion_items.borrow_mut().clear();
        }
        while let Some(child) = self.completion_list.first_child() {
            self.completion_list.remove(&child);
        }
        if was_visible {
            self.completion_popover.popdown();
        }
        was_visible
    }

    /// Inserts a snippet from the Help reference at the cursor (replacing any selection).
    pub fn insert_snippet(&self, snippet: &str) {
        self.completion_inserting.set(true);
        self.hide_completions();
        self.buffer.begin_user_action();
        self.buffer.delete_selection(true, true);
        let mut cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        self.buffer.insert(&mut cursor, snippet);
        if snippet.ends_with("{}") {
            cursor.backward_char();
            self.buffer.place_cursor(&cursor);
        }
        self.buffer.end_user_action();
        self.completion_inserting.set(false);
    }

    fn insert_completion(&self, item: &CompletionCandidate) {
        let text_to_insert = item.insert_text.as_deref().unwrap_or(&item.label);
        let cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let mut line_start = cursor;
        line_start.set_line_offset(0);
        let before = self.buffer.text(&line_start, &cursor, false);

        // Strip trailing token chars (and optional leading `\`) already typed by the user.
        let mut chars_to_remove = before
            .chars()
            .rev()
            .take_while(|&c| is_completion_token_char(c))
            .count();

        let remaining_len = before.chars().count().saturating_sub(chars_to_remove);
        if text_to_insert.starts_with('\\')
            && remaining_len > 0
            && before.chars().nth(remaining_len - 1) == Some('\\')
        {
            chars_to_remove += 1;
        }

        self.buffer.begin_user_action();
        let mut del_start = cursor;
        if chars_to_remove > 0 {
            del_start.backward_chars(i32::try_from(chars_to_remove).unwrap_or(0));
            let mut del_end = cursor;
            self.buffer.delete(&mut del_start, &mut del_end);
        }
        self.buffer.insert(&mut del_start, text_to_insert);
        self.buffer.end_user_action();
    }

    /// Moves the cursor to a 1-based line number and scrolls it into view.
    pub fn jump_to_line(&self, line: u32) {
        let target_line = line.saturating_sub(1) as i32;
        if let Some(mut iter) = self.buffer.iter_at_line(target_line) {
            self.buffer.place_cursor(&iter);
            self.view.scroll_to_iter(&mut iter, 0.15, false, 0.0, 0.5);
            self.view.grab_focus();
        }
    }

    /// Reveals the Find bar (and optionally the Replace row) and focuses the search input.
    pub fn show_find(&self, with_replace: bool) {
        self.replace_row.set_visible(with_replace);
        self.find_revealer.set_reveal_child(true);

        if let Some((start, end)) = self.buffer.selection_bounds() {
            let selected = self.buffer.text(&start, &end, false);
            if !selected.is_empty() && !selected.contains('\n') {
                self.find_entry.set_text(selected.as_str());
            }
        }
        self.find_entry.grab_focus();
        self.find_entry.select_region(0, -1);
    }

    /// Hides the Find & Replace bar and returns focus to the source editor.
    pub fn hide_find(&self) -> bool {
        if !self.find_revealer.reveals_child() {
            return false;
        }
        self.find_revealer.set_reveal_child(false);
        self.search_settings.set_search_text(None);
        self.match_label.set_label("");
        self.view.grab_focus();
        true
    }

    fn find_next(&self) {
        self.find_next_from_cursor(false);
    }

    fn find_next_from_cursor(&self, include_current_start: bool) {
        let start_at = if include_current_start {
            self.buffer
                .selection_bounds()
                .map(|(s, _)| s)
                .unwrap_or_else(|| self.buffer.iter_at_mark(&self.buffer.get_insert()))
        } else {
            self.buffer
                .selection_bounds()
                .map(|(_, e)| e)
                .unwrap_or_else(|| self.buffer.iter_at_mark(&self.buffer.get_insert()))
        };

        if let Some((mut match_start, match_end, _wrapped)) = self.search_context.forward(&start_at)
        {
            self.buffer.select_range(&match_start, &match_end);
            self.view
                .scroll_to_iter(&mut match_start, 0.15, false, 0.0, 0.5);
        }
        self.refresh_match_label();
    }

    fn find_previous(&self) {
        let start_at = self
            .buffer
            .selection_bounds()
            .map(|(s, _)| s)
            .unwrap_or_else(|| self.buffer.iter_at_mark(&self.buffer.get_insert()));

        if let Some((mut match_start, match_end, _wrapped)) =
            self.search_context.backward(&start_at)
        {
            self.buffer.select_range(&match_start, &match_end);
            self.view
                .scroll_to_iter(&mut match_start, 0.15, false, 0.0, 0.5);
        }
        self.refresh_match_label();
    }

    fn replace_current(&self) {
        let replacement = self.replace_entry.text();
        let (mut start, mut end) = match self.buffer.selection_bounds() {
            Some(bounds) => bounds,
            None => {
                self.find_next();
                return;
            }
        };

        if let Err(err) = self
            .search_context
            .replace(&mut start, &mut end, replacement.as_str())
        {
            glib::g_warning!("texide", "replace failed: {err}");
        }
        self.find_next();
    }

    fn replace_all(&self) {
        let replacement = self.replace_entry.text();
        if let Err(err) = self.search_context.replace_all(replacement.as_str()) {
            glib::g_warning!("texide", "replace_all failed: {err}");
        }
        self.refresh_match_label();
    }

    fn refresh_match_label(&self) {
        if self.search_settings.search_text().is_none() {
            self.match_label.set_label("");
            return;
        }
        let total = self.search_context.occurrences_count();
        if total < 0 {
            self.match_label.set_label("...");
        } else if total == 0 {
            self.match_label.set_label("0 matches");
        } else if let Some((start, end)) = self.buffer.selection_bounds() {
            let pos = self.search_context.occurrence_position(&start, &end);
            if pos > 0 {
                self.match_label.set_label(&format!("{pos} / {total}"));
            } else {
                self.match_label.set_label(&format!("{total} found"));
            }
        } else {
            self.match_label.set_label(&format!("{total} found"));
        }
    }
}

impl Default for EditorPane {
    fn default() -> Self {
        Self::new()
    }
}

/// Applies OS theme preference (`AppsUseLightTheme` on Windows) to GTK4 settings at startup.
pub fn apply_system_theme_preference() {
    #[cfg(windows)]
    {
        if std::env::var_os("GTK_THEME").is_none()
            && let Some(is_dark) = query_windows_apps_prefer_dark()
            && let Some(settings) = gtk4::Settings::default()
        {
            settings.set_gtk_application_prefer_dark_theme(is_dark);
        }
    }
}

/// Parses `reg query ... /v AppsUseLightTheme` stdout and returns `Some(is_dark)`.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_apps_use_light_theme(reg_stdout: &str) -> Option<bool> {
    for line in reg_stdout.lines() {
        if !line.contains("AppsUseLightTheme") {
            continue;
        }
        let token = line.split_whitespace().last()?;
        let val = if let Some(hex) = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            token.parse::<u32>().ok()?
        };
        return Some(val == 0);
    }
    None
}

#[cfg(windows)]
fn query_windows_apps_prefer_dark() -> Option<bool> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_apps_use_light_theme(&stdout)
}

fn prefers_dark_mode() -> bool {
    if let Some(settings) = gtk4::Settings::default() {
        if settings.is_gtk_application_prefer_dark_theme() {
            return true;
        }
        if let Some(theme_name) = settings.gtk_theme_name()
            && theme_name.to_ascii_lowercase().contains("dark")
        {
            return true;
        }
    }

    if let Ok(gtk_theme_env) = std::env::var("GTK_THEME")
        && gtk_theme_env.to_ascii_lowercase().contains("dark")
    {
        return true;
    }

    #[cfg(windows)]
    if let Some(is_dark) = query_windows_apps_prefer_dark() {
        return is_dark;
    }

    // Safely inspect desktop portal / GSettings schema without panicking if absent.
    if let Some(source) = gio::SettingsSchemaSource::default()
        && let Some(schema) = source.lookup("org.gnome.desktop.interface", true)
    {
        let gsettings = gio::Settings::new_full(&schema, gio::SettingsBackend::NONE, None);
        if schema.has_key("color-scheme") && gsettings.string("color-scheme") == "prefer-dark" {
            return true;
        }
        if schema.has_key("gtk-theme")
            && gsettings
                .string("gtk-theme")
                .to_ascii_lowercase()
                .contains("dark")
        {
            return true;
        }
    }

    false
}

fn apply_preferred_style_scheme(buffer: &sourceview5::Buffer, scheme_override: Option<&str>) {
    let scheme_manager = sourceview5::StyleSchemeManager::default();
    if let Some(id) = scheme_override
        && let Some(scheme) = scheme_manager.scheme(id)
    {
        buffer.set_style_scheme(Some(&scheme));
        return;
    }

    let candidates = if prefers_dark_mode() {
        ["Adwaita-dark", "oblivion", "cobalt", "solarized-dark"]
    } else {
        ["Adwaita", "classic", "tango", "solarized-light"]
    };

    for id in candidates {
        if let Some(scheme) = scheme_manager.scheme(id) {
            buffer.set_style_scheme(Some(&scheme));
            return;
        }
    }
}

const BRACED_COMPLETION_TRIGGERS: &[&str] = &[
    "\\cite{",
    "\\ref{",
    "\\eqref{",
    "\\pageref{",
    "\\autoref{",
    "\\cref{",
    "\\begin{",
    "\\end{",
    "\\input{",
    "\\include{",
    "\\usepackage{",
    "\\documentclass{",
    "\\bibliography{",
];

fn is_completion_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-' | '*')
}

fn has_odd_trailing_backslashes(s: &str) -> bool {
    s.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1
}

/// Returns `true` if the cursor sits right on a fresh completion trigger (`\` or `\cmd{`).
fn is_fresh_completion_trigger(line_before_cursor: &str) -> bool {
    has_odd_trailing_backslashes(line_before_cursor)
        || BRACED_COMPLETION_TRIGGERS
            .iter()
            .any(|trigger| line_before_cursor.ends_with(trigger))
}

/// Extracts the active identifier query following `\` or a braced completion trigger.
pub fn extract_completion_prefix(line_before_cursor: &str) -> Option<&str> {
    let token_start = line_before_cursor
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_completion_token_char(c))
        .last()
        .map(|(idx, _)| idx)
        .unwrap_or(line_before_cursor.len());

    let before_token = &line_before_cursor[..token_start];
    let token = &line_before_cursor[token_start..];

    if has_odd_trailing_backslashes(before_token)
        || BRACED_COMPLETION_TRIGGERS
            .iter()
            .any(|trigger| before_token.ends_with(trigger))
    {
        Some(token)
    } else {
        None
    }
}

/// Filters and ranks LSP completion items against the current typed prefix after `\`.
///
/// Order of preference:
/// 1. Case-insensitive prefix matches (alphabetic commands before punctuation entries)
/// 2. Case-insensitive substring matches (alphabetic commands before punctuation entries)
///
/// Within each tier, exact-case prefixes come first, followed by shorter labels.
pub fn filter_and_rank_completions(
    items: &[CompletionCandidate],
    query: &str,
) -> Vec<CompletionCandidate> {
    let query_lower = query.to_ascii_lowercase();
    let mut ranked: Vec<(u8, bool, usize, String, usize, CompletionCandidate)> = Vec::new();

    for (orig_idx, item) in items.iter().enumerate() {
        let key = item.label.strip_prefix('\\').unwrap_or(&item.label);
        let key_lower = key.to_ascii_lowercase();
        let starts_alpha = key.chars().next().is_some_and(|c| c.is_ascii_alphabetic());

        let tier = if query_lower.is_empty() || key_lower.starts_with(&query_lower) {
            if starts_alpha { 0 } else { 1 }
        } else if key_lower.contains(&query_lower) {
            if starts_alpha { 2 } else { 3 }
        } else {
            continue;
        };

        let exact_case_mismatch = query.is_empty() || !key.starts_with(query);
        ranked.push((
            tier,
            exact_case_mismatch,
            key.len(),
            key_lower,
            orig_idx,
            item.clone(),
        ));
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
    });

    ranked.into_iter().map(|entry| entry.5).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(label: &str, detail: Option<&str>) -> CompletionCandidate {
        CompletionCandidate {
            label: label.to_string(),
            detail: detail.map(str::to_string),
            insert_text: None,
        }
    }

    #[test]
    fn extracts_completion_prefix_for_commands_and_braced_arguments() {
        assert_eq!(extract_completion_prefix("\\"), Some(""));
        assert_eq!(extract_completion_prefix("Text \\p"), Some("p"));
        assert_eq!(extract_completion_prefix("\\page"), Some("page"));
        assert_eq!(extract_completion_prefix("\\begin{eq"), Some("eq"));
        assert_eq!(
            extract_completion_prefix("\\begin{equation*"),
            Some("equation*")
        );

        // Line breaks (`\\`), trailing whitespace, braces, or unrelated prose arguments dismiss.
        assert_eq!(extract_completion_prefix("\\\\"), None);
        assert_eq!(extract_completion_prefix("\\page "), None);
        assert_eq!(extract_completion_prefix("\\begin{equation}"), None);
        assert_eq!(extract_completion_prefix("\\section{Intro"), None);
        assert_eq!(extract_completion_prefix("plain text"), None);
    }

    #[test]
    fn filters_and_prioritizes_alphabetic_prefix_matches_over_punctuation_and_substrings() {
        let items = vec![
            cand("(", Some("built-in")),
            cand("newpage", Some("built-in")),
            cand("pagebreak", Some("built-in")),
            cand("pageref", Some("built-in")),
            cand("PageStyle", Some("custom")),
            cand("p", Some("built-in")),
            cand("p!", Some("built-in")),
        ];

        let for_empty = filter_and_rank_completions(&items, "");
        assert_eq!(for_empty.last().map(|c| c.label.as_str()), Some("("));

        let for_p = filter_and_rank_completions(&items, "p");
        let labels_p: Vec<&str> = for_p.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels_p,
            vec!["p", "p!", "pageref", "pagebreak", "PageStyle", "newpage"]
        );

        let for_page = filter_and_rank_completions(&items, "page");
        let labels_page: Vec<&str> = for_page.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels_page,
            vec!["pageref", "pagebreak", "PageStyle", "newpage"]
        );
    }

    #[test]
    fn parses_windows_apps_use_light_theme_registry_output() {
        let dark_out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\r\n    AppsUseLightTheme    REG_DWORD    0x0\r\n\r\n";
        assert_eq!(parse_apps_use_light_theme(dark_out), Some(true));

        let light_out = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\n    AppsUseLightTheme    REG_DWORD    0x1\n";
        assert_eq!(parse_apps_use_light_theme(light_out), Some(false));

        assert_eq!(parse_apps_use_light_theme("ERROR: not found"), None);
    }
}
