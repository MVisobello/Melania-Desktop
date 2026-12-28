//! A per-window temporary collection of local file references. Collecting and
//! removing references never modifies the filesystem. Only explicit confirmed
//! Copy/Move actions start the existing no-replace transfer primitives.
use gtk::{gdk,glib,prelude::*,Align,Box as GtkBox,Button,Entry,Image,Label,Orientation,ScrolledWindow};
use melania_transfer as transfer;
use std::{cell::{Cell,RefCell},fs,path::PathBuf,rc::{Rc,Weak},sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};

const MAX_ITEMS:usize=128;
#[derive(Clone,Debug,PartialEq,Eq)]
struct Item {path:PathBuf,folder:bool,identity:transfer::SourceIdentity}
fn collect(path:PathBuf)->Option<Item>{
    if !path.is_absolute(){return None;}
    let metadata=fs::symlink_metadata(&path).ok()?;
    // The drawer is deliberately local-only. Do not collect symlinks,
    // sockets, special devices or virtual URI references.
    if metadata.file_type().is_symlink()||!(metadata.is_file()||metadata.is_dir()){return None;}
    let identity=transfer::source_identity(&path).ok()?;
    Some(Item{path,folder:metadata.is_dir(),identity})
}
fn valid(item:&Item)->bool{
    collect(item.path.clone()).is_some_and(|current|current==*item)
}
#[derive(Default)]
pub struct Shared {
    items:RefCell<Vec<Item>>,
    open:Cell<bool>,
    busy:Cell<bool>,
    views:RefCell<Vec<Weak<Inner>>>,
}
impl Shared {
    fn sync(&self){
        let views:Vec<_>=self.views.borrow().iter().filter_map(Weak::upgrade).collect();
        self.views.borrow_mut().retain(|view|view.strong_count()>0);
        for view in views{Drawer(view).render();}
    }
    fn add(&self,items:Vec<Item>){
        let mut current=self.items.borrow_mut();
        for item in items{
            if let Some(old)=current.iter_mut().find(|old|old.path==item.path){*old=item;}
            else if current.len()<MAX_ITEMS{current.push(item);}
        }
    }
}
struct Inner {
    shared:Rc<Shared>, panel:GtkBox, title:Label, row:GtkBox, toggle:Button,
    copy:Button, move_to:Button, close:Button,
}
fn drawer_glyph()->gtk::DrawingArea {
    let icon=gtk::DrawingArea::new();
    icon.set_content_width(22);icon.set_content_height(22);
    icon.set_hexpand(false);icon.set_vexpand(false);icon.set_halign(Align::Center);icon.set_valign(Align::Center);
    icon.set_draw_func(|widget,cr,w,h|{
        let ink=widget.style_context().color();
        cr.set_source_rgba(ink.red() as f64,ink.green() as f64,ink.blue() as f64,ink.alpha() as f64);
        cr.scale(w as f64/24.,h as f64/24.);
        cr.set_line_width(1.9);cr.set_line_cap(gtk::cairo::LineCap::Round);cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.move_to(4.,6.);cr.line_to(20.,6.);cr.line_to(22.,10.);cr.line_to(22.,19.);
        cr.line_to(2.,19.);cr.line_to(2.,10.);cr.close_path();let _=cr.stroke();
        cr.move_to(2.,10.);cr.line_to(22.,10.);cr.move_to(9.,14.);cr.line_to(15.,14.);let _=cr.stroke();
    });
    icon
}
#[derive(Clone)]
pub struct Drawer(Rc<Inner>);
impl Drawer {
    pub fn new(shared:Rc<Shared>)->Self{
        let panel=GtkBox::new(Orientation::Vertical,7);
        panel.add_css_class("files-drawer");panel.set_visible(false);
        let header=GtkBox::new(Orientation::Horizontal,8);
        let glyph=drawer_glyph();glyph.set_valign(Align::Center);
        header.append(&glyph);
        let text=GtkBox::new(Orientation::Vertical,1);
        text.set_hexpand(true);
        let title=Label::new(Some("Cassetto temporaneo · 0 elementi"));
        title.set_xalign(0.);title.add_css_class("files-drawer-title");text.append(&title);
        let subtitle=Label::new(Some("File raccolti da cartelle diverse"));
        subtitle.set_xalign(0.);subtitle.add_css_class("files-drawer-sub");text.append(&subtitle);
        header.append(&text);
        let copy=Button::with_label("Copia in…");
        let move_to=Button::with_label("Sposta in…");
        let close=Button::with_label("×");close.set_tooltip_text(Some("Chiudi cassetto, conserva i riferimenti"));
        close.add_css_class("files-drawer-close");
        header.append(&copy);header.append(&move_to);header.append(&close);
        panel.append(&header);
        let row=GtkBox::new(Orientation::Horizontal,11);row.set_valign(Align::Center);
        let scroll=ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Automatic,gtk::PolicyType::Never);
        scroll.set_min_content_height(82);
        scroll.set_child(Some(&row));panel.append(&scroll);
        let toggle=Button::new();
        toggle.add_css_class("files-command");toggle.add_css_class("files-command-icon");
        // Draw the same simple outline drawer as the approved mockup. The GTK
        // foreground follows light, dark and high-contrast toolbar themes.
        let icon=drawer_glyph();
        toggle.set_child(Some(&icon));
        toggle.set_tooltip_text(Some("Cassetto temporaneo · raccogli file (Ctrl+Maiusc+D)"));
        let inner=Rc::new(Inner{shared:shared.clone(),panel,title,row,toggle,copy,move_to,close});
        shared.views.borrow_mut().push(Rc::downgrade(&inner));
        let weak=Rc::downgrade(&inner);
        inner.toggle.connect_clicked(move |_|if let Some(inner)=weak.upgrade(){
            inner.shared.open.set(!inner.shared.open.get());inner.shared.sync();
        });
        let weak=Rc::downgrade(&inner);
        inner.close.connect_clicked(move |_|if let Some(inner)=weak.upgrade(){Self::close_inner(&inner);});
        // Closing the dock is reversible and does not touch files. Handle a
        // real pointer press directly; a transient dismissal can cause the
        // nested backend to lose the corresponding button-release event.
        // GtkButton's normal clicked signal still supports keyboard activation.
        let press=gtk::GestureClick::new();
        press.set_button(gdk::BUTTON_PRIMARY);
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak=Rc::downgrade(&inner);
        press.connect_pressed(move |gesture,_,_,_|{
            if let Some(inner)=weak.upgrade(){
                gesture.set_state(gtk::EventSequenceState::Claimed);
                Self::close_inner(&inner);
            }
        });
        inner.close.add_controller(press);
        let view=Self(inner);
        view.render();
        view
    }
    fn close_inner(inner:&Rc<Inner>){
        if !inner.shared.open.replace(false){return;}
        inner.shared.sync();
        if std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){eprintln!("MELANIA_DRAWER_CLOSED");}
    }
    pub fn panel(&self)->&GtkBox{&self.0.panel}
    pub fn toggle(&self)->&Button{&self.0.toggle}
    fn render(&self){
        let s=&self.0;
        let was_visible=s.panel.is_visible();
        s.panel.set_visible(s.shared.open.get());
        if was_visible&&!s.shared.open.get()&&std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){
            eprintln!("MELANIA_DRAWER_HIDDEN");
        }
        if s.shared.open.get(){s.toggle.add_css_class("files-view-menu-open");}
        else{s.toggle.remove_css_class("files-view-menu-open");}
        let items=s.shared.items.borrow().clone();
        s.title.set_text(&format!("Cassetto temporaneo · {} elementi",items.len()));
        s.copy.set_sensitive(!items.is_empty()&&!s.shared.busy.get());
        s.move_to.set_sensitive(!items.is_empty()&&!s.shared.busy.get());
        while let Some(child)=s.row.first_child(){s.row.remove(&child);}
        if items.is_empty(){
            let hint=Label::new(Some("Trascina qui i file oppure selezionali e premi Ctrl+Maiusc+D."));
            hint.add_css_class("files-drawer-sub");hint.set_margin_start(10);s.row.append(&hint);
        }
        for item in items{
            let stack=GtkBox::new(Orientation::Vertical,3);
            stack.set_size_request(92,-1);
            let image=Image::from_icon_name(if !item.folder&&item.path.extension().is_some_and(|e|e=="pdf"){
                "application-pdf"
            }else{super::entry_icon(&item.path,item.folder)});
            image.set_pixel_size(40);stack.append(&image);
            let label=Label::new(Some(&item.path.file_name().unwrap_or_default().to_string_lossy()));
            label.set_max_width_chars(14);label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.add_css_class("files-drawer-caption");stack.append(&label);
            let remove=Button::with_label("×");
            remove.set_tooltip_text(Some("Rimuovi solo dal cassetto, senza toccare il file originale"));
            remove.add_css_class("files-drawer-remove");remove.set_halign(Align::Center);
            remove.set_sensitive(!s.shared.busy.get());
            let weak=Rc::downgrade(&s.shared);
            remove.connect_clicked(move |_|if let Some(shared)=weak.upgrade(){
                shared.items.borrow_mut().retain(|old|old!=&item);shared.sync();
            });
            stack.append(&remove);
            s.row.append(&stack);
        }
        if s.shared.open.get()&&std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){
            eprintln!("MELANIA_DRAWER_VISIBLE count={}",s.shared.items.borrow().len());
            let weak=Rc::downgrade(s);
            glib::timeout_add_local_once(Duration::from_millis(140),move ||{
                if let Some(view)=weak.upgrade() {
                    if !view.panel.is_mapped(){return;}
                    let Some(root)=view.panel.root().and_then(|r|r.downcast::<gtk::Window>().ok())else{return;};
                    for (name,widget) in [("copy",&view.copy),("move",&view.move_to),("close",&view.close),("toggle",&view.toggle)]{
                        if let Some(rect)=widget.compute_bounds(&root){
                            eprintln!("MELANIA_DRAWER_GEOMETRY {} {} {}",name,(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32);
                        }
                    }
                }
            });
        }
    }
    pub fn add_paths(&self,paths:Vec<PathBuf>,status:Label){
        let shared=self.0.shared.clone();
        if shared.busy.replace(true){status.set_text("Attendi l'operazione del cassetto.");return;}
        shared.open.set(true);shared.sync();
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move ||{
            let items=paths.into_iter().take(MAX_ITEMS).filter_map(collect).collect::<Vec<_>>();
            let _=tx.send(items);
        });
        glib::timeout_add_local(Duration::from_millis(30),move ||{
            match rx.try_recv(){
                Ok(items)=>{
                    shared.busy.set(false);shared.add(items);shared.sync();
                    status.set_text("Riferimenti raccolti. Nessun file è stato spostato o copiato.");
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                    shared.busy.set(false);shared.sync();status.set_text("Raccolta interrotta.");glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            }
        });
    }
    pub fn bind(&self,browser:&super::Browser){
        let view=self.clone();
        let status=browser.status.clone();
        let drop=gtk::DropTarget::new(gdk::FileList::static_type(),gdk::DragAction::COPY);
        // Observe drops anywhere in the dock, including the scrolled viewport
        // and empty space; child icons/buttons must not consume the file offer.
        drop.set_propagation_phase(gtk::PropagationPhase::Capture);
        drop.set_preload(true);
        let panel=self.0.panel.downgrade();
        let shared=self.0.shared.clone();
        drop.connect_enter(move |_,_,_|{
            if shared.busy.get(){return gdk::DragAction::empty();}
            if let Some(panel)=panel.upgrade(){panel.add_css_class("files-drawer-drop-ready");}
            if std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){eprintln!("MELANIA_DRAWER_DROP_ENTER");}
            gdk::DragAction::COPY
        });
        let panel=self.0.panel.downgrade();
        drop.connect_leave(move |_|if let Some(panel)=panel.upgrade(){panel.remove_css_class("files-drawer-drop-ready");});
        let panel=self.0.panel.downgrade();
        drop.connect_drop(move |_,value,_,_|{
            if let Some(panel)=panel.upgrade(){panel.remove_css_class("files-drawer-drop-ready");}
            let Ok(list)=value.get::<gdk::FileList>() else{return false;};
            let paths:Vec<_>=list.files().iter().filter_map(|file|file.path()).collect();
            if paths.is_empty()||view.0.shared.busy.get(){return false;}
            if std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){
                eprintln!("MELANIA_DRAWER_DROP_ACCEPTED count={}",paths.len());
            }
            view.add_paths(paths,status.clone());true
        });
        self.0.panel.add_controller(drop);
        for (button,moving) in [(&self.0.copy,false),(&self.0.move_to,true)]{
            let state=browser.clone();
            button.connect_clicked(move |_|state.drawer.choose_destination(&state,moving));
        }
    }
    fn choose_destination(&self,browser:&super::Browser,moving:bool){
        if self.0.shared.busy.get()||browser.active_job.borrow().is_some(){return;}
        let items=self.0.shared.items.borrow().clone();
        if items.is_empty(){return;}
        let parent=self.0.panel.root().and_then(|root|root.downcast::<gtk::Window>().ok());
        let title=if moving{"Sposta elementi del cassetto"}else{"Copia elementi del cassetto"};
        let dialog=gtk::Window::builder().title(title).default_width(510).modal(true).build();
        if let Some(parent)=parent.as_ref(){dialog.set_transient_for(Some(parent));}
        let layout=GtkBox::new(Orientation::Vertical,12);
        layout.set_margin_top(16);layout.set_margin_bottom(16);layout.set_margin_start(16);layout.set_margin_end(16);
        let label=Label::new(Some(&format!("{} {} elementi nella cartella:",if moving{"Sposta"}else{"Copia"},items.len())));
        label.set_xalign(0.);layout.append(&label);
        let destination=Entry::new();
        destination.set_text(&browser.current.borrow().display().to_string());
        destination.set_hexpand(true);layout.append(&destination);
        let note=Label::new(Some(if moving{"Gli originali saranno spostati solo dopo la conferma; nessuna sovrascrittura."}
            else{"Gli originali rimarranno intatti. Nessuna sovrascrittura."}));
        note.set_wrap(true);note.set_xalign(0.);layout.append(&note);
        let actions=GtkBox::new(Orientation::Horizontal,8);actions.set_halign(Align::End);
        let cancel=Button::with_label("Annulla");let confirm=Button::with_label(if moving{"Sposta"}else{"Copia"});
        confirm.add_css_class("suggested-action");actions.append(&cancel);actions.append(&confirm);layout.append(&actions);
        let c=dialog.downgrade();cancel.connect_clicked(move |_|if let Some(c)=c.upgrade(){c.close();});
        let state=browser.clone();
        let view=self.clone();
        let weak_dialog=dialog.downgrade();
        let entry=destination.clone();
        confirm.connect_clicked(move |_|{
            let target=PathBuf::from(entry.text().as_str());
            if !target.is_absolute(){entry.add_css_class("error");return;}
            if let Some(dialog)=weak_dialog.upgrade(){dialog.close();}
            view.start_transfer(&state,items.clone(),target,moving);
        });
        let action=confirm.clone();destination.connect_activate(move |_|action.emit_clicked());
        dialog.set_child(Some(&layout));dialog.present();destination.grab_focus();destination.select_region(0,-1);
        if std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){
            eprintln!("MELANIA_DRAWER_DESTINATION_DIALOG move={moving}");
        }
    }
    fn start_transfer(&self,browser:&super::Browser,items:Vec<Item>,target:PathBuf,moving:bool){
        let shared=self.0.shared.clone();
        if browser.active_job.borrow().is_some()||shared.busy.replace(true){return;}
        shared.sync();
        let paths=items.iter().map(|item|item.path.clone()).collect();
        let expected=items.iter().map(|item|item.identity.clone()).collect();
        let state=browser.clone();let view=self.clone();let dest=target.clone();
        super::transfer_review::start(browser,paths,target,moving,Some(expected),move |result|{
            shared.busy.set(false);
            match result{
                super::transfer_review::Result::Plain=>view.start_plain_transfer(&state,items,dest,moving),
                super::transfer_review::Result::Reviewed(outcome)=>{
                    if moving{
                        shared.items.borrow_mut().retain(|item|!outcome.completed.iter().any(|(source,_)|source==&item.path));
                    }
                    shared.sync();super::refresh(&state);
                    state.status.set_text(&super::transfer_review::summary(&outcome,moving));
                    if std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){
                        eprintln!("MELANIA_DRAWER_TRANSFER move={moving} success={}",outcome.error.is_none()&&!outcome.cancelled);
                    }
                },
                super::transfer_review::Result::Aborted=>shared.sync(),
            }
        });
    }
    fn start_plain_transfer(&self,browser:&super::Browser,items:Vec<Item>,target:PathBuf,moving:bool){
        let shared=self.0.shared.clone();
        if browser.active_job.borrow().is_some()||shared.busy.replace(true){return;}
        // No mutation on GTK, and don't update the normal clipboard.
        let cancel=Arc::new(AtomicBool::new(false));
        *browser.active_job.borrow_mut()=Some(cancel.clone());
        browser.transfer_progress.set_visible(true);browser.transfer_progress.pulse();
        browser.transfer_cancel.set_visible(true);browser.transfer_cancel.set_label("Annulla operazione");
        shared.sync();
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move ||{
            let outcome=perform(items,target,moving,&cancel);
            let _=tx.send(outcome);
        });
        let state=browser.clone();
        glib::timeout_add_local(Duration::from_millis(70),move ||{
            let outcome=match rx.try_recv(){
                Ok(value)=>value,
                Err(std::sync::mpsc::TryRecvError::Empty)=>{state.transfer_progress.pulse();return glib::ControlFlow::Continue;}
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>Outcome{moved:Vec::new(),message:"Trasferimento interrotto; verifica i file prima di riprovare.".into(),ok:false},
            };
            shared.busy.set(false);
            shared.items.borrow_mut().retain(|item|!outcome.moved.contains(item));
            shared.sync();
            state.active_job.borrow_mut().take();state.transfer_progress.set_visible(false);
            state.transfer_cancel.set_visible(false);state.transfer_cancel.set_label("Annulla copia");
            super::refresh(&state);state.status.set_text(&outcome.message);
            if std::env::var_os("MELANIA_SMOKE_DRAWER").is_some(){
                eprintln!("MELANIA_DRAWER_TRANSFER move={moving} success={}",outcome.ok);
            }
            glib::ControlFlow::Break
        });
    }
}
struct Outcome{moved:Vec<Item>,message:String,ok:bool}
fn perform(items:Vec<Item>,target:PathBuf,moving:bool,cancel:&Arc<AtomicBool>)->Outcome{
    let fail=|message:String|Outcome{moved:Vec::new(),message,ok:false};
    if cancel.load(Ordering::Acquire){return fail("Operazione annullata.".into());}
    if items.iter().any(|item|!valid(item)){
        return fail("Un elemento è stato modificato o non esiste più. Rimuovilo e raccoglilo di nuovo.".into());
    }
    let paths:Vec<_>=items.iter().map(|item|item.path.clone()).collect();
    if paths.iter().enumerate().any(|(i,path)|paths.iter().enumerate().any(|(j,other)|i!=j&&other.starts_with(path))){
        return fail("Hai raccolto una cartella e un elemento al suo interno: rimuovi il duplicato dal cassetto.".into());
    }
    // Validate the WHOLE selection (including duplicate destination names)
    // before any rename. Both lower-level primitives preserve no-replace.
    if let Err(error)=transfer::plan_copy(&paths,&target){return fail(format!("Operazione non avviata: {error}"));}
    if moving{
        let mut moved=Vec::new();
        for item in items{
            if cancel.load(Ordering::Acquire){return Outcome{message:format!("Annullato: {} elementi spostati.",moved.len()),moved,ok:false};}
            if !valid(&item){return Outcome{message:"Origine modificata: spostamento interrotto.".into(),moved,ok:false};}
            match transfer::move_local(&item.path,&target){
                Ok(_)=>moved.push(item),
                Err(error)=>return Outcome{message:format!("Spostamento interrotto: {error}"),moved,ok:false},
            }
        }
        Outcome{message:format!("Spostati {} elementi.",moved.len()),moved,ok:true}
    }else{
        let job=match transfer::background::start_copy(paths,target){
            Ok(job)=>job,Err(error)=>return fail(format!("Copia non avviata: {error}")),
        };
        loop{
            if cancel.load(Ordering::Acquire){job.cancelled.store(true,Ordering::Release);}
            match job.events.recv_timeout(Duration::from_millis(50)){
                Ok(transfer::background::Event::Progress(_))=>{},
                Ok(transfer::background::Event::Finished(created))=>return Outcome{moved:Vec::new(),message:format!("Copia completata: {} elementi.",created.len()),ok:true},
                Ok(transfer::background::Event::Cancelled)=>return fail("Copia annullata; gli originali sono intatti.".into()),
                Ok(transfer::background::Event::Failed(error))=>return fail(format!("Copia non completata: {error}")),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>return fail("Copia interrotta.".into()),
            }
        }
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn collect_copy_move_no_overwrite_and_stale(){
        let base=std::env::temp_dir().join(format!("melania-drawer-{}",std::process::id()));
        for name in ["a","b","copy","move"]{fs::create_dir_all(base.join(name)).unwrap();}
        let a=base.join("a/uno.txt");let b=base.join("b/due.txt");
        fs::write(&a,"uno").unwrap();fs::write(&b,"due").unwrap();
        let items=vec![collect(a.clone()).unwrap(),collect(b.clone()).unwrap()];
        let stop=Arc::new(AtomicBool::new(false));
        assert!(perform(items.clone(),base.join("copy"),false,&stop).ok);
        assert!(a.exists()&&b.exists());
        assert!(!perform(items.clone(),base.join("copy"),true,&stop).ok);
        assert!(a.exists()&&b.exists());
        fs::write(&b,"changed").unwrap();
        assert!(!perform(items,base.join("move"),true,&stop).ok);
        let items=vec![collect(a.clone()).unwrap(),collect(b.clone()).unwrap()];
        assert!(perform(items,base.join("move"),true,&stop).ok);
        assert!(!a.exists()&&!b.exists());
        assert_eq!(fs::read_to_string(base.join("move/due.txt")).unwrap(),"changed");
        fs::remove_dir_all(base).unwrap();
    }
}
