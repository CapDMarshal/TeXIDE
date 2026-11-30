use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::compiler::log_parser::{Diagnostic, DiagnosticSeverity};

type JumpCallback = Rc<dyn Fn(PathBuf, u32) + 'static>;

/// Collapsible bottom panel displaying clickable LaTeX errors and warnings.
#[derive(Clone)]
pub struct DiagnosticsPanel {
    revealer: gtk4::Revealer,
    summary_label: gtk4::Label,
    list_box: gtk4::ListBox,
    items: Rc<RefCell<Vec<Diagnostic>>>,
}

impl DiagnosticsPanel {
    /// Creates a new collapsed diagnostics panel with a row-click jump callback.
    pub fn new<F>(on_jump: F) -> Self
    where
        F: Fn(PathBuf, u32) + 'static,
    {
        let summary_label = gtk4::Label::builder()
            .label("Diagnostics: 0 errors, 0 warnings")
            .xalign(0.0)
            .hexpand(true)
            .build();

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.set_tooltip_text(Some("Hide diagnostics panel"));

        let header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        header.append(&summary_label);
        header.append(&close_btn);

        let list_box = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .activate_on_single_click(true)
            .build();

        let scrolled = gtk4::ScrolledWindow::builder()
            .min_content_height(130)
            .max_content_height(210)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&list_box)
            .build();

        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .build();
        container.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        container.append(&header);
        container.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        container.append(&scrolled);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideUp)
            .reveal_child(false)
            .child(&container)
            .build();

        let items: Rc<RefCell<Vec<Diagnostic>>> = Rc::new(RefCell::new(Vec::new()));
        let jump_cb: JumpCallback = Rc::new(on_jump);

        let items_ref = Rc::clone(&items);
        list_box.connect_row_activated(move |_, row| {
            let Ok(idx) = usize::try_from(row.index()) else {
                return;
            };
            if let Some(diag) = items_ref.borrow().get(idx).cloned() {
                jump_cb(diag.file, diag.line);
            }
        });

        let rev_clone = revealer.clone();
        close_btn.connect_clicked(move |_| {
            rev_clone.set_reveal_child(false);
        });

        Self {
            revealer,
            summary_label,
            list_box,
            items,
        }
    }

    /// Returns the root GTK widget for placement below the editor.
    pub fn widget(&self) -> &gtk4::Revealer {
        &self.revealer
    }

    /// Reveals or hides the diagnostics panel.
    pub fn set_visible(&self, visible: bool) {
        self.revealer.set_reveal_child(visible);
    }

    /// Replaces the displayed diagnostics and returns `(error_count, warning_count)`.
    pub fn set_diagnostics(&self, diagnostics: &[Diagnostic]) -> (usize, usize) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let mut errors = 0usize;
        let mut warnings = 0usize;

        for diag in diagnostics {
            match diag.severity {
                DiagnosticSeverity::Error => errors += 1,
                DiagnosticSeverity::Warning => warnings += 1,
                DiagnosticSeverity::Info => {}
            }
            let row = build_diagnostic_row(diag);
            self.list_box.append(&row);
        }

        *self.items.borrow_mut() = diagnostics.to_vec();
        self.summary_label.set_label(&format!(
            "Diagnostics: {errors} errors, {warnings} warnings"
        ));

        (errors, warnings)
    }

    /// Clears all diagnostics and resets the summary header.
    #[expect(dead_code, reason = "Used when resetting editor session")]
    pub fn clear(&self) {
        self.set_diagnostics(&[]);
    }
}

fn build_diagnostic_row(diag: &Diagnostic) -> gtk4::ListBoxRow {
    let (icon_name, badge_class) = match diag.severity {
        DiagnosticSeverity::Error => ("dialog-error-symbolic", "error"),
        DiagnosticSeverity::Warning => ("dialog-warning-symbolic", "warning"),
        DiagnosticSeverity::Info => ("dialog-information-symbolic", "accent"),
    };

    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.add_css_class(badge_class);

    let file_name = diag
        .file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown");
    let location = if diag.line > 0 {
        format!("{file_name}:{}", diag.line)
    } else {
        file_name.to_string()
    };

    let loc_label = gtk4::Label::builder()
        .label(&location)
        .xalign(0.0)
        .width_chars(18)
        .ellipsize(gtk4::pango::EllipsizeMode::Middle)
        .css_classes(["monospace", "dim-label"])
        .build();

    let msg_label = gtk4::Label::builder()
        .label(&diag.message)
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();

    let row_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_start(8)
        .margin_end(8)
        .margin_top(4)
        .margin_bottom(4)
        .build();
    row_box.append(&icon);
    row_box.append(&loc_label);
    row_box.append(&msg_label);

    let row = gtk4::ListBoxRow::new();
    row.set_child(Some(&row_box));
    row
}
