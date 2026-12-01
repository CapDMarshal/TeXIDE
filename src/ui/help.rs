use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};

use crate::ui::help_data::{COMMAND_ENTRIES, CommandEntry, SHORTCUT_ENTRIES, ShortcutEntry};

fn normalize_search_needle(query: &str) -> String {
    query.trim().to_ascii_lowercase()
}

fn shortcut_matches_query(entry: &ShortcutEntry, needle_lower: &str) -> bool {
    needle_lower.is_empty()
        || entry.category.to_ascii_lowercase().contains(needle_lower)
        || entry.keys.to_ascii_lowercase().contains(needle_lower)
        || entry
            .description
            .to_ascii_lowercase()
            .contains(needle_lower)
}

fn command_matches_query(entry: &CommandEntry, needle_lower: &str) -> bool {
    needle_lower.is_empty()
        || entry.category.to_ascii_lowercase().contains(needle_lower)
        || entry.syntax.to_ascii_lowercase().contains(needle_lower)
        || entry.snippet.to_ascii_lowercase().contains(needle_lower)
        || entry
            .description
            .to_ascii_lowercase()
            .contains(needle_lower)
}

struct CategoryGroup<T> {
    heading: gtk4::Label,
    list: gtk4::ListBox,
    rows: Vec<(T, gtk4::ListBoxRow)>,
}

struct FilterableTab<T> {
    groups: Vec<CategoryGroup<T>>,
    empty_label: gtk4::Label,
}

impl<T: Copy> FilterableTab<T> {
    fn apply_filter(&self, needle_lower: &str, matches_fn: fn(&T, &str) -> bool) {
        let mut any_total = false;
        for group in &self.groups {
            let mut any_in_group = false;
            for (item, row) in &group.rows {
                let matched = matches_fn(item, needle_lower);
                row.set_visible(matched);
                any_in_group |= matched;
            }
            group.heading.set_visible(any_in_group);
            group.list.set_visible(any_in_group);
            any_total |= any_in_group;
        }
        self.empty_label.set_visible(!any_total);
    }
}

/// Builds and presents the modal-friendly Help & Command Reference window with instant search,
/// clipboard Copy buttons, and one-click Insert into the editor.
pub fn create_help_window(
    parent: &gtk4::ApplicationWindow,
    on_insert: impl Fn(&str) + 'static,
    on_close: impl Fn() + 'static,
) -> gtk4::Window {
    let window = gtk4::Window::builder()
        .title("Help & Command Reference — TeXIDE")
        .transient_for(parent)
        .modal(true)
        .resizable(true)
        .default_width(680)
        .default_height(560)
        .build();

    let on_insert_rc: Rc<dyn Fn(&str) + 'static> = Rc::new(on_insert);

    let (shortcuts_container, shortcuts_tab) = build_shortcuts_tab();
    let (commands_container, commands_tab) = build_commands_tab(&window, on_insert_rc);

    let shortcuts_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&shortcuts_container)
        .build();
    let commands_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&commands_container)
        .build();

    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();
    stack.add_titled(&shortcuts_scroll, Some("shortcuts"), "Shortcuts");
    stack.add_titled(&commands_scroll, Some("commands"), "LaTeX & CLI Commands");

    let switcher = gtk4::StackSwitcher::builder().stack(&stack).build();

    let header = gtk4::HeaderBar::new();
    header.set_title_widget(Some(&switcher));

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Filter shortcuts, LaTeX commands, symbols, or CLI flags...")
        .hexpand(true)
        .margin_top(10)
        .margin_bottom(4)
        .margin_start(16)
        .margin_end(16)
        .build();

    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();
    root.append(&search_entry);
    root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    root.append(&stack);

    window.set_child(Some(&root));
    window.set_titlebar(Some(&header));

    search_entry.connect_search_changed(move |entry| {
        let needle = normalize_search_needle(entry.text().as_str());
        shortcuts_tab.apply_filter(&needle, shortcut_matches_query);
        commands_tab.apply_filter(&needle, command_matches_query);
    });

    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let win_esc = window.clone();
    key_ctrl.connect_key_pressed(move |_, key, _keycode, modifiers| {
        if key == gdk::Key::Escape
            && !modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK)
        {
            win_esc.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(key_ctrl);

    window.connect_close_request(move |_| {
        on_close();
        glib::Propagation::Proceed
    });

    window.present();
    search_entry.grab_focus();
    window
}

fn build_shortcuts_tab() -> (gtk4::Box, FilterableTab<ShortcutEntry>) {
    build_tab_layout(SHORTCUT_ENTRIES, |e| e.category, build_shortcut_row)
}

fn build_commands_tab(
    help_win: &gtk4::Window,
    on_insert: Rc<dyn Fn(&str) + 'static>,
) -> (gtk4::Box, FilterableTab<CommandEntry>) {
    let win_weak = help_win.downgrade();
    build_tab_layout(
        COMMAND_ENTRIES,
        |e| e.category,
        move |entry| build_command_row(entry, &win_weak, Rc::clone(&on_insert)),
    )
}

fn build_tab_layout<T: Copy>(
    entries: &[T],
    category_of: impl Fn(&T) -> &'static str,
    build_row: impl Fn(&T) -> gtk4::ListBoxRow,
) -> (gtk4::Box, FilterableTab<T>) {
    let container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();

    let mut groups: Vec<CategoryGroup<T>> = Vec::new();
    let mut current_category: Option<&str> = None;

    for item in entries {
        let cat = category_of(item);
        if current_category != Some(cat) {
            current_category = Some(cat);

            let heading = gtk4::Label::builder()
                .label(cat)
                .xalign(0.0)
                .css_classes(["heading"])
                .margin_top(if groups.is_empty() { 0 } else { 6 })
                .build();
            let list = gtk4::ListBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .show_separators(true)
                .css_classes(["frame"])
                .build();

            container.append(&heading);
            container.append(&list);

            groups.push(CategoryGroup {
                heading,
                list,
                rows: Vec::new(),
            });
        }

        if let Some(group) = groups.last_mut() {
            let row = build_row(item);
            group.list.append(&row);
            group.rows.push((*item, row));
        }
    }

    let empty_label = gtk4::Label::builder()
        .label("No matching entries")
        .halign(gtk4::Align::Center)
        .margin_top(24)
        .visible(false)
        .css_classes(["dim-label"])
        .build();
    container.append(&empty_label);

    (
        container,
        FilterableTab {
            groups,
            empty_label,
        },
    )
}

fn build_shortcut_row(entry: &ShortcutEntry) -> gtk4::ListBoxRow {
    let key_lbl = gtk4::Label::builder()
        .label(entry.keys)
        .xalign(0.0)
        .yalign(0.0)
        .wrap(true)
        .width_chars(24)
        .max_width_chars(30)
        .css_classes(["monospace", "accent"])
        .build();

    let desc_lbl = gtk4::Label::builder()
        .label(entry.description)
        .xalign(0.0)
        .yalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();

    let row_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build();
    row_box.append(&key_lbl);
    row_box.append(&desc_lbl);

    let row = gtk4::ListBoxRow::new();
    row.set_activatable(false);
    row.set_child(Some(&row_box));
    row
}

fn build_command_row(
    entry: &CommandEntry,
    win_weak: &glib::WeakRef<gtk4::Window>,
    on_insert: Rc<dyn Fn(&str) + 'static>,
) -> gtk4::ListBoxRow {
    let syntax_lbl = gtk4::Label::builder()
        .label(entry.syntax)
        .xalign(0.0)
        .yalign(0.5)
        .wrap(true)
        .width_chars(24)
        .max_width_chars(30)
        .selectable(true)
        .css_classes(["monospace", "accent"])
        .build();

    let desc_lbl = gtk4::Label::builder()
        .label(entry.description)
        .xalign(0.0)
        .yalign(0.5)
        .hexpand(true)
        .wrap(true)
        .build();

    let copy_btn = gtk4::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy to clipboard")
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let snippet_copy = entry.snippet;
    let copy_seq = Rc::new(Cell::new(0u64));
    copy_btn.connect_clicked(move |btn| {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(snippet_copy);
        }
        let next = copy_seq.get().saturating_add(1);
        copy_seq.set(next);
        btn.set_icon_name("object-select-symbolic");

        let btn_weak = btn.downgrade();
        let seq_ref = Rc::clone(&copy_seq);
        glib::timeout_add_local_once(Duration::from_millis(1200), move || {
            if seq_ref.get() == next
                && let Some(btn) = btn_weak.upgrade()
            {
                btn.set_icon_name("edit-copy-symbolic");
            }
        });
    });

    let actions_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .valign(gtk4::Align::Center)
        .build();
    actions_box.append(&copy_btn);

    if entry.insertable {
        let insert_btn = gtk4::Button::builder()
            .icon_name("insert-text-symbolic")
            .tooltip_text("Insert at cursor")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        let snippet_ins = entry.snippet;
        let win_ref = win_weak.clone();
        insert_btn.connect_clicked(move |_| {
            if let Some(win) = win_ref.upgrade() {
                win.close();
            }
            on_insert(snippet_ins);
        });
        actions_box.append(&insert_btn);
    }

    let row_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(8)
        .build();
    row_box.append(&syntax_lbl);
    row_box.append(&desc_lbl);
    row_box.append(&actions_box);

    let row = gtk4::ListBoxRow::new();
    row.set_activatable(false);
    row.set_child(Some(&row_box));
    row
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn shortcuts_cover_all_documented_categories_and_f1() {
        let keys: Vec<&str> = SHORTCUT_ENTRIES.iter().map(|e| e.keys).collect();
        for expected in [
            "Ctrl+O",
            "Ctrl+S",
            "Ctrl+Shift+S",
            "Ctrl+F",
            "Ctrl+H",
            "Ctrl+Space",
            "Esc",
            "Ctrl+B",
            "Ctrl+Shift+E",
            "Ctrl+E",
            "Ctrl+1",
            "Ctrl+2",
            "Ctrl+3",
            "Ctrl+\\",
            "F6 / Shift+F6",
            "Ctrl+Shift+1..4",
            "Ctrl+J",
            "Ctrl+Click",
            "Ctrl+= / Ctrl++",
            "Ctrl+-",
            "Ctrl+0",
            "F1 / Ctrl+?",
        ] {
            assert!(
                keys.contains(&expected),
                "missing shortcut entry {expected}"
            );
        }
    }

    #[test]
    fn command_dataset_is_comprehensive_clean_and_categorized() {
        assert!(
            COMMAND_ENTRIES.len() >= 120,
            "expected at least 120 command entries, found {}",
            COMMAND_ENTRIES.len()
        );

        let categories: HashSet<&str> = COMMAND_ENTRIES.iter().map(|e| e.category).collect();
        for expected_cat in [
            "Document Structure & Frontmatter",
            "Text Formatting & Font Sizes",
            "Lists, Quotes & Alignment",
            "Page, Line Breaks & Spacing",
            "Math Environments & Operators",
            "Greek Letters & Common Symbols",
            "Figures, Tables & Floats",
            "References, Citations & Links",
            "Macros & Preamble Utilities",
            "TeXIDE CLI Commands",
        ] {
            assert!(
                categories.contains(expected_cat),
                "missing category {expected_cat}"
            );
        }

        for entry in COMMAND_ENTRIES {
            assert!(
                !entry.snippet.is_empty(),
                "empty snippet for {}",
                entry.syntax
            );
            assert!(
                !entry.snippet.contains(" / "),
                "snippet '{}' should not contain display separator ' / '",
                entry.snippet
            );
            if entry.category == "TeXIDE CLI Commands" {
                assert!(
                    !entry.insertable,
                    "CLI command '{}' must not show Insert button",
                    entry.syntax
                );
            } else {
                assert!(
                    entry.insertable,
                    "LaTeX command '{}' should be insertable",
                    entry.syntax
                );
            }
        }
    }

    #[test]
    fn filter_matches_case_insensitively_across_shortcuts_latex_and_cli() {
        let sync_needle = normalize_search_needle("  synctex ");
        let sync: Vec<_> = SHORTCUT_ENTRIES
            .iter()
            .filter(|e| shortcut_matches_query(e, &sync_needle))
            .collect();
        assert_eq!(sync.len(), 2);

        let page_needle = normalize_search_needle("PAGEBREAK");
        let pagebreak: Vec<_> = COMMAND_ENTRIES
            .iter()
            .filter(|e| command_matches_query(e, &page_needle))
            .collect();
        assert!(
            pagebreak.iter().any(|e| e.snippet == "\\pagebreak"),
            "expected \\pagebreak in PAGEBREAK filter"
        );

        let greek_needle = normalize_search_needle("Greek");
        let greek_count = COMMAND_ENTRIES
            .iter()
            .filter(|e| command_matches_query(e, &greek_needle))
            .count();
        assert!(greek_count >= 14);

        let cli_needle = normalize_search_needle("xelatex");
        let cli: Vec<_> = COMMAND_ENTRIES
            .iter()
            .filter(|e| command_matches_query(e, &cli_needle))
            .collect();
        assert_eq!(cli.len(), 1);
        assert!(cli[0].snippet.contains("texide convert"));
        assert!(!cli[0].insertable);
    }
}
