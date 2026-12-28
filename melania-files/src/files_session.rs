//! Last-window locations are independent from folder views and closed-tab undo.
//! Only enabled explicitly; restore never launches remote URI/mount operations.
use gtk::{glib,prelude::*};
use melania_files_core::tab_session::{self,Session,MAX_TABS};
use std::{cell::{Cell,RefCell},path::PathBuf,rc::{Rc,Weak},sync::mpsc,time::{Duration,Instant}};

/// Real widget coordinates for the isolated UI proof. No activation route.
pub fn report_control(name:&'static str,widget:&impl IsA<gtk::Widget>){
    if std::env::var_os("MELANIA_SMOKE_FILES_SESSION").is_none(){return;}
    let widget=widget.clone().upcast::<gtk::Widget>();
    let weak=widget.downgrade();
    let report=move ||{if let Some(widget)=weak.upgrade(){
        if widget.is_mapped(){if let Some(window)=widget.root().and_then(|r|r.downcast::<gtk::Window>().ok()){
            if let Some(rect)=widget.compute_bounds(&window){
                eprintln!("MELANIA_FILES_SESSION_CONTROL {name} {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
            }
        }}
    }};
    let callback=Rc::new(report);
    let queued=callback.clone();
    widget.connect_map(move |_|{let task=queued.clone();glib::timeout_add_local_once(Duration::from_millis(180),move ||task());});
    if widget.is_mapped(){glib::timeout_add_local_once(Duration::from_millis(180),move ||callback());}
}

pub fn report_close_button(header:&gtk::HeaderBar){
    if std::env::var_os("MELANIA_SMOKE_FILES_SESSION").is_none(){return;}
    fn locate(widget:&gtk::Widget)->Option<gtk::Widget>{
        if widget.has_css_class("win7-close"){return Some(widget.clone());}
        let mut child=widget.first_child();
        while let Some(current)=child{if let Some(found)=locate(&current){return Some(found);}child=current.next_sibling();}
        None
    }
    if let Some(button)=locate(header.upcast_ref()){report_control("close",&button);}
}

enum Write { Preference(bool,mpsc::SyncSender<std::io::Result<()>>), Close(Vec<(usize,PathBuf)>,usize), Flush(mpsc::SyncSender<()>) }
pub struct Controller {
    snapshot:RefCell<Option<Session>>,
    enabled:Cell<bool>, skip_save:Cell<bool>, claimed:Cell<bool>,
    revision:Cell<u64>,
    checks:RefCell<Vec<glib::WeakRef<gtk::CheckButton>>>,
    writer:Option<mpsc::Sender<Write>>,
}
thread_local!{static SERVICE:RefCell<Option<Rc<Controller>>>=const{RefCell::new(None)};}
impl Controller{
    fn new()->Self{
        let path=tab_session::state_path();
        let initial=path.as_deref().map(tab_session::load).unwrap_or_default();
        let enabled=initial.enabled;
        let writer=path.map(|path|{
            let (tx,rx)=mpsc::channel::<Write>();
            std::thread::spawn(move ||while let Ok(message)=rx.recv(){
                let (snapshot,reply)=match message{
                    Write::Preference(enabled,reply)=>(Session{enabled,..Default::default()},Some(reply)),
                    Write::Close(paths,active)=>(tab_session::collect(paths,active),None),
                    Write::Flush(ack)=>{let _=ack.send(());continue;},
                };
                let result=tab_session::save(&path,&snapshot);
                if result.is_err(){eprintln!("Melania Files: salvataggio sessione schede non riuscito.");}
                if let Some(reply)=reply{let _=reply.send(result);}
            });
            tx
        });
        Self{snapshot:RefCell::new(Some(initial)),enabled:Cell::new(enabled),skip_save:Cell::new(false),
            claimed:Cell::new(false),revision:Cell::new(0),checks:RefCell::new(Vec::new()),writer}
    }
    pub fn shared()->Rc<Self>{
        SERVICE.with(|slot|slot.borrow_mut().get_or_insert_with(||Rc::new(Self::new())).clone())
    }
    fn send(&self,message:Write){if let Some(writer)=&self.writer{let _=writer.send(message);}}
    fn preference(&self,value:bool)->mpsc::Receiver<std::io::Result<()>>{
        let (reply,receiver)=mpsc::sync_channel(1);
        self.send(Write::Preference(value,reply));
        receiver
    }
    pub fn set_enabled(&self,value:bool)->Option<mpsc::Receiver<std::io::Result<()>>>{
        if self.enabled.replace(value)==value{return None;}
        self.skip_save.set(false);
        self.snapshot.borrow_mut().take();
        self.revision.set(self.revision.get().wrapping_add(1));
        let receiver=self.preference(value);
        // Update other open windows/tabs. The no-op setter above prevents recursion.
        let mut checks=self.checks.borrow_mut();
        checks.retain(|weak|if let Some(check)=weak.upgrade(){check.set_active(value);true}else{false});
        Some(receiver)
    }
    fn forget(&self)->mpsc::Receiver<std::io::Result<()>>{
        self.skip_save.set(true);self.snapshot.borrow_mut().take();
        self.revision.set(self.revision.get().wrapping_add(1));
        self.preference(self.enabled.get())
    }
    fn show_outcome(self:&Rc<Self>,status:&gtk::Label,receiver:mpsc::Receiver<std::io::Result<()>>,success:&'static str,error:&'static str){
        status.set_text("Salvataggio preferenza…");
        let weak=Rc::downgrade(self);let hint=status.downgrade();let revision=self.revision.get();
        glib::timeout_add_local(Duration::from_millis(40),move ||{
            let (Some(state),Some(hint))=(weak.upgrade(),hint.upgrade()) else{return glib::ControlFlow::Break;};
            if state.revision.get()!=revision{return glib::ControlFlow::Break;}
            match receiver.try_recv(){
                Ok(Ok(()))=>{hint.set_text(success);glib::ControlFlow::Break},
                Ok(Err(_))|Err(mpsc::TryRecvError::Disconnected)=>{hint.set_text(error);glib::ControlFlow::Break},
                Err(mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            }
        });
    }
    /// The first process window consumes the saved snapshot at most once.
    /// Explicit path, URI and detached windows must never restore old tabs.
    pub fn claim(&self,normal:bool)->Option<Session>{
        if self.claimed.replace(true){return None;}
        self.snapshot.borrow_mut().take().filter(|s|normal&&s.enabled&&!s.tabs.is_empty())
    }
    pub fn validated(self:&Rc<Self>,snapshot:Session,callback:impl FnOnce(Option<Session>)+'static){
        let revision=self.revision.get();
        let (tx,rx)=mpsc::sync_channel(1);
        std::thread::spawn(move ||{let _=tx.send(tab_session::revalidate(&snapshot));});
        let start=Instant::now();
        let weak=Rc::downgrade(self);
        let mut done=Some(callback);
        glib::timeout_add_local(Duration::from_millis(30),move ||{
            let result=match rx.try_recv(){
                Ok(session)=>Some(Some(session)),
                Err(mpsc::TryRecvError::Disconnected)=>Some(None),
                Err(mpsc::TryRecvError::Empty) if start.elapsed()>=Duration::from_secs(2)=>Some(None),
                Err(mpsc::TryRecvError::Empty)=>None,
            };
            let Some(result)=result else{return glib::ControlFlow::Continue;};
            let still_allowed=weak.upgrade().is_some_and(|s|s.enabled.get()&&s.revision.get()==revision);
            if let Some(callback)=done.take(){callback(result.filter(|_|still_allowed));}
            glib::ControlFlow::Break
        });
    }
    pub fn closed(&self,notebook:&gtk::Notebook,headers:&[(gtk::Box,gtk::Box,gtk::Label)]){
        if !self.enabled.get()||self.skip_save.get(){return;}
        let active=notebook.current_page().unwrap_or(0) as usize;
        let mut paths=headers.iter().filter_map(|(page,_,title)|{
            let index=notebook.page_num(page)? as usize;
            let path=title.tooltip_text()?;
            if path.contains("://"){return None;}
            Some((index,PathBuf::from(path.as_str())))
        }).collect::<Vec<_>>();
        paths.sort_by_key(|(index,_)|*index);
        paths.truncate(MAX_TABS*4);
        // Closing the transient loading page before startup finishes is not
        // another real window session. A window of only remote pages clears
        // old locations instead of accidentally restoring an earlier window.
        if !headers.is_empty(){self.send(Write::Close(paths,active));}
    }
    pub fn append_controls(self:&Rc<Self>,parent:&gtk::Box){
        let enabled=gtk::CheckButton::with_label("Ripristina schede all’avvio");
        enabled.set_active(self.enabled.get());
        enabled.set_tooltip_text(Some("Ricorda al massimo otto cartelle locali dell’ultima finestra chiusa"));
        self.checks.borrow_mut().push(enabled.downgrade());
        parent.append(&enabled);
        report_control("enable",&enabled);
        let status=gtk::Label::new(None);
        status.set_wrap(true);status.set_max_width_chars(32);status.set_xalign(0.0);
        let state:Weak<Self>=Rc::downgrade(self);let hint=status.clone();
        enabled.connect_toggled(move |check|if let Some(state)=state.upgrade(){
            let active=check.is_active();
            if let Some(receiver)=state.set_enabled(active){
                state.show_outcome(&hint,receiver,
                    if active{"Ripristino attivo alla prossima apertura."}else{"Ripristino disattivato; schede dimenticate."},
                    if active{"Il ripristino non è stato salvato."}else{"Non è stato possibile cancellare la sessione salvata."});
            }
        });
        let clear=gtk::Button::with_label("Dimentica ultima sessione");
        clear.set_tooltip_text(Some("La prossima apertura partirà dalla cartella personale; le preferenze delle cartelle restano"));
        parent.append(&clear);
        report_control("clear",&clear);
        let hint=status.clone();let state=Rc::downgrade(self);
        clear.connect_clicked(move |_|if let Some(state)=state.upgrade(){
            let receiver=state.forget();
            state.show_outcome(&hint,receiver,"Sessione dimenticata; la prossima apertura partirà da Home.",
                "Non è stato possibile cancellare la sessione salvata.");
        });
        parent.append(&status);
    }
    pub fn flush(){
        SERVICE.with(|service|if let Some(state)=service.borrow().as_ref(){
            let (tx,rx)=mpsc::sync_channel(1);state.send(Write::Flush(tx));
            let _=rx.recv_timeout(Duration::from_secs(2));
        });
    }
}
