//! First independent GTK4 layer-shell taskbar for Melania.
//! This requires a compositor advertising zwlr_layer_shell_v1.
//! Window list comes from compositor IPC; thumbnails still require compositor capture.
mod window_groups;
mod session_actions;
mod start_history;
mod start_favorites;
mod start_search;
mod start_layout;
mod file_index;
mod start_file_search;
mod battery_indicator;
mod battery_model;
mod panel_preferences;
mod task_preview;
mod screenshot;
use gtk::{self, gdk, gio, glib, prelude::*};
use gtk::{Application, ApplicationWindow, Box as GtkBox, Button, Entry, Image, Label, Orientation, Picture};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use melania_services as services;
use std::{cell::{Cell, RefCell}, collections::VecDeque, fs, io::Write, os::unix::{fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt}, net::UnixDatagram}, path::{Path, PathBuf}, process::Command, rc::Rc, thread, time::{Duration, Instant}};
use melania_control::{request as control_request, current_workspace, start_toggle_socket_path, Command as WindowCommand, WindowInfo, SOCKET_ENV};

const APP_ID: &str = "org.melaniadesktop.Panel";

fn app_command(program: &str) -> std::io::Result<Command> {
    if program != "melania-settings" ||
        std::env::var("MELANIA_QEMU_GTK_SETTINGS_PAYLOAD").as_deref() != Ok("YES_DISPOSABLE_QEMU")
    {
        return Ok(Command::new(program));
    }
    // The test lane must exercise the exact manifest-verified binary, not
    // fall back to a similarly named executable installed in the guest.
    let path=Path::new("/mnt/melania-native-package/melania-settings");
    let metadata=fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.uid()!=0 || metadata.mode() & 0o7777 != 0o555 ||
        path.canonicalize()?.as_path()!=path {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,
            "Settings is not the immutable VM payload"));
    }
    Ok(Command::new(path))
}

fn run(program: &str) {
    if let Err(e)=app_command(program).and_then(|mut cmd|cmd.spawn()) {
        eprintln!("Melania panel cannot launch {program}: {e}");
    }
}
fn label(txt:&str,class:&str)->Label{
    let l=Label::new(Some(txt)); l.set_xalign(0.0); if !class.is_empty() {l.add_css_class(class);} l
}
fn make_surface(app:&Application,kind:Layer,anchors:&[Edge],width:i32,height:i32,margin:i32,namespace:&str,exclusive:i32)->ApplicationWindow {
    let w=ApplicationWindow::builder().application(app).default_width(width).default_height(height).decorated(false).build();
    let appearance = melania_config::load().unwrap_or_default();
    w.add_css_class(&format!("melania-theme-{}", appearance.appearance_theme()));
    // gtk4-layer-shell must be initialized before any realization.
    w.init_layer_shell();w.set_namespace(Some(namespace));w.set_layer(kind);
    for &edge in anchors {w.set_anchor(edge,true);}
    if anchors.contains(&Edge::Bottom) {w.set_margin(Edge::Bottom,margin);}
    if anchors.contains(&Edge::Top) {w.set_margin(Edge::Top,margin);}
    if anchors.contains(&Edge::Left) {w.set_margin(Edge::Left,margin);}
    if anchors.contains(&Edge::Right) {w.set_margin(Edge::Right,margin);}
    w.set_exclusive_zone(exclusive);
    w
}
/// Smithay 0.7 retains a pre-commit layer role validator on the underlying
/// wl_surface after GTK destroys a layer role; GTK then commits an empty
/// buffer and the validator disconnects the whole Panel. Preserve the real
/// layer role instead: slide Start completely outside the output and release
/// keyboard focus, then bring it back on demand. The hidden surface is still
/// alive, so a second Super press does not recreate a broken Wayland role.
const START_HIDE_OFFSET: i32 = -4000;
const START_LEFT_MARGIN: i32 = 8;
fn start_search_entry(w:&ApplicationWindow) -> Option<Entry> {
    let overlay=w.child()?.downcast::<gtk::Overlay>().ok()?;
    let root=overlay.child()?;
    root.first_child()?.downcast::<Entry>().ok()
}
fn hide_start_surface(w:&ApplicationWindow) {
    if !w.is_visible() || w.has_css_class("melania-start-concealed") {return;}
    w.add_css_class("melania-start-concealed");
    w.set_keyboard_mode(KeyboardMode::None);
    w.set_margin(Edge::Left,START_HIDE_OFFSET);
    w.set_opacity(0.0);
    if let Some(entry)=start_search_entry(w) { entry.set_text(""); }
}
fn present_start_surface(w:&ApplicationWindow) {
    fit_start_surface(w);
    let was_hidden=w.has_css_class("melania-start-concealed");
    w.remove_css_class("melania-start-concealed");
    w.set_margin(Edge::Left,START_LEFT_MARGIN);
    w.set_opacity(1.0);
    // Labwc can transfer keyboard focus normally when another window is
    // selected. Keep the native compositor's existing exclusive contract.
    if std::env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()==Ok("labwc"){
        w.set_keyboard_mode(KeyboardMode::OnDemand);
    }else{w.set_keyboard_mode(KeyboardMode::Exclusive);}
    if !w.is_visible() {w.present();}
    if was_hidden {
        if let Some(entry)=start_search_entry(w) {
            glib::idle_add_local_once(move || { let _=entry.grab_focus(); });
        }
    }
}
// Smithay retains a layer-role validator across GTK surface unmaps. Hiding
// any auxiliary layer with set_visible(false) after it has been presented can
// disconnect the *entire panel client*, including the taskbar. Keep the role
// mapped, move the popup entirely beyond the output, and suppress its focus.
const POPUP_HIDE_RIGHT_MARGIN: i32 = -4000;
const POPUP_RIGHT_MARGIN: i32 = 12;
fn popup_is_open(w:&ApplicationWindow) -> bool {
    w.is_visible() && !w.has_css_class("melania-popup-concealed")
}
fn hide_popup_surface(w:&ApplicationWindow) {
    if !popup_is_open(w) { return; }
    w.add_css_class("melania-popup-concealed");
    w.set_keyboard_mode(KeyboardMode::None);
    w.set_margin(Edge::Right, POPUP_HIDE_RIGHT_MARGIN);
    w.set_opacity(0.0);
}
fn present_popup_surface(w:&ApplicationWindow) {
    let was_open=popup_is_open(w);
    w.remove_css_class("melania-popup-concealed");
    w.set_margin(Edge::Right, POPUP_RIGHT_MARGIN);
    w.set_opacity(1.0);
    w.set_keyboard_mode(KeyboardMode::OnDemand);
    if !w.is_visible() { w.present(); }
    // Concealed popups keep their layer role and do not emit map again.
    // Only Quick has this window action; refresh on every actual reveal.
    if !was_open {
        if let Some(action)=w.lookup_action("refresh-quick-controls") {
            action.activate(None);
        }
    }
}
fn toggle_surface(w:&ApplicationWindow,other:&ApplicationWindow) {
    if other.has_css_class("melania-start-surface") {
        hide_start_surface(other);
    } else { hide_popup_surface(other); }
    if w.has_css_class("melania-start-surface") {
        if w.is_visible() && !w.has_css_class("melania-start-concealed") {
            hide_start_surface(w);
        } else {present_start_surface(w);}
    } else if popup_is_open(w) {
        hide_popup_surface(w);
    } else {
        present_popup_surface(w);
    }
}
/// XDG user dirs are normally stored in user-dirs.dirs, not exported as
/// XDG_DOCUMENTS_DIR environment variables. Ask the desktop service first,
/// and fall back to localized existing folders without shell interpolation.
fn xdg_shortcut_directory(kind: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    if kind == "HOME" { return home; }
    if let Ok(output) = Command::new("xdg-user-dir").arg(kind).output() {
        if output.status.success() {
            let location = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !location.is_empty() {
                let path = PathBuf::from(location);
                if path.is_dir() { return path; }
            }
        }
    }
    let candidates: &[&str] = match kind {
        "DESKTOP" => &["Scrivania", "Desktop"],
        "DOCUMENTS" => &["Documenti", "Documents"],
        "PICTURES" => &["Immagini", "Pictures"],
        "DOWNLOAD" => &["Scaricati", "Download", "Downloads"],
        "MUSIC" => &["Musica", "Music"],
        "VIDEOS" => &["Video", "Videos"],
        _ => &[],
    };
    for name in candidates {
        let path = home.join(name);
        if path.is_dir() { return path; }
    }
    home
}

// The build includes two COLOR app icons so Start and the taskbar do not
// depend on a separately generated/installed Fluent theme. Adwaita's generic
// symbolic file/gear glyphs become nearly invisible against the pale Win7
// Start column and the dark Aero taskbar in the Mint 22 labwc session.
// A selected, installed Melania Fluent theme still takes precedence.
fn packaged_core_app_icon(name: &str) -> Option<Image> {
    let bytes: &'static [u8] = match name {
        "org.melaniadesktop.Files" => include_bytes!(
            "../../branding/Melania/64x64/apps/org.melaniadesktop.Files.png"
        ),
        "org.melaniadesktop.Settings" => include_bytes!(
            "../../branding/Melania/64x64/apps/org.melaniadesktop.Settings.png"
        ),
        "applications-accessories" => include_bytes!("../../branding/Melania/64x64/apps/applications-accessories.png"),
        "preferences-desktop-accessibility" => include_bytes!("../../branding/Melania/64x64/apps/preferences-system-privacy.png"),
        "applications-development" => include_bytes!("../../branding/Melania/64x64/apps/utilities-terminal.png"),
        "applications-education" => include_bytes!("../../branding/Melania/64x64/apps/x-office-calendar.png"),
        "applications-games" => include_bytes!("../../branding/Melania/64x64/apps/applications-games.png"),
        "applications-graphics" => include_bytes!("../../branding/Melania/64x64/apps/applications-graphics.png"),
        "applications-internet" => include_bytes!("../../branding/Melania/64x64/apps/applications-internet.png"),
        "applications-multimedia" => include_bytes!("../../branding/Melania/64x64/apps/applications-multimedia.png"),
        "applications-office" => include_bytes!("../../branding/Melania/64x64/apps/applications-office.png"),
        "applications-science" => include_bytes!("../../branding/Melania/64x64/apps/accessories-calculator.png"),
        "applications-system" => include_bytes!("../../branding/Melania/64x64/apps/applications-system.png"),
        "melania-start-favorites" => include_bytes!("../../branding/Melania/64x64/apps/melania-start-favorites.png"),
        "applications-other" => include_bytes!("../../branding/Melania/64x64/apps/system-file-manager.png"),
        "wine" => include_bytes!("../../branding/Melania/64x64/apps/system-software-install.png"),
        "preferences-system" => include_bytes!("../../branding/Melania/64x64/apps/preferences-system.png"),
        "system-software-update" => include_bytes!("../../branding/Melania/64x64/apps/system-software-update.png"),
        "document-open-recent-symbolic" => include_bytes!("../../branding/Melania/64x64/apps/org.melaniadesktop.Files.png"),
        _ => return None,
    };
    match gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)) {
        Ok(texture) => {
            let image = Image::from_paintable(Some(&texture));
            image.add_css_class("melania-color-app-icon");
            Some(image)
        }
        Err(error) => {
            eprintln!("Melania embedded app icon {name}: {error}");
            None
        }
    }
}

fn active_fluent_theme() -> bool {
    gtk::Settings::default()
        .map(|settings| settings.property::<String>("gtk-icon-theme-name"))
        .is_some_and(|name| name.starts_with("Melania-Fluent-"))
}

// Prefer original Fluent artwork, but never allow a blank/pale generic
// symbolic icon for Melania's first two Start items or its running windows.
fn icon_with_fallback(primary: &str, fallback: &str) -> Image {
    let available = gdk::Display::default()
        .map(|display| gtk::IconTheme::for_display(&display).has_icon(primary))
        .unwrap_or(false);
    if matches!(primary,"org.melaniadesktop.Files"|"org.melaniadesktop.Settings")
        && (!active_fluent_theme() || !available)
    {
        if let Some(image) = packaged_core_app_icon(primary) {return image;}
    }
    Image::from_icon_name(if available { primary } else { fallback })
}

// Window app IDs may be reverse-DNS names or executable names rather than
// freedesktop icon names. Normalize our own apps and resolve installed desktop
// launchers before falling back to a generic, visible taskbar glyph.
fn taskbar_app_icon(app_id: &str) -> Image {
    let lower=app_id.to_ascii_lowercase();
    // Prefer the actual Melania Fluent app artwork for our own windows.
    // Generic freedesktop aliases are used only when a theme is missing.
    if lower.contains("melania") && lower.contains("files") {
        return icon_with_fallback("org.melaniadesktop.Files","system-file-manager");
    }
    if lower.contains("melania") && lower.contains("settings") {
        return icon_with_fallback("org.melaniadesktop.Settings","preferences-system");
    }
    // Prefer installed desktop entry art for third-party applications;
    // resolve exact application IDs first, not semantic theme lookalikes.
    // A full GIO desktop-app enumeration is expensive. Taskbar refreshes
    // must not repeat it for each window, especially during session startup.
    // Cache successful icon lookups on the GTK main thread for this session.
    thread_local! {
        static ICON_CACHE: RefCell<std::collections::HashMap<String, Option<gio::Icon>>> =
            RefCell::new(std::collections::HashMap::new());
    }
    let cached=ICON_CACHE.with(|cache| {
        if let Some(icon)=cache.borrow().get(app_id) {return icon.clone();}
        let desktop_id=format!("{app_id}.desktop");
        let icon=gio::AppInfo::all().into_iter().find(|app| {
            app.id().as_deref()==Some(app_id)
                || app.id().as_deref()==Some(desktop_id.as_str())
        }).and_then(|app|app.icon());
        // Do not cache misses: an application installed during this session
        // can still gain its correct icon on the next window-list update.
        if icon.is_some() {
            cache.borrow_mut().insert(app_id.to_owned(),icon.clone());
        }
        icon
    });
    if let Some(icon)=cached {return Image::from_gicon(&icon);}
    icon_with_fallback(app_id,"application-x-executable")
}

// The original Melania Fluent theme ships exact GTK application-ID aliases.
 // Never replace them with hard-coded Cairo folder/gear pictograms.
fn icon_row(text: &str, icon_name: &str, class: &str) -> Button {
    let button = Button::new();
    button.add_css_class(class);
    let is_category=class=="melania-launcher-nav-item";
    let row = GtkBox::new(Orientation::Horizontal, if is_category {7}else{10});
    // Resolve the exact app name before falling back to a distro icon.
    // Fluent artwork must be visible in Start, not just in Files/Settings.
    let fallback=match icon_name {
        "org.melaniadesktop.Settings" => "preferences-system",
        "org.melaniadesktop.Files" => "system-file-manager",
        _ => "application-x-executable",
    };
    let icon=if is_category && !gdk::Display::default().is_some_and(|display|
        gtk::IconTheme::for_display(&display).has_icon(icon_name))
    {
        packaged_core_app_icon(icon_name).unwrap_or_else(||icon_with_fallback(icon_name,fallback))
    }else{icon_with_fallback(icon_name,fallback)};
    icon.set_pixel_size(if is_category {24}else if class=="melania-shortcut" {22}else{28});
    icon.add_css_class("melania-menu-app-icon");
    row.append(&icon);
    let caption = label(text, "melania-row-text");
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caption.set_width_chars(1);
    caption.set_max_width_chars(if is_category {23}else{36});
    button.set_tooltip_text(Some(text));
    caption.set_hexpand(true);
    row.append(&caption);
    button.set_child(Some(&row));
    button
}


const TASKBAR_APP_ICON_SIZE: i32 = 38;

/// Keep the session control recognizable even on icon packs without a
/// usable system-shutdown glyph.
fn session_power_glyph(light: bool) -> gtk::DrawingArea {
    let drawing=gtk::DrawingArea::new();
    drawing.set_content_width(22);
    drawing.set_content_height(22);
    drawing.set_draw_func(move |_, cr, width, height| {
        if width<=0 || height<=0 { return; }
        cr.scale(width as f64 / 24.0, height as f64 / 24.0);
        if light { cr.set_source_rgb(0.20,0.30,0.42); }
        else { cr.set_source_rgb(0.94,0.97,1.0); }
        cr.set_line_width(2.5);
        cr.arc(12.0,12.5,8.0,-1.03,4.17);
        let _=cr.stroke();
        cr.move_to(12.0,2.0);
        cr.line_to(12.0,11.2);
        let _=cr.stroke();
    });
    drawing
}

fn start_settings_gear() -> gtk::DrawingArea {
    let drawing=gtk::DrawingArea::new();
    drawing.set_content_width(26);
    drawing.set_content_height(26);
    drawing.set_halign(gtk::Align::Center);
    drawing.set_valign(gtk::Align::Center);
    drawing.set_draw_func(|area,cr,width,height| {
        if width<=0 || height<=0 {return;}
        let side=f64::from(width.min(height));
        cr.translate((f64::from(width)-side)/2.0,(f64::from(height)-side)/2.0);
        cr.scale(side/96.0,side/96.0);
        let light=area.root().and_then(|root|root.downcast::<gtk::Window>().ok())
            .is_some_and(|window|window.has_css_class("melania-theme-light")
                && !window.has_css_class("melania-high-contrast"));
        if light {cr.set_source_rgb(0.16,0.29,0.42);}
        else {cr.set_source_rgb(0.94,0.97,1.0);}
        // Deliberately use our own unboxed gear. The distro's generic
        // preferences-system-symbolic may be crossed tools instead.
        let teeth=[
            (40.0,11.0),(56.0,11.0),(59.0,22.0),(67.0,26.0),
            (78.0,22.0),(87.0,36.0),(79.0,45.0),(79.0,53.0),
            (87.0,62.0),(78.0,76.0),(67.0,72.0),(59.0,76.0),
            (56.0,86.0),(40.0,86.0),(37.0,76.0),(29.0,72.0),
            (18.0,76.0),(9.0,62.0),(17.0,53.0),(17.0,45.0),
            (9.0,36.0),(18.0,22.0),(29.0,26.0),(37.0,22.0),
        ];
        cr.set_line_width(7.0);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.move_to(teeth[0].0,teeth[0].1);
        for &(x,y) in &teeth[1..] {cr.line_to(x,y);}
        cr.close_path();
        let _=cr.stroke();
        cr.arc(48.0,49.0,13.0,0.0,std::f64::consts::TAU);
        let _=cr.stroke();
    });
    drawing
}

fn confirm_session_action(parent: &ApplicationWindow, action: session_actions::Action) {
    // A separate positive response is required for every action, including
    // log out; merely opening Start can never change system/session state.
    if let Err(reason) = session_actions::availability(action) {
        eprintln!("Melania session action unavailable: {reason}");
        return;
    }
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .message_type(gtk::MessageType::Question)
        .buttons(gtk::ButtonsType::None)
        .text(format!("{}?", action.label()))
        .secondary_text("Confermi questa operazione? I documenti non salvati potrebbero andare persi.")
        .build();
    dialog.add_button("Annulla", gtk::ResponseType::Cancel);
    dialog.add_button("Conferma", gtk::ResponseType::Accept);
    let owner = parent.clone();
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response != gtk::ResponseType::Accept { return; }
        if let Err(reason) = session_actions::perform(action) {
            let error = gtk::MessageDialog::builder()
                .transient_for(&owner)
                .modal(true)
                .message_type(gtk::MessageType::Error)
                .buttons(gtk::ButtonsType::Close)
                .text("Operazione non riuscita")
                .secondary_text(&reason)
                .build();
            error.connect_response(|dialog, _| dialog.close());
            error.present();
        }
    });
    dialog.present();
}

#[derive(Clone)]
enum StartApp {
    Builtin(&'static str,&'static str,&'static str),
    Installed(gio::AppInfo),
}
const START_BUILTINS:[StartApp;2]=[
    StartApp::Builtin("melania-files","File","org.melaniadesktop.Files"),
    StartApp::Builtin("melania-settings","Impostazioni","org.melaniadesktop.Settings"),
];
impl StartApp {
    fn id(&self)->Option<String>{
        match self {Self::Builtin(program,_,_)=>Some((*program).into()),
            Self::Installed(app)=>app.id().map(|id|id.to_string())}
    }
    fn name(&self)->String{
        match self {Self::Builtin(_,name,_)=> (*name).into(),Self::Installed(app)=>app.name().to_string()}
    }
    fn search_keywords(&self)->String {
        match self {
            Self::Builtin("melania-files",..)=>"melania files gestore file esplora cartelle".into(),
            Self::Builtin(..)=>"melania settings preferenze configurazione".into(),
            Self::Installed(app)=>format!("{} {} {} {}",
                app.display_name(),app.description().unwrap_or_default(),
                app.id().unwrap_or_default(),app.executable().unwrap_or_default().display()),
        }
    }
    fn icon(&self)->Image{
        match self {
            Self::Builtin(_,_,icon)=>icon_with_fallback(icon,if *icon=="org.melaniadesktop.Files" {"system-file-manager"}else{"preferences-system"}),
            Self::Installed(app)=>app.icon().map(|v|Image::from_gicon(&v))
                .unwrap_or_else(||Image::from_icon_name("application-x-executable")),
        }
    }
    fn category(&self)->usize{
        match self {
            Self::Builtin("melania-settings",..)=>start_favorites::PREFERENCES,
            Self::Builtin(..)=>start_favorites::SYSTEM_TOOLS,
            Self::Installed(app)=>{
                let categories=app.downcast_ref::<gio_unix::DesktopAppInfo>().and_then(|desktop|desktop.categories());
                start_favorites::category(categories.as_deref().unwrap_or(""),app.id().as_deref())
            },
        }
    }
    fn launch(&self,window:&ApplicationWindow) {
        let launched=match self {
            Self::Builtin(program,_,_)=>app_command(program).and_then(|mut cmd|cmd.spawn()).map(|_|()).map_err(|e|e.to_string()),
            Self::Installed(app)=>app.launch(&[],None::<&gio::AppLaunchContext>).map_err(|e|e.to_string()),
        };
        match launched {
            Ok(())=>{
                if let Some(id)=self.id(){
                    let id=match self {Self::Builtin(_,_,desktop)=>*desktop,_=>id.as_str()};
                    start_history::record_launch(id);
                }
                hide_start_surface(window);
            },
            Err(e)=>eprintln!("Melania Start launch: {e}"),
        }
    }
}

type Favorites=Rc<RefCell<Vec<String>>>;
type RepaintFavorites=Rc<RefCell<Option<Rc<dyn Fn()>>>>;

fn start_app_button(app:&StartApp,window:&ApplicationWindow,tile:bool)->Button{
    let btn=Button::new();
    btn.add_css_class(if tile {"melania-favorite-tile"}else{"melania-action"});
    let name=app.name();
    btn.set_tooltip_text(Some(&name));
    let row=GtkBox::new(if tile {Orientation::Vertical}else{Orientation::Horizontal},if tile {5}else{10});
    let icon=app.icon();
    icon.set_pixel_size(if tile {40}else{28});
    if tile{icon.set_halign(gtk::Align::Center);}
    row.append(&icon);
    let caption=label(&name,"melania-row-text");
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caption.set_width_chars(1);
    caption.set_max_width_chars(if tile{12}else{36});
    caption.set_hexpand(true);
    if tile{caption.set_xalign(0.5);}
    row.append(&caption);
    btn.set_child(Some(&row));
    let app=app.clone();let owner=window.downgrade();
    btn.connect_clicked(move |_|if let Some(window)=owner.upgrade(){app.launch(&window);});
    btn
}

fn start_app_context(btn:&Button,id:String,ids:Favorites,repaint:RepaintFavorites,status:Label) {
    if !start_history::valid_id(&id){return;}
    let popup=gtk::Popover::new();
    popup.add_css_class("melania-pin-popover");
    popup.set_parent(btn);
    let list=GtkBox::new(Orientation::Vertical,3);
    list.add_css_class("melania-pin-menu");
    let edit=Button::with_label("Aggiungi ai preferiti");
    let left=Button::with_label("Sposta prima");
    let right=Button::with_label("Sposta dopo");
    let pin=Button::with_label("Aggiungi alla barra");
    for action in [&edit,&left,&right,&pin]{action.add_css_class("melania-pin-choice");list.append(action);}
    popup.set_child(Some(&list));
    for (action,offset) in [(&edit,0),(&left,-1),(&right,1)] {
        let (id,ids,repaint,status,popup)=(id.clone(),ids.clone(),repaint.clone(),status.clone(),popup.clone());
        action.connect_clicked(move |_|{
            let mut next=ids.borrow().clone();
            if offset==0 {
                if let Some(index)=next.iter().position(|v|v==&id){next.remove(index);}
                else if next.len()<start_favorites::LIMIT {next.push(id.clone());}
                else {status.set_text("Hai già 8 preferiti. Rimuovine uno per aggiungerne un altro.");popup.popdown();return;}
            } else if !start_favorites::move_by(&mut next,&id,offset){popup.popdown();return;}
            if let Err(e)=start_favorites::persist(&next) {
                status.set_text("Non ho potuto salvare i preferiti.");
                eprintln!("Melania Start favorites: {e}");
            } else {
                *ids.borrow_mut()=next;
                status.set_text("Preferiti aggiornati");
                popup.popdown();
                if let Some(update)=repaint.borrow().as_ref(){update();}
            }
        });
    }
    let id_for_pin=id.clone();let close=popup.clone();
    pin.connect_clicked(move |_|{toggle_pin(&id_for_pin);close.popdown();});
    let open=Rc::new(move ||{
        let found=ids.borrow().iter().position(|v|v==&id);
        edit.set_label(if found.is_some(){"Rimuovi dai preferiti"}else{"Aggiungi ai preferiti"});
        left.set_visible(found.is_some_and(|p|p>0));
        right.set_visible(found.is_some_and(|p|p+1<ids.borrow().len()));
        pin.set_label(if load_pins().contains(&id){"Rimuovi dalla barra"}else{"Aggiungi alla barra"});
        popup.popup();
    });
    let click=gtk::GestureClick::new();click.set_button(3);
    let pointer_open=open.clone();click.connect_pressed(move |_,_,_,_|pointer_open());
    btn.add_controller(click);
    let key=gtk::EventControllerKey::new();
    key.connect_key_pressed(move |_,key,_,mods|{
        if key==gdk::Key::Menu || (key==gdk::Key::F10 && mods.contains(gdk::ModifierType::SHIFT_MASK)){
            open();glib::Propagation::Stop
        }else{glib::Propagation::Proceed}
    });
    btn.add_controller(key);
}

fn start_profile_avatar()->gtk::Widget {
    let avatar=glib::home_dir().join(".face");
    if fs::metadata(&avatar).is_ok_and(|meta|meta.is_file() && meta.len()<=4*1024*1024) {
        use std::io::Read;
        let mut bytes=Vec::new();
        if fs::File::open(&avatar).and_then(|file|file.take(4*1024*1024+1).read_to_end(&mut bytes)).is_ok()
            && bytes.len()<=4*1024*1024
        {
            if let Ok(texture)=gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
                let picture=Picture::for_paintable(&texture);
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_can_shrink(true);
                picture.set_size_request(46,46);
                return picture.upcast();
            }
        }
    }
    let fallback=Image::from_icon_name("avatar-default-symbolic");
    fallback.set_pixel_size(34);
    fallback.upcast()
}

/// GDK reports logical output dimensions, so HiDPI/fractional scaling must
/// not be applied a second time. Re-evaluate the menu when opened or mapped,
/// since the compositor can reassign it after changing resolution/outputs.
fn fit_start_surface(w:&ApplicationWindow) {
    let Some(display)=gdk::Display::default() else{return;};
    let monitor=w.surface().and_then(|surface|display.monitor_at_surface(&surface))
        .filter(|monitor|monitor.is_valid())
        .or_else(|| {
            let monitors=display.monitors();
            (0..monitors.n_items()).filter_map(|index|monitors.item(index))
                .filter_map(|item|item.downcast::<gdk::Monitor>().ok()).find(|monitor|monitor.is_valid())
        });
    let Some(monitor)=monitor else{return;};
    let geometry=monitor.geometry();
    let panel_height=i32::from(melania_config::load().unwrap_or_default().panel_height);
    let fit=start_layout::fit(geometry.width(),geometry.height(),panel_height);
    if fit.narrow {w.add_css_class("melania-launcher-narrow");}
    else {w.remove_css_class("melania-launcher-narrow");}
    if fit.compact {w.add_css_class("melania-launcher-compact");}
    else {w.remove_css_class("melania-launcher-compact");}
    if w.default_width()!=fit.width || w.default_height()!=fit.height {
        w.set_default_size(fit.width,fit.height);
        if std::env::var_os("MELANIA_SMOKE_START_LAYOUT").is_some(){
            eprintln!("MELANIA_START_LAYOUT output={}x{} requested={}x{} compact={} narrow={}",
                geometry.width(),geometry.height(),fit.width,fit.height,fit.compact,fit.narrow);
        }
    }
}

fn start_window(app:&Application)->ApplicationWindow {
    let w=make_surface(app,Layer::Overlay,&[Edge::Left,Edge::Bottom],570,530,0,"melania-start",0);
    w.set_margin(Edge::Left,START_LEFT_MARGIN);
    w.set_margin(Edge::Bottom,6);
    w.add_css_class("melania-start-surface");
    w.set_keyboard_mode(KeyboardMode::Exclusive);
    let overlay=gtk::Overlay::new();
    let root=GtkBox::new(Orientation::Vertical,0);
    root.add_css_class("melania-panel");
    root.add_css_class("melania-start-panel");
    root.add_css_class("melania-launcher");
    root.set_margin_top(30);
    let prefs=melania_config::load().unwrap_or_default();
    if prefs.high_contrast {root.add_css_class("high-contrast");}
    let light_controls=prefs.appearance_theme()=="light";
    let query=Entry::builder().placeholder_text("Cerca app, cartelle o impostazioni…").build();
    query.add_css_class("melania-entry");
    // The full remaining header width belongs to search, while a reserved
    // trailing strip keeps the protruding profile tile out of the input.
    query.set_halign(gtk::Align::Fill);
    query.set_hexpand(true);
    query.set_width_chars(12);
    query.set_max_width_chars(36);
    query.set_margin_end(90);
    query.set_icon_from_icon_name(gtk::EntryIconPosition::Primary,Some("system-search-symbolic"));
    root.append(&query);
    let mapped_search=query.clone();
    w.connect_map(move |surface| { fit_start_surface(surface); let _=mapped_search.grab_focus(); });
    let escape=gtk::EventControllerKey::new();
    let escape_owner=w.clone();
    escape.connect_key_pressed(move |_,key,_,_|{
        if key==gdk::Key::Escape {hide_start_surface(&escape_owner);glib::Propagation::Stop}
        else {glib::Propagation::Proceed}
    });
    w.add_controller(escape);

    let layout=GtkBox::new(Orientation::Horizontal,12);
    layout.add_css_class("melania-launcher-layout");
    layout.set_vexpand(true);
    let nav=GtkBox::new(Orientation::Vertical,4);
    nav.add_css_class("melania-launcher-nav");
    let browse=icon_row("Tutte le app","view-grid-symbolic","melania-launcher-nav-item");
    let back=icon_row("Preferiti","melania-start-favorites","melania-launcher-nav-item");
    nav.append(&browse);
    nav.append(&back);
    nav.append(&label("Categorie","melania-launcher-category-heading"));
    let category_list=GtkBox::new(Orientation::Vertical,2);
    let mut category_buttons=Vec::new();
    for (index,(name,icon)) in start_favorites::CATEGORIES.iter().enumerate().skip(1) {
        let button=icon_row(name,icon,"melania-launcher-nav-item");
        category_list.append(&button);
        category_buttons.push((index,button));
    }
    let category_buttons=Rc::new(category_buttons);
    let category_scroll=gtk::ScrolledWindow::new();
    category_scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    category_scroll.add_css_class("melania-launcher-scroll");
    category_scroll.set_overlay_scrolling(false);
    category_scroll.set_min_content_height(48);
    category_scroll.set_propagate_natural_height(false);
    category_scroll.set_vexpand(true);
    category_scroll.set_child(Some(&category_list));
    nav.append(&category_scroll);
    layout.append(&nav);
    let body=gtk::Stack::new();
    body.set_vhomogeneous(false);
    body.set_vexpand(true);
    body.set_hexpand(true);
    let home=GtkBox::new(Orientation::Vertical,8);
    home.add_css_class("melania-launcher-page");
    home.append(&label("Preferiti","melania-launcher-heading"));
    let grid=gtk::Grid::new();
    grid.set_column_spacing(7);
    grid.set_row_spacing(7);
    grid.set_column_homogeneous(true);
    grid.add_css_class("melania-favorite-grid");
    let favorites_scroll=gtk::ScrolledWindow::new();
    favorites_scroll.add_css_class("melania-launcher-scroll");
    favorites_scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    favorites_scroll.set_overlay_scrolling(false);
    favorites_scroll.set_min_content_height(48);
    favorites_scroll.set_propagate_natural_height(false);
    favorites_scroll.set_vexpand(true);
    favorites_scroll.set_child(Some(&grid));
    home.append(&favorites_scroll);
    let status=label("","melania-launcher-hint");
    status.set_wrap(true);
    home.append(&status);
    body.add_named(&home,Some("favorites"));

    let catalog=GtkBox::new(Orientation::Vertical,7);
    catalog.add_css_class("melania-launcher-page");
    let catalog_head=GtkBox::new(Orientation::Horizontal,7);
    let catalog_title=label("Tutte le app","melania-launcher-heading");
    catalog_title.set_hexpand(true);
    catalog_head.append(&catalog_title);
    catalog.append(&catalog_head);
    let scroll=gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    scroll.add_css_class("melania-launcher-scroll");
    scroll.set_overlay_scrolling(false);
    scroll.set_min_content_height(48);
    scroll.set_vexpand(true);
    scroll.set_propagate_natural_height(false);
    let apps_box=GtkBox::new(Orientation::Vertical,2);
    apps_box.add_css_class("melania-start-apps");
    let empty=label("Nessun risultato.","melania-launcher-hint");
    let rows=GtkBox::new(Orientation::Vertical,2);
    apps_box.append(&rows);
    let file_results=start_file_search::FileResults::new(&w,&apps_box,&empty,&prefs);
    apps_box.append(&empty);
    scroll.set_child(Some(&apps_box));
    catalog.append(&scroll);
    body.add_named(&catalog,Some("catalog"));
    body.set_visible_child_name("catalog");
    layout.append(&body);
    root.append(&layout);
    let installed:Rc<RefCell<Vec<StartApp>>>=Rc::new(RefCell::new(START_BUILTINS.to_vec()));
    let ids=Rc::new(RefCell::new(start_favorites::load(|_|true)));
    let repaint:RepaintFavorites=Rc::new(RefCell::new(None));
    let update_grid:Rc<dyn Fn()>={
        let installed=installed.clone();let ids=ids.clone();let grid=grid.clone();
        let repaint=Rc::downgrade(&repaint);let status=status.clone();let owner=w.downgrade();
        Rc::new(move ||{
            let (Some(owner),Some(repaint))=(owner.upgrade(),repaint.upgrade())else{return;};
            while let Some(child)=grid.first_child(){grid.remove(&child);}
            let apps=installed.borrow();
            let saved=ids.borrow();
            for (i,(id,app)) in saved.iter().filter_map(|id|
                apps.iter().find(|app|app.id().as_deref()==Some(id)).map(|app|(id,app))).enumerate(){
                let tile=start_app_button(app,&owner,true);
                start_app_context(&tile,id.clone(),ids.clone(),repaint.clone(),status.clone());
                grid.attach(&tile,(i%3) as i32,(i/3) as i32,1,1);
            }
        })
    };
    *repaint.borrow_mut()=Some(update_grid.clone());
    update_grid();

    type LauncherRows=Rc<RefCell<Vec<(Button,String,String,Option<usize>,Option<String>)>>>;
    let searchable:LauncherRows=Rc::new(RefCell::new(Vec::new()));
    let first_search_result:Rc<RefCell<Option<Button>>>=Rc::new(RefCell::new(None));
    let search_ordered=Rc::new(Cell::new(false));
    let catalog_ready=Rc::new(Cell::new(false));
    let category=Rc::new(Cell::new(0usize));
    let selected_favorites=Rc::new(Cell::new(false));
    let apply_filter:Rc<dyn Fn()>={
        let searchable=searchable.clone();let empty=empty.clone();
        let category=category.clone();let query=query.clone();let title=catalog_title.clone();
        let browse=browse.downgrade();let back=back.downgrade();
        let category_buttons=Rc::downgrade(&category_buttons);
        let selected_favorites=selected_favorites.clone();
        let rows_box=rows.clone();
        let first_search_result=first_search_result.clone();
        let search_ordered=search_ordered.clone();
        let catalog_ready=catalog_ready.clone();let file_results=file_results.clone();
        Rc::new(move ||{
            let term=query.text().trim().to_lowercase();
            let filter=category.get();
            let in_favorites=term.is_empty() && selected_favorites.get();
            let caption=if term.is_empty(){start_favorites::CATEGORIES[filter].0}else{"Risultati"};
            title.set_text(caption);
            let recent=if term.is_empty() && filter==start_favorites::RECENT_CATEGORY {start_history::recent()}else{Vec::new()};
            let rows=searchable.borrow();
            let populated=rows.iter().filter_map(|(_,_,_,kind,_)|*kind).fold(0,|mask,group|mask|group);
            let highlight=|button:&Button,active|{
                if active {button.add_css_class("melania-launcher-nav-active");}
                else {button.remove_css_class("melania-launcher-nav-active");}
            };
            if let Some(browse)=browse.upgrade(){highlight(&browse,!in_favorites && term.is_empty() && filter==0);}
            if let Some(back)=back.upgrade(){highlight(&back,in_favorites);}
            if let Some(buttons)=category_buttons.upgrade(){
                for (index,button) in buttons.iter(){
                    button.set_visible(*index==start_favorites::RECENT_CATEGORY || populated & (1usize<<*index)!=0);
                    highlight(button,!in_favorites && term.is_empty() && filter==*index);
                }
            }
            let mut visible=0;
            let mut matches_ranked=Vec::new();
            for (index,(button,name,keywords,kind,id)) in rows.iter().enumerate(){
                let rank=if !term.is_empty(){start_search::rank(&term,name,keywords)}else{None};
                let matches=if !term.is_empty(){rank.is_some()}
                    else if filter==start_favorites::RECENT_CATEGORY {
                        id.as_ref().is_some_and(|id|recent.contains(id))
                    } else {kind.is_some_and(|mask|filter==0||mask & (1usize<<filter)!=0)};
                button.set_visible(matches);
                visible+=usize::from(matches);
                if let Some(rank)=rank{matches_ranked.push((rank,index));}
            }
            matches_ranked.sort_unstable();
            *first_search_result.borrow_mut()=matches_ranked.first()
                .map(|&(_,i)|rows[i].0.clone());
            // Display exactly the order used by Enter. Restore the original
            // catalog order when the query clears; no approved layout change.
            if !term.is_empty() || search_ordered.replace(false) {
                let mut ordered=matches_ranked.iter().map(|&(_,i)|i).collect::<Vec<_>>();
                let mut matched=vec![false;rows.len()];
                for &i in &ordered{matched[i]=true;}
                ordered.extend((0..rows.len()).filter(|&i|!matched[i]));
                let mut previous:Option<&Button>=None;
                for i in ordered {
                    let button=&rows[i].0;
                    rows_box.reorder_child_after(button,previous);
                    previous=Some(button);
                }
                search_ordered.set(!term.is_empty());
            }
            empty.set_text(if !catalog_ready.get() && !term.is_empty(){
                "Ricerca applicazioni in corso…"
            }else{"Nessun risultato."});
            empty.set_visible(visible==0);
            file_results.update(&term,visible!=0);
            if std::env::var_os("MELANIA_SMOKE_START_SEARCH").is_some() && catalog_ready.get() && !term.is_empty(){
                let first=matches_ranked.first().map(|&(_,i)|rows[i].1.as_str()).unwrap_or("-");
                eprintln!("MELANIA_START_RESULTS query={term} count={visible} first={first}");
            }
        })
    };
    for (index,button) in std::iter::once((0,&browse)).chain(category_buttons.iter().map(|(index,button)|(*index,button))){
        let target=body.clone();let query=query.clone();let category=category.clone();
        let selected_favorites=selected_favorites.clone();let filter=apply_filter.clone();
        let scroll=scroll.clone();
        button.connect_clicked(move |_|{
            selected_favorites.set(false);category.set(index);query.set_text("");
            target.set_visible_child_name("catalog");filter();
            scroll.vadjustment().set_value(0.0);
        });
    }
    let home_body=body.clone();let home_query=query.clone();
    let home_pref=selected_favorites.clone();let home_filter=apply_filter.clone();
    back.connect_clicked(move |_|{
        home_pref.set(true);home_query.set_text("");
        home_body.set_visible_child_name("favorites");home_filter();
    });
    let filter=apply_filter.clone();let target=body.clone();
    let search_pref=selected_favorites.clone();
    let search_scroll=scroll.clone();
    query.connect_changed(move |q|{
        search_scroll.vadjustment().set_value(0.0);
        let typed=!q.text().trim().is_empty();
        if typed && std::env::var("MELANIA_QEMU_GTK_SEARCH_INPUT").as_deref()==Ok("YES_DISPOSABLE_QEMU"){
            eprintln!("MELANIA_QEMU_GTK_START_REAL_SEARCH_TYPED=true");
            if q.text().as_str()=="file" {
                eprintln!("MELANIA_QEMU_GTK_START_SEARCH_FILE_EXACT=true");
            }
            if q.text().as_str()=="impostazioni" &&
                std::env::var("MELANIA_QEMU_GTK_SETTINGS_PAYLOAD").as_deref()==Ok("YES_DISPOSABLE_QEMU")
            {
                eprintln!("MELANIA_QEMU_GTK_START_SETTINGS_QUERY_EXACT=true");
            }
        }
        if typed && std::env::var_os("MELANIA_SMOKE_OPEN_START").is_some(){
            eprintln!("MELANIA_START_SEARCH_RECEIVED");
        }
        target.set_visible_child_name(if typed || !search_pref.get(){"catalog"}else{"favorites"});
        filter();
    });
    let first_for_enter=first_search_result.clone();
    let ready_for_enter=catalog_ready.clone();let file_for_enter=file_results.clone();
    query.connect_activate(move |entry|{
        if entry.text().trim().is_empty() || !ready_for_enter.get(){return;}
        let first=first_for_enter.borrow().clone();
        let first=first.or_else(||file_for_enter.first());
        if let Some(button)=first {button.emit_clicked();}
    });
    let reopened=body.clone();let reset_category=category.clone();
    let reopen_filter=apply_filter.clone();
    let reopen_scroll=scroll.clone();
    let reopen_categories=category_scroll.clone();
    w.connect_notify_local(Some("opacity"),move |surface,_|{
        if surface.opacity()>0.5{
            selected_favorites.set(false);
            reopened.set_visible_child_name("catalog");
            reset_category.set(0);
            reopen_filter();
            reopen_scroll.vadjustment().set_value(0.0);
            reopen_categories.vadjustment().set_value(0.0);
        }
    });

    let catalog_app_row:Rc<dyn Fn(StartApp)>={
        let rows=rows.clone();let owner=w.downgrade();let searchable=searchable.clone();
        let ids=ids.clone();let repaint=repaint.clone();let status=status.clone();
        Rc::new(move |app|{
            let Some(owner)=owner.upgrade()else{return;};
            let button=start_app_button(&app,&owner,false);
            if let Some(id)=app.id(){start_app_context(&button,id,ids.clone(),repaint.clone(),status.clone());}
            let name=app.name();
            let keywords=app.search_keywords();
            let id=match &app {StartApp::Builtin(_,_,desktop)=>Some((*desktop).into()),_=>app.id()};
            rows.append(&button);
            searchable.borrow_mut().push((button,name,keywords,Some(app.category()),id));
        })
    };
    for app in START_BUILTINS {catalog_app_row(app);}
    {
        let caption="Cattura schermo";
        let button=icon_row(caption,"camera-photo","melania-action");
        let owner=w.downgrade();
        button.connect_clicked(move |_|{
            // Same packaged binary in a separate normal Gtk application.
            match std::env::current_exe().and_then(|exe|Command::new(exe).arg("--screenshot").spawn()){
                Ok(_)=>{if let Some(owner)=owner.upgrade(){hide_start_surface(&owner);}},
                Err(e)=>eprintln!("Melania Screenshot launch: {e}"),
            }
        });
        rows.append(&button);
        searchable.borrow_mut().push((button,caption.to_owned(),"screenshot schermata ritaglio cattura".to_owned(),None,None));
    }
    // The catalog remains independent of the optional local file index.
    // All Apps is still app-only; indexed names appear only during search.
    for (name,page,keywords) in [
        ("Aspetto","appearance","tema aero glass colori trasparenza scuro"),
        ("Schermo","display","risoluzione rotazione monitor"),
        ("Rete e Bluetooth","network","wifi wi-fi bluetooth connessione"),
        ("Accessibilità","accessibility","contrasto animazioni"),
        ("Sistema","system","informazioni sistema"),
        ("Privacy e sicurezza","privacy","privacy indice file indicizzazione ricerca locale"),
    ] {
        let caption=format!("Impostazioni · {name}");
        let button=icon_row(&caption,"preferences-system","melania-action");
        let owner=w.downgrade();
        button.connect_clicked(move |_|{
            if let Err(e)=app_command("melania-settings").and_then(|mut cmd|cmd.arg(page).spawn()){eprintln!("Melania settings search: {e}");}
            else if let Some(owner)=owner.upgrade(){hide_start_surface(&owner);}
        });
        rows.append(&button);searchable.borrow_mut().push((button,caption,keywords.to_owned(),None,None));
    }
    for (name,kind,icon) in [
        ("Cartella personale","HOME","user-home"),("Scrivania","DESKTOP","user-desktop"),
        ("Documenti","DOCUMENTS","folder-documents"),("Scaricati","DOWNLOAD","folder-download"),
        ("Musica","MUSIC","folder-music"),("Immagini","PICTURES","folder-pictures"),("Video","VIDEOS","folder-videos"),
    ] {
        let caption=format!("Cartella · {name}");
        let button=icon_row(&caption,icon,"melania-action");
        let owner=w.downgrade();
        button.connect_clicked(move |_|{
            if let Err(e)=Command::new("melania-files").arg(xdg_shortcut_directory(kind)).spawn(){
                eprintln!("Melania folder search: {e}");
            } else if let Some(owner)=owner.upgrade(){hide_start_surface(&owner);}
        });
        rows.append(&button);
        searchable.borrow_mut().push((button,caption,kind.to_owned(),None,None));
    }
    apply_filter();
    let once=Cell::new(false);
    w.connect_notify_local(Some("visible"),move |surface,_|{
        let _categories=&category_buttons;
        if !surface.is_visible() || once.replace(true){return;}
        let (cache,ids,paint,render,filter)=(installed.clone(),ids.clone(),update_grid.clone(),catalog_app_row.clone(),apply_filter.clone());
        let catalog_ready=catalog_ready.clone();
        glib::timeout_add_local_once(Duration::from_millis(75),move ||{
            let started=Instant::now();
            let mut all=gio::AppInfo::all().into_iter()
                .filter(|a|a.should_show()&&a.id().is_some_and(|id|
                    !matches!(id.trim_end_matches(".desktop"),"org.melaniadesktop.Files"|"org.melaniadesktop.Settings")))
                .map(StartApp::Installed).collect::<Vec<_>>();
            all.sort_by_key(|app|app.name().to_lowercase());
            if std::env::var_os("MELANIA_PROFILE_START").is_some(){
                eprintln!("MELANIA_START_CATALOG_MS={} installed={}",started.elapsed().as_millis(),all.len());
            }
            cache.borrow_mut().extend(all.iter().cloned());
            *ids.borrow_mut()=start_favorites::load(|id|cache.borrow().iter().any(|a|a.id().as_deref()==Some(id)));
            paint();
            let mut queued=VecDeque::from(all);
            let widget_started=Instant::now();
            let count=queued.len();
            glib::timeout_add_local(Duration::from_millis(16),move ||{
                for _ in 0..12{if let Some(app)=queued.pop_front(){render(app);}else{break;}}
                if queued.is_empty(){
                    catalog_ready.set(true);
                    filter();
                    if std::env::var_os("MELANIA_SMOKE_START_SEARCH").is_some(){
                        eprintln!("MELANIA_START_SEARCH_CATALOG_READY");
                    }
                    if std::env::var_os("MELANIA_PROFILE_START").is_some(){
                        eprintln!("MELANIA_START_ROWS_MS={} count={count}",widget_started.elapsed().as_millis());
                    }
                    glib::ControlFlow::Break
                }else{filter();glib::ControlFlow::Continue}
            });
        });
    });

    let footer=GtkBox::new(Orientation::Horizontal,8);
    footer.add_css_class("melania-start-footer");
    let settings=Button::new();
    settings.add_css_class("melania-start-settings-button");
    settings.set_tooltip_text(Some("Impostazioni"));
    let settings_icon=start_settings_gear();
    settings.set_child(Some(&settings_icon));
    let settings_owner=w.downgrade();
    settings.connect_clicked(move |_|{
        if let Some(window)=settings_owner.upgrade(){START_BUILTINS[1].launch(&window);}
    });
    footer.append(&settings);
    let footer_spacer=GtkBox::new(Orientation::Horizontal,0);
    footer_spacer.set_hexpand(true);
    footer.append(&footer_spacer);
    let more=gtk::MenuButton::new();
    more.set_valign(gtk::Align::Center);
    more.set_child(Some(&session_power_glyph(light_controls)));
    more.add_css_class("melania-session-more");
    more.add_css_class("melania-power-icon-button");
    more.set_tooltip_text(Some("Alimentazione e sessione"));
    let popover=gtk::Popover::new();
    popover.add_css_class("melania-session-popup");
    let choices=GtkBox::new(Orientation::Vertical,4);
    choices.add_css_class("melania-session-choices");
    for action in session_actions::Action::ALL {
        let choice=Button::with_label(action.label());
        choice.add_css_class("melania-session-choice");
        if let Err(reason)=session_actions::availability(action) {
            choice.set_sensitive(false);
            choice.set_tooltip_text(Some(&reason));
        }
        let owner=w.clone();
        choice.connect_clicked(move |_| confirm_session_action(&owner,action));
        choices.append(&choice);
    }
    if let Err(reason)=session_actions::availability(session_actions::Action::PowerOff) {
        let explanation=label(&reason,"melania-session-hint");
        explanation.set_wrap(true);
        explanation.set_max_width_chars(35);
        choices.append(&explanation);
    }
    popover.set_child(Some(&choices));
    more.set_popover(Some(&popover));
    footer.append(&more);
    root.append(&footer);
    overlay.set_child(Some(&root));

    // The top half of the profile tile sits in the transparent surface
    // above the launcher card; the lower half overlaps the header.
    let account=Button::new();
    account.add_css_class("melania-start-profile");
    account.set_halign(gtk::Align::End);
    account.set_valign(gtk::Align::Start);
    account.set_margin_end(22);
    account.set_size_request(60,60);
    account.set_tooltip_text(Some("Impostazioni utente"));
    account.set_child(Some(&start_profile_avatar()));
    let owner=w.downgrade();
    account.connect_clicked(move |_| {
        match app_command("melania-settings").and_then(|mut cmd|cmd.arg("account").spawn()) {
            Ok(_)=>if let Some(owner)=owner.upgrade(){hide_start_surface(&owner);},
            Err(error)=>eprintln!("Melania account settings: {error}"),
        }
    });
    overlay.add_overlay(&account);
    if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").as_deref()==Some(std::ffi::OsStr::new("1")) {
        w.connect_map(move |_| eprintln!("MELANIA_APPROVED_START_LAYOUT=two-columns"));
    }
    w.set_child(Some(&overlay));
    fit_start_surface(&w);
    if std::env::var_os("MELANIA_SMOKE_START_LAYOUT").is_some(){
        let weak=w.downgrade();
        let categories=category_scroll.clone();let programs=scroll.clone();
        let footer=footer.clone();let header=query.clone();
        let mut last=None;
        glib::timeout_add_local(Duration::from_millis(450),move ||{
            let Some(surface)=weak.upgrade() else{return glib::ControlFlow::Break;};
            if surface.is_visible() && !surface.has_css_class("melania-start-concealed") &&
                categories.height()>0 && programs.height()>0 && footer.height()>0 {
                let allocation=(surface.width(),surface.height(),header.width(),categories.height(),
                    programs.height(),footer.height());
                if last!=Some(allocation){
                    eprintln!("MELANIA_START_LAYOUT_ALLOC menu={}x{} search={} categories={} programs={} footer={}",
                        allocation.0,allocation.1,allocation.2,allocation.3,allocation.4,allocation.5);
                    last=Some(allocation);
                }
            }
            glib::ControlFlow::Continue
        });
    }
    if let Some(display)=gdk::Display::default(){
        let weak=w.downgrade();
        display.monitors().connect_items_changed(move |_,_,_,_|{
            if let Some(surface)=weak.upgrade(){fit_start_surface(&surface);}
        });
    }
    // A monitor's geometry can change without altering the monitor list.
    // The mapped layer keeps its role; the lightweight poll runs only while
    // Start is actually open and avoids reallocating an unchanged surface.
    let weak=w.downgrade();
    glib::timeout_add_local(Duration::from_millis(700),move ||{
        let Some(surface)=weak.upgrade() else{return glib::ControlFlow::Break;};
        if surface.is_visible() && !surface.has_css_class("melania-start-concealed"){
            fit_start_surface(&surface);
        }
        glib::ControlFlow::Continue
    });
    w
}

/// Work on D-Bus-based system services is never performed in a GTK
/// callback. Only Send values cross threads; GTK widgets stay on the main
/// context. Bounded service processes prevent abandoned worker accumulation.
fn quick_service_async<T: Send + 'static>(
    name: &'static str,
    job: impl FnOnce() -> services::Result<T> + Send + 'static,
    on_complete: impl FnOnce(services::Result<T>) + 'static,
) {
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(job());
    });
    let mut on_complete = Some(on_complete);
    glib::timeout_add_local(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(result) => {
                eprintln!("MELANIA_QUICK_SERVICE={name} success={}", result.is_ok());
                if let Some(done) = on_complete.take() { done(result); }
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                eprintln!("MELANIA_QUICK_SERVICE={name} worker_disconnected");
                if let Some(done) = on_complete.take() {
                    done(Err(services::ServiceError::Failed("Servizio interrotto".into())));
                }
                glib::ControlFlow::Break
            }
        }
    });
}

type QuickRefresh = Rc<dyn Fn()>;

/// Render the same compact, original outline glyphs in every quick-control
/// state. These are deliberately not symbolic masks: some icon-theme aliases
/// render Wi-Fi and Bluetooth as generic rectangles under GTK4.
fn quick_glyph(name:&str,size:i32)->Image{
    let body=match name {
        "wifi"=>r##"<path d="M2.5 8.5c5.3-4.7 13.7-4.7 19 0M6 12.4c3.3-2.9 8.7-2.9 12 0M9.5 16.2c1.4-1.2 3.6-1.2 5 0"/><circle cx="12" cy="20.2" r="1.25" fill="#e6f4ff" stroke="none"/>"##,
        "bluetooth"=>r##"<path d="M11.5 3.5v17l5-4-9-8.5m4-4.5 5 4-9 8.5"/>"##,
        "mute"=>r##"<path d="M3 9h4l5-4v14l-5-4H3z"/><path d="m15.5 9 5 6m0-6-5 6"/>"##,
        "volume"=>r##"<path d="M3 9h4l5-4v14l-5-4H3zM15 8.8c2.5 1.8 2.5 4.6 0 6.4M18 5.6c4.4 3.4 4.4 9.4 0 12.8"/>"##,
        "brightness"=>r##"<circle cx="12" cy="12" r="4"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2m10 10 2 2M5 19l2-2M17 7l2-2"/>"##,
        "dnd"=>r##"<path d="M18.5 14.5A7.8 7.8 0 0 1 9.5 5a8.3 8.3 0 1 0 9 9.5z"/>"##,
        "battery"=>r##"<rect x="3" y="7" width="17" height="10" rx="2"/><path d="M22 10v4M6 12h8"/>"##,
        "bell"=>r##"<path d="M5.5 17h13l-2-3V9.5a4.5 4.5 0 0 0-9 0V14zM10 20c1 1 3 1 4 0"/>"##,
        "refresh"=>r##"<path d="M20 5v6h-6M20 11a8 8 0 1 0-2 7"/>"##,
        "settings"=>r##"<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.8 4.8l2.1 2.1m10.2 10.2 2.1 2.1M4.8 19.2l2.1-2.1M17.1 6.9l2.1-2.1"/><circle cx="12" cy="12" r="7"/>"##,
        _=>r##"<path d="m5 12 5 5 9-10"/>"##,
    };
    let svg=format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="0 0 24 24"><g fill="none" stroke="#e6f4ff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{body}</g></svg>"##,size,size);
    let image=match gtk::gdk_pixbuf::Pixbuf::from_read(std::io::Cursor::new(svg.into_bytes())){
        Ok(pixbuf)=>Image::from_pixbuf(Some(&pixbuf)),
        Err(_)=>Image::from_icon_name(match name{
            "wifi"=>"network-wireless-signal-excellent-symbolic", "bluetooth"=>"bluetooth-active-symbolic",
            "mute"=>"audio-volume-muted-symbolic", "volume"=>"audio-volume-high-symbolic",
            "brightness"=>"display-brightness-symbolic", "battery"=>"battery-good-symbolic",
            "dnd"|"bell"=>"preferences-system-notifications-symbolic", "refresh"=>"view-refresh-symbolic",
            "settings"=>"emblem-system-symbolic", _=>"object-select-symbolic",
        }),
    };
    image.set_pixel_size(size);
    image.add_css_class("melania-qs-glyph");image
}
fn quick_icon_button(glyph:&str,tooltip:&str)->Button{
    let b=Button::new();b.add_css_class("melania-qs-icon-button");
    b.set_tooltip_text(Some(tooltip));b.set_child(Some(&quick_glyph(glyph,18)));b
}
fn quick_tile(title:&str,glyph:&str)->(Button,Label){
    let button=Button::new();button.add_css_class("melania-quick-tile");button.set_hexpand(true);
    let row=GtkBox::new(Orientation::Horizontal,9);
    row.append(&quick_glyph(glyph,22));
    let text=GtkBox::new(Orientation::Vertical,2);text.set_hexpand(true);
    let heading=label(title,"melania-quick-tile-title");heading.set_wrap(true);
    heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);heading.set_max_width_chars(18);
    let caption=label("Verifica…","melania-quick-tile-state");caption.set_wrap(true);
    caption.set_wrap_mode(gtk::pango::WrapMode::WordChar);caption.set_max_width_chars(20);
    text.append(&heading);text.append(&caption);row.append(&text);button.set_child(Some(&row));
    button.set_sensitive(false);(button,caption)
}
fn quick_tile_state(button:&Button,caption:&Label,state:&str,active:bool,available:bool){
    caption.set_text(state);
    if active {button.add_css_class("melania-quick-active");} else {button.remove_css_class("melania-quick-active");}
    if available {button.remove_css_class("melania-qs-unavailable");} else {button.add_css_class("melania-qs-unavailable");}
    button.set_sensitive(available);
}
fn quick_binary_caption(title:&str,active:bool)->&'static str{
    if title=="Audio muto" {if active{"Silenziato"}else{"Audio attivo"}}
    else if active {"Attivo"} else {"Disattivato"}
}
fn binary(parent:&GtkBox,title:&'static str,getter:fn()->services::Result<bool>,setter:fn(bool)->services::Result<()>,status:&Label)->QuickRefresh{
    let (b,caption)=quick_tile(title,match title{"Wi-Fi"=>"wifi","Bluetooth"=>"bluetooth",_=>"mute"});
    let busy=Rc::new(Cell::new(false));
    let refresh:QuickRefresh={
        let button=b.clone();let caption=caption.clone();let busy=busy.clone();
        Rc::new(move || {
            if busy.replace(true){return;}
            quick_tile_state(&button,&caption,"Verifica…",false,false);
            let button=button.clone();let caption=caption.clone();let busy=busy.clone();
            quick_service_async(title,getter,move |result|{
                busy.set(false);
                match result{
                    Ok(active)=>{
                        quick_tile_state(&button,&caption,quick_binary_caption(title,active),active,true);
                        button.set_tooltip_text(None);
                    }
                    Err(error)=>{
                        quick_tile_state(&button,&caption,"Non disponibile",false,false);
                        button.set_tooltip_text(Some(&error.to_string()));
                    }
                }
            });
        })
    };
    let feedback=status.clone();let action_busy=busy.clone();
    b.connect_clicked(move |button|{
        if action_busy.replace(true){return;}
        button.set_sensitive(false);feedback.set_text(&format!("{title}: applicazione…"));
        let button=button.clone();let feedback=feedback.clone();let caption=caption.clone();
        let busy=action_busy.clone();
        quick_service_async(title,move ||{
            let requested=!getter()?;
            setter(requested)?;
            Ok((requested,getter()?))
        },move |result|{
            busy.set(false);
            match result{
                Ok((requested,actual))=>{
                    quick_tile_state(&button,&caption,quick_binary_caption(title,actual),actual,true);
                    feedback.set_text(if requested==actual{"Impostazione verificata"}else{"Il sistema non ha applicato la richiesta"});
                    button.set_tooltip_text(None);
                }
                Err(error)=>{
                    quick_tile_state(&button,&caption,"Da verificare",false,false);
                    feedback.set_text(&format!("{title}: {error}"));
                    button.set_tooltip_text(Some(&error.to_string()));
                }
            }
        });
    });
    parent.append(&b);refresh
}
fn slider(parent:&GtkBox,title:&'static str,get:fn()->services::Result<u8>,set:fn(u8)->services::Result<()>,status:&Label)->QuickRefresh{
    let card=GtkBox::new(Orientation::Vertical,5);card.add_css_class("melania-qs-slider-card");
    let header=GtkBox::new(Orientation::Horizontal,8);
    header.append(&quick_glyph(if title=="Volume"{"volume"}else{"brightness"},18));
    let heading=label(title,"melania-quick-slider-label");heading.set_hexpand(true);header.append(&heading);
    let value_label=label("Verifica…","melania-qs-slider-value");value_label.set_xalign(1.0);header.append(&value_label);
    card.append(&header);
    let row=GtkBox::new(Orientation::Horizontal,8);
    let scale=gtk::Scale::with_range(Orientation::Horizontal,0.0,100.0,1.0);
    scale.set_hexpand(true);scale.set_sensitive(false);scale.set_draw_value(false);
    scale.set_tooltip_text(Some(title));
    let apply=Button::with_label("Applica");apply.add_css_class("melania-qs-apply");
    apply.set_tooltip_text(Some("Applica valore"));apply.set_sensitive(false);
    let busy=Rc::new(Cell::new(false));let actual=Rc::new(Cell::new(None::<u8>));
    let change_label=value_label.clone();let change_apply=apply.clone();let settled=actual.clone();let change_busy=busy.clone();
    scale.connect_value_changed(move |s|{
        let requested=s.value().round().clamp(0.0,100.0) as u8;
        if let Some(value)=settled.get(){
            change_label.set_text(&format!("{requested}%"));
            change_apply.set_sensitive(!change_busy.get()&&requested!=value);
        }
    });
    let refresh:QuickRefresh={
        let scale=scale.clone();let apply=apply.clone();let heading=heading.clone();let busy=busy.clone();
        let controls=row.clone();let value_label=value_label.clone();let actual=actual.clone();
        Rc::new(move ||{
            if busy.replace(true){return;}
            actual.set(None);scale.set_sensitive(false);apply.set_sensitive(false);
            value_label.set_text("Verifica…");controls.set_visible(false);
            let scale=scale.clone();let apply=apply.clone();let heading=heading.clone();let busy=busy.clone();
            let controls=controls.clone();let value_label=value_label.clone();let actual=actual.clone();
            quick_service_async(title,get,move |result|{
                busy.set(false);
                match result{
                    Ok(value)=>{
                        actual.set(Some(value));scale.set_value(value as f64);value_label.set_text(&format!("{value}%"));
                        heading.set_tooltip_text(None);controls.set_visible(true);scale.set_sensitive(true);apply.set_sensitive(false);
                    }
                    Err(error)=>{value_label.set_text("Non disponibile");heading.set_tooltip_text(Some(&error.to_string()));}
                }
            });
        })
    };
    let s=scale.clone();let feedback=status.clone();let action_busy=busy.clone();let confirmed=actual.clone();
    apply.connect_clicked(move |button|{
        if action_busy.replace(true){return;}
        button.set_sensitive(false);s.set_sensitive(false);
        feedback.set_text(&format!("{title}: applicazione…"));
        let value=s.value().round().clamp(0.0,100.0) as u8;
        let button=button.clone();let feedback=feedback.clone();let scale=s.clone();let busy=action_busy.clone();
        let actual=confirmed.clone();let value_label=value_label.clone();
        quick_service_async(title,move ||{set(value)?;get()},move |result|{
            busy.set(false);
            match result{
                Ok(value)=>{
                    actual.set(Some(value));scale.set_value(value as f64);value_label.set_text(&format!("{value}%"));
                    feedback.set_text(&format!("{title}: valore effettivo {value}%"));
                    scale.set_sensitive(true);button.set_sensitive(false);
                }
                Err(error)=>{
                    actual.set(None);value_label.set_text("Da verificare");
                    feedback.set_text(&format!("{title}: {error}. Aggiornare lo stato."));
                }
            }
        });
    });
    row.append(&scale);row.append(&apply);row.set_visible(false);card.append(&row);parent.append(&card);refresh
}

fn quick_device_controls(title:&str,action:&str)->(GtkBox,Label,gtk::ComboBoxText,Button,GtkBox){
    let card=GtkBox::new(Orientation::Vertical,6);card.add_css_class("melania-qs-device-card");
    let heading=label(title,"melania-qs-device-title");heading.set_wrap(true);card.append(&heading);
    let row=GtkBox::new(Orientation::Horizontal,8);row.add_css_class("melania-qs-device-controls");
    let choices=gtk::ComboBoxText::new();choices.add_css_class("melania-qs-select");choices.set_hexpand(true);choices.set_sensitive(false);
    let apply=Button::with_label(action);apply.add_css_class("melania-qs-apply");apply.set_sensitive(false);
    row.append(&choices);row.append(&apply);row.set_visible(false);card.append(&row);
    (card,heading,choices,apply,row)
}
/// Display useful profile descriptions for ordinary ALSA/PipeWire IDs. The
/// original validated active_id remains the only value handed to the adapter.
fn quick_device_label(title:&str,raw:&str,index:usize)->String{
    let clean:String=raw.chars().filter(|c|!c.is_control()).collect();
    let friendly=if title=="Uscita audio"&&clean.starts_with("alsa_output.") {
        let source=if clean.contains(".pci-"){"Audio integrato"}else if clean.contains(".usb-"){"Audio USB"}else if clean.contains(".platform-"){"Audio di sistema"}else{"Uscita audio"};
        let kind=if clean.contains("hdmi"){"HDMI"}else if clean.contains("analog-stereo"){"Stereo analogico"}else if clean.contains("digital-stereo"){"Stereo digitale"}else if clean.contains("surround"){"Multicanale"}else{""};
        if kind.is_empty(){format!("{source} {}",index+1)}else{format!("{source} · {kind}")}
    }else if title=="Uscita audio"&&clean.starts_with("bluez_output."){format!("Audio Bluetooth {}",index+1)}
    else if title=="Uscita audio"&&clean=="auto_null"{"Nessuna uscita fisica".into()}
    else{clean};
    // Bound the collapsed native dropdown width; no unbounded technical ID.
    let mut short:String=friendly.chars().take(30).collect();
    if friendly.chars().count()>30{short.push('…');}short
}

fn quick_power(parent:&GtkBox,status:&Label)->QuickRefresh{
    use services::PowerProfile;
    let (card,heading,choices,apply,row)=quick_device_controls("Profilo energetico","Applica");
    let busy=Rc::new(Cell::new(false));
    let refresh:QuickRefresh={
        let choices=choices.clone();let apply=apply.clone();let heading=heading.clone();let busy=busy.clone();let controls=row.clone();
        Rc::new(move ||{
            if busy.replace(true){return;}
            choices.set_sensitive(false);apply.set_sensitive(false);choices.remove_all();controls.set_visible(false);
            heading.set_text("Profilo energetico · Verifica…");
            let choices=choices.clone();let apply=apply.clone();let heading=heading.clone();let busy=busy.clone();let controls=controls.clone();
            quick_service_async("power-profile",move ||{
                let profiles=services::available_power_profiles()?;
                let active=services::power_profile()?;
                if !profiles.contains(&active){return Err(services::ServiceError::Unexpected("Profilo attivo non elencato".into()));}
                Ok((profiles,active))
            },move |result|{
                busy.set(false);
                match result{
                    Ok((profiles,active))=>{
                        for profile in profiles{
                            choices.append(Some(profile.as_str()),match profile{
                                PowerProfile::PowerSaver=>"Risparmio energetico",PowerProfile::Balanced=>"Bilanciato",PowerProfile::Performance=>"Prestazioni",
                            });
                        }
                        choices.set_active_id(Some(active.as_str()));
                        heading.set_text("Profilo energetico");heading.set_tooltip_text(None);
                        controls.set_visible(true);choices.set_sensitive(true);apply.set_sensitive(true);
                    }
                    Err(error)=>{heading.set_text("Profilo energetico · Non disponibile");heading.set_tooltip_text(Some(&error.to_string()));}
                }
            });
        })
    };
    let selection=choices.clone();let feedback=status.clone();let action_busy=busy.clone();
    apply.connect_clicked(move |button|{
        let requested=match selection.active_id().as_deref(){
            Some("power-saver")=>PowerProfile::PowerSaver,Some("balanced")=>PowerProfile::Balanced,
            Some("performance")=>PowerProfile::Performance,_=>return,
        };
        if action_busy.replace(true){return;}
        button.set_sensitive(false);selection.set_sensitive(false);
        feedback.set_text("Profilo energetico: applicazione…");
        let choices=selection.clone();let button=button.clone();let feedback=feedback.clone();let busy=action_busy.clone();
        quick_service_async("power-profile",move ||{
            if !services::available_power_profiles()?.contains(&requested){
                return Err(services::ServiceError::InvalidValue("Profilo non più disponibile".into()));
            }
            services::set_power_profile(requested)?;services::power_profile()
        },move |result|{
            busy.set(false);
            match result{
                Ok(actual) if choices.set_active_id(Some(actual.as_str()))=>{
                    feedback.set_text(if actual==requested{"Profilo energetico verificato"}else{"Il sistema non ha applicato il profilo richiesto"});
                    choices.set_sensitive(true);button.set_sensitive(true);
                }
                Ok(_)=>feedback.set_text("Profilo cambiato: aggiornare lo stato"),
                Err(error)=>feedback.set_text(&format!("Profilo energetico: {error}. Aggiornare lo stato.")),
            }
        });
    });
    parent.append(&card);refresh
}
/// Enumerate only existing choices. Bluetooth association and Wi-Fi
/// credentials remain in Settings; no discovery/pairing on popup opening.
fn quick_devices(parent:&GtkBox,title:&'static str,action:&'static str,
    list:fn()->services::Result<Vec<services::QuickDevice>>,
    select:fn(&str)->services::Result<()>,status:&Label)->QuickRefresh{
    let (card,heading,choices,apply,row)=quick_device_controls(title,action);
    let busy=Rc::new(Cell::new(false));
    let refresh:QuickRefresh={
        let heading=heading.clone();let choices=choices.clone();let apply=apply.clone();let busy=busy.clone();let controls=row.clone();
        Rc::new(move ||{
            if busy.replace(true){return;}
            choices.remove_all();choices.set_sensitive(false);apply.set_sensitive(false);controls.set_visible(false);
            heading.set_text(&format!("{title} · Verifica…"));
            let heading=heading.clone();let choices=choices.clone();let apply=apply.clone();let busy=busy.clone();let controls=controls.clone();
            quick_service_async(title,list,move |result|{
                busy.set(false);
                match result{
                    Ok(devices) if !devices.is_empty()=>{
                        let mut active=None;
                        let mut names=std::collections::BTreeMap::<String,usize>::new();
                        for (index,device) in devices.into_iter().enumerate(){
                            let base=quick_device_label(title,&device.label,index);
                            let duplicate=names.entry(base.clone()).or_default();*duplicate+=1;
                            let text=if *duplicate==1{base}else{format!("{base} ({duplicate})")};
                            choices.append(Some(&device.id),&text);
                            if device.active && active.is_none(){active=Some(device.id);}
                        }
                        if let Some(id)=active {choices.set_active_id(Some(&id));}
                        else {choices.set_active(Some(0));}
                        heading.set_text(title);heading.set_tooltip_text(None);
                        controls.set_visible(true);choices.set_sensitive(true);apply.set_sensitive(true);
                    }
                    Ok(_)=>heading.set_text(&format!("{title} · Nessun dispositivo")),
                    Err(error)=>{heading.set_text(&format!("{title} · Non disponibile"));heading.set_tooltip_text(Some(&error.to_string()));}
                }
            });
        })
    };
    let selection=choices.clone();let feedback=status.clone();let action_busy=busy.clone();let refresh_after=refresh.clone();
    apply.connect_clicked(move |button|{
        let Some(id)=selection.active_id().map(|id|id.to_string()) else{return;};
        if action_busy.replace(true){return;}
        button.set_sensitive(false);selection.set_sensitive(false);
        feedback.set_text(&format!("{title}: applicazione…"));
        let feedback=feedback.clone();let busy=action_busy.clone();let refresh=refresh_after.clone();
        quick_service_async(title,move ||select(&id),move |result|{
            busy.set(false);
            match result{
                Ok(())=>feedback.set_text(&format!("{title}: modifica confermata")),
                Err(error)=>feedback.set_text(&format!("{title}: {error}")),
            }
            refresh();
        });
    });
    parent.append(&card);refresh
}
fn quick_section(parent:&GtkBox,title:&str,glyph:&str)->GtkBox{
    let group=GtkBox::new(Orientation::Vertical,7);group.add_css_class("melania-qs-section");
    let heading=GtkBox::new(Orientation::Horizontal,8);heading.append(&quick_glyph(glyph,16));
    heading.append(&label(title,"melania-qs-section-title"));group.append(&heading);
    parent.append(&group);group
}
fn quick_fit_device_rows(widget:&gtk::Widget,narrow:bool){
    if widget.has_css_class("melania-qs-device-controls"){
        if let Some(row)=widget.downcast_ref::<GtkBox>(){
            row.set_orientation(if narrow{Orientation::Vertical}else{Orientation::Horizontal});
        }
    }
    let mut child=widget.first_child();while let Some(current)=child{
        child=current.next_sibling();quick_fit_device_rows(&current,narrow);
    }
}
fn fit_quick_surface(w:&ApplicationWindow,first:&GtkBox,second:&GtkBox){
    let Some(display)=gdk::Display::default()else{return;};
    let monitor=w.surface().and_then(|surface|display.monitor_at_surface(&surface)).filter(|m|m.is_valid())
        .or_else(||{let monitors=display.monitors();(0..monitors.n_items()).filter_map(|i|monitors.item(i)).filter_map(|item|item.downcast::<gdk::Monitor>().ok()).find(|m|m.is_valid())});
    let Some(monitor)=monitor else{return;};let geometry=monitor.geometry();
    let panel=i32::from(melania_config::load().unwrap_or_default().panel_height);
    let width=400.min((geometry.width()-24).max(200));
    let height=450.min((geometry.height()-panel-24).max(180));
    let orientation=if width<310{Orientation::Vertical}else{Orientation::Horizontal};
    first.set_orientation(orientation);second.set_orientation(orientation);
    if let Some(root)=w.child(){quick_fit_device_rows(&root,width<350);}
    w.set_margin(Edge::Bottom,panel+12);
    if w.default_width()!=width || w.default_height()!=height {w.set_default_size(width,height);}
    if std::env::var_os("MELANIA_SMOKE_QUICK_LAYOUT").is_some(){
        eprintln!("MELANIA_QUICK_LAYOUT output={}x{} requested={}x{}",geometry.width(),geometry.height(),width,height);
        let weak=w.downgrade();glib::timeout_add_local_once(Duration::from_millis(300),move ||{
            if let Some(window)=weak.upgrade(){if let Some(root)=window.child(){
                if let (Some(header),Some(footer))=(root.first_child(),root.last_child()){
                    if let Some(viewport)=header.next_sibling().and_then(|child|child.downcast::<gtk::ScrolledWindow>().ok()){
                        let horizontal=viewport.hadjustment();let vertical=viewport.vadjustment();
                        eprintln!("MELANIA_QUICK_LAYOUT_ACTUAL window={}x{} header={} viewport={} footer={} horizontal_overflow={:.0} scrollable={}",window.width(),window.height(),header.height(),viewport.height(),footer.height(),(horizontal.upper()-horizontal.page_size()).max(0.0),vertical.upper()>vertical.page_size());
                    }
                }
            }}
        });
    }
}
fn quick_window(app:&Application, notifications:&ApplicationWindow)->ApplicationWindow {
    let w=make_surface(app,Layer::Overlay,&[Edge::Right,Edge::Bottom],400,450,12,"melania-quick",0);
    w.set_margin(Edge::Bottom,65);
    w.set_keyboard_mode(KeyboardMode::OnDemand);
    let root=GtkBox::new(Orientation::Vertical,10);root.add_css_class("melania-panel");root.add_css_class("melania-quick-modern");root.add_css_class("melania-qs-redesign");
    if melania_config::load().unwrap_or_default().high_contrast {root.add_css_class("high-contrast");}
    let tabs=GtkBox::new(Orientation::Horizontal,8);
    tabs.add_css_class("melania-quick-header");
    let notifications_button=quick_icon_button("bell","Apri notifiche");
    notifications_button.add_css_class("melania-tab");
    let current=label("Impostazioni rapide","melania-quick-heading");current.set_hexpand(true);
    let other=notifications.clone();let myself=w.clone();
    notifications_button.connect_clicked(move |_| {hide_popup_surface(&myself);present_popup_surface(&other);});
    tabs.append(&current);tabs.append(&notifications_button);root.append(&tabs);
    let body=GtkBox::new(Orientation::Vertical,9);body.add_css_class("melania-qs-content");
    let scroll=gtk::ScrolledWindow::new();scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    scroll.set_propagate_natural_height(false);scroll.set_overlay_scrolling(false);scroll.set_vexpand(true);
    scroll.set_child(Some(&body));root.append(&scroll);
    let row=GtkBox::new(Orientation::Horizontal,8);
    let feedback=label("", "melania-qs-feedback");feedback.set_visible(false);
    feedback.connect_notify_local(Some("label"),|l,_|{l.set_visible(!l.text().is_empty());l.set_tooltip_text(Some(l.text().as_str()));});
    let mut refreshers=vec![
        binary(&row,"Wi-Fi",services::wifi_enabled,services::set_wifi,&feedback),
        binary(&row,"Bluetooth",services::bluetooth_enabled,services::set_bluetooth,&feedback),
    ];
    body.append(&row);
    let second=GtkBox::new(Orientation::Horizontal,8);second.add_css_class("melania-quick-tiles");body.append(&second);
    refreshers.push(binary(&second,"Audio muto",services::audio_muted,services::set_audio_muted,&feedback));
    row.add_css_class("melania-quick-tiles");row.set_homogeneous(true);second.set_homogeneous(true);
    let sliders=GtkBox::new(Orientation::Vertical,5);sliders.add_css_class("melania-quick-sliders");body.append(&sliders);
    refreshers.push(slider(&sliders,"Volume",services::volume,services::set_volume,&feedback));
    refreshers.push(slider(&sliders,"Luminosità",services::brightness,services::set_brightness,&feedback));
    let details=gtk::Expander::new(Some("Dispositivi e alimentazione"));details.add_css_class("melania-quick-details");
    let details_body=GtkBox::new(Orientation::Vertical,8);details_body.add_css_class("melania-quick-details-body");details.set_child(Some(&details_body));body.append(&details);
    let network_group=quick_section(&details_body,"Rete e Bluetooth","wifi");
    refreshers.push(quick_devices(&network_group,"Reti Wi-Fi salvate","Connetti",services::wifi_profiles,services::activate_wifi_profile,&feedback));
    refreshers.push(quick_devices(&network_group,"Bluetooth associati","Connetti",services::paired_bluetooth_devices,services::connect_paired_bluetooth,&feedback));
    let audio_group=quick_section(&details_body,"Audio","volume");
    refreshers.push(quick_devices(&audio_group,"Uscita audio","Seleziona",services::audio_sinks,services::select_audio_sink,&feedback));
    let power_group=quick_section(&details_body,"Alimentazione","battery");
    refreshers.push(quick_power(&power_group,&feedback));
    let battery=label("Batteria · Da verificare","melania-qs-battery");battery.set_ellipsize(gtk::pango::EllipsizeMode::End);battery.set_max_width_chars(28);battery.set_hexpand(true);let battery_summary=battery.clone();
    let battery_busy=Rc::new(Cell::new(false));
    let battery_refresh:QuickRefresh=Rc::new(move ||{
        if battery_busy.replace(true){return;}
        battery.set_text("Batteria · Verifica…");
        let battery=battery.clone();let busy=battery_busy.clone();
        quick_service_async("battery",services::battery_status,move |result|{
            busy.set(false);
            match result{
                Ok(Some(info))=>{
                    use services::BatteryState::*;
                    let state=match info.state{
                        Charging=>"in carica",Discharging=>"in uso",FullyCharged=>"carica completa",
                        PendingCharge=>"in attesa di carica",PendingDischarge=>"in attesa di scarica",
                        Empty=>"scarica",Unknown=>"stato sconosciuto",
                    };
                    battery.set_text(&format!("Batteria · {}% · {state}",info.percentage));
                    battery.set_tooltip_text(None);
                }
                Ok(None)=>{battery.set_text("Batteria · Non presente");battery.set_tooltip_text(None);}
                Err(error)=>{battery.set_text("Batteria · Non disponibile");battery.set_tooltip_text(Some(&error.to_string()));}
            }
        });
    });
    refreshers.push(battery_refresh);
    let (dnd,dnd_caption)=quick_tile("Non disturbare","dnd");
    let dnd_refresh:QuickRefresh={
        let button=dnd.clone();let caption=dnd_caption.clone();
        Rc::new(move ||{
            match melania_config::load(){
                Ok(p)=>{quick_tile_state(&button,&caption,if p.do_not_disturb{"Attivo"}else{"Disattivato"},p.do_not_disturb,true);button.set_tooltip_text(None);}
                Err(error)=>{quick_tile_state(&button,&caption,"Non disponibile",false,false);button.set_tooltip_text(Some(&error.to_string()));}
            }
        })
    };
    let update_dnd=dnd_refresh.clone();let status=feedback.clone();
    dnd.connect_clicked(move |_|{
        // Read the latest preferences before changing only this field.
        match melania_config::load().and_then(|mut p|{
            p.do_not_disturb=!p.do_not_disturb;
            melania_config::save(&p)?;
            Ok(p.do_not_disturb)
        }){
            Ok(true)=>status.set_text("Avvisi visivi silenziati; le notifiche restano nel centro"),
            Ok(false)=>status.set_text("Avvisi visivi riattivati"),
            Err(error)=>status.set_text(&format!("Non disturbare: {error}")),
        }
        update_dnd();
    });
    refreshers.push(dnd_refresh);
    let refresh_button=quick_icon_button("refresh","Aggiorna stato");
    let refreshers=Rc::new(refreshers);
    // Register an explicit window action rather than relying on GTK map,
    // which only runs on first presentation of a retained layer surface.
    let refresh_action=gio::SimpleAction::new("refresh-quick-controls",None);
    let owner=w.downgrade();let top_row=row.clone();let bottom_row=second.clone();
    refresh_action.connect_activate(move |_,_|{
        if let Some(owner)=owner.upgrade(){fit_quick_surface(&owner,&top_row,&bottom_row);}
        for refresh in refreshers.iter(){refresh();}
    });
    w.add_action(&refresh_action);
    let manual=refresh_action.clone();
    refresh_button.connect_clicked(move |_|{manual.activate(None);});
    second.append(&dnd);
    feedback.set_wrap(true);feedback.set_wrap_mode(gtk::pango::WrapMode::WordChar);feedback.set_max_width_chars(38);body.append(&feedback);
    let footer=GtkBox::new(Orientation::Horizontal,8);footer.add_css_class("melania-quick-footer");
    footer.append(&quick_glyph("battery",15));footer.append(&battery_summary);
    footer.append(&refresh_button);
    let setting=quick_icon_button("settings","Apri Impostazioni");setting.connect_clicked(|_|run("melania-settings"));footer.append(&setting);root.append(&footer);
    w.set_child(Some(&root));w
}
/// Metadata-only change detection keeps installed-app enumeration off the
/// periodic UI tick. Atomic XDG file replacement changes the inode.
fn file_stamp(path:&Path)->Option<(u64,u64,i64,i64)> {
    fs::metadata(path).ok().map(|m|(m.ino(),m.len(),m.mtime(),m.mtime_nsec()))
}
fn pins_path()->Option<PathBuf> {
    let dir=std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        .or_else(||std::env::var_os("HOME").map(|h|PathBuf::from(h).join(".config")))?;
    Some(dir.join("melania").join("pinned-apps"))
}

/// Pin IDs must resolve to an installed desktop application or one of our
/// two internal launchers. Never interpret a saved value as a command.
fn installed_pin_app(id:&str)->Option<gio::AppInfo> {
    if id.len()>240 || id.chars().any(char::is_control){return None;}
    gio::AppInfo::all().into_iter().find(|app| {
        app.should_show() && app.id().as_deref()==Some(id)
    })
}
fn valid_pin(id:&str)->bool {
    matches!(id,"melania-files"|"melania-settings") || installed_pin_app(id).is_some()
}
fn load_pins()->Vec<String> {
    const DEFAULT:[&str;2]=["melania-files","melania-settings"];
    let Some(path)=pins_path() else{return DEFAULT.iter().map(|s|s.to_string()).collect();};
    if !path.exists(){return DEFAULT.iter().map(|s|s.to_string()).collect();}
    let Ok(text)=fs::read_to_string(path) else{return DEFAULT.iter().map(|s|s.to_string()).collect();};
    let mut ids=Vec::new();
    for id in text.lines().take(48) {
        if valid_pin(id) && !ids.iter().any(|x|x==id){ids.push(id.to_string());}
    }
    ids
}
fn save_pins(ids:&[String])->std::io::Result<()> {
    let Some(path)=pins_path() else {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound,"XDG config unavailable"));
    };
    if let Some(parent)=path.parent(){fs::create_dir_all(parent)?;}
    let temp=path.with_extension(format!("tmp-{}",std::process::id()));
    let mut file=fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
    let write_result=(|| {
        for id in ids.iter().take(48) {
            if valid_pin(id){writeln!(file,"{id}")?;}
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp,&path)
    })();
    if write_result.is_err(){let _=fs::remove_file(&temp);}
    write_result
}
fn toggle_pin(id:&str) {
    if !valid_pin(id){return;}
    let mut pins=load_pins();
    if let Some(n)=pins.iter().position(|s|s==id) {
        pins.remove(n);
    } else if pins.len()<48 {
        pins.push(id.to_string());
    }
    if let Err(error)=save_pins(&pins){eprintln!("Melania pin: {error}");}
}
/// A right-click popover in Start and on the taskbar for validated launchers.
fn attach_pin_context(widget:&Button,id:String) {
    if !valid_pin(&id){return;}
    attach_pin_context_trusted(widget,id);
}
/// Only callers with a builtin or Gio-discovered application may skip validation.
fn attach_pin_context_trusted(widget:&Button,id:String){
    let popup=gtk::Popover::new();
    popup.add_css_class("melania-pin-popover");
    popup.set_parent(widget);
    let action=Button::with_label("Aggiungi alla barra");
    action.add_css_class("melania-pin-choice");
    let options=GtkBox::new(Orientation::Vertical,3);
    options.add_css_class("melania-pin-menu");
    options.append(&action);
    popup.set_child(Some(&options));
    let action_id=id.clone();
    let close=popup.clone();
    action.connect_clicked(move |_|{toggle_pin(&action_id);close.popdown();});
    let click=gtk::GestureClick::new();
    click.set_button(3);
    click.connect_pressed(move |_,_,_,_| {
        action.set_label(if load_pins().iter().any(|s|s==&id) {
            "Rimuovi dalla barra"
        } else {"Aggiungi alla barra"});
        popup.popup();
    });
    widget.add_controller(click);
}
fn app_button(id:&str)->Option<Button> {
    let info=if matches!(id,"melania-files"|"melania-settings"){None}
        else {Some(installed_pin_app(id)?)};
    let b=Button::new();
    b.add_css_class("melania-pin");
    let (name,icon)=match id {
        "melania-files"=>("File".to_owned(),icon_with_fallback("org.melaniadesktop.Files","system-file-manager")),
        "melania-settings"=>("Impostazioni".to_owned(),icon_with_fallback("org.melaniadesktop.Settings","preferences-system")),
        _=>{
            let app=info.as_ref()?;
            (app.name().to_string(),app.icon().map(|icon|Image::from_gicon(&icon))
                .unwrap_or_else(||Image::from_icon_name("application-x-executable")))
        }
    };
    icon.set_pixel_size(TASKBAR_APP_ICON_SIZE);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    icon.add_css_class("melania-taskbar-app-icon");
    // The old one-child GtkBox used start alignment. Use the image itself
    // as the centered button child to avoid left-shifted pinned icons.
    b.set_child(Some(&icon));
    b.add_css_class("melania-icon-only");
    b.set_tooltip_text(Some(&name));
    let launch_id=id.to_string();
    b.connect_clicked(move |_|{
        match launch_id.as_str() {
            "melania-files"=>run("melania-files"),
            "melania-settings"=>run("melania-settings"),
            _=>if let Some(app)=installed_pin_app(&launch_id) {
                if let Err(error)=app.launch(&[],None::<&gio::AppLaunchContext>) {
                    eprintln!("Melania pinned app: {error}");
                }
            }
        }
    });
    attach_pin_context(&b,id.to_string());
    Some(b)
}
type PinnedSlots=Rc<RefCell<Vec<(String,Button,GtkBox)>>>;

fn pin_matches(id:&str,app_id:&str)->bool{
    let key=match id {"melania-files"=>"org.melaniadesktop.Files",
        "melania-settings"=>"org.melaniadesktop.Settings",_=>id.trim_end_matches(".desktop")};
    app_id.trim_end_matches(".desktop").eq_ignore_ascii_case(key)
}

fn reset_pin_slots(pins:&PinnedSlots){
    for (_,launcher,slot) in pins.borrow().iter(){
        while let Some(last)=slot.last_child(){
            if last==launcher.clone().upcast::<gtk::Widget>(){break;}
            slot.remove(&last);
        }
        launcher.set_visible(true);
    }
}

fn place_task(widget:&impl IsA<gtk::Widget>,id:&str,pins:&PinnedSlots,overflow:&GtkBox){
    if let Some((_,launcher,slot))=pins.borrow().iter().find(|(pin,launcher,_)|
        launcher.is_visible()&&pin_matches(pin,id)){
        launcher.set_visible(false);
        slot.append(widget);
    }else{
        overflow.append(widget);
    }
}

fn populate_pins(area:&GtkBox,buttons:&PinnedSlots,
                 order:&Rc<RefCell<Vec<String>>>) {
    let ids=load_pins();
    *order.borrow_mut()=ids.clone();
    buttons.borrow_mut().clear();
    while let Some(widget)=area.first_child(){area.remove(&widget);}
    for id in ids {
        let Some(b)=app_button(&id) else {continue};
        let drag=gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::MOVE);
        let drag_id=id.clone();
        drag.connect_prepare(move |_,_,_|Some(gdk::ContentProvider::for_value(&drag_id.to_value())));
        b.add_controller(drag);
        let drop=gtk::DropTarget::new(String::static_type(),gdk::DragAction::MOVE);
        let current=order.clone();
        let target=area.clone();
        let destination=b.clone();
        let destination_id=id.clone();
        drop.connect_drop(move |_,value,_,_| {
            let Ok(source)=value.get::<String>() else{return false;};
            if source==destination_id{return false;}
            let updated={
                let mut items=current.borrow_mut();
                let Some(from)=items.iter().position(|s|s==&source) else{return false;};
                let Some(to)=items.iter().position(|s|s==&destination_id) else{return false;};
                let item=items.remove(from);
                items.insert(to,item);
                items.clone()
            };
            if let Err(error)=save_pins(&updated){
                eprintln!("Melania pin reorder: {error}");
                return false;
            }
            let mut children=Vec::new();
            let mut child=target.first_child();
            while let Some(widget)=child {child=widget.next_sibling();children.push(widget);}
            let mut previous:Option<gtk::Widget>=None;
            for key in updated {
                if let Some(widget)=children.iter().find(|widget|widget.widget_name().as_str()==key) {
                    target.reorder_child_after(widget,previous.as_ref());
                    previous=Some(widget.clone());
                }
            }
            destination.grab_focus();true
        });
        b.add_controller(drop);
        let slot=GtkBox::new(Orientation::Horizontal,0);
        slot.set_widget_name(&id);
        slot.append(&b);
        buttons.borrow_mut().push((id,b,slot.clone()));
        area.append(&slot);
    }
}

/// A reusable, non-interactive layer surface rather than an xdg_popup:
/// the nested compositor does not render ordinary layer-shell popovers.
/// Only a freshly authorized private per-window preview can reveal it.
struct TaskPreviewSurface {
    window:ApplicationWindow,
    title:Label,
    picture:Picture,
    active:Cell<Option<u64>>,
    busy:Cell<bool>,
}
impl TaskPreviewSurface {
    fn new(app:&Application)->Rc<Self>{
        let window=make_surface(app,Layer::Overlay,&[Edge::Left,Edge::Bottom],
            270,196,8,"melania-task-preview",0);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_can_target(false);
        window.set_margin(Edge::Left,START_HIDE_OFFSET);
        window.set_opacity(0.0);
        let list=GtkBox::new(Orientation::Vertical,7);
        list.add_css_class("melania-task-preview-content");
        list.add_css_class("melania-task-preview-layer");
        let title=Label::new(None);
        title.add_css_class("melania-task-preview-title");
        title.set_max_width_chars(36);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let picture=Picture::new();
        picture.add_css_class("melania-live-preview");
        picture.set_size_request(224,140);
        picture.set_content_fit(gtk::ContentFit::Contain);
        list.append(&title);list.append(&picture);
        window.set_child(Some(&list));
        Rc::new(Self{window,title,picture,active:Cell::new(None),busy:Cell::new(false)})
    }
    fn hide(&self,id:u64) {
        if self.active.get()!=Some(id){return;}
        self.active.set(None);
        self.window.set_margin(Edge::Left,START_HIDE_OFFSET);
        self.window.set_opacity(0.0);
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.title.set_text("");
        if std::env::var_os("MELANIA_SMOKE_TASKBAR_PREVIEW").is_some(){
            eprintln!("MELANIA_TASKBAR_PREVIEW_HIDDEN id={id}");
        }
    }
    fn reveal(&self,button:&Button,id:u64,title:&str,pixels:task_preview::PreviewPixels,prefs:&melania_config::Preferences){
        let Some(root)=button.root().and_then(|root|root.downcast::<ApplicationWindow>().ok())else{return;};
        let center=button.compute_bounds(&root).map(|rect|rect.x()+rect.width()/2.0).unwrap_or(94.0);
        let left=(center as i32-135).clamp(0,(root.width()-270).max(0));
        let top=prefs.panel_position=="top";
        self.window.set_anchor(Edge::Top,top);
        self.window.set_anchor(Edge::Bottom,!top);
        self.window.set_margin(Edge::Top,if top{8}else{0});
        self.window.set_margin(Edge::Bottom,if top{0}else{8});
        self.window.set_margin(Edge::Left,left);
        for class in ["melania-theme-aero","melania-theme-light","melania-theme-dark","melania-high-contrast"]{
            self.window.remove_css_class(class);
        }
        self.window.add_css_class(&format!("melania-theme-{}",prefs.appearance_theme()));
        if prefs.high_contrast{self.window.add_css_class("melania-high-contrast");}
        self.title.set_text(title);
        let stride=pixels.width as usize*4;
        let texture=gdk::MemoryTexture::new(pixels.width,pixels.height,gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(pixels.rgba),stride);
        self.picture.set_paintable(Some(&texture));
        self.active.set(Some(id));
        self.window.set_opacity(1.0);
        if !self.window.is_visible(){self.window.present();}
        if std::env::var_os("MELANIA_SMOKE_TASKBAR_PREVIEW").is_some(){
            eprintln!("MELANIA_TASKBAR_PREVIEW_READY id={id}");
        }
    }
}

fn attach_single_task_preview(button:&Button,window:&WindowInfo,path:Option<PathBuf>,
                              surface:Rc<TaskPreviewSurface>) {
    // No unsafe desktop capture fallback. Normal title tooltips remain
    // available on Labwc and whenever the compositor refuses PREVIEW.
    if std::env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()==Ok("labwc"){return;}
    let ticket=Rc::new(Cell::new(0u64));
    let hover=gtk::EventControllerMotion::new();
    let revision=ticket.clone();
    let weak_button=button.downgrade();
    let id=window.id;
    let title=window.title.clone();
    let preview=surface.clone();
    hover.connect_enter(move |_,_,_|{
        let generation=revision.get().wrapping_add(1);revision.set(generation);
        let revision=revision.clone();
        let weak_button=weak_button.clone();
        let path=path.clone();
        let title=title.clone();
        let preview=preview.clone();
        glib::timeout_add_local_once(Duration::from_millis(450),move ||{
            if revision.get()!=generation{return;}
            let Some(button)=weak_button.upgrade()else{return;};
            if !button.is_mapped(){return;}
            let prefs=melania_config::load().unwrap_or_default();
            if !prefs.preview_windows{return;}
            let Some(socket)=path else{return;};
            if preview.busy.replace(true){return;}
            let (tx,rx)=std::sync::mpsc::sync_channel(1);
            thread::spawn(move || {
                let pixels=melania_control::request_preview(&socket,id).ok()
                    .and_then(|path|task_preview::read_private_preview(&path).ok());
                let _=tx.send(pixels);
            });
            glib::timeout_add_local(Duration::from_millis(40),move ||{
                match rx.try_recv(){
                    Ok(result)=>{
                        preview.busy.set(false);
                        if revision.get()==generation {
                            if let (Some(pixels),Some(button))=(result,weak_button.upgrade()){
                                if button.is_mapped() && button.state_flags().contains(gtk::StateFlags::PRELIGHT)
                                    && melania_config::load().is_ok_and(|p|p.preview_windows) {
                                    button.set_has_tooltip(false);
                                    preview.reveal(&button,id,&title,pixels,&prefs);
                                }
                            }
                        }
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
                    Err(std::sync::mpsc::TryRecvError::Disconnected)=>{preview.busy.set(false);glib::ControlFlow::Break}
                }
            });
        });
    });
    let preview=surface.clone();
    let revision=ticket.clone();
    let weak_button=button.downgrade();
    hover.connect_leave(move |_|{
        revision.set(revision.get().wrapping_add(1));
        preview.hide(id);
        if let Some(button)=weak_button.upgrade(){button.set_has_tooltip(true);}
    });
    button.add_controller(hover);
    let preview=surface.clone();
    let revision=ticket.clone();
    button.connect_clicked(move |_|{
        revision.set(revision.get().wrapping_add(1));preview.hide(id);
    });
    // The owner disappearing invalidates both the image and pending worker;
    // a closed window never leaves stale content visible.
    button.connect_unrealize(move |_|{
        ticket.set(ticket.get().wrapping_add(1));surface.hide(id);
    });
}

/// The running-window strip is driven exclusively by compositor state.
/// It never guesses windows from processes or .desktop launcher entries.
fn running_window_strip(app:&Application,pinned_buttons:PinnedSlots) -> GtkBox {
    let box_running = GtkBox::new(Orientation::Horizontal, 3);
    box_running.add_css_class("melania-running");
    let last: Rc<RefCell<Option<Vec<WindowInfo>>>> = Rc::new(RefCell::new(None));
    let pinned_ordered:RefCell<Vec<String>>=RefCell::new(Vec::new());
    let settings = melania_config::load().unwrap_or_default();
    let group_enabled = settings.group_windows;
    let use_thumbnails = settings.preview_windows;
    let single_preview=TaskPreviewSurface::new(app);
    let path = std::env::var_os(SOCKET_ENV).map(PathBuf::from);
    let poll_path=path.clone();
    let refresh = {
        let target = box_running.clone();
        move |snapshot: Option<Vec<WindowInfo>>| {
            let Some(windows) = snapshot else {
                if last.borrow().is_some() {
                    reset_pin_slots(&pinned_buttons);
                    while let Some(child)=target.first_child(){target.remove(&child);}
                    *last.borrow_mut()=None;
                }
                return;
            };
            let ids:Vec<_>=pinned_buttons.borrow().iter().map(|(id,_,_)|id.clone()).collect();
            if last.borrow().as_ref()==Some(&windows) && *pinned_ordered.borrow()==ids {return;}
            *pinned_ordered.borrow_mut()=ids;
            reset_pin_slots(&pinned_buttons);
            while let Some(child)=target.first_child(){target.remove(&child);}
            for group in window_groups::group_windows(&windows, group_enabled) {
                // Grouped applications use a native, keyboard-accessible GTK
                // popover. Each action still addresses one compositor window ID.
                if group.windows.len() > 1 {
                    let first = group.windows.iter().find(|w| w.active)
                        .unwrap_or(&group.windows[0]);
                    let count = group.windows.len();
                    let menu = gtk::MenuButton::new();
                    menu.add_css_class("melania-window");
                    menu.add_css_class("melania-window-group");
                    if group.active() { menu.add_css_class("melania-window-active"); }
                    if group.all_minimized() { menu.add_css_class("melania-window-minimized"); }
                    menu.set_tooltip_text(Some(&format!("{count} finestre — {}", group.app_id)));
                    let entry = gtk::Overlay::new();
                    let icon = taskbar_app_icon(&first.app_id);
                    icon.set_pixel_size(TASKBAR_APP_ICON_SIZE);
                    icon.set_halign(gtk::Align::Center);
                    icon.set_valign(gtk::Align::Center);
                    icon.add_css_class("melania-taskbar-app-icon");
                    entry.set_halign(gtk::Align::Center);
                    entry.set_valign(gtk::Align::Center);
                    entry.set_child(Some(&icon));
                    let count_badge = Label::new(Some(&count.to_string()));
                    count_badge.add_css_class("melania-icon-count");
                    count_badge.set_halign(gtk::Align::End);
                    count_badge.set_valign(gtk::Align::End);
                    entry.add_overlay(&count_badge);
                    menu.add_css_class("melania-icon-only");
                    menu.set_child(Some(&entry));
                    let popover = gtk::Popover::new();
                    popover.add_css_class("melania-group-popover");
                    let list = GtkBox::new(Orientation::Vertical, 5);
                    list.add_css_class("melania-group-list");
                    let mut preview_targets: Vec<(u64,Image,Picture)> = Vec::new();
                    for grouped_window in &group.windows {
                        let id = grouped_window.id;
                        let text = if grouped_window.title.chars().count() > 48 {
                            format!("{}…", grouped_window.title.chars().take(47).collect::<String>())
                        } else { grouped_window.title.clone() };
                        let row = GtkBox::new(Orientation::Horizontal, 6);
                        row.add_css_class("melania-window-preview");
                        let preview_icon = taskbar_app_icon(&grouped_window.app_id);
                        preview_icon.set_pixel_size(38);
                        preview_icon.add_css_class("melania-preview-icon");
                        row.append(&preview_icon);
                        let thumbnail = Picture::new();
                        thumbnail.add_css_class("melania-live-preview");
                        thumbnail.set_size_request(224,140);
                        thumbnail.set_content_fit(gtk::ContentFit::Contain);
                        thumbnail.set_visible(false);
                        row.append(&thumbnail);
                        preview_targets.push((id,preview_icon.clone(),thumbnail));
                        let focus = Button::with_label(&text);
                        focus.add_css_class("melania-action");
                        focus.set_hexpand(true);
                        focus.set_tooltip_text(Some(&grouped_window.title));
                        let action = if grouped_window.active && !grouped_window.minimized {
                            WindowCommand::Minimize(id)
                        } else { WindowCommand::Activate(id) };
                        let socket = path.clone();
                        let flyout = popover.clone();
                        focus.connect_clicked(move |_| {
                            if let Some(endpoint) = socket.as_ref() {
                                if let Err(e) = control_request(endpoint, action) {
                                    eprintln!("Melania grouped taskbar: {e}");
                                }
                            }
                            flyout.popdown();
                        });
                        row.append(&focus);
                        let close = Button::with_label("×");
                        close.add_css_class("melania-close-window");
                        close.set_tooltip_text(Some("Chiudi questa finestra"));
                        let socket = path.clone();
                        let flyout = popover.clone();
                        close.connect_clicked(move |_| {
                            if let Some(endpoint) = socket.as_ref() {
                                if let Err(e) = control_request(endpoint, WindowCommand::Close(id)) {
                                    eprintln!("Melania grouped close: {e}");
                                }
                            }
                            flyout.popdown();
                        });
                        row.append(&close);
                        list.append(&row);
                    }
                    popover.set_child(Some(&list));
                    menu.set_popover(Some(&popover));
                    // Open the real window chooser on hover as well as on click.
                    // Until Smithay exposes thumbnails the preview is an app
                    // icon + window title, never a fabricated screen capture.
                    let hover = gtk::EventControllerMotion::new();
                    let menu_for_hover = menu.clone();
                    let hover_generation=Rc::new(Cell::new(0u64));
                    let current=hover_generation.clone();
                    hover.connect_enter(move |_,_,_| {
                        let generation=current.get().wrapping_add(1);current.set(generation);
                        let current=current.clone();
                        let menu=menu_for_hover.downgrade();
                        glib::timeout_add_local_once(Duration::from_millis(450),move ||{
                            if current.get()==generation {
                                if let Some(menu)=menu.upgrade(){if menu.is_mapped(){menu.popup();}}
                            }
                        });
                    });
                    hover.connect_leave(move |_|hover_generation.set(hover_generation.get().wrapping_add(1)));
                    let screenshot_endpoint = path.clone();
                    let preview_inflight=Rc::new(Cell::new(false));
                    let preview_epoch=Rc::new(Cell::new(0u64));
                    let epoch=preview_epoch.clone();
                    let clear_targets=preview_targets.clone();
                    popover.connect_closed(move |_|{
                        epoch.set(epoch.get().wrapping_add(1));
                        for (_,icon,picture) in &clear_targets {
                            picture.set_paintable(None::<&gdk::Paintable>);
                            picture.set_visible(false);icon.set_visible(true);
                        }
                    });
                    popover.connect_show(move |shown| {
                        // Never block GTK's event loop on synchronous compositor
                        // readback; a hover can request up to six previews.
                        if !melania_config::load().map(|p|p.preview_windows).unwrap_or(use_thumbnails)
                            || std::env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()==Ok("labwc")
                            || preview_inflight.replace(true) {return;}
                        let Some(socket)=screenshot_endpoint.as_ref() else {
                            preview_inflight.set(false);
                            return;
                        };
                        // Only paths/IDs cross the worker boundary. GTK widgets
                        // always stay on the main thread.
                        let socket=socket.clone();
                        let ids:Vec<u64>=preview_targets.iter().take(6)
                            .map(|(id,_,_)|*id).collect();
                        let widgets:Vec<(Image,Picture)>=preview_targets.iter().take(6)
                            .map(|(_,icon,picture)|(icon.clone(),picture.clone())).collect();
                        let (sender,receiver)=std::sync::mpsc::channel::<(usize,task_preview::PreviewPixels)>();
                        thread::spawn(move || {
                            for (index,id) in ids.into_iter().enumerate() {
                                if let Ok(image_path)=melania_control::request_preview(&socket,id) {
                                    if let Ok(pixels)=task_preview::read_private_preview(&image_path){
                                        if sender.send((index,pixels)).is_err(){break;}
                                    }
                                }
                            }
                        });
                        let busy=preview_inflight.clone();
                        let epoch=preview_epoch.clone();
                        let generation=epoch.get();
                        let shown=shown.downgrade();
                        glib::timeout_add_local(Duration::from_millis(40),move ||{
                            match receiver.try_recv() {
                                Ok((index,pixels))=>{
                                    if epoch.get()==generation && shown.upgrade().is_some_and(|p|p.is_visible()) {
                                        if let Some((icon,picture))=widgets.get(index) {
                                            let stride=pixels.width as usize*4;
                                            let texture=gdk::MemoryTexture::new(pixels.width,pixels.height,gdk::MemoryFormat::R8g8b8a8,
                                                &glib::Bytes::from_owned(pixels.rgba),stride);
                                            picture.set_paintable(Some(&texture));
                                            picture.set_visible(true);
                                            icon.set_visible(false);
                                        }
                                    }
                                    glib::ControlFlow::Continue
                                },
                                Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
                                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                                    busy.set(false);
                                    glib::ControlFlow::Break
                                }
                            }
                        });
                    });
                    menu.add_controller(hover);
                    // Preserve safe hover activation when dragging files over a
                    // group; DnD remains COPY-only and is owned by the client.
                    let hover_target = gtk::DropTarget::new(
                        gdk::FileList::static_type(), gdk::DragAction::COPY
                    );
                    let hovering = Rc::new(Cell::new(false));
                    let entered = hovering.clone();
                    let hover_socket = path.clone();
                    let hover_id = first.id;
                    hover_target.connect_enter(move |_,_,_| {
                        entered.set(true);
                        let still_here = entered.clone();
                        let endpoint = hover_socket.clone();
                        glib::timeout_add_local_once(Duration::from_millis(500), move || {
                            if still_here.get() {
                                if let Some(socket) = endpoint.as_ref() {
                                    let _ = control_request(socket, WindowCommand::Activate(hover_id));
                                }
                            }
                        });
                        gdk::DragAction::COPY
                    });
                    let exited = hovering.clone();
                    hover_target.connect_leave(move |_| exited.set(false));
                    menu.add_controller(hover_target);
                    place_task(&menu,&first.app_id,&pinned_buttons,&target);
                    continue;
                }
                let window = &group.windows[0];
                let id = window.id;
                let focus = Button::new();
                focus.add_css_class("melania-window");
                focus.add_css_class("melania-icon-only");
                let window_icon = taskbar_app_icon(&window.app_id);
                window_icon.set_pixel_size(TASKBAR_APP_ICON_SIZE);
                window_icon.set_halign(gtk::Align::Center);
                window_icon.set_valign(gtk::Align::Center);
                window_icon.add_css_class("melania-taskbar-app-icon");
                focus.set_child(Some(&window_icon));
                focus.set_tooltip_text(Some(&format!("{} — {}",window.title,window.app_id)));
                attach_single_task_preview(&focus,window,path.clone(),single_preview.clone());
                if window.active {focus.add_css_class("melania-window-active");}
                if window.minimized {focus.add_css_class("melania-window-minimized");}
                let action = if window.active && !window.minimized {
                    WindowCommand::Minimize(id)
                } else { WindowCommand::Activate(id) };
                let socket = path.clone();
                focus.connect_clicked(move |_| {
                    if let Some(socket) = socket.as_ref() {
                        if let Err(e) = control_request(socket,action) {eprintln!("Melania taskbar: {e}");}
                    }
                });
                // Hover-to-activate: dragging a local file over an app button
                // requests that its window come forward. The file itself must
                // still be dropped into the *client*, not silently on the bar.
                let file_hover = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
                let hovering = Rc::new(Cell::new(false));
                let entered = hovering.clone();
                let hover_socket = path.clone();
                file_hover.connect_enter(move |_,_,_| {
                    entered.set(true);
                    let still_here = entered.clone();
                    let endpoint = hover_socket.clone();
                    glib::timeout_add_local_once(Duration::from_millis(500),move || {
                        if still_here.get() {
                            if let Some(socket) = endpoint.as_ref() {
                                let _ = control_request(socket,WindowCommand::Activate(id));
                            }
                        }
                    });
                    gdk::DragAction::COPY
                });
                let left = hovering.clone();
                file_hover.connect_leave(move |_|left.set(false));
                focus.add_controller(file_hover);
                // Closing a window remains available through app controls,
                // not as a stray × beside every taskbar icon.
                place_task(&focus,&window.app_id,&pinned_buttons,&target);
            }
            *last.borrow_mut()=Some(windows);
        }
    };
    // IPC can block while the compositor captures a window preview. Poll
    // on a bounded background worker: GTK only receives owned WindowInfo.
    let (sender,receiver)=std::sync::mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut missed_polls=0u8;
        loop {
            let snapshot=poll_path.as_ref().and_then(|endpoint|
                control_request(endpoint,WindowCommand::List).ok());
            if snapshot.is_some() {
                missed_polls=0;
                if sender.send(snapshot).is_err(){break;}
            } else {
                // A failed roundtrip is not an empty desktop. Keep the
                // buttons across one missed poll; actions still require a
                // fresh backend snapshot. Clear them on sustained failure.
                missed_polls=missed_polls.saturating_add(1);
                if (missed_polls>=2 || poll_path.is_none()) &&
                    sender.send(None).is_err(){break;}
            }
            thread::sleep(Duration::from_millis(400));
        }
    });
    glib::timeout_add_local(Duration::from_millis(75),move ||{
        match receiver.try_recv() {
            Ok(windows)=>{refresh(windows);glib::ControlFlow::Continue},
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>glib::ControlFlow::Break,
        }
    });
    box_running
}

/// A single taskbar icon opens all configured virtual desktops.
/// The compositor owns the active-workspace state, not button-click guesses.
fn workspace_switcher() -> gtk::MenuButton {
    let toggle=gtk::MenuButton::new();
    toggle.add_css_class("melania-workspace-switcher");
    toggle.set_tooltip_text(Some("Desktop virtuali"));
    let socket=std::env::var_os(SOCKET_ENV).map(PathBuf::from);
    toggle.set_sensitive(socket.is_some());
    let light=melania_config::load().unwrap_or_default().appearance_theme()=="light";

    // Refined Task View glyph: two rounded miniature desktops rather than
    // offset squared frames. Drawn locally, consistent across icon themes.
    let symbol=gtk::DrawingArea::new();
    symbol.set_content_width(21);
    symbol.set_content_height(21);
    symbol.set_draw_func(move |_,cr,width,height| {
        if width<=0 || height<=0 {return;}
        cr.scale(width as f64/24.0,height as f64/24.0);
        let rounded = |x:f64,y:f64,w:f64,h:f64,r:f64| {
            cr.new_sub_path();
            cr.arc(x+w-r,y+r,r,-std::f64::consts::FRAC_PI_2,0.0);
            cr.arc(x+w-r,y+h-r,r,0.0,std::f64::consts::FRAC_PI_2);
            cr.arc(x+r,y+h-r,r,std::f64::consts::FRAC_PI_2,std::f64::consts::PI);
            cr.arc(x+r,y+r,r,std::f64::consts::PI,3.0*std::f64::consts::FRAC_PI_2);
            cr.close_path();
        };
        cr.set_line_width(1.65);
        // Two landscape desktop thumbnails with understated monitor feet.
        rounded(1.2,6.0,10.0,8.5,1.6);
        cr.set_source_rgba(0.33,0.68,0.96,if light {0.28} else {0.46});
        let _=cr.fill_preserve();
        if light {cr.set_source_rgb(0.19,0.33,0.47);}
        else {cr.set_source_rgb(0.94,0.97,1.0);}
        let _=cr.stroke();
        rounded(12.8,6.0,10.0,8.5,1.6);
        let _=cr.stroke();
        cr.set_line_width(1.5);
        cr.move_to(4.0,17.5);
        cr.line_to(8.5,17.5);
        cr.move_to(15.6,17.5);
        cr.line_to(20.1,17.5);
        let _=cr.stroke();
    });
    let active_label=Label::new(Some("–"));
    active_label.add_css_class("melania-workspace-current");
    let content=GtkBox::new(Orientation::Horizontal,3);
    content.add_css_class("melania-workspace-switcher-content");
    content.append(&symbol);
    content.append(&active_label);
    toggle.set_child(Some(&content));

    let popover=gtk::Popover::new();
    // The switcher sits in the bottom bar: the selector must open upwards.
    popover.set_position(gtk::PositionType::Top);
    popover.add_css_class("melania-workspace-popover");
    let list=GtkBox::new(Orientation::Vertical,3);
    list.add_css_class("melania-workspace-menu");
    list.append(&label("DESKTOP VIRTUALI","melania-workspace-heading"));
    let mut choices=Vec::new();
    let count=melania_config::load().unwrap_or_default().workspace_count;
    for n in 1..=count {
        let choice=Button::with_label(&format!("Desktop {n}"));
        choice.add_css_class("melania-workspace-choice");
        choice.set_sensitive(socket.is_some());
        let path=socket.clone();
        let popup=popover.clone();
        choice.connect_clicked(move |_| {
            if let Some(path)=path.as_ref() {
                if let Err(error)=control_request(path,WindowCommand::Workspace(n)) {
                    eprintln!("Melania workspace {n}: {error}");
                }
            }
            popup.popdown();
        });
        list.append(&choice);
        choices.push(choice);
    }
    popover.set_child(Some(&list));
    toggle.set_popover(Some(&popover));
    let refresh_toggle=toggle.clone();
    let refresh_label=active_label.clone();
    let refresh=move || {
        let Some(path)=socket.as_ref() else{return};
        if let Ok(active)=current_workspace(path) {
            refresh_label.set_label(&active.to_string());
            refresh_toggle.set_tooltip_text(Some(&format!("Desktop {active} · Cambia desktop")));
            for (index,choice) in choices.iter().enumerate() {
                if (index+1) as u8==active {
                    choice.add_css_class("melania-workspace-active");
                } else {
                    choice.remove_css_class("melania-workspace-active");
                }
            }
        }
    };
    refresh();
    glib::timeout_add_local(Duration::from_millis(900),move ||{
        refresh();glib::ControlFlow::Continue
    });
    toggle
}

/// Compact center geometry in logical pixels; only the notification history
/// scrolls. A short/empty history does not leave a large blank glass panel.
fn notification_center_size(width:i32,height:i32,panel_height:i32,count:usize)->(i32,i32){
    let desired_height=match count{0=>258,1=>336,2=>414,_=>470};
    let available_width=if width>0 {(width-24).max(1)}else{380};
    // Account for the panel's exclusive zone and the popup margin; leave a
    // little extra room when a small nested output is used.
    let reserved=panel_height.clamp(52,96)+74;
    let available_height=if height>0 {(height-reserved).max(1)}else{470};
    (380.min(available_width),desired_height.min(available_height))
}
#[cfg(test)]
mod notification_center_geometry_tests{
    use super::notification_center_size;
    #[test]
    fn history_grows_but_never_exceeds_available_output(){
        assert_eq!(notification_center_size(1024,585,52,0),(380,258));
        assert_eq!(notification_center_size(1024,585,52,1),(380,336));
        assert_eq!(notification_center_size(1024,585,52,40),(380,459));
        assert_eq!(notification_center_size(800,480,52,100),(380,354));
        assert_eq!(notification_center_size(320,400,52,40),(296,274));
        assert_eq!(notification_center_size(0,0,52,3),(380,470));
        assert_eq!(notification_center_size(1024,585,96,40),(380,415));
    }
}
fn fit_notification_center(w:&ApplicationWindow,count:usize,panel_height:i32){
    let geometry=gdk::Display::default().and_then(|d|{
        w.surface().and_then(|s|d.monitor_at_surface(&s))
            .filter(|m|m.is_valid())
            .or_else(||d.monitors().item(0).and_then(|item|item.downcast::<gdk::Monitor>().ok()))
    }).map(|m|m.geometry());
    let (width,height)=geometry.map_or_else(||notification_center_size(0,0,panel_height,count),
        |g|notification_center_size(g.width(),g.height(),panel_height,count));
    if w.default_width()!=width || w.default_height()!=height {w.set_default_size(width,height);}
}

/// The label remains visible and gives assistive technology the same action
/// name as the icon. These are not generic, unlabeled action button tiles.
fn notification_center_action(icon:&str,text:&str,tooltip:&str)->Button{
    let button=Button::new();
    button.add_css_class("melania-notification-action");
    let row=GtkBox::new(Orientation::Horizontal,6);row.set_halign(gtk::Align::Center);
    let image=Image::from_icon_name(icon);image.set_pixel_size(16);row.append(&image);
    row.append(&label(text,"melania-notification-action-text"));
    button.set_child(Some(&row));button.set_tooltip_text(Some(tooltip));button
}
fn notification_center_placeholder(title:&str,description:&str,icon:&str)->GtkBox{
    let empty=GtkBox::new(Orientation::Vertical,4);
    empty.add_css_class("melania-notice-empty");empty.set_vexpand(true);
    empty.set_valign(gtk::Align::Center);
    let glyph=Image::from_icon_name(icon);glyph.set_pixel_size(28);
    glyph.add_css_class("melania-notification-empty-glyph");empty.append(&glyph);
    let title=label(title,"melania-notification-empty-title");title.set_xalign(0.5);empty.append(&title);
    let detail=label(description,"melania-notification-secondary");detail.set_xalign(0.5);
    detail.set_wrap(true);detail.set_justify(gtk::Justification::Center);empty.append(&detail);empty
}

/// Freedesktop notifications are received by melania-notifyd over D-Bus.
/// This panel reads its atomic per-session snapshot and never trusts unbounded content.
fn notifications_window(app: &Application) -> ApplicationWindow {
    let w=make_surface(app,Layer::Overlay,&[Edge::Right,Edge::Bottom],380,258,12,"melania-notifications",0);
    w.set_margin(Edge::Bottom,65);
    w.set_keyboard_mode(KeyboardMode::OnDemand);
    let root=GtkBox::new(Orientation::Vertical,8);root.add_css_class("melania-panel");root.add_css_class("melania-notifications-modern");
    if melania_config::load().unwrap_or_default().high_contrast {root.add_css_class("high-contrast");}

    // Header and settings are outside the scrollable history. Keep control
    // names visible rather than requiring users to guess icon-only actions.
    let header=GtkBox::new(Orientation::Horizontal,8);header.add_css_class("melania-notification-header");
    let heading=GtkBox::new(Orientation::Vertical,2);heading.set_hexpand(true);
    heading.append(&label("Notifiche","melania-notification-heading"));
    let count_label=label("","melania-notification-secondary");
    count_label.set_ellipsize(gtk::pango::EllipsizeMode::End);heading.append(&count_label);
    header.append(&heading);
    let settings=notification_center_action("preferences-system-symbolic","Regole app",
        "Configura gli avvisi ordinari delle singole applicazioni");
    settings.add_css_class("melania-notification-settings");settings.set_valign(gtk::Align::Center);
    let center=w.downgrade();
    settings.connect_clicked(move |_|{
        match app_command("melania-settings").and_then(|mut cmd|cmd.arg("notifications").spawn()){
            Ok(_)=>{if let Some(center)=center.upgrade(){hide_popup_surface(&center);}},
            Err(error)=>eprintln!("Melania Settings notifiche: {error}"),
        }
    });
    header.append(&settings);root.append(&header);

    let quiet_row=GtkBox::new(Orientation::Horizontal,10);quiet_row.add_css_class("melania-notification-quiet");
    let quiet_icon=Image::from_icon_name("preferences-system-notifications-symbolic");quiet_icon.set_pixel_size(22);
    quiet_icon.add_css_class("melania-notification-quiet-glyph");quiet_row.append(&quiet_icon);
    let quiet_copy=GtkBox::new(Orientation::Vertical,2);quiet_copy.set_hexpand(true);
    quiet_copy.append(&label("Non disturbare","melania-notification-control-title"));
    let quiet_hint=label("Verifica dello stato…","melania-notification-secondary");quiet_hint.set_ellipsize(gtk::pango::EllipsizeMode::End);
    quiet_copy.append(&quiet_hint);quiet_row.append(&quiet_copy);
    let quiet=gtk::Switch::new();quiet.add_css_class("melania-notification-switch");quiet.set_sensitive(false);
    quiet.set_valign(gtk::Align::Center);quiet.set_halign(gtk::Align::End);
    quiet.set_tooltip_text(Some("Non disturbare · silenzia gli avvisi senza cancellarli"));
    let quiet_sync=Rc::new(Cell::new(false));let guard=quiet_sync.clone();
    quiet.connect_active_notify(move |check|{
        if guard.get(){return;}
        if let Err(error)=melania_config::load().and_then(|mut p|{p.do_not_disturb=check.is_active();melania_config::save(&p)}){eprintln!("Melania quiet mode: {error}");}
    });
    quiet_row.append(&quiet);root.append(&quiet_row);

    // Only the history scrolls. Header, DND and actions remain directly
    // accessible even when there are many long notifications.
    let scroll=gtk::ScrolledWindow::new();scroll.add_css_class("melania-notification-scroll");scroll.set_vexpand(true);
    scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);scroll.set_overlay_scrolling(false);
    scroll.set_propagate_natural_height(false);scroll.set_min_content_height(1);
    let entries=GtkBox::new(Orientation::Vertical,7);
    scroll.set_child(Some(&entries));root.append(&scroll);

    let toolbar=GtkBox::new(Orientation::Horizontal,6);
    toolbar.set_homogeneous(true);toolbar.add_css_class("melania-notification-footer");
    let mark_read=notification_center_action("edit-select-all-symbolic","Segna lette","Segna come lette senza chiudere le notifiche");
    mark_read.set_sensitive(false);
    mark_read.connect_clicked(|_| {
        if let Err(error)=Command::new("melania-notifyctl").arg("mark-read").spawn() {
            eprintln!("Melania notifications mark read: {error}");
        }
    });
    toolbar.append(&mark_read);
    let clear=notification_center_action("edit-delete-symbolic","Cancella tutto","Chiudi tutte le notifiche presenti");clear.set_sensitive(false);
    let clear_busy=Rc::new(Cell::new(false));let busy=clear_busy.clone();
    clear.connect_clicked(move |button|{
        if busy.replace(true){return;}
        let ids=melania_notify_core::snapshot_path().ok().and_then(|p|melania_notify_core::read_snapshot(&p).ok())
            .map(|s|s.notifications.into_iter().take(melania_notify_core::MAX_HISTORY).map(|n|n.id.to_string()).collect::<Vec<_>>()).unwrap_or_default();
        if ids.is_empty(){busy.set(false);return;}
        button.set_sensitive(false);
        let busy=busy.clone();let button=button.clone();
        quick_service_async("notifications-clear",move ||{
            let output=Command::new("timeout").args(["8s","melania-notifyctl","close-all"]).args(ids).output()
                .map_err(|e|services::ServiceError::Failed(e.to_string()))?;
            if !output.status.success(){return Err(services::ServiceError::Failed(String::from_utf8_lossy(&output.stderr).into_owned()));}
            Ok(())
        },move |result|{
            busy.set(false);
            if let Err(error)=result{button.set_tooltip_text(Some(&error.to_string()));}
            else{button.set_tooltip_text(Some("Chiudi tutte le notifiche presenti"));}
        });
    });
    toolbar.append(&clear);toolbar.set_visible(false);root.append(&toolbar);
    w.set_child(Some(&root));

    let displayed_count=Rc::new(Cell::new(0usize));let map_count=displayed_count.clone();
    w.connect_map(move |surface|fit_notification_center(surface,map_count.get(),i32::from(melania_config::load().unwrap_or_default().panel_height)));
    // The mapped layer role remains intact when hidden. The refresh below
    // also fits the center after a hotplug or output-size change.
    let path=melania_notify_core::snapshot_path().ok();
    let previous=Rc::new(Cell::new(None::<u64>));
    let window=w.downgrade();
    let refresh={
        let entries=entries.clone();let previous=previous.clone();let toolbar=toolbar.clone();
        let clear=clear.clone();let mark_read=mark_read.clone();let quiet=quiet.clone();let displayed_count=displayed_count.clone();
        move || {
            let result=path.as_ref().and_then(|p|melania_notify_core::read_snapshot(p).ok());
            let preference=melania_config::load();
            quiet.set_sensitive(preference.is_ok());
            let quiet_mode=preference.as_ref().map(|p|p.do_not_disturb).unwrap_or(true);
            let panel_height=preference.as_ref().map(|p|i32::from(p.panel_height)).unwrap_or(52);
            quiet_sync.set(true);quiet.set_active(quiet_mode);quiet_sync.set(false);
            quiet_hint.set_text(if preference.is_err(){"Stato non disponibile"}else if quiet_mode{"Avvisi silenziati"}else{"Avvisi attivi"});
            if quiet_mode {quiet_row.add_css_class("melania-notification-quiet-active");}
            else{quiet_row.remove_css_class("melania-notification-quiet-active");}
            let Some(snapshot)=result else {
                displayed_count.set(0);
                count_label.set_text("Servizio non disponibile");
                mark_read.set_sensitive(false);clear.set_sensitive(false);toolbar.set_visible(false);
                if previous.take().is_some() || entries.first_child().is_none(){
                    while let Some(child)=entries.first_child(){entries.remove(&child);}
                    entries.append(&notification_center_placeholder("Servizio notifiche non disponibile","Gli avvisi compariranno quando il servizio sarà disponibile.","dialog-information-symbolic"));
                }
                if let Some(window)=window.upgrade(){fit_notification_center(&window,0,panel_height);}
                return;
            };
            let total=snapshot.notifications.len();
            let unread=snapshot.notifications.iter().filter(|n|n.unread).count();
            displayed_count.set(total);
            if let Some(window)=window.upgrade(){fit_notification_center(&window,total,panel_height);}
            mark_read.set_sensitive(unread>0);
            clear.set_sensitive(!clear_busy.get() && !snapshot.notifications.is_empty());
            toolbar.set_visible(total>0);
            // Count all retained notices. Preserve the existing display limit.
            let summary=if total==0{"Nessun avviso".to_owned()}
                else if total==1 && unread==1{"1 notifica · Non letta".to_owned()}
                else if total==1{"1 notifica · Letta".to_owned()}
                else if unread==0{format!("{total} notifiche · Tutte lette")}
                else if unread==1{format!("{total} notifiche · 1 non letta")}
                else{format!("{total} notifiche · {unread} non lette")};
            count_label.set_text(&summary);
            if previous.get()==Some(snapshot.generation) {return;}
            previous.set(Some(snapshot.generation));
            while let Some(child)=entries.first_child(){entries.remove(&child);}
            if snapshot.notifications.is_empty(){
                entries.append(&notification_center_placeholder("Nessuna notifica","Le nuove notifiche verranno mostrate qui.","preferences-system-notifications-symbolic"));
            }else{
                let today=glib::DateTime::now_local().ok();
                for notice in snapshot.notifications.into_iter().take(30) {
                    let tile=GtkBox::new(Orientation::Vertical,4);
                    tile.add_css_class("melania-notice");
                    let head=GtkBox::new(Orientation::Horizontal,7);
                    let verified=notice.verified_executable.as_deref();
                    let source=verified.and_then(|path|std::path::Path::new(path).file_name()).and_then(|name|name.to_str());
                    // Never resolve an icon from the untrusted claimed app
                    // name. Only a verified executable basename may select a
                    // themed icon; otherwise use a neutral application glyph.
                    let icon=source.map(|name|icon_with_fallback(name,"application-x-executable-symbolic"))
                        .unwrap_or_else(||Image::from_icon_name("application-x-executable-symbolic"));
                    icon.set_pixel_size(22);icon.add_css_class("melania-notification-app-icon");head.append(&icon);
                    let source=source.map(str::to_owned).unwrap_or_else(||format!("Non verificata · {}",notice.app));
                    let app_name=label(&source,"melania-notice-app");
                    let provenance=if let Some(path)=verified{format!("Eseguibile verificato: {path}\nNome dichiarato: {}",notice.app)}
                        else{format!("Nome dichiarato dall'origine non verificata: {}",notice.app)};
                    app_name.set_tooltip_text(Some(&provenance));
                    app_name.set_ellipsize(gtk::pango::EllipsizeMode::End);app_name.set_hexpand(true);head.append(&app_name);
                    if let Ok(date)=glib::DateTime::from_unix_local((notice.created_ms/1000).min(i64::MAX as u64) as i64){
                        let same_day=today.as_ref().is_some_and(|t|t.year()==date.year()&&t.month()==date.month()&&t.day_of_month()==date.day_of_month());
                        if let Ok(time)=date.format(if same_day{"%H:%M"}else{"%d/%m · %H:%M"}){head.append(&label(time.as_str(),"melania-notification-time"));}
                    }
                    if notice.unread {
                        let dot=GtkBox::new(Orientation::Horizontal,0);dot.set_valign(gtk::Align::Center);
                        dot.add_css_class("melania-notification-unread-dot");dot.set_tooltip_text(Some("Non letta"));head.append(&dot);
                        tile.add_css_class("melania-notice-unread");
                    }
                    let close=Button::from_icon_name("window-close-symbolic");
                    close.add_css_class("melania-close-notice");
                    close.set_tooltip_text(Some("Chiudi la notifica"));
                    let id=notice.id;
                    close.connect_clicked(move |_| {
                        if let Err(error)=Command::new("melania-notifyctl")
                            .arg("close").arg(id.to_string()).spawn() {
                            eprintln!("Melania notifications close: {error}");
                        }
                    });
                    head.append(&close);tile.append(&head);
                    let title=label(&notice.summary,"melania-notice-title");
                    title.set_wrap(true);title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                    title.set_lines(2);title.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    title.set_tooltip_text(Some(&notice.summary));tile.append(&title);
                    if !notice.body.is_empty(){
                        let content=label(&notice.body,"melania-notice-body");
                        content.set_wrap(true);content.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                        content.set_lines(3);content.set_ellipsize(gtk::pango::EllipsizeMode::End);
                        content.set_tooltip_text(Some(&notice.body));tile.append(&content);
                    }
                    entries.append(&tile);
                }
                if total>30 {
                    let shown=label("Mostrate le 30 notifiche più recenti.","melania-notification-secondary");
                    shown.set_wrap(true);entries.append(&shown);
                }
            }
        }
    };
    refresh();
    glib::timeout_add_local(Duration::from_millis(600),move ||{
        refresh();glib::ControlFlow::Continue
    });
    // Opt-in allocation evidence for the isolated GTK smoke. No notification
    // contents are logged; only geometry, unread/control state and counts.
    if std::env::var_os("MELANIA_SMOKE_NOTIFICATION_LAYOUT").is_some(){
        let window=w.downgrade();
        glib::timeout_add_local(Duration::from_millis(400),move ||{
            let Some(window)=window.upgrade() else{return glib::ControlFlow::Break;};
            if popup_is_open(&window){
                let h=header.compute_bounds(&root);let v=scroll.compute_bounds(&root);
                let f=toolbar.compute_bounds(&root);
                let bounded=h.zip(v).is_some_and(|(header,view)|header.y()>=0.0 && view.y()>=header.y()+header.height()-1.0 &&
                    view.y()+view.height()<=root.height() as f32+1.0 && (!toolbar.is_visible() ||
                    f.is_some_and(|footer|footer.y()>=view.y()+view.height()-1.0 && footer.y()+footer.height()<=root.height() as f32+1.0)));
                let adj=scroll.vadjustment();
                eprintln!("MELANIA_NOTIFICATION_LAYOUT notices={} window={}x{} bounded={} actions={} read={} clear={} dnd={} scroll={:.0}",
                    displayed_count.get(),window.width(),window.height(),bounded,toolbar.is_visible(),mark_read.is_sensitive(),clear.is_sensitive(),quiet.is_active(),(adj.upper()-adj.page_size()).max(0.0));
            }
            glib::ControlFlow::Continue
        });
    }
    w
}

/// Gregorian month rules live in melania-shell-model for unit tests.
fn render_calendar(grid: &gtk::Grid, heading: &Label, year: i32, month: u32, today: (i32,u32,u32)) {
    while let Some(child)=grid.first_child() {grid.remove(&child);}
    const MONTHS:[&str;12]=["Gennaio","Febbraio","Marzo","Aprile","Maggio","Giugno",
        "Luglio","Agosto","Settembre","Ottobre","Novembre","Dicembre"];
    heading.set_text(&format!("{} {}",MONTHS[(month-1) as usize],year));
    for (column,day) in ["L","M","M","G","V","S","D"].iter().enumerate() {
        let l=label(day,"melania-calendar-weekday");l.set_xalign(0.5);
        grid.attach(&l,column as i32,0,1,1);
    }
    for (index,date) in melania_shell_model::month_grid(year,month).iter().enumerate() {
        let text=date.map(|n|n.to_string()).unwrap_or_default();
        let l=Label::new(Some(&text));l.add_css_class("melania-calendar-day");
        if date.is_some_and(|d| (year,month,d)==today) {l.add_css_class("melania-calendar-today");}
        grid.attach(&l,(index%7) as i32,(index/7+1) as i32,1,1);
    }
}
fn calendar_window(app:&Application)->ApplicationWindow {
    let w=make_surface(app,Layer::Overlay,&[Edge::Right,Edge::Bottom],330,315,12,"melania-calendar",0);
    w.set_margin(Edge::Bottom,58);
    w.set_keyboard_mode(KeyboardMode::OnDemand);
    let root=GtkBox::new(Orientation::Vertical,9);
    root.add_css_class("melania-panel");root.add_css_class("melania-calendar-panel");
    if melania_config::load().unwrap_or_default().high_contrast {root.add_css_class("high-contrast");}
    let now=glib::DateTime::now_local().expect("orologio del sistema");
    let today=(now.year(),now.month() as u32,now.day_of_month() as u32);
    let visible=Rc::new(Cell::new((today.0,today.1)));
    let heading=label("", "melania-heading");
    let nav=GtkBox::new(Orientation::Horizontal,8);
    heading.set_hexpand(true);nav.append(&heading);
    let previous=Button::new();previous.add_css_class("melania-cal-nav");
    let prev_icon=Image::from_icon_name("go-previous-symbolic");prev_icon.set_pixel_size(18);
    previous.set_child(Some(&prev_icon));previous.set_tooltip_text(Some("Mese precedente"));nav.append(&previous);
    let next=Button::new();next.add_css_class("melania-cal-nav");
    let next_icon=Image::from_icon_name("go-next-symbolic");next_icon.set_pixel_size(18);
    next.set_child(Some(&next_icon));next.set_tooltip_text(Some("Mese successivo"));nav.append(&next);
    root.append(&nav);
    let grid=gtk::Grid::new();grid.set_column_homogeneous(true);
    grid.set_row_spacing(3);grid.set_column_spacing(3);root.append(&grid);
    render_calendar(&grid,&heading,today.0,today.1,today);
    for (button,delta) in [(previous,-1),(next,1)] {
        let calendar=grid.clone();let heading=heading.clone();let state=visible.clone();
        button.connect_clicked(move |_| {
            let (mut year,mut month)=state.get();
            if delta==-1 { if month==1 {month=12;year-=1;}else{month-=1;} }
            else if month==12 {month=1;year+=1;}else{month+=1;}
            state.set((year,month));render_calendar(&calendar,&heading,year,month,today);
        });
    }
    root.append(&label("Calendario di Melania  ·  Vista mensile", "melania-sub"));
    w.set_child(Some(&root));w
}

/// Start's logo and invisible click target scale together when the user
/// changes panel height. Keep the approved Luna artwork at native aspect.
fn resize_start_button(bar:&GtkBox,prefs:&melania_config::Preferences) {
    let Some(button)=bar.first_child().and_then(|child|child.downcast::<Button>().ok()) else{return;};
    if !button.has_css_class("melania-start"){return;}
    let Some(logo)=button.child().and_then(|child|child.downcast::<Image>().ok()) else{return;};
    let size=start_layout::logo_size(prefs.panel_height,prefs.panel_position=="top");
    logo.set_pixel_size(size);
    button.set_size_request(size,size);
}

fn taskbar(app:&Application,start:&ApplicationWindow,quick:&ApplicationWindow,notifications:&ApplicationWindow,calendar:&ApplicationWindow)->ApplicationWindow {
    let w=make_surface(app,Layer::Top,&[Edge::Bottom,Edge::Left,Edge::Right],0,52,0,"melania-panel",52);
    w.set_keyboard_mode(KeyboardMode::None);
    let bar=GtkBox::new(Orientation::Horizontal,8);bar.add_css_class("melania-bar");
    if melania_config::load().unwrap_or_default().high_contrast {
        bar.add_css_class("high-contrast");
    }
    let menu=Button::new();menu.add_css_class("melania-start");
    // Resolve the exact approved vector from the current pack. Bind the
    // file GIcon, not a mutable theme name that could later substitute an
    // older orb. The embedded PNG is the same Luna A artwork, and a
    // loadable GIcon preserves GTK's scale and pixel-size semantics.
    let approved=include_bytes!("../../branding/icons/approved/melania-start.svg");
    let source=gdk::Display::default().and_then(|display|{
        let theme=gtk::IconTheme::for_display(&display);
        let icon=theme.lookup_icon("melania-start",&[],48,1,gtk::TextDirection::None,gtk::IconLookupFlags::empty());
        icon.file().filter(|file|file.path().is_some_and(|path|
            fs::metadata(&path).is_ok_and(|meta|meta.len()==approved.len() as u64) &&
            fs::read(&path).is_ok_and(|bytes|bytes.as_slice()==approved.as_slice())))
    });
    let logo=if let Some(file)=source {
        Image::from_gicon(&gio::FileIcon::new(&file))
    }else{
        let bytes=glib::Bytes::from_static(include_bytes!("../assets/start-luna-a.png"));
        Image::from_gicon(&gio::BytesIcon::new(&bytes))
    };
    logo.set_halign(gtk::Align::Center);
    logo.set_valign(gtk::Align::Center);
    menu.set_valign(gtk::Align::Center);
    menu.set_child(Some(&logo));
    menu.set_tooltip_text(Some("Menu Melania"));
    let sm=start.clone();let qs=quick.clone();let nt=notifications.clone();
    menu.connect_clicked(move |_|{hide_popup_surface(&nt);toggle_surface(&sm,&qs);});
    for property in ["visible","opacity"] {
        let start_button=menu.clone();
        start.connect_notify_local(Some(property),move |surface,_| {
            if surface.is_visible() && !surface.has_css_class("melania-start-concealed"){
                start_button.add_css_class("melania-start-open");
            }else{start_button.remove_css_class("melania-start-open");}
        });
    }
    bar.append(&menu);
    resize_start_button(&bar,&melania_config::load().unwrap_or_default());
    // All installed .desktop applications are pinnable. Changes from Start
    // appear automatically in the taskbar without restarting the session.
    let pinned=GtkBox::new(Orientation::Horizontal,3);
    let pinned_buttons:PinnedSlots=Rc::new(RefCell::new(Vec::new()));
    let pinned_order:Rc<RefCell<Vec<String>>>=Rc::new(RefCell::new(Vec::new()));
    populate_pins(&pinned,&pinned_buttons,&pinned_order);
    let pinned_area=pinned.clone();
    let pinned_widgets=pinned_buttons.clone();
    let pinned_ids=pinned_order.clone();
    let pins_file=pins_path();
    let mut pins_stamp=pins_file.as_deref().and_then(file_stamp);
    glib::timeout_add_local(Duration::from_millis(800),move ||{
        let updated=pins_file.as_deref().and_then(file_stamp);
        if updated!=pins_stamp {
            pins_stamp=updated;
            if load_pins()!=*pinned_ids.borrow(){
                populate_pins(&pinned_area,&pinned_widgets,&pinned_ids);
            }
        }
        glib::ControlFlow::Continue
    });
    let leading_space=GtkBox::new(Orientation::Horizontal,0);
    bar.append(&leading_space);
    bar.append(&pinned);
    // XFCE-like horizontal overflow rather than squeezing or hiding windows.
    // The original running-window buttons remain untouched inside the viewport.
    let running = running_window_strip(app,pinned_buttons);
    let running_scroll = gtk::ScrolledWindow::new();
    running_scroll.add_css_class("melania-running-scroll");
    running_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    running_scroll.set_min_content_width(140);
    running_scroll.set_max_content_width(610);
    running_scroll.set_hexpand(true);
    running_scroll.set_child(Some(&running));
    bar.append(&running_scroll);
    let space=GtkBox::new(Orientation::Horizontal,1);space.set_hexpand(true);bar.append(&space);
    // Only the app cluster centers. Start remains anchored on the left,
    // the status area stays on the right, and overflow stays reachable.
    let layout=move |centered| {
        leading_space.set_hexpand(centered);
        leading_space.set_visible(centered);
        running_scroll.set_min_content_width(if centered{40}else{140});
        running_scroll.set_hexpand(!centered);
        running_scroll.set_propagate_natural_width(centered);
    };
    let mut centered=melania_config::load().unwrap_or_default().panel_centered_apps;
    layout(centered);
    if let Ok(config)=melania_config::config_path(){
        let mut stamp=file_stamp(&config);
        let alive=bar.downgrade();
        glib::timeout_add_local(Duration::from_millis(850),move ||{
            if alive.upgrade().is_none(){return glib::ControlFlow::Break;}
            let current=file_stamp(&config);
            if current!=stamp {
                stamp=current;
                if let Ok(prefs)=melania_config::Preferences::read_from(&config) {
                    if centered!=prefs.panel_centered_apps {centered=prefs.panel_centered_apps;layout(centered);}
                }
            }
            glib::ControlFlow::Continue
        });
    }
    // One compact trailing cluster keeps tray, notifications and clock close together
    // regardless of panel width, position or the number of running windows.
    let trailing=GtkBox::new(Orientation::Horizontal,2);
    trailing.add_css_class("melania-trailing");
    // Do not let GTK give the system area the spare width of the taskbar.
    // Otherwise the clock button stretches and leaves a very wide blank
    // region between the notification hairline and the right-aligned time.
    trailing.set_hexpand(false);
    trailing.set_halign(gtk::Align::End);
    // Center the entire system cluster vertically at both panel positions.
    trailing.set_valign(gtk::Align::Center);
    bar.append(&trailing);
    // Keep the desktop switcher beside the tray instead of centered on the bar.
    trailing.append(&workspace_switcher());
    // Exact Melania compact symbolic glyphs: no glossy 96px app icon tiles.
    let status=Button::new();status.add_css_class("melania-system");
    status.add_css_class("melania-tray-button");
    status.set_tooltip_text(Some("Rete, Bluetooth, audio e alimentazione"));
    let status_row=GtkBox::new(Orientation::Horizontal,3);
    status_row.add_css_class("melania-status-icons");
    let light_tray=melania_config::load().unwrap_or_default().appearance_theme()=="light";
    for (icon_name, icon_class) in [
        ("melania-tray-wifi", "melania-status-wifi"),
        ("melania-tray-bluetooth", "melania-status-bluetooth"),
        ("melania-tray-volume", "melania-status-volume"),
    ] {
        // These are real SVG images, not GTK -symbolic masks; the latter
        // flattened the Bluetooth rune into an opaque circle.
        let asset=if light_tray { format!("{icon_name}-light") } else { icon_name.to_string() };
        let fallback=match icon_name {
            "melania-tray-wifi" => "network-wireless",
            "melania-tray-bluetooth" => "bluetooth-active",
            "melania-tray-volume" => "audio-volume-high",
            _ => "dialog-information",
        };
        let icon=icon_with_fallback(&asset,fallback);
        icon.set_pixel_size(22);
        icon.add_css_class("melania-tray-symbol");
        icon.add_css_class(icon_class);
        status_row.append(&icon);
    }
    status_row.append(&battery_indicator::new(||
        melania_config::load().unwrap_or_default().show_battery_percentage));
    status.set_child(Some(&status_row));
    let qs=quick.clone();let sm=start.clone();let nt=notifications.clone();
    status.connect_clicked(move |_|{hide_popup_surface(&nt);toggle_surface(&qs,&sm);});trailing.append(&status);
    let notification_button=Button::new();
    notification_button.set_tooltip_text(Some("Centro notifiche"));
    notification_button.add_css_class("melania-tray-button");
    let notification_row=GtkBox::new(Orientation::Horizontal,4);
    let notification_asset=if light_tray { "melania-tray-notifications-light" } else { "melania-tray-notifications" };
    let notice_icon=icon_with_fallback(notification_asset,"preferences-system-notifications");
    notice_icon.set_pixel_size(22);
    notice_icon.add_css_class("melania-tray-symbol");
    notification_row.append(&notice_icon);
    let badge=Label::new(None);badge.add_css_class("melania-notice-count");
    // An empty badge previously rendered as a thick blue vertical stripe.
    badge.set_visible(false);
    notification_row.append(&badge);
    notification_button.set_child(Some(&notification_row));
    // A compact timed preview stays on the existing taskbar layer. A floating
    // toast will need its own compositor acceptance tests, not another untested surface.
    let preview=Button::new();
    preview.add_css_class("melania-tray-button");
    preview.add_css_class("melania-notice-preview");
    let preview_label=label("","melania-sub");
    preview_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    preview_label.set_max_width_chars(24);
    preview.set_child(Some(&preview_label));
    preview.set_visible(false);
    let open_center=notifications.clone();let open_quick=quick.clone();let open_start=start.clone();let open_calendar=calendar.clone();
    preview.connect_clicked(move |button|{
        button.set_visible(false);
        hide_start_surface(&open_start);hide_popup_surface(&open_quick);hide_popup_surface(&open_calendar);
        present_popup_surface(&open_center);
    });
    trailing.append(&preview);
    let mut attention=melania_notify_core::NotificationAttention::default();
    let mut preview_until:Option<Instant>=None;
    let weak_center=notifications.downgrade();
    let mut previous_indicator=None;
    let weak_notification=notification_button.downgrade();
    glib::timeout_add_local(Duration::from_millis(800),move || {
        let Some(button)=weak_notification.upgrade() else{return glib::ControlFlow::Break;};
        let quiet=melania_config::load().map(|p|p.do_not_disturb).unwrap_or(true);
        let snapshot=melania_notify_core::snapshot_path().ok().and_then(|path|melania_notify_core::read_snapshot(&path).ok());
        let unread=snapshot.as_ref().map(|s|s.notifications.iter().filter(|n|n.unread).count() as u32);
        let center_open=weak_center.upgrade().map(|window|popup_is_open(&window)).unwrap_or(false);
        let suppress=quiet || center_open || snapshot.is_none();
        if suppress || preview_until.is_some_and(|until|Instant::now()>=until){
            preview.set_visible(false);preview_label.set_text("");preview_until=None;
        }
        if let Some(notice)=attention.observe(snapshot,suppress){
            // Show the originating app only, not potentially private message text.
            let source:String=notice.verified_executable.as_deref().and_then(|path|std::path::Path::new(path).file_name())
                .and_then(|name|name.to_str()).unwrap_or("App non verificata")
                .chars().filter(|ch|!ch.is_control()).take(24).collect();
            preview_label.set_text(&if source.is_empty(){"Nuova notifica".to_owned()}else{format!("Notifica · {source}")});
            preview.set_visible(true);
            preview_until=Some(Instant::now()+Duration::from_secs(5));
        }
        let indicator=(quiet,unread);
        if previous_indicator!=Some(indicator){
            let visible=melania_notify_core::visible_unread_count(unread.unwrap_or(0),quiet);
            badge.set_label(&if visible==0 {String::new()}else{visible.to_string()});
            badge.set_visible(visible>0);
            if std::env::var_os("MELANIA_SMOKE_NOTIFICATION_APPS").is_some(){
                eprintln!("MELANIA_NOTIFICATION_BADGE_VISIBLE={visible}");
            }
            button.set_tooltip_text(Some(if quiet {"Centro notifiche · Non disturbare attivo"}else if unread.is_none() {"Centro notifiche · servizio non disponibile"}else{"Centro notifiche"}));
            previous_indicator=Some(indicator);
        }
        glib::ControlFlow::Continue
    });
    notification_button.add_css_class("melania-system");
    let notify=notifications.clone();let sm=start.clone();let qs=quick.clone();
    notification_button.connect_clicked(move |_|{
        hide_start_surface(&sm);hide_popup_surface(&qs);
        if popup_is_open(&notify){hide_popup_surface(&notify);}else{present_popup_surface(&notify);}
    });
    trailing.append(&notification_button);
    // Real GTK signal regression reproducing the user's failure: open the
    // Wi-Fi/Bluetooth quick surface, then click the adjacent notifications
    // button. Smithay must keep the panel layer mapped and alive.
    if std::env::var_os("MELANIA_SMOKE_NOTIFICATION_SWITCH")
        .as_deref() == Some(std::ffi::OsStr::new("1")) {
        let q=quick.clone();
        let click=notification_button.clone();
        glib::timeout_add_local_once(Duration::from_millis(850),move || {
            present_popup_surface(&q);
            glib::timeout_add_local_once(Duration::from_millis(500),move || {
                click.emit_by_name::<()>("clicked",&[]);
                eprintln!("MELANIA_SMOKE_NOTIFICATION_CLICK_OK");
            });
        });
    }
    // Replace the accidental double-blue notification stripe with one
    // intentional hairline before the Windows 11-style vertical clock.
    let clock_separator=gtk::Separator::new(Orientation::Vertical);
    clock_separator.add_css_class("melania-clock-separator");
    trailing.append(&clock_separator);
    // Time above date, right-aligned, in the far-right taskbar control.
    let clock=Button::new();
    clock.add_css_class("melania-system");
    clock.add_css_class("melania-clock");
    // Never stretch the clock to fill the trailing cluster: use only its
    // natural two-line text width plus minimal horizontal hit-target padding.
    clock.set_hexpand(false);
    clock.set_halign(gtk::Align::Start);
    // GTK must not stretch or top-align the two-line clock within a tall bar.
    clock.set_valign(gtk::Align::Center);
    let clock_row=GtkBox::new(Orientation::Vertical,0);
    clock_row.add_css_class("melania-clock-row");
    // A shared width and fill alignment make both strings end at the exact
    // same x coordinate, as in the user's Windows clock reference.
    clock_row.set_size_request(84,-1);
    clock_row.set_halign(gtk::Align::End);
    clock_row.set_valign(gtk::Align::Center);
    clock_row.set_vexpand(false);
    let date_label=Label::new(None);
    date_label.add_css_class("melania-clock-date");
    date_label.set_halign(gtk::Align::Fill);
    date_label.set_hexpand(true);
    date_label.set_xalign(1.0);
    let time_label=Label::new(None);
    time_label.add_css_class("melania-clock-time");
    time_label.set_halign(gtk::Align::Fill);
    time_label.set_hexpand(true);
    time_label.set_xalign(1.0);
    clock_row.append(&time_label);
    clock_row.append(&date_label);
    clock.set_child(Some(&clock_row));
    let update=move || {
        let now=glib::DateTime::now_local().ok();
        let date=now.as_ref().and_then(|t|t.format("%d/%m/%Y").ok());
        let hour=now.as_ref().and_then(|t|t.format("%H:%M").ok());
        date_label.set_text(date.as_deref().unwrap_or("--/--/----"));
        time_label.set_text(hour.as_deref().unwrap_or("--:--"));
    };
    update();
    // The isolated lock proof compares exact scanout bytes across PAM.
    // Preserve the actual initial clock text, but avoid a wall-clock repaint
    // racing the screenshot. Distribution builds have no fixture feature.
    let freeze_clock=cfg!(feature="qemu-panel-clock-fixture") &&
        std::env::var("MELANIA_QEMU_PANEL_FREEZE_CLOCK").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if freeze_clock {
        println!("MELANIA_QEMU_PANEL_CLOCK_SNAPSHOT_PINNED=true");
    } else {
        glib::timeout_add_seconds_local(20,move ||{update();glib::ControlFlow::Continue});
    }
    let cal=calendar.clone();let qs=quick.clone();let sm=start.clone();let nt=notifications.clone();
    clock.connect_clicked(move |_|{
        hide_popup_surface(&qs);hide_start_surface(&sm);hide_popup_surface(&nt);
        if popup_is_open(&cal){hide_popup_surface(&cal);}else{present_popup_surface(&cal);}
    });
    trailing.append(&clock);
    w.set_child(Some(&bar));w
}
/// Local private datagram channel: the compositor alone owns the Super key,
/// while the panel alone owns the Start window's GTK state. A per-compositor
/// control-socket-derived name keeps nested sessions independent.
fn install_start_hotkey_listener(
    app: &Application,
    start: &ApplicationWindow,
    quick: &ApplicationWindow,
    notifications: &ApplicationWindow,
    calendar: &ApplicationWindow,
) {
    let Some(control)=std::env::var_os(SOCKET_ENV).filter(|v|!v.is_empty()) else { return; };
    let path=start_toggle_socket_path(&PathBuf::from(control));
    // Never follow a symlink or replace a live listener. The parent is the
    // user's private 0700 XDG_RUNTIME_DIR.
    if let Ok(meta)=fs::symlink_metadata(&path) {
        if !meta.file_type().is_socket() {
            eprintln!("Melania Start hotkey: unexpected socket path {:?}", path);
            return;
        }
        if UnixDatagram::unbound().is_ok_and(|sock|sock.connect(&path).is_ok()) {
            eprintln!("Melania Start hotkey: listener already running");
            return;
        }
        let _=fs::remove_file(&path);
    }
    let socket=match UnixDatagram::bind(&path) {
        Ok(socket)=>socket,
        Err(error)=>{eprintln!("Melania Start hotkey socket: {error}");return;},
    };
    if let Err(error)=fs::set_permissions(&path,fs::Permissions::from_mode(0o600)) {
        eprintln!("Melania Start hotkey permissions: {error}");
        let _=fs::remove_file(&path);
        return;
    }
    if let Err(error)=socket.set_nonblocking(true) {
        eprintln!("Melania Start hotkey nonblocking: {error}");
        let _=fs::remove_file(&path);
        return;
    }
    let cleanup_path=path.clone();
    app.connect_shutdown(move |_| { let _=fs::remove_file(&cleanup_path); });
    let open=start.clone();
    let quick=quick.clone();
    let notifications=notifications.clone();
    let calendar=calendar.clone();
    glib::timeout_add_local(Duration::from_millis(30),move || {
        let mut packet=[0u8;32];
        // Bounded work per UI tick even if a sender floods the local socket.
        for _ in 0..8 {
            match socket.recv(&mut packet) {
                Ok(n) if &packet[..n]==b"TOGGLE_START"=>{
                    hide_popup_surface(&notifications);
                    toggle_surface(&open,&quick);
                    if std::env::var("MELANIA_QEMU_GTK_START_FROM_SUPER").as_deref()
                        ==Ok("YES_DISPOSABLE_QEMU") {
                        // The QEMU-only keyboard injector must open the real
                        // GTK window through exactly this existing IPC path.
                        let visible=open.is_visible() &&
                            !open.has_css_class("melania-start-concealed");
                        eprintln!("MELANIA_QEMU_GTK_START_SUPER_IPC_OPEN={visible}");
                        if visible {
                            eprintln!("MELANIA_QEMU_GTK_START_OVERLAY_PRESENTED=true");
                        }
                    }
                    if std::env::var_os("MELANIA_SMOKE_OPEN_START").is_some() {
                        // Write the entire diagnostic marker in one syscall.
                        // This panel and the compositor share an Xvfb CI log;
                        // ordinary formatted output can interleave mid-line
                        // with the compositor's frequent wl_surface commits.
                        let is_open=open.is_visible() && !open.has_css_class("melania-start-concealed");
                        let marker=format!("MELANIA_START_IPC toggled open={is_open}\n");
                        let _=std::io::stderr().write_all(marker.as_bytes());
                    }
                }
                Ok(n) if &packet[..n]==b"CLOSE_START" => hide_start_surface(&open),
                Ok(n) if &packet[..n]==b"CLOSE_OVERLAYS" => {
                    let was_open=open.is_visible() && !open.has_css_class("melania-start-concealed") ||
                        [&quick,&notifications,&calendar].iter().any(|window|popup_is_open(window));
                    // Keep each already-realized layer role alive: only conceal.
                    hide_start_surface(&open);
                    hide_popup_surface(&quick);
                    hide_popup_surface(&notifications);
                    hide_popup_surface(&calendar);
                    if std::env::var_os("MELANIA_SMOKE_OUTSIDE_CLICK").as_deref() ==
                        Some(std::ffi::OsStr::new("1")) {
                        let still_open=open.is_visible() && !open.has_css_class("melania-start-concealed") ||
                            [&quick,&notifications,&calendar].iter().any(|window|popup_is_open(window));
                        eprintln!("MELANIA_OUTSIDE_CLICK_DISMISSED previously_open={was_open} now_open={still_open}");
                    }
                },
                Ok(_)=>{},
                Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>break,
                Err(error)=>{eprintln!("Melania Start hotkey receive: {error}");break;},
            }
        }
        glib::ControlFlow::Continue
    });
}

fn build(app:&Application){
    // Measure actual GTK construction costs to guide further startup work.
    // Measurements refer to activation, not total compositor boot time.
    let startup = Instant::now();
    eprintln!("MELANIA_PANEL_STAGE=theme_begin");
    setup_melania_icon_theme();
    let theme_ready = startup.elapsed();
    eprintln!("MELANIA_PANEL_STAGE=theme_end ms={}",theme_ready.as_millis());
    if !gtk4_layer_shell::is_supported() {
        eprintln!("Melania Panel requires Wayland with zwlr_layer_shell_v1 (try the nested compositor)");
        return;
    }
    let preferences = melania_config::load().unwrap_or_default();
    if let Some(gtk_settings) = gtk::Settings::default() {
        gtk_settings.set_property("gtk-enable-animations",
            preferences.animations && !preferences.reduce_motion);
        gtk_settings.set_property("gtk-application-prefer-dark-theme", preferences.dark_mode);
    }
    let css=gtk::CssProvider::new();css.load_from_data(include_str!("../assets/panel.css"));
    if let Some(display)=gdk::Display::default(){gtk::style_context_add_provider_for_display(&display,&css,gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);}
    eprintln!("MELANIA_PANEL_STAGE=start_begin");
    let start=start_window(app);
    let start_ready = startup.elapsed();
    eprintln!("MELANIA_PANEL_STAGE=start_end ms={}",start_ready.as_millis());
    eprintln!("MELANIA_PANEL_STAGE=notifications_begin");
    let notifications=notifications_window(app);
    let notifications_ready = startup.elapsed();
    eprintln!("MELANIA_PANEL_STAGE=notifications_end ms={}",notifications_ready.as_millis());
    eprintln!("MELANIA_PANEL_STAGE=quick_begin");
    let quick=quick_window(app,&notifications);
    let quick_ready = startup.elapsed();
    eprintln!("MELANIA_PANEL_STAGE=quick_end ms={}",quick_ready.as_millis());
    eprintln!("MELANIA_PANEL_STAGE=calendar_begin");
    let calendar=calendar_window(app);
    let calendar_ready = startup.elapsed();
    eprintln!("MELANIA_PANEL_STAGE=calendar_end ms={}",calendar_ready.as_millis());
    install_start_hotkey_listener(app,&start,&quick,&notifications,&calendar);
    // Do not present popup windows until the user clicks.
    eprintln!("MELANIA_PANEL_STAGE=taskbar_begin");
    let bar=taskbar(app,&start,&quick,&notifications,&calendar);
    let taskbar_ready = startup.elapsed();
    eprintln!("MELANIA_PANEL_STAGE=taskbar_end ms={}",taskbar_ready.as_millis());
    if let Some(content)=bar.child().and_then(|child|child.downcast::<GtkBox>().ok()) {
        panel_preferences::attach_live_preferences(
            &bar,&content,&start,&quick,&notifications,&calendar);
    }
    bar.present();
    eprintln!("MELANIA_PANEL_STAGE=taskbar_presented ms={}",startup.elapsed().as_millis());
    // Disposable QEMU-only second real GTK frame: modify the already-real
    // bar's GTK CSS after the first surface was committed. This deliberately
    // uses GTK rendering/Wayland wl_shm again, never synthesizes a pixel buffer.
    if std::env::var("MELANIA_QEMU_GTK_SECOND_FRAME").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU") {
        let bar_for_second_frame=bar.clone();
        glib::timeout_add_local_once(Duration::from_millis(4500),move || {
            let css=gtk::CssProvider::new();
            css.load_from_data(
                ".melania-bar.melania-qemu-second-frame { background: #346ba2; }"
            );
            if let Some(display)=gtk::gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,&css,gtk::STYLE_PROVIDER_PRIORITY_APPLICATION+1
                );
            }
            if let Some(content)=bar_for_second_frame.child() {
                content.add_css_class("melania-qemu-second-frame");
                content.queue_draw();
                eprintln!("MELANIA_QEMU_GTK_SECOND_REAL_FRAME_REQUESTED=true");
            }
        });
    }
    // Stage86 VM-only: show the actual existing Windows 7-style Start
    // ApplicationWindow after the previous two real GTK4/KMS presentations.
    // This is GTK's genuine layer-shell wl_shm overlay, not a mock bitmap.
    if std::env::var("MELANIA_QEMU_GTK_SHOW_START_AFTER_PAINT").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU") {
        let native_start=start.clone();
        glib::timeout_add_local_once(Duration::from_millis(8500),move || {
            native_start.present();
            eprintln!("MELANIA_QEMU_GTK_START_OVERLAY_PRESENTED=true");
        });
    }
    if std::env::var_os("MELANIA_PROFILE_START").is_some() {
        eprintln!(
            "MELANIA_PANEL_BOOT_MS theme={} start={} notifications={} quick={} calendar={} taskbar={} present={} total={}",
            theme_ready.as_millis(),
            (start_ready-theme_ready).as_millis(),
            (notifications_ready-start_ready).as_millis(),
            (quick_ready-notifications_ready).as_millis(),
            (calendar_ready-quick_ready).as_millis(),
            (taskbar_ready-calendar_ready).as_millis(),
            (startup.elapsed()-taskbar_ready).as_millis(),
            startup.elapsed().as_millis()
        );
    }
    // CI-only: show the *real* launcher in the nested compositor screenshot.
    // Never open Start automatically in a normal user session.
    if std::env::var_os("MELANIA_SMOKE_OPEN_START").as_deref() == Some(std::ffi::OsStr::new("1")) {
        start.present();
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
    let selected_theme=melania_config::resolved_icon_theme(&prefs);
    eprintln!("MELANIA_PANEL_ICON_THEME_SELECTED={selected_theme}");
    if let Some(settings)=gtk::Settings::default() {
        settings.set_property("gtk-icon-theme-name",selected_theme);
    }
    // GtkIconTheme::for_display() returns GTK4's managed display singleton.
    // Calling set_theme_name() on it emits a GTK-CRITICAL and is forbidden.
    // GtkSettings::gtk-icon-theme-name above updates that resolver correctly;
    // keep its runtime lookup below to verify that Fluent icons are present.
    if let Some(display)=gtk::gdk::Display::default() {
        let icons=gtk::IconTheme::for_display(&display);
        if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").as_deref() == Some(std::ffi::OsStr::new("1")) {
            let icon = icons.lookup_icon("melania-start", &[], 40, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
            let path = icon.file().and_then(|file| file.path()).expect("Luna A must resolve to theme file");
            assert_eq!(std::fs::read(&path).expect("theme SVG must be readable"), include_bytes!("../../branding/icons/approved/melania-start.svg").as_slice());
            eprintln!("MELANIA_APPROVED_START_LOOKUP=LunaA");
            // The actual Start-category lookups must not use duplicate gear art.
            let category_art=|name:&str| {
                let icon=icons.lookup_icon(name,&[],18,1,gtk::TextDirection::None,gtk::IconLookupFlags::empty());
                let path=icon.file().and_then(|file|file.path()).expect("category icon must resolve to theme file");
                std::fs::read(path).expect("category artwork readable")
            };
            let system_tools=category_art("applications-system");
            let preferences=category_art("preferences-system");
            assert_ne!(system_tools,preferences,"system tools and preferences must have distinct artwork");
            assert!(String::from_utf8_lossy(&system_tools).contains("#8EF0C8"),"system tools should show activity trace");
            eprintln!("MELANIA_APPROVED_START_CATEGORIES=distinct");
            let favorites=category_art("melania-start-favorites");
            assert_ne!(favorites,preferences,"favorites must not use a gear");
            assert_ne!(favorites,system_tools,"favorites must not use a monitor");
            assert!(String::from_utf8_lossy(&favorites).contains("#FFD45B"),"favorites should show the original gold star");
            eprintln!("MELANIA_APPROVED_START_FAVORITES=gold-star");
            // The desktop entries on the integration runner provide real
            // Firefox, Chrome, Edge, htop and CMake icons. Verify the actual
            // GIcon lookups used in Start and pins, rather than theme aliases.
            let apps=gio::AppInfo::all();
            let mut seen=std::collections::HashSet::new();
            for (name, prefix) in [("Firefox","firefox"),("Chrome","google chrome"),
                                   ("Edge","microsoft edge"),("Htop","htop"),("CMake","cmake")] {
                let app=apps.iter().find(|app| app.should_show() && app.name().to_ascii_lowercase().starts_with(prefix))
                    .unwrap_or_else(||panic!("real application missing in screenshot lane: {name}"));
                let app_icon=app.icon().expect("installed app has an icon");
                let paint=icons.lookup_by_gicon(&app_icon,48,1,gtk::TextDirection::None,gtk::IconLookupFlags::empty());
                let file=paint.file().and_then(|file|file.path()).expect("installed app icon resolves to a real file");
                assert!(!file.to_string_lossy().contains("Melania-Fluent"),"synthetic app icon shadows {name}: {file:?}");
                let bytes=std::fs::read(&file).expect("application icon is readable");
                assert!(!bytes.is_empty() && seen.insert(bytes),"application artwork is absent or identical: {name}");
                eprintln!("MELANIA_APPROVED_APP_ICON={name}");
            }
        }
        if std::env::var("MELANIA_QEMU_VERIFY_FLUENT_LOOKUP").as_deref()
            ==Ok("YES_DISPOSABLE_QEMU") {
            // This is a runtime GTK4 icon lookup, not a manifest/filename
            // check. A valid index.theme with missing artwork must fail CI.
            const REQUIRED:[&str;5]=[
                "melania",
                "org.melaniadesktop.Files",
                "org.melaniadesktop.Settings",
                "melania-tray-wifi",
                "network-wireless-signal-excellent-symbolic",
            ];
            let missing:Vec<_>=REQUIRED.into_iter()
                .filter(|name|!icons.has_icon(name)).collect();
            if selected_theme!="Melania-Fluent-Light" || !missing.is_empty() {
                eprintln!("MELANIA_QEMU_GTK_FLUENT_ICON_LOOKUPS_PASS=false theme={selected_theme} missing={missing:?}");
                std::process::exit(53);
            }
            eprintln!("MELANIA_QEMU_GTK_FLUENT_ICON_LOOKUPS_PASS=true");
        }
    } else if std::env::var("MELANIA_QEMU_VERIFY_FLUENT_LOOKUP").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU") {
        eprintln!("MELANIA_QEMU_GTK_FLUENT_ICON_LOOKUPS_PASS=false display_missing");
        std::process::exit(54);
    }
}

fn main()->glib::ExitCode {
    if std::env::args().nth(1).as_deref()==Some("--screenshot"){return screenshot::run();}
    let app=Application::builder().application_id(APP_ID).build();
    app.connect_activate(build);app.run()
}
