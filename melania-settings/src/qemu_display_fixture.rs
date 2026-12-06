//! Test-only GTK driver for the native compositor's real display endpoint.
//! Xvfb hosts Settings so it does not add a third Wayland fixture window.
use gtk::{glib, prelude::*, Box as GtkBox, Button, DropDown, Orientation, StringList, Widget};
use melania_control::display_mode::{request, ModeCommand, ModeReply, MODE_SOCKET_ENV};
use std::{path::PathBuf, time::{Duration, Instant}};

fn find<T: IsA<Widget>>(host: &Widget, matches: &impl Fn(&T) -> bool) -> Option<T> {
    if let Ok(widget) = host.clone().downcast::<T>() {
        if matches(&widget) {
            return Some(widget);
        }
    }
    let mut child = host.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget, matches) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn spin(stage: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        for _ in 0..32 {
            if !context.iteration(false) {
                break;
            }
        }
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("native Settings fixture: {stage}");
}

fn model(picker: &DropDown) -> Option<StringList> {
    picker.model()?.downcast().ok()
}

#[test]
#[ignore = "requires Xvfb, the real two-head QEMU worker and its private socket"]
fn gtk_settings_keeps_live_native_display() {
    assert_eq!(
        std::env::var("MELANIA_QEMU_GTK_DISPLAY_FIXTURE").as_deref(),
        Ok("YES_DISPOSABLE_QEMU")
    );
    let path = PathBuf::from(std::env::var_os(MODE_SOCKET_ENV).unwrap());
    let log = PathBuf::from(std::env::var_os("MELANIA_QEMU_GTK_DISPLAY_SERVER_LOG").unwrap());
    let saw = |marker: &str| {
        std::fs::read_to_string(&log).is_ok_and(|text| text.lines().any(|line| line == marker))
    };
    gtk::init().unwrap();
    let window = gtk::Window::new();
    window.set_default_size(530, 420);
    let page = GtkBox::new(Orientation::Vertical, 8);
    window.set_child(Some(&page));
    super::display_catalog::append_native_modes(&page);
    super::display_preview::append_mode_preview(&page);
    window.present();
    let root = page.upcast::<Widget>();
    let dropdown = |tip| find::<DropDown>(&root, &|d| d.tooltip_text().as_deref() == Some(tip)).unwrap();
    let button = |label| find::<Button>(&root, &|b| b.label().as_deref() == Some(label)).unwrap();
    let head = dropdown("Monitor");
    let mode = dropdown("Risoluzione e frequenza del monitor");
    let apply = button("Prova per 50 secondi");
    let keep = button("Mantieni");
    let revert = button("Ripristina");

    let loaded = || mode.is_mapped() && mode.is_sensitive() && model(&mode).is_some_and(|m| m.n_items() > 0);
    let is_primary = || {
        loaded() && model(&mode).and_then(|m| m.string(mode.selected()))
            .is_some_and(|label| label.starts_with("1280 × 800 · ") && label.ends_with("(attuale)"))
    };
    spin("two heads and the first catalog are visible", || {
        loaded() && model(&head).is_some_and(|m| m.n_items() == 2)
    });
    if !is_primary() {
        head.set_selected(1);
        spin("the actual primary timing is visible", is_primary);
    }

    let rows = model(&mode).unwrap();
    let choice = (0..rows.n_items()).filter_map(|index| {
        let label = rows.string(index)?;
        let rate = label.strip_prefix("1024 × 768 · ")?.strip_suffix(" Hz")?;
        let (whole, fraction) = rate.split_once(',').unwrap_or((rate, ""));
        let milli = format!("{fraction:0<3}").parse::<u32>().ok()?;
        Some((whole.parse::<u32>().ok()? * 1000 + milli, index))
    }).min().expect("actual 1024x768 timing in Settings").1;
    mode.set_selected(choice);
    spin("different resolution can be tried", || apply.is_mapped() && apply.is_sensitive());
    apply.emit_clicked();
    println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_TRY=true");

    const LAST_PREVIEW: &str = "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2";
    spin("both confirmation actions plus two active windows", || {
        keep.is_mapped() && keep.is_sensitive() && revert.is_mapped() && saw(LAST_PREVIEW)
    });
    keep.emit_clicked();
    const ADOPTED: &str = "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2";
    spin("verified paired adoption closes the Settings confirmation", || {
        !keep.is_mapped() && saw(ADOPTED)
    });
    assert_eq!(request(&path, ModeCommand::Status).unwrap(), ModeReply::Idle);
    println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEEP=true");
    window.close();
}
