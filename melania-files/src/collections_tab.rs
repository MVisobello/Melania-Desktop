//! Saved, opt-in virtual collections. All scans/validation and private state
//! mutations run on one worker. This page never modifies source files.
use gtk::{gio,glib,Box as GtkBox, Button, CheckButton, DropDown, Entry, Image, Label, ListBox, Orientation,ScrolledWindow,StringList};
use gtk::prelude::*;
use melania_files_core::collections::{self,Collection,Definitions,Hit,Scan};
use std::{cell::{Cell,RefCell},path::PathBuf,rc::Rc,sync::{OnceLock,mpsc,Arc,atomic::{AtomicBool,Ordering}},time::Duration};

pub const URI:&str="melania-collections:///";
type Response<T>=mpsc::SyncSender<Result<T,String>>;
enum Request{
    List(Response<Vec<Collection>>),
    Create(String,Vec<PathBuf>,u8,Response<(Vec<Collection>,u64)>),
    Remove(u64,Response<Vec<Collection>>),
    Scan(u64,Arc<AtomicBool>,Response<Scan>),
    Validate(u64,Hit,Response<PathBuf>),
}
static WORKER:OnceLock<mpsc::SyncSender<Request>>=OnceLock::new();
fn service()->&'static mpsc::SyncSender<Request>{
    WORKER.get_or_init(||{
        let (tx,rx)=mpsc::sync_channel::<Request>(16);
        std::thread::spawn(move ||{
            let home=std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/"));
            let path=collections::state_path();
            let mut store=path.as_deref().map(|p|Definitions::load(p,&home)).unwrap_or_default();
            let save=|candidate:&Definitions|path.as_deref().ok_or("Stato locale non disponibile.".to_owned())
                .and_then(|path|candidate.save(path).map_err(|_|"Impossibile salvare le raccolte nello stato privato.".to_owned()));
            while let Ok(request)=rx.recv(){
                match request{
                    Request::List(response)=>{let _=response.send(Ok(store.items.clone()));}
                    Request::Create(name,roots,mask,response)=>{
                        let mut candidate=store.clone();
                        let result=candidate.add(&home,name,roots,mask).map_err(|e|e.to_string())
                            .and_then(|id|save(&candidate).map(|_|id));
                        let _=response.send(result.map(|id|{store=candidate;(store.items.clone(),id)}));
                    }
                    Request::Remove(id,response)=>{
                        let mut candidate=store.clone();
                        let result=if candidate.remove(id){save(&candidate)}else{Err("Raccolta non più disponibile.".to_owned())};
                        let _=response.send(result.map(|_|{store=candidate;store.items.clone()}));
                    }
                    Request::Scan(id,cancel,response)=>{
                        let result=store.get(id).ok_or("Raccolta non più disponibile.".to_owned())
                            .and_then(|def|collections::scan(def,&home,&cancel).map_err(|e|e.to_string()));
                        let _=response.send(result);
                    }
                    Request::Validate(id,hit,response)=>{
                        let result=store.get(id).ok_or("Raccolta non più disponibile.".to_owned())
                            .and_then(|def|collections::validate_hit(def,&home,&hit).map_err(|e|e.to_string()));
                        let _=response.send(result);
                    }
                }
            }
        });
        tx
    })
}
fn request<T:'static>(command:impl FnOnce(Response<T>)->Request,done:impl FnOnce(Result<T,String>)+'static){
    let (tx,rx)=mpsc::sync_channel(1);
    if service().try_send(command(tx)).is_err(){done(Err("Servizio raccolte temporaneamente occupato.".into()));return;}
    let mut done=Some(done);
    glib::timeout_add_local(Duration::from_millis(45),move ||match rx.try_recv(){
        Ok(result)=>{if let Some(done)=done.take(){done(result);}glib::ControlFlow::Break}
        Err(mpsc::TryRecvError::Disconnected)=>{if let Some(done)=done.take(){done(Err("Raccolte non disponibili.".into()));}glib::ControlFlow::Break}
        Err(mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
    });
}

/// Actual widget coordinates for disposable visual tests. No fixture paths or
/// names are logged; the test uses normal GTK controls and explicit actions.
pub fn report_control(name:&'static str,widget:&impl IsA<gtk::Widget>){
    if std::env::var_os("MELANIA_SMOKE_FILES_COLLECTIONS").is_none(){return;}
    let weak=widget.clone().upcast::<gtk::Widget>().downgrade();
    let report=Rc::new(move ||if let Some(widget)=weak.upgrade(){
        if widget.is_mapped(){if let Some(window)=widget.root().and_then(|r|r.downcast::<gtk::Window>().ok()){
            if let Some(rect)=widget.compute_bounds(&window){
                let x=if name=="sheets"{rect.x()+12.}else{rect.x()+rect.width()/2.};
                eprintln!("MELANIA_COLLECTION_CONTROL {name} {} {}",x as i32,(rect.y()+rect.height()/2.) as i32);
            }
        }}
    });
    let task=report.clone();
    widget.connect_map(move |_|{let task=task.clone();glib::timeout_add_local_once(Duration::from_millis(180),move ||task());});
    if widget.is_mapped(){glib::timeout_add_local_once(Duration::from_millis(180),move ||report());}
}

struct CollectionsTab{
    definitions:RefCell<Vec<Collection>>, chooser:DropDown, chooser_guard:Cell<bool>,
    visible:RefCell<Vec<Hit>>,list:ListBox,status:Label,
    open:Button, open_folder:Button,refresh:Button,remove:Button,new:Button,save:Button,
    form:GtkBox, name:Entry, roots:Vec<Entry>, types:Vec<(u8,CheckButton)>,
    generation:Cell<u64>, closed:Cell<bool>, mutation:Cell<bool>,
    cancel:RefCell<Option<Arc<AtomicBool>>>, open_location:Rc<dyn Fn(String)>,
}
impl CollectionsTab{
    fn selected_id(&self)->Option<u64>{
        let index=self.chooser.selected().checked_sub(1)? as usize;
        self.definitions.borrow().get(index).map(|def|def.id)
    }
    fn selected_hit(&self)->Option<Hit>{
        self.visible.borrow().get(self.list.selected_row()?.index() as usize).cloned()
    }
    fn controls(&self){
        let idle=!self.mutation.get();let collection=self.selected_id().is_some();
        let hit=self.selected_hit().is_some()&&collection&&idle;
        self.new.set_sensitive(idle);self.save.set_sensitive(idle);self.chooser.set_sensitive(idle);
        self.remove.set_sensitive(collection&&idle);self.refresh.set_sensitive(collection&&idle);
        self.open.set_sensitive(hit);self.open_folder.set_sensitive(hit);
    }
    fn cancel_scan(&self)->u64{
        if let Some(old)=self.cancel.borrow_mut().take(){old.store(true,Ordering::Release);}
        let generation=self.generation.get().wrapping_add(1);self.generation.set(generation);generation
    }
    fn clear_rows(&self){
        self.visible.borrow_mut().clear();
        while let Some(row)=self.list.first_child(){self.list.remove(&row);}
        self.controls();
    }
    fn render_definitions(self:&Rc<Self>,items:Vec<Collection>,select:Option<u64>){
        self.cancel_scan();self.clear_rows();
        let mut names=vec!["Scegli una raccolta".to_owned()];
        names.extend(items.iter().map(|item|item.name.clone()));
        let index=select.and_then(|id|items.iter().position(|item|item.id==id)).map(|n|n as u32+1).unwrap_or(0);
        *self.definitions.borrow_mut()=items;
        self.chooser_guard.set(true);
        let strings=names.iter().map(String::as_str).collect::<Vec<_>>();
        self.chooser.set_model(Some(&StringList::new(&strings)));
        self.chooser.set_selected(index);self.chooser_guard.set(false);
        self.controls();
        if std::env::var_os("MELANIA_SMOKE_FILES_COLLECTIONS").is_some(){
            eprintln!("MELANIA_COLLECTION_DEFINITIONS count={}",self.definitions.borrow().len());
        }
        if index>0{self.scan_selected();}
        else{self.status.set_text("Scegli o crea una raccolta. Nessuna cartella viene cercata automaticamente.");}
    }
    fn load(self:&Rc<Self>){
        let generation=self.cancel_scan();self.clear_rows();
        self.mutation.set(true);self.controls();
        let weak=Rc::downgrade(self);
        request(Request::List,move |result|if let Some(state)=weak.upgrade(){
            if state.closed.get()||!state.list.is_mapped()||state.generation.get()!=generation{return;}
            state.mutation.set(false);state.controls();
            match result{Ok(items)=>state.render_definitions(items,None),Err(error)=>state.status.set_text(&error)}
        });
    }
    fn render_hits(self:&Rc<Self>,generation:u64,scan:Scan){
        self.clear_rows();
        let count=scan.hits.len();
        *self.visible.borrow_mut()=scan.hits;
        let mut next=0;
        let weak=Rc::downgrade(self);
        glib::idle_add_local(move ||{
            let Some(state)=weak.upgrade()else{return glib::ControlFlow::Break;};
            if state.closed.get()||state.generation.get()!=generation||!state.list.is_mapped(){return glib::ControlFlow::Break;}
            let end=(next+24).min(count);
            for item in &state.visible.borrow()[next..end]{
                let entry=GtkBox::new(Orientation::Horizontal,9);
                entry.add_css_class("files-list-row-content");
                let icon=Image::from_icon_name(super::entry_icon(&item.path,false));icon.set_pixel_size(28);entry.append(&icon);
                let name=Label::new(Some(&item.path.file_name().unwrap_or_default().to_string_lossy()));
                name.set_hexpand(true);name.set_xalign(0.);name.set_ellipsize(gtk::pango::EllipsizeMode::End);entry.append(&name);
                let parent=Label::new(Some(&item.path.parent().unwrap_or(&item.path).to_string_lossy()));
                parent.set_width_chars(38);parent.set_ellipsize(gtk::pango::EllipsizeMode::Start);parent.set_xalign(0.);
                entry.append(&parent);
                let row=gtk::ListBoxRow::new();row.set_child(Some(&entry));state.list.append(&row);
                if row.index()==0{report_control("row0",&row);}
            }
            next=end;
            if next<count{return glib::ControlFlow::Continue;}
            let suffix=if scan.limited{" · limite raggiunto, risultati parziali"}else{""};
            let unavailable=if scan.unavailable>0{format!(" · {} cartelle non disponibili",scan.unavailable)}else{String::new()};
            state.status.set_text(&format!("{count} file corrispondenti{suffix}{unavailable} · sola lettura"));
            state.controls();
            if std::env::var_os("MELANIA_SMOKE_FILES_COLLECTIONS").is_some(){
                eprintln!("MELANIA_COLLECTION_RENDER count={count} limited={} unavailable={}",scan.limited,scan.unavailable);
            }
            glib::ControlFlow::Break
        });
    }
    fn scan_selected(self:&Rc<Self>){
        if !self.list.is_mapped(){return;}
        let generation=self.cancel_scan();self.clear_rows();
        let Some(id)=self.selected_id()else{self.status.set_text("Scegli una raccolta.");return;};
        let cancel=Arc::new(AtomicBool::new(false));*self.cancel.borrow_mut()=Some(cancel.clone());
        self.status.set_text("Ricerca nei nomi delle cartelle selezionate…");
        let weak=Rc::downgrade(self);
        request(move |response|Request::Scan(id,cancel,response),move |result|if let Some(state)=weak.upgrade(){
            if state.closed.get()||state.generation.get()!=generation||state.selected_id()!=Some(id){return;}
            state.cancel.borrow_mut().take();
            match result{Ok(scan)=>state.render_hits(generation,scan),Err(error)=>state.status.set_text(&error)}
        });
    }
    fn create(self:&Rc<Self>){
        if self.mutation.get(){return;}
        let name=self.name.text().trim().to_owned();
        let roots=self.roots.iter().filter_map(|entry|{
            let text=entry.text();(!text.is_empty()).then(||PathBuf::from(text.as_str()))
        }).collect::<Vec<_>>();
        let mask=self.types.iter().filter(|(_,check)|check.is_active()).fold(0u8,|mask,(bit,_)|mask|bit);
        self.cancel_scan();self.clear_rows();
        self.mutation.set(true);self.controls();self.status.set_text("Verifica delle cartelle e salvataggio…");
        let weak=Rc::downgrade(self);
        request(move |response|Request::Create(name,roots,mask,response),move |result|if let Some(state)=weak.upgrade(){
            if state.closed.get(){return;}
            state.mutation.set(false);state.controls();
            match result{
                Ok((items,id))=>{
                    state.form.set_visible(false);state.name.set_text("");
                    for root in &state.roots{root.set_text("");}
                    state.render_definitions(items,Some(id));
                }
                Err(error)=>state.status.set_text(&error),
            }
        });
    }
    fn remove(self:&Rc<Self>,id:u64){
        if self.mutation.get(){return;}
        self.cancel_scan();self.clear_rows();self.mutation.set(true);self.controls();
        self.status.set_text("Rimozione della sola definizione…");
        let weak=Rc::downgrade(self);
        request(move |response|Request::Remove(id,response),move |result|if let Some(state)=weak.upgrade(){
            if state.closed.get(){return;}
            state.mutation.set(false);state.controls();
            match result{
                Ok(items)=>{state.render_definitions(items,None);state.status.set_text("Raccolta rimossa. Nessun file eliminato.");}
                Err(error)=>state.status.set_text(&error),
            }
        });
    }
    fn confirm_remove(self:&Rc<Self>,button:&Button){
        let Some(id)=self.selected_id()else{return;};
        let parent=button.root().and_then(|r|r.downcast::<gtk::Window>().ok());
        let dialog=gtk::MessageDialog::new(parent.as_ref(),gtk::DialogFlags::MODAL,gtk::MessageType::Question,
            gtk::ButtonsType::None,"Rimuovere questa raccolta?");
        dialog.set_title(Some("Rimuovi raccolta"));
        dialog.set_secondary_text(Some("Verrà eliminata soltanto la definizione. Tutti i file e le cartelle rimarranno intatti."));
        dialog.add_button("Annulla",gtk::ResponseType::Cancel);
        dialog.add_button("Rimuovi",gtk::ResponseType::Accept);
        if let Some(button)=dialog.widget_for_response(gtk::ResponseType::Accept){report_control("confirm",&button);}
        let weak=Rc::downgrade(self);
        dialog.connect_response(move |dialog,response|{
            dialog.close();
            if response==gtk::ResponseType::Accept{if let Some(state)=weak.upgrade(){state.remove(id);}}
        });
        dialog.present();
    }
    fn open_selected(self:&Rc<Self>,folder:bool){
        let (Some(id),Some(item))=(self.selected_id(),self.selected_hit())else{return;};
        let generation=self.generation.get();let weak=Rc::downgrade(self);
        self.status.set_text("Verifica del risultato selezionato…");
        request(move |response|Request::Validate(id,item,response),move |result|if let Some(state)=weak.upgrade(){
            if state.closed.get()||state.generation.get()!=generation||state.selected_id()!=Some(id)||!state.list.is_mapped(){return;}
            let path=match result{Ok(path)=>path,Err(error)=>{state.status.set_text(&error);return;}};
            if folder{
                let Some(parent)=path.parent()else{return;};
                if let Some(app)=state.list.root().and_then(|r|r.downcast::<gtk::ApplicationWindow>().ok())
                    .and_then(|window|window.application()).and_then(|app|app.downcast::<gtk::Application>().ok()){
                    super::create_files_window(&app,Some(parent.to_string_lossy().into_owned()));
                    state.status.set_text("Cartella locale aperta.");
                }
            }else if super::zip_tab::is_zip(&path){(state.open_location)(super::zip_tab::uri(&path));}
            else {
                // Resolve the explicitly supported suffix to a document/media
                // handler, not an arbitrary executable MIME sniff or shell.
                let (kind,uncertain)=gio::content_type_guess(Some(&path),&[] as &[u8]);
                if uncertain||matches!(kind.as_str(),"application/octet-stream"|"application/x-executable"|
                    "application/x-shellscript"|"application/x-desktop"|"application/x-msdownload"|"application/x-sharedlib"){
                    state.status.set_text("Tipo del file non verificabile: apri la cartella originale.");return;
                }
                let Some(app)=gio::AppInfo::default_for_type(&kind,false)else{
                    state.status.set_text("Nessuna applicazione predefinita per questo tipo di file.");return;
                };
                match app.launch(&[gio::File::for_path(&path)],None::<&gio::AppLaunchContext>){
                    Ok(())=>{
                        super::recent_tab::record(&path);state.status.set_text("File aperto con l’app predefinita.");
                        if std::env::var_os("MELANIA_SMOKE_FILES_COLLECTIONS").is_some(){eprintln!("MELANIA_COLLECTION_FILE_OPENED");}
                    }
                    Err(error)=>state.status.set_text(&format!("Impossibile aprire il file: {error}")),
                }
            }
        });
    }
}

pub fn create(open_location:Rc<dyn Fn(String)>)->GtkBox{
    let root=GtkBox::new(Orientation::Vertical,0);
    let toolbar=GtkBox::new(Orientation::Horizontal,8);toolbar.add_css_class("files-win11-navigation");
    let icon=super::sidebar_place_icon("folder-saved-search");icon.set_pixel_size(24);toolbar.append(&icon);
    let title=Label::new(Some("Raccolte"));title.add_css_class("files-win11-address");title.set_xalign(0.);title.set_hexpand(true);
    toolbar.append(&title);root.append(&toolbar);
    let commands=GtkBox::new(Orientation::Horizontal,8);commands.add_css_class("files-win11-commandbar");
    let chooser=DropDown::from_strings(&["Scegli una raccolta"]);chooser.set_hexpand(true);
    let new=Button::with_label("Nuova raccolta");let refresh=Button::with_label("Aggiorna");let remove=Button::with_label("Rimuovi raccolta");
    let open=Button::with_label("Apri file");let open_folder=Button::with_label("Apri cartella");
    commands.append(&chooser);for b in [&new,&refresh,&remove,&open,&open_folder]{commands.append(b);}
    root.append(&commands);
    let form=GtkBox::new(Orientation::Vertical,6);form.add_css_class("files-view-selector");form.set_visible(false);
    let name=Entry::builder().placeholder_text("Nome raccolta, ad esempio Progetto").build();name.set_max_length(96);name.set_hexpand(true);
    let name_row=GtkBox::new(Orientation::Horizontal,8);name_row.append(&Label::new(Some("Nome")));name_row.append(&name);form.append(&name_row);
    let types_row=GtkBox::new(Orientation::Horizontal,7);types_row.append(&Label::new(Some("Tipi di file")));
    let mut types=Vec::new();
    for (bit,caption) in [(collections::PDF,"PDF"),(collections::SPREADSHEETS,"Fogli di calcolo"),(collections::DOCUMENTS,"Documenti"),
        (collections::IMAGES,"Immagini"),(collections::AUDIO,"Audio"),(collections::VIDEO,"Video"),(collections::ARCHIVES,"Archivi")]{
        let check=CheckButton::with_label(caption);check.set_active(bit==collections::PDF);types_row.append(&check);
        if bit==collections::SPREADSHEETS{report_control("sheets",&check);}
        types.push((bit,check));
    }
    form.append(&types_row);
    let scope_hint=Label::new(Some("Da una a quattro sottocartelle locali della cartella personale. Nessun collegamento o volume remoto."));
    scope_hint.set_xalign(0.);scope_hint.set_wrap(true);form.append(&scope_hint);
    let mut roots=Vec::new();
    for index in 0..collections::MAX_ROOTS{
        let row=GtkBox::new(Orientation::Horizontal,8);
        let entry=Entry::builder().placeholder_text(format!("Cartella {} – percorso assoluto",index+1)).build();
        entry.set_hexpand(true);entry.set_max_length(2048);row.append(&entry);
        let browse=Button::with_label("Scegli…");row.append(&browse);form.append(&row);
        let target=entry.clone();
        browse.connect_clicked(move |button|{
            let parent=button.root().and_then(|r|r.downcast::<gtk::Window>().ok());
            let dialog=gtk::FileChooserNative::new(Some("Scegli cartella locale"),parent.as_ref(),
                gtk::FileChooserAction::SelectFolder,Some("Scegli"),Some("Annulla"));
            let entry=target.clone();
            dialog.connect_response(move |dialog,response|{
                if response==gtk::ResponseType::Accept{
                    if let Some(path)=dialog.file().and_then(|file|file.path()){entry.set_text(&path.to_string_lossy());}
                }
            });
            dialog.show();
        });
        if index<2{report_control(if index==0{"root0"}else{"root1"},&entry);}
        roots.push(entry);
    }
    let buttons=GtkBox::new(Orientation::Horizontal,8);
    let save=Button::with_label("Salva raccolta");let cancel=Button::with_label("Annulla");
    buttons.append(&save);buttons.append(&cancel);form.append(&buttons);root.append(&form);
    let heading=GtkBox::new(Orientation::Horizontal,9);heading.add_css_class("files-list-header");
    let icon_space=GtkBox::new(Orientation::Horizontal,0);icon_space.set_width_request(28);heading.append(&icon_space);
    let name_heading=Label::new(Some("Nome file"));name_heading.set_hexpand(true);name_heading.set_xalign(0.);
    let parent_heading=Label::new(Some("Cartella originale"));parent_heading.set_width_chars(38);parent_heading.set_xalign(0.);
    heading.append(&name_heading);heading.append(&parent_heading);root.append(&heading);
    let list=ListBox::new();list.set_selection_mode(gtk::SelectionMode::Single);list.set_activate_on_single_click(false);
    list.add_css_class("files-archive-list");
    let scroll=ScrolledWindow::new();scroll.set_vexpand(true);scroll.add_css_class("files-grid");scroll.set_child(Some(&list));root.append(&scroll);
    let status=Label::new(Some("Caricamento delle definizioni…"));status.add_css_class("files-footer");status.set_xalign(0.);root.append(&status);
    for (name,widget) in [("new",new.clone().upcast::<gtk::Widget>()),("chooser",chooser.clone().upcast()),
        ("remove",remove.clone().upcast()),("open",open.clone().upcast()),("folder",open_folder.clone().upcast()),
        ("save",save.clone().upcast()),("name",name.clone().upcast())]{report_control(name,&widget);}
    let state=Rc::new(CollectionsTab{definitions:RefCell::new(Vec::new()),chooser:chooser.clone(),chooser_guard:Cell::new(false),
        visible:RefCell::new(Vec::new()),list:list.clone(),status,open:open.clone(),open_folder:open_folder.clone(),refresh:refresh.clone(),
        remove:remove.clone(),new:new.clone(),save:save.clone(),form:form.clone(),name,roots,types,generation:Cell::new(0),
        closed:Cell::new(false),mutation:Cell::new(false),cancel:RefCell::new(None),open_location});
    state.controls();
    let closing=state.clone();root.connect_unrealize(move |_|{closing.closed.set(true);closing.cancel_scan();});
    let hiding=Rc::downgrade(&state);root.connect_unmap(move |_|if let Some(state)=hiding.upgrade(){state.cancel_scan();});
    let weak=Rc::downgrade(&state);root.connect_map(move |_|if let Some(state)=weak.upgrade(){state.load();});
    let weak=Rc::downgrade(&state);chooser.connect_selected_notify(move |_|if let Some(state)=weak.upgrade(){
        if !state.chooser_guard.get(){state.scan_selected();}
    });
    let weak=Rc::downgrade(&state);new.connect_clicked(move |_|if let Some(state)=weak.upgrade(){
        state.form.set_visible(true);state.name.grab_focus();
    });
    let form_cancel=form.clone();cancel.connect_clicked(move |_|form_cancel.set_visible(false));
    let weak=Rc::downgrade(&state);save.connect_clicked(move |_|if let Some(state)=weak.upgrade(){state.create();});
    let weak=Rc::downgrade(&state);refresh.connect_clicked(move |_|if let Some(state)=weak.upgrade(){state.scan_selected();});
    let weak=Rc::downgrade(&state);remove.connect_clicked(move |button|if let Some(state)=weak.upgrade(){state.confirm_remove(button);});
    let weak=Rc::downgrade(&state);list.connect_row_selected(move |_,_|if let Some(state)=weak.upgrade(){state.controls();});
    let weak=Rc::downgrade(&state);list.connect_row_activated(move |_,_|if let Some(state)=weak.upgrade(){state.open_selected(false);});
    let weak=Rc::downgrade(&state);open.connect_clicked(move |_|if let Some(state)=weak.upgrade(){state.open_selected(false);});
    let weak=Rc::downgrade(&state);open_folder.connect_clicked(move |_|if let Some(state)=weak.upgrade(){state.open_selected(true);});
    root
}
