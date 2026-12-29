//! Consistent page headings and control metrics for Melania Settings only.
//! Keep the approved themes and actual GTK actions; normalize their geometry.
use gtk::{prelude::*, Align, Box as GtkBox, Label, Orientation, Switch};

pub(crate) const SIDEBAR_WIDTH: i32 = 222;
pub(crate) const PAGE_SPACING: i32 = 8;
pub(crate) const ROW_SPACING: i32 = 12;
pub(crate) const DESCRIPTION_SPACING: i32 = 3;
pub(crate) const PAGE_ICON_SIZE: i32 = 28;
pub(crate) const NAV_ICON_SIZE: i32 = 20;
pub(crate) const ROW_ICON_SIZE: i32 = 22;

/// Leave space for the desktop panel and titlebar, including the small
/// nested Wayland display. The window remains freely resizable/maximizable.
pub(crate) fn initial_size(screen_width: i32, screen_height: i32) -> (i32, i32) {
    let width = if screen_width > 0 {
        (screen_width - 60).clamp(520, 1000).min(screen_width)
    } else { 940 };
    let height = if screen_height > 0 {
        (screen_height - 120).clamp(320, 690).min(screen_height)
    } else { 620 };
    (width, height)
}

/// The navigation remains available via the header button and Ctrl+B.
pub(crate) fn show_sidebar_initially(content_width: i32) -> bool {
    content_width >= 760
}

/// The same page title and rhythm are used for eager and on-demand pages.
pub(crate) fn page(title: &str, icon: &str) -> GtkBox {
    let body = GtkBox::new(Orientation::Vertical, PAGE_SPACING);
    body.add_css_class("settings-body");
    let heading = GtkBox::new(Orientation::Horizontal, 10);
    heading.add_css_class("settings-page-heading");
    heading.set_valign(Align::Start);
    let image = crate::symbols::icon(icon, PAGE_ICON_SIZE);
    image.set_valign(Align::Center);
    image.add_css_class("settings-page-icon");
    let label = Label::new(Some(title));
    label.set_hexpand(true);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class("settings-heading");
    heading.append(&image);
    heading.append(&label);
    body.append(&heading);
    body
}

/// Fixed-size actions should remain centered in even a multi-line row.
pub(crate) fn align_control(control: &impl IsA<gtk::Widget>) {
    control.set_valign(Align::Center);
    control.set_vexpand(false);
}

/// Identical visual metrics for every switch; toggling behavior is untouched.
pub(crate) fn prepare_switch(toggle: &Switch) {
    toggle.add_css_class("settings-switch");
    align_control(toggle);
    toggle.set_halign(Align::End);
    toggle.set_hexpand(false);
}

/// Opt-in actual GTK allocation evidence for the small-display audit. This
/// is diagnostic only; there are no polling callbacks in normal sessions.
pub(crate) fn install_audit(
    window: &gtk::ApplicationWindow,
    sidebar: &gtk::Revealer,
    scroller: &gtk::ScrolledWindow,
    stack: &gtk::Stack,
) {
    if std::env::var_os("MELANIA_SETTINGS_LAYOUT_AUDIT").is_none() {
        return;
    }
    let (window, sidebar, scroller, stack) = (
        window.downgrade(), sidebar.downgrade(), scroller.downgrade(), stack.downgrade()
    );
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(400), move || {
        let (Some(window), Some(sidebar), Some(scroller), Some(stack)) = (
            window.upgrade(), sidebar.upgrade(), scroller.upgrade(), stack.upgrade()
        ) else { return gtk::glib::ControlFlow::Break; };
        if !window.is_visible() { return gtk::glib::ControlFlow::Break; }
        fn heading_count(widget: &gtk::Widget) -> usize {
            let mut count = if widget.has_css_class("settings-page-heading") { 1 } else { 0 };
            let mut child = widget.first_child();
            while let Some(item) = child {
                count += heading_count(&item);
                child = item.next_sibling();
            }
            count
        }
        let heading_count = stack.visible_child().map_or(0, |child| heading_count(&child));
        let horizontal = scroller.hadjustment();
        let vertical = scroller.vadjustment();
        eprintln!("MELANIA_SETTINGS_LAYOUT page={} window={}x{} sidebar={} viewport={}x{} headings={} hscroll={:.0} vscroll={:.0}",
            stack.visible_child_name().as_deref().unwrap_or("none"),
            window.width(), window.height(), sidebar.width(), scroller.width(), scroller.height(),
            heading_count, (horizontal.upper()-horizontal.page_size()).max(0.0),
            (vertical.upper()-vertical.page_size()).max(0.0));
        gtk::glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_initial_geometry_leaves_space_for_the_shell() {
        assert_eq!(initial_size(1920, 1080), (1000, 690));
        assert_eq!(initial_size(1024, 585), (964, 465));
        assert_eq!(initial_size(800, 600), (740, 480));
        assert_eq!(initial_size(640, 480), (580, 360));
        assert_eq!(initial_size(0, 0), (940, 620));
        assert_eq!(initial_size(320, 240), (320, 240));
        assert!(show_sidebar_initially(964));
        assert!(!show_sidebar_initially(740));
    }
}
