//! Melania desktop layer (Wayland / GTK 4, independent of the old X11 UX demo).
//! Runs *under* normal windows through zwlr_layer_shell_v1.
//! Drops always COPY: do not delete a source based on a Wayland DnD success signal.
use gtk::{self, gdk, gio, prelude::*};
use gtk::{Align, Application, ApplicationWindow, Box as GtkBox, Button, FlowBox, Image, Label, Orientation, Overlay, Picture};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use std::{cell::{Cell,RefCell}, path::{Path, PathBuf}, process::Command, rc::Rc, time::Duration};
use melania_desktop_core::{Selection, list_desktop, create_unique_folder};

mod output_wallpapers;
mod output_activity;

const APP_ID: &str = "org.melaniadesktop.Desktop";
const WALLPAPER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/wallpaper.png");

/// User-defined wallpaper takes effect only in Melania. The CI/one-shot
/// MELANIA_WALLPAPER override retains precedence for isolated screenshots.
fn wallpaper_path(prefs:&melania_config::Preferences)->PathBuf {
    std::env::var_os("MELANIA_WALLPAPER")
        .map(PathBuf::from).filter(|path|path.is_file())
        .or_else(||{
            if prefs.desktop_wallpaper.is_empty(){None}
            else {
                let path=PathBuf::from(&prefs.desktop_wallpaper);
                path.is_file().then_some(path)
            }
        })
        // Portable preview bundles do not contain the original Cargo
        // checkout. Preserve the user's custom wallpaper precedence while
        // allowing the default image to resolve from the extracted archive.
        .or_else(|| {
            std::env::var_os("MELANIA_BUNDLE_DATA_DIR")
                .map(PathBuf::from)
                .map(|dir| dir.join("wallpaper.png"))
                .filter(|path| path.is_file())
        })
        .or_else(|| {
            std::env::var_os("MELANIA_ROOT").map(PathBuf::from)
                .filter(|root|root.is_absolute())
                .map(|root|root.join("melania-desktop-surface/assets/wallpaper.png"))
                .filter(|path|path.is_file())
        })
        .unwrap_or_else(||PathBuf::from(WALLPAPER))
}
fn wallpaper_fit(value:&str)->gtk::ContentFit {
    match value {
        "contain"=>gtk::ContentFit::Contain,
        "fill"=>gtk::ContentFit::Fill,
        _=>gtk::ContentFit::Cover,
    }
}

fn desktop_directory() -> PathBuf {
    if let Ok(output) = Command::new("xdg-user-dir").arg("DESKTOP").output() {
        if output.status.success() {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !value.is_empty() {
                let path = PathBuf::from(value);
                if path.is_dir() { return path; }
            }
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let local = home.join("Scrivania");
    if local.is_dir() { local } else { home.join("Desktop") }
}

fn icon_name(path: &Path) -> &'static str {
    if path.is_dir() {
        let folder = path.file_name().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        return match folder.as_str() {
            "archivio"|"archive"|"archives" => "folder-archive",
            "desktop"|"scrivania" => "folder-desktop",
            "documenti"|"documents" => "folder-documents",
            "immagini"|"pictures"|"images" => "folder-pictures",
            "musica"|"music" => "folder-music",
            "video"|"videos" => "folder-videos",
            "scaricati"|"download"|"downloads" => "folder-download",
            "progetti"|"projects" => "folder-projects",
            _ => "folder",
        };
    } else {
        match path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
            "png"|"jpg"|"jpeg"|"webp"|"svg"|"gif" => "image-x-generic",
            "pdf" => "application-pdf",
            "mp3"|"ogg"|"wav"|"flac" => "audio-x-generic",
            "mp4"|"webm"|"mkv" => "video-x-generic",
            "zip"|"7z"|"tar" => "package-x-generic",
            _ => "text-x-generic",
        }
    }
}

type IconRegistry = Rc<RefCell<Vec<(PathBuf, Button)>>>;
type DesktopSelection = Rc<RefCell<Selection>>;

/// Reserve the unchanged grid cell on a non-interactive layout widget.
/// Only the natural button (image + caption + small padding) receives
/// hover, clicks, focus and drag/drop feedback.
fn desktop_icon_row(button: &Button) -> gtk::FlowBoxChild {
    let slot = GtkBox::new(Orientation::Vertical, 0);
    slot.add_css_class("melania-desktop-icon-slot");
    slot.set_focusable(false);
    button.set_halign(Align::Center);
    button.set_valign(Align::Start);
    button.set_focusable(true);
    slot.append(button);
    let row = gtk::FlowBoxChild::new();
    row.set_focusable(false);
    row.set_child(Some(&slot));
    row
}

fn desktop_row_icon(row: &gtk::FlowBoxChild) -> Option<Button> {
    row.child().and_downcast::<GtkBox>()
        .and_then(|slot| slot.first_child()).and_downcast::<Button>()
}

fn icon_button(path: PathBuf, status: &Label, selection: &DesktopSelection, registry: &IconRegistry) -> Button {
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let button = Button::new();
    button.add_css_class("melania-desktop-icon");
    button.set_tooltip_text(Some(&path.display().to_string()));
    let content = GtkBox::new(Orientation::Vertical, 5);
    content.set_halign(Align::Center);
    let icon = Image::from_icon_name(icon_name(&path));
    icon.set_pixel_size(46);
    content.append(&icon);
    let text = Label::new(Some(&name));
    text.set_max_width_chars(12);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_wrap(true);
    text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    text.set_lines(2);
    text.set_justify(gtk::Justification::Center);
    text.add_css_class("melania-desktop-caption");
    content.append(&text);
    button.set_child(Some(&content));

    // A single click selects. CTRL-click toggles a selection, and only a
    // double-click opens a file: no accidental program launch while dragging.
    let click = gtk::GestureClick::new();
    click.set_button(1);
    let open_path = path.clone();
    let selected = selection.clone();
    let icons = registry.clone();
    let feedback = status.clone();
    click.connect_pressed(move |gesture, count, _, _| {
        let additive = gesture.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
        selected.borrow_mut().select(open_path.clone(), additive);
        let snapshot = selected.borrow();
        for (path, icon) in icons.borrow().iter() {
            if snapshot.is_selected(path) { icon.add_css_class("melania-icon-selected"); }
            else { icon.remove_css_class("melania-icon-selected"); }
        }
        if count == 2 {
            if let Err(error) = Command::new("xdg-open").arg(&open_path).spawn() {
                feedback.set_text(&format!("Impossibile aprire: {error}"));
            }
        }
    });
    button.add_controller(click);

    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::COPY);
    let dragged = path.clone();
    let selection_for_drag = selection.clone();
    source.connect_prepare(move |_, _, _| {
        let selection = selection_for_drag.borrow();
        // Dragging a selected icon transfers the whole selection, as long as
        // the selection is bounded. Dragging an unselected icon transfers only it.
        let paths = if selection.is_selected(&dragged) {
            selection.paths().take(256).cloned().collect::<Vec<_>>()
        } else { vec![dragged.clone()] };
        let files = paths.iter().map(gio::File::for_path).collect::<Vec<_>>();
        let list = gdk::FileList::from_array(&files);
        Some(gdk::ContentProvider::for_value(&list.to_value()))
    });
    button.add_controller(source);

    // The folder icon itself is a valid drop destination, just like in a
    // classic desktop. All drops are COPY-only until MOVE is verified.
    if path.is_dir() {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let highlight = button.clone();
        target.connect_enter(move |_, _, _| {
            highlight.add_css_class("melania-folder-drop-ready");
            gdk::DragAction::COPY
        });
        let highlight = button.clone();
        target.connect_leave(move |_| highlight.remove_css_class("melania-folder-drop-ready"));
        let folder = path.clone();
        let feedback = status.clone();
        target.connect_drop(move |_, value, _, _| {
            let Ok(list) = value.get::<gdk::FileList>() else { return false; };
            let mut sources = Vec::new();
            for file in list.files() {
                let Some(local) = file.path() else {
                    feedback.set_text("File remoti: utilizza Melania Files.");
                    return false;
                };
                sources.push(local);
            }
            match melania_transfer::copy_sources(&sources, &folder) {
                Ok(created) if !created.is_empty() => {
                    feedback.set_text(&format!("Copiati {} elementi in {}", created.len(),folder.display()));
                    true
                }
                Ok(_) => false,
                Err(error) => { feedback.set_text(&format!("Copia annullata: {error}")); false }
            }
        });
        button.add_controller(target);
    }
    button
}

/// A system shortcut, not a .desktop file written into the user's directory.
fn trash_button(status: &Label) -> Button {
    let button = Button::new();
    button.add_css_class("melania-desktop-icon");
    button.add_css_class("melania-desktop-trash");
    button.set_tooltip_text(Some("Apri il Cestino di Melania Files"));
    let content = GtkBox::new(Orientation::Vertical, 5);
    content.set_halign(Align::Center);
    let icon = Image::from_icon_name("user-trash");
    icon.set_pixel_size(46);
    content.append(&icon);
    let label = Label::new(Some("Cestino"));
    label.add_css_class("melania-desktop-caption");
    content.append(&label);
    button.set_child(Some(&content));
    let launch = {
        let feedback = status.clone();
        move || {
            if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").is_some() {
                eprintln!("MELANIA_DESKTOP_TRASH_OPEN_REQUEST");
            }
            if let Err(error) = Command::new("melania-files").arg("trash:///").spawn() {
                feedback.set_text(&format!("Impossibile aprire il Cestino: {error}"));
            }
        }
    };
    let click = gtk::GestureClick::new();
    click.set_button(1);
    // Observe the double click before GtkButton's internal click gesture.
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let open = launch.clone();
    click.connect_pressed(move |gesture, count, _, _| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if count == 2 { open(); }
    });
    button.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, _| {
        if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space) {
            launch();
            gtk::glib::Propagation::Stop
        } else { gtk::glib::Propagation::Proceed }
    });
    button.add_controller(keys);
    // Refresh empty/full artwork asynchronously; an unavailable GIO trash
    // backend must never delay the desktop or trigger a permanent deletion.
    let weak = icon.downgrade();
    let pending = Rc::new(Cell::new(false));
    let update = move || {
        let Some(icon) = weak.upgrade() else { return gtk::glib::ControlFlow::Break; };
        if !pending.replace(true) {
            let pending = pending.clone();
            gio::File::for_uri("trash:///").query_info_async(
                "trash::item-count", gio::FileQueryInfoFlags::NONE,
                gtk::glib::Priority::DEFAULT, None::<&gio::Cancellable>,
                move |result| {
                    pending.set(false);
                    if let Ok(info) = result {
                        icon.set_icon_name(Some(if info.attribute_uint32("trash::item-count") > 0 {
                            "user-trash-full"
                        } else { "user-trash" }));
                    }
                });
        }
        gtk::glib::ControlFlow::Continue
    };
    update();
    gtk::glib::timeout_add_local(Duration::from_secs(5), update);
    button
}

/// Clear only filesystem rows. The pinned system shortcut is neither sorted
/// with normal files nor included in their drag-and-drop selection.
fn clear_file_icons(grid: &FlowBox) {
    let mut child = grid.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(row) = widget.downcast::<gtk::FlowBoxChild>() {
            let icon = desktop_row_icon(&row);
            if icon.as_ref().is_some_and(|item| item.has_css_class("melania-desktop-trash")) {
                continue;
            }
            // Sorting reuses the actual Button instances from IconRegistry.
            // Unparent them explicitly before removing the layout slot.
            if let Some((slot, icon)) = row.child().and_downcast::<GtkBox>().zip(icon) {
                slot.remove(&icon);
            }
            row.set_child(None::<&gtk::Widget>);
            grid.remove(&row);
        }
    }
}

fn reload_icons(grid: &FlowBox, directory: &Path, status: &Label,
                selection: &DesktopSelection, registry: &IconRegistry) {
    clear_file_icons(grid);
    registry.borrow_mut().clear();
    selection.borrow_mut().retain_existing();
    let items = match list_desktop(directory, 73, false) {
        Ok(items) => items,
        Err(_) => {
            status.set_text("Cartella Scrivania assente: configurala nelle impostazioni XDG.");
            return;
        }
    };
    for item in items.iter().take(72) {
        let button = icon_button(item.path.clone(), status, selection, registry);
        if selection.borrow().is_selected(&item.path) {button.add_css_class("melania-icon-selected");}
        registry.borrow_mut().push((item.path.clone(),button.clone()));
        grid.insert(&desktop_icon_row(&button), -1);
    }
    if items.len() > 72 { status.set_text("Altri elementi disponibili in Melania Files."); }
    if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").is_some() {
        let first = grid.first_child().and_downcast::<gtk::FlowBoxChild>()
            .and_then(|row|desktop_row_icon(&row)).is_some_and(|item|item.has_css_class("melania-desktop-trash"));
        eprintln!("MELANIA_DESKTOP_TRASH first={first} files={}", registry.borrow().len());
    }
}

fn context_row(title:&str, icon:&str, submenu:bool)->Button {
    let button=Button::new();
    button.add_css_class("melania-context-row");
    let row=GtkBox::new(Orientation::Horizontal,10);
    let glyph=Image::from_icon_name(icon);glyph.set_pixel_size(18);row.append(&glyph);
    let label=Label::new(Some(title));label.set_xalign(0.0);label.set_hexpand(true);
    row.append(&label);
    if submenu {
        let arrow=Image::from_icon_name("go-next-symbolic");arrow.set_pixel_size(14);row.append(&arrow);
    }
    button.set_child(Some(&row));
    button
}
fn context_page(stack:&gtk::Stack, name:&str, title:&str, content:&GtkBox) {
    let page=GtkBox::new(Orientation::Vertical,2);
    let back=context_row(title,"go-previous-symbolic",false);
    back.add_css_class("melania-context-back");
    let target=stack.clone();back.connect_clicked(move |_|target.set_visible_child_name("main"));
    page.append(&back);page.append(&gtk::Separator::new(Orientation::Horizontal));page.append(content);
    stack.add_named(&page,Some(name));
}
fn build(app: &Application) {
    melania_config::gtk_font::apply_default("Desktop");
    setup_melania_icon_theme();
    if !gtk4_layer_shell::is_supported() {
        eprintln!("Melania Desktop requires zwlr_layer_shell_v1; use a Wayland compositor supporting it.");
        return;
    }
    let css = gtk::CssProvider::new();
    css.load_from_data(include_str!("../assets/desktop.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let window = ApplicationWindow::builder()
        .application(app).title("Melania Desktop")
        .decorated(false).default_width(1280).default_height(720).build();
    window.init_layer_shell();
    window.set_namespace(Some("melania-desktop"));
    window.set_layer(Layer::Background);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(0);
    let overlay = Overlay::new();
    overlay.add_css_class("melania-desktop-root");
    let initial_prefs=melania_config::load().unwrap_or_default();
    let image_path=wallpaper_path(&initial_prefs);
    let wallpaper=Picture::for_filename(&image_path);
    wallpaper.set_content_fit(wallpaper_fit(&initial_prefs.desktop_wallpaper_fit));
    wallpaper.set_can_shrink(true);
    // GtkPicture is presentation-only; the full desktop overlay must receive input.
    wallpaper.set_can_target(false);
    overlay.set_can_target(true);
    overlay.set_child(Some(&wallpaper));
    let layer = GtkBox::new(Orientation::Vertical, 12);
    layer.set_halign(Align::Start);
    layer.set_valign(Align::Fill);
    layer.set_margin_start(18);
    layer.set_margin_top(20);
    layer.set_margin_bottom(64);
    layer.set_visible(initial_prefs.desktop_show_icons);
    let grid = FlowBox::new();
    grid.set_orientation(Orientation::Vertical);
    grid.set_max_children_per_line(9);
    grid.set_min_children_per_line(1);
    grid.set_selection_mode(gtk::SelectionMode::None);
    grid.set_row_spacing(11);
    grid.set_column_spacing(11);
    grid.add_css_class("melania-icon-grid");
    layer.append(&grid);
    overlay.add_overlay(&layer);
    let message = Label::new(None);
    message.add_css_class("melania-desktop-message");
    message.set_halign(Align::Center);
    message.set_valign(Align::End);
    message.set_margin_bottom(70);
    overlay.add_overlay(&message);
    // The only built-in desktop shortcut occupies the first grid cell.
    let trash_row=desktop_icon_row(&trash_button(&message));
    trash_row.set_visible(initial_prefs.desktop_show_trash);
    grid.insert(&trash_row, 0);
    // Real live reload: Settings writes the shared per-user XDG file, and
    // this desktop changes only its own layer (never the host wallpaper).
    // Retain all GTK updates on the main thread.
    let current_prefs=Rc::new(RefCell::new(initial_prefs));
    let live_prefs=current_prefs.clone();
    let live_picture=wallpaper.clone();
    let live_icons=layer.clone();
    let live_trash=trash_row.clone();
    gtk::glib::timeout_add_local(Duration::from_millis(700),move ||{
        if let Ok(next)=melania_config::load() {
            let mut prior=live_prefs.borrow_mut();
            if !output_wallpapers::supported() && prior.desktop_wallpaper!=next.desktop_wallpaper {
                let selected=gio::File::for_path(wallpaper_path(&next));
                live_picture.set_file(Some(&selected));
            }
            if !output_wallpapers::supported() && prior.desktop_wallpaper_fit!=next.desktop_wallpaper_fit {
                live_picture.set_content_fit(wallpaper_fit(&next.desktop_wallpaper_fit));
            }
            if prior.desktop_show_icons!=next.desktop_show_icons {
                live_icons.set_visible(next.desktop_show_icons);
            }
            if prior.desktop_show_trash!=next.desktop_show_trash {
                live_trash.set_visible(next.desktop_show_trash);
                if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").is_some() {
                    eprintln!("MELANIA_DESKTOP_TRASH_VISIBLE={}",live_trash.is_visible());
                }
            }
            *prior=next;
        }
        gtk::glib::ControlFlow::Continue
    });
    let directory = desktop_directory();
    let selected: DesktopSelection = Rc::new(RefCell::new(Selection::default()));
    let icon_registry: IconRegistry = Rc::new(RefCell::new(Vec::new()));
    // Paint the wallpaper before scanning the Desktop folder. This avoids
    // delaying the first visible frame on software-rendered virtual machines.
    let initial_grid=grid.clone();
    let initial_directory=directory.clone();
    let initial_message=message.clone();
    let initial_selection=selected.clone();
    let initial_registry=icon_registry.clone();
    gtk::glib::timeout_add_local_once(Duration::from_millis(120),move || {
        reload_icons(&initial_grid,&initial_directory,&initial_message,
            &initial_selection,&initial_registry);
    });
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let grid_after_drop = grid.clone();
    let dir_after_drop = directory.clone();
    let message_after_drop = message.clone();
    let selected_after_drop = selected.clone();
    let icons_after_drop = icon_registry.clone();
    drop.connect_drop(move |_, value, _, _| {
        let Ok(list) = value.get::<gdk::FileList>() else { return false; };
        let mut sources = Vec::new();
        for item in list.files() {
            let Some(local_path) = item.path() else {
                message_after_drop.set_text("Posizioni remote: usa Melania Files.");
                return false;
            };
            sources.push(local_path);
        }
        match melania_transfer::copy_sources(&sources, &dir_after_drop) {
            Ok(created) if !created.is_empty() => {
                reload_icons(&grid_after_drop, &dir_after_drop, &message_after_drop, &selected_after_drop, &icons_after_drop);
                message_after_drop.set_text(&format!("Copiati {} elementi sulla Scrivania", created.len()));
                true
            }
            Ok(_) => false,
            Err(error) => { message_after_drop.set_text(&format!("Copia annullata: {error}")); false }
        }
    });
    overlay.add_controller(drop);
    // Classic desktop context menu: real file operations, never simulated.
    // It belongs to the background and does not replace application menus.
    // An in-surface menu needs no xdg_popup grab from a background layer.
    // Keep it above the wallpaper and icons but inside the desktop bounds.
    let context = GtkBox::new(Orientation::Vertical, 0);
    context.set_halign(Align::Start);
    context.set_valign(Align::Start);
    context.set_visible(false);
    overlay.add_overlay(&context);
    context.add_css_class("melania-desktop-context");
    let context_stack=gtk::Stack::new();
    context_stack.set_vhomogeneous(false);context_stack.set_hhomogeneous(true);
    context_stack.set_transition_type(gtk::StackTransitionType::None);
    let context_items = GtkBox::new(Orientation::Vertical, 2);
    context_stack.add_named(&context_items,Some("main"));
    context_items.set_margin_start(8);
    context_items.set_margin_end(8);
    context_items.set_margin_top(8);
    context_items.set_margin_bottom(8);

    let create = context_row("Nuova cartella","folder-new-symbolic",false);
    let create_dir = directory.clone();
    let create_grid = grid.clone();
    let create_message = message.clone();
    let create_selected = selected.clone();
    let create_registry = icon_registry.clone();
    let create_context = context.clone();
    create.connect_clicked(move |_| {
        create_context.set_visible(false);
        match create_unique_folder(&create_dir) {
            Ok(path) => {
                reload_icons(&create_grid, &create_dir, &create_message, &create_selected, &create_registry);
                create_message.set_text(&format!("Creata {}",path.display()));
            }
            Err(error) => create_message.set_text(&format!("Nuova cartella: {error}")),
        }
    });
    let new_menu=context_row("Nuovo","document-new-symbolic",true);
    let new_items=GtkBox::new(Orientation::Vertical,2);
    new_items.append(&create);
    let new_file=context_row("Documento di testo","document-new-symbolic",false);
    let new_dir=directory.clone();
    let new_status=message.clone();
    let new_context=context.clone();
    let new_grid=grid.clone();
    let new_selection=selected.clone();
    let new_registry=icon_registry.clone();
    new_file.connect_clicked(move |_|{
        new_context.set_visible(false);
        for n in 1..=1000 {
            let name=if n==1{"Nuovo documento di testo.txt".to_owned()}else{format!("Nuovo documento di testo ({n}).txt")};
            match std::fs::OpenOptions::new().write(true).create_new(true).open(new_dir.join(name)){
                Ok(_)=>{reload_icons(&new_grid,&new_dir,&new_status,&new_selection,&new_registry);return;},
                Err(error) if error.kind()==std::io::ErrorKind::AlreadyExists=>continue,
                Err(error)=>{new_status.set_text(&format!("Nuovo documento: {error}"));return;}
            }
        }
        new_status.set_text("Troppi documenti con lo stesso nome.");
    });
    new_items.append(&new_file);
    context_page(&context_stack,"new","Nuovo",&new_items);
    let page=context_stack.clone();new_menu.connect_clicked(move |_|page.set_visible_child_name("new"));

    let refresh = context_row("Aggiorna desktop","view-refresh-symbolic",false);
    let refresh_dir = directory.clone();
    let refresh_grid = grid.clone();
    let refresh_message = message.clone();
    let refresh_selected = selected.clone();
    let refresh_registry = icon_registry.clone();
    let refresh_context = context.clone();
    refresh.connect_clicked(move |_| {
        refresh_context.set_visible(false);
        reload_icons(&refresh_grid, &refresh_dir, &refresh_message, &refresh_selected, &refresh_registry);
    });
    let view=context_row("Visualizza","view-grid-symbolic",true);
    let view_items=GtkBox::new(Orientation::Vertical,2);
    let show_icons=gtk::CheckButton::with_label("Mostra icone del desktop");
    show_icons.set_active(layer.is_visible());
    let icon_layer=layer.clone();
    let view_status=message.clone();
    show_icons.connect_toggled(move |check|{
        if let Ok(mut prefs)=melania_config::load(){
            prefs.desktop_show_icons=check.is_active();
            match melania_config::save(&prefs){
                Ok(_)=>icon_layer.set_visible(check.is_active()),
                Err(error)=>view_status.set_text(&format!("Visualizza: {error}")),
            }
        }
    });
    view_items.append(&show_icons);
    let show_trash=gtk::CheckButton::with_label("Mostra il Cestino");
    show_trash.set_active(current_prefs.borrow().desktop_show_trash);
    let trash_status=message.clone();
    show_trash.connect_toggled(move |check|{
        if let Ok(mut prefs)=melania_config::load(){
            if prefs.desktop_show_trash==check.is_active(){return;}
            prefs.desktop_show_trash=check.is_active();
            if let Err(error)=melania_config::save(&prefs){
                trash_status.set_text(&format!("Cestino: {error}"));
            }
        }
    });
    view_items.append(&show_trash);
    context_page(&context_stack,"view","Visualizza",&view_items);
    let page=context_stack.clone();view.connect_clicked(move |_|page.set_visible_child_name("view"));
    context_items.append(&view);
    let sort=context_row("Ordina per","view-sort-ascending-symbolic",true);
    let sort_items=GtkBox::new(Orientation::Vertical,2);
    for (name,kind) in [("Nome",0),("Dimensione",1),("Tipo",2),("Data modifica",3)]{
        let button=context_row(name,"view-sort-ascending-symbolic",false);
        let sort_grid=grid.clone();
        let sort_registry=icon_registry.clone();
        let sort_context=context.clone();
        button.connect_clicked(move |_|{
            let mut rows=sort_registry.borrow_mut();
            rows.sort_by(|(a,_),(b,_)|{
                let am=std::fs::symlink_metadata(a).ok();
                let bm=std::fs::symlink_metadata(b).ok();
                let order=match kind{
                    1=>am.as_ref().map(|m|m.len()).cmp(&bm.as_ref().map(|m|m.len())),
                    2=>a.extension().cmp(&b.extension()),
                    3=>am.as_ref().and_then(|m|m.modified().ok()).cmp(&bm.as_ref().and_then(|m|m.modified().ok())),
                    _=>a.file_name().cmp(&b.file_name()),
                };
                order.then_with(||a.cmp(b))
            });
            clear_file_icons(&sort_grid);
            for (_,icon) in rows.iter(){sort_grid.insert(&desktop_icon_row(icon),-1);}
            sort_context.set_visible(false);
        });
        sort_items.append(&button);
    }
    context_page(&context_stack,"sort","Ordina per",&sort_items);
    let page=context_stack.clone();sort.connect_clicked(move |_|page.set_visible_child_name("sort"));
    context_items.append(&sort);
    context_items.append(&refresh);
    context_items.append(&gtk::Separator::new(Orientation::Horizontal));
    let paste=context_row("Incolla","edit-paste-symbolic",false);
    let paste_context=context.clone();
    let paste_dir=directory.clone();
    let paste_status=message.clone();
    paste.connect_clicked(move |_|{
        paste_context.set_visible(false);
        let Some(display)=gdk::Display::default() else{return;};
        let target=paste_dir.clone();
        let feedback=paste_status.clone();
        display.clipboard().read_value_async(
            gdk::FileList::static_type(),gtk::glib::Priority::DEFAULT,None::<&gio::Cancellable>,
            move |result|{
                let Some(list)=result.ok().and_then(|v|v.get::<gdk::FileList>().ok()) else{
                    feedback.set_text("Gli appunti non contengono file compatibili.");return;
                };
                let sources=list.files().iter().filter_map(|file|file.path()).collect::<Vec<_>>();
                if sources.is_empty(){feedback.set_text("Nessun file locale negli appunti.");return;}
                let (send,recv)=std::sync::mpsc::channel();
                std::thread::spawn(move ||{let _=send.send(melania_transfer::copy_sources(&sources,&target));});
                gtk::glib::timeout_add_local(Duration::from_millis(100),move ||{
                    match recv.try_recv(){
                        Ok(Ok(files))=>feedback.set_text(&format!("Copiati {} elementi sulla Scrivania",files.len())),
                        Ok(Err(error))=>feedback.set_text(&format!("Incolla: {error}")),
                        Err(std::sync::mpsc::TryRecvError::Empty)=>return gtk::glib::ControlFlow::Continue,
                        Err(_)=>feedback.set_text("Copia interrotta."),
                    }
                    gtk::glib::ControlFlow::Break
                });
            });
    });
    context_items.append(&paste);
    context_items.append(&gtk::Separator::new(Orientation::Horizontal));
    context_items.append(&new_menu);
    let files = context_row("Apri Melania Files","system-file-manager-symbolic",false);
    let files_dir=directory.clone();
    let files_context=context.clone();
    files.connect_clicked(move |_| {files_context.set_visible(false);let _=Command::new("melania-files").arg(&files_dir).spawn();});
    context_items.append(&files);
    context_items.append(&gtk::Separator::new(Orientation::Horizontal));
    for (name,page,icon) in [("Impostazioni schermo","display","video-display-symbolic"),("Personalizza","appearance","preferences-desktop-wallpaper-symbolic"),("Impostazioni desktop","desktop","preferences-system-symbolic")]{
        let button=context_row(name,icon,false);
        let close=context.clone();
        button.connect_clicked(move |_|{close.set_visible(false);let _=Command::new("melania-settings").arg(page).spawn();});
        context_items.append(&button);
    }
    context_stack.set_visible_child_name("main");
    context.append(&context_stack);
    let menu_click = gtk::GestureClick::new();
    menu_click.set_button(3);
    menu_click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let menu=context.clone();
    let menu_desktop=overlay.clone();
    menu_click.connect_pressed(move |gesture, _, x, y| {
        let control=std::env::var_os("MELANIA_CONTROL_SOCKET").map(PathBuf::from);
        if let Some(path)=control.filter(|p|p.is_absolute()){
            if let Ok(socket)=std::os::unix::net::UnixDatagram::unbound(){
                let _=socket.set_nonblocking(true);
                let _=socket.send_to(b"CLOSE_OVERLAYS",path.with_extension("start.sock"));
            }
        }
        show_icons.set_active(layer.is_visible());
        let theme=melania_config::load().unwrap_or_default();
        show_trash.set_active(theme.desktop_show_trash);
        // Right-clicking the Trash itself goes straight to the visibility
        // controls; hiding the shortcut never touches the GIO trash contents.
        let mut hit=menu_desktop.pick(x,y,gtk::PickFlags::DEFAULT);
        let mut on_trash=false;
        while let Some(widget)=hit {
            if widget.has_css_class("melania-desktop-trash"){on_trash=true;break;}
            hit=widget.parent();
        }
        context_stack.set_visible_child_name(if on_trash {"view"} else {"main"});
        if theme.appearance_theme()=="light"{menu.add_css_class("melania-context-light");}else{menu.remove_css_class("melania-context-light");}
        menu.set_margin_start((x as i32).clamp(0,(menu_desktop.width()-290).max(0)));
        menu.set_margin_top((y as i32).clamp(0,(menu_desktop.height()-415).max(0)));
        menu.set_visible(true);
        gesture.set_state(gtk::EventSequenceState::Claimed);
        eprintln!("MELANIA_DESKTOP_CONTEXT_OPEN=true");
    });
    overlay.add_controller(menu_click);

    // The background is a layer-shell surface, not labwc's root window.
    // Send an explicit close (never toggle) on an empty desktop click.
    // A click on a file icon or context-menu button keeps its normal action.
    let desktop_click=gtk::GestureClick::new();
    desktop_click.set_button(1);
    desktop_click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let background=overlay.clone();
    let minimizing=Rc::new(Cell::new(false));
    let close_context=context.clone();
    desktop_click.connect_pressed(move |_,count,x,y|{
        if count!=1 {return;}
        eprintln!("MELANIA_DESKTOP_PRIMARY_PRESS x={x:.0} y={y:.0}");
        let mut widget=background.pick(x,y,gtk::PickFlags::DEFAULT)
            .unwrap_or_else(||background.clone().upcast::<gtk::Widget>());
        loop {
            if widget==close_context.clone().upcast::<gtk::Widget>() || widget.has_css_class("melania-desktop-icon") ||
                widget.is::<gtk::Button>() || widget.is::<gtk::Popover>() {return;}
            if widget==background.clone().upcast::<gtk::Widget>() {break;}
            let Some(parent)=widget.parent() else {return;};
            widget=parent;
        }
        close_context.set_visible(false);
        let Some(control)=std::env::var_os("MELANIA_CONTROL_SOCKET").filter(|p|!p.is_empty()) else {return;};
        let control=PathBuf::from(control);
        if !control.is_absolute() {return;}
        let panel=control.with_extension("start.sock");
        if let Ok(socket)=std::os::unix::net::UnixDatagram::unbound(){
            let _=socket.set_nonblocking(true);
            if let Err(error)=socket.send_to(b"CLOSE_OVERLAYS",&panel){
                eprintln!("Melania desktop dismissal: {error}");
            }
        }
        // Only labwc uses this foreign-toplevel command. It affects normal
        // windows in this Wayland session, never Xfce or the host X display.
        if std::env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()!=Ok("labwc")
            || minimizing.replace(true) {return;}
        let (sender,receiver)=std::sync::mpsc::channel();
        std::thread::spawn(move ||{
            let result=Command::new("timeout")
                .args(["2s","wlrctl","toplevel","minimize","state:unminimized"])
                .output();
            let _=sender.send(result);
        });
        let busy=minimizing.clone();
        gtk::glib::timeout_add_local(Duration::from_millis(50),move ||{
            match receiver.try_recv(){
                Ok(Ok(output))=>{
                    if !output.status.success(){
                        eprintln!("Melania desktop minimize: {}",String::from_utf8_lossy(&output.stderr));
                    }
                }
                Ok(Err(error))=>eprintln!("Melania desktop minimize: {error}"),
                Err(std::sync::mpsc::TryRecvError::Empty)=>return gtk::glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{},
            }
            busy.set(false);
            gtk::glib::ControlFlow::Break
        });
    });
    overlay.add_controller(desktop_click);

    // Live desktop: changes made by other applications appear without restart.
    let file = gio::File::for_path(&directory);
    if let Ok(monitor) = file.monitor_directory(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) {
        let updated = grid.clone();
        let status = message.clone();
        let base = directory.clone();
        let selected_for_monitor = selected.clone();
        let icons_for_monitor = icon_registry.clone();
        // Burst of file system events: rebuild the icon grid only once.
        let refresh_pending=Rc::new(Cell::new(false));
        monitor.connect_changed(move |_, _, _, _| {
            if refresh_pending.replace(true){return;}
            let pending=refresh_pending.clone();
            let updated=updated.clone();
            let base=base.clone();
            let status=status.clone();
            let selected=selected_for_monitor.clone();
            let icons=icons_for_monitor.clone();
            gtk::glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                pending.set(false);
                reload_icons(&updated,&base,&status,&selected,&icons);
            });
        });
        // Retain the monitor for the life of the desktop window.
        window.connect_hide(move |_| { monitor.cancel(); });
    }
    window.set_child(Some(&overlay));
    window.present();
    output_wallpapers::install(app,&window,&wallpaper);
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

fn main() -> gtk::glib::ExitCode {
    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(build);
    app.run()
}
