//! Melania's UI font is process-local; there are no host GTK or Fontconfig writes.
use gtk::{pango, prelude::*};
use std::io::Write;

const DEFAULT_FONT: &str = "Inter 10";
const FAMILY: &str = "Inter";

/// Apply the approved UI font only if the active backend can resolve Inter.
pub fn apply_default(component: &str) {
    if std::env::var_os("MELANIA_USE_HOST_FONT").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return;
    }
    let Some(settings) = gtk::Settings::default() else { return };
    let sample = gtk::Label::new(None);
    let context = sample.pango_context();
    let preferred = pango::FontDescription::from_string(DEFAULT_FONT);
    let available = context
        .load_font(&preferred)
        .and_then(|font| font.describe().family())
        .is_some_and(|family| family.eq_ignore_ascii_case(FAMILY));
    if available {
        settings.set_property("gtk-font-name", DEFAULT_FONT);
    }

    if std::env::var_os("MELANIA_SMOKE_VERIFY_UI_FONT").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let rendered = gtk::Label::new(None);
        let context = rendered.pango_context();
        let requested = settings.property::<String>("gtk-font-name");
        let resolved = context
            .font_description()
            .and_then(|description| context.load_font(&description))
            .and_then(|font| font.describe().family());
        let resolved = resolved.as_deref().unwrap_or("unknown");
        // Several GTK clients share the nested compositor's stderr.
        let line = format!("MELANIA_UI_FONT={component} requested={requested} resolved={resolved}\n");
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
}
