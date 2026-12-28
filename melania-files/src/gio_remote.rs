//! First-class GIO/GVfs URI tabs using the existing Melania Files tab rail.
//! Blocking GVfs filesystem I/O is isolated in worker threads. GTK widgets
//! and GDK clipboard stay on the main loop; only Rust values cross threads.
use gtk::prelude::*;
use gtk::{gio, glib, gdk};
use gtk::{Box as GtkBox, Button, Entry, Label, Orientation, ScrolledWindow};
use std::{cell::{Cell,RefCell},collections::BTreeSet,rc::Rc,sync::{Arc,atomic::{AtomicBool,Ordering}},
          time::Duration};
use super::gio_backend::{self,Item};
use super::gio_mount;
use melania_files_core as model;
use std::time::{SystemTime,UNIX_EPOCH};

#[derive(Clone)]
struct Remote {
    current: Rc<RefCell<String>>,
    back: Rc<RefCell<Vec<String>>>,
    forward: Rc<RefCell<Vec<String>>>,
    selected: Rc<RefCell<Option<Item>>>,
    selected_button: Rc<RefCell<Option<Button>>>,
    selected_paths: Rc<RefCell<BTreeSet<String>>>,
    selection_anchor: Rc<RefCell<Option<String>>>,
    visible_uris: Rc<RefCell<Vec<String>>>,
    row_buttons: Rc<RefCell<Vec<(String,Button)>>>,
    rows: GtkBox,
    location: Entry,
    search: Entry,
    status: Label,
    title: Label,
    hidden: Rc<Cell<bool>>,
    sort_by:Rc<Cell<model::SortBy>>,
    descending:Rc<Cell<bool>>,
    monitor:Rc<RefCell<Option<gio::FileMonitor>>>,
    monitor_uri:Rc<RefCell<Option<String>>>,
    refresh_pending:Rc<Cell<bool>>,
    monitor_epoch:Rc<Cell<u64>>,
    search_revision:Rc<Cell<u64>>,
    generation: Rc<Cell<u64>>,
    listing_running: Rc<Cell<bool>>,
    listing_pending: Rc<RefCell<Option<RemoteListingRequest>>>,
    listing_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    job_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    rename_history:Rc<RefCell<RenameHistory>>,
    undo_button:Button,
    redo_button:Button,
    copy_progress: Rc<RefCell<Option<Arc<gio_backend::CopyProgress>>>>,
    transfer_bar: gtk::ProgressBar,
    mount_cancel: Rc<RefCell<Option<gio::Cancellable>>>,
}

fn navigation(remote:&Remote,uri:String,remember:bool) {
    if let Err(error)=gio_backend::validate_uri(&uri) {
        remote.status.set_text(&error);
        return;
    }
    if remember && *remote.current.borrow()!=uri {
        let old=remote.current.borrow().clone();
        remote.back.borrow_mut().push(old);
        remote.forward.borrow_mut().clear();
    }
    *remote.current.borrow_mut()=uri;
    // Invalidate pending callbacks and search debounce from the old location.
    remote.search_revision.set(remote.search_revision.get().wrapping_add(1));
    remote.monitor_epoch.set(remote.monitor_epoch.get().wrapping_add(1));
    if let Some(previous)=remote.monitor.borrow_mut().take(){previous.cancel();}
    remote.monitor_uri.borrow_mut().take();
    remote.refresh_pending.set(false);
    refresh(remote);
}
/// New filter/navigation requests replace the queued scan, not an entire
/// thread. A tab has at most one active GIO enumeration worker. Slow providers
/// may not honor cancellation until the next I/O boundary, but can no longer
/// create an unbounded number of concurrent threads as the user types.
struct RemoteListingRequest {
    generation:u64,
    uri:String,
    filter:String,
    hidden:bool,
    sort:model::SortBy,
    descending:bool,
    cancelled:Arc<AtomicBool>,
}
fn start_listing_worker(remote:&Remote) {
    if remote.listing_running.get(){return;}
    let task=remote.listing_pending.borrow_mut().take();
    let Some(request)=task else {return;};
    remote.listing_running.set(true);
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{
        let result=gio_backend::list_uri_sorted(&request.uri,&request.filter,
            request.hidden,request.sort,request.descending,&request.cancelled);
        let _=tx.send((request.generation,result));
    });
    let ui=remote.clone();
    glib::timeout_add_local(Duration::from_millis(45),move || {
        match rx.try_recv() {
            Ok((gen,result))=>{
                ui.listing_running.set(false);
                // Never render results for an obsolete location or filter.
                if ui.generation.get()==gen {
                    match result {
                        Ok(listing)=>{
                            let count=listing.items.len();
                            *ui.visible_uris.borrow_mut()=listing.items.iter()
                                .map(|item|item.uri.clone()).collect();
                            // Large GVfs folders used to create every row in a
                            // single GTK callback, freezing input and tab switching.
                            // Yield after 24 rows and abort obsolete renderers.
                            let mut pending=std::collections::VecDeque::from(listing.items);
                            let state=ui.clone();
                            let truncated=listing.truncated;
                            let started=std::time::Instant::now();
                            glib::idle_add_local(move ||{
                                if state.generation.get()!=gen {
                                    return glib::ControlFlow::Break;
                                }
                                for _ in 0..24 {
                                    let Some(item)=pending.pop_front() else {break;};
                                    render_row(&state,item);
                                }
                                if !pending.is_empty(){
                                    return glib::ControlFlow::Continue;
                                }
                                watch_current_directory(&state);
                                state.status.set_text(&format!("{count} elementi{} · GIO/GVfs",
                                    if truncated{" (limite visualizzazione raggiunto)"}else{""}));
                                if super::files_profile_enabled(){
                                    eprintln!("MELANIA_FILES_GVFS_RENDER_MS={} entries={count}",
                                        started.elapsed().as_millis());
                                }
                                if std::env::var_os("MELANIA_SMOKE_GIO_FILE_URI").is_some(){
                                    // Preserve the existing CI proof only once
                                    // the complete GTK listing has been built.
                                    let marker=format!("MELANIA_GIO_LISTING_READY count={count}\n");
                                    let _=std::io::Write::write_all(&mut std::io::stderr(),marker.as_bytes());
                                }
                                glib::ControlFlow::Break
                            });
                        },
                        Err(error)=>ui.status.set_text(&error),
                    }
                }
                start_listing_worker(&ui);
                glib::ControlFlow::Break
            },
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                ui.listing_running.set(false);
                if ui.listing_pending.borrow().is_none(){
                    ui.status.set_text("Lettura GVfs interrotta; riprova con F5.");
                }
                start_listing_worker(&ui);
                glib::ControlFlow::Break
            },
        }
    });
}
fn refresh(remote:&Remote) {
    if let Some(old)=remote.listing_cancel.borrow_mut().take(){
        old.store(true,Ordering::Release);
    }
    let gen=remote.generation.get().wrapping_add(1);
    remote.generation.set(gen);
    *remote.selected.borrow_mut()=None;
    *remote.selected_button.borrow_mut()=None;
    remote.selected_paths.borrow_mut().clear();
    remote.visible_uris.borrow_mut().clear();
    remote.row_buttons.borrow_mut().clear();
    *remote.selection_anchor.borrow_mut()=None;
    while let Some(child)=remote.rows.first_child(){remote.rows.remove(&child);}
    let uri=remote.current.borrow().clone();
    remote.location.set_text(&uri);
    let place=gio::File::for_uri(&uri).basename()
        .map(|s|s.to_string_lossy().into_owned()).unwrap_or_else(||"Rete".into());
    remote.title.set_text(&place);
    remote.title.set_tooltip_text(Some(&uri));
    remote.status.set_text("Connessione e lettura in corso…");
    let cancelled=Arc::new(AtomicBool::new(false));
    *remote.listing_cancel.borrow_mut()=Some(cancelled.clone());
    *remote.listing_pending.borrow_mut()=Some(RemoteListingRequest{
        generation:gen,uri,filter:remote.search.text().to_string(),
        hidden:remote.hidden.get(),sort:remote.sort_by.get(),
        descending:remote.descending.get(),cancelled,
    });
    start_listing_worker(remote);
}
fn format_size(size:u64)->String {
    if size<1024{return format!("{size} B");}
    let (value,suffix)=if size<1024*1024{(size as f64/1024.0,"KiB")}
        else if size<1024*1024*1024{(size as f64/(1024*1024) as f64,"MiB")}
        else {(size as f64/(1024u64.pow(3) as f64),"GiB")};
    format!("{value:.1} {suffix}")
}
fn format_modified(time:Option<SystemTime>)->String {
    let Some(seconds)=time.and_then(|t|t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d|i64::try_from(d.as_secs()).ok()) else{return "—".into();};
    glib::DateTime::from_unix_local(seconds).ok()
        .and_then(|date|date.format("%d/%m/%Y %H:%M").ok())
        .map(|date|date.to_string()).unwrap_or_else(||"—".into())
}

/// Use the provider's native GIO monitor when available. Unsupported GVfs
/// providers keep manual F5, and no watch is established until the first
/// successful enumeration. Debounce noisy change storms to one refresh.
fn watch_current_directory(remote:&Remote) {
    let uri=remote.current.borrow().clone();
    if remote.monitor_uri.borrow().as_deref()==Some(uri.as_str()){return;}
    let epoch=remote.monitor_epoch.get().wrapping_add(1);
    remote.monitor_epoch.set(epoch);
    if let Some(old)=remote.monitor.borrow_mut().take(){old.cancel();}
    remote.refresh_pending.set(false);
    *remote.monitor_uri.borrow_mut()=Some(uri.clone());
    if let Ok(monitor)=gio::File::for_uri(&uri).monitor_directory(
        gio::FileMonitorFlags::NONE,None::<&gio::Cancellable>) {
        let state=remote.clone();
        monitor.connect_changed(move |_,_,_,_|{
            if state.monitor_epoch.get()!=epoch || state.current.borrow().as_str()!=uri {return;}
            if state.refresh_pending.replace(true){return;}
            let next=state.clone();
            let watched=uri.clone();
            glib::timeout_add_local_once(Duration::from_millis(260),move ||{
                // A queued event from A cannot repaint B, even if the user
                // navigated A→B→A before this timer fired.
                if next.monitor_epoch.get()!=epoch ||
                    next.current.borrow().as_str()!=watched {return;}
                next.refresh_pending.set(false);
                if next.job_cancel.borrow().is_none(){refresh(&next);}
            });
        });
        *remote.monitor.borrow_mut()=Some(monitor);
    }
}

/// Metadata is queried off the GTK thread; the window owns no file handles
/// and never recursively scans directories or follows symlinks.
/// Read-only plain text preview, explicitly opened by the user. The worker
/// never holds a GTK object; bytes are capped by the GIO backend before they
/// cross the channel. Closing the window cancels any pending provider read.
fn open_text_quicklook(remote:&Remote,uri:String){
    let window=gtk::Window::builder()
        .title("Anteprima testo — Melania Files")
        .default_width(690).default_height(490).build();
    window.set_transient_for(remote.rows.root()
        .and_then(|root|root.downcast::<gtk::Window>().ok()).as_ref());
    let content=GtkBox::new(Orientation::Vertical,8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let title=Label::new(Some("Caricamento anteprima di testo…"));
    title.set_xalign(0.0);
    title.set_wrap(true);
    content.append(&title);
    let scroller=ScrolledWindow::new();
    scroller.set_hexpand(true);
    scroller.set_vexpand(true);
    let view=gtk::TextView::new();
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_monospace(true);
    view.set_wrap_mode(gtk::WrapMode::None);
    scroller.set_child(Some(&view));
    content.append(&scroller);
    let close=Button::with_label("Chiudi");
    let closing=window.clone();
    close.connect_clicked(move |_|closing.close());
    content.append(&close);
    window.set_child(Some(&content));
    let cancelled=Arc::new(AtomicBool::new(false));
    let abort=cancelled.clone();
    window.connect_close_request(move |_|{
        abort.store(true,Ordering::Release);
        glib::Propagation::Proceed
    });
    window.present();
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    let worker_cancel=cancelled.clone();
    std::thread::spawn(move ||{
        let result=gio_backend::text_quicklook(&uri,&worker_cancel);
        let _=tx.send(result);
    });
    glib::timeout_add_local(Duration::from_millis(65),move ||{
        if !window.is_visible(){
            cancelled.store(true,Ordering::Release);
            return glib::ControlFlow::Break;
        }
        match rx.try_recv(){
            Ok(Ok(result))=>{
                title.set_text(&format!("{} · {} byte letti{}",
                    result.mime,result.bytes_read,
                    if result.truncated{" · Anteprima limitata a 64 KiB"}else{""}));
                view.buffer().set_text(&result.content);
                glib::ControlFlow::Break
            },
            Ok(Err(error))=>{
                title.set_text(&error);
                glib::ControlFlow::Break
            },
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                title.set_text("Anteprima non disponibile: lettura interrotta.");
                glib::ControlFlow::Break
            },
        }
    });
}

/// Encoded bytes are transferred and decoded in a worker thread, never in
/// the GTK main loop. The worker sends only a bounded, scaled RGBA buffer.
/// Some providers, including authenticated SFTP mounts, may omit MIME
/// metadata during directory enumeration. A known image suffix only chooses
/// which Quick Look to try: the backend still validates MIME AND actual bytes.
fn image_preview_candidate(uri:&str,mime:&str)->bool{
    if mime.starts_with("image/"){return true;}
    if !mime.is_empty() && mime!="application/octet-stream"{return false;}
    let basename=gio::File::for_uri(uri).basename()
        .map(|name|name.to_string_lossy().to_lowercase()).unwrap_or_default();
    [".png",".jpg",".jpeg",".webp"].iter().any(|suffix|basename.ends_with(suffix))
}

fn open_image_quicklook(remote:&Remote,uri:String){
    let window=gtk::Window::builder()
        .title("Anteprima immagine — Melania Files")
        .default_width(850).default_height(710).build();
    window.set_transient_for(remote.rows.root()
        .and_then(|root|root.downcast::<gtk::Window>().ok()).as_ref());
    let layout=GtkBox::new(Orientation::Vertical,8);
    layout.set_margin_top(12);
    layout.set_margin_bottom(12);
    layout.set_margin_start(12);
    layout.set_margin_end(12);
    let status=Label::new(Some("Lettura e decodifica immagine in corso…"));
    status.set_xalign(0.0);
    status.set_wrap(true);
    layout.append(&status);
    let scroll=ScrolledWindow::new();
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    let picture=gtk::Picture::new();
    picture.set_can_shrink(true);
    picture.set_content_fit(gtk::ContentFit::Contain);
    scroll.set_child(Some(&picture));
    layout.append(&scroll);
    let close=Button::with_label("Chiudi");
    let closing=window.clone();
    close.connect_clicked(move |_|closing.close());
    layout.append(&close);
    window.set_child(Some(&layout));
    let cancelled=Arc::new(AtomicBool::new(false));
    let stop=cancelled.clone();
    window.connect_close_request(move |_|{
        stop.store(true,Ordering::Release);
        glib::Propagation::Proceed
    });
    window.present();
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    let worker_stop=cancelled.clone();
    std::thread::spawn(move ||{
        let result=gio_backend::image_quicklook(&uri,&worker_stop);
        let _=tx.send(result);
    });
    glib::timeout_add_local(Duration::from_millis(70),move ||{
        if !window.is_visible(){
            cancelled.store(true,Ordering::Release);
            return glib::ControlFlow::Break;
        }
        match rx.try_recv(){
            Ok(Ok(image))=>{
                let bytes=glib::Bytes::from_owned(image.rgba);
                let texture=gdk::MemoryTexture::new(
                    image.width as i32,image.height as i32,
                    gdk::MemoryFormat::R8g8b8a8,&bytes,
                    image.width as usize*4);
                picture.set_paintable(Some(&texture));
                status.set_text(&format!(
                    "{} · originale {}×{} · anteprima {}×{} · {} byte letti",
                    image.mime,image.original_width,image.original_height,
                    image.width,image.height,image.transferred_bytes));
                glib::ControlFlow::Break
            },
            Ok(Err(error))=>{
                status.set_text(&error);
                glib::ControlFlow::Break
            },
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                status.set_text("Anteprima interrotta.");
                glib::ControlFlow::Break
            }
        }
    });
}

fn open_properties(remote:&Remote,uri:String) {
    let window=gtk::Window::builder().title("Proprietà — Melania Files")
        .default_width(460).default_height(370).build();
    let content=GtkBox::new(Orientation::Vertical,10);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);
    let heading=Label::new(Some("Caricamento proprietà GIO…"));
    heading.set_xalign(0.0);
    content.append(&heading);
    let fields=Label::new(Some("Lettura dei metadati dal provider…"));
    fields.set_xalign(0.0);
    fields.set_wrap(true);
    fields.set_selectable(true);
    content.append(&fields);
    let close=Button::with_label("Chiudi");
    let win=window.clone();
    close.connect_clicked(move |_|win.close());
    content.append(&close);
    window.set_child(Some(&content));
    window.set_transient_for(remote.rows.root()
        .and_then(|root|root.downcast::<gtk::Window>().ok()).as_ref());
    window.present();
    let cancelled=Rc::new(Cell::new(false));
    let closed=cancelled.clone();
    window.connect_close_request(move |_|{
        closed.set(true);
        glib::Propagation::Proceed
    });
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result=gio_backend::query_details(&uri);
        let _=tx.send(result);
    });
    glib::timeout_add_local(Duration::from_millis(45),move ||{
        if cancelled.get(){return glib::ControlFlow::Break;}
        match rx.try_recv(){
            Ok(Ok(detail))=>{
                heading.set_text(&detail.name);
                let kind=if detail.is_directory{"Cartella"}
                    else if detail.symlink{"Collegamento"}else{"File"};
                let size=detail.size.map(format_size).unwrap_or_else(||"—".into());
                fields.set_text(&format!(
                    "Tipo: {kind}\nMIME: {}\nDimensione: {size}\nUltima modifica: {}\nLettura: {}\nScrittura: {}\nEsecuzione: {}",
                    detail.content_type,format_modified(detail.modified),
                    if detail.can_read{"consentita"}else{"non consentita o non disponibile"},
                    if detail.can_write{"consentita"}else{"non consentita o non disponibile"},
                    if detail.can_execute{"consentita"}else{"non consentita o non disponibile"}));
                glib::ControlFlow::Break
            }
            Ok(Err(error))=>{fields.set_text(&error);glib::ControlFlow::Break}
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                fields.set_text("Impossibile caricare i metadati.");
                glib::ControlFlow::Break
            }
        }
    });
}

/// Deliberate user-triggered search, distinct from the quick current-folder
/// filter. Server-side work stays on one worker and never touches GTK objects.
fn open_deep_search(remote:&Remote){
    let query=remote.search.text().trim().to_string();
    if query.chars().count()<2 || query.chars().count()>120{
        remote.status.set_text("Scrivi almeno 2 caratteri nel filtro prima di cercare nelle sottocartelle.");
        return;
    }
    let uri=remote.current.borrow().clone();
    let hidden=remote.hidden.get();
    let window=gtk::Window::builder()
        .title("Ricerca nelle sottocartelle — Melania Files")
        .default_width(640).default_height(500).build();
    window.set_transient_for(remote.rows.root()
        .and_then(|root|root.downcast::<gtk::Window>().ok()).as_ref());
    let panel=GtkBox::new(Orientation::Vertical,8);
    panel.set_margin_top(12);
    panel.set_margin_bottom(12);
    panel.set_margin_start(12);
    panel.set_margin_end(12);
    let message=Label::new(Some("Ricerca GIO in corso…"));
    message.set_xalign(0.0);
    message.set_wrap(true);
    panel.append(&message);
    let scroll=ScrolledWindow::new();
    scroll.set_vexpand(true);
    let rows=GtkBox::new(Orientation::Vertical,3);
    scroll.set_child(Some(&rows));
    panel.append(&scroll);
    let buttons=GtkBox::new(Orientation::Horizontal,8);
    let cancel_button=Button::with_label("Annulla ricerca");
    let close_button=Button::with_label("Chiudi");
    buttons.append(&cancel_button);
    buttons.append(&close_button);
    panel.append(&buttons);
    window.set_child(Some(&panel));
    let stop=Arc::new(AtomicBool::new(false));
    let stop_click=stop.clone();
    let feedback=message.clone();
    cancel_button.connect_clicked(move |_|{
        stop_click.store(true,Ordering::Release);
        feedback.set_text("Annullamento della ricerca richiesto…");
    });
    let exit=stop.clone();
    window.connect_close_request(move |_|{
        exit.store(true,Ordering::Release);
        glib::Propagation::Proceed
    });
    let close_win=window.clone();
    close_button.connect_clicked(move |_|close_win.close());
    window.present();

    let progress=Arc::new(gio_backend::SearchProgress::default());
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    let search_stop=stop.clone();
    let search_progress=progress.clone();
    std::thread::spawn(move ||{
        let result=gio_backend::search_tree(&uri,&query,hidden,&search_stop,
            Some(search_progress.as_ref()));
        let _=tx.send(result);
    });
    let source=remote.clone();
    glib::timeout_add_local(Duration::from_millis(85),move ||{
        // Window teardown requests cancellation and stops UI polling.
        if !window.is_visible(){
            stop.store(true,Ordering::Release);
            return glib::ControlFlow::Break;
        }
        match rx.try_recv(){
            Ok(Ok(report))=>{
                cancel_button.set_sensitive(false);
                message.set_text(&format!(
                    "{} risultati · {} elementi esaminati · {} cartelle non leggibili{}",
                    report.hits.len(),report.scanned,report.skipped_folders,
                    if report.limited{" · Limite di sicurezza raggiunto"}else{""}));
                if report.hits.is_empty(){
                    rows.append(&Label::new(Some("Nessun risultato.")));
                }
                for hit in report.hits {
                    let name=hit.name.clone();
                    let button=Button::with_label(&format!(
                        "{}  —  {}",
                        if hit.directory{"📁"}else{"📄"},name));
                    button.set_tooltip_text(Some(&hit.uri));
                    let selected=source.clone();
                    let dialog=window.clone();
                    button.connect_clicked(move |_|{
                        if hit.directory{
                            navigation(&selected,hit.uri.clone(),true);
                            dialog.close();
                        }else if let Err(e)=gio::AppInfo::launch_default_for_uri(
                            &hit.uri,None::<&gio::AppLaunchContext>){
                            selected.status.set_text(&format!("Impossibile aprire il risultato: {e}"));
                        }
                    });
                    rows.append(&button);
                }
                glib::ControlFlow::Break
            },
            Ok(Err(error))=>{
                cancel_button.set_sensitive(false);
                message.set_text(&error);
                glib::ControlFlow::Break
            },
            Err(std::sync::mpsc::TryRecvError::Empty)=>{
                let (scanned,found)=progress.snapshot();
                if !stop.load(Ordering::Acquire){
                    message.set_text(&format!(
                        "Ricerca GIO… {scanned} elementi esaminati, {found} corrispondenze"));
                }
                glib::ControlFlow::Continue
            },
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                message.set_text("Ricerca terminata senza risultati disponibili.");
                glib::ControlFlow::Break
            },
        }
    });
}

fn render_row(remote:&Remote,item:Item) {
    let button=Button::new();
    button.add_css_class("files-list-row");
    button.add_css_class("files-tile");
    button.set_tooltip_text(Some(&item.uri));
    let row=GtkBox::new(Orientation::Horizontal,10);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    let icon=gtk::Image::from_icon_name(if item.directory {"folder-symbolic"}
        else if item.symlink{"emblem-symbolic-link"}else {"text-x-generic-symbolic"});
    icon.set_pixel_size(22);
    row.append(&icon);
    let name=Label::new(Some(&item.name));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    row.append(&name);
    let size=Label::new(Some(if item.directory {"—"} else {"0"}));
    size.set_text(&if item.directory{"—".into()}else{format_size(item.size)});
    size.set_width_chars(10);
    row.append(&size);
    let mime=Label::new(Some(if item.directory{"Cartella"}else{&item.content_type}));
    mime.set_width_chars(16);
    mime.set_ellipsize(gtk::pango::EllipsizeMode::End);
    row.append(&mime);
    let date=Label::new(Some(&format_modified(item.modified)));
    date.set_width_chars(17);
    row.append(&date);
    button.set_child(Some(&row));
    remote.row_buttons.borrow_mut().push((item.uri.clone(),button.clone()));
    let modifiers=Rc::new(Cell::new(gdk::ModifierType::empty()));
    let capture=gtk::GestureClick::new();
    capture.set_button(gdk::BUTTON_PRIMARY);
    let observed=modifiers.clone();
    capture.connect_pressed(move |gesture,_,_,_| {
        observed.set(gesture.current_event_state());
    });
    button.add_controller(capture);
    let state=remote.clone();
    let selected=item.clone();
    button.connect_clicked(move |clicked| {
        let mode=modifiers.get();
        let mut paths=state.selected_paths.borrow_mut();
        if mode.contains(gdk::ModifierType::SHIFT_MASK) {
            let anchor=state.selection_anchor.borrow().clone();
            let visible=state.visible_uris.borrow();
            if let (Some(a),Some(b))=(visible.iter().position(|p|p==&selected.uri),
                anchor.as_ref().and_then(|p|visible.iter().position(|v|v==p))) {
                paths.clear();
                paths.extend(visible[a.min(b)..=a.max(b)].iter().cloned());
            } else {
                paths.insert(selected.uri.clone());
            }
        } else if mode.contains(gdk::ModifierType::CONTROL_MASK) {
            if !paths.insert(selected.uri.clone()){paths.remove(&selected.uri);}
            *state.selection_anchor.borrow_mut()=Some(selected.uri.clone());
        } else {
            paths.clear();
            paths.insert(selected.uri.clone());
            *state.selection_anchor.borrow_mut()=Some(selected.uri.clone());
        }
        let count=paths.len();
        for (uri,widget) in state.row_buttons.borrow().iter() {
            if paths.contains(uri){widget.add_css_class("files-tile-selected");}
            else {widget.remove_css_class("files-tile-selected");}
        }
        let chosen=paths.contains(&selected.uri);
        *state.selected.borrow_mut()=if chosen {Some(selected.clone())}else {None};
        *state.selected_button.borrow_mut()=if chosen {Some(clicked.clone())}else {None};
        state.status.set_text(&format!("{count} elementi selezionati · GIO/GVfs"));
    });
    let double=gtk::GestureClick::new();
    double.set_button(gdk::BUTTON_PRIMARY);
    let state=remote.clone();
    let to_open=item.clone();
    double.connect_released(move |_,n,_,_| {
        if n!=2 {return;}
        if to_open.directory {
            navigation(&state,to_open.uri.clone(),true);
        } else if let Err(e)=gio::AppInfo::launch_default_for_uri(&to_open.uri,None::<&gio::AppLaunchContext>) {
            state.status.set_text(&format!("Impossibile aprire il file: {e}"));
        }
    });
    button.add_controller(double);
    // Export standard GDK FileList, compatible with other GTK applications.
    let drag=gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    let dragged=item.uri.clone();
    let selection=remote.selected_paths.clone();
    drag.connect_prepare(move |_,_,_| {
        let paths=selection.borrow();
        let sources:Vec<String>=if paths.contains(&dragged){
            paths.iter().take(100).cloned().collect()
        }else{vec![dragged.clone()]};
        let files:Vec<gio::File>=sources.iter().map(|uri| gio::File::for_uri(uri)).collect();
        let list=gdk::FileList::from_array(&files);
        Some(gdk::ContentProvider::for_value(&list.to_value()))
    });
    button.add_controller(drag);
    remote.rows.append(&button);
}

#[derive(Clone,Default)]
struct RenameHistory {
    undo:Option<gio_backend::RenameReceipt>,
    redo:Option<gio_backend::RenameReceipt>,
}
enum HistoryChange {
    Clear,
    New(Option<gio_backend::RenameReceipt>),
    Undo,
    Redo,
}
struct JobCompletion {
    message:String,
    change:HistoryChange,
}
fn sync_history_buttons(remote:&Remote) {
    let history=remote.rename_history.borrow();
    remote.undo_button.set_sensitive(history.undo.is_some());
    remote.redo_button.set_sensitive(history.redo.is_some());
}
fn run_job<F>(remote:&Remote,description:&str,work:F)
where F:FnOnce(Arc<AtomicBool>)->Result<String,String> + Send + 'static {
    run_job_history(remote,description,move |cancel|{
        work(cancel).map(|message|JobCompletion {
            message,change:HistoryChange::Clear
        })
    });
}
fn run_job_history<F>(remote:&Remote,description:&str,work:F)
where F:FnOnce(Arc<AtomicBool>)->Result<JobCompletion,String> + Send + 'static {
    if remote.job_cancel.borrow().is_some(){
        remote.status.set_text("Un trasferimento è già in corso; annullalo prima di riprovare.");
        return;
    }
    let cancelled=Arc::new(AtomicBool::new(false));
    *remote.job_cancel.borrow_mut()=Some(cancelled.clone());
    remote.status.set_text(description);
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{let _=tx.send(work(cancelled));});
    let state=remote.clone();
    glib::timeout_add_local(Duration::from_millis(70),move || match rx.try_recv(){
        Ok(Ok(done))=>{
            state.job_cancel.borrow_mut().take();
            state.copy_progress.borrow_mut().take();
            state.transfer_bar.set_visible(false);
            {
                let mut history=state.rename_history.borrow_mut();
                match done.change {
                    HistoryChange::Clear=>{
                        history.undo=None;
                        history.redo=None;
                    },
                    HistoryChange::New(receipt)=>{
                        history.undo=receipt;
                        history.redo=None;
                    },
                    HistoryChange::Undo=>{
                        history.redo=history.undo.take();
                    },
                    HistoryChange::Redo=>{
                        history.undo=history.redo.take();
                    },
                }
            }
            sync_history_buttons(&state);
            refresh(&state);
            state.status.set_text(&done.message);
            glib::ControlFlow::Break
        },
        Ok(Err(error))=>{
            state.job_cancel.borrow_mut().take();
            state.copy_progress.borrow_mut().take();
            state.transfer_bar.set_visible(false);
            refresh(&state);
            state.status.set_text(&error);
            glib::ControlFlow::Break
        },
        Err(std::sync::mpsc::TryRecvError::Empty)=>{
            if let Some(counter)=state.copy_progress.borrow().as_ref(){
                let (bytes,items)=counter.snapshot();
                state.transfer_bar.pulse();
                if counter.is_flushing(){
                    state.status.set_text("Sincronizzazione sul dispositivo in corso… non scollegare.");
                }else{
                    state.status.set_text(&format!("Copia GVfs: {items} elementi chiusi · {bytes} byte trasferiti"));
                }
            }
            glib::ControlFlow::Continue
        },
        Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
            state.job_cancel.borrow_mut().take();
            state.copy_progress.borrow_mut().take();
            state.transfer_bar.set_visible(false);
            state.status.set_text("Operazione interrotta; controlla la destinazione.");
            glib::ControlFlow::Break
        },
    });
}
fn copy_sources(remote:&Remote,uris:Vec<String>) {
    if remote.job_cancel.borrow().is_some(){
        remote.status.set_text("Un trasferimento è già in corso.");
        return;
    }
    let dest=remote.current.borrow().clone();
    let progress=Arc::new(gio_backend::CopyProgress::default());
    *remote.copy_progress.borrow_mut()=Some(progress.clone());
    remote.transfer_bar.set_visible(true);
    remote.transfer_bar.pulse();
    run_job(remote,"Copia tramite GIO/GVfs in corso…",move |cancel| {
        let copied=gio_backend::copy_uris_with_progress(&uris,&dest,&cancel,
            Some(progress.as_ref()))?;
        Ok(format!("{copied} elementi copiati senza sovrascrivere."))
    });
}

fn open_bookmarks_dialog(remote:&Remote){
    let window=gtk::Window::builder().title("Posizioni di rete preferite — Melania Files")
        .default_width(530).default_height(390).build();
    let content=GtkBox::new(Orientation::Vertical,8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let scroller=ScrolledWindow::new();
    scroller.set_vexpand(true);
    let rows=GtkBox::new(Orientation::Vertical,4);
    match gio_backend::remote_bookmarks_path()
        .and_then(|path|gio_backend::read_bookmarks(&path)){
        Ok(locations) if locations.is_empty()=>{
            rows.append(&Label::new(Some("Nessun indirizzo di rete salvato.")));
        },
        Ok(locations)=>{
            for uri in locations {
                let button=Button::with_label(&uri);
                let active=remote.clone();
                let dialog=window.clone();
                button.connect_clicked(move |_|{
                    navigation(&active,uri.clone(),true);
                    dialog.close();
                });
                rows.append(&button);
            }
        },
        Err(e)=>rows.append(&Label::new(Some(&e))),
    }
    scroller.set_child(Some(&rows));
    content.append(&scroller);
    let close=Button::with_label("Chiudi");
    let win=window.clone();
    close.connect_clicked(move |_|win.close());
    content.append(&close);
    window.set_child(Some(&content));
    window.present();
}

fn command_menu(label: &str, icon: Option<&str>, content: &GtkBox, scroll: bool) -> gtk::MenuButton {
    let menu = gtk::MenuButton::new();
    menu.add_css_class("files-command");
    menu.set_tooltip_text(Some(label));
    if let Some(icon) = icon {
        menu.add_css_class("files-command-icon");
        menu.set_icon_name(icon);
    } else {
        menu.set_label(label);
    }
    content.add_css_class("files-command-menu");
    let popover = gtk::Popover::new();
    if scroll {
        let scroller = ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_max_content_height(360);
        scroller.set_propagate_natural_height(true);
        scroller.set_child(Some(content));
        popover.set_child(Some(&scroller));
    } else {
        popover.set_child(Some(content));
    }
    menu.set_popover(Some(&popover));
    menu
}

pub fn create(initial:&str,tab_title:Label)->GtkBox {
    let root=GtkBox::new(Orientation::Vertical,0);
    let toolbar=GtkBox::new(Orientation::Horizontal,5);
    toolbar.add_css_class("files-toolbar");
    toolbar.add_css_class("files-win11-navigation");
    let back=Button::from_icon_name("go-previous-symbolic");
    back.set_tooltip_text(Some("Indietro"));
    let next=Button::from_icon_name("go-next-symbolic");
    next.set_tooltip_text(Some("Avanti"));
    let up=Button::from_icon_name("go-up-symbolic");
    up.set_tooltip_text(Some("Cartella superiore"));
    let reload=Button::with_label("Aggiorna");
    reload.set_tooltip_text(Some("Aggiorna"));
    for b in [&back,&next,&up] {toolbar.append(b);}
    let connect=Button::with_label("Connetti al server");
    connect.set_tooltip_text(Some("Connetti al server con autenticazione GVfs (SMB/SFTP/WebDAV)"));
    let location=Entry::new();
    location.set_placeholder_text(Some("smb://server/condivisione, sftp://server/cartella…"));
    location.set_hexpand(true);
    location.set_width_chars(12);
    location.set_icon_from_icon_name(gtk::EntryIconPosition::Primary, Some("network-server-symbolic"));
    location.add_css_class("files-win11-address");
    location.set_tooltip_text(Some("Percorso di rete (Ctrl+L)"));
    toolbar.append(&location);
    let search=Entry::new();
    search.set_placeholder_text(Some("Filtra…"));
    search.set_width_chars(12);
    search.set_icon_from_icon_name(gtk::EntryIconPosition::Primary, Some("system-search-symbolic"));
    search.add_css_class("files-win11-search");
    search.set_tooltip_text(Some("Filtra nella cartella corrente (Ctrl+F)"));
    toolbar.append(&search);
    let sort=gtk::DropDown::from_strings(&[
        "Nome","Ultima modifica","Dimensione","Tipo"]);
    sort.set_tooltip_text(Some("Ordina con i metadati GIO, cartelle sempre prima"));
    sort.set_selected(0);
    let descending=gtk::CheckButton::with_label("Inverti");
    descending.set_tooltip_text(Some("Inverti ordinamento, mantenendo le cartelle in alto"));
    let show_hidden=gtk::CheckButton::with_label("Nascosti");
    show_hidden.set_tooltip_text(Some("Mostra file nascosti (Ctrl+H)"));
    root.append(&toolbar);

    let actionbar=GtkBox::new(Orientation::Horizontal,6);
    actionbar.add_css_class("files-actions");
    actionbar.add_css_class("files-win11-commandbar");
    let copy=Button::with_label("Copia");
    let paste=Button::with_label("Incolla");
    let rename_field=Entry::new();
    rename_field.set_placeholder_text(Some("Nuovo nome"));
    rename_field.set_width_chars(15);
    let rename=Button::with_label("Rinomina");
    let undo=Button::with_label("Annulla rinomina");
    undo.set_tooltip_text(Some("Ctrl+Z: annulla l'ultima rinomina verificabile"));
    undo.set_sensitive(false);
    let redo=Button::with_label("Ripeti rinomina");
    redo.set_tooltip_text(Some("Ctrl+Maiusc+Z: ripeti la rinomina annullata"));
    redo.set_sensitive(false);
    let blank_field=Entry::new();
    blank_field.set_placeholder_text(Some("Nome nuovo file"));
    blank_field.set_width_chars(14);
    let blank=Button::with_label("File vuoto");
    let folder_field=Entry::new();
    folder_field.set_placeholder_text(Some("Nome nuova cartella"));
    folder_field.set_width_chars(16);
    let folder=Button::with_label("Nuova cartella");
    let trash=Button::with_label("Cestino");
    let deep_search=Button::with_label("Cerca nelle sottocartelle");
    deep_search.set_tooltip_text(Some("Ricerca ricorsiva GVfs con limiti di sicurezza; usa il filtro come testo di ricerca"));
    let properties=Button::with_label("Proprietà");
    let quicklook=Button::with_label("Anteprima");
    quicklook.set_tooltip_text(Some("F3: anteprima sicura di testo o immagini PNG/JPEG/WebP"));
    let add_bookmark=Button::with_label("☆ Preferito");
    let remove_bookmark=Button::with_label("− Preferito");
    let bookmarks=Button::with_label("Preferiti rete");
    let cancel=Button::with_label("Annulla operazione");
    let create_choices = GtkBox::new(Orientation::Vertical, 6);
    create_choices.append(&folder_field);
    create_choices.append(&folder);
    create_choices.append(&gtk::Separator::new(Orientation::Horizontal));
    create_choices.append(&blank_field);
    create_choices.append(&blank);
    actionbar.append(&command_menu("Nuovo", None, &create_choices, false));

    for button in [&copy, &paste] {
        button.add_css_class("files-command");
        actionbar.append(button);
    }
    let rename_choices = GtkBox::new(Orientation::Vertical, 6);
    rename_choices.append(&rename_field);
    rename_choices.append(&rename);
    let rename_menu = command_menu("Rinomina", None, &rename_choices, false);
    actionbar.append(&rename_menu);

    let sort_choices = GtkBox::new(Orientation::Vertical, 6);
    sort_choices.append(&sort);
    sort_choices.append(&descending);
    sort_choices.append(&show_hidden);
    actionbar.append(&command_menu("Ordinamento e visualizzazione", Some("view-sort-ascending-symbolic"), &sort_choices, false));

    let more_choices = GtkBox::new(Orientation::Vertical, 6);
    let more_menu = command_menu("Altre operazioni di rete", Some("view-more-symbolic"), &more_choices, true);
    for button in [&reload, &connect, &trash, &undo, &redo, &quicklook, &properties,
        &deep_search, &add_bookmark, &remove_bookmark, &bookmarks] {
        let menu = more_menu.downgrade();
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
        });
        more_choices.append(button);
    }
    actionbar.append(&more_menu);
    cancel.add_css_class("files-command");
    actionbar.append(&cancel);

    for (field, button) in [(&rename_field, &rename), (&folder_field, &folder), (&blank_field, &blank)] {
        let submit = button.downgrade();
        field.connect_activate(move |_| {
            if let Some(submit) = submit.upgrade() {
                submit.emit_clicked();
            }
        });
    }
    let actions_scroll=ScrolledWindow::new();
    actions_scroll.set_policy(gtk::PolicyType::Automatic,gtk::PolicyType::Never);
    actions_scroll.set_child(Some(&actionbar));
    root.append(&actions_scroll);

    let scroll=ScrolledWindow::new();
    // Match local file content: Aero applies to chrome, not to the list backdrop.
    scroll.add_css_class("files-grid");
    scroll.set_vexpand(true);
    scroll.set_hexpand(true);
    let rows=GtkBox::new(Orientation::Vertical,2);
    rows.add_css_class("files-list-view");
    scroll.set_child(Some(&rows));
    root.append(&scroll);
    let transfer_bar=gtk::ProgressBar::new();
    transfer_bar.set_visible(false);
    transfer_bar.set_hexpand(true);
    transfer_bar.set_tooltip_text(Some("Avanzamento delle copie GVfs (dimensione totale non sempre disponibile)"));
    root.append(&transfer_bar);
    let status=Label::new(Some("Percorsi GIO/GVfs: copie e modifiche non sovrascriventi"));
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("files-footer");
    root.append(&status);
    let state=Remote {
        current:Rc::new(RefCell::new(initial.to_string())),
        back:Rc::new(RefCell::new(Vec::new())),
        forward:Rc::new(RefCell::new(Vec::new())),
        selected:Rc::new(RefCell::new(None)),
        selected_button:Rc::new(RefCell::new(None)),
        selected_paths:Rc::new(RefCell::new(BTreeSet::new())),
        selection_anchor:Rc::new(RefCell::new(None)),
        visible_uris:Rc::new(RefCell::new(Vec::new())),
        row_buttons:Rc::new(RefCell::new(Vec::new())),
        rows, location, search, status, title:tab_title,
        hidden:Rc::new(Cell::new(false)),
        sort_by:Rc::new(Cell::new(model::SortBy::Name)),
        descending:Rc::new(Cell::new(false)),
        monitor:Rc::new(RefCell::new(None)),
        monitor_uri:Rc::new(RefCell::new(None)),
        refresh_pending:Rc::new(Cell::new(false)),
        monitor_epoch:Rc::new(Cell::new(0)),
        search_revision:Rc::new(Cell::new(0)),
        generation:Rc::new(Cell::new(0)),
        listing_running:Rc::new(Cell::new(false)),
        listing_pending:Rc::new(RefCell::new(None)),
        listing_cancel:Rc::new(RefCell::new(None)),
        job_cancel:Rc::new(RefCell::new(None)),
        rename_history:Rc::new(RefCell::new(RenameHistory::default())),
        undo_button:undo.clone(),
        redo_button:redo.clone(),
        copy_progress:Rc::new(RefCell::new(None)),
        transfer_bar,
        mount_cancel:Rc::new(RefCell::new(None)),
    };
    // Explicit authentication only: never prompt or mount from a background
    // directory listing, keyboard focus or an untrusted URI.
    let ui=state.clone();
    let connect_root=root.downgrade();
    connect.connect_clicked(move |_| {
        if ui.mount_cancel.borrow().is_some(){
            ui.status.set_text("Connessione già in corso. Puoi annullarla.");
            return;
        }
        let uri=ui.current.borrow().clone();
        let window=connect_root.upgrade().and_then(|root|root.root())
            .and_then(|root|root.downcast::<gtk::Window>().ok());
        let finished=ui.clone();
        match gio_mount::connect_uri(&uri,window.as_ref(),move |result|{
            finished.mount_cancel.borrow_mut().take();
            match result {
                Ok(())=>{
                    finished.status.set_text("Server connesso: caricamento dei file.");
                    refresh(&finished);
                }
                Err(error)=>finished.status.set_text(&error),
            }
        }){
            Ok(cancellable)=>{
                *ui.mount_cancel.borrow_mut()=Some(cancellable);
                ui.status.set_text("Connessione GVfs avviata: inserisci le credenziali nella finestra di sistema.");
            }
            Err(error)=>ui.status.set_text(&error),
        }
    });
    let ui=state.clone();
    sort.connect_selected_notify(move |drop|{
        ui.sort_by.set(model::SortBy::from_index(drop.selected()));
        refresh(&ui);
    });
    let ui=state.clone();
    descending.connect_toggled(move |toggle|{
        ui.descending.set(toggle.is_active());
        refresh(&ui);
    });
    let ui=state.clone();
    show_hidden.connect_toggled(move |toggle|{
        ui.hidden.set(toggle.is_active());
        refresh(&ui);
    });
    let ui=state.clone();
    state.location.connect_activate(move |input| {
        let typed=input.text().to_string();
        if typed.contains("://") {
            navigation(&ui,typed,true);
        } else {
            // Relative names stay inside the selected GIO parent.
            let dir=gio::File::for_uri(&ui.current.borrow());
            let child=dir.child(&typed);
            navigation(&ui,child.uri().to_string(),true);
        }
    });
    let ui=state.clone();
    state.search.connect_changed(move |_|{
        // Typing on slow SMB/SFTP mounts should coalesce to one scan after a
        // short pause, rather than cancelling/restarting on every keystroke.
        let ticket=ui.search_revision.get().wrapping_add(1);
        ui.search_revision.set(ticket);
        let revision=ui.search_revision.clone();
        let tab=ui.clone();
        glib::timeout_add_local_once(Duration::from_millis(160),move ||{
            if revision.get()==ticket{refresh(&tab);}
        });
    });
    let ui=state.clone();
    reload.connect_clicked(move |_|refresh(&ui));
    let ui=state.clone();
    up.connect_clicked(move |_|{
        let from=gio::File::for_uri(&ui.current.borrow());
        if let Some(parent)=from.parent(){navigation(&ui,parent.uri().to_string(),true);}
    });
    let ui=state.clone();
    back.connect_clicked(move |_|{
        if let Some(uri)=ui.back.borrow_mut().pop(){
            ui.forward.borrow_mut().push(ui.current.borrow().clone());
            navigation(&ui,uri,false);
        }
    });
    let ui=state.clone();
    next.connect_clicked(move |_|{
        if let Some(uri)=ui.forward.borrow_mut().pop(){
            ui.back.borrow_mut().push(ui.current.borrow().clone());
            navigation(&ui,uri,false);
        }
    });
    let ui=state.clone();
    copy.connect_clicked(move |_|{
        let selected:Vec<String>=ui.selected_paths.borrow().iter().cloned().collect();
        if selected.is_empty() {
            ui.status.set_text("Seleziona uno o più elementi.");return;
        }
        if selected.len()>100 {
            ui.status.set_text("Massimo 100 elementi per trasferimento remoto.");return;
        }
        let Some(display)=gdk::Display::default() else {
            ui.status.set_text("Appunti indisponibili.");return;
        };
        let files:Vec<gio::File>=selected.iter().map(|uri| gio::File::for_uri(uri)).collect();
        let list=gdk::FileList::from_array(&files);
        let provider=gdk::ContentProvider::for_value(&list.to_value());
        match display.clipboard().set_content(Some(&provider)){
            Ok(())=>ui.status.set_text("Elemento copiato negli appunti del sistema."),
            Err(e)=>ui.status.set_text(&format!("Appunti non aggiornati: {e}")),
        }
    });
    let ui=state.clone();
    paste.connect_clicked(move |_|{
        let Some(display)=gdk::Display::default() else {
            ui.status.set_text("Appunti indisponibili.");return;
        };
        let done=ui.clone();
        display.clipboard().read_value_async(
            gdk::FileList::static_type(),glib::Priority::DEFAULT,
            None::<&gio::Cancellable>,move |result|{
                let Ok(value)=result else {done.status.set_text("Gli appunti non contengono file.");return;};
                let Ok(files)=value.get::<gdk::FileList>() else {
                    done.status.set_text("Formato degli appunti non supportato.");return;
                };
                let sources=files.files().iter().map(|f|f.uri().to_string()).collect::<Vec<_>>();
                copy_sources(&done,sources);
            }
        );
    });
    let ui=state.clone();
    let rename_name=rename_field.clone();
    rename.connect_clicked(move |_|{
        if ui.selected_paths.borrow().len()!=1 {
            ui.status.set_text("Per rinominare seleziona un solo elemento.");return;
        }
        let Some(selected)=ui.selected.borrow().clone() else {
            ui.status.set_text("Seleziona un file da rinominare.");return;
        };
        let name=rename_name.text().to_string();
        run_job_history(&ui,"Rinomina tramite GIO…",move |_|{
            let (_,receipt)=gio_backend::rename_with_receipt(&selected.uri,&name)?;
            let message=if receipt.is_some(){
                "Elemento rinominato: puoi usare Annulla rinomina."
            }else{
                "Elemento rinominato. Annulla non disponibile: identificativo GVfs non verificabile."
            };
            Ok(JobCompletion {
                message:message.to_string(),change:HistoryChange::New(receipt),
            })
        });
    });
    let ui=state.clone();
    undo.connect_clicked(move |_|{
        let receipt=ui.rename_history.borrow().undo.clone();
        let Some(receipt)=receipt else{return;};
        run_job_history(&ui,"Ripristino del nome precedente…",move |_|{
            gio_backend::replay_rename(&receipt,true)?;
            Ok(JobCompletion {
                message:"Ultima rinomina annullata.".into(),
                change:HistoryChange::Undo,
            })
        });
    });
    let ui=state.clone();
    redo.connect_clicked(move |_|{
        let receipt=ui.rename_history.borrow().redo.clone();
        let Some(receipt)=receipt else{return;};
        run_job_history(&ui,"Ripetizione della rinomina…",move |_|{
            gio_backend::replay_rename(&receipt,false)?;
            Ok(JobCompletion{
                message:"Rinomina ripetuta.".into(),
                change:HistoryChange::Redo,
            })
        });
    });
    let ui=state.clone();
    let blank_input=blank_field.clone();
    blank.connect_clicked(move |_| {
        let name=blank_input.text().to_string();
        let dest=ui.current.borrow().clone();
        run_job(&ui,"Creazione file tramite GIO…",move |_|{
            gio_backend::create_blank_file(&dest,&name)?;
            Ok("File creato senza sovrascrivere.".to_owned())
        });
    });
    let ui=state.clone();
    let folder_input=folder_field.clone();
    folder.connect_clicked(move |_| {
        let name=folder_input.text().to_string();
        let dest=ui.current.borrow().clone();
        run_job(&ui,"Creazione cartella…",move |_|{
            gio_backend::make_folder(&dest,&name)?;
            Ok("Cartella creata.".to_string())
        });
    });
    let ui=state.clone();
    trash.connect_clicked(move |_|{
        let selected:Vec<String>=ui.selected_paths.borrow().iter().cloned().collect();
        if selected.is_empty() {
            ui.status.set_text("Seleziona uno o più elementi per il Cestino.");return;
        }
        run_job(&ui,"Spostamento nel Cestino…",move |cancel|{
            let mut moved=0;
            for uri in selected {
                if cancel.load(Ordering::Acquire){
                    return Err(format!("{moved} elementi nel Cestino; operazione interrotta."));
                }
                gio_backend::move_to_trash(&uri).map_err(|e|
                    format!("{moved} elementi già spostati; file restante non eliminato: {e}"))?;
                moved+=1;
            }
            Ok(format!("{moved} elementi spostati nel Cestino."))
        });
    });
    let ui=state.clone();
    deep_search.connect_clicked(move |_|open_deep_search(&ui));
    let ui=state.clone();
    quicklook.connect_clicked(move |_|{
        let selected=ui.selected_paths.borrow();
        if selected.len()!=1{
            ui.status.set_text("Seleziona un solo file per l'anteprima.");
        }else if let Some(uri)=selected.iter().next(){
            let uri=uri.clone();
            let is_image=ui.selected.borrow().as_ref()
                .filter(|item|item.uri==uri)
                .map(|item|image_preview_candidate(&uri,&item.content_type))
                .unwrap_or_else(||image_preview_candidate(&uri,""));
            if is_image{
                open_image_quicklook(&ui,uri);
            }else{
                open_text_quicklook(&ui,uri);
            }
        }
    });
    let ui=state.clone();
    properties.connect_clicked(move |_|{
        let selected=ui.selected_paths.borrow();
        if selected.len()!=1 {
            ui.status.set_text("Seleziona un solo elemento per visualizzarne le proprietà.");
        }else if let Some(uri)=selected.iter().next(){
            open_properties(&ui,uri.clone());
        }
    });
    let ui=state.clone();
    add_bookmark.connect_clicked(move |_|{
        let uri=ui.current.borrow().clone();
        match gio_backend::add_bookmark(&uri){
            Ok(_)=>ui.status.set_text("Percorso GVfs salvato nei preferiti di Melania."),
            Err(error)=>ui.status.set_text(&format!("Preferito non salvato: {error}")),
        }
    });
    let ui=state.clone();
    remove_bookmark.connect_clicked(move |_|{
        let uri=ui.current.borrow().clone();
        match gio_backend::remove_bookmark(&uri){
            Ok(_)=>ui.status.set_text("Percorso rimosso dai preferiti."),
            Err(error)=>ui.status.set_text(&format!("Impossibile aggiornare i preferiti: {error}")),
        }
    });
    let ui=state.clone();
    bookmarks.connect_clicked(move |_|open_bookmarks_dialog(&ui));
    let ui=state.clone();
    cancel.connect_clicked(move |_|{
        if let Some(flag)=ui.job_cancel.borrow().as_ref(){
            flag.store(true,Ordering::Release);
            ui.status.set_text("Annullamento richiesto; nessun originale viene cancellato.");
        } else if let Some(cancellable)=ui.mount_cancel.borrow().as_ref(){
            cancellable.cancel();
            ui.status.set_text("Annullamento della connessione richiesto.");
        } else if let Some(flag)=ui.listing_cancel.borrow().as_ref(){
            flag.store(true,Ordering::Release);
            ui.status.set_text("Lettura interrotta.");
        }
    });
    // GNOME/Qt interop: accept GDK file lists from other file managers; COPY only.
    let drop=gtk::DropTarget::new(gdk::FileList::static_type(),gdk::DragAction::COPY);
    let ui=state.clone();
    drop.connect_drop(move |_,value,_,_|{
        let Ok(files)=value.get::<gdk::FileList>() else {return false;};
        let uris=files.files().iter().map(|f|f.uri().to_string()).collect::<Vec<_>>();
        if uris.is_empty() || ui.job_cancel.borrow().is_some() {return false;}
        copy_sources(&ui,uris);
        true
    });
    scroll.add_controller(drop);
    let keyboard=gtk::EventControllerKey::new();
    let ui=state.clone();
    let refresh_button=reload.clone();
    let location_entry=state.location.clone();
    let search_entry=state.search.clone();
    let copy_button=copy.clone();
    let paste_button=paste.clone();
    let undo_button=undo.clone();
    let redo_button=redo.clone();
    let rename_entry=rename_field.clone();
    let blank_entry=blank_field.clone();
    let folder_entry=folder_field.clone();
    let hidden_button=show_hidden.clone();
    let properties_button=properties.clone();
    let quicklook_button=quicklook.clone();
    keyboard.connect_key_pressed(move |_,key,_,modifiers|{
        if key==gdk::Key::F5 {refresh_button.emit_clicked();return glib::Propagation::Stop;}
        let is_editing=location_entry.has_focus() || search_entry.has_focus()
            || rename_entry.has_focus() || blank_entry.has_focus() || folder_entry.has_focus();
        if key==gdk::Key::F2 && !is_editing {
            rename_menu.popup();
            rename_entry.grab_focus();
            rename_entry.select_region(0,-1);
            return glib::Propagation::Stop;
        }
        if key==gdk::Key::F3 && !is_editing {
            quicklook_button.emit_clicked();
            return glib::Propagation::Stop;
        }
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK){
            // Preserve ordinary GTK Entry editing shortcuts.
            if !is_editing && key==gdk::Key::z {
                if modifiers.contains(gdk::ModifierType::SHIFT_MASK){
                    if redo_button.is_sensitive(){redo_button.emit_clicked();}
                }else if undo_button.is_sensitive(){undo_button.emit_clicked();}
                return glib::Propagation::Stop;
            }
            if key==gdk::Key::h {
                hidden_button.set_active(!hidden_button.is_active());
                return glib::Propagation::Stop;
            }
            if key==gdk::Key::l {location_entry.grab_focus();location_entry.select_region(0,-1);return glib::Propagation::Stop;}
            if key==gdk::Key::f {search_entry.grab_focus();return glib::Propagation::Stop;}
            if !is_editing {
                if key==gdk::Key::c {copy_button.emit_clicked();return glib::Propagation::Stop;}
                if key==gdk::Key::v {paste_button.emit_clicked();return glib::Propagation::Stop;}
            }
        }
        if modifiers.contains(gdk::ModifierType::ALT_MASK)
            && key==gdk::Key::Return {
            properties_button.emit_clicked();
            return glib::Propagation::Stop;
        }
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
            && key==gdk::Key::a
            && !is_editing {
            let visible=ui.visible_uris.borrow();
            let mut selected=ui.selected_paths.borrow_mut();
            selected.clear();
            selected.extend(visible.iter().cloned());
            for (_,row) in ui.row_buttons.borrow().iter(){
                row.add_css_class("files-tile-selected");
            }
            ui.status.set_text(&format!("{} elementi selezionati",selected.len()));
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    root.add_controller(keyboard);
    // Close file monitors on tab teardown to break GIO callback ownership
    // cycles; monitors must not hold removed GTK tabs alive.
    let cleanup=state.clone();
    root.connect_unrealize(move |_| {
        cleanup.monitor_epoch.set(cleanup.monitor_epoch.get().wrapping_add(1));
        cleanup.search_revision.set(cleanup.search_revision.get().wrapping_add(1));
        if let Some(monitor)=cleanup.monitor.borrow_mut().take(){monitor.cancel();}
        if let Some(cancel)=cleanup.listing_cancel.borrow_mut().take(){
            cancel.store(true,Ordering::Release);
        }
        cleanup.listing_pending.borrow_mut().take();
    });
    refresh(&state);
    root
}

#[cfg(test)]
mod quicklook_routing_tests {
    use super::image_preview_candidate;
    #[test] fn gvfs_missing_mime_uses_suffix_without_trusting_file_contents(){
        assert!(image_preview_candidate("sftp://example.com/photo.PNG",""));
        assert!(image_preview_candidate("sftp://example.com/photo.webp","application/octet-stream"));
        assert!(image_preview_candidate("file:///tmp/photo.jpg","image/jpeg"));
        assert!(!image_preview_candidate("sftp://example.com/unrelated.txt",""));
        assert!(!image_preview_candidate("sftp://example.com/fake.png","text/plain"));
    }
}

