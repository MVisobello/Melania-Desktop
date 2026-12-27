//! Purpose-drawn 24-unit navigation glyphs. Draw the outlines directly:
//! GTK's icon-theme symbolic mask can fill closed SVG paths and swallow
//! interiors at 21 px, turning monitor, photo and video into solid tiles.
use gtk::cairo::{Context, LineCap, LineJoin};
use gtk::prelude::*;

#[derive(Clone, Copy, Debug)]
pub enum SidebarIcon {
    Home, Desktop, Documents, Pictures, Download, Music, Video, Disk, Trash, Bookmark, Remote,
}

impl SidebarIcon {
    pub fn widget(self) -> gtk::DrawingArea {
        glyph_widget(21, move |cr, width, height| self.draw(cr, width, height))
    }

    pub(crate) fn draw(self, cr: &Context, width: i32, height: i32) {
        let scale = f64::from(width.min(height)) / 24.0;
        if scale <= 0.0 { return; }
        cr.translate((f64::from(width) - 24.0 * scale) / 2.0,
                     (f64::from(height) - 24.0 * scale) / 2.0);
        cr.scale(scale, scale);
        cr.set_line_width(1.75);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        let line = |points: &[(f64, f64)]| {
            cr.move_to(points[0].0, points[0].1);
            for &(x, y) in &points[1..] { cr.line_to(x, y); }
        };
        let dot = |x, y, radius| {
            cr.new_sub_path();
            cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        };
        match self {
            Self::Home => {
                line(&[(2.8, 11.1), (12., 3.8), (21.2, 11.1)]);
                line(&[(5.4, 9.5), (5.4, 20.), (9.5, 20.), (9.5, 14.1), (14.5, 14.1),
                       (14.5, 20.), (18.6, 20.), (18.6, 9.5)]);
            }
            Self::Desktop => {
                rounded(cr, 2.8, 4.2, 18.4, 12.1, 1.8);
                line(&[(12., 16.3), (12., 20.)]);
                line(&[(7.8, 20.), (16.2, 20.)]);
            }
            Self::Documents => {
                line(&[(5.8, 3.2), (14.3, 3.2), (18.2, 7.1), (18.2, 20.8), (5.8, 20.8)]);
                cr.close_path();
                line(&[(14.0, 3.7), (14.0, 7.8), (17.7, 7.8)]);
                line(&[(9., 12.4), (15., 12.4)]);
                line(&[(9., 16.3), (14., 16.3)]);
            }
            Self::Pictures => {
                dot(8.0, 8.5, 1.2);
                rounded(cr, 2.8, 4.3, 18.4, 15.4, 1.9);
                line(&[(3.7, 17.4), (8.8, 12.7), (12.2, 15.7), (16.0, 11.4), (20.3, 15.8)]);
            }
            Self::Download => {
                line(&[(12., 3.5), (12., 14.6)]);
                line(&[(7.9, 10.7), (12., 14.8), (16.1, 10.7)]);
                line(&[(3.8, 16.), (3.8, 19.8), (20.2, 19.8), (20.2, 16.)]);
            }
            Self::Music => {
                cr.save().ok();
                cr.translate(7.5, 17.7);
                cr.scale(1.3, 1.0);
                dot(0., 0., 2.5);
                cr.restore().ok();
                line(&[(10.4, 17.5), (10.4, 4.5), (18.7, 7.0), (18.7, 10.8), (10.6, 8.2)]);
            }
            Self::Video => {
                rounded(cr, 2.7, 5.3, 18.6, 13.4, 2.0);
                line(&[(10., 8.8), (15.5, 12.), (10., 15.2)]);
                cr.close_path();
            }
            Self::Disk => {
                dot(6.7, 16.8, 0.9);
                dot(10.3, 16.8, 0.9);
                line(&[(3.0, 13.7), (5.7, 6.3), (18.3, 6.3), (21.0, 13.7)]);
                rounded(cr, 3.0, 13.0, 18.0, 6.5, 1.8);
            }
            Self::Trash => {
                line(&[(3.9, 7.1), (20.1, 7.1)]);
                line(&[(9., 7.), (9., 4.3), (15., 4.3), (15., 7.)]);
                line(&[(6.3, 7.4), (7.2, 19.8), (16.8, 19.8), (17.7, 7.4)]);
                line(&[(10.1, 10.7), (10.5, 16.5)]);
                line(&[(13.9, 10.7), (13.5, 16.5)]);
            }
            Self::Bookmark => {
                line(&[(6.3, 4.0), (17.7, 4.0), (17.7, 20.0), (12.0, 16.0), (6.3, 20.0)]);
                cr.close_path();
            }
            Self::Remote => {
                rounded(cr, 5.1, 3.8, 13.8, 16.4, 1.8);
                line(&[(5.1, 11.9), (18.9, 11.9)]);
                line(&[(8.4, 7.8), (9.4, 7.8)]);
                line(&[(8.4, 16.1), (9.4, 16.1)]);
            }
        }
        let _ = cr.stroke();
    }
}

// Keep toolbar and sidebar scale, inherited GTK foreground and hit testing
// consistent, without consulting the host's symbolic icon renderer.
pub(crate) fn glyph_widget(size: i32, draw: impl Fn(&Context, i32, i32) + 'static) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_valign(gtk::Align::Center);
    area.set_can_target(false);
    area.set_draw_func(move |area, cr, width, height| {
        let ink = area.style_context().color();
        cr.set_source_rgba(ink.red().into(), ink.green().into(), ink.blue().into(), ink.alpha().into());
        draw(cr, width, height);
    });
    area
}

pub(crate) fn rounded(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::FRAC_PI_2 as Q;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -Q, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, Q);
    cr.arc(x + r, y + h - r, r, Q, 2.0 * Q);
    cr.arc(x + r, y + r, r, 2.0 * Q, 3.0 * Q);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::cairo::{Format, ImageSurface};
    use std::collections::BTreeSet;

    fn mask(icon: SidebarIcon, size: i32) -> Vec<u8> {
        let mut surface = ImageSurface::create(Format::A8, size, size).unwrap();
        let cr = Context::new(&surface).unwrap();
        cr.set_source_rgba(0.0, 0.0, 0.0, 1.0);
        icon.draw(&cr, size, size);
        drop(cr);
        let stride = surface.stride() as usize;
        let size = size as usize;
        let pixels = surface.data().unwrap();
        pixels.chunks(stride).flat_map(|row| row[..size].to_vec()).collect()
    }

    #[test]
    fn sidebar_glyphs_remain_distinct_at_small_and_hidpi_sizes() {
        use SidebarIcon::*;
        let icons = [Home, Desktop, Documents, Pictures, Download, Music, Video, Disk, Trash, Bookmark, Remote];
        for size in [18, 21, 42] {
            let mut signatures = BTreeSet::new();
            for icon in icons {
                let pixels = mask(icon, size);
                let ink = pixels.iter().filter(|&&alpha| alpha > 125).count();
                assert!(ink > (size * size / 15) as usize && ink < (size * size / 2) as usize,
                    "{icon:?} at {size}px has {ink} ink pixels");
                assert!(signatures.insert(pixels), "duplicate glyph {icon:?} at {size}px");
            }
        }
    }

    #[test]
    fn monitor_keeps_its_interior_open() {
        let pixels = mask(SidebarIcon::Desktop, 21);
        assert!(pixels[8 * 21 + 10] < 5);
        assert!(pixels[3 * 21 + 10] > 120);
    }
}
