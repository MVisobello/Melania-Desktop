//! Early working filesystem browser, not a replacement for a mature file manager yet.
#[path = "../../branding/window_controls.rs"]
mod window_controls;
mod gio_backend;
mod gio_remote;
mod gio_mount;
mod folder_hover;
mod folder_memory;
mod files_session;
mod type_filter;
mod temporary_drawer;
mod trash_tab;
mod zip_tab;
mod recent_tab;
mod collections_tab;
mod transfer_review;
mod history_ui;
mod media_inspector;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use melania_transfer as transfer;
use melania_files_core as model;
use melania_config::FilesViewMode;
use model::nautilus_features as nautilus;
use gtk::{Align, Application, ApplicationWindow, Box as GtkBox, Button, CheckButton, Entry, FlowBox, Image, Label, Orientation, Picture, ScrolledWindow};
use std::{cell::{Cell, RefCell}, collections::BTreeSet, fs, path::{Path, PathBuf}, process::Command, rc::Rc, sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}}, time::{Duration, Instant}};

static NEXT_FILES_TAB_ID: AtomicU64 = AtomicU64::new(1);

// The nested compositor and its children share one log. Write the whole
// record rather than a formatted prefix/value/newline across multiple
// syscalls; another process can write between those pieces.
fn report_files_tab_count(count:usize) {
    use std::io::Write;
    let record=format!("MELANIA_FILES_TAB_COUNT={count}\n");
    let _=std::io::stderr().lock().write_all(record.as_bytes());
    // The smoke fixture owns a separate precreated log so that even a
    // partial record from another process cannot prefix this one.
    if std::env::var_os("MELANIA_SMOKE_FILES_TABS").as_deref()==Some(std::ffi::OsStr::new("1")) {
        if let Some(path)=std::env::var_os("MELANIA_SMOKE_FILES_TAB_LOG") {
            if let Ok(mut log)=fs::OpenOptions::new().append(true).open(path) {
                let _=log.write_all(record.as_bytes());
            }
        }
    }
}


#[derive(Clone)]
struct PendingTransfer { paths: Vec<PathBuf>, is_move: bool }

/// GTK widgets stay on the UI thread; only paths and bounded RGBA cross the
/// background thumbnail channel. A tab has one active and one queued request.
struct LocalThumbnailRequest {
    generation: u64,
    targets: Vec<(PathBuf, GtkBox)>,
    cancelled: Arc<AtomicBool>,
}

const MAX_LOCAL_THUMBNAILS: usize = 48;

/// Software-rendered previews spend CPU time drawing GTK as well as decoding
/// thumbnails. Keep the normal 48-image limit on accelerated sessions; use a
/// smaller, bounded first batch with Cairo/llvmpipe (VirtualBox preview).
fn thumbnail_budget_for(renderer:Option<&str>,software:bool) -> usize {
    if renderer==Some("cairo") || software {16} else {MAX_LOCAL_THUMBNAILS}
}
fn thumbnail_budget() -> usize {
    thumbnail_budget_for(
        std::env::var("GSK_RENDERER").ok().as_deref(),
        std::env::var("LIBGL_ALWAYS_SOFTWARE").ok().as_deref()==Some("1"))
}

fn files_profile_enabled() -> bool {
    std::env::var("MELANIA_PROFILE_FILES").ok().as_deref()==Some("1")
}

/// Opt-in frame/event-loop diagnostic; reports sustained UI stalls rather than
/// making ungrounded claims about the renderer or filesystem provider.
fn install_files_ui_stall_probe() {
    if !files_profile_enabled() {return;}
    let previous=Rc::new(Cell::new(Instant::now()));
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let now=Instant::now();
        let elapsed=now.duration_since(previous.replace(now));
        if elapsed>=Duration::from_millis(250) {
            eprintln!("MELANIA_FILES_UI_STALL_MS={}",elapsed.as_millis());
        }
        glib::ControlFlow::Continue
    });
}

#[derive(Clone)]
struct Browser {
    place_stack: glib::WeakRef<gtk::Stack>,
    current: Rc<RefCell<PathBuf>>,
    selected: Rc<RefCell<Option<PathBuf>>>,
    selected_paths: Rc<RefCell<BTreeSet<PathBuf>>>,
    selection_anchor: Rc<RefCell<Option<PathBuf>>>,
    visible_paths: Rc<RefCell<Vec<PathBuf>>>,
    tile_buttons: Rc<RefCell<Vec<(PathBuf, Button)>>>,
    tiles: FlowBox,
    scroll: ScrolledWindow,
    group_sections: GtkBox,
    group_by_type: Rc<Cell<bool>>,
    view_mode: Rc<Cell<FilesViewMode>>,
    folder_hover: folder_hover::HoverPreview,
    folder_memory: Rc<folder_memory::Store>,
    view_controls: Vec<(FilesViewMode,CheckButton)>,
    sort_control: gtk::DropDown,
    reverse_control: CheckButton,
    adjustment: gtk::Adjustment,
    applying_folder_state: Rc<Cell<bool>>,
    restoring_scroll: Rc<Cell<bool>>,
    pending_scroll: Rc<Cell<f64>>,
    location_edit_scroll: Rc<Cell<Option<f64>>>,
    drawer: temporary_drawer::Drawer,
    list_header: GtkBox,
    preview_icon: Image,
    preview_heading: Label,
    location: Entry,
    location_caption: Label,
    location_icon: Image,
    place_buttons:Rc<RefCell<Vec<(PathBuf,glib::WeakRef<Button>)>>>,
    place_request:Rc<Cell<u64>>,
    location_button: Button,
    location_switch: gtk::Stack,
    status: Label,
    preview: Label,
    preview_image: Picture,
    media_preview: media_inspector::Inspector,
    search: Entry,
    back: Rc<RefCell<Vec<Place>>>,
    forward: Rc<RefCell<Vec<Place>>>,
    show_hidden: Rc<Cell<bool>>,
    only_images: Rc<Cell<bool>>,
    pending: Rc<RefCell<Option<PendingTransfer>>>,
    sort_by: Rc<Cell<model::SortBy>>,
    descending: Rc<Cell<bool>>,
    favorites_box: GtkBox,
    bookmarks: Rc<RefCell<model::Bookmarks>>,
    tab_title: Label,
    highlighted: Rc<RefCell<Option<Button>>>,
    // GIO filesystem events refresh the active tab without polling.
    monitor: Rc<RefCell<Option<gio::FileMonitor>>>,
    refresh_pending: Rc<Cell<bool>>,
    // Monitor scans preserve the current widgets and only repaint actual
    // visual changes. Keep this snapshot only once rendering is complete.
    monitor_dirty: Rc<Cell<bool>>,
    rendered_listing: Rc<RefCell<Option<Vec<model::Entry>>>>,
    rendering_listing: Rc<Cell<bool>>,
    detail_cells: Rc<RefCell<std::collections::BTreeMap<PathBuf,(Label,Label)>>>,
    file_drag_active: Rc<Cell<bool>>,
    // Reject delayed monitor events and timers from folders already left.
    monitor_epoch: Rc<Cell<u64>>,
    // A navigation invalidates pending search-as-you-type debounce callbacks.
    search_revision: Rc<Cell<u64>>,
    suppress_search_refresh: Rc<Cell<bool>>,
    // Single coalescing filesystem worker per tab, with stale-result fencing.
    listing_generation: Rc<Cell<u64>>,
    listing_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    listing_running: Rc<Cell<bool>>,
    listing_pending: Rc<RefCell<Option<ListingRequest>>>,
    thumbnail_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    thumbnail_running: Rc<Cell<bool>>,
    thumbnail_pending: Rc<RefCell<Option<LocalThumbnailRequest>>>,
    mounts_box: GtkBox,
    open_remote: Rc<dyn Fn(String)>,
    copy_action: Button,
    selection_commands: Vec<gtk::Widget>,
    properties_action: Button,
    extract_action: Button,
    cut_action: Button,
    trash_action: Button,
    rename_field: Entry,
    transfer_progress: gtk::ProgressBar,
    transfer_cancel: Button,
    active_job: Rc<RefCell<Option<Arc<AtomicBool>>>>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn human_size(size: u64) -> String {
    if size < 1024 { return format!("{size} B"); }
    if size < 1024 * 1024 { return format!("{:.1} KB", size as f64 / 1024.0); }
    if size < 1024 * 1024 * 1024 { return format!("{:.1} MB", size as f64 / 1048576.0); }
    format!("{:.1} GB", size as f64 / 1073741824.0)
}

fn is_picture(path: &Path) -> bool { model::is_picture(path) }
fn local_thumbnail_candidate(path:&Path)->bool{
    matches!(path.extension().and_then(|x|x.to_str())
        .unwrap_or("").to_ascii_lowercase().as_str(),"png"|"jpg"|"jpeg"|"webp")
}

/// Display metadata supplied by the bounded filesystem model, never
/// recursively probe symlink targets just to populate a table row.
fn file_type_label(entry: &model::Entry) -> String {
    if entry.is_directory { return "Cartella".into(); }
    if entry.is_symlink { return "Collegamento".into(); }
    match entry.path.extension().and_then(|s| s.to_str())
        .unwrap_or("").to_ascii_lowercase().as_str() {
        "pdf" => "Documento PDF".into(),
        "txt"|"md"|"odt"|"doc"|"docx" => "Documento".into(),
        "ods"|"xls"|"xlsx"|"csv" => "Foglio di calcolo".into(),
        "odp"|"ppt"|"pptx" => "Presentazione".into(),
        "png"|"jpg"|"jpeg"|"webp"|"gif"|"svg"|"bmp" => "Immagine".into(),
        "zip"|"7z"|"tar"|"gz"|"xz"|"rar" => "Archivio".into(),
        "mp3"|"flac"|"ogg"|"wav" => "Audio".into(),
        "mp4"|"mkv"|"webm"|"avi" => "Video".into(),
        "" => "File".into(),
        other => other.to_uppercase(),
    }
}
fn modified_time_label(modified: Option<std::time::SystemTime>) -> String {
    use std::time::UNIX_EPOCH;
    let Some(epoch) = modified.and_then(|m|m.duration_since(UNIX_EPOCH).ok()) else {
        return "—".into();
    };
    let secs = i64::try_from(epoch.as_secs()).unwrap_or(i64::MAX);
    glib::DateTime::from_unix_local(secs).ok()
        .and_then(|d| d.format("%d/%m/%Y %H:%M").ok())
        .map(|s|s.to_string()).unwrap_or_else(||"—".into())
}

fn list_heading_label(title: &str, width: i32, expand: bool) -> Label {
    let label = Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_hexpand(expand);
    if width > 0 {label.set_size_request(width, -1);}
    label.add_css_class("files-list-heading-label");
    label
}

/// Use the actual XDG user directories, including localized names such as
/// "Documenti" / "Scrivania". Never assume ~/Documents exists.
fn configured_xdg_dir(text:&str,kind:&str,user_home:&Path)->Option<PathBuf>{
    let key=format!("XDG_{kind}_DIR");
    for line in text.lines(){
        let Some((name,raw))=line.split_once('=')else{continue;};
        if name.trim()!=key{continue;}
        let quoted=raw.trim().strip_prefix('"')?.strip_suffix('"')?;
        // Parse the data format, never evaluate it as shell code.
        let mut value=String::new();let mut chars=quoted.chars();
        while let Some(ch)=chars.next(){
            if ch=='\\'{
                let escaped=chars.next()?;
                if !matches!(escaped,'\\'|'"'|'$'|'`'){return None;}
                value.push(escaped);
            }else{value.push(ch);}
        }
        let path=if value=="$HOME"{user_home.to_path_buf()}
            else if let Some(tail)=value.strip_prefix("$HOME/"){user_home.join(tail)}
            else{PathBuf::from(value)};
        if path.is_absolute(){return Some(path);}
    }
    None
}
fn xdg_user_directory(kind: &str, fallback: &str) -> PathBuf {
    let user_home=home();
    let config=std::env::var_os("XDG_CONFIG_HOME").filter(|s|!s.is_empty())
        .map(PathBuf::from).unwrap_or_else(||user_home.join(".config"));
    if let Ok(text)=fs::read_to_string(config.join("user-dirs.dirs")){
        if let Some(path)=configured_xdg_dir(&text,kind,&user_home){return path;}
    }
    if let Ok(output)=Command::new("xdg-user-dir").arg(kind).output(){
        if output.status.success(){
            let text=String::from_utf8_lossy(&output.stdout);
            let path=PathBuf::from(text.trim());
            if path.is_absolute()&&path!=user_home{return path;}
        }
    }
    // A distribution without an XDG configuration may still use the usual
    // localized names. A configured missing path is preserved above.
    let italian=match kind{
        "DESKTOP"=>"Scrivania","DOCUMENTS"=>"Documenti","PICTURES"=>"Immagini",
        "DOWNLOAD"=>"Scaricati","MUSIC"=>"Musica","VIDEOS"=>"Video",_=>fallback,
    };
    let local=user_home.join(italian);
    if local.is_dir(){local}else{user_home.join(fallback)}
}

fn semantic_directory_icon(path:&Path)->Option<&'static str>{
    if path==home(){return Some("user-home");}
    if path==Path::new("/"){return Some("drive-harddisk");}
    // Resolve each configured XDG path once rather than spawning xdg-user-dir
    // for every icon in a file grid. This also covers custom folder names.
    thread_local!{
        static PLACES:Vec<(PathBuf,&'static str)>=[
            ("DESKTOP","Desktop","folder-desktop"),("DOCUMENTS","Documents","folder-documents"),
            ("PICTURES","Pictures","folder-pictures"),("DOWNLOAD","Downloads","folder-download"),
            ("MUSIC","Music","folder-music"),("VIDEOS","Videos","folder-videos"),
            ("PUBLICSHARE","Public","folder-publicshare"),("TEMPLATES","Templates","folder-templates")
        ].into_iter().map(|(kind,fallback,icon)|(xdg_user_directory(kind,fallback),icon)).collect();
    }
    PLACES.with(|places|places.iter().find(|(directory,_)|directory==path).map(|(_,icon)|*icon))
}

/// Prefer native theme icons instead of emoji; users can change Melania's
/// icon theme without modifying the file manager.
fn entry_icon(path: &Path, is_dir: bool) -> &'static str {
    if is_dir {
        if let Some(icon)=semantic_directory_icon(path){return icon;}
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
            "condivisi"|"public"|"pubblici" => "folder-publicshare",
            "modelli"|"templates" => "folder-templates",
            _ => "folder",
        };
    }
    match path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "pdf" => "application-pdf",
        "png"|"jpg"|"jpeg"|"webp"|"gif"|"bmp"|"svg" => "image-x-generic",
        "odt"|"doc"|"docx"|"txt"|"md" => "x-office-document",
        "ods"|"xls"|"xlsx"|"csv" => "x-office-spreadsheet",
        "odp"|"ppt"|"pptx" => "x-office-presentation",
        "zip"|"tar"|"gz"|"xz"|"7z"|"rar" => "package-x-generic",
        "mp3"|"flac"|"ogg"|"wav" => "audio-x-generic",
        "mp4"|"mkv"|"webm"|"avi" => "video-x-generic",
        "rs"|"py"|"c"|"h"|"cpp"|"js"|"json"|"toml" => "text-x-script",
        _ => "text-x-generic",
    }
}

/// Offer local files to GTK/Qt/Wayland applications that accept GDK file lists.
/// COPY only for this pre-alpha; MOVE cannot be enabled safely until source
/// deletion and MIME/action negotiation have been tested end-to-end.
fn attach_drag(widget: &impl IsA<gtk::Widget>, path: PathBuf, browser: Browser) -> gtk::DragSource {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::COPY);
    let origin = path.clone();
    let selected = browser.selected_paths.clone();
    source.connect_prepare(move |_, _, _| {
        // Drag the complete selected set if the grabbed tile was selected.
        // COPY only: GTK must never delete originals after the drop.
        let paths = selected.borrow();
        let origins: Vec<PathBuf> = if paths.contains(&origin) {
            paths.iter().take(256).cloned().collect()
        } else { vec![origin.clone()] };
        let files: Vec<gio::File> = origins.iter().map(gio::File::for_path).collect();
        let list = gdk::FileList::from_array(&files);
        Some(gdk::ContentProvider::for_value(&list.to_value()))
    });
    let drag_active=browser.file_drag_active.clone();
    source.connect_drag_begin(move |_,_|drag_active.set(true));
    let state=browser.clone();
    source.connect_drag_end(move |_, _, _| {
        state.file_drag_active.set(false);
        state.status.set_text("Trascinamento terminato. L'originale non viene cancellato.");
        if state.monitor_dirty.get(){refresh_from_monitor(&state);}
    });
    widget.add_controller(source.clone());
    source
}

/// Run a validated local COPY off GTK's main thread. A cancelled copy rolls
/// back only the destination entries created by this job, never the sources.
/// No GTK object crosses the thread boundary.
fn start_reviewed_copy(browser:&Browser,sources:Vec<PathBuf>,target:PathBuf){
    let state=browser.clone();
    transfer_review::start(browser,sources,target,false,None,move |result|match result{
        transfer_review::Result::Reviewed(outcome)=>{
            refresh(&state);state.status.set_text(&transfer_review::summary(&outcome,false));
        },
        transfer_review::Result::Aborted=>{},
    });
}
fn start_reviewed_move(browser:&Browser,sources:Vec<PathBuf>,target:PathBuf){
    let state=browser.clone();let originals=sources.clone();
    transfer_review::start(browser,sources,target,true,None,move |result|match result{
        transfer_review::Result::Reviewed(outcome)=>{
            let mut pending=state.pending.borrow_mut();
            if pending.as_ref().is_some_and(|p|p.is_move&&p.paths==originals){
                // Deliberately keep skipped and failed origins available for
                // another paste; completed paths no longer exist there.
                let remaining=originals.iter().filter(|path|!outcome.completed.iter().any(|(source,_)|source==*path))
                    .cloned().collect::<Vec<_>>();
                *pending=if remaining.is_empty(){None}else{Some(PendingTransfer{paths:remaining,is_move:true})};
            }
            drop(pending);refresh(&state);state.status.set_text(&transfer_review::summary(&outcome,true));
        },
        transfer_review::Result::Aborted=>{},
    });
}
fn start_background_copy(browser: &Browser, sources: Vec<PathBuf>, target: PathBuf) {
    if browser.active_job.borrow().is_some() {
        browser.status.set_text("Attendi o annulla il trasferimento già in corso.");
        return;
    }
    let job = match transfer::background::start_copy(sources, target) {
        Ok(job) => job,
        Err(err) => { browser.status.set_text(&format!("Copia non avviata: {err}")); return; }
    };
    browser.transfer_progress.set_fraction(0.0);
    browser.transfer_progress.set_visible(true);
    browser.transfer_cancel.set_visible(true);
    let cancellation = job.cancelled.clone();
    *browser.active_job.borrow_mut() = Some(cancellation);
    let state = browser.clone();
    glib::timeout_add_local(Duration::from_millis(60), move || {
        while let Ok(event) = job.events.try_recv() {
            match event {
                transfer::background::Event::Progress(p) => {
                    state.transfer_progress.set_fraction(p.fraction());
                    state.status.set_text(&format!("Copia: {} / {} elementi · {} / {} byte",
                        p.completed_items, p.total_items, p.completed_bytes, p.total_bytes));
                },
                transfer::background::Event::Finished(created) => {
                    state.active_job.borrow_mut().take();
                    state.transfer_cancel.set_visible(false);
                    state.transfer_progress.set_visible(false);
                    refresh(&state);
                    state.status.set_text(&format!("Copia completata: {} elementi.", created.len()));
                    return glib::ControlFlow::Break;
                },
                transfer::background::Event::Cancelled => {
                    state.active_job.borrow_mut().take();
                    state.transfer_cancel.set_visible(false);
                    state.transfer_progress.set_visible(false);
                    refresh(&state);
                    state.status.set_text("Copia annullata; gli originali sono intatti.");
                    return glib::ControlFlow::Break;
                },
                transfer::background::Event::Failed(message) => {
                    state.active_job.borrow_mut().take();
                    state.transfer_cancel.set_visible(false);
                    state.transfer_progress.set_visible(false);
                    refresh(&state);
                    state.status.set_text(&format!("Copia non completata: {message}"));
                    return glib::ControlFlow::Break;
                },
            }
        }
        // Distinguish a dropped worker channel from a stalled UI.
        if matches!(job.events.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) {
            state.active_job.borrow_mut().take();
            state.transfer_cancel.set_visible(false);
            state.transfer_progress.set_visible(false);
            state.status.set_text("Il processo di copia è terminato in modo inatteso.");
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}


#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LocalMutationKind { Move, Trash }

struct LocalMutationResult {
    completed: usize,
    failed: usize,
    remaining: Vec<PathBuf>,
    error: Option<String>,
    cancelled: bool,
}

/// Run filesystem mutations on a worker, never on the GTK event loop.
/// A move uses the existing no-replace primitive; trash never permanently
/// deletes, and cancellation takes effect between individual items.
fn run_local_mutation(kind: LocalMutationKind, sources: Vec<PathBuf>,
                      destination: Option<PathBuf>, cancel: &Arc<AtomicBool>) -> LocalMutationResult {
    let mut result=LocalMutationResult {
        completed:0, failed:0, remaining:Vec::new(), error:None, cancelled:false,
    };
    for (index,path) in sources.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            result.cancelled=true;
            result.remaining.extend(sources[index..].iter().cloned());
            break;
        }
        let operation: Result<(),String> = match kind {
            LocalMutationKind::Move => transfer::move_local(path,
                destination.as_ref().expect("move requires a destination"))
                .map(|_|()).map_err(|e|e.to_string()),
            LocalMutationKind::Trash => {
                let uri=gio::File::for_path(path).uri();
                gio_backend::move_to_trash(&uri)
            }
        };
        match operation {
            Ok(())=>result.completed+=1,
            Err(error)=>{
                result.failed+=1;
                if kind==LocalMutationKind::Move {
                    result.error=Some(error);
                    result.remaining.extend(sources[index..].iter().cloned());
                    break;
                }
            }
        }
    }
    result
}

fn start_local_mutation(browser:&Browser, kind:LocalMutationKind,
                        sources:Vec<PathBuf>,destination:Option<PathBuf>) {
    if browser.active_job.borrow().is_some() {
        browser.status.set_text("Attendi o annulla l'operazione già in corso.");
        return;
    }
    if sources.is_empty(){return;}
    let snapshot=if kind==LocalMutationKind::Move{Some(sources.clone())}else{None};
    let cancel=Arc::new(AtomicBool::new(false));
    *browser.active_job.borrow_mut()=Some(cancel.clone());
    browser.transfer_progress.set_visible(true);
    browser.transfer_progress.pulse();
    browser.transfer_cancel.set_label("Annulla operazione");
    browser.transfer_cancel.set_visible(true);
    browser.status.set_text(match kind {
        LocalMutationKind::Move => "Spostamento in corso…",
        LocalMutationKind::Trash => "Spostamento nel Cestino in corso…",
    });
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{
        let outcome=run_local_mutation(kind,sources,destination,&cancel);
        let _=tx.send(outcome);
    });
    let state=browser.clone();
    glib::timeout_add_local(Duration::from_millis(70),move ||match rx.try_recv(){
        Ok(report)=>{
            state.active_job.borrow_mut().take();
            state.transfer_progress.set_visible(false);
            state.transfer_cancel.set_visible(false);
            state.transfer_cancel.set_label("Annulla copia");
            if let Some(original)=snapshot.as_ref(){
                // Another tab may have replaced the cut clipboard meanwhile.
                // Never overwrite that newer selection with an old job result.
                let mut pending=state.pending.borrow_mut();
                if pending.as_ref().is_some_and(|p|p.is_move && &p.paths==original){
                    *pending=if report.remaining.is_empty(){None}else{
                        Some(PendingTransfer{paths:report.remaining.clone(),is_move:true})
                    };
                }
            }
            if kind==LocalMutationKind::Trash&&report.completed>0{history_ui::invalidate();}
            refresh(&state);
            let message=match kind {
                LocalMutationKind::Move=>{
                    let suffix=if report.cancelled{" · Annullato dopo l'elemento in corso".to_string()}
                        else if let Some(error)=report.error{format!(" · Non completato: {error}")}
                        else {String::new()};
                    format!("Spostati {} elementi; {} restanti{}.",
                        report.completed,report.remaining.len(),suffix)
                },
                LocalMutationKind::Trash=>format!(
                    "{} nel Cestino; {} non spostati; {} non elaborati{} (nessuna eliminazione permanente).",
                    report.completed,report.failed,report.remaining.len(),
                    if report.cancelled {" · Annullato"}else{""}),
            };
            state.status.set_text(&message);
            glib::ControlFlow::Break
        },
        Err(std::sync::mpsc::TryRecvError::Empty)=>{
            state.transfer_progress.pulse();
            glib::ControlFlow::Continue
        },
        Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
            state.active_job.borrow_mut().take();
            state.transfer_progress.set_visible(false);
            state.transfer_cancel.set_visible(false);
            state.transfer_cancel.set_label("Annulla copia");
            // Do not clear the pending CUT list when a worker fails unexpectedly:
            // never assume that all sources have moved or been deleted.
            state.status.set_text("Operazione interrotta: verifica i file prima di riprovare.");
            glib::ControlFlow::Break
        },
    });
}

/// GIO supports local and remote URIs; use it for mixed clipboard payloads
/// while keeping the existing optimized local-to-local background transfer.
fn start_gio_copy_into_local(browser:&Browser, sources:Vec<String>, dest:PathBuf) {
    if browser.active_job.borrow().is_some(){
        browser.status.set_text("C'è già un trasferimento attivo.");return;
    }
    let destination=gio::File::for_path(&dest).uri().to_string();
    let cancel=Arc::new(AtomicBool::new(false));
    *browser.active_job.borrow_mut()=Some(cancel.clone());
    browser.transfer_progress.set_visible(true);
    browser.transfer_progress.pulse();
    browser.transfer_cancel.set_visible(true);
    browser.status.set_text("Copia da GVfs in corso…");
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{
        let result=gio_backend::copy_uris(&sources,&destination,&cancel);
        let _=tx.send(result);
    });
    let state=browser.clone();
    glib::timeout_add_local(Duration::from_millis(70),move ||match rx.try_recv(){
        Ok(Ok(n))=>{
            state.active_job.borrow_mut().take();
            state.transfer_progress.set_visible(false);
            state.transfer_cancel.set_visible(false);
            refresh(&state);
            state.status.set_text(&format!("{n} elementi copiati da GIO/GVfs."));
            glib::ControlFlow::Break
        },
        Ok(Err(error))=>{
            state.active_job.borrow_mut().take();
            state.transfer_progress.set_visible(false);
            state.transfer_cancel.set_visible(false);
            refresh(&state);
            state.status.set_text(&format!("Copia non completata: {error}"));
            glib::ControlFlow::Break
        },
        Err(std::sync::mpsc::TryRecvError::Empty)=>{
            state.transfer_progress.pulse();
            if mount_write_state(Some(&dest))==transfer::durability::State::Flushing{
                state.status.set_text("Sincronizzazione sul dispositivo in corso… non scollegare.");
            }
            glib::ControlFlow::Continue
        },
        Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
            state.active_job.borrow_mut().take();
            state.transfer_progress.set_visible(false);
            state.transfer_cancel.set_visible(false);
            state.status.set_text("Operazione GVfs interrotta; controlla la destinazione.");
            glib::ControlFlow::Break
        }
    });
}

/// Accepts standard GDK file-list transfers, including drops from other apps.
/// Only advertise COPY: the source must never mistake a copy for a move.
fn attach_drop(widget: &impl IsA<gtk::Widget>, destination: Option<PathBuf>, browser: Browser) {
    // COPY ONLY until full action negotiation has been verified end-to-end.
    // Never advertise MOVE if we unconditionally perform a copy in this handler:
    // the source could otherwise delete the original after an ambiguous result.
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let hover_widget: gtk::Widget = widget.as_ref().clone();
    drop.connect_enter(move |_, _, _| {
        hover_widget.add_css_class("drop-ready");
        gdk::DragAction::COPY
    });
    let hover_widget: gtk::Widget = widget.as_ref().clone();
    drop.connect_leave(move |_| hover_widget.remove_css_class("drop-ready"));
    drop.connect_drop(move |_, value, _, _| {
        let Ok(list) = value.get::<gdk::FileList>() else { return false; };
        let mut sources = Vec::new();
        for file in list.files() {
            let Some(path) = file.path() else {
                browser.status.set_text("Trascinamento da archivio remoto non ancora supportato.");
                return false;
            };
            sources.push(path);
        }
        let target = destination.clone().unwrap_or_else(|| browser.current.borrow().clone());
        // COPY negotiation never deletes a source. The bounded worker reviews
        // destination conflicts before any mutation; a cancelled review is safe.
        if browser.active_job.borrow().is_some()||sources.is_empty()||sources.len()>256 { return false; }
        start_reviewed_copy(&browser, sources, target);
        true
    });
    widget.add_controller(drop);
}

/// Open the installed terminal at a local path without a shell command,
/// elevated privileges or interpreting a filename as executable code.
fn open_local_terminal(path:&Path)->Result<(),String>{
    let program=["x-terminal-emulator","xfce4-terminal","gnome-terminal","konsole","kitty","foot","xterm"]
        .into_iter().find_map(|name|glib::find_program_in_path(name).map(|p|(name,p)))
        .ok_or_else(||"Nessun emulatore di terminale installato.".to_owned())?;
    let (name,executable)=program;
    let mut command=Command::new(executable);
    command.current_dir(path);
    match name{
        "xfce4-terminal"|"gnome-terminal"|"foot"=>{command.arg("--working-directory").arg(path);},
        "konsole"=>{command.arg("--workdir").arg(path);},
        "kitty"=>{command.arg("--directory").arg(path);},
        _=>{},
    }
    let mut child=command.spawn().map_err(|error|format!("Impossibile aprire il terminale: {error}"))?;
    std::thread::spawn(move ||{let _=child.wait();});
    Ok(())
}

/// File properties from symlink_metadata: never follows a symbolic link.
fn show_properties(path: &Path) {
    let result = nautilus::properties(path);
    let data = match result {
        Ok(p) => {
            let modified = modified_time_label(p.modified);
            let link = p.symlink_target.map(|x| format!("\nCollegamento a: {}", x.display()))
                .unwrap_or_default();
            #[cfg(unix)] let permissions = format!("\nPermessi (ottale): {:04o}", p.mode);
            #[cfg(not(unix))] let permissions = String::new();
            format!("Percorso: {}\n\nTipo: {}\nDimensione: {}\nUltima modifica: {}\nSola lettura: {}{}{}",
                p.path.display(), p.kind, human_size(p.bytes), modified,
                if p.readonly { "Sì" } else { "No" }, permissions, link)
        },
        Err(e) => format!("Impossibile leggere le proprietà: {e}"),
    };
    let win = gtk::Window::builder().title("Proprietà — Melania Files")
        .default_width(480).default_height(280).build();
    let layout = GtkBox::new(Orientation::Vertical, 12);
    layout.set_margin_top(20); layout.set_margin_bottom(20);
    layout.set_margin_start(20); layout.set_margin_end(20);
    let info = Label::new(Some(&data));
    info.set_selectable(true); info.set_wrap(true); info.set_xalign(0.0);
    layout.append(&info);
    let close = Button::with_label("Chiudi");
    let win_for_close = win.clone();
    close.connect_clicked(move |_| win_for_close.close());
    layout.append(&close);
    win.set_child(Some(&layout));
    win.present();
    close.grab_focus();
}

/// Installed system handlers for this file's MIME type; never construct
/// shell commands from filenames or desktop entries.
fn open_with_dialog(path: &Path) {
    let file = gio::File::for_path(path);
    let mime = file.query_info("standard::content-type",
        gio::FileQueryInfoFlags::NONE,None::<&gio::Cancellable>)
        .ok().and_then(|info|info.content_type());
    let window = gtk::Window::builder().title("Apri con — Melania Files")
        .default_width(420).default_height(400).build();
    let outer = GtkBox::new(Orientation::Vertical, 8);
    outer.set_margin_top(14);
    outer.set_margin_bottom(14);
    outer.set_margin_start(14);
    outer.set_margin_end(14);
    let description = Label::new(Some(&format!("Applicazioni disponibili per {}",
        path.file_name().unwrap_or_default().to_string_lossy())));
    description.set_wrap(true);
    description.set_xalign(0.0);
    outer.append(&description);
    let scroll = ScrolledWindow::new();
    scroll.set_vexpand(true);
    let apps_box = GtkBox::new(Orientation::Vertical, 4);
    let mut listed = 0;
    let feedback = Label::new(None);
    feedback.set_xalign(0.0);
    feedback.set_wrap(true);
    if let Some(mime) = mime {
        for app in gio::AppInfo::all_for_type(mime.as_str()).into_iter()
            .filter(|app|app.should_show()).take(40) {
            let row = GtkBox::new(Orientation::Horizontal, 5);
            let button = Button::with_label(&app.display_name());
            button.set_hexpand(true);
            let selected_file = file.clone();
            let selected_window = window.clone();
            let on_error = feedback.clone();
            button.connect_clicked({
                let app = app.clone();
                move |_| {
                    match app.launch(&[selected_file.clone()],None::<&gio::AppLaunchContext>) {
                        Ok(()) => {if let Some(path)=selected_file.path(){recent_tab::record(&path);}selected_window.close();},
                        Err(error) => on_error.set_text(&format!("Impossibile aprire: {error}")),
                    }
                }
            });
            row.append(&button);
            let make_default = Button::with_label("Predefinita");
            make_default.set_tooltip_text(Some("Imposta questa applicazione come predefinita per il tipo di file (modifica le associazioni utente Linux)"));
            let mime_for_default = mime.to_string();
            let status_for_default = feedback.clone();
            make_default.connect_clicked(move |_| {
                match app.set_as_default_for_type(&mime_for_default) {
                    Ok(()) => status_for_default.set_text("Applicazione predefinita aggiornata."),
                    Err(error) => status_for_default.set_text(&format!("Associazione non modificata: {error}")),
                }
            });
            row.append(&make_default);
            apps_box.append(&row);
            listed += 1;
        }
    }
    if listed==0 {
        apps_box.append(&Label::new(Some("Nessuna applicazione associata a questo tipo di file.")));
    }
    scroll.set_child(Some(&apps_box));
    outer.append(&scroll);
    outer.append(&feedback);
    let dismiss = Button::with_label("Chiudi");
    let dismiss_window = window.clone();
    dismiss.connect_clicked(move |_| dismiss_window.close());
    outer.append(&dismiss);
    window.set_child(Some(&outer));
    window.present();
}

fn watch_directory(browser: &Browser) {
    // Cancel the old monitor and invalidate its pending debounced refreshes.
    // An event queued for folder A must not reload folder B after navigation.
    let epoch = browser.monitor_epoch.get().wrapping_add(1);
    browser.monitor_epoch.set(epoch);
    if let Some(previous) = browser.monitor.borrow_mut().take() { previous.cancel(); }
    browser.refresh_pending.set(false);
    browser.monitor_dirty.set(false);
    let dir = browser.current.borrow().clone();
    if let Ok(monitor) = gio::File::for_path(&dir).monitor_directory(
        gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) {
        let state = browser.clone();
        monitor.connect_changed(move |_, _, _, _| {
            if state.monitor_epoch.get() != epoch || *state.current.borrow() != dir { return; }
            if state.refresh_pending.replace(true) { return; }
            let update = state.clone();
            let watched = dir.clone();
            glib::timeout_add_local_once(Duration::from_millis(220), move || {
                if update.monitor_epoch.get() != epoch ||
                    *update.current.borrow() != watched { return; }
                update.refresh_pending.set(false);
                refresh_from_monitor(&update);
            });
        });
        *browser.monitor.borrow_mut() = Some(monitor);
    }
}

fn mount_write_state(path:Option<&Path>)->transfer::durability::State{
    path.map(transfer::durability::state).unwrap_or(transfer::durability::State::Idle)
}
fn drive_write_state(roots:&[PathBuf])->transfer::durability::State{
    use transfer::durability::State;
    let states=roots.iter().map(|path|mount_write_state(Some(path))).collect::<Vec<_>>();
    [State::Flushing,State::Writing,State::Releasing].into_iter()
        .find(|state|states.contains(state)).unwrap_or(State::Idle)
}
fn mount_busy(mount:&gio::Mount)->bool{
    drive_write_state(&gio_mount::drive_roots(mount))!=transfer::durability::State::Idle
}

fn repaint_volumes(browser: &Browser) {
    while let Some(child) = browser.mounts_box.first_child() { browser.mounts_box.remove(&child); }
    let heading = Label::new(Some("DISPOSITIVI E VOLUMI"));
    heading.add_css_class("files-sidebar-heading");
    heading.set_xalign(0.0);
    browser.mounts_box.append(&heading);
    // Mounted local paths and remote GVfs URIs share the sidebar. Never
    // offer unsafe forced unmount of the root filesystem.
    for mount in gio::VolumeMonitor::get().mounts() {
        let root=mount.root();
        let drive_roots=gio_mount::drive_roots(&mount);
        let mut release_buttons:Vec<glib::WeakRef<Button>>=Vec::new();
        let row=GtkBox::new(Orientation::Horizontal,5);
        let label=mount.name().to_string();
        if let Some(path)=root.path().filter(|p|p.is_dir()){
            let open=navigation_button_with_icon(&label,path,browser,Some("drive-harddisk"));
            open.set_hexpand(true);
            row.append(&open);
        } else {
            let button=Button::new();
            let content=GtkBox::new(Orientation::Horizontal,9);
            content.append(&sidebar_place_icon("network-server"));
            let caption=Label::new(Some(&label));
            caption.set_xalign(0.0);
            content.append(&caption);
            button.set_child(Some(&content));
            button.set_hexpand(true);
            button.set_tooltip_text(Some(&root.uri()));
            let uri=root.uri().to_string();
            let open=browser.open_remote.clone();
            button.connect_clicked(move |_|open(uri.clone()));
            row.append(&button);
        }
        if root.uri()!="file:///" && mount.can_unmount() {
            let button=Button::from_icon_name("media-eject-symbolic");
            button.set_tooltip_text(Some(&format!("Smonta {label} dopo conferma, senza forzare")));
            let active=browser.clone();
            let target=mount.clone();
            let mount_label=label.clone();
            button.connect_clicked(move |_|{
                let parent=active.mounts_box.root().and_then(|r|r.downcast::<gtk::Window>().ok());
                let selected=target.clone();
                let state=active.clone();
                let title=format!("Smontare {mount_label}?");
                if mount_busy(&selected){active.status.set_text("Scrittura in corso: attendi prima di smontare il dispositivo.");return;}
                gio_mount::confirm_mount_action(parent.as_ref(),&title,
                    "Chiudi i file aperti e completa eventuali copie prima di smontare. L'operazione non sarà forzata.",
                    "Smonta",move ||{
                        if mount_busy(&selected){state.status.set_text("Scrittura in corso: smontaggio non avviato.");return;}
                        let parent=state.mounts_box.root().and_then(|r|r.downcast::<gtk::Window>().ok());
                        let state_done=state.clone();
                        match gio_mount::unmount(&selected,parent.as_ref(),move |result|{
                            state_done.status.set_text(match &result{
                                Ok(())=>"Volume smontato. Se il dispositivo contiene altri volumi, espellili prima di scollegarlo.",
                                Err(e)=>e.as_str()
                            });
                            repaint_volumes(&state_done);
                        }){
                            Ok(_)=>state.status.set_text("Smontaggio in corso…"),
                            Err(e)=>state.status.set_text(&e),
                        }
                    });
            });
            release_buttons.push(button.downgrade());row.append(&button);
        }
        if root.uri()!="file:///" && mount.can_eject() {
            let button=Button::from_icon_name("media-removable-symbolic");
            button.set_tooltip_text(Some(&format!("Espelli {label} dopo conferma, senza forzare")));
            let active=browser.clone();
            let target=mount.clone();
            let mount_label=label.clone();
            button.connect_clicked(move |_|{
                let parent=active.mounts_box.root().and_then(|r|r.downcast::<gtk::Window>().ok());
                let selected=target.clone();
                let state=active.clone();
                let title=format!("Espellere {mount_label}?");
                if mount_busy(&selected){active.status.set_text("Scrittura in corso: attendi prima di espellere il dispositivo.");return;}
                gio_mount::confirm_mount_action(parent.as_ref(),&title,
                    "Verifica di aver salvato i file e terminato i trasferimenti. Nessuna espulsione forzata.",
                    "Espelli",move ||{
                        if mount_busy(&selected){state.status.set_text("Scrittura in corso: espulsione non avviata.");return;}
                        let parent=state.mounts_box.root().and_then(|r|r.downcast::<gtk::Window>().ok());
                        let done=state.clone();
                        match gio_mount::eject(&selected,parent.as_ref(),move |result|{
                            done.status.set_text(match &result{
                                Ok(())=>"Espulsione confermata dal sistema: ora puoi scollegare il dispositivo.",
                                Err(e)=>e.as_str()
                            });
                            repaint_volumes(&done);
                        }){
                            Ok(_)=>state.status.set_text("Espulsione in corso…"),
                            Err(e)=>state.status.set_text(&e),
                        }
                    });
            });
            release_buttons.push(button.downgrade());row.append(&button);
        }
        if !drive_roots.is_empty(){
            // A removable device may be written by another Files tab. A
            // lightweight timer updates only this row and releases on destroy.
            let spinner=gtk::Spinner::new();spinner.set_visible(false);spinner.set_size_request(16,16);
            row.append(&spinner);
            let busy=drive_write_state(&drive_roots)!=transfer::durability::State::Idle;
            for weak in &release_buttons{if let Some(button)=weak.upgrade(){button.set_sensitive(!busy);}}
            let weak=spinner.downgrade();
            glib::timeout_add_local(Duration::from_millis(220),move ||{
                let Some(spinner)=weak.upgrade()else{return glib::ControlFlow::Break;};
                let status=drive_write_state(&drive_roots);
                let busy=status!=transfer::durability::State::Idle;
                for weak in &release_buttons{if let Some(button)=weak.upgrade(){button.set_sensitive(!busy);}}
                spinner.set_visible(busy);
                if busy{spinner.start();spinner.set_tooltip_text(Some(if status==transfer::durability::State::Flushing{
                    "Sincronizzazione sul dispositivo: non scollegare"
                }else if status==transfer::durability::State::Releasing{"Rilascio del dispositivo in corso"}else{"Scrittura in corso: non scollegare il dispositivo"}));}
                else{spinner.stop();}
                glib::ControlFlow::Continue
            });
        }
        browser.mounts_box.append(&row);
    }
    // Expose removable volumes not yet mounted, rather than silently hiding
    // them. The user explicitly clicks Mount and GTK handles credentials.
    for volume in gio::VolumeMonitor::get().volumes() {
        if volume.get_mount().is_some() || !volume.can_mount(){continue;}
        let row=GtkBox::new(Orientation::Horizontal,5);
        let name=volume.name().to_string();
        let description=Label::new(Some(&name));
        description.set_xalign(0.0);
        description.set_hexpand(true);
        row.append(&description);
        let button=Button::with_label("Monta");
        button.set_tooltip_text(Some("Monta questo volume tramite GIO, chiedendo autorizzazione se necessaria"));
        let active=browser.clone();
        let selected=volume.clone();
        button.connect_clicked(move |clicked|{
            clicked.set_sensitive(false);
            let parent=active.mounts_box.root().and_then(|r|r.downcast::<gtk::Window>().ok());
            let done=active.clone();
            let button=clicked.clone();
            gio_mount::mount_volume(&selected,parent.as_ref(),move |result|{
                button.set_sensitive(true);
                done.status.set_text(match &result {
                    Ok(())=>"Volume montato. Aprilo dalla barra laterale.",
                    Err(e)=>e.as_str()
                });
                repaint_volumes(&done);
            });
            active.status.set_text("Montaggio richiesto: conferma le eventuali credenziali.");
        });
        row.append(&button);
        browser.mounts_box.append(&row);
    }
}

#[derive(Clone)]
struct ListingRequest {
    generation: u64,
    directory: PathBuf,
    query: String,
    options: model::ListingOptions,
    cancelled: Arc<AtomicBool>,
    monitor_only: bool,
}

/// Run no more than one filesystem scan per browser tab. A later filter or
/// navigation replaces the queued request instead of spawning unbounded jobs.
fn start_listing_worker(browser: &Browser) {
    if browser.listing_running.get() {return;}
    let task=browser.listing_pending.borrow_mut().take();
    let Some(request)=task else {return;};
    browser.listing_running.set(true);
    let (sender,receiver)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // Only plain Rust filesystem data crosses the thread boundary.
        // GTK widgets must remain exclusively on the owning main thread.
        let started=Instant::now();
        let result=gio_backend::list_local_entries(&request.directory,&request.query,
            request.options,&request.cancelled);
        let _=sender.send((request,result,started.elapsed()));
    });
    let tab=browser.clone();
    glib::timeout_add_local(Duration::from_millis(35),move || {
        match receiver.try_recv() {
            Ok((request,result,elapsed)) => {
                if files_profile_enabled() && !request.monitor_only && tab.listing_generation.get()==request.generation {
                    // A single short write keeps this profiling record intact
                    // when compositor and multiple GTK clients share stderr.
                    use std::io::Write as _;
                    let record=format!("MELANIA_FILES_SCAN_MS={} path={}\n",
                        elapsed.as_millis(),request.directory.display());
                    let _=std::io::stderr().lock().write_all(record.as_bytes());
                }
                tab.listing_running.set(false);
                if tab.listing_generation.get()==request.generation {
                    match result {
                        Ok(entries) if request.monitor_only => apply_monitor_listing(&tab,&request.directory,entries),
                        Ok(entries)=>render_listing(&tab,&request.directory,entries),
                        Err(_) if request.monitor_only => refresh(&tab),
                        Err(error)=>{
                            tab.monitor_dirty.set(false);
                            tab.status.set_text(&format!("Impossibile accedere: {error}"));
                            tab.preview.set_text("La cartella non è disponibile.");
                            tab.preview_image.set_visible(false);
                            tab.visible_paths.borrow_mut().clear();
                            tab.selected_paths.borrow_mut().clear();
                            update_toolbar_selection(&tab);
                        }
                    }
                }
                start_listing_worker(&tab);
                if tab.monitor_dirty.get(){refresh_from_monitor(&tab);}
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                tab.listing_running.set(false);
                if tab.listing_pending.borrow().is_none() {
                    tab.status.set_text("Lettura cartella interrotta.");
                }
                start_listing_worker(&tab);
                glib::ControlFlow::Break
            }
        }
    });
}

/// Directory I/O never runs on GTK's event loop.
/// One coalesced thumbnail worker per tab. Rapid F5/navigation cancels the
/// obsolete request; the current worker drains and exits before a new one is
/// started. Decoding and GIO calls NEVER run on the GTK main thread.
fn start_local_thumbnail_worker(browser:&Browser) {
    if browser.thumbnail_running.get(){return;}
    let Some(request)=browser.thumbnail_pending.borrow_mut().take() else {return;};
    browser.thumbnail_running.set(true);
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    let paths:Vec<(PathBuf,u32,u32)>=request.targets.iter().map(|(path,frame)|(path.clone(),frame.width_request().max(1) as u32,frame.height_request().max(1) as u32)).collect();
    let stop=request.cancelled.clone();
    std::thread::spawn(move ||{
        let started=Instant::now();
        let mut processed=0usize;
        for (index,(path,width,height)) in paths.into_iter().enumerate() {
            if stop.load(Ordering::Acquire){break;}
            let uri=gio::File::for_path(&path).uri().to_string();
            let result=gio_backend::image_thumbnail(&uri,&stop).and_then(|mut thumb|{
                if thumb.width>width||thumb.height>height{
                    let raw=image::RgbaImage::from_raw(thumb.width,thumb.height,std::mem::take(&mut thumb.rgba))
                        .ok_or_else(||"Miniatura non valida".to_owned())?;
                    let fit=image::imageops::thumbnail(&raw,width,height);
                    thumb.width=fit.width();thumb.height=fit.height();thumb.rgba=fit.into_raw();
                }
                Ok(thumb)
            });
            processed+=1;
            if tx.send((index,result)).is_err(){break;}
        }
        if files_profile_enabled() {
            eprintln!("MELANIA_FILES_THUMBNAILS_MS={} processed={} cancelled={}",
                started.elapsed().as_millis(),processed,stop.load(Ordering::Acquire));
        }
    });
    let ui=browser.clone();
    let targets=request.targets;
    let cancelled=request.cancelled;
    let generation=request.generation;
    // The old 55 ms timer applied one thumbnail per tick: 48 pictures could
    // take >2.6 seconds to appear even when the worker had already decoded
    // them. Drain a SMALL batch each frame and yield to GTK between batches.
    glib::timeout_add_local(Duration::from_millis(16),move ||{
        for _ in 0..4 {
            match rx.try_recv(){
                Ok((index,Ok(thumbnail)))=>{
                    // Discard outdated decoded buffers without touching old tiles.
                    if !cancelled.load(Ordering::Acquire) &&
                        ui.listing_generation.get()==generation{
                        if let Some((_,frame))=targets.get(index){
                            let bytes=glib::Bytes::from_owned(thumbnail.rgba);
                            let texture=gdk::MemoryTexture::new(
                                thumbnail.width as i32,thumbnail.height as i32,
                                gdk::MemoryFormat::R8g8b8a8,&bytes,
                                thumbnail.width as usize*4);
                            let picture=Picture::new();
                            picture.set_size_request(frame.width_request(),frame.height_request());
                            picture.set_content_fit(gtk::ContentFit::Contain);
                            picture.set_paintable(Some(&texture));
                            while let Some(child)=frame.first_child(){frame.remove(&child);}
                            frame.append(&picture);
                        }
                    }
                },
                Ok((_,Err(_)))=>{},
                Err(std::sync::mpsc::TryRecvError::Empty)=>
                    return glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                    ui.thumbnail_running.set(false);
                    start_local_thumbnail_worker(&ui);
                    return glib::ControlFlow::Break;
                },
            }
        }
        glib::ControlFlow::Continue
    });
}

/// A short reading view, not a reconstruction of the editable filesystem path.
fn location_caption(directory: &Path) -> String {
    if directory == home() { return "Cartella personale".into(); }
    let Some(leaf)=directory.file_name() else { return "File system".into(); };
    let parent=directory.parent().unwrap_or_else(||Path::new("/"));
    let parent_name=if parent == home() { "Cartella personale".into() }
        else { parent.file_name().map(|name|name.to_string_lossy().into_owned())
            .unwrap_or_else(||"File system".into()) };
    format!("{parent_name}  ›  {}",leaf.to_string_lossy())
}

fn begin_location_edit(browser:&Browser) {
    // Capture the visible position before GTK moves focus into the address
    // entry. Focus restoration can otherwise scroll the selected row into
    // view and replace the position the user actually left.
    if browser.location_edit_scroll.get().is_none(){
        browser.location_edit_scroll.set(Some(browser.adjustment.value()));
    }
    browser.location_switch.set_visible_child_name("edit");
    browser.location.grab_focus();
    browser.location.select_region(0,-1);
}
fn finish_location_edit(browser:&Browser){
    if let Some(scroll)=browser.location_edit_scroll.take(){
        let was_restoring=browser.restoring_scroll.replace(true);
        browser.adjustment.set_value(scroll);
        browser.restoring_scroll.set(was_restoring);
    }
}

fn activate_local_entry(browser:&Browser,path:&Path,folder:bool){
    if folder{navigate(browser,path.to_path_buf(),true);}
    else if zip_tab::is_zip(path){(browser.open_remote)(zip_tab::uri(path));}
    else{
        let uri=gio::File::for_path(path).uri();
        match gio::AppInfo::launch_default_for_uri(&uri,None::<&gio::AppLaunchContext>){
            Ok(())=>recent_tab::record(path),
            Err(error)=>browser.status.set_text(&format!("Impossibile aprire il file: {error}")),
        }
    }
}

fn update_toolbar_selection(browser:&Browser){
    let count=browser.selected_paths.borrow().len();
    let media_selection=if count==1{browser.selected_paths.borrow().iter().next().cloned()}else{None};
    browser.media_preview.retain(media_selection.as_deref());
    for control in &browser.selection_commands{control.set_sensitive(count>0);}
    // No selection opens the current directory's properties. A multi-file
    // summary can be added later; never silently show only one of many files.
    browser.properties_action.set_sensitive(count<=1);
    browser.extract_action.set_sensitive(count==1&&browser.selected_paths.borrow().iter().next().is_some_and(|path|zip_tab::is_zip(path)&&path.is_file()));
    if std::env::var_os("MELANIA_SMOKE_FILES_TOOLBAR").is_some(){
        eprintln!("MELANIA_TOOLBAR_SELECTION count={count} actions={}",count>0);
    }
}

fn report_folder_memory(record:String){
    use std::io::Write;
    let record=format!("{record}\n");
    let _=std::io::stderr().lock().write_all(record.as_bytes());
}
fn remember_folder(browser:&Browser){
    if browser.restoring_scroll.get()||browser.location_edit_scroll.get().is_some()||!browser.search.text().is_empty(){return;}
    let state=folder_memory::ViewState::from_scroll(
        browser.view_mode.get(),browser.sort_by.get(),browser.descending.get(),browser.adjustment.value());
    browser.folder_memory.remember(&browser.current.borrow(),state);
    if state.scroll>0&&std::env::var_os("MELANIA_SMOKE_FOLDER_MEMORY").is_some(){
        report_folder_memory(format!("MELANIA_FOLDER_SCROLL_REMEMBERED view={} value={}",state.mode.key(),state.scroll));
    }
}
fn remember_explicit_folder_change(browser:&Browser){
    let saved=folder_memory::ViewState::from_scroll(browser.view_mode.get(),browser.sort_by.get(),browser.descending.get(),0.);
    browser.folder_memory.remember(&browser.current.borrow(),saved);
    browser.pending_scroll.set(0.);
    browser.restoring_scroll.set(true);
    if std::env::var_os("MELANIA_SMOKE_FOLDER_MEMORY").is_some(){
        report_folder_memory(format!("MELANIA_FOLDER_SETTINGS_SAVED view={} sort={} reverse={}",browser.view_mode.get().key(),
            saved.sort_index(),browser.descending.get()));
    }
}
fn apply_folder_state(browser:&Browser,state:folder_memory::ViewState){
    // Setting controls while navigating never fires a second refresh or
    // writes the restored preferences back as a new global default.
    browser.applying_folder_state.set(true);
    browser.view_mode.set(state.mode);
    browser.sort_by.set(state.sort);
    browser.descending.set(state.reverse);
    if let Some((_,button))=browser.view_controls.iter().find(|(mode,_)|*mode==state.mode){button.set_active(true);}
    browser.sort_control.set_selected(state.sort_index());
    browser.reverse_control.set_active(state.reverse);
    apply_files_view_layout(&browser.tiles,&browser.list_header,state.mode);
    browser.applying_folder_state.set(false);
    browser.pending_scroll.set(state.scroll as f64);
    browser.restoring_scroll.set(true);
    if std::env::var_os("MELANIA_SMOKE_FOLDER_MEMORY").is_some(){
        report_folder_memory(format!("MELANIA_FOLDER_STATE_APPLIED view={} sort={} reverse={} scroll={}",state.mode.key(),state.sort_index(),state.reverse,state.scroll));
    }
}
fn restore_folder_scroll(browser:&Browser,generation:u64){
    let state=browser.clone();
    let attempts=Rc::new(Cell::new(0));
    // The FlowBox's adjustment is reliable only after GTK has allocated the
    // actual rendered rows. Fence the callback against subsequent navigation.
    glib::timeout_add_local(Duration::from_millis(100),move ||{
        if state.listing_generation.get()!=generation{return glib::ControlFlow::Break;}
        let upper=(state.adjustment.upper()-state.adjustment.page_size()).max(0.);
        let wanted=state.pending_scroll.get().max(0.);
        attempts.set(attempts.get()+1);
        if wanted>upper+1. && attempts.get()<5{return glib::ControlFlow::Continue;}
        state.adjustment.set_value(wanted.min(upper));
        state.restoring_scroll.set(false);
        if std::env::var_os("MELANIA_SMOKE_FOLDER_MEMORY").is_some(){
            report_folder_memory(format!("MELANIA_FOLDER_SCROLL_RESTORED view={} value={:.0}",state.view_mode.get().key(),state.adjustment.value()));
        }
        glib::ControlFlow::Break
    });
}
/// Directory monitor notifications can be continuous (e.g. labwc writes a
/// log in Home). Do not clear the grid or interrupt a drag while checking it.
fn refresh_from_monitor(browser:&Browser) {
    if browser.listing_running.get() || browser.file_drag_active.get() ||
       browser.rendering_listing.get(){
        browser.monitor_dirty.set(true);
        return;
    }
    browser.monitor_dirty.set(false);
    if browser.rendered_listing.borrow().is_none(){refresh(browser);return;}
    let cancelled=Arc::new(AtomicBool::new(false));
    *browser.listing_cancel.borrow_mut()=Some(cancelled.clone());
    *browser.listing_pending.borrow_mut()=Some(ListingRequest{
        generation:browser.listing_generation.get(),
        directory:browser.current.borrow().clone(),
        query:browser.search.text().to_lowercase(),
        options:model::ListingOptions{
            show_hidden:browser.show_hidden.get(),pictures_only:browser.only_images.get(),
            sort_by:browser.sort_by.get(),descending:browser.descending.get(),
            ..Default::default()
        },
        cancelled,monitor_only:true,
    });
    start_listing_worker(browser);
}

/// GTK requires manually parented popovers to be explicitly detached.
/// In particular, closing a directory while a context menu is open must
/// not finalize a GtkButton with a GtkPopover child still attached.
fn detach_child_popovers(widget:&impl IsA<gtk::Widget>){
    let mut child=widget.first_child();
    while let Some(current)=child{
        child=current.next_sibling();
        if let Ok(popover)=current.downcast::<gtk::Popover>(){
            popover.popdown();
            if popover.parent().is_some(){popover.unparent();}
        }
    }
}
fn detach_tile_popovers(browser:&Browser){
    for (_,button) in browser.tile_buttons.borrow().iter(){detach_child_popovers(button);}
}

/// Metadata-only changes with the same ordering and icon identity update
/// labels in place; only changes that actually affect the visual grid need
/// a rebuild. A picture modified on disk must get a fresh thumbnail.
fn same_tile_layout(previous:&[model::Entry],next:&[model::Entry],view:FilesViewMode)->bool{
    previous.len()==next.len()&&previous.iter().zip(next).all(|(a,b)|{
        a.path==b.path&&a.name==b.name&&a.is_directory==b.is_directory&&
        a.is_symlink==b.is_symlink&&a.is_picture==b.is_picture&&
        (matches!(view,FilesViewMode::SmallIcons|FilesViewMode::Details|FilesViewMode::List)||
         !local_thumbnail_candidate(&b.path)||b.is_directory||b.is_symlink||
         (a.size==b.size&&a.modified==b.modified))
    })
}

fn apply_monitor_listing(browser:&Browser,dir:&Path,entries:Vec<model::Entry>){
    if browser.file_drag_active.get(){
        browser.monitor_dirty.set(true);
        return;
    }
    let previous=browser.rendered_listing.borrow_mut().take();
    if let Some(old)=previous.as_ref(){
        if same_tile_layout(old,&entries,browser.view_mode.get()){
            // A log append must not replace any tile, cancel thumbnails,
            // close the hover preview, or steal scroll/selection/focus.
            for (a,b) in old.iter().zip(&entries){
                if a.size==b.size&&a.modified==b.modified {continue;}
                if let Some((size,date))=browser.detail_cells.borrow().get(&b.path){
                    let size_text=if b.is_directory{"—".to_owned()}else{human_size(b.size)};
                    let date_text=modified_time_label(b.modified);
                    if size.text().as_str()!=size_text{size.set_text(&size_text);}
                    if date.text().as_str()!=date_text{date.set_text(&date_text);}
                }
                if browser.selected_paths.borrow().len()==1&&browser.selected.borrow().as_ref()==Some(&b.path){
                    // Refresh the displayed size without restarting active media.
                    let text=browser.preview.text();
                    let new_size=format!("Dimensione: {}",human_size(b.size));
                    let updated=text.lines().map(|line|if line.starts_with("Dimensione: "){new_size.as_str()}else{line}).collect::<Vec<_>>().join("\n");
                    if updated!=text.as_str(){browser.preview.set_text(&updated);}
                    if b.is_picture&&!b.is_directory&&browser.preview_image.is_visible(){
                        browser.preview_image.set_filename(None::<&Path>);
                        browser.preview_image.set_filename(Some(&b.path));
                    }
                }
            }
            *browser.rendered_listing.borrow_mut()=Some(entries);
            if std::env::var_os("MELANIA_SMOKE_FILES_MONITOR_STABILITY").is_some(){
                eprintln!("MELANIA_MONITOR_RETAINED_WIDGETS selected={} scroll={:.0}",browser.selected_paths.borrow().len(),browser.adjustment.value());
            }
            return;
        }
    }
    // Genuine additions/removals/renames/order changes: preserve scroll and
    // surviving selected paths, but invalidate obsolete thumbnail callbacks.
    browser.pending_scroll.set(browser.adjustment.value());
    browser.restoring_scroll.set(true);
    browser.folder_hover.hide();
    if let Some(old)=browser.thumbnail_cancel.borrow_mut().take(){old.store(true,Ordering::Release);}
    if let Some(old)=browser.thumbnail_pending.borrow_mut().take(){old.cancelled.store(true,Ordering::Release);}
    browser.listing_generation.set(browser.listing_generation.get().wrapping_add(1));
    let identities=|items:&[model::Entry]|items.iter().map(|entry|
        (entry.path.clone(),(entry.is_directory,entry.is_symlink))).collect::<std::collections::BTreeMap<_,_>>();
    let old_ids=previous.as_ref().map(|old|identities(old)).unwrap_or_default();
    let new_ids=identities(&entries);
    let survives=|path:&Path|old_ids.get(path).is_some_and(|old|new_ids.get(path)==Some(old));
    browser.selected_paths.borrow_mut().retain(|path|survives(path));
    if browser.selected.borrow().as_ref().is_some_and(|path|!survives(path)){
        *browser.selected.borrow_mut()=None;
        browser.media_preview.clear();
    }
    if browser.selection_anchor.borrow().as_ref().is_some_and(|path|!survives(path)){
        *browser.selection_anchor.borrow_mut()=None;
    }
    browser.highlighted.borrow_mut().take();
    detach_tile_popovers(browser);
    browser.tile_buttons.borrow_mut().clear();
    browser.detail_cells.borrow_mut().clear();
    while let Some(section)=browser.group_sections.first_child(){browser.group_sections.remove(&section);}
    while let Some(child)=browser.tiles.first_child(){
        if let Ok(tile)=child.downcast::<gtk::FlowBoxChild>(){browser.tiles.remove(&tile);}else{break;}
    }
    render_listing(browser,dir,entries);
}

fn refresh(browser: &Browser) {
    browser.rendered_listing.borrow_mut().take();
    browser.rendering_listing.set(false);
    browser.detail_cells.borrow_mut().clear();
    browser.monitor_dirty.set(false);
    browser.media_preview.clear();
    if !browser.restoring_scroll.get(){
        browser.pending_scroll.set(browser.adjustment.value());
        browser.restoring_scroll.set(true);
    }
    browser.folder_hover.hide();
    if let Some(old)=browser.thumbnail_cancel.borrow_mut().take(){
        old.store(true,Ordering::Release);
    }
    if let Some(pending)=browser.thumbnail_pending.borrow_mut().take(){
        pending.cancelled.store(true,Ordering::Release);
    }
    // Cancel obsolete GIO enumeration before scheduling a fresh request.
    if let Some(previous)=browser.listing_cancel.borrow_mut().take() {
        previous.store(true,Ordering::Release);
    }
    let cancelled=Arc::new(AtomicBool::new(false));
    *browser.listing_cancel.borrow_mut()=Some(cancelled.clone());
    let generation=browser.listing_generation.get().wrapping_add(1);
    browser.listing_generation.set(generation);
    let directory=browser.current.borrow().clone();
    let query=browser.search.text().to_lowercase();
    let options=model::ListingOptions {
        show_hidden: browser.show_hidden.get(),
        pictures_only: browser.only_images.get(),
        sort_by: browser.sort_by.get(),
        descending: browser.descending.get(),
        ..Default::default()
    };
    let full_path=directory.display().to_string();
    browser.location_caption.set_text(&location_caption(&directory));
    let place_icon=entry_icon(&directory,true);
    browser.location_icon.set_icon_name(Some(place_icon));
    browser.location.set_icon_from_icon_name(gtk::EntryIconPosition::Primary,Some(place_icon));
    browser.location_button.set_tooltip_text(Some(&format!("{full_path}\nModifica il percorso (Ctrl+L)")));
    // A monitor refresh must not overwrite a path the user is still typing.
    if browser.location_switch.visible_child_name().as_deref()!=Some("edit") {
        browser.location.set_text(&full_path);
    }
    let caption=directory.file_name().filter(|n|!n.is_empty())
        .map(|n|n.to_string_lossy().into_owned())
        .unwrap_or_else(||directory.display().to_string());
    if !viewing_trash(browser){
        browser.tab_title.set_text(&caption);
        // Current tab URI/path is reused for reopening and new tabs.
        browser.tab_title.set_tooltip_text(Some(&directory.display().to_string()));
    }
    // Stale rows and paths must not remain actionable while another folder
    // or search filter is loading; never allow deleting a hidden old item.
    browser.highlighted.borrow_mut().take();
    detach_tile_popovers(browser);
    browser.tile_buttons.borrow_mut().clear();
    browser.visible_paths.borrow_mut().clear();
    browser.selected_paths.borrow_mut().clear();
    *browser.selected.borrow_mut()=None;
    *browser.selection_anchor.borrow_mut()=None;
    update_toolbar_selection(browser);
    // Measure synchronous FlowBox teardown separately from the GIO scan and
    // idle-batched row renderer. An expensive clear can otherwise be hidden
    // behind a fast scan in software-rendered Mint/VirtualBox previews.
    let clear_started=Instant::now();
    while let Some(section)=browser.group_sections.first_child(){browser.group_sections.remove(&section);}
    let mut cleared_tiles=0usize;
    while let Some(child)=browser.tiles.first_child(){
        if let Ok(tile)=child.downcast::<gtk::FlowBoxChild>() {
            browser.tiles.remove(&tile);
            cleared_tiles+=1;
        } else {break;}
    }
    if files_profile_enabled() {
        eprintln!("MELANIA_FILES_CLEAR_MS={} tiles={} generation={}",
            clear_started.elapsed().as_millis(),cleared_tiles,generation);
    }
    browser.preview.set_text("Lettura della cartella in corso…");
    browser.preview_image.set_visible(false);
    browser.status.set_text("Caricamento…");
    *browser.listing_pending.borrow_mut()=Some(ListingRequest{
        generation,directory,query,options,cancelled,monitor_only:false,
    });
    start_listing_worker(browser);
}

/// GTK rows/actions are built only from the latest worker result for this tab.
fn apply_files_view_layout(tiles:&FlowBox,header:&GtkBox,mode:FilesViewMode) {
    for class in ["files-list-view","files-list-compact","files-grid-small","files-grid-medium","files-grid-large"]{
        tiles.remove_css_class(class);
    }
    header.set_visible(mode==FilesViewMode::Details);
    let (columns,column_gap,row_gap)=match mode{
        FilesViewMode::Details=>{tiles.add_css_class("files-list-view");(1,0,2)}
        FilesViewMode::List=>{tiles.add_css_class("files-list-view");tiles.add_css_class("files-list-compact");(1,0,2)}
        FilesViewMode::SmallIcons=>{tiles.add_css_class("files-grid-small");(18,4,4)}
        FilesViewMode::MediumIcons=>{tiles.add_css_class("files-grid-medium");(14,5,5)}
        FilesViewMode::LargeIcons=>{tiles.add_css_class("files-grid-large");(10,6,6)}
    };
    // Explorer-like regular compact cells, left anchored even when only a
    // few items are present. Lists still fill their full available width.
    tiles.set_homogeneous(columns!=1);
    tiles.set_halign(if columns==1{Align::Fill}else{Align::Start});
    tiles.set_hexpand(columns==1);
    tiles.set_max_children_per_line(columns);
    tiles.set_min_children_per_line(1);
    tiles.set_column_spacing(column_gap);
    tiles.set_row_spacing(row_gap);
}
fn render_listing(browser: &Browser,dir:&Path,mut entries:Vec<model::Entry>) {
    use model::grouping::{FileGroup,group_by_type};
    browser.rendering_listing.set(true);
    let mut snapshot=entries.clone();
    let grouped=browser.group_by_type.get();
    let mut group_flows=std::collections::BTreeMap::<FileGroup,FlowBox>::new();
    if grouped{
        group_by_type(&mut entries);
        let mut totals=std::collections::BTreeMap::<FileGroup,usize>::new();
        for entry in &entries{*totals.entry(FileGroup::entry(entry)).or_default()+=1;}
        for (group,count) in totals{
            let section=GtkBox::new(Orientation::Vertical,2);
            let heading=Label::new(Some(&format!("{} · {count}",group.label())));
            heading.set_xalign(0.);heading.add_css_class("files-group-heading");section.append(&heading);
            let flow=FlowBox::new();flow.set_selection_mode(gtk::SelectionMode::None);flow.set_valign(Align::Start);
            apply_files_view_layout(&flow,&browser.list_header,browser.view_mode.get());
            section.append(&flow);browser.group_sections.append(&section);
            group_flows.insert(group,flow);
        }
    }
    let rendering_started=Instant::now();
    let entry_count=entries.len();
    let caption=dir.file_name().filter(|n|!n.is_empty())
        .map(|n|n.to_string_lossy().into_owned())
        .unwrap_or_else(||dir.display().to_string());
    // A selection filtered out of this tab must not remain actionable.
    // In particular, never allow Trash/Rename to operate on a hidden stale item.
    let visible: Vec<PathBuf> = entries.iter().map(|entry| entry.path.clone()).collect();
    *browser.visible_paths.borrow_mut() = visible.clone();
    browser.selected_paths.borrow_mut().retain(|path| visible.contains(path));
    let selection_is_visible = browser.selected.borrow().as_ref()
        .is_some_and(|path| browser.selected_paths.borrow().contains(path));
    if !selection_is_visible {
        *browser.selected.borrow_mut() = browser.selected_paths.borrow().iter().next().cloned();
        browser.preview.set_text("Seleziona un elemento per visualizzarne i dettagli.");
        browser.preview_image.set_visible(false);
        browser.preview_image.set_filename(None::<&Path>);
    }
    browser.tile_buttons.borrow_mut().clear();
    update_toolbar_selection(browser);
    let mut count = 0;
    let view_mode=browser.view_mode.get();
    let list_mode=matches!(view_mode,FilesViewMode::Details|FilesViewMode::List);
    let mut thumbnail_targets:Vec<(PathBuf,GtkBox)>=Vec::new();
    let max_thumbnails=thumbnail_budget();
    // Each GTK idle slice constructs only a bounded group of entries. This
    // keeps pointer/keyboard input responsive in directories with many files.
    // An obsolete slice must never add rows to a new location or search.
    let generation=browser.listing_generation.get();
    let browser=browser.clone();
    let dir=dir.to_path_buf();
    let mut remaining=std::collections::VecDeque::from(entries);
    glib::idle_add_local(move ||{
        if browser.listing_generation.get()!=generation {
            return glib::ControlFlow::Break;
        }
        for _ in 0..24 {
            let Some(entry)=remaining.pop_front() else {break;};
        let group=FileGroup::entry(&entry);
        let type_name = file_type_label(&entry);
        let file_size = if entry.is_directory {"—".to_string()} else {human_size(entry.size)};
        let changed = modified_time_label(entry.modified);
        let thumbnail_candidate=!entry.is_directory && !entry.is_symlink &&
            local_thumbnail_candidate(&entry.path);
        let path = entry.path;
        let name = entry.name;
        count += 1;
        let folder = entry.is_directory;
        let button = Button::new();
        button.add_css_class("files-tile");
        button.set_tooltip_text(Some(&path.display().to_string()));
        if list_mode {
            // Four useful columns without changing selection, DnD, context
            // menus, default app opening or the underlying file model.
            button.add_css_class("files-list-row");
            let row = GtkBox::new(Orientation::Horizontal, 9);
            row.add_css_class("files-list-row-content");
            let name_cell = GtkBox::new(Orientation::Horizontal, 9);
            name_cell.set_hexpand(true);
            name_cell.set_halign(Align::Fill);
            let icon = Image::from_icon_name(entry_icon(&path, folder));
            icon.set_pixel_size(if view_mode==FilesViewMode::List{20}else{23});
            name_cell.append(&icon);
            let text = Label::new(Some(&name));
            text.set_xalign(0.0);
            text.set_hexpand(true);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.add_css_class("files-list-name");
            name_cell.append(&text);
            row.append(&name_cell);
            if view_mode==FilesViewMode::Details {
            let size_cell = list_heading_label(&file_size, 84, false);
            size_cell.add_css_class("files-list-meta");
            row.append(&size_cell);
            let type_cell = list_heading_label(&type_name, 124, false);
            type_cell.set_ellipsize(gtk::pango::EllipsizeMode::End);
            type_cell.add_css_class("files-list-meta");
            row.append(&type_cell);
            let changed_cell = list_heading_label(&changed, 132, false);
            changed_cell.add_css_class("files-list-meta");
            row.append(&changed_cell);
            browser.detail_cells.borrow_mut().insert(path.clone(),(size_cell,changed_cell));
            }
            button.set_child(Some(&row));
        } else {
            let stack = GtkBox::new(Orientation::Vertical, 3);
            stack.set_halign(Align::Center);
            stack.set_valign(Align::Center);
            let symbol = Image::from_icon_name(entry_icon(&path, folder));
            let (icon_size,thumb_width,thumb_height,caption_len)=match view_mode{
                FilesViewMode::SmallIcons=>(28,48,28,10i32),
                FilesViewMode::LargeIcons=>(72,96,72,16i32),
                _=>(48,64,48,13i32),
            };
            symbol.set_pixel_size(icon_size);
            symbol.add_css_class("files-icon");
            if view_mode!=FilesViewMode::SmallIcons && thumbnail_candidate && thumbnail_targets.len()<max_thumbnails {
                let placeholder=GtkBox::new(Orientation::Vertical,0);
                placeholder.set_size_request(thumb_width,thumb_height);
                placeholder.set_halign(Align::Center);
                placeholder.set_valign(Align::Center);
                placeholder.append(&symbol);
                thumbnail_targets.push((path.clone(),placeholder.clone()));
                stack.append(&placeholder);
            }else{
                stack.append(&symbol);
            }
            // Let GTK fit the real name in one or two lines instead of
            // widening an entire row for one long filename.
            let label = Label::new(Some(&name));
            label.set_max_width_chars(caption_len);
            label.set_wrap(view_mode!=FilesViewMode::SmallIcons);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_lines(if view_mode==FilesViewMode::SmallIcons{1}else{2});
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_justify(gtk::Justification::Center);
            label.add_css_class("files-name");
            stack.append(&label);
            button.set_child(Some(&stack));
        }
        if browser.selected_paths.borrow().contains(&path) {
            button.add_css_class("files-tile-selected");
        }
        browser.tile_buttons.borrow_mut().push((path.clone(), button.clone()));
        let drag=attach_drag(&button, path.clone(), browser.clone());
        let double_click=Rc::new(Cell::new(false));
        let cancel_click=double_click.clone();
        drag.connect_drag_begin(move |_,_|cancel_click.set(false));
        if folder { attach_drop(&button, Some(path.clone()), browser.clone()); }
        if folder && !entry.is_symlink && !list_mode {
            browser.folder_hover.attach(&button,path.clone(),browser.show_hidden.get());
        }
        let state = browser.clone();
        // One click selects, the second activates. Do not navigate on the first click:
        // that would make multi-selection and drag & drop difficult to use.
        let selected_path = path.clone();
        let modifiers = Rc::new(Cell::new(gdk::ModifierType::empty()));
        let modifier_capture = gtk::GestureClick::new();
        modifier_capture.set_button(gdk::BUTTON_PRIMARY);
        modifier_capture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let captured = modifiers.clone();
        let pointer_double=double_click.clone();
        modifier_capture.connect_pressed(move |gesture,count,_,_|{
            captured.set(gesture.current_event_state());
            pointer_double.set(count==2);
            // Observe only; never claim the press, because it may start DnD.
        });
        button.add_controller(modifier_capture);
        button.connect_clicked(move |_| {
            let mode = modifiers.get();
            let twice=double_click.replace(false);
            // GtkButton emits clicked only after an actual completed click,
            // not after a drag. Single click remains selection-only.
            if twice&&!mode.intersects(gdk::ModifierType::CONTROL_MASK|gdk::ModifierType::SHIFT_MASK){
                state.media_preview.suspend();
                activate_local_entry(&state,&selected_path,folder);
                return;
            }
            let mut selection = state.selected_paths.borrow_mut();
            if mode.contains(gdk::ModifierType::SHIFT_MASK) {
                let anchor = state.selection_anchor.borrow().clone();
                let visible = state.visible_paths.borrow();
                if let (Some(a), Some(b)) = (
                    visible.iter().position(|p| p == &selected_path),
                    anchor.as_ref().and_then(|p| visible.iter().position(|v| v == p))) {
                    selection.clear();
                    for p in &visible[a.min(b)..=a.max(b)] { selection.insert(p.clone()); }
                } else { selection.insert(selected_path.clone()); }
            } else if mode.contains(gdk::ModifierType::CONTROL_MASK) {
                if !selection.insert(selected_path.clone()) { selection.remove(&selected_path); }
                *state.selection_anchor.borrow_mut() = Some(selected_path.clone());
            } else {
                selection.clear();
                selection.insert(selected_path.clone());
                *state.selection_anchor.borrow_mut() = Some(selected_path.clone());
            }
            for (path, widget) in state.tile_buttons.borrow().iter() {
                if selection.contains(path) { widget.add_css_class("files-tile-selected"); }
                else { widget.remove_css_class("files-tile-selected"); }
            }
            let count = selection.len();
            *state.selected.borrow_mut() = if selection.contains(&selected_path) {
                Some(selected_path.clone())
            } else { selection.iter().next().cloned() };
            drop(selection);
            update_toolbar_selection(&state);
            if count > 1 {
                state.preview_heading.set_text(&format!("{count} elementi selezionati"));
                state.preview_icon.set_icon_name(Some("folder-multiple-symbolic"));
                state.preview_icon.set_visible(true);
                state.preview.set_text(&format!("{count} elementi selezionati · Ctrl+C/Ctrl+X, Canc o trascina per copiarli."));
                state.preview_image.set_visible(false);
                return;
            }
            if count == 0 {
                state.preview_heading.set_text("Nessun elemento selezionato");
                state.preview_icon.set_visible(false);
                state.preview.set_text("Nessun elemento selezionato.");
                state.preview_image.set_visible(false);
                return;
            }
            let metadata = fs::symlink_metadata(&selected_path).ok();
            let size = metadata.map(|m| human_size(m.len())).unwrap_or_else(|| "n/d".into());
            let excerpt = if !folder && matches!(selected_path.extension().and_then(|e| e.to_str())
                .unwrap_or("").to_ascii_lowercase().as_str(), "txt"|"md"|"rs"|"toml"|"json"|"csv") {
                use std::io::Read;
                fs::File::open(&selected_path).ok().and_then(|f| {
                    let mut bytes = Vec::new();
                    f.take(2048).read_to_end(&mut bytes).ok()?;
                    Some(String::from_utf8_lossy(&bytes).to_string())
                }).unwrap_or_default()
            } else { String::new() };
            let excerpt = if excerpt.is_empty() { String::new() }
                else { format!("\n\nANTEPRIMA TESTO\n{excerpt}") };
            state.preview_heading.set_text(&name);
            state.preview_icon.set_icon_name(Some(entry_icon(&selected_path, folder)));
            let media_clip=matches!(melania_files_core::media_preview::kind(&selected_path),
                Some(melania_files_core::media_preview::Kind::Audio|melania_files_core::media_preview::Kind::Video));
            state.preview_icon.set_visible(!is_picture(&selected_path)&&!(media_clip&&!folder));
            state.preview.set_text(&format!("Tipo: {}\nDimensione: {}\nPosizione: {}{}",
                if folder {"Cartella"} else {"File"}, size, selected_path.parent().unwrap_or(&selected_path).display(), excerpt));
            if is_picture(&selected_path) && selected_path.is_file() {
                state.preview_image.set_filename(Some(&selected_path));
                state.preview_image.set_visible(true);
            } else {
                state.preview_image.set_visible(false);
                state.preview_image.set_filename(None::<&Path>);
            }
            if !folder&&state.selected.borrow().as_ref()==Some(&selected_path){
                state.media_preview.select(&selected_path);
            }
        });
        // Nautilus-like secondary-click menu attached to the real tile.
        // Never delete permanently as a fallback when Trash is unavailable.
        let popover = gtk::Popover::new();
        popover.set_parent(&button);
        popover.set_has_arrow(false);
        let menu = GtkBox::new(Orientation::Vertical, 3);
        menu.add_css_class("files-context-menu");
        for (caption, command) in [
            ("Apri", "open"), ("Apri con…", "openwith"), ("Copia", "copy"), ("Taglia", "cut"),
            ("Aggiungi al cassetto temporaneo", "drawer"),
            ("Rinomina…", "rename"), ("Sposta nel Cestino", "trash"),
            ("Proprietà", "properties")
        ] {
            let entry = Button::with_label(caption);
            entry.add_css_class("files-context-entry");
            let state = browser.clone();
            let target = path.clone();
            let pop = popover.downgrade();
            entry.connect_clicked(move |_| {
                if !state.selected_paths.borrow().contains(&target) {
                    let mut selected=state.selected_paths.borrow_mut();
                    selected.clear();
                    selected.insert(target.clone());
                }
                *state.selected.borrow_mut() = Some(target.clone());
                update_toolbar_selection(&state);
                if let Some(pop)=pop.upgrade(){pop.popdown();}
                match command {
                    "open" => activate_local_entry(&state,&target,target.is_dir()),
                    "openwith" => open_with_dialog(&target),
                    "copy" => state.copy_action.emit_clicked(),
                    "cut" => state.cut_action.emit_clicked(),
                    "drawer" => state.drawer.add_paths(state.selected_paths.borrow().iter().cloned().collect(),state.status.clone()),
                    "rename" => { state.rename_field.set_text(&target.file_name().unwrap_or_default().to_string_lossy()); state.rename_field.grab_focus(); },
                    "trash" => state.trash_action.emit_clicked(),
                    "properties" => show_properties(&target),
                    _ => (),
                }
            });
            menu.append(&entry);
        }
        popover.set_child(Some(&menu));
        let secondary_click = gtk::GestureClick::new();
        secondary_click.set_button(gdk::BUTTON_SECONDARY);
        let pop = popover.clone();
        let state = browser.clone();
        let selection = path.clone();
        secondary_click.connect_pressed(move |_, _, _, _| {
            // Right-click on a selected tile preserves its multi-selection.
            // Right-click elsewhere selects only that tile before opening actions.
            if !state.selected_paths.borrow().contains(&selection) {
                let mut selected=state.selected_paths.borrow_mut();
                selected.clear();
                selected.insert(selection.clone());
            }
            *state.selected.borrow_mut() = Some(selection.clone());
            update_toolbar_selection(&state);
            for (path, widget) in state.tile_buttons.borrow().iter() {
                if state.selected_paths.borrow().contains(path) { widget.add_css_class("files-tile-selected"); }
                else { widget.remove_css_class("files-tile-selected"); }
            }
            pop.popup();
        });
        button.add_controller(secondary_click);
        if let Some(flow)=group_flows.get(&group){flow.insert(&button,-1);}else{browser.tiles.insert(&button,-1);}
        }
        if !remaining.is_empty() {
            return glib::ControlFlow::Continue;
        }
    *browser.rendered_listing.borrow_mut()=Some(std::mem::take(&mut snapshot));
    browser.rendering_listing.set(false);
    restore_folder_scroll(&browser,generation);
    if std::env::var_os("MELANIA_SMOKE_FILES_VIEW").is_some(){
        eprintln!("MELANIA_FILES_VIEW_RENDERED mode={} count={count}",view_mode.key());
    }
    if std::env::var_os("MELANIA_SMOKE_FILES_GRID").is_some(){
        let state=browser.clone();
        glib::timeout_add_local_once(Duration::from_millis(220),move ||{
            if generation!=state.listing_generation.get()||!state.scroll.is_mapped(){return;}
            let Some(root)=state.scroll.root().and_then(|r|r.downcast::<gtk::Window>().ok())else{return;};
            let mut geometry=Vec::new();
            for (_,button) in state.tile_buttons.borrow().iter().take(32){
                let Some(rect)=button.compute_bounds(&root)else{continue;};
                geometry.push(format!("{}:{}:{}:{}",(rect.x()+rect.width()/2.) as i32,
                    (rect.y()+rect.height()/2.) as i32,rect.width() as i32,rect.height() as i32));
            }
            use std::io::Write as _;
            let msg=format!("MELANIA_GRID_GEOMETRY mode={} count={} boxes={}\n",view_mode.key(),count,geometry.join(","));
            let _=std::io::stderr().lock().write_all(msg.as_bytes());
        });
    }
    let queued_thumbnails=thumbnail_targets.len();
    if !list_mode && !thumbnail_targets.is_empty() {
        let cancelled=Arc::new(AtomicBool::new(false));
        *browser.thumbnail_cancel.borrow_mut()=Some(cancelled.clone());
        *browser.thumbnail_pending.borrow_mut()=Some(LocalThumbnailRequest{
            generation:browser.listing_generation.get(),targets:std::mem::take(&mut thumbnail_targets),cancelled,
        });
        start_local_thumbnail_worker(&browser);
    }
    if browser.selected_paths.borrow().is_empty() {
        browser.preview_heading.set_text(&caption);
        browser.preview_icon.set_icon_name(Some(entry_icon(&dir,true)));
        if std::env::var_os("MELANIA_SMOKE_FILES_PLACES").is_some(){eprintln!("MELANIA_CURRENT_FOLDER_ICON={} path={}",entry_icon(&dir,true),dir.display());}
        browser.preview_icon.set_visible(true);
        browser.preview_image.set_visible(false);
        browser.preview_image.set_filename(None::<&Path>);
        browser.preview.set_text(&format!(
            "Cartella · {} elementi\nPosizione: {}", count, dir.display()
        ));
    }
    browser.status.set_text(&format!("{count} elementi visibili · Melania Files"));
    if std::env::var_os("MELANIA_SMOKE_FILES_GROUPS").is_some(){
        eprintln!("MELANIA_FILES_GROUPS enabled={grouped} groups={} count={count}",group_flows.len());
    }
    // Renderer diagnostics share a redirected stderr with compositor logs.
    // Format a whole line and issue one write to prevent torn metrics.
    if files_profile_enabled() {
        use std::io::Write as _;
        let line=format!("MELANIA_FILES_RENDER_MS={} entries={} thumbnails_queued={} software_budget={}\n",
            rendering_started.elapsed().as_millis(),entry_count,queued_thumbnails,max_thumbnails);
        let _=std::io::stderr().write_all(line.as_bytes());
    }
    // CI-only proof that a real worker result reached the GTK renderer.
    if std::env::var_os("MELANIA_SMOKE_FILES_TYPE_FILTER").is_some(){
        eprintln!("MELANIA_FILES_TYPE_FILTER_RENDERED count={count} query_chars={}",browser.search.text().chars().count());
    }
    if std::env::var_os("MELANIA_SMOKE_FILES_LISTING").is_some() {
        use std::io::Write as _;
        let line=format!("MELANIA_FILES_LISTING_READY count={count}\n");
        let _=std::io::stderr().write_all(line.as_bytes());
    }
    if browser.monitor_dirty.get(){refresh_from_monitor(&browser);}
    glib::ControlFlow::Break
    });
}

// Both real folders and virtual Trash are locations in the tab history.
#[derive(Clone,Debug,PartialEq,Eq)]
enum Place { Local(PathBuf), Trash }
fn viewing_trash(browser:&Browser)->bool{
    browser.place_stack.upgrade().is_some_and(|stack|stack.visible_child_name().as_deref()==Some("trash"))
}
fn current_place(browser:&Browser)->Place{
    if viewing_trash(browser){Place::Trash}else{Place::Local(browser.current.borrow().clone())}
}
fn record_place(browser:&Browser){
    let mut history=browser.back.borrow_mut();
    history.push(current_place(browser));
    if history.len()>100{history.remove(0);}
    browser.forward.borrow_mut().clear();
}
fn show_trash(browser:&Browser,keep_history:bool){
    if viewing_trash(browser){return;}
    if keep_history{record_place(browser);}
    remember_folder(browser);
    browser.media_preview.suspend();
    browser.folder_hover.hide();
    let Some(stack)=browser.place_stack.upgrade()else{return;};
    browser.place_request.set(browser.place_request.get().wrapping_add(1));
    stack.set_visible_child_name("trash");
    browser.tab_title.set_text("Cestino");
    browser.tab_title.set_tooltip_text(Some(trash_tab::URI));
    if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").is_some(){
        eprintln!("MELANIA_FILES_TRASH_WINDOW_PRESENTED");
    }
}
fn navigate_history(browser:&Browser,backwards:bool){
    let target=if backwards{browser.back.borrow_mut().pop()}else{browser.forward.borrow_mut().pop()};
    let Some(target)=target else{return;};
    let previous=current_place(browser);
    if backwards{browser.forward.borrow_mut().push(previous);}else{browser.back.borrow_mut().push(previous);}
    match target{
        Place::Local(path)=>navigate(browser,path,false),
        Place::Trash=>show_trash(browser,false),
    }
}
fn navigate(browser: &Browser, target: PathBuf, keep_history: bool) {
    // Never synchronously stat a slow FUSE/GVfs-backed path on GTK's main loop.
    // The cancellable GIO listing worker reports inaccessible/non-folder paths.
    browser.place_request.set(browser.place_request.get().wrapping_add(1));
    let previous = browser.current.borrow().clone();
    let from_trash=viewing_trash(browser);
    if target==previous {
        if from_trash{
            if keep_history{record_place(browser);}
            if let Some(stack)=browser.place_stack.upgrade(){stack.set_visible_child_name("local");}
            let title=target.file_name().filter(|name|!name.is_empty()).map(|name|name.to_string_lossy().into_owned()).unwrap_or_else(||target.display().to_string());
            browser.tab_title.set_text(&title);
            browser.tab_title.set_tooltip_text(Some(&target.display().to_string()));
            update_sidebar_location(browser);
            browser.scroll.grab_focus();
        }
        finish_location_edit(browser);return;
    }
    if let Some(scroll)=browser.location_edit_scroll.take(){
        if browser.search.text().is_empty(){
            browser.folder_memory.remember(&previous,folder_memory::ViewState::from_scroll(
                browser.view_mode.get(),browser.sort_by.get(),browser.descending.get(),scroll));
        }
    }else{remember_folder(browser);}
    browser.location_switch.set_visible_child_name("browse");
    if keep_history{record_place(browser);}
    if let Some(stack)=browser.place_stack.upgrade(){stack.set_visible_child_name("local");}
    let default=melania_config::load().unwrap_or_default().files_view_mode;
    let remembered=browser.folder_memory.get(&target).unwrap_or_else(||folder_memory::ViewState::fallback(default));
    *browser.current.borrow_mut() = target;
    update_sidebar_location(browser);
    apply_folder_state(browser,remembered);
    *browser.selected.borrow_mut() = None;
    browser.selected_paths.borrow_mut().clear();
    *browser.selection_anchor.borrow_mut() = None;
    browser.preview.set_text("Seleziona un file per visualizzarne i dettagli.");
    browser.preview_image.set_visible(false);
    browser.preview_image.set_filename(None::<&std::path::Path>);
    // Clearing the old search must not schedule a SECOND scan 150ms later.
    browser.search_revision.set(browser.search_revision.get().wrapping_add(1));
    browser.suppress_search_refresh.set(true);
    browser.search.set_text("");
    browser.suppress_search_refresh.set(false);
    refresh(browser);
    watch_directory(browser);
    browser.scroll.grab_focus();
}

/// The GTK icon theme resolves these to Melania's compact 16–24 px
/// vector navigation icons (with the distro icon theme as a fallback).
/// Dedicated outline artwork has an explicit ink color, independent of GTK's
/// symbolic recoloring or the alternate bundled icon theme. The standard
/// names remain the fallback when the selected pack is not installed.
fn files_toolbar_icon_name(standard: &str) -> String {
    let action=match standard {
        "go-previous-symbolic"=>"back", "go-next-symbolic"=>"forward", "go-up-symbolic"=>"up",
        "folder-symbolic"=>"folder", "system-search-symbolic"=>"search", "list-add-symbolic"=>"new",
        "edit-copy-symbolic"=>"copy", "edit-paste-symbolic"=>"paste", "edit-cut-symbolic"=>"cut",
        "document-edit-symbolic"=>"rename", "user-trash-symbolic"=>"trash",
        "view-sort-ascending-symbolic"=>"sort", "view-list-symbolic"=>"view", "view-more-symbolic"=>"more",
        "view-refresh-symbolic"=>"refresh", "document-properties-symbolic"=>"properties", "utilities-terminal-symbolic"=>"terminal",
        "archive-create-symbolic"=>"compress", "archive-extract-symbolic"=>"extract",
        "edit-undo-symbolic"=>"undo", "edit-redo-symbolic"=>"redo",
        _=>return standard.to_owned(),
    };
    let prefs=melania_config::load().unwrap_or_default();
    let tone=if prefs.high_contrast {"contrast"} else if prefs.appearance_theme()=="dark" {"dark"} else {"light"};
    let name=format!("melania-files-{action}-{tone}");
    if gdk::Display::default().is_some_and(|display| gtk::IconTheme::for_display(&display).has_icon(&name)) {
        name
    } else { standard.to_owned() }
}
fn files_toolbar_icon(standard: &str) -> Image {
    let image=Image::from_icon_name(&files_toolbar_icon_name(standard));
    image.set_pixel_size(22);
    image.add_css_class("files-toolbar-glyph");
    image
}

fn navigation_icon_button(icon_name: &str, tooltip: &str) -> Button {
    let button=Button::new();
    button.add_css_class("files-nav-button");
    let image=files_toolbar_icon(icon_name);
    button.set_child(Some(&image));
    button.set_tooltip_text(Some(tooltip));
    button
}

/// Keep icons for primary commands and readable labels for menu items.
fn file_command_button(title: &str, icon_name: &str, tooltip: &str, show_label: bool) -> Button {
    let button=Button::new();
    let image=files_toolbar_icon(icon_name);
    if show_label {
        let row=GtkBox::new(Orientation::Horizontal, 8);
        row.append(&image);row.append(&Label::new(Some(title)));button.set_child(Some(&row));
    } else {button.set_child(Some(&image));}
    button.add_css_class("files-command");
    if !show_label {button.add_css_class("files-command-icon");}
    button.set_tooltip_text(Some(tooltip));
    button
}

// Sidebar places use the same original full-color semantic artwork as
// the desktop and the file grid, not the generic symbolic toolbar masks.
fn sidebar_place_name(label:&str)->&'static str {
    match label {
        "Home"=>"user-home",
        "Scrivania"=>"folder-desktop",
        "Documenti"=>"folder-documents",
        "Immagini"=>"folder-pictures",
        "Download"=>"folder-download",
        "Musica"=>"folder-music",
        "Video"=>"folder-videos",
        "File system"=>"drive-harddisk",
        _=>"folder-favorites",
    }
}

fn sidebar_place_fallback(name:&str)->&'static [u8]{
    match name {
        "user-home"=>include_bytes!("../../branding/Melania/64x64/places/user-home.png"),
        "folder-desktop"=>include_bytes!("../../branding/Melania/64x64/places/user-desktop.png"),
        "folder-documents"=>include_bytes!("../../branding/Melania/64x64/places/folder-documents.png"),
        "folder-pictures"=>include_bytes!("../../branding/Melania/64x64/places/folder-pictures.png"),
        "folder-download"=>include_bytes!("../../branding/Melania/64x64/places/folder-download.png"),
        "folder-music"=>include_bytes!("../../branding/Melania/64x64/places/folder-music.png"),
        "folder-videos"=>include_bytes!("../../branding/Melania/64x64/places/folder-videos.png"),
        "drive-harddisk"=>include_bytes!("../../branding/Melania/64x64/devices/drive-harddisk.png"),
        "user-trash"=>include_bytes!("../../branding/Melania/64x64/places/user-trash.png"),
        "user-trash-full"=>include_bytes!("../../branding/Melania/64x64/places/user-trash-full.png"),
        "document-open-recent"=>include_bytes!("../../branding/Melania/64x64/places/folder-recent.png"),
        "network-server"=>include_bytes!("../../branding/Melania/64x64/places/network-server.png"),
        _=>include_bytes!("../../branding/Melania/64x64/places/folder-favorites.png"),
    }
}

fn set_sidebar_place_art(icon:&Image,name:&str) {
    let prefs=melania_config::load().unwrap_or_default();
    let selected=melania_config::resolved_icon_theme(&prefs);
    let known_theme=melania_config::ICON_THEMES.contains(&selected);
    if known_theme && gdk::Display::default().is_some_and(|display|gtk::IconTheme::for_display(&display).has_icon(name)){
        icon.set_icon_name(Some(name));
    }else if let Ok(texture)=gdk::Texture::from_bytes(&glib::Bytes::from_static(sidebar_place_fallback(name))){
        icon.set_paintable(Some(&texture));
    }else{icon.set_icon_name(Some(name));}
    icon.set_pixel_size(26);
}
fn sidebar_place_icon(name:&str)->Image {
    let icon=Image::new();
    icon.add_css_class("files-place-color-icon");
    set_sidebar_place_art(&icon,name);
    icon
}

fn update_sidebar_location(browser:&Browser){
    let current=browser.current.borrow();
    let mut matched=false;
    browser.place_buttons.borrow_mut().retain(|(target,weak)|{
        let Some(button)=weak.upgrade()else{return false;};
        let active=!matched&&*target==*current;
        if active{button.add_css_class("files-place-active");matched=true;}else{button.remove_css_class("files-place-active");}
        true
    });
}
fn navigate_place(browser:&Browser,target:PathBuf){
    navigate_place_with_status(browser,target,browser.status.clone());
}
fn navigate_place_with_status(browser:&Browser,target:PathBuf,status:Label){
    let ticket=browser.place_request.get().wrapping_add(1);browser.place_request.set(ticket);
    let state=browser.clone();
    gio::File::for_path(&target).query_info_async("standard::type",gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,None::<&gio::Cancellable>,move |result|{
            if state.place_request.get()!=ticket{return;}
            match result{
                Ok(info) if info.file_type()==gio::FileType::Directory=>{
                    navigate(&state,target.clone(),true);
                    if std::env::var_os("MELANIA_SMOKE_FILES_PLACES").is_some(){eprintln!("MELANIA_PLACE_NAVIGATED={} icon={}",target.display(),entry_icon(&target,true));}
                }
                _=>{
                    status.set_text(&format!("Cartella non disponibile: {}",target.display()));
                    if std::env::var_os("MELANIA_SMOKE_FILES_PLACES").is_some(){eprintln!("MELANIA_PLACE_MISSING={}",target.display());}
                },
            }
        });
}

fn navigation_button_with_icon(label: &str, target: PathBuf, browser: &Browser, forced_icon: Option<&str>) -> Button {
    let button = Button::new();
    let row = GtkBox::new(Orientation::Horizontal, 9);
    let icon=sidebar_place_icon(forced_icon.unwrap_or_else(||sidebar_place_name(label)));
    row.append(&icon);
    let caption = Label::new(Some(label));
    caption.set_xalign(0.0);
    row.append(&caption);
    button.set_child(Some(&row));
    let state=browser.clone();
    let target_for_navigation=target.clone();
    button.set_tooltip_text(Some(&target.display().to_string()));
    browser.place_buttons.borrow_mut().push((target.clone(),button.downgrade()));
    button.connect_clicked(move |_|navigate_place(&state,target_for_navigation.clone()));
    report_place_geometry(label,&button);
    update_sidebar_location(browser);
    if target.is_dir() { attach_drop(&button, Some(target), browser.clone()); }
    button
}

fn report_place_geometry(label:&str,button:&Button){
    if std::env::var_os("MELANIA_SMOKE_FILES_PLACES").is_none(){return;}
    let label=label.replace(' ',"_");
    button.connect_map(move |button|{
        let weak=button.downgrade();let label=label.clone();
        glib::timeout_add_local_once(Duration::from_millis(180),move ||{
            if let Some(button)=weak.upgrade(){
                if let Some(root)=button.root().and_then(|root|root.downcast::<gtk::Window>().ok()){
                    if let Some(rect)=button.compute_bounds(&root){
                        eprintln!("MELANIA_PLACE_GEOMETRY {} {} {}",label,(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                    }
                }
            }
        });
    });
}

fn navigation_button(label: &str, target: PathBuf, browser: &Browser) -> Button {
    navigation_button_with_icon(label, target, browser, None)
}

fn repaint_favorites(browser: &Browser) {
    let container = browser.favorites_box.clone();
    while let Some(child) = container.first_child() { container.remove(&child); }
    let label = Label::new(Some("PREFERITI"));
    label.add_css_class("files-sidebar-heading");
    label.set_xalign(0.0);
    container.append(&label);
    for path in browser.bookmarks.borrow().paths().iter() {
        if !path.is_dir() { continue; }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        container.append(&navigation_button_with_icon(&name, path.clone(), browser, Some("folder-favorites")));
    }
}

/// Explicit, non-destructive import of local GTK/Nautilus folder bookmarks.
/// Remote URIs are deliberately skipped until the browser becomes gio::File-based.
fn import_nautilus_bookmarks(browser: &Browser) {
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|s|!s.is_empty())
        .map(PathBuf::from).unwrap_or_else(||home().join(".config"));
    let mut imported=0usize;
    let mut skipped_remote=0usize;
    let mut bookmarks=browser.bookmarks.borrow_mut();
    for version in ["gtk-3.0","gtk-4.0"] {
        let source=config.join(version).join("bookmarks");
        let Ok(bytes)=fs::read(&source) else {continue;};
        if bytes.len()>128*1024 {continue;}
        let Ok(content)=String::from_utf8(bytes) else {continue;};
        for line in content.lines().take(500) {
            let Some(uri)=line.split_whitespace().next() else {continue;};
            if uri.starts_with('#') {continue;}
            if !uri.starts_with("file://") {skipped_remote+=1;continue;}
            let Some(path)=gio::File::for_uri(uri).path() else {continue;};
            if let Ok(true)=bookmarks.add(&path) {imported+=1;}
        }
    }
    let result=if imported>0 {
        model::bookmarks_path().and_then(|path|bookmarks.write_to(&path))
    } else {Ok(())};
    drop(bookmarks);
    match result {
        Ok(()) => {
            repaint_favorites(browser);
            browser.status.set_text(&format!(
                "Importati {imported} preferiti locali da Nautilus/GTK. URI remoti saltati: {skipped_remote}."
            ));
        }
        Err(error) => browser.status.set_text(&format!(
            "Importazione non salvata: {error}; ricontrollare i preferiti prima di chiudere."
        )),
    }
}

/// Numbered batch rename keeps Melania's browser UI and delegates all
/// filesystem mutations to the same Linux atomic no-replace primitive used by
/// single-file rename. A preview is shown before any operation.
fn open_batch_rename_dialog(browser: &Browser) {
    let sources: Vec<PathBuf> = browser.selected_paths.borrow().iter().cloned().collect();
    if sources.len() < 2 || sources.len() > 500 {
        browser.status.set_text("Seleziona da 2 a 500 elementi (Ctrl o Maiusc) per la rinomina multipla.");
        return;
    }
    let window = gtk::Window::builder()
        .title("Rinomina multipla — Melania Files")
        .default_width(560).default_height(440).build();
    let outer = GtkBox::new(Orientation::Vertical, 10);
    outer.set_margin_top(16);
    outer.set_margin_bottom(16);
    outer.set_margin_start(16);
    outer.set_margin_end(16);
    let caption = Label::new(Some(&format!("{} elementi selezionati · anteprima prima della conferma", sources.len())));
    caption.set_xalign(0.0);
    outer.append(&caption);
    let prefix = Entry::builder().placeholder_text("Prefisso (es. Fattura)").build();
    prefix.set_text("File");
    outer.append(&prefix);
    let start = gtk::SpinButton::with_range(1.0, 999_999.0, 1.0);
    start.set_value(1.0);
    start.set_tooltip_text(Some("Numero iniziale"));
    outer.append(&start);
    let listing = Label::new(None);
    listing.set_xalign(0.0);
    listing.set_yalign(0.0);
    listing.set_wrap(true);
    listing.set_selectable(true);
    let scroll = ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_child(Some(&listing));
    outer.append(&scroll);
    let feedback = Label::new(Some("Le estensioni vengono preservate; nessun file sarà sovrascritto."));
    feedback.set_wrap(true);
    feedback.set_xalign(0.0);
    outer.append(&feedback);
    let buttons = GtkBox::new(Orientation::Horizontal, 8);
    buttons.set_halign(Align::End);
    let cancel = Button::with_label("Annulla");
    let apply = Button::with_label("Rinomina");
    apply.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&apply);
    outer.append(&buttons);
    window.set_child(Some(&outer));
    let cancel_window = window.clone();
    cancel.connect_clicked(move |_| cancel_window.close());
    let update = {
        let sources = sources.clone();
        let prefix = prefix.clone();
        let start = start.clone();
        let listing = listing.clone();
        let apply = apply.clone();
        Rc::new(move || {
            let name = prefix.text().to_string();
            match nautilus::batch_rename_plan(&sources, &name, start.value_as_int() as u32) {
                Ok(plan) => {
                    let shown = plan.iter().take(25)
                        .map(|(old,new)| format!("{}  →  {}",
                            old.file_name().unwrap_or_default().to_string_lossy(),
                            new.file_name().unwrap_or_default().to_string_lossy()))
                        .collect::<Vec<_>>().join("\n");
                    listing.set_text(&format!("{shown}{}", if plan.len()>25 { "\n… altri elementi" } else { "" }));
                    apply.set_sensitive(true);
                }
                Err(error) => {
                    listing.set_text(&format!("Impossibile applicare questa rinomina: {error}"));
                    apply.set_sensitive(false);
                }
            }
        })
    };
    update();
    let on_prefix = update.clone();
    prefix.connect_changed(move |_| on_prefix());
    let on_start = update.clone();
    start.connect_value_changed(move |_| on_start());
    let done_window = window.clone();
    let done_state = browser.clone();
    apply.connect_clicked(move |button| {
        let name = prefix.text().to_string();
        let number = start.value_as_int() as u32;
        // Re-plan after the confirmation to detect deleted sources or names
        // that another process created while the preview window was open.
        if let Err(error) = nautilus::batch_rename_plan(&sources, &name, number) {
            feedback.set_text(&format!("Rinomina non avviata: {error}"));
            return;
        }
        button.set_sensitive(false);
        cancel.set_sensitive(false);
        feedback.set_text("Rinomina in corso…");
        let paths = sources.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let result = model::batch_rename::rename_numbered(&paths, &name, number,
                |source, destination| {
                    let filename = destination.file_name().and_then(|s| s.to_str())
                        .ok_or_else(||std::io::Error::new(std::io::ErrorKind::InvalidInput,"Nome destinazione non valido"))?;
                    transfer::rename_local(source, filename).map(|_| ())
                });
            let _ = tx.send(result);
        });
        let state = done_state.clone();
        let dialog = done_window.clone();
        let feedback = feedback.clone();
        let apply = button.clone();
        let cancel = cancel.clone();
        glib::timeout_add_local(Duration::from_millis(40), move || match rx.try_recv() {
            Ok(Ok(count)) => {
                refresh(&state);
                state.status.set_text(&format!("{count} elementi rinominati senza sovrascritture."));
                dialog.close();
                glib::ControlFlow::Break
            }
            Ok(Err(error)) => {
                feedback.set_text(&format!("Rinomina interrotta: {error}"));
                state.status.set_text(&format!("Controlla il risultato della rinomina multipla: {error}"));
                apply.set_sensitive(true);
                cancel.set_sensitive(true);
                refresh(&state);
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                feedback.set_text("La procedura di rinomina è terminata senza risposta. Verifica i file.");
                cancel.set_sensitive(true);
                glib::ControlFlow::Break
            }
        });
    });
    window.present();
}

fn file_tab(start_dir: PathBuf, shared_pending: Rc<RefCell<Option<PendingTransfer>>>,
            shared_drawer: Rc<temporary_drawer::Shared>, tab_title: Label, open_remote: Rc<dyn Fn(String)>,initial_trash:bool) -> GtkBox {
    let root=GtkBox::new(Orientation::Vertical,0);
    let page=GtkBox::new(Orientation::Vertical,0);
    let place_stack=gtk::Stack::new();
    place_stack.set_vexpand(true);
    place_stack.set_hexpand(true);
    place_stack.set_hhomogeneous(false);
    place_stack.set_vhomogeneous(false);
    place_stack.add_named(&root,Some("local"));
    page.append(&place_stack);
    let toolbar = GtkBox::new(Orientation::Horizontal, 6);
    toolbar.add_css_class("files-toolbar");toolbar.add_css_class("files-win11-navigation");
    // The application icon belongs to the top-level shell, not the location bar.
    let back = navigation_icon_button("go-previous-symbolic", "Indietro (Alt+←)");
    let forward = navigation_icon_button("go-next-symbolic", "Avanti (Alt+→)");
    let up = navigation_icon_button("go-up-symbolic", "Cartella superiore (Alt+↑)");
    let home_button=Button::with_label("Vai alla cartella personale");
    let refresh_button=file_command_button("Aggiorna","view-refresh-symbolic","Aggiorna (F5)",false);
    toolbar.append(&back);
    toolbar.append(&forward);
    toolbar.append(&up);
    let location=Entry::builder().placeholder_text("Digita un percorso o un indirizzo").build();
    location.set_hexpand(true);
    location.set_width_chars(12);
    location.set_icon_from_icon_name(gtk::EntryIconPosition::Primary,Some(&files_toolbar_icon_name("folder-symbolic")));
    location.add_css_class("files-win11-address");
    let location_switch=gtk::Stack::new();
    location_switch.set_hexpand(true);
    location_switch.set_hhomogeneous(false);
    let location_button=Button::new();
    location_button.add_css_class("files-location-display");
    location_button.set_tooltip_text(Some("Modifica il percorso (Ctrl+L)"));
    location_button.set_focus_on_click(false);
    let location_row=GtkBox::new(Orientation::Horizontal,8);
    let location_icon=Image::from_icon_name(entry_icon(&start_dir,true));
    location_icon.set_pixel_size(18);
    location_row.append(&location_icon);
    let location_caption=Label::new(None);
    location_caption.set_xalign(0.0);
    location_caption.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    location_caption.set_max_width_chars(28);
    location_caption.set_hexpand(true);
    location_row.append(&location_caption);
    location_button.set_child(Some(&location_row));
    location_switch.add_named(&location_button,Some("browse"));
    location_switch.add_named(&location,Some("edit"));
    location_switch.set_visible_child_name("browse");
    toolbar.append(&location_switch);

    let search=Entry::builder().placeholder_text("Cerca nella cartella").build();
    search.set_width_chars(13);
    search.set_max_width_chars(17);
    search.set_icon_from_icon_name(gtk::EntryIconPosition::Primary,Some(&files_toolbar_icon_name("system-search-symbolic")));
    search.add_css_class("files-win11-search");
    search.set_tooltip_text(Some("Cerca nella cartella (Ctrl+F)"));
    toolbar.append(&search);
    // Native counterparts of the executable UX Lab's view/inspector controls.
    // They are ordinary GTK widgets; no custom compositor support required.
    let folder_memory=folder_memory::Store::shared();
    let default=melania_config::load().unwrap_or_default().files_view_mode;
    let initial_folder_state=folder_memory.get(&start_dir).unwrap_or_else(||folder_memory::ViewState::fallback(default));
    let initial_view=initial_folder_state.mode;
    let view_options=[
        (FilesViewMode::SmallIcons,"Icone piccole","Ctrl+1"),
        (FilesViewMode::MediumIcons,"Icone medie","Ctrl+2"),
        (FilesViewMode::LargeIcons,"Icone grandi","Ctrl+3"),
        (FilesViewMode::List,"Elenco","Ctrl+4"),
        (FilesViewMode::Details,"Dettagli","Ctrl+5"),
    ].into_iter().map(|(mode,label,shortcut)|{
        let button=CheckButton::with_label(label);
        button.set_tooltip_text(Some(shortcut));
        (mode,button)
    }).collect::<Vec<_>>();
    for (_,button) in view_options.iter().skip(1){button.set_group(Some(&view_options[0].1));}
    if let Some((_,button))=view_options.iter().find(|(mode,_)|*mode==initial_view){button.set_active(true);}

    let inspector_toggle = gtk::ToggleButton::with_label("Pannello dettagli");
    inspector_toggle.set_active(true);
    inspector_toggle.set_tooltip_text(Some("Mostra o nasconde il pannello dettagli"));

    let hidden_toggle = CheckButton::with_label("Nascosti");
    hidden_toggle.set_tooltip_text(Some("Mostra file nascosti (nomi che iniziano con punto)"));

    let images_toggle = CheckButton::with_label("Foto");
    images_toggle.set_tooltip_text(Some("Mostra solo immagini e cartelle"));

    let sort = gtk::DropDown::from_strings(&["Nome", "Data", "Dimensione", "Tipo"]);
    sort.set_selected(initial_folder_state.sort_index());
    sort.set_tooltip_text(Some("Ordina elementi, mantenendo le cartelle all'inizio"));

    let recursive_search_button = Button::with_label("Cerca nelle sottocartelle…");
    recursive_search_button.set_tooltip_text(Some("Ricerca per nome fino a 150 risultati / 120 cartelle; non segue collegamenti"));
    let reverse = CheckButton::with_label("Inverti");
    reverse.set_active(initial_folder_state.reverse);

    let mark = Button::with_label("☆ Preferito");
    mark.set_tooltip_text(Some("Aggiungi la cartella corrente ai preferiti"));

    let import_bookmarks = Button::with_label("Importa preferiti Nautilus");
    import_bookmarks.set_tooltip_text(Some("Importa soltanto cartelle locali dai preferiti GTK; non cambia i preferiti di Nautilus"));
    let unmark = Button::with_label("− Preferito");
    unmark.set_tooltip_text(Some("Rimuovi la cartella corrente dai preferiti"));

    // Leave common file actions one click away; keep the other commands
    // in the keyboard-accessible overflow instead of a crowded ribbon.
    let actions = GtkBox::new(Orientation::Horizontal, 3);
    actions.add_css_class("files-actions");actions.add_css_class("files-win11-commandbar");
    let actions_scroll = ScrolledWindow::new();
    actions_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    actions_scroll.set_child(Some(&actions));

    let new_menu = gtk::MenuButton::new();
    new_menu.add_css_class("files-command");
    new_menu.set_tooltip_text(Some("Crea una cartella, un file vuoto o da modello"));
    let new_label = GtkBox::new(Orientation::Horizontal, 6);
    new_label.append(&files_toolbar_icon("list-add-symbolic"));
    new_label.append(&Label::new(Some("Nuovo")));
    new_menu.set_child(Some(&new_label));
    let new_choices = GtkBox::new(Orientation::Vertical, 6);
    new_choices.add_css_class("files-command-menu");
    let new_popover = gtk::Popover::new();
    new_popover.set_child(Some(&new_choices));
    new_menu.set_popover(Some(&new_popover));
    actions.append(&new_menu);

    let sort_menu = gtk::MenuButton::new();
    sort_menu.add_css_class("files-command");
    sort_menu.set_tooltip_text(Some("Ordina i file"));
    sort_menu.add_css_class("files-command-icon");
    sort_menu.set_child(Some(&files_toolbar_icon("view-sort-ascending-symbolic")));
    let sort_choices = GtkBox::new(Orientation::Vertical, 7);
    sort_choices.add_css_class("files-command-menu");
    let sort_popover = gtk::Popover::new();
    sort_popover.set_child(Some(&sort_choices));
    sort_menu.set_popover(Some(&sort_popover));

    // In-window selector: works on Labwc and the native/nested compositor
    // even when an xdg_popup cannot be drawn. The original toolbar icon
    // remains in the same position; the strip closes after a selection.
    let view_menu = Button::new();
    view_menu.add_css_class("files-command");
    view_menu.set_tooltip_text(Some("Visualizzazione e dettagli"));
    view_menu.add_css_class("files-command-icon");
    view_menu.set_child(Some(&files_toolbar_icon("view-list-symbolic")));
    let view_choices=FlowBox::new();
    view_choices.set_selection_mode(gtk::SelectionMode::None);
    view_choices.set_homogeneous(false);
    view_choices.set_min_children_per_line(1);
    view_choices.set_max_children_per_line(12);
    view_choices.set_column_spacing(6);
    view_choices.set_row_spacing(4);
    view_choices.add_css_class("files-view-selector");
    let view_scroll=ScrolledWindow::new();
    view_scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    view_scroll.set_max_content_height(156);
    view_scroll.set_propagate_natural_height(true);
    view_scroll.set_child(Some(&view_choices));
    // Hide the scrolled strip itself: a collapsed revealer can still reserve
    // its child's natural height, leaving a transparent gap above the files.
    view_scroll.set_visible(false);
    let view_strip=view_scroll.clone();
    let reveal=view_strip.clone();
    view_menu.connect_clicked(move |_|{
        reveal.set_visible(!reveal.is_visible());
        if reveal.is_visible() && std::env::var_os("MELANIA_SMOKE_FILES_VIEW").is_some(){
            eprintln!("MELANIA_FILES_VIEW_MENU_VISIBLE");
        }
    });
    let view_btn=view_menu.clone();
    let choices_for_geometry=view_choices.downgrade();
    view_strip.connect_notify_local(Some("visible"),move |strip,_|{
        if strip.is_visible(){
            view_btn.add_css_class("files-view-menu-open");
            if std::env::var_os("MELANIA_SMOKE_FILES_MONITOR_STABILITY").is_some(){
                let weak=choices_for_geometry.clone();
                glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                    if let Some(choices)=weak.upgrade(){
                        let mut count=0;
                        let mut inside=true;
                        let mut child=choices.first_child();
                        while let Some(widget)=child{
                            child=widget.next_sibling();
                            if let Some(rect)=widget.compute_bounds(&choices){
                                count+=1;
                                inside&=rect.x()>=-1.&&rect.x()+rect.width()<=choices.width() as f32+1.;
                            }
                        }
                        eprintln!("MELANIA_VIEW_WRAP controls={count} inside_horizontal={inside}");
                    }
                });
            }
        }
        else {view_btn.remove_css_class("files-view-menu-open");}
    });

    let more_menu = gtk::MenuButton::new();
    more_menu.add_css_class("files-command");
    more_menu.set_tooltip_text(Some("Altre operazioni e strumenti"));
    more_menu.add_css_class("files-command-icon");
    more_menu.set_child(Some(&files_toolbar_icon("view-more-symbolic")));
    let other_choices = GtkBox::new(Orientation::Vertical, 6);
    other_choices.add_css_class("files-command-menu");
    let other_popover = gtk::Popover::new();
    let overflow_scroll=ScrolledWindow::new();
    overflow_scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    overflow_scroll.set_max_content_height(380);
    overflow_scroll.set_propagate_natural_height(true);
    overflow_scroll.set_child(Some(&other_choices));
    other_popover.set_child(Some(&overflow_scroll));
    more_menu.set_popover(Some(&other_popover));
    let new_folder_name=Entry::builder().placeholder_text("Nome nuova cartella").build();
    new_folder_name.set_width_chars(22);
    let create_blank=Button::with_label("+ File vuoto");
    let new_file_name=Entry::builder().placeholder_text("Nome nuovo documento").build();
    new_file_name.set_width_chars(20);
    let create_folder=Button::with_label("+ Nuova cartella");
    create_folder.add_css_class("files-create-button");
    new_choices.append(&Label::new(Some("Nuova cartella")));
    new_choices.append(&new_folder_name);
    new_choices.append(&create_folder);
    new_choices.append(&gtk::Separator::new(Orientation::Horizontal));
    new_choices.append(&Label::new(Some("Nuovo file vuoto")));
    new_choices.append(&new_file_name);
    new_choices.append(&create_blank);
    sort_choices.append(&sort);
    sort_choices.append(&reverse);
    let grouping_toggle=CheckButton::with_label("Raggruppa per tipo");
    grouping_toggle.set_active(melania_config::load().unwrap_or_default().files_group_by_type);
    grouping_toggle.set_tooltip_text(Some("Raggruppa cartelle, documenti, immagini e altri tipi, mantenendo l’ordine scelto"));

    let view_label=Label::new(Some("Visualizzazione"));
    view_label.add_css_class("files-view-selector-label");
    view_choices.insert(&view_label,-1);
    for (_,button) in &view_options{view_choices.insert(button,-1);}
    view_choices.insert(&grouping_toggle,-1);
    if std::env::var_os("MELANIA_SMOKE_FILES_GROUPS").is_some(){
        grouping_toggle.connect_map(move |check|{
            let weak=check.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                if let Some(check)=weak.upgrade(){
                    if let Some(window)=check.root().and_then(|r|r.downcast::<gtk::Window>().ok()){
                        if let Some(rect)=check.compute_bounds(&window){
                            eprintln!("MELANIA_GROUP_TOGGLE {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                        }
                    }
                }
            });
        });
    }
    view_choices.insert(&inspector_toggle,-1);
    view_choices.insert(&hidden_toggle,-1);
    view_choices.insert(&images_toggle,-1);
    let hover_toggle=CheckButton::with_label("Anteprima cartelle");
    hover_toggle.set_active(true);
    hover_toggle.set_tooltip_text(Some("Mostra il contenuto passando sulle icone delle cartelle"));
    view_choices.insert(&hover_toggle,-1);
    let memory_toggle=CheckButton::with_label("Memorizza cartelle");
    memory_toggle.set_active(folder_memory.enabled());
    memory_toggle.set_tooltip_text(Some("Ricorda visualizzazione, ordine e scorrimento delle cartelle locali"));
    view_choices.insert(&memory_toggle,-1);
    let forget_folder=Button::with_label("Dimentica cartella");
    forget_folder.set_tooltip_text(Some("Ripristina visualizzazione e ordine predefiniti per questa cartella"));
    view_choices.insert(&forget_folder,-1);

    // Explorer order: titlebar tabs, address/navigation, then command bar.
    root.append(&toolbar);
    let command_row=GtkBox::new(Orientation::Horizontal,0);
    actions_scroll.set_hexpand(true);
    command_row.append(&actions_scroll);
    let command_end=GtkBox::new(Orientation::Horizontal,3);
    command_end.add_css_class("files-actions");command_end.add_css_class("files-win11-commandbar");
    command_row.append(&command_end);
    root.append(&command_row);
    root.append(&view_strip);
    // A pair of native GTK Paned containers guarantee that the sidebar,
    // adaptive file FlowBox, and inspector never paint on top of each other.
    // Dragging separators changes the available tile grid width naturally.
    let content = gtk::Paned::new(Orientation::Horizontal);
    content.set_vexpand(true);
    content.add_css_class("files-three-pane");
    content.set_wide_handle(true);
    let sidebar = GtkBox::new(Orientation::Vertical, 2);
    sidebar.set_size_request(178, -1);
    sidebar.add_css_class("files-sidebar");
    let scroll = ScrolledWindow::new();
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    scroll.add_css_class("files-grid");
    let tiles = FlowBox::new();
    // Start in the approved column-based list. Grid remains selectable.
    tiles.set_max_children_per_line(1);
    tiles.set_min_children_per_line(1);
    tiles.set_column_spacing(10);
    tiles.set_row_spacing(10);
    tiles.set_selection_mode(gtk::SelectionMode::None);
    tiles.set_valign(Align::Start);
    tiles.add_css_class("files-list-view");
    let list_header = GtkBox::new(Orientation::Horizontal, 9);
    list_header.add_css_class("files-list-header");
    // Column headers are functional sort controls, not decorative labels.
    // A second click reverses the selected ordering. Folder-first is retained.
    for (caption, sort_index, width, expand) in [
        ("Nome", 0, 0, true),
        ("Dimensione", 2, 84, false),
        ("Tipo", 3, 124, false),
        ("Ultima modifica", 1, 132, false),
    ] {
        let control=Button::new();
        control.add_css_class("files-list-sort");
        control.set_tooltip_text(Some("Ordina per questa colonna; premi di nuovo per invertire"));
        control.set_hexpand(expand);
        let heading = list_heading_label(caption,width,expand);
        control.set_child(Some(&heading));
        let picker = sort.clone();
        let reverse_button = reverse.clone();
        control.connect_clicked(move |_| {
            if picker.selected() == sort_index {
                reverse_button.set_active(!reverse_button.is_active());
            } else {
                reverse_button.set_active(false);
                picker.set_selected(sort_index);
            }
        });
        list_header.append(&control);
    }
    let center_panel = GtkBox::new(Orientation::Vertical, 0);
    center_panel.set_hexpand(true);
    center_panel.set_vexpand(true);
    center_panel.append(&list_header);
    apply_files_view_layout(&tiles,&list_header,initial_view);
    scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    let group_sections=GtkBox::new(Orientation::Vertical,6);
    group_sections.set_valign(Align::Start);group_sections.set_hexpand(true);
    group_sections.add_css_class("files-group-sections");
    if grouping_toggle.is_active(){scroll.set_child(Some(&group_sections));}else{scroll.set_child(Some(&tiles));}
    let folder_overlay=gtk::Overlay::new();
    folder_overlay.set_hexpand(true);
    folder_overlay.set_vexpand(true);
    folder_overlay.set_child(Some(&scroll));
    let folder_hover=folder_hover::HoverPreview::new(&folder_overlay);
    let hover_for_toggle=folder_hover.clone();
    hover_toggle.connect_toggled(move |check|hover_for_toggle.set_enabled(check.is_active()));
    let hover_for_scroll=folder_hover.clone();
    scroll.vadjustment().connect_value_changed(move |_|hover_for_scroll.hide());
    let hover_for_unmap=folder_hover.clone();
    folder_overlay.connect_unmap(move |_|hover_for_unmap.hide());
    center_panel.append(&folder_overlay);
    let inspector = GtkBox::new(Orientation::Vertical, 14);
    inspector.add_css_class("files-preview");
    inspector.set_size_request(220, -1);
    let inspector_scroll = ScrolledWindow::new();
    inspector_scroll.add_css_class("files-inspector-scroll");
    inspector_scroll.set_min_content_width(220);
    inspector_scroll.set_child(Some(&inspector));
    let details_area=inspector_scroll.clone();
    inspector_toggle.connect_toggled(move |toggle| {
        details_area.set_visible(toggle.is_active());
    });
    let preview_icon = Image::from_icon_name("folder");
    preview_icon.set_pixel_size(76);
    preview_icon.set_halign(Align::Center);
    preview_icon.add_css_class("files-preview-folder-icon");
    inspector.append(&preview_icon);
    let preview_heading = Label::new(Some("Home"));
    preview_heading.set_xalign(0.0);
    preview_heading.set_wrap(true);
    preview_heading.add_css_class("files-preview-heading");
    inspector.append(&preview_heading);
    let title = Label::new(Some("Dettagli"));
    title.add_css_class("files-title");
    title.set_xalign(0.0);
    inspector.append(&title);
    let preview_image=Picture::new();
    preview_image.set_size_request(190,150);
    preview_image.set_content_fit(gtk::ContentFit::Contain);
    preview_image.set_visible(false);
    preview_image.add_css_class("files-inspector-image");
    inspector.append(&preview_image);
    let preview = Label::new(Some("Seleziona un file per visualizzarne i dettagli."));
    preview.set_wrap(true);
    preview.set_xalign(0.0);
    preview.add_css_class("files-info");
    inspector.append(&preview);
    let media_preview=media_inspector::Inspector::new(&inspector);
    let media_for_unmap=media_preview.clone();
    inspector_scroll.connect_unmap(move |_|media_for_unmap.suspend());
    let properties_button = Button::with_label("Proprietà del file");
    inspector.append(&properties_button);
    let open = Button::with_label("Apri con l'app predefinita");
    inspector.append(&open);
    let open_with = Button::with_label("Apri con…");
    inspector.append(&open_with);
    let rename_name = Entry::builder().placeholder_text("Nuovo nome del file").build();
    let rename_button = Button::with_label("Rinomina senza sovrascrivere");
    let rename_menu = gtk::MenuButton::new();
    rename_menu.add_css_class("files-command");
    rename_menu.set_tooltip_text(Some("Rinomina (F2)"));
    rename_menu.add_css_class("files-command-icon");
    rename_menu.set_child(Some(&files_toolbar_icon("document-edit-symbolic")));
    let rename_choices = GtkBox::new(Orientation::Vertical, 6);
    rename_choices.add_css_class("files-command-menu");
    rename_choices.append(&Label::new(Some("Nuovo nome")));
    rename_choices.append(&rename_name);
    rename_choices.append(&rename_button);
    rename_choices.append(&gtk::Separator::new(Orientation::Horizontal));
    let rename_multiple = Button::with_label("Rinomina multipla…");
    rename_multiple.set_tooltip_text(Some("Rinomina i file selezionati mostrando un'anteprima; ripristina i nomi precedenti in caso di errore"));
    rename_choices.append(&rename_multiple);
    let rename_popover = gtk::Popover::new();
    rename_popover.set_child(Some(&rename_choices));
    rename_menu.set_popover(Some(&rename_popover));
    let rename_focus=rename_name.clone();
    rename_popover.connect_map(move |_|{rename_focus.grab_focus();});

    let copy_button=file_command_button("Copia","edit-copy-symbolic","Copia la selezione (Ctrl+C)",false);
    let cut_button=file_command_button("Taglia","edit-cut-symbolic","Taglia la selezione (Ctrl+X)",false);
    let paste_button=file_command_button("Incolla","edit-paste-symbolic","Incolla nella cartella (Ctrl+V)",false);
    let trash_button=file_command_button("Sposta nel Cestino","user-trash-symbolic","Sposta nel Cestino: eliminazione recuperabile (Canc)",false);
    trash_button.add_css_class("files-trash");
    let toolbar_properties=file_command_button("Proprietà","document-properties-symbolic","Proprietà del file o della cartella (Alt+Invio)",false);
    let terminal_button=file_command_button("Apri nel terminale","utilities-terminal-symbolic","Apri un terminale nella cartella corrente",false);
    let separator=gtk::Separator::new(Orientation::Vertical);separator.add_css_class("files-command-divider");actions.append(&separator);
    actions.append(&cut_button);
    actions.append(&copy_button);
    actions.append(&paste_button);
    actions.append(&rename_menu);
    actions.append(&trash_button);
    actions.append(&toolbar_properties);
    let separator=gtk::Separator::new(Orientation::Vertical);separator.add_css_class("files-command-divider");actions.append(&separator);
    actions.append(&refresh_button);
    actions.append(&terminal_button);
    let compress_button=file_command_button("Comprimi in ZIP","archive-create-symbolic","Comprimi la selezione in ZIP",false);
    let extract_button=file_command_button("Estrai da ZIP","archive-extract-symbolic","Estrai l'archivio ZIP selezionato",false);
    let separator=gtk::Separator::new(Orientation::Vertical);separator.add_css_class("files-command-divider");actions.append(&separator);
    actions.append(&compress_button);actions.append(&extract_button);
    let undo_button=file_command_button("Annulla","edit-undo-symbolic","Annulla ultimo trasferimento verificato (Ctrl+Z)",false);
    let redo_button=file_command_button("Ripeti","edit-redo-symbolic","Ripeti ultimo trasferimento annullato (Ctrl+Y)",false);
    let separator=gtk::Separator::new(Orientation::Vertical);separator.add_css_class("files-command-divider");actions.append(&separator);
    actions.append(&undo_button);actions.append(&redo_button);
    // Keep view/drawer/overflow reachable when the common commands scroll.
    command_end.append(&sort_menu);
    command_end.append(&view_menu);
    let drawer=temporary_drawer::Drawer::new(shared_drawer);
    command_end.append(drawer.toggle());
    command_end.append(&more_menu);

    other_choices.append(&home_button);
    other_choices.append(&recursive_search_button);
    other_choices.append(&gtk::Separator::new(Orientation::Horizontal));
    files_session::Controller::shared().append_controls(&other_choices);
    files_session::report_control("more",&more_menu);
    other_choices.append(&gtk::Separator::new(Orientation::Horizontal));
    other_choices.append(&mark);
    other_choices.append(&unmark);
    other_choices.append(&import_bookmarks);
    let transfer_note=Label::new(Some("Taglia sposta i file solo in Melania, senza sovrascrivere."));
    transfer_note.set_wrap(true);
    transfer_note.set_max_width_chars(32);
    transfer_note.set_xalign(0.0);
    transfer_note.add_css_class("files-info");
    other_choices.append(&transfer_note);
    let middle_and_inspector = gtk::Paned::new(Orientation::Horizontal);
    middle_and_inspector.set_wide_handle(true);
    middle_and_inspector.set_start_child(Some(&center_panel));
    middle_and_inspector.set_end_child(Some(&inspector_scroll));
    middle_and_inspector.set_position(690);
    let sidebar_scroll = ScrolledWindow::new();
    sidebar_scroll.set_min_content_width(178);
    sidebar_scroll.set_child(Some(&sidebar));
    content.set_start_child(Some(&sidebar_scroll));
    // Dock below the entire file/inspector area, leaving the Places sidebar
    // untouched. The closed drawer takes no space and keeps its references.
    let content_and_drawer=GtkBox::new(Orientation::Vertical,0);
    middle_and_inspector.set_vexpand(true);
    content_and_drawer.append(&middle_and_inspector);
    content_and_drawer.append(drawer.panel());
    content.set_end_child(Some(&content_and_drawer));
    content.set_position(190);
    root.append(&content);
    let status = Label::new(None);
    status.add_css_class("files-footer");
    status.set_xalign(0.0);
    root.append(&status);
    let progress_row=GtkBox::new(Orientation::Horizontal, 8);
    let transfer_progress=gtk::ProgressBar::new();
    transfer_progress.set_hexpand(true);
    transfer_progress.set_show_text(true);
    transfer_progress.set_visible(false);
    let transfer_cancel=Button::with_label("Annulla copia");
    transfer_cancel.set_visible(false);
    progress_row.append(&transfer_progress);
    progress_row.append(&transfer_cancel);
    root.append(&progress_row);
    let active_job: Rc<RefCell<Option<Arc<AtomicBool>>>> = Rc::new(RefCell::new(None));
    let cancel_state=active_job.clone();
    transfer_cancel.connect_clicked(move |_| {
        if let Some(job)=cancel_state.borrow().as_ref() {
            job.store(true, Ordering::Release);
        }
    });
    let browser = Browser {
        place_stack:place_stack.downgrade(),
        current: Rc::new(RefCell::new(start_dir)), selected: Rc::new(RefCell::new(None)),
        selected_paths: Rc::new(RefCell::new(BTreeSet::new())),
        selection_anchor: Rc::new(RefCell::new(None)),
        visible_paths: Rc::new(RefCell::new(Vec::new())),
        tile_buttons: Rc::new(RefCell::new(Vec::new())),
        tiles, scroll:scroll.clone(),group_sections,group_by_type:Rc::new(Cell::new(grouping_toggle.is_active())),
        view_mode: Rc::new(Cell::new(initial_view)), folder_hover, drawer, list_header: list_header.clone(),
        folder_memory,view_controls:view_options.clone(),sort_control:sort.clone(),reverse_control:reverse.clone(),
        adjustment:scroll.vadjustment(),applying_folder_state:Rc::new(Cell::new(false)),
        restoring_scroll:Rc::new(Cell::new(true)),pending_scroll:Rc::new(Cell::new(initial_folder_state.scroll as f64)),
        location_edit_scroll:Rc::new(Cell::new(None)),
        preview_icon, preview_heading, location, location_caption,location_icon,location_button,location_switch,
        place_buttons:Rc::new(RefCell::new(Vec::new())),place_request:Rc::new(Cell::new(0)),
        status, preview, preview_image, media_preview, search,
        back: Rc::new(RefCell::new(Vec::new())),
        forward: Rc::new(RefCell::new(Vec::new())),
        show_hidden: Rc::new(Cell::new(false)),
        only_images: Rc::new(Cell::new(false)),
        pending: shared_pending,
        sort_by: Rc::new(Cell::new(initial_folder_state.sort)),
        descending: Rc::new(Cell::new(initial_folder_state.reverse)),
        favorites_box: GtkBox::new(Orientation::Vertical, 5),
        bookmarks: Rc::new(RefCell::new(model::bookmarks_path()
            .ok().and_then(|p| model::Bookmarks::read_from(&p).ok()).unwrap_or_default())),
        tab_title,
        highlighted: Rc::new(RefCell::new(None)),
        monitor: Rc::new(RefCell::new(None)),
        refresh_pending: Rc::new(Cell::new(false)),
        monitor_dirty: Rc::new(Cell::new(false)),
        rendered_listing: Rc::new(RefCell::new(None)),
        rendering_listing: Rc::new(Cell::new(false)),
        detail_cells: Rc::new(RefCell::new(std::collections::BTreeMap::new())),
        file_drag_active: Rc::new(Cell::new(false)),
        monitor_epoch: Rc::new(Cell::new(0)),
        search_revision: Rc::new(Cell::new(0)),
        suppress_search_refresh: Rc::new(Cell::new(false)),
        listing_generation: Rc::new(Cell::new(0)),
        listing_cancel: Rc::new(RefCell::new(None)),
        listing_running: Rc::new(Cell::new(false)),
        listing_pending: Rc::new(RefCell::new(None)),
        thumbnail_cancel: Rc::new(RefCell::new(None)),
        thumbnail_running: Rc::new(Cell::new(false)),
        thumbnail_pending: Rc::new(RefCell::new(None)),
        mounts_box: GtkBox::new(Orientation::Vertical, 6),
        open_remote: open_remote.clone(),
        copy_action: copy_button.clone(), cut_action: cut_button.clone(),
        selection_commands:vec![cut_button.clone().upcast(),copy_button.clone().upcast(),
            trash_button.clone().upcast(),rename_menu.clone().upcast(),compress_button.clone().upcast()],
        extract_action:extract_button.clone(),
        properties_action:toolbar_properties.clone(),
        trash_action: trash_button.clone(), rename_field: rename_name.clone(),
        transfer_progress, transfer_cancel, active_job,
    };
    if std::env::var_os("MELANIA_SMOKE_FILES_VIEW").is_some(){
        eprintln!("MELANIA_FILES_VIEW_INITIAL={}",initial_view.key());
    }
    if std::env::var_os("MELANIA_SMOKE_FOLDER_MEMORY").is_some(){
        report_folder_memory(format!("MELANIA_FOLDER_STATE_INITIAL view={} sort={} reverse={} scroll={}",initial_view.key(),
            initial_folder_state.sort_index(),initial_folder_state.reverse,initial_folder_state.scroll));
    }
    browser.drawer.bind(&browser);
    let grouping_state=browser.clone();
    grouping_toggle.connect_toggled(move |check|{
        let grouped=check.is_active();
        if grouping_state.group_by_type.replace(grouped)==grouped{return;}
        grouping_state.folder_hover.hide();
        grouping_state.restoring_scroll.set(true);grouping_state.pending_scroll.set(0.);
        if grouped{grouping_state.scroll.set_child(Some(&grouping_state.group_sections));}
        else{grouping_state.scroll.set_child(Some(&grouping_state.tiles));}
        let save=melania_config::load().and_then(|mut prefs|{prefs.files_group_by_type=grouped;melania_config::save(&prefs)});
        if let Err(error)=save{grouping_state.status.set_text(&format!("Raggruppamento non salvato: {error}"));}
        refresh(&grouping_state);
    });
    let edit_state=browser.clone();browser.location_button.connect_clicked(move |_|begin_location_edit(&edit_state));
    let memory_state=browser.clone();
    browser.adjustment.connect_value_changed(move |_|remember_folder(&memory_state));
    let memory_state=browser.clone();
    memory_toggle.connect_toggled(move |check|{
        let enabled=check.is_active();
        if enabled==memory_state.folder_memory.enabled(){return;}
        memory_state.folder_memory.enable(enabled);
        let save=melania_config::load().and_then(|mut prefs|{
            prefs.files_remember_folders=enabled;melania_config::save(&prefs)
        });
        if let Err(error)=save{memory_state.status.set_text(&format!("Memoria cartelle: {error}"));}
        if enabled{remember_folder(&memory_state);}
    });
    let shared_memory=browser.folder_memory.clone();
    let memory_toggle_for_map=memory_toggle.clone();
    root.connect_map(move |_|memory_toggle_for_map.set_active(shared_memory.enabled()));
    let forget_state=browser.clone();
    forget_folder.connect_clicked(move |_|{
        forget_state.folder_memory.forget(&forget_state.current.borrow());
        let default=melania_config::load().unwrap_or_default().files_view_mode;
        apply_folder_state(&forget_state,folder_memory::ViewState::fallback(default));
        refresh(&forget_state);
        forget_state.status.set_text("Visualizzazione della cartella ripristinata.");
    });

    let state=browser.clone();compress_button.connect_clicked(move |_|zip_tab::compress_selection(&state));
    let state=browser.clone();extract_button.connect_clicked(move |_|zip_tab::extract_selection(&state));
    history_ui::register(&browser,&undo_button,&redo_button);
    update_toolbar_selection(&browser);
    if std::env::var_os("MELANIA_SMOKE_FILES_TOOLBAR").is_some(){
        let controls=vec![("cut",cut_button.clone().upcast::<gtk::Widget>()),
            ("copy",copy_button.clone().upcast()),("paste",paste_button.clone().upcast()),
            ("trash",trash_button.clone().upcast()),("properties",toolbar_properties.clone().upcast()),
            ("refresh",refresh_button.clone().upcast()),("terminal",terminal_button.clone().upcast()),
            ("view",view_menu.clone().upcast()),("compress",compress_button.clone().upcast()),("extract",extract_button.clone().upcast()),("undo",undo_button.clone().upcast()),("redo",redo_button.clone().upcast())];
        root.connect_map(move |root|{
            let weak=root.downgrade();let controls=controls.clone();
            glib::timeout_add_local_once(Duration::from_millis(240),move ||{
                if let Some(window)=weak.upgrade().and_then(|root|root.root()).and_then(|root|root.downcast::<gtk::Window>().ok()){
                    for (name,widget) in controls{
                        if widget.is_mapped(){if let Some(rect)=widget.compute_bounds(&window){
                            eprintln!("MELANIA_TOOLBAR_GEOMETRY {} {} {}",name,(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                        }}
                    }
                }
            });
        });
    }
    for (mode,button) in &view_options{
        let mode=*mode;
        let view_state=browser.clone();
        let popup=view_strip.clone();
        button.connect_toggled(move |check|{
            if !check.is_active()||view_state.applying_folder_state.get(){return;}
            popup.set_visible(false);
            if view_state.view_mode.get()==mode{return;}
            view_state.view_mode.set(mode);
            apply_files_view_layout(&view_state.tiles,&view_state.list_header,mode);
            // Latest per-user choice is remembered for reopened/new tabs;
            // other open tabs retain the view the user chose for them.
            let save=melania_config::load().and_then(|mut prefs|{
                prefs.files_view_mode=mode;
                melania_config::save(&prefs)
            });
            if let Err(error)=save{view_state.status.set_text(&format!("Vista non salvata: {error}"));}
            remember_explicit_folder_change(&view_state);
            refresh(&view_state);
        });
    }
    // User templates: copies are always create_new, so an existing document
    // cannot be replaced. Only regular files, never symlink templates.
    let template_menu = gtk::MenuButton::new();
    template_menu.set_label("Da modello");
    template_menu.set_tooltip_text(Some("Crea un nuovo file da ~/Modelli / ~/Templates"));
    let template_popover = gtk::Popover::new();
    let template_choices = GtkBox::new(Orientation::Vertical, 4);
    template_choices.append(&Label::new(Some("MODELLI")));
    let directory = xdg_user_directory("TEMPLATES", "Templates");
    let mut templates: Vec<PathBuf> = fs::read_dir(&directory).ok().into_iter()
        .flat_map(|iter| iter.filter_map(Result::ok))
        .map(|entry| entry.path())
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
        .take(40).collect();
    templates.sort();
    if templates.is_empty() {
        template_choices.append(&Label::new(Some("Nessun modello trovato")));
    }
    for source in templates {
        let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let choice = Button::with_label(&name);
        let state = browser.clone();
        choice.connect_clicked(move |_| {
            let Some(filename) = source.file_name() else { return; };
            let target = state.current.borrow().join(filename);
            match nautilus::create_from_template(&source, &target) {
                Ok(()) => { refresh(&state); state.status.set_text("File creato dal modello, senza sovrascritture."); },
                Err(e) => state.status.set_text(&format!("Modello non applicato: {e}")),
            }
        });
        template_choices.append(&choice);
    }
    template_popover.set_child(Some(&template_choices));
    template_menu.set_popover(Some(&template_popover));
    new_choices.append(&template_menu);
    for (label, dir) in [
        ("Home", home()),
        ("Scrivania", xdg_user_directory("DESKTOP", "Desktop")),
        ("Documenti", xdg_user_directory("DOCUMENTS", "Documents")),
        ("Immagini", xdg_user_directory("PICTURES", "Pictures")),
        ("Download", xdg_user_directory("DOWNLOAD", "Downloads")),
        ("Musica", xdg_user_directory("MUSIC", "Music")),
        ("Video", xdg_user_directory("VIDEOS", "Videos")),
        ("File system", PathBuf::from("/")),
    ] {
        sidebar.append(&navigation_button(label, dir, &browser));
    }
    let open_trash = Button::new();
    let trash_row = GtkBox::new(Orientation::Horizontal,9);
    let trash_icon=sidebar_place_icon("user-trash");
    trash_row.append(&trash_icon);
    let weak_trash=trash_icon.downgrade();
    gio::File::for_uri("trash:///").query_info_async(
        "trash::item-count",gio::FileQueryInfoFlags::NONE,glib::Priority::DEFAULT,
        None::<&gio::Cancellable>,move |result|{
            if let (Ok(info),Some(icon))=(result,weak_trash.upgrade()){
                set_sidebar_place_art(&icon,if info.attribute_uint32("trash::item-count")>0{
                    "user-trash-full"
                }else{"user-trash"});
            }
        }
    );
    trash_row.append(&Label::new(Some("Cestino")));
    open_trash.set_child(Some(&trash_row));
    open_trash.set_tooltip_text(Some("Visualizza e ripristina file direttamente dal Cestino GIO"));
    let trash_browser=browser.clone();
    open_trash.connect_clicked(move |_|show_trash(&trash_browser,true));
    report_place_geometry("Cestino",&open_trash);
    sidebar.append(&open_trash);
    let recent=Button::new();
    let row=GtkBox::new(Orientation::Horizontal,9);
    row.append(&sidebar_place_icon("document-open-recent"));
    let caption=Label::new(Some("File recenti"));caption.set_xalign(0.);row.append(&caption);
    recent.set_child(Some(&row));
    recent.set_tooltip_text(Some("File aperti recentemente da Melania Files"));
    let open_recent=browser.open_remote.clone();
    recent.connect_clicked(move |_|open_recent(recent_tab::URI.to_owned()));
    sidebar.append(&recent);
    let collections=Button::new();
    let collection_row=GtkBox::new(Orientation::Horizontal,9);
    collection_row.append(&sidebar_place_icon("folder-saved-search"));
    let caption=Label::new(Some("Raccolte"));caption.set_xalign(0.);collection_row.append(&caption);
    collections.set_child(Some(&collection_row));
    collections.set_tooltip_text(Some("Crea raccolte locali per tipo di file, senza spostare i documenti"));
    let open_collections=browser.open_remote.clone();
    collections.connect_clicked(move |_|open_collections(collections_tab::URI.to_owned()));
    sidebar.append(&collections);
    sidebar.append(&browser.mounts_box);
    repaint_volumes(&browser);
    let volumes = gio::VolumeMonitor::get();
    let on_mount = browser.clone();
    volumes.connect_mount_added(move |_, _| repaint_volumes(&on_mount));
    let on_unmount = browser.clone();
    volumes.connect_mount_removed(move |_, mount| {
        if matches!(mount_write_state(mount.root().path().as_deref()),transfer::durability::State::Writing|transfer::durability::State::Flushing){
            on_unmount.status.set_text("Dispositivo scollegato durante una scrittura. La sincronizzazione non è confermata; ricollegalo e verifica i file.");
        }
        repaint_volumes(&on_unmount)
    });
    let on_vol_added=browser.clone();
    volumes.connect_volume_added(move |_,_|repaint_volumes(&on_vol_added));
    let on_vol_removed=browser.clone();
    volumes.connect_volume_removed(move |_,_|repaint_volumes(&on_vol_removed));
    let on_vol_changed=browser.clone();
    volumes.connect_volume_changed(move |_,_|repaint_volumes(&on_vol_changed));
    sidebar.append(&browser.favorites_box);
    repaint_favorites(&browser);
    update_sidebar_location(&browser);
    let state=browser.clone();
    browser.location.connect_activate(move |entry| {
        let typed = entry.text().to_string();
        let typed = typed.trim();
        if typed==trash_tab::URI{
            finish_location_edit(&state);
            show_trash(&state,true);
            return;
        }
        if typed.contains("://") {
            finish_location_edit(&state);
            state.location_switch.set_visible_child_name("browse");
            entry.set_text(&state.current.borrow().display().to_string());
            (state.open_remote)(typed.to_string());
            return;
        }
        if typed.is_empty() {
            state.status.set_text("Digita un percorso prima di aprirlo.");
            return;
        }
        let target = if let Some(tail) = typed.strip_prefix("~/") { home().join(tail) }
            else if typed.starts_with('/') { PathBuf::from(typed) }
            else { state.current.borrow().join(typed) };
        if target.is_dir() {
            state.location_switch.set_visible_child_name("browse");
            navigate(&state, target, true);
            state.scroll.grab_focus();
        } else if target.is_file()&&zip_tab::is_zip(&target){
            finish_location_edit(&state);
            state.location_switch.set_visible_child_name("browse");
            entry.set_text(&state.current.borrow().display().to_string());
            (state.open_remote)(zip_tab::uri(&target));
        } else { state.status.set_text("Percorso non valido o non locale: nessuna navigazione effettuata."); }
    });
    let discard=gtk::EventControllerKey::new();
    let state=browser.clone();
    discard.connect_key_pressed(move |_,key,_,_| {
        if key!=gdk::Key::Escape {return glib::Propagation::Proceed;}
        finish_location_edit(&state);
        state.location.set_text(&state.current.borrow().display().to_string());
        state.location_switch.set_visible_child_name("browse");
        state.location_button.grab_focus();
        glib::Propagation::Stop
    });
    browser.location.add_controller(discard);
    let state=browser.clone();
    create_blank.connect_clicked(move |_| {
        let name = new_file_name.text().trim().to_string();
        if name.is_empty() || matches!(name.as_str(), "."|"..") || name.contains('/') || name.contains('\0') {
            state.status.set_text("Inserisci un nome valido per il nuovo file."); return;
        }
        let folder_uri=gio::File::for_path(state.current.borrow().clone()).uri();
        match gio_backend::create_blank_file(&folder_uri,&name) {
            Ok(())=> { refresh(&state); state.status.set_text(&format!("Documento creato: {name}")); },
            Err(e)=>state.status.set_text(&format!("File non creato: {e}")),
        }
    });
    let state=browser.clone();
    create_folder.connect_clicked(move |_| {
        let name=new_folder_name.text().to_string();
        let name=name.trim();
        if name.is_empty() || matches!(name,"."|"..") || name.contains('/') || name.contains('\0') {
            state.status.set_text("Inserisci un nome semplice, senza separatori di percorso.");
            return;
        }
        let folder_uri=gio::File::for_path(state.current.borrow().clone()).uri();
        match gio_backend::make_folder(&folder_uri,name) {
            Ok(())=>{ refresh(&state); state.status.set_text(&format!("Cartella creata: {name}")); },
            Err(err)=>state.status.set_text(&format!("Creazione annullata: {err}")),
        }
    });
    let state=browser.clone();
    recursive_search_button.connect_clicked(move |_| {
        let query = state.search.text().trim().to_string();
        if query.is_empty() {
            state.status.set_text("Scrivi prima il nome da cercare nella casella di ricerca.");
            return;
        }
        let dir = state.current.borrow().clone();
        if dir == Path::new("/") {
            state.status.set_text("Per la ricerca ricorsiva scegli una cartella più specifica.");
            return;
        }
        let window = gtk::Window::builder()
            .title("Ricerca in sottocartelle — Melania Files")
            .default_width(560).default_height(480).build();
        let outer = GtkBox::new(Orientation::Vertical, 8);
        outer.set_margin_top(12);
        outer.set_margin_start(12);
        outer.set_margin_end(12);
        outer.set_margin_bottom(12);
        let summary = Label::new(Some("Ricerca in corso…"));
        summary.set_xalign(0.0);
        outer.append(&summary);
        let scroll = ScrolledWindow::new();
        scroll.set_vexpand(true);
        let list = GtkBox::new(Orientation::Vertical, 3);
        scroll.set_child(Some(&list));
        outer.append(&scroll);
        let cancel = Button::with_label("Annulla ricerca");
        outer.append(&cancel);
        window.set_child(Some(&outer));
        let cancelled = Arc::new(AtomicBool::new(false));
        let on_close=cancelled.clone();
        window.connect_close_request(move |_| {
            on_close.store(true,Ordering::Release);
            glib::Propagation::Proceed
        });
        let close_window=window.clone();
        cancel.connect_clicked(move |_| close_window.close());
        let (sender,receiver)=std::sync::mpsc::sync_channel(1);
        let worker_cancel=cancelled.clone();
        let show_hidden=state.show_hidden.get();
        std::thread::spawn(move || {
            let result=nautilus::search_tree_cancellable(&dir,&query,nautilus::SearchLimits {
                max_results: 150, max_directories: 120, show_hidden
            },||worker_cancel.load(Ordering::Acquire));
            let _=sender.send(result);
        });
        let result_state=state.clone();
        let result_cancel=cancelled.clone();
        glib::timeout_add_local(Duration::from_millis(40),move || {
            if result_cancel.load(Ordering::Acquire) {return glib::ControlFlow::Break;}
            match receiver.try_recv() {
                Ok(Ok(result)) => {
                    summary.set_text(&format!("{} risultati ({} cartelle esaminate){}",
                        result.paths.len(),result.directories_scanned,
                        if result.truncated {" · Limite raggiunto"} else {""}));
                    cancel.set_label("Chiudi");
                    for path in result.paths {
                        let button=Button::with_label(&path.display().to_string());
                        let target=path.clone();
                        let state=result_state.clone();
                        button.connect_clicked(move |_| {
                            if target.is_dir() {navigate(&state,target.clone(),true);}
                            else if let Some(parent)=target.parent() {
                                navigate(&state,parent.to_path_buf(),true);
                            }
                        });
                        list.append(&button);
                    }
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    summary.set_text(&format!("Ricerca non riuscita: {error}"));
                    result_state.status.set_text(&format!("Ricerca non riuscita: {error}"));
                    cancel.set_label("Chiudi");
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                    summary.set_text("Ricerca interrotta.");
                    cancel.set_label("Chiudi");
                    glib::ControlFlow::Break
                }
            }
        });
        window.present();
    });
    let state=browser.clone();
    sort.connect_selected_notify(move |sort| {
        if state.applying_folder_state.get(){return;}
        state.sort_by.set(model::SortBy::from_index(sort.selected()));
        remember_explicit_folder_change(&state);
        refresh(&state);
    });
    let state=browser.clone();
    reverse.connect_toggled(move |toggle| {
        if state.applying_folder_state.get(){return;}
        state.descending.set(toggle.is_active());
        remember_explicit_folder_change(&state);
        refresh(&state);
    });
    let state=browser.clone();
    mark.connect_clicked(move |_| {
        let folder=state.current.borrow().clone();
        let result = {
            let mut bookmarks=state.bookmarks.borrow_mut();
            bookmarks.add(&folder).and_then(|_| model::bookmarks_path().and_then(|p| bookmarks.write_to(&p)))
        };
        match result {
            Ok(())=> { repaint_favorites(&state); state.status.set_text("Cartella salvata nei preferiti."); },
            Err(err)=>state.status.set_text(&format!("Impossibile salvare preferito: {err}")),
        }
    });
    let state_for_import=browser.clone();
    import_bookmarks.connect_clicked(move |_| import_nautilus_bookmarks(&state_for_import));
    let state=browser.clone();
    unmark.connect_clicked(move |_| {
        let folder=state.current.borrow().canonicalize();
        let result=folder.and_then(|folder| {
            let mut bookmarks=state.bookmarks.borrow_mut();
            bookmarks.remove(&folder);
            model::bookmarks_path().and_then(|p| bookmarks.write_to(&p))
        });
        match result {
            Ok(())=> { repaint_favorites(&state); state.status.set_text("Preferiti aggiornati."); },
            Err(err)=>state.status.set_text(&format!("Impossibile aggiornare preferiti: {err}")),
        }
    });
    let state=browser.clone();
    home_button.connect_clicked(move |_| navigate(&state,home(),true));
    let state=browser.clone();
    refresh_button.connect_clicked(move |_| refresh(&state));
    let state = browser.clone();
    up.connect_clicked(move |_| {
        let parent = state.current.borrow().parent().map(Path::to_path_buf);
        if let Some(parent) = parent {
            navigate(&state, parent, true);
        }
    });
    let state = browser.clone();
    back.connect_clicked(move |_|navigate_history(&state,true));
    let state = browser.clone();
    forward.connect_clicked(move |_|navigate_history(&state,false));
    let state = browser.clone();
    hidden_toggle.connect_toggled(move |toggle| {
        state.show_hidden.set(toggle.is_active());
        refresh(&state);
    });
    let state = browser.clone();
    images_toggle.connect_toggled(move |toggle| {
        state.only_images.set(toggle.is_active());
        refresh(&state);
    });
    let state = browser.clone();
    // Search-as-you-type must not tear down and rebuild the entire FlowBox
    // on every single keystroke. Only the latest edit runs after a short pause.
    browser.search.connect_changed(move |_| {
        let ticket=state.search_revision.get().wrapping_add(1);
        state.search_revision.set(ticket);
        if state.suppress_search_refresh.get() {return;}
        let current_revision=state.search_revision.clone();
        let tab=state.clone();
        glib::timeout_add_local_once(Duration::from_millis(150),move || {
            if current_revision.get()==ticket {refresh(&tab);}
        });
    });
    let state=browser.clone();
    properties_button.connect_clicked(move |_| {
        if let Some(path) = state.selected.borrow().as_ref() { show_properties(path); }
        else { state.status.set_text("Seleziona un elemento per visualizzarne le proprietà."); }
    });
    let state=browser.clone();
    toolbar_properties.connect_clicked(move |_|{
        let selected=state.selected_paths.borrow();
        let path=match selected.len(){
            0=>state.current.borrow().clone(),
            1=>selected.iter().next().unwrap().clone(),
            _=>return,
        };
        drop(selected);
        show_properties(&path);
    });
    let state=browser.clone();
    terminal_button.connect_clicked(move |_|{
        let path=state.current.borrow().clone();
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move ||{let _=tx.send(open_local_terminal(&path));});
        let status=state.status.clone();
        glib::timeout_add_local(Duration::from_millis(40),move ||match rx.try_recv(){
            Ok(Ok(()))=>{status.set_text("Terminale aperto nella cartella corrente.");glib::ControlFlow::Break}
            Ok(Err(error))=>{status.set_text(&error);glib::ControlFlow::Break}
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{status.set_text("Apertura del terminale interrotta.");glib::ControlFlow::Break}
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
        });
    });
    let batch_state = browser.clone();
    rename_multiple.connect_clicked(move |_| open_batch_rename_dialog(&batch_state));
    let state=browser.clone();
    let rename_name_for_click = rename_name.clone();
    rename_button.connect_clicked(move |_| {
        let Some(old)=state.selected.borrow().clone() else {
            state.status.set_text("Seleziona un file prima di rinominarlo."); return;
        };
        let initial=transfer::source_identity(&old).ok();
        let source_uri=gio::File::for_path(&old).uri();
        match gio_backend::rename_item(&source_uri,&rename_name_for_click.text()) {
            Ok(updated_uri)=> {
                let updated=gio::File::for_uri(&updated_uri).path();
                if let Some(target)=updated.as_ref().filter(|target|*target!=&old){
                    let receipt=initial.and_then(|source_version|transfer::source_identity(target).ok()
                        .filter(|target_version|target_version==&source_version)
                        .map(|target_version|transfer::conflicts::VerifiedPair{source:old.clone(),target:target.clone(),source_version,target_version}));
                    history_ui::record(&state,transfer::history::Kind::Move,receipt.into_iter().collect(),1);
                }
                *state.selected.borrow_mut()=updated;
                refresh(&state);
                state.status.set_text("Rinomina GIO completata senza sovrascritture.");
            },
            Err(err)=>state.status.set_text(&format!("Rinomina annullata: {err}")),
        }
    });
    let selected_for_open_with=browser.selected.clone();
    open_with.connect_clicked(move |_| {
        if let Some(path)=selected_for_open_with.borrow().as_ref() {
            if path.is_file() { open_with_dialog(path); }
        }
    });
    let state=browser.clone();
    open.connect_clicked(move |_| {
        let path=state.selected.borrow().clone();
        if let Some(path)=path{activate_local_entry(&state,&path,path.is_dir());}
    });
    // Use the display clipboard for interoperable COPY. Internal CUT is deliberately
    // separate: we never advertise a MOVE to an external application until the
    // Wayland/XWayland negotiation and source confirmation are tested end-to-end.
    let state=browser.clone();
    copy_button.connect_clicked(move |_| {
        let paths: Vec<PathBuf> = state.selected_paths.borrow().iter().cloned().collect();
        if paths.is_empty() {
            state.status.set_text("Seleziona uno o più file prima di copiarli.");return;
        }
        let Some(display)=gdk::Display::default() else {
            state.status.set_text("Display grafico non disponibile.");return;
        };
        let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
        let list=gdk::FileList::from_array(&files);
        let provider=gdk::ContentProvider::for_value(&list.to_value());
        if display.clipboard().set_content(Some(&provider)).is_err() {
            state.status.set_text("Impossibile aggiornare gli appunti del sistema.");return;
        }
        *state.pending.borrow_mut()=Some(PendingTransfer{paths:paths.clone(),is_move:false});
        state.status.set_text(&format!("{} elementi copiati negli appunti del sistema.",paths.len()));
    });
    let state=browser.clone();
    cut_button.connect_clicked(move |_| {
        let paths: Vec<PathBuf> = state.selected_paths.borrow().iter().cloned().collect();
        if !paths.is_empty() {
            // Clear any previously published COPY to avoid exposing an outdated file
            // when the user's intent has changed to a Melania-only CUT.
            if let Some(display)=gdk::Display::default() { let _ = display.clipboard().set_content(None::<&gdk::ContentProvider>); }
            *state.pending.borrow_mut()=Some(PendingTransfer{paths,is_move:true});
            state.status.set_text("Taglia pronto: usa Incolla in Melania Files; nessun altro programma può cancellare l'origine.");
        } else {state.status.set_text("Seleziona un elemento prima di tagliarlo.");}
    });
    let state=browser.clone();
    paste_button.connect_clicked(move |_| {
        let target=state.current.borrow().clone();
        // Local cut remains atomic and no-overwrite. Copy reads the *current*
        // system clipboard, preventing stale internal selections from winning
        // over a file list copied by another application in the meantime.
        let pending=state.pending.borrow().clone();
        if let Some(pending)=pending.filter(|p|p.is_move) {
            // Preserve no-replace CUT semantics, but never block GTK on disk I/O.
            start_reviewed_move(&state,pending.paths,target);
            return;
        }
        let Some(display)=gdk::Display::default() else {
            state.status.set_text("Display grafico non disponibile.");return;
        };
        let state_done=state.clone();
        display.clipboard().read_value_async(
            gdk::FileList::static_type(), glib::Priority::DEFAULT,
            None::<&gio::Cancellable>, move |result| {
                let Ok(value)=result else {
                    state_done.status.set_text("Gli appunti non contengono un elenco di file compatibile.");return;
                };
                let Ok(list)=value.get::<gdk::FileList>() else {
                    state_done.status.set_text("Formato file degli appunti non supportato.");return;
                };
                let files=list.files();
                if files.is_empty() {
                    state_done.status.set_text("Nessun file negli appunti.");return;
                }
                if files.iter().all(|f|f.path().is_some()){
                    let sources=files.iter().filter_map(|f|f.path()).collect();
                    start_reviewed_copy(&state_done,sources,target);
                } else {
                    let sources=files.iter().map(|f|f.uri().to_string()).collect();
                    start_gio_copy_into_local(&state_done,sources,target);
                }
            }
        );
    });
    let state=browser.clone();
    trash_button.connect_clicked(move |_| {
        let paths: Vec<PathBuf> = state.selected_paths.borrow().iter().cloned().collect();
        if paths.is_empty() {
            state.status.set_text("Seleziona uno o più file da spostare nel Cestino.");return;
        }
        // Only recoverable GIO trash, on a worker. No permanent-delete fallback.
        start_local_mutation(&state,LocalMutationKind::Trash,paths,None);
    });
    // Per-page keyboard navigation works even when other tabs are open.
    // GTK routes the event to the focused page; back/forward histories stay isolated.
    let key_nav = gtk::EventControllerKey::new();
    let go_back = back.clone();
    let go_forward = forward.clone();
    let go_up = up.clone();
    let do_refresh = refresh_button.clone();
    let do_search = browser.search.clone();
    let do_location = browser.location.clone();
    let rename_controls=rename_menu.clone();
    let do_hidden = hidden_toggle.clone();
    let do_copy = copy_button.clone();
    let do_cut = cut_button.clone();
    let do_paste = paste_button.clone();
    let do_properties = toolbar_properties.clone();
    let do_rename = rename_name.clone();
    let do_trash = trash_button.clone();
    let do_undo=undo_button.clone();let do_redo=redo_button.clone();
    let selected_for_all=browser.selected_paths.clone();
    let visible_for_all=browser.visible_paths.clone();
    let tile_buttons_for_all=browser.tile_buttons.clone();
    let views_for_keys=view_options.clone();
    let view_strip_for_keys=view_strip.clone();
    let toolbar_for_keys=browser.clone();
    let keyboard_drawer=browser.drawer.clone();
    let drawer_status=browser.status.clone();
    key_nav.connect_key_pressed(move |_, key, _, mods| {
        if key==gdk::Key::Escape && view_strip_for_keys.is_visible(){
            view_strip_for_keys.set_visible(false);
            return glib::Propagation::Stop;
        }
        if mods.contains(gdk::ModifierType::ALT_MASK) {
            if key == gdk::Key::Left { go_back.emit_clicked(); return glib::Propagation::Stop; }
            if key == gdk::Key::Right { go_forward.emit_clicked(); return glib::Propagation::Stop; }
            if key == gdk::Key::Up { go_up.emit_clicked(); return glib::Propagation::Stop; }
        }
        if key == gdk::Key::F5 { do_refresh.emit_clicked(); return glib::Propagation::Stop; }
        if mods.contains(gdk::ModifierType::ALT_MASK) && key == gdk::Key::Return {
            do_properties.emit_clicked(); return glib::Propagation::Stop;
        }
        if key == gdk::Key::F2 { rename_controls.popup(); return glib::Propagation::Stop; }
        // Do not steal text editing shortcuts from the search, location or
        // rename entry. Ctrl+C/X/V there must still work on selected text.
        let typing = [&do_search,&do_location,&do_rename].iter()
            .any(|entry|entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));
        if mods.contains(gdk::ModifierType::CONTROL_MASK) {
            if key == gdk::Key::f { do_search.grab_focus(); return glib::Propagation::Stop; }
            if key == gdk::Key::l { begin_location_edit(&toolbar_for_keys); return glib::Propagation::Stop; }
            if key == gdk::Key::h { do_hidden.set_active(!do_hidden.is_active()); return glib::Propagation::Stop; }
            if !typing {
                if mods.contains(gdk::ModifierType::SHIFT_MASK)&&matches!(key,gdk::Key::d|gdk::Key::D) {
                    let paths=selected_for_all.borrow().iter().cloned().collect::<Vec<_>>();
                    if !paths.is_empty(){keyboard_drawer.add_paths(paths,drawer_status.clone());}
                    return glib::Propagation::Stop;
                }
                if let Some(index)=key.to_unicode().and_then(|c|c.to_digit(10)).filter(|&n|(1..=5).contains(&n)){
                    views_for_keys[(index-1) as usize].1.set_active(true);
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::a {
                    let mut selected=selected_for_all.borrow_mut();
                    selected.clear();
                    selected.extend(visible_for_all.borrow().iter().cloned());
                    for (path, button) in tile_buttons_for_all.borrow().iter() {
                        if selected.contains(path) { button.add_css_class("files-tile-selected"); }
                    }
                    drop(selected);
                    update_toolbar_selection(&toolbar_for_keys);
                    return glib::Propagation::Stop;
                }
                if matches!(key,gdk::Key::z|gdk::Key::Z)&&mods.contains(gdk::ModifierType::SHIFT_MASK){if do_redo.is_sensitive(){do_redo.emit_clicked();}return glib::Propagation::Stop;}
                if key==gdk::Key::z{if do_undo.is_sensitive(){do_undo.emit_clicked();}return glib::Propagation::Stop;}
                if key==gdk::Key::y{if do_redo.is_sensitive(){do_redo.emit_clicked();}return glib::Propagation::Stop;}
                if key == gdk::Key::c { do_copy.emit_clicked(); return glib::Propagation::Stop; }
                if key == gdk::Key::x { do_cut.emit_clicked(); return glib::Propagation::Stop; }
                if key == gdk::Key::v { do_paste.emit_clicked(); return glib::Propagation::Stop; }
            }
        }
        if key == gdk::Key::Delete && !typing { do_trash.emit_clicked(); return glib::Propagation::Stop; }
        glib::Propagation::Proceed
    });
    root.add_controller(key_nav);
    type_filter::install(&scroll,&browser.search,&view_strip);
    // Drops from GTK/Qt file lists currently negotiate COPY only.
    attach_drop(&scroll, None, browser.clone());
    // Releasing a notebook page must stop outstanding monitor callbacks and
    // background reads; stale completions must not repaint a closed tab.
    let closing=browser.clone();
    page.connect_unrealize(move |_| {
        if let Some(cancel)=closing.active_job.borrow().as_ref(){cancel.store(true,Ordering::Release);}
        // A removed tab must invalidate both pending listing results and
        // already-scheduled idle slices that create GTK rows. Cancellation
        // flags alone do not stop a render already handed to the UI thread.
        closing.listing_generation.set(closing.listing_generation.get().wrapping_add(1));
        // Also suppress the delayed search refresh, which otherwise could
        // restart a worker after the tab has been detached.
        closing.search_revision.set(closing.search_revision.get().wrapping_add(1));
        closing.monitor_epoch.set(closing.monitor_epoch.get().wrapping_add(1));
        closing.monitor_dirty.set(false);
        closing.place_request.set(closing.place_request.get().wrapping_add(1));
        closing.rendered_listing.borrow_mut().take();
        closing.rendering_listing.set(false);
        detach_tile_popovers(&closing);
        closing.tile_buttons.borrow_mut().clear();
        closing.detail_cells.borrow_mut().clear();
        if let Some(monitor)=closing.monitor.borrow_mut().take(){monitor.cancel();}
        if let Some(cancel)=closing.listing_cancel.borrow_mut().take(){
            cancel.store(true,Ordering::Release);
        }
        if let Some(cancel)=closing.thumbnail_cancel.borrow_mut().take(){
            cancel.store(true,Ordering::Release);
        }
        if let Some(pending)=closing.listing_pending.borrow_mut().take(){
            pending.cancelled.store(true,Ordering::Release);
        }
        if let Some(pending)=closing.thumbnail_pending.borrow_mut().take(){
            pending.cancelled.store(true,Ordering::Release);
        }
    });
    refresh(&browser);
    watch_directory(&browser);
    let trash=trash_tab::create(&browser);
    place_stack.add_named(&trash,Some("trash"));
    if initial_trash{show_trash(&browser,false);}
    page
}

/// The visible tabs live in the native GTK HeaderBar. The Notebook only
/// manages the pages, so there is no duplicated title or second tab bar.
fn sync_tab_highlights(
    notebook: &gtk::Notebook,
    headers: &Rc<RefCell<Vec<(GtkBox, GtkBox, Label)>>>,
    window: &ApplicationWindow,
) {
    let active = notebook.current_page();
    for (page, tab, title) in headers.borrow().iter() {
        if notebook.page_num(page) == active {
            tab.add_css_class("files-tab-active");
            // Compositor IPC and taskbar hover chooser can identify the
            // folder shown in each *window*, not just "Melania Files".
            window.set_title(Some(&format!("{} — Melania Files", title.label())));
        } else {
            tab.remove_css_class("files-tab-active");
        }
    }
}

/// A closed tab keeps only its location, never the GTK widgets, GIO monitor
/// or a background operation from the destroyed tab.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClosedFilesTab {
    Local(PathBuf),
    Remote(String),
}
const MAX_RECENT_FILES_TABS: usize = 16;

impl ClosedFilesTab {
    fn from_location(location: &str) -> Option<Self> {
        if location==recent_tab::URI||location==collections_tab::URI||zip_tab::path_from_uri(location).is_some(){return Some(Self::Remote(location.to_owned()));}
        if location.contains("://") {
            let file = gio::File::for_uri(location);
            if file.uri().as_str() == location {
                return Some(Self::Remote(location.to_owned()));
            }
            return None;
        }
        let path = PathBuf::from(location);
        if path.is_absolute() { Some(Self::Local(path)) } else { None }
    }
    fn location(&self) -> String {
        match self {
            Self::Local(path) => path.to_string_lossy().into_owned(),
            Self::Remote(uri) => uri.clone(),
        }
    }
}
fn push_closed_file_tab(history:&mut Vec<ClosedFilesTab>,location:ClosedFilesTab) {
    if history.len()==MAX_RECENT_FILES_TABS {history.remove(0);}
    history.push(location);
}
fn remember_closed_files_tab(
    recently_closed: &Rc<RefCell<Vec<ClosedFilesTab>>>,
    title: &Label,
) {
    let Some(location) = title.tooltip_text()
        .and_then(|text| ClosedFilesTab::from_location(&text)) else{return;};
    push_closed_file_tab(&mut recently_closed.borrow_mut(),location);
}

/// A drag ticket is kept only for the duration of one active GTK gesture.
/// The process-local registry prevents external text/URI drops from spoofing
/// a tab move and keeps the file drag-and-drop protocol COPY-only.
#[derive(Clone)]
struct FilesTabDrag {
    token: String,
    location: ClosedFilesTab,
    source_window: glib::WeakRef<ApplicationWindow>,
    source_page: glib::WeakRef<GtkBox>,
    source_notebook: glib::WeakRef<gtk::Notebook>,
    finish_move: Rc<dyn Fn()>,
}
impl FilesTabDrag {
    fn source_is_alive(&self) -> bool {
        let (Some(page),Some(notebook),Some(_window))=(
            self.source_page.upgrade(),
            self.source_notebook.upgrade(),
            self.source_window.upgrade(),
        ) else{return false;};
        notebook.page_num(&page).is_some()
    }
}
thread_local! {
    static ACTIVE_FILES_TAB_DRAG: RefCell<Option<FilesTabDrag>> = const { RefCell::new(None) };
}

fn active_files_tab_drag(token: &str) -> Option<FilesTabDrag> {
    ACTIVE_FILES_TAB_DRAG.with(|state|
        state.borrow().as_ref()
            .filter(|drag|drag.token==token && drag.source_is_alive())
            .cloned())
}
fn clear_files_tab_drag(token: &str) {
    ACTIVE_FILES_TAB_DRAG.with(|state| {
        if state.borrow().as_ref().is_some_and(|drag|drag.token==token) {
            state.borrow_mut().take();
        }
    });
}
fn detach_files_tab_on_cancel(reason: gdk::DragCancelReason,outside_app:bool) -> bool {
    // GTK Wayland may classify a release on the desktop as Error after the
    // compositor sends wl_data_source.cancelled, rather than NoTarget.
    // Only accept that classification when GDK confirms the pointer left
    // every surface of this application. Escape and in-app errors never tear
    // a tab off.
    matches!(reason,gdk::DragCancelReason::NoTarget)
        || (matches!(reason,gdk::DragCancelReason::Error) && outside_app)
}

/// A successful destination tab must exist before the source is closed.
/// This copies only the navigated location, not a GTK widget or file content.
fn import_dragged_files_tab(
    token: &str,
    target_window: &ApplicationWindow,
    target_notebook: &gtk::Notebook,
    target_add: &Button,
    target_next: &Rc<RefCell<Option<ClosedFilesTab>>>,
) -> bool {
    let Some(drag)=active_files_tab_drag(token) else{return false;};
    if drag.source_window.upgrade().as_ref()==Some(target_window){return false;}
    let before=target_notebook.n_pages();
    *target_next.borrow_mut()=Some(drag.location.clone());
    target_add.emit_clicked();
    if target_notebook.n_pages()<=before {
        target_next.borrow_mut().take();
        return false;
    }
    clear_files_tab_drag(token);
    (drag.finish_move)();
    if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
        eprintln!("MELANIA_FILES_CROSS_WINDOW_TAB_MOVE=success");
    }
    true
}

/// GTK may classify a desktop release as NoTarget or (on Wayland) Error.
/// Escape is always ignored, and an Error is accepted only when the pointer
/// is outside every surface of the Files process.
fn detach_dragged_files_tab(token: &str,reason: gdk::DragCancelReason,
                              outside_app:bool) -> bool {
    if !detach_files_tab_on_cancel(reason,outside_app) {
        clear_files_tab_drag(token);
        return false;
    }
    let Some(drag)=active_files_tab_drag(token) else{return false;};
    let Some(window)=drag.source_window.upgrade() else{return false;};
    let Some(app)=window.application().and_then(|app|app.downcast::<Application>().ok())
        else{return false;};
    let before=app.windows().len();
    create_files_window(&app,Some(drag.location.location()));
    if app.windows().len()<=before{return false;}
    clear_files_tab_drag(token);
    (drag.finish_move)();
    if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
        eprintln!("MELANIA_FILES_TAB_TEAROFF=success");
    }
    true
}

/// A closed tab is restored by opening its URI again. No GTK resources or
/// running transfer workers survive the previous page's lifetime.
fn reopen_closed_files_tab(history:&Rc<RefCell<Vec<ClosedFilesTab>>>,
                           pending:&Rc<RefCell<Option<ClosedFilesTab>>>,new_button:&Button) {
    if let Some(place)=history.borrow_mut().pop() {
        *pending.borrow_mut()=Some(place);
        new_button.emit_clicked();
    }
}

/// Close a tab by its page identity rather than a saved numeric index.
fn close_files_tab(notebook:&gtk::Notebook,strip:&GtkBox,
                   headers:&Rc<RefCell<Vec<(GtkBox,GtkBox,Label)>>>,
                   window:&ApplicationWindow,page:&GtkBox,
                   recently_closed:&Rc<RefCell<Vec<ClosedFilesTab>>>, remember:bool) {
    // Melania retains the final open tab instead of unexpectedly closing the
    // whole file manager. Both the X and Ctrl+W use this exact same rule.
    if notebook.n_pages()<=1{return;}
    let Some(index)=notebook.page_num(page) else{return;};
    let entry=headers.borrow().iter()
        .find(|(candidate,_,_)|candidate==page)
        .map(|(_,heading,title)|(heading.clone(),title.clone()));
    if let Some((heading,title))=entry {
        if remember { remember_closed_files_tab(recently_closed,&title); }
        detach_child_popovers(&heading);
        strip.remove(&heading);
    }
    headers.borrow_mut().retain(|(candidate,_,_)|candidate!=page);
    notebook.remove_page(Some(index));
    sync_tab_highlights(notebook,headers,window);
    if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
        report_files_tab_count(headers.borrow().len());
    }
}

/// One source of truth for keyboard, context-menu and pointer tab reorder.
/// The hidden Notebook and the visible titlebar rail must never disagree.
fn reorder_files_tab(notebook:&gtk::Notebook,strip:&GtkBox,
                     headers:&Rc<RefCell<Vec<(GtkBox,GtkBox,Label)>>>,
                     window:&ApplicationWindow,page:&GtkBox,destination:u32) -> bool {
    let Some(origin)=notebook.page_num(page) else{return false;};
    let destination=destination.min(notebook.n_pages().saturating_sub(1));
    if origin==destination{return false;}
    notebook.reorder_child(page,Some(destination));
    let (heading,previous)={
        let registered=headers.borrow();
        let heading=registered.iter().find(|(p,_,_)|p==page).map(|(_,h,_)|h.clone());
        let previous=if destination==0{None}else{
            registered.iter()
                .find(|(p,_,_)|notebook.page_num(p)==Some(destination-1))
                .map(|(_,h,_)|h.clone())
        };
        (heading,previous)
    };
    if let Some(heading)=heading {
        strip.reorder_child_after(&heading,previous.as_ref());
    }
    sync_tab_highlights(notebook,headers,window);
    true
}

/// A drop on the left/right half of a tab selects the adjacent insertion
/// slot. Removing a source from before that slot shifts the index by one.
fn tab_drop_destination(source:u32,target:u32,after:bool)->u32 {
    let insertion=target.saturating_add(u32::from(after));
    if source<insertion{insertion-1}else{insertion}
}

fn close_other_files_tabs(notebook:&gtk::Notebook,strip:&GtkBox,
                          headers:&Rc<RefCell<Vec<(GtkBox,GtkBox,Label)>>>,
                          window:&ApplicationWindow,keep:&GtkBox,right_only:bool,
                          recently_closed:&Rc<RefCell<Vec<ClosedFilesTab>>>){
    let keep_index=notebook.page_num(keep).unwrap_or(0);
    let to_close:Vec<GtkBox>=headers.borrow().iter()
        .filter(|(page,_,_)|page!=keep &&
            (!right_only || notebook.page_num(page).is_some_and(|index|index>keep_index)))
        .map(|(page,_,_)|page.clone()).collect();
    for page in to_close {
        close_files_tab(notebook,strip,headers,window,&page,recently_closed,true);
    }
}

/// Reveal the active tab when the rail is narrower than the total set.
fn reveal_active_files_tab(notebook:&gtk::Notebook,strip:&GtkBox,
                           headers:&Rc<RefCell<Vec<(GtkBox,GtkBox,Label)>>>,
                           scroll:&ScrolledWindow) {
    let active=notebook.current_page();
    let target=headers.borrow().iter().find(|(page,_,_)|notebook.page_num(page)==active)
        .map(|(_,tab,_)|tab.clone());
    let Some(tab)=target else{return;};
    let scroller=scroll.clone();
    let rail=strip.clone();
    glib::idle_add_local_once(move ||{
        let Some((x,_))=tab.translate_coordinates(&rail,0.0,0.0) else{return;};
        let adjustment=scroller.hadjustment();
        let left=adjustment.value();
        let visible=adjustment.page_size();
        if visible<=0.0{return;}
        if x<left {adjustment.set_value(x);}
        else if x+f64::from(tab.width())>left+visible{
            adjustment.set_value(x+f64::from(tab.width())-visible);
        }
    });
}

/// Append the new tab AFTER the existing ones. "+" remains the first item.
fn append_browser_tab(
    notebook: &gtk::Notebook,
    tab_strip: &GtkBox,
    headers: &Rc<RefCell<Vec<(GtkBox, GtkBox, Label)>>>,
    window: &ApplicationWindow,
    path: PathBuf,
    pending: Rc<RefCell<Option<PendingTransfer>>>,
    shared_drawer: Rc<temporary_drawer::Shared>,
    title: &str,
    open_remote: Rc<dyn Fn(String)>,
    new_button: &Button,
    recently_closed: &Rc<RefCell<Vec<ClosedFilesTab>>>,
    next_tab_location: &Rc<RefCell<Option<ClosedFilesTab>>>,
    initial_trash:bool,
) {
    let text = Label::new(Some(title));
    text.set_tooltip_text(Some(&path.display().to_string()));
    let child=file_tab(path,pending,shared_drawer,text.clone(),open_remote,initial_trash);
    append_file_page(notebook,tab_strip,headers,window,text,child,"folder-symbolic",new_button,recently_closed,next_tab_location);
}
fn append_remote_tab(
    notebook: &gtk::Notebook,
    tab_strip: &GtkBox,
    headers: &Rc<RefCell<Vec<(GtkBox, GtkBox, Label)>>>,
    window: &ApplicationWindow,
    uri: &str,
    open_location:Rc<dyn Fn(String)>,
    new_button: &Button,
    recently_closed: &Rc<RefCell<Vec<ClosedFilesTab>>>,
    next_tab_location: &Rc<RefCell<Option<ClosedFilesTab>>>,
) {
    if uri==recent_tab::URI {
        let title=Label::new(Some("File recenti"));title.set_tooltip_text(Some(uri));
        let child=recent_tab::create(open_location);
        append_file_page(notebook,tab_strip,headers,window,title,child,"document-open-recent",new_button,recently_closed,next_tab_location);
    }else if uri==collections_tab::URI{
        let title=Label::new(Some("Raccolte"));title.set_tooltip_text(Some(uri));
        let child=collections_tab::create(open_location);
        append_file_page(notebook,tab_strip,headers,window,title,child,"folder-saved-search",new_button,recently_closed,next_tab_location);
    }else if let Some(path)=zip_tab::path_from_uri(uri){
        let title=Label::new(Some(&path.file_name().unwrap_or_default().to_string_lossy()));
        title.set_tooltip_text(Some(uri));
        let child=zip_tab::create(path);
        append_file_page(notebook,tab_strip,headers,window,title,child,"package-x-generic",new_button,recently_closed,next_tab_location);
    }else{
        let title=Label::new(Some("Rete"));
        title.set_tooltip_text(Some(uri));
        let child=gio_remote::create(uri,title.clone());
        append_file_page(notebook,tab_strip,headers,window,title,child,"folder-symbolic",new_button,recently_closed,next_tab_location);
    }
}
/// Shared Nautilus-style tab bar for local and GVfs pages. The GTK Notebook
/// still owns actual pages, while the compact headerbar renders their handles.
#[derive(Clone,Copy)]
enum FilesTabAction { Select, New, Close, CloseOthers, CloseRight, MoveLeft, MoveRight, RestoreClosed, MoveToWindow }

fn append_file_page(
    notebook: &gtk::Notebook,
    tab_strip: &GtkBox,
    headers: &Rc<RefCell<Vec<(GtkBox, GtkBox, Label)>>>,
    window: &ApplicationWindow,
    text: Label,
    child: GtkBox,
    icon_name: &str,
    new_button: &Button,
    recently_closed: &Rc<RefCell<Vec<ClosedFilesTab>>>,
    next_tab_location: &Rc<RefCell<Option<ClosedFilesTab>>>,
) {
    let tab = GtkBox::new(Orientation::Horizontal, 2);
    tab.add_css_class("files-top-tab");
    tab.set_valign(Align::End);
    tab.set_widget_name(&format!("melania-tab-{}",NEXT_FILES_TAB_ID.fetch_add(1,Ordering::Relaxed)));
    let tab_button = Button::new();
    tab_button.add_css_class("files-top-tab-select");
    tab_button.set_hexpand(true);
    let tab_contents = GtkBox::new(Orientation::Horizontal, 7);
    let semantic_tab_icon=|text:&Label|{
        let target=text.tooltip_text();
        match target.as_deref(){
            Some(trash_tab::URI)=>"user-trash",
            Some(path) if path.starts_with('/')=>entry_icon(Path::new(path),true),
            _=>"folder-symbolic",
        }
    };
    let icon=Image::from_icon_name(if icon_name=="folder-symbolic"{semantic_tab_icon(&text)}else{icon_name});
    icon.set_pixel_size(16);
    if icon_name=="folder-symbolic"{
        let weak_icon=icon.downgrade();
        text.connect_notify_local(Some("tooltip-text"),move |text,_|{
            if let Some(icon)=weak_icon.upgrade(){
                icon.set_icon_name(Some(semantic_tab_icon(text)));
            }
        });
    }
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(17);
    text.set_hexpand(true);
    text.set_xalign(0.0);
    tab_contents.append(&icon);
    tab_contents.append(&text);
    tab_button.set_child(Some(&tab_contents));
    // Text glyph avoids missing symbolic icons in isolated custom icon themes.
    let close = Button::with_label("×");
    close.add_css_class("files-tab-close");
    close.set_tooltip_text(Some("Chiudi scheda (Ctrl+W)"));
    tab.append(&tab_button);
    tab.append(&close);

    // Nautilus opens a new tab immediately to the right of the active page.
    // The plus button itself stays at the far end of the scrollable tab rail.
    let previous=notebook.current_page();
    let index=notebook.append_page(&child,None::<&gtk::Widget>);
    headers.borrow_mut().push((child.clone(),tab.clone(),text.clone()));
    tab_strip.append(&tab);
    if let Some(active)=previous {
        let after=(active+1).min(index);
        if after<index {
            reorder_files_tab(notebook,tab_strip,headers,window,&child,after);
        }
    }
    notebook.set_current_page(notebook.page_num(&child));
    sync_tab_highlights(notebook,headers,window);
    if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
        report_files_tab_count(headers.borrow().len());
    }

    // The title label is owned by this page: retaining the page here can
    // create a reference cycle (label signal -> page -> browser -> label).
    // Resolve only live widgets when a folder changes its displayed name.
    let tabs_for_title=notebook.downgrade();
    let page_for_title=child.downgrade();
    let window_for_title=window.downgrade();
    text.connect_label_notify(move |label| {
        if let (Some(tabs), Some(page), Some(window))=(
            tabs_for_title.upgrade(), page_for_title.upgrade(), window_for_title.upgrade()
        ) {
            if tabs.page_num(&page)==tabs.current_page() {
                window.set_title(Some(&format!("{} — Melania Files",label.label())));
            }
        }
    });

    // Only weak references are captured by tab controls, so closing a tab
    // does not keep its file monitors and GTK widgets alive indefinitely.
    let weak_pages=notebook.downgrade();
    let weak_strip=tab_strip.downgrade();
    let weak_window=window.downgrade();
    let weak_page=child.downgrade();
    let weak_new=new_button.downgrade();
    let weak_headers=Rc::downgrade(headers);
    let closed_for_actions=recently_closed.clone();
    let next_for_actions=next_tab_location.clone();
    let dispatch:Rc<dyn Fn(FilesTabAction)>=Rc::new(move |action|{
        let (Some(pages),Some(strip),Some(window),Some(page),Some(headers))=(
            weak_pages.upgrade(),weak_strip.upgrade(),weak_window.upgrade(),
            weak_page.upgrade(),weak_headers.upgrade()) else{return;};
        match action {
            FilesTabAction::Select=>{
                if let Some(index)=pages.page_num(&page){pages.set_current_page(Some(index));}
            },
            FilesTabAction::New=>{
                if let Some(index)=pages.page_num(&page){pages.set_current_page(Some(index));}
                if let Some(button)=weak_new.upgrade(){button.emit_clicked();}
            },
            FilesTabAction::Close=>close_files_tab(
                &pages,&strip,&headers,&window,&page,&closed_for_actions,true),
            FilesTabAction::CloseOthers=>{
                close_other_files_tabs(&pages,&strip,&headers,&window,&page,false,&closed_for_actions)
            },
            FilesTabAction::CloseRight=>{
                close_other_files_tabs(&pages,&strip,&headers,&window,&page,true,&closed_for_actions)
            },
            FilesTabAction::RestoreClosed=>{
                if let Some(button)=weak_new.upgrade(){
                    reopen_closed_files_tab(&closed_for_actions,&next_for_actions,&button);
                }
            },
            FilesTabAction::MoveToWindow=>{
                if let Some(place)=headers.borrow().iter().find(|(candidate,_,_)|candidate==&page)
                    .and_then(|(_,_,title)|title.tooltip_text())
                    .and_then(|text|ClosedFilesTab::from_location(&text)) {
                    if let Some(app)=window.application()
                        .and_then(|app|app.downcast::<Application>().ok()){
                        // The new application window retains its own independent
                        // navigation state; remove the original page only after
                        // creating a new destination window.
                        create_files_window(&app,Some(place.location()));
                        if pages.n_pages()>1 {
                            close_files_tab(&pages,&strip,&headers,&window,&page,&closed_for_actions,false);
                        }else{
                            window.close();
                        }
                    }
                }
            },
            FilesTabAction::MoveLeft|FilesTabAction::MoveRight=>{
                if let Some(index)=pages.page_num(&page){
                    let target=if matches!(action,FilesTabAction::MoveLeft) {
                        index.saturating_sub(1)
                    }else{(index+1).min(pages.n_pages().saturating_sub(1))};
                    reorder_files_tab(&pages,&strip,&headers,&window,&page,target);
                }
            }
        }
    });
    let select=dispatch.clone();
    tab_button.connect_clicked(move |_|select(FilesTabAction::Select));
    let close_action=dispatch.clone();
    close.connect_clicked(move |_|close_action(FilesTabAction::Close));

    let middle=gtk::GestureClick::new();
    middle.set_button(2);
    let close_middle=dispatch.clone();
    middle.connect_released(move |_,_,_,_|close_middle(FilesTabAction::Close));
    tab.add_controller(middle);

    // A native GTK popover presents the familiar Nautilus tab operations.
    let menu=gtk::Popover::new();
    menu.add_css_class("files-tab-menu");
    menu.set_has_arrow(false);
    menu.set_autohide(true);
    menu.set_parent(&tab);
    let actions=GtkBox::new(Orientation::Vertical,3);
    actions.add_css_class("files-tab-menu-items");
    for (caption,command) in [
        ("Nuova scheda",FilesTabAction::New),
        ("Sposta scheda a sinistra",FilesTabAction::MoveLeft),
        ("Sposta scheda a destra",FilesTabAction::MoveRight),
        ("Chiudi scheda",FilesTabAction::Close),
        ("Chiudi altre schede",FilesTabAction::CloseOthers),
        ("Chiudi schede a destra",FilesTabAction::CloseRight),
        ("Riapri ultima scheda chiusa",FilesTabAction::RestoreClosed),
        ("Sposta scheda in nuova finestra",FilesTabAction::MoveToWindow),
    ] {
        let button=Button::with_label(caption);
        button.add_css_class("files-tab-menu-item");
        button.set_halign(Align::Fill);
        let dispatch=dispatch.clone();
        let weak_menu=menu.downgrade();
        button.connect_clicked(move |_| {
            if let Some(popover)=weak_menu.upgrade(){popover.popdown();}
            dispatch(command);
        });
        actions.append(&button);
    }
    menu.set_child(Some(&actions));
    let right_click=gtk::GestureClick::new();
    right_click.set_button(3);
    let weak_menu=menu.downgrade();
    right_click.connect_pressed(move |_,_,x,y|{
        if let Some(popover)=weak_menu.upgrade(){
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32,y as i32,1,1)));
            popover.popup();
        }
    });
    tab.add_controller(right_click);

    // Drag a tab onto either half of another tab to reorder it. This
    // represents TAB handles only; no file DnD/clipboard payload is changed.
    let drag_source=gtk::DragSource::new();
    drag_source.set_actions(gdk::DragAction::MOVE);
    let drag_token=tab.widget_name().to_string();
    drag_source.connect_prepare(move |_,_,_|{
        Some(gdk::ContentProvider::for_value(&drag_token.to_value()))
    });
    // The source window retains no strong GTK widget refs in a live drag:
    // even when its last tab is moved, the destination stays independently
    // mapped and monitor/worker cleanup follows the usual close path.
    let weak_source_pages=notebook.downgrade();
    let weak_source_strip=tab_strip.downgrade();
    let weak_source_page=child.downgrade();
    let weak_source_window=window.downgrade();
    let weak_source_headers=Rc::downgrade(headers);
    let weak_source_history=Rc::downgrade(recently_closed);
    let finish_move:Rc<dyn Fn()>=Rc::new(move ||{
        let (Some(pages),Some(strip),Some(page),Some(window),Some(headers),Some(history))=(
            weak_source_pages.upgrade(),weak_source_strip.upgrade(),
            weak_source_page.upgrade(),weak_source_window.upgrade(),
            weak_source_headers.upgrade(),weak_source_history.upgrade()) else{return;};
        if pages.page_num(&page).is_none(){return;}
        if pages.n_pages()>1 {
            close_files_tab(&pages,&strip,&headers,&window,&page,&history,false);
        }else{
            window.close();
        }
    });
    let weak_drag_title=text.downgrade();
    let weak_drag_window=window.downgrade();
    let weak_drag_page=child.downgrade();
    let weak_drag_notebook=notebook.downgrade();
    let token_for_begin=tab.widget_name().to_string();
    drag_source.connect_drag_begin(move |_,_|{
        let Some(location)=weak_drag_title.upgrade()
            .and_then(|label|label.tooltip_text())
            .and_then(|text|ClosedFilesTab::from_location(&text)) else{return;};
        if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
            eprintln!("MELANIA_FILES_TAB_DRAG_BEGIN token={}",token_for_begin);
        }
        ACTIVE_FILES_TAB_DRAG.with(|state| *state.borrow_mut()=Some(FilesTabDrag {
            token:token_for_begin.clone(),
            location,
            source_window:weak_drag_window.clone(),
            source_page:weak_drag_page.clone(),
            source_notebook:weak_drag_notebook.clone(),
            finish_move:finish_move.clone(),
        }));
    });
    let token_for_cancel=tab.widget_name().to_string();
    drag_source.connect_drag_cancel(move |_,drag,reason|{
        let (hover,x,y)=drag.device().surface_at_position();
        let outside_app=hover.is_none();
        if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
            eprintln!("MELANIA_FILES_TAB_DRAG_CANCEL token={} reason={reason:?} surface_known={} x={x:.1} y={y:.1}",
                      token_for_cancel,hover.is_some());
        }
        detach_dragged_files_tab(&token_for_cancel,reason,outside_app)
    });
    let token_for_end=tab.widget_name().to_string();
    drag_source.connect_drag_end(move |_,_,delete_data|{
        if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
            eprintln!("MELANIA_FILES_TAB_DRAG_END token={} delete={delete_data}",token_for_end);
        }
        clear_files_tab_drag(&token_for_end);
    });
    tab.add_controller(drag_source);
    let drop=gtk::DropTarget::new(String::static_type(),gdk::DragAction::MOVE);
    let weak_pages=notebook.downgrade();
    let weak_strip=tab_strip.downgrade();
    let weak_window=window.downgrade();
    let weak_page=child.downgrade();
    let weak_tab=tab.downgrade();
    let weak_headers=Rc::downgrade(headers);
    let weak_target_add=new_button.downgrade();
    let target_next=next_tab_location.clone();
    drop.connect_drop(move |_,value,x,_|{
        let Ok(token)=value.get::<String>() else{return false;};
        if !token.starts_with("melania-tab-"){return false;}
        let (Some(pages),Some(strip),Some(window),Some(page),Some(tab),Some(headers))=(
            weak_pages.upgrade(),weak_strip.upgrade(),weak_window.upgrade(),
            weak_page.upgrade(),weak_tab.upgrade(),weak_headers.upgrade()) else{return false;};
        let Some(active)=active_files_tab_drag(&token) else{return false;};
        let right_half=x>f64::from(tab.width())/2.0;
        if active.source_window.upgrade().as_ref()!=Some(&window) {
            let Some(add)=weak_target_add.upgrade() else{return false;};
            if !import_dragged_files_tab(&token,&window,&pages,&add,&target_next) {
                return false;
            }
            // The imported tab is now the active page. Insert it immediately
            // before/after the tab on which the user released the pointer.
            let Some(imported)=pages.current_page().and_then(|index|pages.nth_page(Some(index)))
                .and_then(|widget|widget.downcast::<GtkBox>().ok()) else{return true;};
            let Some(target)=pages.page_num(&page) else{return true;};
            let destination=target.saturating_add(u32::from(right_half));
            reorder_files_tab(&pages,&strip,&headers,&window,&imported,destination);
            return true;
        }
        let source=headers.borrow().iter()
            .find(|(_,heading,_)|heading.widget_name().as_str()==token)
            .map(|(source,_,_)|source.clone());
        let Some(source)=source else{return false;};
        let (Some(from),Some(target))=(pages.page_num(&source),pages.page_num(&page))
            else{return false;};
        let destination=tab_drop_destination(from,target,right_half);
        reorder_files_tab(&pages,&strip,&headers,&window,&source,destination)
    });
    tab.add_controller(drop);
}

/// The nested Wayland compositor does not yet expose a formal panel work area.
/// Size the *initial* window to leave room for the 52 px Aero taskbar and a
/// titlebar/placement margin. It remains freely resizable/maximizable.
fn files_initial_size(screen_width: i32, screen_height: i32) -> (i32, i32) {
    let width = if screen_width > 0 {(screen_width - 56).clamp(560, 1160)} else {1100};
    let height = if screen_height > 0 {(screen_height - 145).clamp(450, 720)} else {620};
    (width,height)
}

fn install_files_styles(){
    thread_local!{static INSTALLED:Cell<bool>=const{Cell::new(false)};}
    if gdk::Display::default().is_none()||INSTALLED.with(|installed|installed.replace(true)){return;}
    let css = gtk::CssProvider::new();
    #[allow(deprecated)]
    css.load_from_data(include_str!("../assets/style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let chrome_css = gtk::CssProvider::new();
    chrome_css.load_from_data(include_str!("../../branding/window-chrome-win7.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &chrome_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);
    }
}

fn create_files_window(app: &Application, explicitly_requested: Option<String>) {
    let startup_clock=Instant::now();
    install_files_ui_stall_probe();
    melania_config::gtk_font::apply_default("Files");
    setup_melania_icon_theme();
    install_files_styles();
    let screen = gdk::Display::default()
        .and_then(|display| display.monitors().item(0))
        .and_then(|object| object.downcast::<gdk::Monitor>().ok())
        .map(|monitor| monitor.geometry());
    let (initial_width, initial_height) = screen.map(|rect| {
        files_initial_size(rect.width(), rect.height())
    }).unwrap_or_else(|| files_initial_size(1280, 800));
    let window = ApplicationWindow::builder().application(app)
        .title("Melania Files")
        .default_width(initial_width).default_height(initial_height).build();
    window.add_css_class("melania-files-window");
    let appearance = melania_config::load().unwrap_or_default();
    window.add_css_class(&format!("melania-theme-{}", appearance.appearance_theme()));
    if let Some(gtk_settings) = gtk::Settings::default() {
        gtk_settings.set_property("gtk-application-prefer-dark-theme", appearance.dark_mode);
    }
    // One integrated header: [+] [tabs...] [shared Win7 controls].
    // Same accessible, functional titlebar buttons as Melania Settings.
    let aero_header = gtk::HeaderBar::new();
    aero_header.add_css_class("files-aero-header");aero_header.add_css_class("files-win11-header");
    aero_header.add_css_class(&format!("melania-theme-{}", appearance.appearance_theme()));
    if appearance.high_contrast {
        window.add_css_class("high-contrast");
        aero_header.add_css_class("high-contrast");
    }
    window_controls::install(&window, &aero_header);
    files_session::report_close_button(&aero_header);
    if let Some(band)=appearance.aero_glass_band(){window.add_css_class(band);aero_header.add_css_class(band);}
    // Existing Aero windows update their glass intensity without restart.
    // Keep theme/icon selection at creation; do not make high-contrast glassy.
    if appearance.aero_glass_band().is_some() {
        let config_path=melania_config::config_path().ok();
        let weak_window=window.downgrade();
        let weak_header=aero_header.downgrade();
        let mut previous=appearance.aero_glass_band();
        let mut last_stamp=None;
        glib::timeout_add_local(Duration::from_millis(700),move ||{
            let (Some(window),Some(header))=(weak_window.upgrade(),weak_header.upgrade())else{
                return glib::ControlFlow::Break;
            };
            // Only read the small preference file after a changed inode/mtime.
            use std::os::unix::fs::MetadataExt;
            let stamp=config_path.as_ref().and_then(|path|fs::metadata(path).ok())
                .map(|m|(m.ino(),m.len(),m.mtime(),m.mtime_nsec()));
            if stamp==last_stamp {return glib::ControlFlow::Continue;}
            last_stamp=stamp;
            if let Ok(prefs)=melania_config::load(){
                // Keep the original window's appearance until it is reopened
                // (including its named icons). Intensity and accessibility
                // still take effect immediately within that Aero appearance.
                let mut live=appearance.clone();
                live.blur_strength=prefs.blur_strength;
                live.high_contrast=prefs.high_contrast;
                let band=live.aero_glass_band();
                if band!=previous{
                    for class in ["glass-low","glass-medium","glass-high","glass-max"]{
                        window.remove_css_class(class);header.remove_css_class(class);
                    }
                    if let Some(class)=band{window.add_css_class(class);header.add_css_class(class);}
                    // The high-contrast fallback is opaque.
                    if band.is_none(){window.add_css_class("high-contrast");header.add_css_class("high-contrast");}
                    else {window.remove_css_class("high-contrast");header.remove_css_class("high-contrast");}
                    previous=band;
                    if std::env::var_os("MELANIA_SMOKE_AERO_INTENSITY").is_some(){
                        eprintln!("MELANIA_FILES_GLASS_LIVE={}",band.unwrap_or("none"));
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }
    // Override GTK HeaderBar's automatic centered window-title widget:
    // the tabs ARE the titlebar, never add a duplicate app title.
    let no_title = GtkBox::new(Orientation::Horizontal, 0);
    aero_header.set_title_widget(Some(&no_title));
    // Nautilus-style plus stays visible even before a full icon theme loads.
    let add_button = Button::with_label("+");
    add_button.add_css_class("files-new-tab");
    add_button.add_css_class("files-new-tab-add");
    add_button.set_tooltip_text(Some("Nuova scheda (Ctrl+T)"));
    let tab_strip = GtkBox::new(Orientation::Horizontal, 2);
    tab_strip.add_css_class("files-top-tabs");
    let tab_scroll = ScrolledWindow::new();
    tab_scroll.add_css_class("files-tab-scroll");
    tab_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    tab_scroll.set_min_content_width(160);
    tab_scroll.set_max_content_width(850);
    tab_scroll.set_propagate_natural_width(true);
    tab_scroll.set_child(Some(&tab_strip));
    // One tab rail: open tabs followed by [+], never the reverse.
    let tab_rail = GtkBox::new(Orientation::Horizontal, 3);
    tab_rail.add_css_class("files-tab-rail");
    tab_rail.append(&tab_scroll);
    tab_rail.append(&add_button);
    // A readable label avoids a missing-icon square on incomplete icon themes.
    let network_button=Button::from_icon_name("network-workgroup-symbolic");
    network_button.add_css_class("files-new-tab");
    network_button.add_css_class("files-network-tab");
    network_button.set_tooltip_text(Some("Rete e server SMB/SFTP/WebDAV (GVfs)"));
    tab_rail.append(&network_button);
    aero_header.pack_start(&tab_rail);
    window.set_titlebar(Some(&aero_header));
    let frame = GtkBox::new(Orientation::Vertical, 0);
    let tabs = gtk::Notebook::new();
    tabs.set_show_tabs(false);
    tabs.set_vexpand(true);
    tabs.set_show_border(false);
    tabs.add_css_class("files-notebook");
    // Present a lightweight real Files window before constructing the full
    // GIO browser tab; GTK can paint its chrome while the first folder loads.
    let loading=Label::new(Some("Caricamento cartella…"));
    loading.add_css_class("files-loading");
    tabs.append_page(&loading,None::<&gtk::Widget>);
    let tab_headers: Rc<RefCell<Vec<(GtkBox, GtkBox, Label)>>> = Rc::new(RefCell::new(Vec::new()));
    let recently_closed: Rc<RefCell<Vec<ClosedFilesTab>>> = Rc::new(RefCell::new(Vec::new()));
    let window_closed=Rc::new(Cell::new(false));
    let closed_flag=window_closed.clone();
    let closed_tabs=tabs.downgrade();
    let closed_headers=Rc::downgrade(&tab_headers);
    window.connect_close_request(move |_|{
        closed_flag.set(true);
        if let (Some(tabs),Some(headers))=(closed_tabs.upgrade(),closed_headers.upgrade()){
            files_session::Controller::shared().closed(&tabs,&headers.borrow());
            for (_,heading,_) in headers.borrow().iter(){detach_child_popovers(heading);}
        }
        glib::Propagation::Proceed
    });
    let next_tab_location: Rc<RefCell<Option<ClosedFilesTab>>> = Rc::new(RefCell::new(None));
    // Accept tab drops on empty titlebar space as well as directly on a tab.
    // The same process-local ticket prevents file-copy drags and external
    // strings from being interpreted as movable tab handles.
    let rail_drop=gtk::DropTarget::new(String::static_type(),gdk::DragAction::MOVE);
    let rail_pages=tabs.downgrade();
    let rail_strip=tab_strip.downgrade();
    let rail_window=window.downgrade();
    let rail_add=add_button.downgrade();
    let rail_headers=tab_headers.clone();
    let rail_next=next_tab_location.clone();
    rail_drop.connect_drop(move |_,value,_,_| {
        let Ok(token)=value.get::<String>() else{return false;};
        let (Some(pages),Some(strip),Some(window),Some(add))=(
            rail_pages.upgrade(),rail_strip.upgrade(),rail_window.upgrade(),rail_add.upgrade())
            else{return false;};
        let Some(drag)=active_files_tab_drag(&token) else{return false;};
        if drag.source_window.upgrade().as_ref()==Some(&window) {
            let source=rail_headers.borrow().iter()
                .find(|(_,heading,_)|heading.widget_name().as_str()==token)
                .map(|(source,_,_)|source.clone());
            let Some(source)=source else{return false;};
            return reorder_files_tab(&pages,&strip,&rail_headers,&window,
                                     &source,pages.n_pages().saturating_sub(1));
        }
        import_dragged_files_tab(&token,&window,&pages,&add,&rail_next)
    });
    tab_rail.add_controller(rail_drop);
    let headers_for_switch = tab_headers.clone();
    let window_for_switch = window.clone();
    let scroll_for_switch = tab_scroll.clone();
    let strip_for_switch = tab_strip.clone();
    // The switch-page signal is emitted before GTK commits current_page().
    // Observe the actual page property instead, so the visible tab, title
    // and saved session always describe the page now shown by the notebook.
    tabs.connect_notify_local(Some("page"), move |notebook, _| {
        sync_tab_highlights(notebook, &headers_for_switch, &window_for_switch);
        reveal_active_files_tab(notebook,&strip_for_switch,&headers_for_switch,&scroll_for_switch);
    });

    let shared_pending:Rc<RefCell<Option<PendingTransfer>>>=Rc::new(RefCell::new(None));
    let shared_drawer=Rc::new(temporary_drawer::Shared::default());
    let trash_pending=shared_pending.clone();
    let trash_drawer=shared_drawer.clone();
    let weak_tabs=tabs.downgrade();
    let weak_strip=tab_strip.downgrade();
    let weak_window=window.downgrade();
    let weak_add=add_button.downgrade();
    let headers_for_remote=tab_headers.clone();
    let recent_for_remote=recently_closed.clone();
    let next_for_remote=next_tab_location.clone();
    let self_open:Rc<RefCell<Option<std::rc::Weak<dyn Fn(String)>>>>=Rc::new(RefCell::new(None));
    let self_for_remote=self_open.clone();
    let open_remote:Rc<dyn Fn(String)>=Rc::new(move |uri:String| {
        if let (Some(tabs),Some(strip),Some(window),Some(add))=(
            weak_tabs.upgrade(),weak_strip.upgrade(),weak_window.upgrade(),weak_add.upgrade()) {
            if let Some(open)=self_for_remote.borrow().as_ref().and_then(|weak|weak.upgrade()){
                if uri==trash_tab::URI{
                    append_browser_tab(&tabs,&strip,&headers_for_remote,&window,home(),trash_pending.clone(),trash_drawer.clone(),
                        "Cestino",open,&add,&recent_for_remote,&next_for_remote,true);
                }else{
                    append_remote_tab(&tabs,&strip,&headers_for_remote,&window,&uri,open,&add,
                                      &recent_for_remote,&next_for_remote);
                }
            }
        }
    });
    *self_open.borrow_mut()=Some(Rc::downgrade(&open_remote));
    let open_network=open_remote.clone();
    network_button.connect_clicked(move |_|open_network("network:///".to_owned()));
    let notebook = tabs.clone();
    let pending_for_add = shared_pending.clone();
    let drawer_for_add=shared_drawer.clone();
    let header_for_add = tab_headers.clone();
    let rail_for_add = tab_strip.clone();
    let window_for_add = window.clone();
    let remote_for_add=open_remote.clone();
    let new_button_for_tab=add_button.clone();
    let recent_for_add=recently_closed.clone();
    let next_for_add=next_tab_location.clone();
    add_button.connect_clicked(move |_| {
        // A Nautilus new tab starts in the currently visible folder/URI,
        // rather than unexpectedly resetting to Home.
        let current=notebook.current_page();
        let place=next_for_add.borrow_mut().take().map(|closed|closed.location())
            .or_else(||header_for_add.borrow().iter()
                .find(|(page,_,_)|notebook.page_num(page)==current)
                .and_then(|(_,_,title)|title.tooltip_text())
                .map(|uri|uri.to_string()));
        if let Some(uri)=place.as_deref().filter(|uri|uri.contains("://")){
            remote_for_add(uri.to_string());
        } else {
            let path=place.map(PathBuf::from).unwrap_or_else(home);
            let title=path.file_name().map(|name|name.to_string_lossy().into_owned())
                .filter(|name|!name.is_empty()).unwrap_or_else(||"Home".to_owned());
            append_browser_tab(&notebook, &rail_for_add, &header_for_add, &window_for_add,
                path, pending_for_add.clone(), drawer_for_add.clone(), &title, remote_for_add.clone(),
                &new_button_for_tab,&recent_for_add,&next_for_add,false);
        }
    });
    frame.append(&tabs);

    // GNOME/Nautilus tab shortcuts. Within-file shortcuts remain attached
    // to their own page; these only act on the window's tab view.
    let keys = gtk::EventControllerKey::new();
    let keys_notebook = tabs.clone();
    let keys_add = add_button.clone();
    let tab_headers_for_keys = tab_headers.clone();
    let strip_for_keys = tab_strip.clone();
    let window_for_keys = window.clone();
    let recent_for_keys=recently_closed.clone();
    let next_for_keys=next_tab_location.clone();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        let ctrl=modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let shift=modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        if modifiers.contains(gdk::ModifierType::ALT_MASK) && !ctrl {
            if let Some(digit)=key.to_unicode().and_then(|c|c.to_digit(10)){
                let count=keys_notebook.n_pages();
                if count>0{
                    let index=if digit==0{count-1}else{digit-1};
                    if index<count {keys_notebook.set_current_page(Some(index));}
                    return glib::Propagation::Stop;
                }
            }
        }
        if !ctrl{return glib::Propagation::Proceed;}
        if key == gdk::Key::t || key == gdk::Key::T {
            if shift {
                reopen_closed_files_tab(&recent_for_keys,&next_for_keys,&keys_add);
            }else{keys_add.emit_clicked();}
            return glib::Propagation::Stop;
        }
        if (key==gdk::Key::n || key==gdk::Key::N) && !shift {
            let location=tab_headers_for_keys.borrow().iter()
                .find(|(page,_,_)|keys_notebook.page_num(page)==keys_notebook.current_page())
                .and_then(|(_,_,title)|title.tooltip_text())
                .map(|text|text.to_string());
            if let Some(app)=window_for_keys.application()
                .and_then(|app|app.downcast::<Application>().ok()){
                create_files_window(&app,location);
            }
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::w || key == gdk::Key::W {
            if let Some(index)=keys_notebook.current_page(){
                if let Some(page)=keys_notebook.nth_page(Some(index))
                    .and_then(|page|page.downcast::<GtkBox>().ok()){
                    close_files_tab(&keys_notebook,&strip_for_keys,&tab_headers_for_keys,
                                    &window_for_keys,&page,&recent_for_keys,true);
                }
            }
            return glib::Propagation::Stop;
        }
        let count=keys_notebook.n_pages();
        if count<=1{return glib::Propagation::Proceed;}
        let current=keys_notebook.current_page().unwrap_or(0);
        if (key==gdk::Key::Page_Up || key==gdk::Key::Page_Down) && shift{
            let target=if key==gdk::Key::Page_Up{
                current.saturating_sub(1)
            }else{(current+1).min(count-1)};
            if let Some(page)=keys_notebook.nth_page(Some(current))
                .and_then(|page|page.downcast::<GtkBox>().ok()){
                reorder_files_tab(&keys_notebook,&strip_for_keys,&tab_headers_for_keys,
                                  &window_for_keys,&page,target);
            }
            return glib::Propagation::Stop;
        }
        if key==gdk::Key::Home {
            keys_notebook.set_current_page(Some(0));
            return glib::Propagation::Stop;
        }
        if key==gdk::Key::End {
            keys_notebook.set_current_page(Some(count-1));
            return glib::Propagation::Stop;
        }
        if key==gdk::Key::Tab || key==gdk::Key::ISO_Left_Tab ||
            key==gdk::Key::Page_Up || key==gdk::Key::Page_Down {
            let backwards=(key==gdk::Key::Tab && shift) ||
                key==gdk::Key::ISO_Left_Tab || key==gdk::Key::Page_Up;
            let next=if backwards{(current+count-1)%count}else{(current+1)%count};
            keys_notebook.set_current_page(Some(next));
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
    window.set_child(Some(&frame));
    window.present();
    if std::env::var_os("MELANIA_SMOKE_FILES_TABS").is_some() {
        eprintln!("MELANIA_FILES_WINDOW_CREATED count={}",app.windows().len());
    }
    if files_profile_enabled() {
        eprintln!("MELANIA_FILES_FIRST_WINDOW_MS={}",startup_clock.elapsed().as_millis());
    }
    let first_tabs=tabs.clone();
    let first_strip=tab_strip.clone();
    let first_headers=tab_headers.clone();
    let first_window=window.clone();
    let first_pending=shared_pending.clone();
    let first_remote=open_remote.clone();
    let first_add=add_button.clone();
    let recent_first=recently_closed.clone();
    let next_first=next_tab_location.clone();
    let detached_window=explicitly_requested.is_some();
    glib::timeout_add_local_once(Duration::from_millis(55),move || {
        // Only now perform path probes and instantiate the complete browser
        // widget tree. Initial async listing and thumbnails remain separate.
        if window_closed.get(){return;}
        let session=files_session::Controller::shared();
        let saved=session.claim(!detached_window);
        let finish=move |restored:Option<model::tab_session::Session>|{
        if window_closed.get(){return;}
        let requested=explicitly_requested;
        let requested_uri=requested.as_deref()
            .filter(|value|value.contains("://")).map(ToOwned::to_owned)
            .or_else(||requested.as_deref().map(PathBuf::from).filter(|path|path.is_file()&&zip_tab::is_zip(path))
                .map(|path|zip_tab::uri(&path)));
        let starting=requested.as_deref().filter(|value|!value.contains("://"))
            .map(PathBuf::from).filter(|p|p.is_dir()).unwrap_or_else(home);
        let title=starting.file_name().map(|s|s.to_string_lossy().into_owned())
            .filter(|s|!s.is_empty()).unwrap_or_else(||"Home".to_owned());
        if let Some(snapshot)=restored.filter(|s|!s.tabs.is_empty()){
            let count=snapshot.tabs.len();
            for location in snapshot.tabs{
                let path=location.path;
                let title=path.file_name().map(|name|name.to_string_lossy().into_owned())
                    .filter(|name|!name.is_empty()).unwrap_or_else(||path.display().to_string());
                append_browser_tab(&first_tabs,&first_strip,&first_headers,&first_window,
                    path,first_pending.clone(),shared_drawer.clone(),&title,first_remote.clone(),&first_add,
                    &recent_first,&next_first,false);
            }
            first_tabs.remove_page(Some(0));
            first_tabs.set_current_page(Some(snapshot.active.min(count-1) as u32));
            if std::env::var_os("MELANIA_SMOKE_FILES_SESSION").is_some(){
                eprintln!("MELANIA_FILES_SESSION_RESTORED count={count} active={}",snapshot.active.min(count-1));
            }
        }else{
            if let Some(uri)=requested_uri {
                first_remote(uri);
            }else{
                append_browser_tab(&first_tabs,&first_strip,&first_headers,&first_window,
                    starting,first_pending,shared_drawer,&title,first_remote.clone(),&first_add,
                    &recent_first,&next_first,false);
            }
            first_tabs.remove_page(Some(0));
        }
        if !detached_window {
            if let Ok(uri)=std::env::var("MELANIA_SMOKE_GIO_FILE_URI") {
                if uri.starts_with("file:///") {first_remote(uri);}
            }
        }
        if files_profile_enabled() {
            eprintln!("MELANIA_FILES_FIRST_TAB_MS={}",startup_clock.elapsed().as_millis());
        }
        };
        if let Some(saved)=saved{session.validated(saved,finish);}else{finish(None);}
    });
}



fn build_ui(app:&Application) {
    create_files_window(app,None);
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
    if std::env::var_os("MELANIA_SMOKE_APPROVED_ICONS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let display = gtk::gdk::Display::default().expect("approved icon smoke requires GTK display");
        let icons = gtk::IconTheme::for_display(&display);
        for (name, expected) in [("folder-archive", include_bytes!("../../branding/icons/approved/folder-archive.svg").as_slice()),
                                 ("folder-desktop", include_bytes!("../../branding/icons/approved/folder-desktop.svg").as_slice())] {
            let icon = icons.lookup_icon(name, &[], 48, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
            let path = icon.file().and_then(|file| file.path()).expect("approved folder must resolve to theme file");
            assert_eq!(std::fs::read(&path).expect("theme SVG must be readable"), expected, "wrong artwork for {name}");
            eprintln!("MELANIA_APPROVED_FOLDER_LOOKUP={name}");
        }
        let mut distinct=std::collections::HashSet::new();
        for standard in ["go-previous-symbolic", "go-next-symbolic", "go-up-symbolic", "folder-symbolic",
                         "system-search-symbolic", "list-add-symbolic", "edit-copy-symbolic", "edit-paste-symbolic",
                         "edit-cut-symbolic", "document-edit-symbolic", "user-trash-symbolic",
                         "view-sort-ascending-symbolic", "view-list-symbolic", "view-more-symbolic",
                         "view-refresh-symbolic","document-properties-symbolic","utilities-terminal-symbolic","archive-create-symbolic","archive-extract-symbolic","edit-undo-symbolic","edit-redo-symbolic"] {
            let name=files_toolbar_icon_name(standard);
            assert!(name.starts_with("melania-files-"),"original toolbar glyph missing: {standard}");
            let icon=icons.lookup_icon(&name, &[], 22, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
            let path=icon.file().and_then(|file|file.path()).expect("toolbar glyph must resolve to a file");
            assert!(distinct.insert(std::fs::read(path).expect("toolbar glyph readable")),"duplicate toolbar glyph: {name}");
        }
        eprintln!("MELANIA_FILES_TOOLBAR_GLYPHS=21");
        let mut places=std::collections::HashSet::new();
        for name in ["user-home","folder-desktop","folder-documents","folder-pictures","folder-download",
                     "folder-music","folder-videos","drive-harddisk","user-trash","user-trash-full"] {
            let paintable=icons.lookup_icon(name,&[],26,1,gtk::TextDirection::None,gtk::IconLookupFlags::empty());
            let path=paintable.file().and_then(|f|f.path()).expect("colored place icon resolves to theme asset");
            let art=std::fs::read(path).expect("colored place SVG readable");
            assert!(places.insert(art),"duplicate sidebar icon {name}");
            assert!(sidebar_place_fallback(name).starts_with(b"\x89PNG\r\n\x1a\n"));
        }
        eprintln!("MELANIA_FILES_SIDEBAR_COLOR_ICONS=10");
    }
}

#[cfg(test)]
mod software_preview_performance_tests {
    use super::{thumbnail_budget_for,LocalMutationKind,run_local_mutation};
    use std::sync::{Arc,atomic::AtomicBool};


    #[test]
    fn cancelled_cut_does_not_touch_source_or_destination() {
        let root=std::env::temp_dir().join(format!("melania-mutation-cancel-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&root);
        let from=root.join("from");let to=root.join("to");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("safe.txt"),b"original").unwrap();
        let stop=Arc::new(AtomicBool::new(true));
        let outcome=run_local_mutation(LocalMutationKind::Move,
            vec![from.join("safe.txt")],Some(to.clone()),&stop);
        assert!(outcome.cancelled);
        assert_eq!(outcome.completed,0);
        assert_eq!(outcome.remaining,vec![from.join("safe.txt")]);
        assert_eq!(std::fs::read(from.join("safe.txt")).unwrap(),b"original");
        assert!(!to.join("safe.txt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_cut_never_overwrites_destination() {
        let root=std::env::temp_dir().join(format!("melania-mutation-conflict-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&root);
        let from=root.join("from");let to=root.join("to");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("existing.txt"),b"source").unwrap();
        std::fs::write(to.join("existing.txt"),b"destination").unwrap();
        let stop=Arc::new(AtomicBool::new(false));
        let outcome=run_local_mutation(LocalMutationKind::Move,
            vec![from.join("existing.txt")],Some(to.clone()),&stop);
        assert_eq!(outcome.completed,0);
        assert_eq!(outcome.failed,1);
        assert_eq!(outcome.remaining.len(),1);
        assert_eq!(std::fs::read(from.join("existing.txt")).unwrap(),b"source");
        assert_eq!(std::fs::read(to.join("existing.txt")).unwrap(),b"destination");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn preserve_full_thumbnails_on_accelerated_sessions() {
        assert_eq!(thumbnail_budget_for(None,false),48);
        assert_eq!(thumbnail_budget_for(Some("ngl"),false),48);
    }

    #[test]
    fn bound_thumbnail_decoding_on_software_renderers() {
        assert_eq!(thumbnail_budget_for(Some("cairo"),false),16);
        assert_eq!(thumbnail_budget_for(None,true),16);
    }
}

#[cfg(test)]
mod files_tab_drag_safety_tests {
    use super::{detach_files_tab_on_cancel,active_files_tab_drag,clear_files_tab_drag};
    use gtk::gdk::DragCancelReason;

    #[test]
    fn escape_and_in_app_errors_do_not_tear_off_or_create_windows() {
        assert!(detach_files_tab_on_cancel(DragCancelReason::NoTarget,true));
        assert!(detach_files_tab_on_cancel(DragCancelReason::NoTarget,false));
        assert!(!detach_files_tab_on_cancel(DragCancelReason::UserCancelled,true));
        assert!(!detach_files_tab_on_cancel(DragCancelReason::UserCancelled,false));
        assert!(!detach_files_tab_on_cancel(DragCancelReason::Error,false));
        assert!(detach_files_tab_on_cancel(DragCancelReason::Error,true));
    }
    #[test]
    fn arbitrary_unregistered_string_cannot_trigger_tab_transfer() {
        let token="melania-tab-nonexistent";
        assert!(active_files_tab_drag(token).is_none());
        clear_files_tab_drag(token);
        assert!(active_files_tab_drag(token).is_none());
    }
}

#[cfg(test)]
mod nautilus_tab_restore_tests {
    use super::{ClosedFilesTab,push_closed_file_tab,MAX_RECENT_FILES_TABS};
    use std::path::PathBuf;

    #[test]
    fn remembers_local_and_remote_locations_without_any_gtk_resources() {
        assert_eq!(
            ClosedFilesTab::from_location("/tmp/melania/documents"),
            Some(ClosedFilesTab::Local(PathBuf::from("/tmp/melania/documents"))));
        assert_eq!(
            ClosedFilesTab::from_location("sftp://host/share"),
            Some(ClosedFilesTab::Remote("sftp://host/share".to_owned())));
        assert!(ClosedFilesTab::from_location("../relative").is_none());
    }
    #[test]
    fn only_the_last_sixteen_closed_tabs_are_kept_in_lifo_order() {
        let mut history=Vec::new();
        for i in 0..(MAX_RECENT_FILES_TABS+3) {
            push_closed_file_tab(&mut history,ClosedFilesTab::Local(PathBuf::from(format!("/tmp/{i}"))));
        }
        assert_eq!(history.len(),MAX_RECENT_FILES_TABS);
        assert_eq!(history.first(),Some(&ClosedFilesTab::Local(PathBuf::from("/tmp/3"))));
        assert_eq!(history.pop(),Some(ClosedFilesTab::Local(PathBuf::from("/tmp/18"))));
    }
}

#[cfg(test)]
mod nautilus_tab_reorder_tests {
    use super::tab_drop_destination;

    #[test]
    fn dropping_before_and_after_uses_the_correct_notebook_index() {
        assert_eq!(tab_drop_destination(0,2,false),1);
        assert_eq!(tab_drop_destination(0,2,true),2);
        assert_eq!(tab_drop_destination(3,1,false),1);
        assert_eq!(tab_drop_destination(3,1,true),2);
        assert_eq!(tab_drop_destination(1,1,false),1);
        assert_eq!(tab_drop_destination(1,1,true),1);
    }

    #[test]
    fn repeated_drag_does_not_reorder_into_an_invalid_negative_slot() {
        assert_eq!(tab_drop_destination(0,0,false),0);
        assert_eq!(tab_drop_destination(0,0,true),0);
        assert_eq!(tab_drop_destination(9,0,false),0);
    }
}

#[cfg(test)]
mod places_tests{
    use super::*;
    #[test]
    fn resolves_localized_and_custom_xdg_paths_without_shell(){
        let home=Path::new("/home/test");
        let text="XDG_DOCUMENTS_DIR=\"$HOME/Documenti\"\nXDG_PICTURES_DIR=\"$HOME/Foto di Famiglia\"\nXDG_MUSIC_DIR=\"$HOME/Musica\"\nXDG_DOWNLOAD_DIR=\"/custom/Scaricati\"";
        assert_eq!(configured_xdg_dir(text,"DOCUMENTS",home),Some(home.join("Documenti")));
        assert_eq!(configured_xdg_dir(text,"PICTURES",home),Some(home.join("Foto di Famiglia")));
        assert_eq!(configured_xdg_dir(text,"DOWNLOAD",home),Some(PathBuf::from("/custom/Scaricati")));
        assert_eq!(configured_xdg_dir(text,"VIDEOS",home),None);
    }
    #[test]
    fn rejects_relative_shell_and_preserves_a_missing_configured_location(){
        let home=Path::new("/home/test");
        assert_eq!(configured_xdg_dir("XDG_DOCUMENTS_DIR=\"$(touch forbidden)\"","DOCUMENTS",home),None);
        assert_eq!(configured_xdg_dir("XDG_DOCUMENTS_DIR=\"$HOME/NonEsiste\"","DOCUMENTS",home),Some(home.join("NonEsiste")));
        assert_eq!(configured_xdg_dir("XDG_DOCUMENTS_DIR=\"$HOME/\"","DOCUMENTS",home),Some(home.to_path_buf()));
    }
}

#[cfg(test)]
mod monitor_tile_layout_tests {
    use super::*;
    fn entry(name:&str,size:u64)->model::Entry{
        model::Entry{path:PathBuf::from("/fixture").join(name),name:name.into(),
            is_directory:false,is_picture:name.ends_with(".png"),is_symlink:false,size,
            modified:Some(std::time::UNIX_EPOCH+Duration::from_secs(size))}
    }
    #[test]
    fn continuously_written_log_preserves_widgets_in_all_modes() {
        let before=[entry("log.txt",1),entry("image.png",10)];
        let after=[entry("log.txt",2),entry("image.png",10)];
        for mode in [FilesViewMode::SmallIcons,FilesViewMode::MediumIcons,FilesViewMode::LargeIcons,FilesViewMode::List,FilesViewMode::Details]{
            assert!(same_tile_layout(&before,&after,mode));
        }
    }
    #[test]
    fn changed_membership_order_type_and_thumbnail_are_not_ignored(){
        let a=entry("a.txt",1);let b=entry("b.txt",2);
        let before=[a.clone(),b.clone()];
        assert!(!same_tile_layout(&before,&[b.clone(),a.clone()],FilesViewMode::Details));
        assert!(!same_tile_layout(&before,&[a.clone()],FilesViewMode::MediumIcons));
        let mut folder=a.clone();folder.is_directory=true;
        assert!(!same_tile_layout(&before,&[folder,b],FilesViewMode::SmallIcons));
        let p=[entry("image.png",1)];let n=[entry("image.png",2)];
        assert!(!same_tile_layout(&p,&n,FilesViewMode::MediumIcons));
        assert!(same_tile_layout(&p,&n,FilesViewMode::Details));
    }
}

#[cfg(test)]
mod window_size_tests {
    use super::files_initial_size;
    #[test]
    fn respects_the_bottom_panel_on_small_desktops() {
        assert_eq!(files_initial_size(1280,800), (1160,655));
        assert_eq!(files_initial_size(1024,768), (968,623));
        assert_eq!(files_initial_size(1920,1080), (1160,720));
        assert_eq!(files_initial_size(0,0), (1100,620));
    }
}

fn main() -> gtk::glib::ExitCode {
    let app = Application::builder().application_id("org.melaniadesktop.Files")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    app.connect_activate(build_ui);
    app.connect_shutdown(|_|{files_session::Controller::flush();folder_memory::Store::flush();recent_tab::flush();});
    app.connect_command_line(|app, command_line| {
        let args=command_line.arguments();
        if args.len()==1 {
            app.activate();
            return glib::ExitCode::SUCCESS;
        }
        // Remote invocations must use their own arguments, not the primary
        // process's startup argv. This also avoids GApplication rejecting files.
        for arg in args.iter().skip(1) {
            let Some(value)=arg.to_str() else {return glib::ExitCode::FAILURE;};
            if value=="trash:///" {
                create_files_window(app,Some(value.to_owned()));
                continue;
            }
            let requested=if value.contains("://"){value.to_owned()}else{
                let path=PathBuf::from(value);
                let path=if path.is_absolute(){path}else{
                    command_line.cwd().unwrap_or_else(home).join(path)
                };
                if !path.is_dir(){eprintln!("Melania Files: cartella non disponibile: {}",path.display());return glib::ExitCode::FAILURE;}
                path.to_string_lossy().into_owned()
            };
            create_files_window(app,Some(requested));
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
