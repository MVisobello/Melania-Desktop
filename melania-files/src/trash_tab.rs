//! Virtual, recoverable Trash location in the existing Files tab. The only
//! filesystem mutation offered here is an explicit no-overwrite GIO restore.
use gtk::{gdk,gio,glib,prelude::*,Align,Box as GtkBox,Button,CheckButton,Entry,FlowBox,Image,Label,Orientation,ScrolledWindow};
use melania_config::FilesViewMode;
use std::{cell::{Cell,RefCell},collections::BTreeSet,path::{Path,PathBuf},rc::Rc,
    sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};

pub const URI:&str="trash:///";
const LIMIT:usize=300;

#[derive(Clone,Debug,PartialEq,Eq)]
struct Item{
    uri:String,name:String,original:Option<PathBuf>,directory:bool,
    size:u64,deleted:String,
}
fn original_path(info:&gio::FileInfo)->Option<PathBuf>{
    info.attribute_byte_string("trash::orig-path").map(|name|PathBuf::from(name.as_str()))
        .filter(|path|path.is_absolute()&&path.file_name().is_some())
}

fn read_items(cancel:&AtomicBool)->Result<(Vec<Item>,bool),String>{
    let trash=gio::File::for_uri(URI);
    let list=trash.enumerate_children(
        "standard::name,standard::display-name,standard::type,standard::size,trash::orig-path,trash::deletion-date",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,None::<&gio::Cancellable>)
        .map_err(|error|format!("Cestino non disponibile: {error}"))?;
    let mut items=Vec::new();let mut limited=false;
    while !cancel.load(Ordering::Acquire){
        let Some(info)=list.next_file(None::<&gio::Cancellable>)
            .map_err(|error|format!("Lettura del Cestino non riuscita: {error}"))? else{break;};
        if items.len()>=LIMIT{limited=true;break;}
        let child=list.child(&info);
        // Only direct provider children, never paths in the physical trash store.
        if !child.parent().is_some_and(|parent|parent.uri().as_str()==URI){continue;}
        items.push(Item{
            uri:child.uri().to_string(),name:info.display_name().to_owned().to_string(),
            original:original_path(&info),directory:info.file_type()==gio::FileType::Directory,
            size:info.size().max(0) as u64,
            deleted:info.attribute_string("trash::deletion-date").map(|date|date.replace('T'," ")).unwrap_or_else(||"—".into()),
        });
    }
    if cancel.load(Ordering::Acquire){return Err("Lettura annullata".into());}
    items.sort_by(|a,b|a.uri.cmp(&b.uri)); // stable monitor snapshot, independent of view sort
    Ok((items,limited))
}

fn restore_item(item:&Item)->Result<(),String>{
    let Some(original)=item.original.as_ref()else{return Err("Percorso originale non disponibile".into());};
    if !original.is_absolute()||!original.parent().is_some_and(|p|p.is_dir()){
        return Err("La cartella originale non esiste: ripristino non effettuato".into());
    }
    let source=gio::File::for_uri(&item.uri);
    if !item.uri.starts_with(URI)||!source.parent().is_some_and(|parent|parent.uri().as_str()==URI){
        return Err("Elemento non valido del Cestino".into());
    }
    // Recheck the provider's recorded origin immediately before restoring.
    // A re-used trash URI must never restore a different item's content.
    let live=source.query_info("trash::orig-path,trash::deletion-date,standard::type,standard::size",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,None::<&gio::Cancellable>)
        .map_err(|error|format!("L'elemento non è più disponibile: {error}"))?;
    let deletion=live.attribute_string("trash::deletion-date").map(|date|date.replace('T'," ")).unwrap_or_else(||"—".into());
    if original_path(&live).as_ref()!=Some(original)||deletion!=item.deleted||
        (live.file_type()==gio::FileType::Directory)!=item.directory||live.size().max(0) as u64!=item.size{
        return Err("L'elemento è cambiato: aggiorna il Cestino prima di riprovare".into());
    }
    // No overwrite flag, no direct deletion, no filesystem trash internals.
    source.move_(&gio::File::for_path(original),gio::FileCopyFlags::NONE,
        None::<&gio::Cancellable>,None)
        .map_err(|error|format!("Ripristino rifiutato senza sovrascritture: {error}"))
}

struct State{
    items:RefCell<Vec<Item>>,visible_items:RefCell<Vec<Item>>,selected:RefCell<BTreeSet<String>>,
    anchor:RefCell<Option<String>>,buttons:RefCell<Vec<(String,Button)>>,
    ready:Cell<bool>,limited:Cell<bool>,mapped:Cell<bool>,running:Cell<bool>,dirty:Cell<bool>,
    restoring:Cell<bool>,cancel:RefCell<Option<Arc<AtomicBool>>>,monitor:RefCell<Option<gio::FileMonitor>>,
    monitor_pending:Cell<bool>,generation:Cell<u64>,
    mode:Cell<FilesViewMode>,sort:Cell<u32>,descending:Cell<bool>,
    grid:FlowBox,header:GtkBox,scroll:ScrolledWindow,search:Entry,status:Label,
    detail_title:Label,detail_icon:Image,detail:Label,restore:Button,
}

fn select_ui(state:&State){
    let selected=state.selected.borrow();
    for (uri,button) in state.buttons.borrow().iter(){
        if selected.contains(uri){button.add_css_class("files-tile-selected");}
        else{button.remove_css_class("files-tile-selected");}
    }
    let items=state.visible_items.borrow();
    let mut found=items.iter().filter(|item|selected.contains(&item.uri));
    let first=found.next();
    let count=selected.len();
    let eligible=items.iter().filter(|item|selected.contains(&item.uri)&&item.original.is_some()).count();
    state.restore.set_sensitive(eligible>0&&!state.restoring.get());
    if count==1{
        if let Some(item)=first{
            state.detail_title.set_text(&item.name);
            let path=item.original.clone().unwrap_or_else(||PathBuf::from(&item.name));
            state.detail_icon.set_icon_name(Some(super::entry_icon(&path,item.directory)));
            let origin=item.original.as_ref().map(|p|p.display().to_string()).unwrap_or("Non disponibile".into());
            state.detail.set_text(&format!("Tipo: {}\nDimensione: {}\nEliminato: {}\n\nPosizione originale:\n{}",
                if item.directory{"Cartella"}else{"File"},if item.directory{"—".into()}else{super::human_size(item.size)},item.deleted,origin));
            return;
        }
    }
    state.detail_icon.set_icon_name(Some("user-trash"));
    if count>1{
        state.detail_title.set_text(&format!("{count} elementi selezionati"));
        state.detail.set_text(&format!("{eligible} recuperabili. Ripristina soltanto nel percorso originale senza sovrascrivere."));
    }else{
        state.detail_title.set_text("Cestino");
        state.detail.set_text("Seleziona gli elementi che vuoi recuperare. I file restano nel Cestino finché non scegli Ripristina.");
    }
}

fn choose(state:&State,uri:&str,mods:gdk::ModifierType){
    let mut selected=state.selected.borrow_mut();
    let visible=state.visible_items.borrow();
    if mods.contains(gdk::ModifierType::SHIFT_MASK){
        let anchor=state.anchor.borrow().clone();
        if let (Some(a),Some(b))=(anchor.as_ref().and_then(|u|visible.iter().position(|i|&i.uri==u)),visible.iter().position(|i|i.uri==uri)){
            selected.clear();
            selected.extend(visible[a.min(b)..=a.max(b)].iter().map(|item|item.uri.clone()));
        }else{selected.insert(uri.to_owned());}
    }else if mods.contains(gdk::ModifierType::CONTROL_MASK){
        if !selected.insert(uri.to_owned()){selected.remove(uri);}
        *state.anchor.borrow_mut()=Some(uri.to_owned());
    }else{
        selected.clear();selected.insert(uri.to_owned());*state.anchor.borrow_mut()=Some(uri.to_owned());
    }
    drop(visible);drop(selected);select_ui(state);
}

fn render(state:&Rc<State>){
    let query=state.search.text().to_lowercase();
    let mut visible=state.items.borrow().iter().filter(|item|item.name.to_lowercase().contains(&query)).cloned().collect::<Vec<_>>();
    visible.sort_by(|a,b|{
        let order=match state.sort.get(){
            1=>a.size.cmp(&b.size),2=>a.deleted.cmp(&b.deleted),
            3=>a.original.cmp(&b.original),
            _=>a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        }.then_with(||a.uri.cmp(&b.uri));
        b.directory.cmp(&a.directory).then(if state.descending.get(){order.reverse()}else{order})
    });
    let keep:BTreeSet<_>=visible.iter().map(|item|item.uri.clone()).collect();
    state.selected.borrow_mut().retain(|uri|keep.contains(uri));
    state.buttons.borrow_mut().clear();
    let scroll_value=state.scroll.vadjustment().value();
    while let Some(widget)=state.grid.first_child(){
        if let Ok(child)=widget.downcast::<gtk::FlowBoxChild>(){state.grid.remove(&child);}else{break;}
    }
    super::apply_files_view_layout(&state.grid,&state.header,state.mode.get());
    let mode=state.mode.get();
    for item in &visible{
        let button=Button::new();button.add_css_class("files-tile");
        let path=item.original.clone().unwrap_or_else(||PathBuf::from(&item.name));
        let icon=Image::from_icon_name(super::entry_icon(&path,item.directory));
        let title=Label::new(Some(&item.name));
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        button.set_tooltip_text(Some(&format!("{}\n{}",item.name,item.original.as_ref().map(|p|p.display().to_string()).unwrap_or("Origine non disponibile".into()))));
        if matches!(mode,FilesViewMode::List|FilesViewMode::Details){
            button.add_css_class("files-list-row");
            let row=GtkBox::new(Orientation::Horizontal,9);
            row.add_css_class("files-list-row-content");
            let cell=GtkBox::new(Orientation::Horizontal,9);cell.set_hexpand(true);
            icon.set_pixel_size(if mode==FilesViewMode::List{20}else{23});cell.append(&icon);
            title.set_xalign(0.);title.set_hexpand(true);title.add_css_class("files-list-name");cell.append(&title);row.append(&cell);
            if mode==FilesViewMode::Details{
                let size=super::list_heading_label(&if item.directory{"—".into()}else{super::human_size(item.size)},84,false);
                size.add_css_class("files-list-meta");row.append(&size);
                let deleted=super::list_heading_label(&item.deleted,132,false);deleted.set_ellipsize(gtk::pango::EllipsizeMode::End);
                deleted.add_css_class("files-list-meta");row.append(&deleted);
                let origin=item.original.as_ref().map(|path|path.display().to_string()).unwrap_or("—".into());
                let label=super::list_heading_label(&origin,130,false);label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                label.add_css_class("files-list-meta");row.append(&label);
            }
            button.set_child(Some(&row));
        }else{
            let stack=GtkBox::new(Orientation::Vertical,3);stack.set_halign(Align::Center);stack.set_valign(Align::Center);
            let (size,chars)=match mode{FilesViewMode::SmallIcons=>(28,10),FilesViewMode::LargeIcons=>(72,16),_=>(48,13)};
            icon.set_pixel_size(size);icon.add_css_class("files-icon");stack.append(&icon);
            title.set_max_width_chars(chars);title.set_wrap(mode!=FilesViewMode::SmallIcons);
            title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            title.set_lines(if mode==FilesViewMode::SmallIcons{1}else{2});title.set_justify(gtk::Justification::Center);
            title.add_css_class("files-name");stack.append(&title);button.set_child(Some(&stack));
        }
        let modifiers=Rc::new(Cell::new(gdk::ModifierType::empty()));
        let captured=modifiers.clone();
        let press=gtk::GestureClick::new();press.set_button(gdk::BUTTON_PRIMARY);
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        press.connect_pressed(move |gesture,_,_,_|captured.set(gesture.current_event_state()));
        button.add_controller(press);
        let uri=item.uri.clone();let weak=Rc::downgrade(state);
        button.connect_clicked(move |_|if let Some(state)=weak.upgrade(){choose(&state,&uri,modifiers.get());});
        // Secondary click selects the item; it does not expose regular-file
        // destructive or incompatible operations.
        let weak=Rc::downgrade(state);let uri=item.uri.clone();
        let secondary=gtk::GestureClick::new();secondary.set_button(gdk::BUTTON_SECONDARY);
        secondary.connect_pressed(move |_,_,_,_|if let Some(state)=weak.upgrade(){
            if !state.selected.borrow().contains(&uri){choose(&state,&uri,gdk::ModifierType::empty());}
        });
        button.add_controller(secondary);
        state.buttons.borrow_mut().push((item.uri.clone(),button.clone()));
        state.grid.insert(&button,-1);
    }
    let count=visible.len();
    *state.visible_items.borrow_mut()=visible;
    select_ui(state);
    if state.ready.get()&&!state.restoring.get(){
        state.status.set_text(&format!("{count} elementi{} · Cestino – solo ripristino sicuro",
            if state.limited.get(){" (primi 300)"}else{""}));
    }
    let weak=Rc::downgrade(state);
    glib::idle_add_local_once(move ||if let Some(state)=weak.upgrade(){
        let adj=state.scroll.vadjustment();adj.set_value(scroll_value.min((adj.upper()-adj.page_size()).max(0.)));
    });
    if std::env::var_os("MELANIA_SMOKE_TRASH_TAB").is_some(){
        eprintln!("MELANIA_TRASH_TAB_RENDERED mode={} count={count}",mode.key());
    }
}

fn watch(state:&Rc<State>){
    if state.monitor.borrow().is_some(){return;}
    if let Ok(monitor)=gio::File::for_uri(URI).monitor_directory(gio::FileMonitorFlags::NONE,None::<&gio::Cancellable>){
        let weak=Rc::downgrade(state);
        monitor.connect_changed(move |_,_,_,_|if let Some(state)=weak.upgrade(){
            if !state.mapped.get()||state.monitor_pending.replace(true){return;}
            let weak=Rc::downgrade(&state);
            glib::timeout_add_local_once(Duration::from_millis(250),move ||if let Some(state)=weak.upgrade(){
                state.monitor_pending.set(false);request(&state);
            });
        });
        *state.monitor.borrow_mut()=Some(monitor);
    }
}
fn request(state:&Rc<State>){
    if !state.mapped.get(){return;}
    if state.running.get()||state.restoring.get(){state.dirty.set(true);return;}
    state.running.set(true);state.dirty.set(false);
    let generation=state.generation.get();
    let token=Arc::new(AtomicBool::new(false));*state.cancel.borrow_mut()=Some(token.clone());
    if !state.ready.get(){state.status.set_text("Lettura del Cestino…");}
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{let _=tx.send(read_items(&token));});
    let weak=Rc::downgrade(state);
    glib::timeout_add_local(Duration::from_millis(50),move ||{
        let Some(state)=weak.upgrade()else{return glib::ControlFlow::Break;};
        let result=match rx.try_recv(){
            Ok(result)=>result,
            Err(std::sync::mpsc::TryRecvError::Empty)=>return glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>Err("Lettura interrotta".into()),
        };
        state.running.set(false);state.cancel.borrow_mut().take();
        if state.mapped.get()&&state.generation.get()==generation&&!state.restoring.get(){
            match result{
                Ok((items,limited))=>{
                    let changed=!state.ready.replace(true)||*state.items.borrow()!=items||state.limited.replace(limited)!=limited;
                    *state.items.borrow_mut()=items;state.limited.set(limited);
                    if changed{render(&state);}
                    watch(&state);
                }
                Err(error)=>{
                    state.ready.set(false);state.items.borrow_mut().clear();render(&state);state.status.set_text(&error);
                }
            }
        }
        if state.dirty.get(){request(&state);}
        glib::ControlFlow::Break
    });
}
fn restore_selected(state:&Rc<State>){
    if state.restoring.get(){return;}
    let selected=state.selected.borrow();
    let items=state.visible_items.borrow().iter().filter(|i|selected.contains(&i.uri)&&i.original.is_some()).cloned().collect::<Vec<_>>();
    drop(selected);
    if items.is_empty(){return;}
    state.restoring.set(true);state.restore.set_sensitive(false);state.status.set_text("Ripristino in corso…");
    // Prevent an older scan from repainting items already restored.
    state.generation.set(state.generation.get().wrapping_add(1));
    if let Some(cancel)=state.cancel.borrow().as_ref(){cancel.store(true,Ordering::Release);}
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{
        let mut restored=Vec::new();let mut errors=Vec::new();
        for item in items{
            match restore_item(&item){Ok(())=>restored.push(item.uri),Err(error)=>errors.push(format!("{}: {error}",item.name))}
        }
        let _=tx.send((restored,errors));
    });
    let weak=Rc::downgrade(state);
    glib::timeout_add_local(Duration::from_millis(50),move ||{
        let Some(state)=weak.upgrade()else{return glib::ControlFlow::Break;};
        match rx.try_recv(){
            Ok((restored,errors))=>{
                state.restoring.set(false);
                state.items.borrow_mut().retain(|item|!restored.contains(&item.uri));
                state.selected.borrow_mut().retain(|uri|!restored.contains(uri));
                render(&state);
                let done=restored.len();
                state.status.set_text(&if errors.is_empty(){format!("{done} elementi ripristinati senza sovrascritture.")}
                    else{format!("{done} ripristinati, {} non ripristinati. {}",errors.len(),errors[0])});
                if std::env::var_os("MELANIA_SMOKE_TRASH_TAB").is_some(){eprintln!("MELANIA_TRASH_RESTORED={done} refused={}",errors.len());}
                request(&state);glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            Err(_)=>{state.restoring.set(false);state.status.set_text("Ripristino interrotto. Verifica gli elementi.");select_ui(&state);request(&state);glib::ControlFlow::Break}
        }
    });
}

pub fn create(browser:&super::Browser)->GtkBox{
    let root=GtkBox::new(Orientation::Vertical,0);
    let toolbar=GtkBox::new(Orientation::Horizontal,6);toolbar.add_css_class("files-toolbar");toolbar.add_css_class("files-win11-navigation");
    let back=super::navigation_icon_button("go-previous-symbolic","Indietro (Alt+←)");
    let next=super::navigation_icon_button("go-next-symbolic","Avanti (Alt+→)");
    let up=super::navigation_icon_button("go-up-symbolic","Il Cestino non ha una cartella superiore");up.set_sensitive(false);
    for button in [&back,&next,&up]{toolbar.append(button);}
    let address=Entry::new();address.set_text("Cestino");address.set_hexpand(true);address.set_width_chars(12);
    address.add_css_class("files-win11-address");address.set_icon_from_icon_name(gtk::EntryIconPosition::Primary,Some("user-trash-symbolic"));
    address.set_tooltip_text(Some("Cestino · trash:/// (Ctrl+L per cambiare posizione)"));toolbar.append(&address);
    let search=Entry::builder().placeholder_text("Cerca nel Cestino").build();search.set_width_chars(13);search.set_max_width_chars(17);
    search.add_css_class("files-win11-search");search.set_icon_from_icon_name(gtk::EntryIconPosition::Primary,Some("system-search-symbolic"));
    toolbar.append(&search);root.append(&toolbar);
    let actions=GtkBox::new(Orientation::Horizontal,6);actions.add_css_class("files-actions");actions.add_css_class("files-win11-commandbar");
    let restore=Button::new();restore.add_css_class("files-command");restore.set_tooltip_text(Some("Ripristina gli elementi selezionati nel percorso originale senza sovrascrivere"));
    let restore_row=GtkBox::new(Orientation::Horizontal,6);restore_row.append(&super::files_toolbar_icon("edit-undo-symbolic"));restore_row.append(&Label::new(Some("Ripristina")));restore.set_child(Some(&restore_row));
    restore.set_sensitive(false);actions.append(&restore);
    let reload=super::file_command_button("Aggiorna","view-refresh-symbolic","Aggiorna Cestino (F5)",false);actions.append(&reload);
    let space=GtkBox::new(Orientation::Horizontal,0);space.set_hexpand(true);actions.append(&space);
    let sort=gtk::DropDown::from_strings(&["Nome","Dimensione","Eliminato","Origine"]);sort.set_tooltip_text(Some("Ordina elementi del Cestino"));actions.append(&sort);
    let reverse=CheckButton::with_label("Inverti");actions.append(&reverse);
    let view=Button::new();view.add_css_class("files-command");view.add_css_class("files-command-icon");view.set_child(Some(&super::files_toolbar_icon("view-list-symbolic")));view.set_tooltip_text(Some("Visualizzazione"));actions.append(&view);
    root.append(&actions);
    let choices=FlowBox::new();choices.add_css_class("files-view-selector");choices.set_selection_mode(gtk::SelectionMode::None);
    choices.set_min_children_per_line(1);choices.set_max_children_per_line(6);choices.set_column_spacing(6);
    let initial=browser.view_mode.get();
    let modes=[(FilesViewMode::SmallIcons,"Icone piccole"),(FilesViewMode::MediumIcons,"Icone medie"),
        (FilesViewMode::LargeIcons,"Icone grandi"),(FilesViewMode::List,"Elenco"),(FilesViewMode::Details,"Dettagli")];
    let mut checks:Vec<(FilesViewMode,CheckButton)>=Vec::new();
    for (mode,caption) in modes {
        let button=CheckButton::with_label(caption);
        if let Some((_,first))=checks.first(){button.set_group(Some(first));}
        button.set_active(mode==initial);choices.insert(&button,-1);checks.push((mode,button));
    }
    let show_details=CheckButton::with_label("Pannello dettagli");show_details.set_active(true);choices.insert(&show_details,-1);
    choices.set_visible(false);root.append(&choices);
    let strip=choices.clone();view.connect_clicked(move |_|strip.set_visible(!strip.is_visible()));

    let status=Label::new(Some("Cestino · solo ripristino sicuro"));status.set_xalign(0.);status.set_ellipsize(gtk::pango::EllipsizeMode::End);status.add_css_class("files-footer");
    let content=gtk::Paned::new(Orientation::Horizontal);content.set_wide_handle(true);content.set_vexpand(true);
    let sidebar=GtkBox::new(Orientation::Vertical,2);sidebar.set_size_request(178,-1);sidebar.add_css_class("files-sidebar");
    for (caption,path,icon) in [("Home",super::home(),"user-home"),
       ("Scrivania",super::xdg_user_directory("DESKTOP","Desktop"),"folder-desktop"),
       ("Documenti",super::xdg_user_directory("DOCUMENTS","Documents"),"folder-documents"),
       ("Immagini",super::xdg_user_directory("PICTURES","Pictures"),"folder-pictures"),
       ("Download",super::xdg_user_directory("DOWNLOAD","Downloads"),"folder-download"),
       ("Musica",super::xdg_user_directory("MUSIC","Music"),"folder-music"),
       ("Video",super::xdg_user_directory("VIDEOS","Videos"),"folder-videos"),
       ("File system",PathBuf::from("/"),"drive-harddisk")]{
        let button=Button::new();let row=GtkBox::new(Orientation::Horizontal,9);row.append(&super::sidebar_place_icon(icon));
        row.append(&Label::new(Some(caption)));button.set_child(Some(&row));
        let local=browser.clone();
        let target=path.clone();let place_status=status.clone();button.set_tooltip_text(Some(&path.display().to_string()));
        button.connect_clicked(move |_|super::navigate_place_with_status(&local,target.clone(),place_status.clone()));super::report_place_geometry(caption,&button);sidebar.append(&button);
    }
    let current=Button::new();let row=GtkBox::new(Orientation::Horizontal,9);row.append(&super::sidebar_place_icon("user-trash"));row.append(&Label::new(Some("Cestino")));current.set_child(Some(&row));current.add_css_class("files-place-active");sidebar.append(&current);
    let sidebar_scroll=ScrolledWindow::new();sidebar_scroll.set_min_content_width(178);sidebar_scroll.set_child(Some(&sidebar));content.set_start_child(Some(&sidebar_scroll));
    let body=gtk::Paned::new(Orientation::Horizontal);body.set_wide_handle(true);
    let center=GtkBox::new(Orientation::Vertical,0);center.set_hexpand(true);
    let header=GtkBox::new(Orientation::Horizontal,9);header.add_css_class("files-list-header");
    for (caption,width,expand) in [("Nome",0,true),("Dimensione",84,false),("Eliminato",132,false),("Origine",130,false)]{
        header.append(&super::list_heading_label(caption,width,expand));
    }
    center.append(&header);
    let scroll=ScrolledWindow::new();scroll.set_vexpand(true);scroll.set_hexpand(true);scroll.add_css_class("files-grid");
    let grid=FlowBox::new();grid.set_selection_mode(gtk::SelectionMode::None);grid.set_valign(Align::Start);grid.set_focusable(true);
    super::apply_files_view_layout(&grid,&header,initial);
    scroll.set_child(Some(&grid));center.append(&scroll);
    let inspector=GtkBox::new(Orientation::Vertical,9);inspector.add_css_class("files-preview");inspector.set_size_request(220,-1);
    let detail_icon=Image::from_icon_name("user-trash");detail_icon.set_pixel_size(64);detail_icon.add_css_class("files-preview-folder-icon");inspector.append(&detail_icon);
    let detail_title=Label::new(Some("Cestino"));detail_title.set_wrap(true);detail_title.add_css_class("files-preview-heading");inspector.append(&detail_title);
    let detail=Label::new(None);detail.set_wrap(true);detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);detail.set_xalign(0.);detail.add_css_class("files-info");inspector.append(&detail);
    let inspector_scroll=ScrolledWindow::new();inspector_scroll.add_css_class("files-inspector-scroll");inspector_scroll.set_min_content_width(220);inspector_scroll.set_child(Some(&inspector));
    body.set_start_child(Some(&center));body.set_end_child(Some(&inspector_scroll));body.set_position(690);content.set_end_child(Some(&body));content.set_position(190);root.append(&content);
    root.append(&status);
    let state=Rc::new(State{items:RefCell::new(Vec::new()),visible_items:RefCell::new(Vec::new()),selected:RefCell::new(BTreeSet::new()),anchor:RefCell::new(None),buttons:RefCell::new(Vec::new()),
        ready:Cell::new(false),limited:Cell::new(false),mapped:Cell::new(false),running:Cell::new(false),dirty:Cell::new(false),
        restoring:Cell::new(false),cancel:RefCell::new(None),monitor:RefCell::new(None),monitor_pending:Cell::new(false),generation:Cell::new(0),
        mode:Cell::new(initial),sort:Cell::new(0),descending:Cell::new(false),grid,header,scroll:scroll.clone(),search:search.clone(),status,detail_title,detail_icon,detail,restore:restore.clone()});
    select_ui(&state);
    let local=browser.clone();back.connect_clicked(move |_|super::navigate_history(&local,true));
    let local=browser.clone();next.connect_clicked(move |_|super::navigate_history(&local,false));
    let local=browser.clone();address.connect_activate(move |entry|{
        let text=entry.text();let text=text.trim();
        if text==URI||text.eq_ignore_ascii_case("Cestino"){entry.set_text("Cestino");return;}
        let path=if let Some(tail)=text.strip_prefix("~/"){super::home().join(tail)}else{PathBuf::from(text)};
        if path.is_absolute()&&path.is_dir(){super::navigate(&local,path,true);}
        else{entry.set_text("Cestino");}
    });
    let weak=Rc::downgrade(&state);search.connect_changed(move |_|if let Some(state)=weak.upgrade(){render(&state);});
    let weak=Rc::downgrade(&state);sort.connect_selected_notify(move |picker|if let Some(state)=weak.upgrade(){state.sort.set(picker.selected());render(&state);});
    let weak=Rc::downgrade(&state);reverse.connect_toggled(move |check|if let Some(state)=weak.upgrade(){state.descending.set(check.is_active());render(&state);});
    let weak=Rc::downgrade(&state);restore.connect_clicked(move |_|if let Some(state)=weak.upgrade(){restore_selected(&state);});
    let weak=Rc::downgrade(&state);reload.connect_clicked(move |_|if let Some(state)=weak.upgrade(){request(&state);});
    let weak=Rc::downgrade(&state);current.connect_clicked(move |_|if let Some(state)=weak.upgrade(){request(&state);});
    let details=inspector_scroll.clone();show_details.connect_toggled(move |check|details.set_visible(check.is_active()));
    for (mode,check) in &checks{
        let mode=*mode;let weak=Rc::downgrade(&state);let strip=choices.clone();
        check.connect_toggled(move |check|if check.is_active(){if let Some(state)=weak.upgrade(){state.mode.set(mode);render(&state);strip.set_visible(false);}});
    }
    let keys=gtk::EventControllerKey::new();
    let local=browser.clone();let weak=Rc::downgrade(&state);let addr=address.clone();let strip=choices.clone();
    keys.connect_key_pressed(move |_,key,_,mods|{
        let Some(state)=weak.upgrade()else{return glib::Propagation::Proceed;};
        if key==gdk::Key::Escape&&strip.is_visible(){strip.set_visible(false);return glib::Propagation::Stop;}
        if mods.contains(gdk::ModifierType::ALT_MASK){
            if key==gdk::Key::Left{super::navigate_history(&local,true);return glib::Propagation::Stop;}
            if key==gdk::Key::Right{super::navigate_history(&local,false);return glib::Propagation::Stop;}
        }
        if key==gdk::Key::F5{request(&state);return glib::Propagation::Stop;}
        let typing=addr.has_focus()||state.search.has_focus();
        if mods.contains(gdk::ModifierType::CONTROL_MASK){
            if key==gdk::Key::f{state.search.grab_focus();return glib::Propagation::Stop;}
            if key==gdk::Key::l{addr.grab_focus();addr.select_region(0,-1);return glib::Propagation::Stop;}
            if !typing{
                if let Some(n)=key.to_unicode().and_then(|ch|ch.to_digit(10)).filter(|n|(1..=5).contains(n)){
                    checks[(n-1) as usize].1.set_active(true);return glib::Propagation::Stop;
                }
                if key==gdk::Key::a{
                    *state.selected.borrow_mut()=state.visible_items.borrow().iter().map(|item|item.uri.clone()).collect();select_ui(&state);
                    return glib::Propagation::Stop;
                }
            }
        }
        if !typing&&matches!(key,gdk::Key::Delete|gdk::Key::F2){return glib::Propagation::Stop;}
        glib::Propagation::Proceed
    });
    root.add_controller(keys);
    let mapped=state.clone();let local=browser.clone();
    root.connect_map(move |_|{
        back.set_sensitive(!local.back.borrow().is_empty());next.set_sensitive(!local.forward.borrow().is_empty());
        mapped.mapped.set(true);mapped.grid.grab_focus();request(&mapped);
        if std::env::var_os("MELANIA_SMOKE_TRASH_TAB").is_some(){
            let weak=Rc::downgrade(&mapped);
            glib::timeout_add_local_once(Duration::from_millis(200),move ||{
                if let Some(state)=weak.upgrade(){if let Some(root)=state.restore.root().and_then(|root|root.downcast::<gtk::Window>().ok()){
                    if let Some(rect)=state.restore.compute_bounds(&root){
                        eprintln!("MELANIA_TRASH_RESTORE_GEOMETRY {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                    }
                }}
            });
        }
    });
    let unmapped=state.clone();root.connect_unmap(move |_|{
        unmapped.mapped.set(false);unmapped.dirty.set(false);
        unmapped.generation.set(unmapped.generation.get().wrapping_add(1));
        if let Some(cancel)=unmapped.cancel.borrow().as_ref(){cancel.store(true,Ordering::Release);}
        if let Some(monitor)=unmapped.monitor.borrow_mut().take(){monitor.cancel();}
    });
    root
}
