use gtk4::glib;
use gtk4::prelude::*;

/// Callbacks invoked by global keyboard shortcuts on the main window.
pub struct ShortcutHandlers {
    pub on_open: Box<dyn Fn() + 'static>,
    pub on_save: Box<dyn Fn() + 'static>,
    pub on_save_as: Box<dyn Fn() + 'static>,
    pub on_build: Box<dyn Fn() + 'static>,
    pub on_quick_export: Box<dyn Fn() + 'static>,
    pub on_export_as: Box<dyn Fn() + 'static>,
    pub on_layout_split: Box<dyn Fn() + 'static>,
    pub on_layout_editor: Box<dyn Fn() + 'static>,
    pub on_layout_viewer: Box<dyn Fn() + 'static>,
    pub on_toggle_sidebar: Box<dyn Fn() + 'static>,
    pub on_forward_sync: Box<dyn Fn() + 'static>,
    pub on_zoom_in: Box<dyn Fn() + 'static>,
    pub on_zoom_out: Box<dyn Fn() + 'static>,
    pub on_fit_width: Box<dyn Fn() + 'static>,
    pub on_find: Box<dyn Fn() + 'static>,
    pub on_replace: Box<dyn Fn() + 'static>,
    pub on_escape: Box<dyn Fn() -> bool + 'static>,
}

/// Registers keyboard-first bindings via `gtk4::ShortcutController`.
pub fn attach_window_shortcuts(window: &gtk4::ApplicationWindow, handlers: ShortcutHandlers) {
    let controller = gtk4::ShortcutController::new();
    controller.set_scope(gtk4::ShortcutScope::Managed);

    add_action_shortcut(&controller, "<Control>o", handlers.on_open);
    add_action_shortcut(&controller, "<Control>s", handlers.on_save);
    add_action_shortcut(&controller, "<Control><Shift>s", handlers.on_save_as);
    add_action_shortcut(&controller, "<Control>b", handlers.on_build);
    add_action_shortcut(&controller, "<Control><Shift>e", handlers.on_quick_export);
    add_action_shortcut(&controller, "<Control>e", handlers.on_export_as);
    add_action_shortcut(&controller, "<Control>1", handlers.on_layout_split);
    add_action_shortcut(&controller, "<Control>2", handlers.on_layout_editor);
    add_action_shortcut(&controller, "<Control>3", handlers.on_layout_viewer);
    add_action_shortcut(
        &controller,
        "<Control>backslash",
        handlers.on_toggle_sidebar,
    );
    add_action_shortcut(&controller, "<Control>j", handlers.on_forward_sync);
    add_action_shortcut(&controller, "<Control>minus", handlers.on_zoom_out);
    add_action_shortcut(&controller, "<Control>0", handlers.on_fit_width);
    add_action_shortcut(&controller, "<Control>f", handlers.on_find);
    add_action_shortcut(&controller, "<Control>h", handlers.on_replace);

    // Support both `Ctrl+=` (unshifted) and `Ctrl++` (shifted) for Zoom In.
    let zoom_in_rc = std::rc::Rc::new(handlers.on_zoom_in);
    for accel in ["<Control>equal", "<Control>plus", "<Control>KP_Add"] {
        let cb = std::rc::Rc::clone(&zoom_in_rc);
        add_action_shortcut(&controller, accel, Box::new(move || cb()));
    }

    if let Some(trigger) = gtk4::ShortcutTrigger::parse_string("Escape") {
        let on_escape = handlers.on_escape;
        let action = gtk4::CallbackAction::new(move |_, _| {
            if on_escape() {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        controller.add_shortcut(gtk4::Shortcut::new(Some(trigger), Some(action)));
    }

    window.add_controller(controller);
}

fn add_action_shortcut(
    controller: &gtk4::ShortcutController,
    accel: &str,
    callback: Box<dyn Fn() + 'static>,
) {
    if let Some(trigger) = gtk4::ShortcutTrigger::parse_string(accel) {
        let action = gtk4::CallbackAction::new(move |_, _| {
            callback();
            glib::Propagation::Stop
        });
        controller.add_shortcut(gtk4::Shortcut::new(Some(trigger), Some(action)));
    }
}
