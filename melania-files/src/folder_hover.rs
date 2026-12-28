//! Bounded, read-only folder hover previews. The overlay belongs to the local
//! Files client surface, not a compositor-specific xdg_popup.
use gtk::{gdk,gio,glib,prelude::*,Align,Box as GtkBox,Image,Label,Orientation,Overlay,Picture,Button};
use std::{cell::{Cell,RefCell},fs,path::{Path,PathBuf},rc::Rc,sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};

const MAX_SCAN:usize=1000;
const MAX_SHOWN:usize=3;
const HOVER_DELAY:Duration=Duration::from_millis(650);
const BUBBLE_WIDTH:i32=356;
const BUBBLE_HEIGHT:i32=166;

struct Row { path:PathBuf, folder:bool, image:Option<super::gio_backend::ImageQuickLook> }
struct Preview { count:usize, bounded:bool, rows:Vec<Row> }

fn scan(path:&Path,hidden:bool,cancel:&Arc<AtomicBool>)->Option<Preview>{
    // Do not dereference symbolic links or enumerate virtual/remote URIs.
    let metadata=fs::symlink_metadata(path).ok()?;
    if !metadata.is_dir() || metadata.file_type().is_symlink(){return None;}
    let mut count=0usize;
    let mut bounded=false;
    let mut candidates=Vec::<(PathBuf,bool,bool)>::new();
    for (index,entry) in fs::read_dir(path).ok()?.enumerate(){
        if cancel.load(Ordering::Acquire){return None;}
        if index>=MAX_SCAN {bounded=true;break;}
        let entry=match entry{Ok(value)=>value,Err(_)=>{bounded=true;continue;}};
        if !hidden && entry.file_name().to_string_lossy().starts_with('.') {continue;}
        count+=1;
        if let Ok(kind)=entry.file_type(){
            if candidates.len()<MAX_SHOWN{
                candidates.push((entry.path(),kind.is_dir(),kind.is_file()));
            }
        }
    }
    candidates.sort_by(|a,b|a.0.cmp(&b.0));
    let mut rows=Vec::new();
    for (path,folder,regular) in candidates{
        if cancel.load(Ordering::Acquire){return None;}
        let image=if regular&&super::local_thumbnail_candidate(&path){
            super::gio_backend::image_thumbnail(&gio::File::for_path(&path).uri(),cancel).ok()
        }else{None};
        rows.push(Row{path,folder,image});
    }
    Some(Preview{count,bounded,rows})
}

struct Request { path:PathBuf, hidden:bool, button:glib::WeakRef<Button>, revision:u64, cancel:Arc<AtomicBool> }
struct Inner {
    overlay:glib::WeakRef<Overlay>, bubble:GtkBox, enabled:Cell<bool>,
    revision:Cell<u64>, active:RefCell<Option<Arc<AtomicBool>>>,
    pending:RefCell<Option<Request>>, running:Cell<bool>,
}
#[derive(Clone)]
pub struct HoverPreview(Rc<Inner>);
impl HoverPreview {
    pub fn new(overlay:&Overlay)->Self {
        let bubble=GtkBox::new(Orientation::Vertical,5);
        bubble.add_css_class("files-folder-hover");
        bubble.set_halign(Align::Start);
        bubble.set_valign(Align::Start);
        bubble.set_can_target(false);
        bubble.set_focusable(false);
        bubble.set_visible(false);
        overlay.add_overlay(&bubble);
        overlay.set_measure_overlay(&bubble,false);
        Self(Rc::new(Inner{overlay:overlay.downgrade(),bubble,enabled:Cell::new(true),
            revision:Cell::new(0),active:RefCell::new(None),pending:RefCell::new(None),running:Cell::new(false)}))
    }
    pub fn set_enabled(&self,value:bool){
        self.0.enabled.set(value); if !value{self.hide();}
    }
    pub fn hide(&self){
        let s=&self.0;
        s.revision.set(s.revision.get().wrapping_add(1));
        if let Some(active)=s.active.borrow_mut().take(){active.store(true,Ordering::Release);}
        if let Some(request)=s.pending.borrow_mut().take(){request.cancel.store(true,Ordering::Release);}
        if s.bubble.is_visible()&&std::env::var_os("MELANIA_SMOKE_FOLDER_HOVER").is_some(){
            eprintln!("MELANIA_FOLDER_HOVER_HIDDEN");
        }
        s.bubble.set_visible(false);
    }
    pub fn attach(&self,button:&Button,path:PathBuf,hidden:bool){
        let controller=gtk::EventControllerMotion::new();
        let state=self.clone();
        let weak=button.downgrade();
        controller.connect_enter(move |_,_,_|{
            state.hide();
            if !state.0.enabled.get(){return;}
            let revision=state.0.revision.get();
            let state=state.clone();
            let path=path.clone();
            let button=weak.clone();
            glib::timeout_add_local_once(HOVER_DELAY,move ||{
                if state.0.revision.get()!=revision||!state.0.enabled.get(){return;}
                let Some(widget)=button.upgrade() else{return;};
                if !widget.is_mapped(){return;}
                let cancel=Arc::new(AtomicBool::new(false));
                *state.0.pending.borrow_mut()=Some(Request{path,hidden,button,revision,cancel});
                state.start();
            });
        });
        let state=self.clone();
        controller.connect_leave(move |_|state.hide());
        button.add_controller(controller);
        let state=self.clone();
        let press=gtk::GestureClick::new();
        press.set_button(0);
        press.connect_pressed(move |_,_,_,_|state.hide());
        button.add_controller(press);
    }
    fn start(&self){
        if self.0.running.get(){return;}
        let Some(request)=self.0.pending.borrow_mut().take() else{return;};
        self.0.running.set(true);
        *self.0.active.borrow_mut()=Some(request.cancel.clone());
        let path=request.path.clone();
        let hidden=request.hidden;
        let cancel=request.cancel.clone();
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move ||{let _=tx.send(scan(&path,hidden,&cancel));});
        let state=self.clone();
        glib::timeout_add_local(Duration::from_millis(30),move ||{
            let result=match rx.try_recv(){
                Ok(value)=>value,
                Err(std::sync::mpsc::TryRecvError::Empty)=>return glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>None,
            };
            state.0.running.set(false);
            state.0.active.borrow_mut().take();
            if state.0.enabled.get()&&state.0.revision.get()==request.revision&&!request.cancel.load(Ordering::Acquire){
                if let Some(preview)=result{state.show(&request,preview);}
            }
            state.start();
            glib::ControlFlow::Break
        });
    }
    fn show(&self,request:&Request,preview:Preview){
        let s=&self.0;
        let (Some(overlay),Some(button))=(s.overlay.upgrade(),request.button.upgrade()) else{return;};
        if !button.is_mapped(){return;}
        let Some(rect)=button.compute_bounds(&overlay) else{return;};
        // A narrow pane cannot fit the intended compact bubble; keep normal
        // navigation usable, rather than overlaying the sidebar or inspector.
        if overlay.width()<BUBBLE_WIDTH+12||overlay.height()<BUBBLE_HEIGHT+12{return;}
        let x=(rect.x()+rect.width()/2.-BUBBLE_WIDTH as f32/2.) as i32;
        let below=(rect.y()+rect.height()+5.) as i32;
        let above=rect.y() as i32-BUBBLE_HEIGHT-5;
        let y=if below+BUBBLE_HEIGHT<=overlay.height(){below}else{above};
        s.bubble.set_margin_start(x.clamp(6,overlay.width()-BUBBLE_WIDTH-6));
        s.bubble.set_margin_top(y.clamp(6,overlay.height()-BUBBLE_HEIGHT-6));
        while let Some(child)=s.bubble.first_child(){s.bubble.remove(&child);}
        let heading=Label::new(Some(&request.path.file_name().unwrap_or_default().to_string_lossy()));
        heading.add_css_class("files-folder-hover-title"); heading.set_xalign(0.);
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        s.bubble.append(&heading);
        let count=if preview.bounded{format!("Almeno {} elementi",preview.count)}
            else{format!("{} elementi",preview.count)};
        let sub=Label::new(Some(&count));sub.set_xalign(0.);sub.add_css_class("files-folder-hover-sub");
        s.bubble.append(&sub);
        let row=GtkBox::new(Orientation::Horizontal,8);
        let shown=preview.rows.len();
        let mut thumbnails=0usize;
        for item in preview.rows {
            let item_box=GtkBox::new(Orientation::Vertical,4);
            item_box.set_size_request(74,-1);
            let name=item.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if let Some(image)=item.image{
                let bytes=glib::Bytes::from_owned(image.rgba);
                let texture=gdk::MemoryTexture::new(image.width as i32,image.height as i32,
                    gdk::MemoryFormat::R8g8b8a8,&bytes,image.width as usize*4);
                let picture=Picture::new();
                picture.set_size_request(74,54);
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_paintable(Some(&texture));
                picture.add_css_class("files-folder-hover-photo");
                item_box.append(&picture);
                thumbnails+=1;
            }else{
                let icon=Image::from_icon_name(super::entry_icon(&item.path,item.folder));
                icon.set_pixel_size(42);icon.set_size_request(74,54);
                item_box.append(&icon);
            }
            let caption=Label::new(Some(&name));caption.set_max_width_chars(11);
            caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
            caption.add_css_class("files-folder-hover-caption");item_box.append(&caption);
            row.append(&item_box);
        }
        let remaining=preview.count.saturating_sub(shown);
        if remaining>0||preview.bounded{
            let more=Label::new(Some(&format!("•••\nAltri\n{}{} elementi",remaining,if preview.bounded{"+"}else{""})));
            more.set_wrap(true);more.set_justify(gtk::Justification::Center);
            more.set_size_request(70,-1);more.add_css_class("files-folder-hover-sub");row.append(&more);
        }else if shown==0{
            row.append(&Label::new(Some("Cartella vuota")));
        }
        s.bubble.append(&row);
        s.bubble.set_size_request(BUBBLE_WIDTH,-1);
        s.bubble.set_visible(true);
        if std::env::var_os("MELANIA_SMOKE_FOLDER_HOVER").is_some(){
            eprintln!("MELANIA_FOLDER_HOVER_READY count={} shown={} thumbnails={}",preview.count,shown,thumbnails);
        }
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn scan_is_nonrecursive_and_hides_dotfiles(){
        let folder=std::env::temp_dir().join(format!("melania-hover-{}",std::process::id()));
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(folder.join("nested").join("ignored.txt"),"x").unwrap();
        fs::write(folder.join(".hidden"),"x").unwrap();
        fs::write(folder.join("visible.txt"),"x").unwrap();
        let stop=Arc::new(AtomicBool::new(false));
        assert_eq!(scan(&folder,false,&stop).unwrap().count,2);
        assert_eq!(scan(&folder,true,&stop).unwrap().count,3);
        stop.store(true,Ordering::Release);
        assert!(scan(&folder,false,&stop).is_none());
        fs::remove_dir_all(folder).unwrap();
    }
}
