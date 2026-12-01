use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gio, glib};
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
    completion_list: gtk4::ListBox,
    completion_items: Rc<RefCell<Vec<CompletionCandidate>>>,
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
            .build();
        let completion_scroll = gtk4::ScrolledWindow::builder()
            .min_content_width(260)
            .max_content_width(420)
            .min_content_height(120)
            .max_content_height(240)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&completion_list)
            .build();
        let completion_popover = gtk4::Popover::builder()
            .autohide(true)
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
            completion_list,
            completion_items: Rc::new(RefCell::new(Vec::new())),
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
                pane.insert_completion(&item);
            }
            pane.hide_completions();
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

    /// Returns `true` when typing immediately precedes a LaTeX completion trigger (`\` or `\cmd{`).
    pub fn should_auto_trigger_completion(&self) -> bool {
        let mark = self.buffer.get_insert();
        let cursor = self.buffer.iter_at_mark(&mark);
        let mut line_start = cursor;
        line_start.set_line_offset(0);
        let prefix = self.buffer.text(&line_start, &cursor, false);
        prefix.ends_with('\\')
            || prefix.ends_with("\\cite{")
            || prefix.ends_with("\\ref{")
            || prefix.ends_with("\\eqref{")
            || prefix.ends_with("\\begin{")
            || prefix.ends_with("\\input{")
    }

    /// Displays `texlab` completion candidates anchored at the current cursor position.
    pub fn show_completions(&self, items: &[CompletionCandidate]) {
        if items.is_empty() {
            self.hide_completions();
            return;
        }

        while let Some(child) = self.completion_list.first_child() {
            self.completion_list.remove(&child);
        }

        let stored: Vec<CompletionCandidate> = items.iter().take(25).cloned().collect();
        for item in &stored {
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
            row.set_child(Some(&row_box));
            self.completion_list.append(&row);
        }

        {
            *self.completion_items.borrow_mut() = stored;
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
        self.completion_popover.popup();
    }

    /// Hides the completion popup if currently open, returning `true` if it was visible.
    pub fn hide_completions(&self) -> bool {
        if !self.completion_popover.is_visible() {
            return false;
        }
        self.completion_popover.popdown();
        self.view.grab_focus();
        true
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
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-'))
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
        self.view.grab_focus();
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
