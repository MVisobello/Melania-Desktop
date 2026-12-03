//! Draw recognizable monochrome file commands at compact sizes. Keep GTK
//! buttons, focus, shortcuts and popovers intact; only their artwork changes.
use crate::sidebar_icons::{glyph_widget, rounded, SidebarIcon};
use gtk::cairo::{Context, LineCap, LineJoin};
use gtk::glib::{gobject_ffi, translate::ToGlibPtr};
use gtk::{prelude::*, Align, Box as GtkBox, Button, Entry, Label, MenuButton, Orientation, Overlay};

#[derive(Clone, Copy, Debug)]
pub enum ToolbarIcon {
    Back, Forward, Up, Folder, Search, Add, Copy, Cut, Paste, Rename, Trash,
    Sort, View, More, Network,
}

impl ToolbarIcon {
    pub fn widget(self, size: i32) -> gtk::DrawingArea {
        if matches!(self, Self::Trash) {
            return glyph_widget(size, |cr, width, height| SidebarIcon::Trash.draw(cr, width, height));
        }
        glyph_widget(size, move |cr, width, height| self.draw(cr, width, height))
    }

    pub fn label_widget(self, label: &str) -> GtkBox {
        let row = GtkBox::new(Orientation::Horizontal, 6);
        row.set_halign(Align::Center);
        row.append(&self.widget(19));
        row.append(&Label::new(Some(label)));
        row
    }

    pub fn button(self, label: &str, tooltip: &str, show_label: bool) -> Button {
        let button = Button::new();
        if show_label {
            button.set_child(Some(&self.label_widget(label)));
        } else {
            button.set_child(Some(&self.widget(20)));
        }
        button.set_tooltip_text(Some(tooltip));
        set_accessible_label(&button, label);
        button
    }

    pub fn menu(self, menu: &MenuButton, label: &str) {
        menu.set_child(Some(&self.widget(20)));
        set_accessible_label(menu, label);
    }

    // The overlay is decorative and never consumes clicks. The native entry
    // remains the real text editor, selection target, and keyboard focus.
    pub fn field(self, entry: &Entry) -> Overlay {
        let overlay = Overlay::new();
        overlay.set_hexpand(entry.property::<bool>("hexpand"));
        overlay.set_child(Some(entry));
        entry.add_css_class("files-decorated-entry");
        let glyph = self.widget(16);
        glyph.add_css_class("files-field-glyph");
        glyph.set_halign(Align::Start);
        glyph.set_margin_start(9);
        overlay.add_overlay(&glyph);
        overlay
    }

    fn draw(self, cr: &Context, width: i32, height: i32) {
        let scale = f64::from(width.min(height)) / 24.0;
        if scale <= 0.0 { return; }
        cr.translate((f64::from(width) - 24.0 * scale) / 2.0,
                     (f64::from(height) - 24.0 * scale) / 2.0);
        cr.scale(scale, scale);
        cr.set_line_width(1.8);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        let line = |points: &[(f64, f64)]| {
            cr.move_to(points[0].0, points[0].1);
            for &(x, y) in &points[1..] { cr.line_to(x, y); }
        };
        let circle = |x, y, radius| {
            cr.new_sub_path();
            cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
        };
        match self {
            Self::Back => {
                line(&[(20., 12.), (4.5, 12.)]);
                line(&[(10.7, 5.8), (4.5, 12.), (10.7, 18.2)]);
            }
            Self::Forward => {
                line(&[(4., 12.), (19.5, 12.)]);
                line(&[(13.3, 5.8), (19.5, 12.), (13.3, 18.2)]);
            }
            Self::Up => {
                line(&[(12., 20.), (12., 4.5)]);
                line(&[(5.8, 10.7), (12., 4.5), (18.2, 10.7)]);
            }
            Self::Folder => {
                line(&[(3.0, 7.8), (3.0, 5.2), (9.0, 5.2), (11.4, 7.8), (21.0, 7.8),
                       (21.0, 18.8), (3.0, 18.8)]);
                cr.close_path();
            }
            Self::Search => {
                circle(10.3, 10.3, 5.7);
                line(&[(14.4, 14.4), (20.1, 20.1)]);
            }
            Self::Add => {
                line(&[(12., 5.), (12., 19.)]);
                line(&[(5., 12.), (19., 12.)]);
            }
            Self::Copy => {
                line(&[(6.4, 16.4), (4.2, 16.4), (4.2, 3.2), (14.2, 3.2), (14.2, 5.3)]);
                rounded(cr, 8.3, 7.4, 11.6, 13.4, 1.5);
            }
            Self::Cut => {
                circle(6.6, 17.6, 2.6);
                circle(17.4, 17.6, 2.6);
                line(&[(8.5, 15.7), (18.6, 4.0)]);
                line(&[(15.5, 15.7), (5.4, 4.0)]);
            }
            Self::Paste => {
                rounded(cr, 8.7, 3.0, 6.6, 4.2, 1.1);
                line(&[(8.5, 5.2), (5.0, 5.2), (5.0, 20.8), (19.0, 20.8), (19.0, 5.2), (15.5, 5.2)]);
                line(&[(8.2, 12.), (15.8, 12.)]);
                line(&[(8.2, 16.2), (13.2, 16.2)]);
            }
            Self::Rename => {
                line(&[(5.0, 14.9), (15.8, 4.1), (19.9, 8.2), (9.1, 19.0), (4.0, 20.1)]);
                cr.close_path();
                line(&[(13.9, 6.0), (18.0, 10.1)]);
                line(&[(12.6, 20.0), (20.3, 20.0)]);
            }
            Self::Sort => {
                line(&[(6.2, 4.), (6.2, 19.5)]);
                line(&[(3.0, 7.2), (6.2, 4.), (9.4, 7.2)]);
                line(&[(12.3, 7.0), (21.0, 7.0)]);
                line(&[(12.3, 12.0), (18.5, 12.0)]);
                line(&[(12.3, 17.0), (16.1, 17.0)]);
            }
            Self::View => {
                for y in [6., 12., 18.] {
                    line(&[(4.0, y), (4.2, y)]);
                    line(&[(8.2, y), (20.0, y)]);
                }
            }
            Self::More => {
                for x in [5.5, 12., 18.5] { circle(x, 12., 1.45); }
                let _ = cr.fill();
            }
            Self::Network => {
                rounded(cr, 8.2, 3.0, 7.6, 6.0, 1.1);
                rounded(cr, 2.9, 15.1, 7.4, 5.6, 1.1);
                rounded(cr, 13.7, 15.1, 7.4, 5.6, 1.1);
                line(&[(12., 9.), (12., 12.), (6.6, 12.), (6.6, 15.1)]);
                line(&[(12., 12.), (17.4, 12.), (17.4, 15.1)]);
            }
            // Trash shares the identical silhouette with the sidebar.
            Self::Trash => {}
        }
        let _ = cr.stroke();
    }
}

// GTK 4.8 exports this API; gtk4-rs gates its newer wrapper at 4.10.
unsafe extern "C" {
    fn gtk_accessible_update_property_value(
        object: *mut gtk::ffi::GtkAccessible,
        n_properties: std::ffi::c_int,
        properties: *mut gtk::ffi::GtkAccessibleProperty,
        values: *const gobject_ffi::GValue,
    );
}

fn set_accessible_label(control: &impl IsA<gtk::Widget>, label: &str) {
    let mut property = gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL;
    let value = label.to_value();
    let widget: *mut gtk::ffi::GtkWidget = control.as_ref().to_glib_none().0;
    // GtkWidget implements the GtkAccessible interface. GTK copies the
    // initialized value while both pointers and the GTK widget are live.
    unsafe {
        gtk_accessible_update_property_value(
            widget.cast(), 1, &mut property, value.to_glib_none().0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::cairo::{Format, ImageSurface};
    use std::collections::BTreeSet;

    #[test]
    fn file_commands_have_distinct_masks_at_toolbar_sizes() {
        use ToolbarIcon::*;
        let icons = [Back, Forward, Up, Folder, Search, Add, Copy, Cut, Paste, Rename, Sort, View, More, Network];
        for size in [16, 20, 40] {
            let mut signatures = BTreeSet::new();
            for icon in icons {
                let mut surface = ImageSurface::create(Format::A8, size, size).unwrap();
                let cr = Context::new(&surface).unwrap();
                cr.set_source_rgba(0., 0., 0., 1.);
                icon.draw(&cr, size, size);
                drop(cr);
                let stride = surface.stride() as usize;
                let data = surface.data().unwrap();
                let mask: Vec<_> = data.chunks(stride).flat_map(|row| row[..size as usize].to_vec()).collect();
                let count = mask.iter().filter(|&&alpha| alpha > 125).count();
                assert!(count >= 6 && count < (size * size / 2) as usize, "{icon:?} at {size}px: {count}");
                assert!(signatures.insert(mask), "duplicate {icon:?} at {size}px");
            }
        }
    }
}
