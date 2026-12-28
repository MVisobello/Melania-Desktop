//! Start file results: a single coalescing worker, optional local index and
//! no change to the catalog or menu columns when the feature is inactive.
use gtk::{gio,glib,prelude::*,ApplicationWindow,Box as GtkBox,Button,Label,Orientation};
use std::{cell::{Cell,RefCell},rc::{Rc,Weak},
    sync::{Arc,Condvar,Mutex},time::{Duration,Instant}};
use crate::file_index::{self,Hit,Index,OpenAction,Policy};

const MAX_QUERY:usize=128;
const CACHE_TTL:Duration=Duration::from_secs(120);
#[derive(Clone,Debug)]
struct Request{sequence:u64,policy:Policy,query:String}
enum ResultKind{
    Empty,
    Ready{hits:Vec<Hit>,indexed:usize,roots:usize,limited:bool},
    Unavailable(String),
}
struct Response{sequence:u64,result:ResultKind}
struct Shared{request:Request,response:Option<Response>,shutdown:bool}
struct Worker{shared:Arc<(Mutex<Shared>,Condvar)>}
impl Worker{
    fn new(policy:Policy)->Self{
        let shared=Arc::new((Mutex::new(Shared{request:Request{sequence:0,policy,query:String::new()},response:None,shutdown:false}),Condvar::new()));
        let background=shared.clone();
        std::thread::spawn(move ||worker_loop(background));
        Self{shared}
    }
    fn request(&self,policy:Policy,query:String)->u64{
        let (lock,wake)=&*self.shared;let mut state=lock.lock().expect("file index lock");
        let sequence=state.request.sequence.wrapping_add(1);
        state.request=Request{sequence,policy,query};state.response=None;wake.notify_one();sequence
    }
    fn take(&self)->Option<Response>{self.shared.0.lock().expect("file index lock").response.take()}
}
impl Drop for Worker{
    fn drop(&mut self){
        let (lock,wake)=&*self.shared;
        if let Ok(mut state)=lock.lock(){state.shutdown=true;state.response=None;wake.notify_one();}
    }
}
fn active(request:&Request)->bool{request.policy.active()&&request.query.trim().chars().count()>=2}
fn report(line:&str){
    if std::env::var_os("MELANIA_SMOKE_START_FILE_INDEX").is_some(){
        use std::io::Write;
        let _=std::io::stderr().lock().write_all(format!("{line}\n").as_bytes());
    }
}
fn worker_loop(shared:Arc<(Mutex<Shared>,Condvar)>){
    let (lock,wake)=&*shared;
    let mut processed=0u64;let mut cache:Option<(Policy,Instant,Index)>=None;
    loop{
        let request={
            let mut state=lock.lock().expect("file index lock");
            while !state.shutdown&&state.request.sequence==processed{
                state=wake.wait(state).expect("file index lock");
            }
            if state.shutdown{return;}
            state.request.clone()
        };
        // Changing scope, disabling or requesting refresh immediately drops
        // the cached names, including when Start itself is concealed.
        if cache.as_ref().is_some_and(|(policy,_,_)|*policy!=request.policy){cache=None;}
        let result=if !active(&request){ResultKind::Empty}
        else{
            if cache.as_ref().is_none_or(|(policy,built,_)|*policy!=request.policy||built.elapsed()>=CACHE_TTL){
                let policy=request.policy;
                cache=None;
                report("MELANIA_FILE_INDEX_BUILD_BEGIN");
                match file_index::build(policy,||{
                    let state=lock.lock().expect("file index lock");
                    state.shutdown||state.request.policy!=policy||!active(&state.request)
                }){
                    Ok(index)=>{report(&format!("MELANIA_FILE_INDEX_BUILD_READY count={} roots={} limited={}",index.len(),index.roots,index.limited));cache=Some((policy,Instant::now(),index));},
                    Err(error)=>{
                        let mut state=lock.lock().expect("file index lock");if state.shutdown{return;}
                        if state.request.sequence==request.sequence{
                            state.response=Some(Response{sequence:request.sequence,result:ResultKind::Unavailable(error.to_string())});
                            processed=request.sequence;
                        }else{processed=request.sequence;}
                        continue;
                    }
                }
            }
            let (_,_,index)=cache.as_ref().expect("built index");
            let latest=lock.lock().expect("file index lock").request.clone();
            // The index is reusable only for the exact policy; query edits
            // coalesce while a build is in flight.
            if latest.policy!=request.policy||!active(&latest){processed=request.sequence;continue;}
            let sequence=latest.sequence;
            let hits=index.matches(&latest.query,||{
                let state=lock.lock().expect("file index lock");state.shutdown||state.request.sequence!=sequence
            });
            let mut state=lock.lock().expect("file index lock");if state.shutdown{return;}
            processed=sequence;
            if state.request.sequence==sequence{
                let result=match hits{
                    Ok(hits)=>ResultKind::Ready{hits,indexed:index.len(),roots:index.roots,limited:index.limited},
                    Err(error)=>ResultKind::Unavailable(error.to_string()),
                };
                state.response=Some(Response{sequence,result});
            }
            continue;
        };
        let mut state=lock.lock().expect("file index lock");if state.shutdown{return;}
        processed=request.sequence;
        if state.request.sequence==request.sequence{state.response=Some(Response{sequence:request.sequence,result});}
    }
}

struct Inner{
    owner:glib::WeakRef<ApplicationWindow>,
    section:GtkBox,rows:GtkBox,hint:Label,empty:Label,
    first:RefCell<Option<Button>>,
    policy:Cell<Policy>,query:RefCell<String>,apps:Cell<bool>,
    sequence:Cell<u64>,polling:Cell<bool>,activating:Cell<bool>,
    worker:Worker,
}
thread_local!{static ACTIVE:RefCell<Option<Weak<Inner>>>=const{RefCell::new(None)};}
#[derive(Clone)]
pub struct FileResults(Rc<Inner>);
impl FileResults{
    pub fn new(owner:&ApplicationWindow,container:&GtkBox,empty:&Label,prefs:&melania_config::Preferences)->Self{
        let section=GtkBox::new(Orientation::Vertical,3);
        section.append(&super::label("File e cartelle","melania-launcher-category-heading"));
        let hint=super::label("","melania-launcher-hint");hint.set_wrap(true);section.append(&hint);
        let rows=GtkBox::new(Orientation::Vertical,2);section.append(&rows);
        section.set_visible(false);container.append(&section);
        let policy=Policy::from_preferences(prefs);
        let inner=Rc::new(Inner{owner:owner.downgrade(),section,rows,hint,empty:empty.clone(),
            first:RefCell::new(None),policy:Cell::new(policy),query:RefCell::new(String::new()),
            apps:Cell::new(false),ready:Cell::new(false),sequence:Cell::new(0),polling:Cell::new(false),
            activating:Cell::new(false),worker:Worker::new(policy)});
        ACTIVE.with(|active|*active.borrow_mut()=Some(Rc::downgrade(&inner)));
        Self(inner)
    }
    fn eligible(&self)->bool{self.0.policy.get().active()&&self.0.query.borrow().trim().chars().count()>=2}
    fn remove_results(&self){
        self.0.first.borrow_mut().take();
        while let Some(child)=self.0.rows.first_child(){self.0.rows.remove(&child);}
    }
    pub fn update(&self,term:&str,has_apps:bool){
        self.0.apps.set(has_apps);
        let term=term.chars().take(MAX_QUERY).collect::<String>();
        let changed=*self.0.query.borrow()!=term;
        *self.0.query.borrow_mut()=term;
        if changed{self.request();}
        self.visibility();
    }
    fn visibility(&self){
        let eligible=self.eligible();self.0.section.set_visible(eligible);
        // File hits/status and no-result hint must never contradict one another.
        self.0.empty.set_visible(!eligible&&!self.0.apps.get());
    }
    fn request(&self){
        self.remove_results();
        let sequence=self.0.worker.request(self.0.policy.get(),self.0.query.borrow().clone());self.0.sequence.set(sequence);
        if self.eligible(){self.0.hint.set_text("Ricerca nell’indice locale…");report(&format!("MELANIA_FILE_INDEX_REQUEST sequence={sequence}"));}
        self.visibility();
        if self.0.polling.replace(true){return;}
        let weak=Rc::downgrade(&self.0);
        glib::timeout_add_local(Duration::from_millis(70),move ||{
            let Some(inner)=weak.upgrade()else{return glib::ControlFlow::Break;};
            let view=FileResults(inner);
            if let Some(response)=view.0.worker.take(){
                if response.sequence==view.0.sequence.get(){
                    view.render(response.result);view.0.polling.set(false);return glib::ControlFlow::Break;
                }
            }
            glib::ControlFlow::Continue
        });
    }
    fn render(&self,result:ResultKind){
        self.remove_results();
        if !self.eligible(){self.visibility();return;}
        match result{
            ResultKind::Empty=>self.0.hint.set_text("Digita almeno due caratteri."),
            ResultKind::Unavailable(message)=>self.0.hint.set_text(&format!("Ricerca file non disponibile: {message}")),
            ResultKind::Ready{hits,indexed,roots,limited}=>{
                let text=if roots==0{"Nessuna cartella locale autorizzata disponibile.".into()}
                    else if hits.is_empty(){
                        format!("Nessun file trovato · {indexed} nomi indicizzati{}",if limited{" (limite raggiunto)"}else{""})
                    }else{format!("{} risultati · indice locale{}",hits.len(),if limited{" parziale"}else{""})};
                self.0.hint.set_text(&text);
                report(&format!("MELANIA_FILE_INDEX_RESULTS sequence={} count={} roots={} limited={limited}",self.0.sequence.get(),hits.len(),roots));
                for hit in hits{
                    let caption=format!("{} · {}",if hit.folder{"Cartella"}else{"File"},hit.name);
                    let button=super::icon_row(&caption,if hit.folder{"folder"}else{"text-x-generic"},"melania-action");
                    // Long names must not widen the approved two-column menu.
                    if let Some(row)=button.child().and_then(|row|row.downcast::<GtkBox>().ok()){
                        if let Some(label)=row.last_child().and_then(|child|child.downcast::<Label>().ok()){
                            label.set_ellipsize(gtk::pango::EllipsizeMode::End);label.set_max_width_chars(23);
                        }
                    }
                    button.set_tooltip_text(Some(&hit.path.display().to_string()));
                    let weak=Rc::downgrade(&self.0);let path=hit.path.clone();let sequence=self.0.sequence.get();
                    button.connect_clicked(move |_|if let Some(inner)=weak.upgrade(){
                        FileResults(inner).activate(path.clone(),sequence);
                    });
                    if self.0.first.borrow().is_none(){*self.0.first.borrow_mut()=Some(button.clone());}
                    self.0.rows.append(&button);
                }
            }
        }
        self.visibility();
    }
    pub fn first(&self)->Option<Button>{if self.eligible(){self.0.first.borrow().clone()}else{None}}
    fn activate(&self,path:std::path::PathBuf,sequence:u64){
        if !self.eligible()||sequence!=self.0.sequence.get()||self.0.activating.replace(true){return;}
        let policy=self.0.policy.get();
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move ||{let _=tx.send(file_index::validate_activation(policy,&path));});
        let weak=Rc::downgrade(&self.0);
        glib::timeout_add_local(Duration::from_millis(50),move ||{
            let Some(inner)=weak.upgrade()else{return glib::ControlFlow::Break;};
            let view=FileResults(inner);
            if sequence!=view.0.sequence.get()||view.0.policy.get()!=policy||!view.eligible(){
                view.0.activating.set(false);return glib::ControlFlow::Break;
            }
            match rx.try_recv(){
                Ok(Ok(action))=>{
                    view.0.activating.set(false);
                    let launched=match action{
                        OpenAction::Directory(path)=>super::app_command("melania-files").and_then(|mut cmd|cmd.arg(path).spawn()).map(|_|()).map_err(|e|e.to_string()),
                        OpenAction::File(path)=>gio::AppInfo::launch_default_for_uri(&gio::File::for_path(path).uri(),None::<&gio::AppLaunchContext>).map_err(|e|e.to_string()),
                    };
                    match launched{
                        Ok(())=>{report("MELANIA_FILE_INDEX_OPENED");if let Some(owner)=view.0.owner.upgrade(){super::hide_start_surface(&owner);}},
                        Err(error)=>view.0.hint.set_text(&format!("Impossibile aprire: {error}")),
                    }
                    glib::ControlFlow::Break
                },
                Ok(Err(error))=>{view.0.activating.set(false);view.0.hint.set_text(&error.to_string());glib::ControlFlow::Break},
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{view.0.activating.set(false);view.0.hint.set_text("Verifica del risultato interrotta.");glib::ControlFlow::Break},
                Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            }
        });
    }
}
/// Called by the existing live preference watcher, including while Start
/// is closed. This clears results immediately and cancels an obsolete scan.
pub fn configure(prefs:&melania_config::Preferences){
    ACTIVE.with(|active|if let Some(inner)=active.borrow().as_ref().and_then(Weak::upgrade){
        let view=FileResults(inner);let policy=Policy::from_preferences(prefs);
        if view.0.policy.replace(policy)!=policy{view.request();}
    });
}
