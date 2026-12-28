//! An explicit, local-only player inside the existing Files inspector.
//! GTK media objects live exclusively on the main thread. A single worker
//! reads a bounded sealed snapshot, never a remote URI or an external command.
use gtk::{gdk,glib,prelude::*,Align,Box as GtkBox,Button,Label,Orientation,Picture,Scale};
use melania_files_core::media_preview::{self,Kind,PhotoInfo};
use std::{cell::{Cell,RefCell},fs::File,os::fd::AsRawFd,path::{Path,PathBuf},rc::{Rc,Weak},
    sync::{Arc,atomic::{AtomicBool,Ordering}},time::{Duration,Instant}};
static WORKER_BUSY:AtomicBool=AtomicBool::new(false);
thread_local!{static ACTIVE:RefCell<Weak<Inner>>=RefCell::new(Weak::new());}
#[derive(Clone)]
pub struct Inspector(Rc<Inner>);
struct Inner{
    area:GtkBox,play:Button,picture:Picture,seek:Scale,volume:Scale,clock:Label,status:Label,
    metadata:Label,selected:RefCell<Option<(PathBuf,Kind)>>,
    request:RefCell<Option<Arc<AtomicBool>>>,player:RefCell<Option<Player>>,
    updating:Cell<bool>,generation:Cell<u64>,
}
struct Player{media:gtk::MediaFile,surface:Option<gdk::Surface>,_snapshot:File,first_play:bool,prepared_since:Instant,last_report:i64,reported_prepared:bool}
impl Drop for Player{
    fn drop(&mut self){self.media.pause();if let Some(surface)=self.surface.take(){self.media.unrealize(&surface);}self.media.clear();}
}
fn report(line:String){
    if std::env::var_os("MELANIA_SMOKE_FILES_MEDIA").is_some(){
        use std::io::Write;let _=std::io::stderr().lock().write_all(format!("{line}\n").as_bytes());
    }
}
fn time(us:i64)->String{
    let seconds=us.max(0)/1_000_000;
    format!("{}:{:02}",seconds/60,seconds%60)
}
fn detail(info:PhotoInfo)->String{
    let mut rows=Vec::new();
    if let Some((w,h))=info.dimensions{rows.push(format!("Risoluzione: {w} × {h}"));}
    if let Some(make)=info.make{rows.push(format!("Marca: {make}"));}
    if let Some(model)=info.model{rows.push(format!("Fotocamera: {model}"));}
    if let Some(taken)=info.taken{rows.push(format!("Scattata: {taken}"));}
    rows.join("\n")
}
enum Work{Movie(File),Photo(PhotoInfo)}
impl Inspector{
    pub fn new(container:&GtkBox)->Self{
        let area=GtkBox::new(Orientation::Vertical,7);
        let title=Label::new(Some("Anteprima multimediale"));title.set_xalign(0.0);
        title.add_css_class("files-title");area.append(&title);
        let picture=Picture::new();picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_size_request(190,108);picture.set_visible(false);area.append(&picture);
        let play=Button::with_label("Riproduci anteprima");
        play.set_tooltip_text(Some("Riproduci o metti in pausa il file selezionato"));area.append(&play);
        let clock=Label::new(Some("0:00 / —"));clock.set_xalign(0.0);clock.set_visible(false);area.append(&clock);
        let seek=Scale::with_range(Orientation::Horizontal,0.0,1.0,0.1);
        seek.set_draw_value(false);seek.set_sensitive(false);seek.set_visible(false);
        seek.set_tooltip_text(Some("Posizione di riproduzione"));area.append(&seek);
        let volume=Scale::with_range(Orientation::Horizontal,0.0,1.0,0.05);
        volume.set_value(0.5);volume.set_draw_value(true);volume.set_digits(2);
        volume.set_format_value_func(|_,value|format!("Volume {:.0}%",value*100.));
        volume.set_tooltip_text(Some("Volume anteprima"));volume.set_visible(false);
        volume.set_sensitive(false);area.append(&volume);
        let status=Label::new(None);status.set_wrap(true);status.set_xalign(0.0);status.add_css_class("files-info");area.append(&status);
        area.set_visible(false);container.append(&area);
        let metadata=Label::new(None);metadata.set_wrap(true);metadata.set_xalign(0.);
        metadata.set_halign(Align::Fill);metadata.add_css_class("files-info");metadata.set_visible(false);container.append(&metadata);
        let inner=Rc::new(Inner{area,play,picture,seek,volume,clock,status,metadata,selected:RefCell::new(None),
            request:RefCell::new(None),player:RefCell::new(None),updating:Cell::new(false),generation:Cell::new(0)});
        let weak=Rc::downgrade(&inner);inner.play.connect_clicked(move |_|if let Some(inner)=weak.upgrade(){inner.press();});
        let weak=Rc::downgrade(&inner);inner.seek.connect_value_changed(move |slider|if let Some(inner)=weak.upgrade(){
            if !inner.updating.get(){
                if let Some(p)=inner.player.borrow().as_ref(){
                    if p.media.is_seekable()&&p.media.duration()>0{
                        let position=(slider.value()*1_000_000.) as i64;
                        p.media.seek(position.clamp(0,p.media.duration()));
                        report(format!("MELANIA_MEDIA_SEEK_REQUEST position={position}"));
                    }
                }
            }
        });
        let weak=Rc::downgrade(&inner);inner.volume.connect_value_changed(move |slider|if let Some(inner)=weak.upgrade(){
            if let Some(p)=inner.player.borrow().as_ref(){p.media.set_volume(slider.value());report(format!("MELANIA_MEDIA_VOLUME value={:.2}",p.media.volume()));}
        });
        // Only one polling timer per inspector, stopped whenever it is hidden.
        let weak=Rc::downgrade(&inner);inner.area.connect_unmap(move |_|if let Some(inner)=weak.upgrade(){inner.stop();});
        Self(inner)
    }
    pub fn clear(&self){
        self.0.selected.borrow_mut().take();self.0.stop();self.0.area.set_visible(false);self.0.metadata.set_visible(false);
        self.0.metadata.set_text("");
    }
    pub fn retain(&self,path:Option<&Path>){
        let keep=self.0.selected.borrow().as_ref().is_some_and(|(selected,_)|path==Some(selected.as_path()));
        if !keep{self.clear();}
    }
    pub fn suspend(&self){self.0.stop();}
    pub fn select(&self,path:&Path){
        self.clear();
        let Some(kind)=media_preview::kind(path)else{return;};
        *self.0.selected.borrow_mut()=Some((path.to_path_buf(),kind));
        if kind==Kind::Photo{self.0.load(path.to_path_buf(),kind);}
        else{
            self.0.status.set_text("Anteprima locale · fino a 64 MiB");
            self.0.play.set_sensitive(true);self.0.area.set_visible(true);
            self.0.report_control();
        }
    }
}
impl Inner{
    fn report_control(self:&Rc<Self>){
        if std::env::var_os("MELANIA_SMOKE_FILES_MEDIA").is_none(){return;}
        let weak=Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250),move ||{
            let Some(inner)=weak.upgrade()else{return;};
            let Some(root)=inner.play.root().and_then(|r|r.downcast::<gtk::Window>().ok())else{return;};
            if !inner.play.is_mapped(){return;}
            if let Some(rect)=inner.play.compute_bounds(&root){
                report(format!("MELANIA_MEDIA_PLAY_CONTROL x={} y={}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32));
            }
            if inner.picture.is_mapped(){
                if let Some(rect)=inner.picture.compute_bounds(&root){
                    report(format!("MELANIA_MEDIA_FRAME x={} y={} w={} h={}",rect.x() as i32,rect.y() as i32,rect.width() as i32,rect.height() as i32));
                }
            }
            if inner.seek.is_mapped(){
                if let Some(rect)=inner.seek.compute_bounds(&root){
                    report(format!("MELANIA_MEDIA_SEEK_CONTROL x={} y={}",(rect.x()+rect.width()*0.7) as i32,(rect.y()+rect.height()/2.) as i32));
                }
            }
            if inner.volume.is_mapped(){
                if let Some(rect)=inner.volume.compute_bounds(&root){
                    report(format!("MELANIA_MEDIA_VOLUME_CONTROL x={} y={}",(rect.x()+rect.width()*0.25) as i32,(rect.y()+rect.height()/2.) as i32));
                }
            }
        });
    }
    fn stop(&self){
        if let Some(cancel)=self.request.borrow_mut().take(){cancel.store(true,Ordering::Release);}
        // Disconnect the paintable first so the decoder's snapshot can be
        // destroyed synchronously with the media object, not on a later frame.
        self.picture.set_paintable(None::<&gdk::Paintable>);
        if let Some(player)=self.player.borrow_mut().take(){
            drop(player);report("MELANIA_MEDIA_STOPPED".into());
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        self.updating.set(true);self.seek.set_range(0.,1.);self.seek.set_value(0.);self.updating.set(false);
        self.picture.set_visible(false);self.clock.set_visible(false);self.seek.set_visible(false);self.volume.set_visible(false);
        self.play.set_label("Riproduci anteprima");self.play.set_sensitive(true);
        self.status.set_text("Anteprima locale · fino a 64 MiB");
    }
    fn press(self:&Rc<Self>){
        {
            let player=self.player.borrow();
            if let Some(p)=player.as_ref(){
                if p.media.is_playing(){p.media.pause();report(format!("MELANIA_MEDIA_PAUSED position={}",p.media.timestamp()));}
                else{
                    if p.media.is_ended()&&p.media.is_seekable(){p.media.seek(0);}
                    p.media.play();
                }
                return;
            }
        }
        if self.request.borrow().is_some()||!self.area.is_mapped(){return;}
        let Some((path,kind))=self.selected.borrow().clone()else{return;};
        if kind==Kind::Photo{return;}
        ACTIVE.with(|active|{
            if let Some(previous)=active.borrow().upgrade(){
                if !Rc::ptr_eq(&previous,self){previous.stop();}
            }
            *active.borrow_mut()=Rc::downgrade(self);
        });
        self.load(path,kind);
    }
    fn load(self:&Rc<Self>,path:PathBuf,kind:Kind){
        if WORKER_BUSY.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err(){
            if kind!=Kind::Photo{self.status.set_text("Anteprima precedente in chiusura. Riprova tra poco.");}
            return;
        }
        if kind!=Kind::Photo{self.play.set_sensitive(false);self.status.set_text("Preparazione anteprima…");}
        let cancel=Arc::new(AtomicBool::new(false));*self.request.borrow_mut()=Some(cancel.clone());
        let worker_cancel=cancel.clone();
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move ||{
            let result=if kind==Kind::Photo{media_preview::read_photo(&path,&worker_cancel).map(Work::Photo)}
                else{media_preview::sealed_snapshot(&path,&worker_cancel).map(Work::Movie)};
            if !worker_cancel.load(Ordering::Acquire){let _=tx.send(result);}
            WORKER_BUSY.store(false,Ordering::Release);
        });
        let weak=Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(35),move ||{
            let Some(inner)=weak.upgrade()else{cancel.store(true,Ordering::Release);return glib::ControlFlow::Break;};
            if cancel.load(Ordering::Acquire)||!inner.request.borrow().as_ref().is_some_and(|r|Arc::ptr_eq(r,&cancel)){return glib::ControlFlow::Break;}
            let result=match rx.try_recv(){
                Ok(result)=>result,
                Err(std::sync::mpsc::TryRecvError::Empty)=>return glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>Err(std::io::Error::other("Lettura interrotta")),
            };
            inner.request.borrow_mut().take();
            match result{
                Ok(Work::Photo(info))=>{
                    let text=detail(info);if !text.is_empty(){inner.metadata.set_text(&text);inner.metadata.set_visible(true);report(format!("MELANIA_PHOTO_METADATA {}",text.replace('\n'," | ")));}
                }
                Ok(Work::Movie(file)) if inner.area.is_mapped()=>inner.start_player(file),
                Ok(Work::Movie(_))=>inner.stop(),
                Err(error) if kind!=Kind::Photo=>{inner.status.set_text(&format!("Anteprima non disponibile: {error}"));inner.play.set_sensitive(true);}
                Err(_)=>(),
            }
            glib::ControlFlow::Break
        });
    }
    fn start_player(self:&Rc<Self>,file:File){
        // GTK 4's GStreamer backend expects a filename rather than a GIO
        // input stream. Use only our immutable anonymous snapshot.
        let media=gtk::MediaFile::for_filename(format!("/proc/self/fd/{}",file.as_raw_fd()));
        media.set_loop(false);media.set_volume(self.volume.value());
        let surface=self.area.native().and_then(|native|native.surface());
        if let Some(surface)=surface.as_ref(){media.realize(surface);}
        self.picture.set_paintable(Some(&media));
        *self.player.borrow_mut()=Some(Player{media,surface,_snapshot:file,first_play:true,prepared_since:Instant::now(),
            last_report:0,reported_prepared:false});
        self.clock.set_visible(true);self.seek.set_visible(true);self.volume.set_visible(true);
        let generation=self.generation.get().wrapping_add(1);self.generation.set(generation);
        let weak=Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(100),move ||{
            let Some(inner)=weak.upgrade()else{return glib::ControlFlow::Break;};
            if inner.generation.get()!=generation{return glib::ControlFlow::Break;}
            if !inner.area.is_mapped(){inner.stop();return glib::ControlFlow::Break;}
            let failure={
                let mut player=inner.player.borrow_mut();
                let Some(p)=player.as_mut()else{return glib::ControlFlow::Break;};
                if let Some(error)=p.media.error(){Some(format!("Codec o riproduzione non disponibili: {error}"))}
                else if !p.media.is_prepared()&&p.prepared_since.elapsed()>Duration::from_secs(8){
                    Some("Preparazione non disponibile. Controlla il supporto multimediale.".into())
                }else if p.media.is_prepared(){
                    if p.first_play{
                        p.first_play=false;
                        if p.media.has_audio()||p.media.has_video(){p.media.play();}
                    }
                    if !p.reported_prepared{
                        p.reported_prepared=true;
                        let audio=p.media.has_audio();let video=p.media.has_video();
                        inner.picture.set_visible(video);inner.volume.set_sensitive(audio);inner.volume.set_visible(audio);
                        inner.play.set_sensitive(audio||video);
                        inner.status.set_text(match (audio,video){
                            (true,true)=>"Video con audio",(true,false)=>"Audio",(false,true)=>"Video",_=>"Nessuna traccia supportata"});
                        report(format!("MELANIA_MEDIA_PREPARED audio={audio} video={video} seekable={} duration={}",p.media.is_seekable(),p.media.duration()));
                        inner.report_control();
                    }
                    inner.play.set_label(if p.media.is_playing(){"Pausa"}else{"Riproduci"});
                    let duration=p.media.duration();let position=p.media.timestamp();
                    inner.clock.set_text(&format!("{} / {}",time(position),if duration>0{time(duration)}else{"—".into()}));
                    inner.updating.set(true);
                    inner.seek.set_sensitive(p.media.is_seekable()&&duration>0);
                    if duration>0{inner.seek.set_range(0.,duration as f64/1_000_000.);inner.seek.set_value(position as f64/1_000_000.);}
                    inner.updating.set(false);
                    if p.media.is_playing()&&position>=p.last_report+250_000{
                        p.last_report=position;report(format!("MELANIA_MEDIA_ADVANCING position={position} video={}",p.media.has_video()));
                    }
                    None
                }else{None}
            };
            if let Some(message)=failure{
                inner.stop();inner.status.set_text(&message);return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}
