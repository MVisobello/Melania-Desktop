//! A live, conditional battery indicator for the existing Melania status row.

use gtk::{gdk, glib, prelude::*, Box as GtkBox, Image, Label, Orientation};
use std::{
    path::Path,
    sync::mpsc::{self, TryRecvError, TrySendError},
    thread,
    time::Duration,
};

use crate::battery_model::{read_system_battery, Battery};

const POWER_SUPPLY: &str = "/sys/class/power_supply";
const POLL_INTERVAL: Duration = Duration::from_secs(4);
const UI_TICK: Duration = Duration::from_millis(330);

fn update(row: &GtkBox, icon: &Image, text: &Label, info: Option<Battery>, always_show_percentage: bool) {
    let Some(info) = info else {
        row.set_visible(false);
        row.set_tooltip_text(None);
        text.set_visible(false);
        text.set_text("");
        icon.set_icon_name(None);
        return;
    };
    let names = info.icon_names();
    let theme = gdk::Display::default().map(|display| gtk::IconTheme::for_display(&display));
    let name = names.iter().find(|name| theme.as_ref().is_some_and(|theme| theme.has_icon(name)))
        .map_or(names[0].as_str(), String::as_str);
    icon.set_icon_name(Some(name));
    let percent = format!("{}%", info.percentage);
    text.set_text(&percent);
    text.set_visible(always_show_percentage);
    let status = format!("Batteria: {percent} · {}", info.state.label());
    row.set_tooltip_text(Some(&status));
    icon.set_tooltip_text(Some(&status));
    row.set_visible(true);
}

/// Starts hidden until the first real internal battery sample. The supplied
/// preference callback runs on the same worker as the sysfs reads.
pub(crate) fn new(show_percentage: impl Fn() -> bool + Send + 'static) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 3);
    row.add_css_class("melania-battery-indicator");
    row.set_visible(false);

    let icon = Image::new();
    icon.set_pixel_size(22);
    icon.add_css_class("melania-tray-symbol");
    icon.add_css_class("melania-status-battery");
    row.append(&icon);

    let text = Label::new(None);
    text.add_css_class("melania-battery-percent");
    text.set_visible(false);
    row.append(&text);

    // One background worker per tray, one queued sample at most, no D-Bus
    // dependency or external processes. Dropping the row stops the worker.
    let (samples, incoming) = mpsc::sync_channel(1);
    let (lifetime, stop) = mpsc::channel::<()>();
    let Ok(_) = thread::Builder::new().name("melania-battery".into()).spawn(move || {
        loop {
            let sample = (read_system_battery(Path::new(POWER_SUPPLY)), show_percentage());
            match samples.try_send(sample) {
                Err(TrySendError::Disconnected(_)) => break,
                Ok(()) | Err(TrySendError::Full(_)) => {},
            }
            if stop.recv_timeout(POLL_INTERVAL) != Err(mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }
    }) else {
        return row;
    };

    let weak = row.downgrade();
    let mut previous = None;
    glib::timeout_add_local(UI_TICK, move || {
        let Some(row) = weak.upgrade() else {
            let _ = lifetime.send(());
            return glib::ControlFlow::Break;
        };
        match incoming.try_recv() {
            Ok(sample) => {
                if previous != Some(sample) {
                    update(&row, &icon, &text, sample.0, sample.1);
                    previous = Some(sample);
                }
            }
            Err(TryRecvError::Disconnected) => {
                update(&row, &icon, &text, None, false);
                return glib::ControlFlow::Break;
            }
            Err(TryRecvError::Empty) => {},
        }
        glib::ControlFlow::Continue
    });
    row
}
