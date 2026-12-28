//! Local file history, not a crawler. One serialized background worker owns
//! the private state file; GTK receives only bounded requested snapshots.
use gtk::{gio,glib,Box as GtkBox, Button, CheckButton, Image, Label, ListBox, Orientation,ScrolledWindow};
use gtk::prelude::*;
use melania_files_core::recent_files::{self,History,RecentFile};
use std::{cell::{Cell,RefCell},path::{Path,PathBuf},rc::Rc,sync::{OnceLock,mpsc},time::Duration};

pub const URI:&str="melania-recent:///";
type Response=mpsc::SyncSender<Result<Vec<RecentFile>,String>>;
enum Request{Record(PathBuf),List(Response),Clear(Response),Forget(PathBuf,Response),Flush(mpsc::SyncSender<()>)}
static WORKER:OnceLock<mpsc::SyncSender<Request>>=OnceLock::new();
fn service()->&'static mpsc::SyncSender<Request>{
    WORKER.get_or_init(||{
        let (tx,rx)=mpsc::sync_channel(64);
        std::thread::spawn(move ||{
            let path=recent_files::state_path();
            let mut history=path.as_deref().map(History::load).unwrap_or_default();
            let save=|history:&History|path.as_deref().ok_or("Percorso di stato non disponibile".to_string())
                .and_then(|path|history.save(path).map_err(|error|error.to_string()));
            while let Ok(request)=rx.recv(){
                match request{
                    Request::Record(file)=>{
                        if melania_config::load().unwrap_or_default().files_track_recent&&history.record(file){
                            if save(&history).is_err(){eprintln!("Melania Files: cronologia non salvata.");}
                        }
                    }
                    Request::List(response)=>{
                        let before=history.entries().len();history.prune();
                        if history.entries().len()!=before{let _=save(&history);}
                        let _=response.send(Ok(history.entries().iter().cloned().collect()));
                    }
                    Request::Clear(response)=>{
                        history.clear();let _=response.send(save(&history).map(|_|Vec::new()));
                    }
                    Request::Forget(file,response)=>{
                        history.forget(&file);
                        let _=response.send(save(&history).map(|_|history.entries().iter().cloned().collect()));
                    }
                    Request::Flush(response)=>{let _=response.send(());}
                }
            }
        });
        tx
    })
}
pub fn record(path:&Path){
    // GIO default-app launch succeeded; validation and persistence off GTK.
    if service().try_send(Request::Record(path.to_path_buf())).is_err(){eprintln!("Melania Files: cronologia temporaneamente occupata.");}
}
pub fn flush(){
    if let Some(worker)=WORKER.get(){
        let (tx,rx)=mpsc::sync_channel(1);
        if worker.try_send(Request::Flush(tx)).is_ok(){let _=rx.recv_timeout(Duration::from_secs(1));}
    }
}
enum Action{List,Clear,Forget(PathBuf)}
fn request(action:Action,done:impl FnOnce(Result<Vec<RecentFile>,String>)+'static){
    let (tx,rx)=mpsc::sync_channel(1);
    let command=match action{Action::List=>Request::List(tx),Action::Clear=>Request::Clear(tx),Action::Forget(path)=>Request::Forget(path,tx)};
    if service().try_send(command).is_err(){done(Err("Cronologia temporaneamente occupata.".into()));return;}
    let mut done=Some(done);
    glib::timeout_add_local(Duration::from_millis(45),move ||match rx.try_recv(){
        Ok(result)=>{if let Some(done)=done.take(){done(result);}glib::ControlFlow::Break}
        Err(mpsc::TryRecvError::Disconnected)=>{if let Some(done)=done.take(){done(Err("Cronologia non disponibile.".into()));}glib::ControlFlow::Break}
        Err(mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
    });
}
struct RecentTab{
    visible:RefCell<Vec<RecentFile>>,list:ListBox,status:Label,open:Button,forget:Button,clear:Button,
    generation:Cell<u64>,closed:Cell<bool>,open_location:Rc<dyn Fn(String)>,
}
impl RecentTab{
    fn selected(&self)->Option<RecentFile>{
        let row=self.list.selected_row()?;self.visible.borrow().get(row.index() as usize).cloned()
    }
    fn render(&self,items:Vec<RecentFile>){
        while let Some(row)=self.list.first_child(){self.list.remove(&row);}
        for item in &items{
            let entry=GtkBox::new(Orientation::Horizontal,9);entry.add_css_class("files-list-row-content");
            let icon=Image::from_icon_name(super::entry_icon(&item.path,false));icon.set_pixel_size(28);entry.append(&icon);
            let name=Label::new(Some(&item.path.file_name().unwrap_or_default().to_string_lossy()));
            name.set_hexpand(true);name.set_xalign(0.);name.set_ellipsize(gtk::pango::EllipsizeMode::End);entry.append(&name);
            let parent=Label::new(Some(&item.path.parent().unwrap_or(&item.path).to_string_lossy()));
            parent.set_width_chars(32);parent.set_ellipsize(gtk::pango::EllipsizeMode::Start);parent.set_xalign(0.);entry.append(&parent);
            let date=glib::DateTime::from_unix_local(item.opened.min(i64::MAX as u64) as i64).ok()
                .and_then(|d|d.format("%d/%m/%Y %H:%M").ok()).map(|date|date.to_string()).unwrap_or_default();
            entry.append(&Label::new(Some(&date)));
            let row=gtk::ListBoxRow::new();row.set_child(Some(&entry));self.list.append(&row);
        }
        let count=items.len();*self.visible.borrow_mut()=items;
        self.open.set_sensitive(false);self.forget.set_sensitive(false);self.clear.set_sensitive(count>0);
        self.status.set_text(&if count==0{"Nessun file recente. Qui compariranno i file aperti da Melania Files.".into()}
            else{format!("{count} file recenti · cronologia locale")});
        if std::env::var_os("MELANIA_SMOKE_FILES_RECENT").is_some(){
            eprintln!("MELANIA_FILES_RECENT_RENDER count={count}");
            let weak=self.list.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                if let Some(list)=weak.upgrade(){
                    if let (Some(row),Some(window))=(list.row_at_index(0),list.root().and_then(|r|r.downcast::<gtk::Window>().ok())){
                        if let Some(rect)=row.compute_bounds(&window){
                            eprintln!("MELANIA_RECENT_CONTROL row0 {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                        }
                    }
                }
            });
        }
    }
    fn reload(self:&Rc<Self>,action:Action){
        let generation=self.generation.get().wrapping_add(1);self.generation.set(generation);
        let weak=Rc::downgrade(self);
        request(action,move |result|if let Some(state)=weak.upgrade(){
            if state.closed.get()||state.generation.get()!=generation{return;}
            match result{Ok(items)=>state.render(items),Err(error)=>state.status.set_text(&error)}
        });
    }
    fn open_selected(self:&Rc<Self>){
        let Some(item)=self.selected()else{return;};
        if super::zip_tab::is_zip(&item.path){(self.open_location)(super::zip_tab::uri(&item.path));}
        else{
            let uri=gio::File::for_path(&item.path).uri();
            match gio::AppInfo::launch_default_for_uri(&uri,None::<&gio::AppLaunchContext>){
                Ok(())=>{record(&item.path);self.reload(Action::List);}
                Err(error)=>self.status.set_text(&format!("Impossibile aprire: {error}")),
            }
        }
    }
}
pub fn create(open_location:Rc<dyn Fn(String)>)->GtkBox{
    let root=GtkBox::new(Orientation::Vertical,0);
    let toolbar=GtkBox::new(Orientation::Horizontal,8);toolbar.add_css_class("files-win11-navigation");
    let icon=Image::from_icon_name("document-open-recent");icon.set_pixel_size(24);toolbar.append(&icon);
    let title=Label::new(Some("File recenti"));title.set_xalign(0.);title.set_hexpand(true);
    title.add_css_class("files-win11-address");toolbar.append(&title);root.append(&toolbar);
    let commands=GtkBox::new(Orientation::Horizontal,8);commands.add_css_class("files-win11-commandbar");
    let open=Button::with_label("Apri");let forget=Button::with_label("Rimuovi dalla cronologia");
    let clear=Button::with_label("Svuota cronologia");let toggle=CheckButton::with_label("Memorizza file aperti");
    toggle.set_active(melania_config::load().unwrap_or_default().files_track_recent);
    for button in [&open,&forget,&clear]{button.set_sensitive(false);commands.append(button);}
    commands.append(&toggle);root.append(&commands);
    let list=ListBox::new();list.set_selection_mode(gtk::SelectionMode::Single);list.set_activate_on_single_click(false);
    list.add_css_class("files-archive-list");
    let scroll=ScrolledWindow::new();scroll.set_vexpand(true);scroll.add_css_class("files-grid");scroll.set_child(Some(&list));root.append(&scroll);
    let status=Label::new(Some("Caricamento cronologia…"));status.add_css_class("files-footer");status.set_xalign(0.);root.append(&status);
    let state=Rc::new(RecentTab{visible:RefCell::new(Vec::new()),list:list.clone(),status,open:open.clone(),forget:forget.clone(),
        clear:clear.clone(),generation:Cell::new(0),closed:Cell::new(false),open_location});
    let closing=state.clone();root.connect_unrealize(move |_|closing.closed.set(true));
    let weak=Rc::downgrade(&state);list.connect_row_selected(move |_,row|if let Some(state)=weak.upgrade(){
        state.open.set_sensitive(row.is_some());state.forget.set_sensitive(row.is_some());
    });
    let weak=Rc::downgrade(&state);list.connect_row_activated(move |_,_|if let Some(state)=weak.upgrade(){state.open_selected();});
    let weak=Rc::downgrade(&state);open.connect_clicked(move |_|if let Some(state)=weak.upgrade(){state.open_selected();});
    let weak=Rc::downgrade(&state);forget.connect_clicked(move |_|if let Some(state)=weak.upgrade(){
        if let Some(item)=state.selected(){state.reload(Action::Forget(item.path));}
    });
    let weak=Rc::downgrade(&state);clear.connect_clicked(move |button|if let Some(state)=weak.upgrade(){
        let parent=button.root().and_then(|r|r.downcast::<gtk::Window>().ok());
        super::gio_mount::confirm_mount_action(parent.as_ref(),"Svuotare i file recenti?",
            "Verrà rimossa soltanto la cronologia locale. Nessun file verrà eliminato.","Svuota",move ||state.reload(Action::Clear));
    });
    let weak=Rc::downgrade(&state);toggle.connect_toggled(move |check|if let Some(state)=weak.upgrade(){
        let enabled=check.is_active();
        let result=melania_config::load().and_then(|mut prefs|{prefs.files_track_recent=enabled;melania_config::save(&prefs)});
        match result{Ok(())=>state.status.set_text(if enabled{"Memorizzazione attiva."}else{"Memorizzazione disattivata."}),
            Err(error)=>state.status.set_text(&format!("Preferenza non salvata: {error}"))}
    });
    let weak=Rc::downgrade(&state);root.connect_map(move |_|if let Some(state)=weak.upgrade(){state.reload(Action::List);});
    if std::env::var_os("MELANIA_SMOKE_FILES_RECENT").is_some(){
        let controls=vec![("toggle",toggle.clone().upcast::<gtk::Widget>()),("forget",forget.clone().upcast()),
                          ("clear",clear.clone().upcast())];
        root.connect_map(move |root|{
            let weak=root.downgrade();let controls=controls.clone();
            glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                if let Some(window)=weak.upgrade().and_then(|root|root.root()).and_then(|r|r.downcast::<gtk::Window>().ok()){
                    for (name,widget) in controls{
                        if let Some(rect)=widget.compute_bounds(&window){
                            eprintln!("MELANIA_RECENT_CONTROL {name} {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                        }
                    }
                }
            });
        });
    }
    state.reload(Action::List);root
}
