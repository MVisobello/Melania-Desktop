//! Melania GTK4 Settings: GNOME information architecture with real local preferences.
mod gnome_pages;
mod notification_apps;
mod lazy_pages;
mod layout;
mod settings_async;
mod connectivity_controls;
mod display_controls;
mod display_preview;
#[cfg(test)]
mod qemu_display_fixture;
mod display_catalog;
mod xfce_catalog;
mod xfce_defaults;
mod xfce_autostart;
mod xfce_pages;
mod xfce_panel;
mod xfce_desktop;
mod symbols;
mod sensors;
mod input_controls;
mod keyboard_shortcuts;
mod system_integrations;
mod system_metrics;
mod system_monitor;
#[path = "../../branding/window_controls.rs"]
mod window_controls;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, Box as GtkBox, Button, Entry, HeaderBar, Image, Label, Orientation, Scale, SpinButton, Stack, Switch};
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::{Duration, Instant}};
use melania_config::{self, Preferences};

fn text(label: &str, style: &str) -> Label {
    let widget = Label::new(Some(label));
    widget.set_xalign(0.0);
    widget.set_wrap(true);
    widget.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    widget.add_css_class(style);
    widget
}

// Rebase every edit on the latest disk state. Pages such as Pannello and
// Scrivania keep their own controls, so writing an old in-memory snapshot from
// Aspetto/Workspace would silently undo their unrelated changes.
fn save_edit(
    shared: &Rc<RefCell<Preferences>>,
    edit: impl FnOnce(&mut Preferences),
) -> Result<Preferences, String> {
    let mut latest = melania_config::load().map_err(|e| format!("lettura: {e}"))?;
    edit(&mut latest);
    melania_config::save(&latest).map_err(|e| format!("salvataggio: {e}"))?;
    *shared.borrow_mut() = latest.clone();
    Ok(latest)
}

fn saved_option(
    title: &str,
    description: &str,
    current: bool,
    prefs: Rc<RefCell<Preferences>>,
    change: fn(&mut Preferences, bool),
    after_change: Option<Rc<dyn Fn(&Preferences)>>,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, layout::ROW_SPACING);
    row.add_css_class("settings-card");
    let v = GtkBox::new(Orientation::Vertical, layout::DESCRIPTION_SPACING);
    v.set_hexpand(true);
    v.append(&text(title, "settings-row-title"));
    v.append(&text(description, "settings-row-description"));
    row.append(&v);
    let toggle = Switch::builder().active(current).build();
    // Do not allow GTK's fill alignment to stretch the thumb vertically.
    layout::prepare_switch(&toggle);
    toggle.set_tooltip_text(Some(title));
    toggle.connect_active_notify(move |sw| {
        match save_edit(&prefs, |latest| change(latest, sw.is_active())) {
            Ok(preferences) => {
                if let Some(ref update) = after_change {
                    update(&preferences);
                }
            }
            Err(e) => eprintln!("Melania Settings: impossibile salvare preferenze: {e}"),
        }
    });
    row.append(&toggle);
    row
}

fn page(title: &str) -> GtkBox {
    let icon = SETTINGS_NAVIGATION.iter()
        .find(|(name, _, _)| *name == title)
        .map(|(_, _, icon)| *icon)
        .unwrap_or("preferences-system");
    layout::page(title, icon)
}

fn section(title: &str) -> Label { text(title, "settings-section-heading") }

fn refresh_theme(window: &ApplicationWindow, root: &GtkBox, header: &HeaderBar, prefs: &Preferences) {
    // GTK process only: do not modify the user's host desktop globally.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_property("gtk-enable-animations", prefs.animations && !prefs.reduce_motion);
        settings.set_property("gtk-application-prefer-dark-theme", prefs.dark_mode);
        settings.set_property("gtk-icon-theme-name", melania_config::resolved_icon_theme(prefs));
    }
    for name in ["melania-theme-light", "melania-theme-dark", "melania-theme-aero"] {
        window.remove_css_class(name);
        root.remove_css_class(name);
        header.remove_css_class(name);
    }
    let theme_class = format!("melania-theme-{}", prefs.appearance_theme());
    window.add_css_class(&theme_class);
    root.add_css_class(&theme_class);
    header.add_css_class(&theme_class);
    if prefs.high_contrast {
        window.add_css_class("high-contrast");
        root.add_css_class("high-contrast");
        header.add_css_class("high-contrast");
    } else {
        window.remove_css_class("high-contrast");
        root.remove_css_class("high-contrast");
        header.remove_css_class("high-contrast");
    }
    if prefs.aero_glass {
        root.remove_css_class("aero-off");
        header.remove_css_class("aero-off");
    } else {
        root.add_css_class("aero-off");
        header.add_css_class("aero-off");
    }
    if prefs.dark_mode {
        root.add_css_class("settings-dark");
        header.add_css_class("settings-dark");
    } else {
        root.remove_css_class("settings-dark");
        header.remove_css_class("settings-dark");
    }
    for widget in [window.clone().upcast::<gtk::Widget>(),root.clone().upcast(),header.clone().upcast()] {
        for band in ["glass-low","glass-medium","glass-high","glass-max"] {widget.remove_css_class(band);}
        if let Some(band)=prefs.aero_glass_band(){widget.add_css_class(band);}
    }
}

/// NetworkManager queries occur only on an explicit visit to Rete.
fn network_page()->GtkBox {
    let network=page("Rete");
    connectivity_controls::append_wifi(&network);
    system_integrations::append_tool(&network,system_integrations::Tool::NetworkProfiles);
    let live_network=text("Rilevamento connessioni in corso…","settings-row-description");
    live_network.add_css_class("settings-card");
    network.append(&live_network);
    let refresh_network=Button::with_label("Aggiorna stato della rete");
    refresh_network.add_css_class("settings-save");
    refresh_network.add_css_class("settings-refresh-button");
    refresh_network.set_halign(gtk::Align::Start);
    refresh_network.set_sensitive(false);
    network.append(&refresh_network);
    let first_label=live_network.clone();
    let first_button=refresh_network.clone();
    settings_async::run("network-status",gnome_pages::network_status,move |result|{
        first_label.set_text(result.as_deref().unwrap_or(
            "NetworkManager non risponde. Riprova con Aggiorna."));
        first_button.set_sensitive(true);
    });
    refresh_network.connect_clicked(move |button|{
        button.set_sensitive(false);
        live_network.set_text("Aggiornamento connessioni in corso…");
        let label=live_network.clone();
        let action=button.clone();
        settings_async::run("network-status",gnome_pages::network_status,move |result|{
            label.set_text(result.as_deref().unwrap_or(
                "NetworkManager non risponde. Riprova con Aggiorna."));
            action.set_sensitive(true);
        });
    });
    network
}

fn build_ui(
    app: &Application,
    initial_page: &str,
    shared_stack: &Rc<RefCell<Option<Stack>>>,
) {
    let first_window_start=Instant::now();
    melania_config::gtk_font::apply_default("Settings");
    setup_melania_icon_theme();
    let css = gtk::CssProvider::new();
    #[allow(deprecated)]
    css.load_from_data(include_str!("../assets/style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let rows_css = gtk::CssProvider::new();
    rows_css.load_from_data(include_str!("../assets/gnome-overview.css"));
    let chrome_css = gtk::CssProvider::new();
    chrome_css.load_from_data(include_str!("../../branding/window-chrome-win7.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &rows_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        gtk::style_context_add_provider_for_display(&display, &chrome_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);
    }
    let screen = gtk::gdk::Display::default()
        .and_then(|display| display.monitors().item(0))
        .and_then(|object| object.downcast::<gtk::gdk::Monitor>().ok())
        .map(|monitor| monitor.geometry());
    let (initial_width, initial_height) = screen.map_or_else(
        || layout::initial_size(0, 0),
        |rect| layout::initial_size(rect.width(), rect.height()),
    );
    let window = ApplicationWindow::builder().application(app).title("Melania — Impostazioni")
        .default_width(initial_width).default_height(initial_height).build();
    window.add_css_class("melania-settings-window");
    // Shared component: same Win7 buttons, glyphs and actions as Files.
    let titlebar = HeaderBar::new();
    titlebar.add_css_class("settings-titlebar");
    let title_text = Label::new(Some("Impostazioni"));
    title_text.add_css_class("title");
    titlebar.set_title_widget(Some(&title_text));
    // Responsive navigation keeps the Settings sidebar usable on narrow screens.
    let navigation_toggle = Button::new();
    navigation_toggle.set_child(Some(&symbols::icon("open-menu-symbolic", 18)));
    navigation_toggle.add_css_class("settings-sidebar-toggle");
    navigation_toggle.set_tooltip_text(Some("Mostra o nascondi il menu (Ctrl+B)"));
    titlebar.pack_start(&navigation_toggle);
    window_controls::install(&window, &titlebar);
    window.set_titlebar(Some(&titlebar));
    let root = GtkBox::new(Orientation::Horizontal, 0);
    root.add_css_class("settings-root");
    let sidebar = GtkBox::new(Orientation::Vertical, 5);
    sidebar.add_css_class("settings-sidebar");
    sidebar.set_size_request(layout::SIDEBAR_WIDTH, -1);
    sidebar.set_hexpand(false);
    let brand_row = GtkBox::new(Orientation::Horizontal, 10);
    brand_row.add_css_class("settings-brand");
    let brand = symbols::icon("melania", 26);
    brand_row.append(&brand);
    brand_row.append(&text("Melania", "settings-brand-name"));
    sidebar.append(&brand_row);
    let category_search = Entry::new();
    category_search.set_placeholder_text(Some("Cerca impostazioni…"));
    category_search.set_width_chars(14);
    category_search.set_max_width_chars(18);
    category_search.set_tooltip_text(Some("Filtra le categorie"));
    category_search.add_css_class("settings-search");
    sidebar.append(&category_search);
    let navigation_scroll = gtk::ScrolledWindow::new();
    navigation_scroll.set_vexpand(true);
    navigation_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    navigation_scroll.add_css_class("settings-navigation-scroll");
    let navigation_list = GtkBox::new(Orientation::Vertical, 1);
    navigation_list.add_css_class("settings-navigation-list");
    navigation_scroll.set_child(Some(&navigation_list));
    sidebar.append(&navigation_scroll);
    let stack = Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    // Hidden and lazy categories must not dictate the visible page's minimum
    // width or leave every short page as tall as the longest one.
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    let prefs = Rc::new(RefCell::new(melania_config::load().unwrap_or_default()));
    refresh_theme(&window, &root, &titlebar, &prefs.borrow());
    let themed_window = window.clone();
    let themed_root = root.clone();
    let themed_header = titlebar.clone();
    let apply_style: Rc<dyn Fn(&Preferences)> = Rc::new(move |p| {
        refresh_theme(&themed_window, &themed_root, &themed_header, p);
    });
    let appearance = page("Aspetto");
    let appearance_row = GtkBox::new(Orientation::Horizontal, layout::ROW_SPACING);
    appearance_row.add_css_class("settings-card");
    let appearance_summary = GtkBox::new(Orientation::Vertical, 3);
    appearance_summary.set_hexpand(true);
    appearance_summary.append(&text("Stile di Melania", "settings-row-title"));
    appearance_summary.append(&text("Light: chiaro e sobrio. Dark: scuro ispirato a GNOME. Aero: vetro traslucido e riflessi; Labwc non sfoca lo sfondo.", "settings-row-description"));
    appearance_row.append(&appearance_summary);
    let appearance_picker = gtk::DropDown::from_strings(&["Light · Chiaro", "Dark · Scuro", "Aero · Classico"]);
    appearance_picker.add_css_class("settings-appearance-choice");
    layout::align_control(&appearance_picker);
    appearance_picker.set_halign(gtk::Align::End);
    let selected_theme = match prefs.borrow().appearance_theme() { "light" => 0, "dark" => 1, _ => 2 };
    appearance_picker.set_selected(selected_theme);
    let prefs_for_theme = prefs.clone();
    let apply_theme = apply_style.clone();
    appearance_picker.connect_selected_notify(move |picker| {
        let mode = match picker.selected() { 0 => "light", 1 => "dark", 2 => "aero", _ => return };
        let p = match save_edit(&prefs_for_theme, |latest| {
            latest.set_appearance_theme(mode);
            if latest.icon_theme.starts_with("Melania-Fluent-") {
                latest.icon_theme = if mode == "dark" { "Melania-Fluent-Dark" } else { "Melania-Fluent-Light" }.into();
            }
        }) {
            Ok(preferences) => preferences,
            Err(e) => { eprintln!("Melania Settings: tema non salvato: {e}"); return; }
        };
        apply_theme(&p);
    });
    appearance_row.append(&appearance_picker);
    appearance.append(&appearance_row);
    appearance.append(&section("Comportamento"));
    appearance.append(&saved_option("Animazioni GTK", "Attiva le transizioni nelle finestre Melania, salvo la preferenza Riduci movimento.", prefs.borrow().animations, prefs.clone(), |p,v| p.animations = v, Some(apply_style.clone())));
    appearance.append(&section("Pacchetto di icone"));
    let icon_variants = gtk::DropDown::from_strings(&[
        "Melania Fluent Light (predefinito)", "Melania Fluent Dark", "Melania Fluent Light on Dark Panel",
        "Melania Aero Light", "Melania Aero Dark", "Melania Aero Light on Dark Panel"
    ]);
    icon_variants.add_css_class("settings-icon-choice");
    layout::align_control(&icon_variants);
    icon_variants.set_halign(gtk::Align::End);
    let selected = melania_config::ICON_THEMES.iter()
        .position(|&name|name==prefs.borrow().icon_theme).unwrap_or(0);
    icon_variants.set_selected(selected as u32);
    icon_variants.set_tooltip_text(Some(
        "Scegli Melania Fluent (concept approvato) oppure i temi Aero precedenti. Le app applicano il tema al riavvio."
    ));
    let prefs_for_icons = prefs.clone();
    icon_variants.connect_selected_notify(move |dropdown| {
        let index=dropdown.selected() as usize;
        let Some(&variant)=melania_config::ICON_THEMES.get(index) else{return;};
        let preferences=match save_edit(&prefs_for_icons, |latest| {
            latest.icon_theme=variant.to_string();
        }) {
            Ok(preferences)=>preferences,
            Err(e)=>{ eprintln!("Impossibile salvare il tema icone: {e}"); return; }
        };
        if let Some(settings)=gtk::Settings::default() {
            settings.set_property("gtk-icon-theme-name",
                melania_config::resolved_icon_theme(&preferences));
        }
    });
    // Keep the visible icon-variant selector synchronized when switching
    // Light/Dark/Aero, instead of leaving the old Fluent label on screen.
    let icon_dropdown = icon_variants.clone();
    let prefs_for_icon_sync = prefs.clone();
    appearance_picker.connect_selected_notify(move |_| {
        let index = {
            let p = prefs_for_icon_sync.borrow();
            melania_config::ICON_THEMES.iter()
                .position(|name| *name == p.icon_theme).unwrap_or(0) as u32
        };
        if icon_dropdown.selected() != index {
            icon_dropdown.set_selected(index);
        }
    });
    let icon_row = GtkBox::new(Orientation::Horizontal, layout::ROW_SPACING);
    icon_row.add_css_class("settings-card");
    let icon_summary = GtkBox::new(Orientation::Vertical, 4);
    icon_summary.set_hexpand(true);
    icon_summary.append(&text("Tema icone", "settings-row-title"));
    icon_summary.append(&text("Fluent è predefinito; le app già aperte potrebbero richiedere un riavvio.", "settings-row-description"));
    icon_row.append(&icon_summary);
    icon_row.append(&icon_variants);
    appearance.append(&icon_row);
    appearance.append(&section("Effetti visivi"));
    let glass_card = GtkBox::new(Orientation::Vertical, layout::PAGE_SPACING);
    glass_card.add_css_class("settings-card");
    glass_card.append(&text("Intensità vetro (trasparenza)", "settings-row-title"));
    glass_card.append(&text("Regola dal vetro quasi opaco al vetro più trasparente. Il testo e le icone restano nitidi. Su Labwc la trasparenza non sfoca lo sfondo; sfocatura GPU nativa in sviluppo.", "settings-row-description"));
    let blur = Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
    blur.set_value(prefs.borrow().blur_strength as f64);
    blur.set_draw_value(true);
    blur.add_mark(0.0,gtk::PositionType::Bottom,Some("Quasi opaco"));
    blur.add_mark(100.0,gtk::PositionType::Bottom,Some("Più trasparente"));
    blur.add_css_class("settings-intensity");
    blur.set_tooltip_text(Some("Regola la trasparenza del vetro, non la sfocatura dello sfondo."));
    glass_card.append(&blur);
    let save_blur = Button::with_label("Applica intensità");
    save_blur.set_halign(gtk::Align::Start);
    let slider = blur.clone();
    let preferences = prefs.clone();
    let update_blur_style = apply_style.clone();
    save_blur.add_css_class("settings-save");
    save_blur.connect_clicked(move |_| {
        match save_edit(&preferences, |latest| {
            latest.blur_strength = slider.value().round().clamp(0.0,100.0) as u8;
        }) {
            Ok(p) => update_blur_style(&p),
            Err(e) => eprintln!("Melania Settings: {e}"),
        }
    });
    glass_card.append(&save_blur);
    appearance.append(&glass_card);
    stack.add_titled(&appearance, Some("appearance"), "Aspetto");
    let desktop = page("Desktop e finestre");
    desktop.append(&saved_option("Snap finestre", "Aggancio ai bordi gestito dal compositore dal prossimo avvio della sessione.", prefs.borrow().snap_windows, prefs.clone(), |p,v| p.snap_windows = v, None));
    desktop.append(&saved_option("Anteprime sulla barra", "Catture GPU delle sole finestre della sessione Melania nel selettore al passaggio del mouse. Riavvia il pannello.", prefs.borrow().preview_windows, prefs.clone(), |p,v| p.preview_windows = v, None));
    desktop.append(&saved_option("Raggruppa finestre nella barra", "Un pulsante per applicazione con menu delle sue finestre. Richiede il riavvio del pannello Melania.", prefs.borrow().group_windows, prefs.clone(), |p,v| p.group_windows = v, None));
    stack.add_titled(&desktop, Some("desktop"), "Desktop");
    // Saved workspace count is applied on compositor/panel startup.
    // Changing mappings while windows are open would risk losing them.
    let workspaces = page("Spazi di lavoro");
    let workspace_row = GtkBox::new(Orientation::Horizontal, layout::ROW_SPACING);
    workspace_row.add_css_class("settings-card");
    let workspace_label = text("Numero di spazi di lavoro fissi (da 1 a 8)", "settings-hero");
    workspace_label.set_hexpand(true);
    workspace_label.set_valign(gtk::Align::Center);
    workspace_row.append(&workspace_label);
    let workspace_picker = SpinButton::with_range(1.0, 8.0, 1.0);
    workspace_picker.set_value(prefs.borrow().workspace_count as f64);
    workspace_picker.set_numeric(true);
    workspace_picker.set_halign(gtk::Align::End);
    layout::align_control(&workspace_picker);
    workspace_picker.add_css_class("settings-workspace-picker");
    workspace_row.append(&workspace_picker);
    workspaces.append(&workspace_row);
    let apply_workspaces = Button::with_label("Salva numero di spazi di lavoro");
    apply_workspaces.add_css_class("settings-save");
    apply_workspaces.set_halign(gtk::Align::Start);
    let workspace_feedback = text("", "settings-subtitle");
    let count_control = workspace_picker.clone();
    let workspace_preferences = prefs.clone();
    let feedback = workspace_feedback.clone();
    apply_workspaces.connect_clicked(move |_| {
        let count = count_control.value_as_int().clamp(1, 8) as u8;
        match save_edit(&workspace_preferences, |latest| latest.workspace_count = count) {
            Ok(_) => feedback.set_text(&format!(
                "{count} spazi di lavoro salvati. Riavvia la sessione Melania per applicarli."
            )),
            Err(e) => feedback.set_text(&format!("Impossibile salvare: {e}")),
        }
    });
    workspaces.append(&apply_workspaces);
    workspaces.append(&workspace_feedback);
    stack.add_titled(&workspaces, Some("workspaces"), "Spazi di lavoro");
    lazy_pages::register(&stack,"network","Rete");
    lazy_pages::register(&stack,"monitor","Monitor di sistema");
    let accessibility = page("Accessibilità");
    accessibility.append(&saved_option(
        "Riduci movimento",
        "Disattiva le animazioni GTK di Melania; non cambia quelle delle altre applicazioni Linux.",
        prefs.borrow().reduce_motion, prefs.clone(),
        |p,v| p.reduce_motion = v, Some(apply_style.clone())
    ));
    accessibility.append(&saved_option(
        "Contrasto elevato",
        "Aumenta il contrasto di Settings e dei pannelli Aero; il compositor e le altre applicazioni non sono inclusi.",
        prefs.borrow().high_contrast, prefs.clone(),
        |p,v| p.high_contrast = v, Some(apply_style.clone())
    ));
    stack.add_titled(&accessibility, Some("accessibility"), "Accessibilità");
    let keyboard = page("Scorciatoie");
    keyboard_shortcuts::append(&keyboard);
    keyboard.append(&text(
        "Alt + Tab cambia finestra; Alt + F4 chiude la finestra attiva. Queste combinazioni del gestore finestre non sono ancora modificabili.",
        "settings-row-description"));
    stack.add_titled(&keyboard, Some("shortcuts"), "Scorciatoie");
    // Summary and category pages reflect actual status, without fake hardware switches.
    gnome_pages::add_pages(&stack);
    xfce_pages::add_pages(&stack);
    let system = gnome_pages::overview(&stack);
    stack.add_titled(&system, Some("system"), "Sistema");
    let notifications = page("Notifiche");
    notifications.append(&saved_option("Non disturbare",
        "Silenzia gli avvisi di Melania finché non disattivi l'opzione.",
        prefs.borrow().do_not_disturb, prefs.clone(), |p,v| p.do_not_disturb=v, None));
    notification_apps::append(&notifications);
    stack.add_titled(&notifications, Some("notifications"), "Notifiche");
    // Optional real-GTK audit: verify that every sidebar destination exists,
    // and that there are no registered pages hidden from the navigation.
    // Never make ordinary sessions depend on diagnostic assertions.
    let audit_settings = std::env::var_os("MELANIA_SETTINGS_AUDIT").is_some();
    if audit_settings {
        let pages = stack.pages().n_items();
        assert_eq!(pages as usize, SETTINGS_NAVIGATION.len(),
            "Settings pages and navigation entries are out of sync");
        for &(title, target, _) in SETTINGS_NAVIGATION.iter() {
            assert!(stack.child_by_name(target).is_some(),
                "Settings category {title} has no page: {target}");
        }
        eprintln!("MELANIA_SETTINGS_PAGES_OK={pages}");
    }
    // Build one selected page at a time, not all 17 expensive GTK/DBus
    // categories before first window paint. Page IDs stay registered in
    // the Stack so the 26 sidebar entries and CLI deep links never disappear.
    let deferred:Rc<RefCell<HashSet<String>>>=Rc::new(RefCell::new(HashSet::new()));
    let pending_pages=deferred.clone();
    let catalog=stack.clone();
    let activate_page:Rc<dyn Fn(&str)>=Rc::new(move |key:&str|{
        let known=key=="network" || key=="monitor" || gnome_pages::LAZY_PAGE_NAMES.iter().any(|(page,_)|*page==key)
            || xfce_pages::LAZY_PAGE_NAMES.iter().any(|(page,_)|*page==key);
        if !known || !pending_pages.borrow_mut().insert(key.to_owned()) {return;}
        let target=key.to_owned();
        let stack=catalog.clone();
        // Even when Settings was invoked with a heavy deep link, submit
        // the real window and its navigation before running the page builder.
        gtk::glib::timeout_add_local_once(Duration::from_millis(45),move ||{
            let started=Instant::now();
            let content=gnome_pages::build_page(&stack,&target)
                .or_else(||xfce_pages::build_page(&target))
                .or_else(||if target=="network" {Some(network_page())}else{None})
                .or_else(||if target=="monitor" {Some(system_monitor::page())}else{None});
            if let Some(page)=content {
                lazy_pages::fill(&stack,&target,page);
                if std::env::var_os("MELANIA_PROFILE_SETTINGS").is_some() {
                    // The nested compositor and GTK children share one CI
                    // log. Format first, then write the whole short line
                    // instead of interleaving individual formatting pieces.
                    use std::io::Write;
                    let line=format!("MELANIA_SETTINGS_PAGE_BUILD_MS={} page={}\n",
                        started.elapsed().as_millis(),target);
                    let _=std::io::stderr().lock().write_all(line.as_bytes());
                }
            }
        });
    });
    // Expose this live stack only to our own application's command handler,
    // so a second invocation can navigate the existing Settings window.
    *shared_stack.borrow_mut() = Some(stack.clone());
    if is_valid_page(initial_page) {
        stack.set_visible_child_name(xfce_pages::canonical_page(initial_page));
    }
    let navigation: Rc<RefCell<Vec<(Button, &'static str)>>> = Rc::new(RefCell::new(Vec::new()));
    let navigation_headings: Rc<RefCell<Vec<Label>>> = Rc::new(RefCell::new(Vec::new()));
    let navigation_labels: Rc<RefCell<Vec<(Button, String)>>> = Rc::new(RefCell::new(Vec::new()));
    // Every real Settings page appears in this sidebar; no extra catalogue
    // is required to discover a live control. The same registry validates CLI pages.
    for &(name, target, icon_name) in SETTINGS_NAVIGATION.iter() {
        // Group headings make the long navigation easier to scan.
        let group = match target {
            "system" => Some("SISTEMA"),
            "appearance" => Some("PERSONALIZZAZIONE"),
            "applications" => Some("APPLICAZIONI"),
            "account" => Some("ACCOUNT E PRIVACY"),
            "region" => Some("ALTRE IMPOSTAZIONI"),
            _ => None,
        };
        if let Some(group) = group {
            let heading = text(group, "settings-nav-group");
            navigation_headings.borrow_mut().push(heading.clone());
            navigation_list.append(&heading);
        }
        let button = Button::new();
        button.add_css_class("settings-nav-item");
        button.set_hexpand(true);
        button.set_tooltip_text(Some(name));
        let row = GtkBox::new(Orientation::Horizontal, 9);
        row.add_css_class("settings-nav-content");
        row.append(&symbols::icon(icon_name, layout::NAV_ICON_SIZE));
        let caption = Label::new(Some(name));
        caption.set_xalign(0.0);
        caption.set_hexpand(true);
        caption.set_max_width_chars(24);
        caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.append(&caption);
        button.set_child(Some(&row));
        let navigation_stack = stack.clone();
        button.connect_clicked(move |_| navigation_stack.set_visible_child_name(target));
        if target == xfce_pages::canonical_page(initial_page) { button.add_css_class("active-section"); }
        navigation.borrow_mut().push((button.clone(), target));
        navigation_labels.borrow_mut().push((button.clone(), name.to_lowercase()));
        navigation_list.append(&button);
    }
    // Selected state must use the actual target, not SETTINGS_PAGES ordering.
    let buttons = navigation.clone();
    let load_on_navigation=activate_page.clone();
    stack.connect_visible_child_name_notify(move |stack| {
        let current = stack.visible_child_name();
        if let Some(ref name)=current {load_on_navigation(name.as_str());}
        if audit_settings {
            if let Some(ref page) = current {
                eprintln!("MELANIA_SETTINGS_ACTIVE_PAGE={page}");
            }
        }
        for (button, target) in buttons.borrow().iter() {
            if current.as_deref() == Some(*target) {
                button.add_css_class("active-section");
            } else {
                button.remove_css_class("active-section");
            }
        }
    });
    let categories = navigation_labels.clone();
    let group_labels = navigation_headings.clone();
    category_search.connect_changed(move |search| {
        let query = search.text().trim().to_lowercase();
        for heading in group_labels.borrow().iter() {
            heading.set_visible(query.is_empty());
        }
        for (button, label) in categories.borrow().iter() {
            button.set_visible(query.is_empty() || label.contains(query.as_str()));
        }
    });
    sidebar.append(&text("Impostazioni locali", "settings-sidebar-footer"));
    let sidebar_revealer = gtk::Revealer::new();
    sidebar_revealer.set_transition_type(gtk::RevealerTransitionType::SlideRight);
    sidebar_revealer.set_transition_duration(170);
    sidebar_revealer.set_reveal_child(layout::show_sidebar_initially(initial_width));
    sidebar_revealer.set_child(Some(&sidebar));
    root.append(&sidebar_revealer);
    let side = sidebar_revealer.clone();
    navigation_toggle.connect_clicked(move |_| {
        side.set_reveal_child(!side.reveals_child());
    });
    // Ctrl+B toggles the sidebar without relying on tiny window buttons.
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_scope(gtk::ShortcutScope::Managed);
    let side_for_shortcut = sidebar_revealer.clone();
    let shortcut_action = gtk::CallbackAction::new(move |_, _| {
        side_for_shortcut.set_reveal_child(!side_for_shortcut.reveals_child());
        gtk::glib::Propagation::Stop
    });
    let trigger = gtk::ShortcutTrigger::parse_string("<Control>b")
        .expect("valid Ctrl+B accelerator");
    shortcuts.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(shortcut_action)));
    window.add_controller(shortcuts);
    let main_panel = GtkBox::new(Orientation::Vertical, 0);
    main_panel.add_css_class("settings-main");
    main_panel.set_hexpand(true);
    main_panel.set_vexpand(true);
    let scroll = gtk::ScrolledWindow::new();
    scroll.add_css_class("settings-scroll");
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    // Compact pages fit at normal laptop sizes. In very narrow windows, or
    // if a service supplies unusually long content, a horizontal scrollbar
    // exposes all controls instead of clipping the right side permanently.
    scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    scroll.set_child(Some(&stack));
    let scroll_on_navigation = scroll.downgrade();
    stack.connect_visible_child_name_notify(move |_| {
        // Navigation starts at the new page's heading, not at the scroll
        // offset of a potentially much longer category just left. A weak
        // reference avoids retaining the Stack through its parent scroller.
        if let Some(scroll_on_navigation) = scroll_on_navigation.upgrade() {
            scroll_on_navigation.vadjustment().set_value(0.0);
            scroll_on_navigation.hadjustment().set_value(0.0);
        }
    });
    main_panel.append(&scroll);
    root.append(&main_panel);
    window.set_child(Some(&root));
    window.present();
    layout::install_audit(&window, &sidebar_revealer, &scroll, &stack);
    if std::env::var_os("MELANIA_PROFILE_SETTINGS").is_some() {
        eprintln!("MELANIA_SETTINGS_FIRST_WINDOW_MS={}",first_window_start.elapsed().as_millis());
    }
    if let Some(name)=stack.visible_child_name() {activate_page(name.as_str());}
    // Isolated real-Wayland CI explicitly visits a functional, lazy category.
    // Normal user sessions never auto-navigate or modify any preference.
    if std::env::var_os("MELANIA_SMOKE_SETTINGS_LAZY").as_deref()
        ==Some(std::ffi::OsStr::new("1")) {
        let audit_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(350),move ||{
            audit_stack.set_visible_child_name("xfce-panel");
        });
    }
    // Isolated end-to-end check exercises both background service queries.
    // Ordinary sessions never auto-navigate or toggle system radios.
    if std::env::var_os("MELANIA_SMOKE_SETTINGS_SERVICES").as_deref()
        ==Some(std::ffi::OsStr::new("1")) {
        let network_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(750),move ||{
            network_stack.set_visible_child_name("network");
        });
        let bluetooth_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(1250),move ||{
            bluetooth_stack.set_visible_child_name("bluetooth");
            eprintln!("MELANIA_SETTINGS_ASYNC_NAVIGATION_OK");
        });
    }
    // Explicit CI navigation exercises genuine PipeWire and power services
    // without invoking any volume/mute/profile write action.
    if std::env::var_os("MELANIA_SMOKE_SETTINGS_HARDWARE").as_deref()
        ==Some(std::ffi::OsStr::new("1")) {
        let audio_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(1900),move ||{
            audio_stack.set_visible_child_name("audio");
        });
        let power_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(2500),move ||{
            power_stack.set_visible_child_name("power");
            eprintln!("MELANIA_SETTINGS_AUDIO_POWER_NAVIGATION_OK");
        });
    }
    // Real isolated Wayland integration visits Storage and Display without
    // touching brightness or host compositor output configuration.
    if std::env::var_os("MELANIA_SMOKE_SETTINGS_STORAGE_DISPLAY").as_deref()
        ==Some(std::ffi::OsStr::new("1")) {
        let storage_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(3100),move ||{
            storage_stack.set_visible_child_name("storage");
        });
        let display_stack=stack.clone();
        gtk::glib::timeout_add_local_once(Duration::from_millis(3800),move ||{
            display_stack.set_visible_child_name("display");
            eprintln!("MELANIA_SETTINGS_STORAGE_DISPLAY_NAVIGATION_OK");
        });
    }
    if audit_settings {
        // The initial page may be selected before the signal handler is wired.
        eprintln!("MELANIA_SETTINGS_ACTIVE_PAGE={}",
            stack.visible_child_name().as_deref().unwrap_or("none"));
    }
}


/// Prefer Melania's freedesktop icon theme inside Melania applications.
/// During development, assets can be loaded directly from the source tree;
/// packaged installations use XDG_DATA_HOME/icons/Melania instead.
/// Does not change the icon theme of the user's other desktop sessions.
fn setup_melania_icon_theme() {
    let prefs=melania_config::load().unwrap_or_default();
    if let Some(display)=gtk::gdk::Display::default() {
        let icons=gtk::IconTheme::for_display(&display);
        for location in melania_config::bundled_icon_paths() {
            if location.is_dir() {icons.add_search_path(&location);}
        }
    }
    if let Some(settings)=gtk::Settings::default() {
        settings.set_property("gtk-icon-theme-name",
            melania_config::resolved_icon_theme(&prefs));
    }
}

// Canonical category map: all 26 registered pages have an accessible sidebar
// entry, and the CLI uses the same names. Legacy XFCE deep links are redirected
// to these pages rather than opening redundant, unreachable placeholder tabs.
const SETTINGS_NAVIGATION: [(&str, &str, &str); 26] = [
    ("Sistema", "system", "computer"),
    ("Monitor di sistema", "monitor", "applications-system"),
    ("Schermo", "display", "video-display"),
    ("Audio", "audio", "audio-volume-high"),
    ("Alimentazione", "power", "battery"),
    ("Archiviazione", "storage", "drive-harddisk"),
    ("Rete", "network", "network-workgroup"),
    ("Bluetooth", "bluetooth", "bluetooth"),
    ("Dispositivi", "devices", "input-keyboard"),
    ("Sessione e avvio", "xfce-session", "system-run"),
    ("Aspetto", "appearance", "preferences-desktop-theme"),
    ("Scrivania e sfondo", "xfce-desktop", "user-desktop"),
    ("Desktop e finestre", "desktop", "preferences-system-windows"),
    ("Pannello e barra", "xfce-panel", "preferences-desktop-toolbar"),
    ("Spazi di lavoro", "workspaces", "view-grid"),
    ("Scorciatoie", "shortcuts", "input-keyboard"),
    ("Notifiche", "notifications", "preferences-system-notifications"),
    ("Accessibilità", "accessibility", "preferences-desktop-accessibility"),
    ("App", "applications", "applications-other"),
    ("App predefinite", "xfce-preferred", "applications-default"),
    ("Associazioni file", "xfce-mime", "text-x-generic"),
    ("Account", "account", "avatar-default"),
    ("Privacy e sicurezza", "privacy", "security-high"),
    ("Lingua e regione", "region", "preferences-desktop-locale"),
    ("Data e ora", "datetime", "x-office-calendar"),
    ("Informazioni", "about", "dialog-information"),
];
fn is_valid_page(page: &str) -> bool {
    SETTINGS_NAVIGATION.iter().any(|(_, target, _)| *target == page)
        || xfce_pages::is_known_page(page)
}

fn main() -> gtk::glib::ExitCode {
    // Handle remote positional page requests even when Settings is already
    // open, using GTK's normal single-instance application activation.
    let app = Application::builder()
        .application_id("org.melaniadesktop.Settings")
        .flags(gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let requested_page: Rc<RefCell<String>> = Rc::new(RefCell::new("system".into()));
    let stack: Rc<RefCell<Option<Stack>>> = Rc::new(RefCell::new(None));
    let requested = requested_page.clone();
    let stack_for_activate = stack.clone();
    app.connect_activate(move |app| {
        let page = requested.borrow().clone();
        if let Some(window) = app.active_window() {
            if let Some(ref stack) = *stack_for_activate.borrow() {
                stack.set_visible_child_name(&page);
            }
            window.present();
        } else {
            build_ui(app, &page, &stack_for_activate);
        }
    });
    let requested = requested_page.clone();
    app.connect_command_line(move |app, command_line| {
        let args = command_line.arguments();
        let page = args.get(1).and_then(|arg| arg.to_str()).unwrap_or("system");
        if !is_valid_page(page) {
            eprintln!("Melania Settings: sezione non valida: {page}");
            return gtk::glib::ExitCode::FAILURE;
        }
        *requested.borrow_mut() = xfce_pages::canonical_page(page).to_string();
        app.activate();
        gtk::glib::ExitCode::SUCCESS
    });
    app.run()
}
