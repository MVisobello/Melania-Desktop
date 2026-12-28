//! Explicit, one-shot capture/editor. No capture IPC, polling or automatic
//! save: the compositor/portal remains responsible for authorization.
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
#[path = "../../branding/window_controls.rs"]
mod screenshot_window_controls;
use std::{
    cell::RefCell, collections::HashMap, env, fs::{self,OpenOptions},
    io::{Cursor,Read,Write}, os::unix::fs::{FileTypeExt,MetadataExt,OpenOptionsExt},
    path::{Path,PathBuf}, process::{Command,Stdio}, rc::Rc,
    sync::{Arc,atomic::{AtomicBool,Ordering},mpsc}, thread, time::{Duration,Instant},
};

const MAX_BYTES:usize=64*1024*1024;
const MAX_PIXELS:u64=32_000_000;
const PORTAL:&str="org.freedesktop.portal.Desktop";
const PORTAL_PATH:&str="/org/freedesktop/portal/desktop";
const SCREENSHOT:&str="org.freedesktop.portal.Screenshot";
const REQUEST:&str="org.freedesktop.portal.Request";

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Rect{x:i32,y:i32,w:i32,h:i32}
impl Rect{
    fn dimensions(self)->bool{
        self.w>0 && self.h>0 && self.w<=16384 && self.h<=16384
            && self.w as u64*self.h as u64<=MAX_PIXELS
            && self.x.checked_add(self.w).is_some() && self.y.checked_add(self.h).is_some()
    }
    fn grim(self)->String{format!("{},{} {}x{}",self.x,self.y,self.w,self.h)}
}
#[derive(Clone)]
enum Source{All,Monitor(Rect),Area,Portal(Option<u32>)}

fn png_dimensions(data:&[u8])->Result<(i32,i32),String>{
    let fail=||"Immagine PNG assente, non valida oppure troppo grande.".to_string();
    if data.len()<33 || data.len()>MAX_BYTES || &data[..8]!=b"\x89PNG\r\n\x1a\n" ||
        &data[8..16]!=b"\x00\x00\x00\x0dIHDR"{return Err(fail());}
    let (w,h)=(u32::from_be_bytes(data[16..20].try_into().unwrap()),u32::from_be_bytes(data[20..24].try_into().unwrap()));
    if w==0 || h==0 || w>16384 || h>16384 || w as u64*h as u64>MAX_PIXELS{return Err(fail());}
    Ok((w as i32,h as i32))
}

fn parse_region(data:&[u8])->Option<Rect>{
    if data.len()>100{return None;}
    let s=std::str::from_utf8(data).ok()?.trim();
    let (offset,size)=s.split_once(' ')?;
    let (x,y)=offset.split_once(',')?;
    let (w,h)=size.split_once('x')?;
    let rect=Rect{x:x.parse().ok()?,y:y.parse().ok()?,w:w.parse().ok()?,h:h.parse().ok()?};
    rect.dimensions().then_some(rect)
}

fn has_program(name:&str)->bool{
    // Do not look in the working directory or execute a command constructed
    // from a filename/window title. Only these fixed installed helpers.
    ["/usr/bin","/usr/local/bin"].iter().any(|d|Path::new(d).join(name).is_file())
}
fn program_path(name:&str)->Option<PathBuf>{
    ["/usr/bin","/usr/local/bin"].iter().map(|d|Path::new(d).join(name)).find(|p|p.is_file())
}
fn helper(name:&str,args:&[String],bound:usize,timeout:Duration,cancel:&AtomicBool)->Result<Vec<u8>,String>{
    let program=program_path(name).ok_or_else(||format!("Strumento {name} non installato."))?;
    if cancel.load(Ordering::Acquire){return Err("Cattura annullata.".into());}
    let mut child=Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|_|format!("Impossibile avviare {name}."))?;
    let stdout=child.stdout.take().ok_or("Uscita cattura non disponibile.")?;
    let (tx,rx)=mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes=Vec::new();
        let result=stdout.take(bound as u64+1).read_to_end(&mut bytes).map(|_|bytes);
        let _=tx.send(result);
    });
    let started=Instant::now();
    loop{
        if cancel.load(Ordering::Acquire)||started.elapsed()>timeout{
            let _=child.kill();let _=child.wait();
            return Err("Cattura annullata o scaduta.".into());
        }
        match child.try_wait(){
            Ok(Some(status))=>{
                if !status.success(){return Err("Il compositore ha rifiutato la cattura, non la supporta o è stata annullata.".into());}
                let bytes=rx.recv_timeout(Duration::from_secs(2)).map_err(|_|"Risposta della cattura incompleta.")?
                    .map_err(|_|"Impossibile leggere la cattura.")?;
                if bytes.len()>bound{return Err("Cattura oltre il limite consentito.".into());}
                return Ok(bytes);
            },
            Ok(None)=>thread::sleep(Duration::from_millis(25)),
            Err(_)=>{let _=child.kill();let _=child.wait();return Err("Cattura non riuscita.".into());}
        }
    }
}

fn local_labwc()->bool{
    if env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()!=Ok("labwc") ||
       env::var("XDG_SESSION_TYPE").as_deref()!=Ok("wayland"){return false;}
    let Some(runtime)=env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)else{return false;};
    let Some(display)=env::var_os("WAYLAND_DISPLAY").map(PathBuf::from)else{return false;};
    // Melania's session creates a private socket. Never guess DISPLAY or
    // screenshot the surrounding X11/Wayland desktop from a nested session.
    if !runtime.is_absolute() || display.components().count()!=1{return false;}
    let uid=unsafe{libc::geteuid()};
    fs::symlink_metadata(&runtime).is_ok_and(|m|m.is_dir()&&m.uid()==uid&&m.mode()&0o077==0)
        && fs::symlink_metadata(runtime.join(display)).is_ok_and(|m|m.file_type().is_socket()&&m.uid()==uid)
}
fn verify_unlocked(cancel:&AtomicBool)->Result<(),String>{
    if !local_labwc(){return Err("Il backend locale di cattura non appartiene a questa sessione Melania.".into());}
    // An isolated nested session never queries or alters the host's lock.
    // In a real login require a positively unlocked logind session; the
    // Wayland compositor also owns the ext-session-lock rendering policy.
    if env::var("MELANIA_NESTED_SESSION").as_deref()==Ok("1"){return Ok(());}
    let id=env::var("XDG_SESSION_ID").map_err(|_|"Stato di blocco della sessione non disponibile.")?;
    if id.is_empty() || id.len()>64 || !id.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'){return Err("Sessione non verificabile.".into());}
    let args=["show-session".into(),id,"--property=LockedHint".into(),"--value".into()];
    let output=helper("loginctl",&args,128,Duration::from_secs(2),cancel)?;
    if std::str::from_utf8(&output).ok().map(str::trim)!=Some("no"){return Err("Cattura non consentita mentre la sessione è bloccata o non verificabile.".into());}
    Ok(())
}
fn direct(source:Source,cancel:&AtomicBool)->Result<Vec<u8>,String>{
    verify_unlocked(cancel)?;
    let region=match source{
        Source::All=>None,
        Source::Monitor(rect)=>Some(rect),
        // slurp only obtains an explicitly selected geometry. It does not
        // read pixels; grim captures exactly the compositor-approved region.
        Source::Area=>{
            let selected=helper("slurp",&[],100,Duration::from_secs(120),cancel)?;
            Some(parse_region(&selected).ok_or("Selezione annullata o non valida.")?)
        },
        _=>return Err("Origine locale non valida.".into())
    };
    verify_unlocked(cancel)?;
    let mut args=vec!["-t".into(),"png".into()];
    if let Some(region)=region{
        if !region.dimensions(){return Err("Dimensione della selezione non valida.".into());}
        args.extend(["-g".into(),region.grim()]);
    }
    args.push("-".into());
    let bytes=helper("grim",&args,MAX_BYTES,Duration::from_secs(12),cancel)?;
    verify_unlocked(cancel)?;
    png_dimensions(&bytes)?;
    Ok(bytes)
}

fn portal_file(uri:&str)->Result<Vec<u8>,String>{
    if uri.len()>8192 || !uri.starts_with("file://"){return Err("Il portale non ha restituito un'immagine locale.".into());}
    let path=gio::File::for_uri(uri).path().ok_or("File non locale.")?;
    let file=OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK)
        .open(&path).map_err(|_|"Immagine del portale non accessibile.")?;
    let metadata=file.metadata().map_err(|_|"Immagine del portale non verificabile.")?;
    if !metadata.is_file() || metadata.len()>MAX_BYTES as u64{return Err("Immagine del portale oltre i limiti.".into());}
    let mut bytes=Vec::new();
    file.take(MAX_BYTES as u64+1).read_to_end(&mut bytes).map_err(|_|"Impossibile leggere l'immagine del portale.")?;
    png_dimensions(&bytes)?;
    // The portal owns its returned file; never delete or overwrite it.
    Ok(bytes)
}
fn portal(target:Option<u32>,cancel:&AtomicBool)->Result<Vec<u8>,String>{
    // Use a private thread-default main context to receive the *actual*
    // Request::Response before touching the returned local file. No portal
    // denial falls back to another capture method.
    let context=glib::MainContext::new();
    context.with_thread_default(||->Result<Vec<u8>,String>{
        let conn=gio::bus_get_sync(gio::BusType::Session,None::<&gio::Cancellable>)
            .map_err(|_|"Bus di sessione non disponibile.")?;
        let get_property=|name:&str|->Option<u32>{
            conn.call_sync(Some(PORTAL),PORTAL_PATH,"org.freedesktop.DBus.Properties","Get",
                Some(&(SCREENSHOT,name).to_variant()),None,gio::DBusCallFlags::NONE,3000,None::<&gio::Cancellable>)
                .ok()?.get::<(glib::Variant,)>()?.0.get::<u32>()
        };
        let version=get_property("version").ok_or("Portale cattura schermo non disponibile.")?;
        if let Some(value)=target{
            if version<3 || get_property("AvailableTargets").unwrap_or(0)&value==0{
                return Err("Il portale non supporta questa sorgente. Usa la scelta interattiva del portale o la selezione dell'area, se disponibile.".into());
            }
        }
        if cancel.load(Ordering::Acquire){return Err("Cattura annullata.".into());}
        let unique=conn.unique_name().ok_or("Identità del bus mancante.")?;
        let sender=unique.trim_start_matches(':').replace('.',"_");
        let token=format!("melania_{}_{}",std::process::id(),std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        let path=format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let (tx,rx)=mpsc::sync_channel(1);
        let subscription=conn.signal_subscribe(Some(PORTAL),Some(REQUEST),Some("Response"),Some(&path),None,
            gio::DBusSignalFlags::NONE,move |_,_,_,_,_,params|{
                let result=params.get::<(u32,HashMap<String,glib::Variant>)>()
                    .ok_or("Risposta del portale non valida.".to_owned())
                    .and_then(|(code,values)|{
                        if code!=0{return Err("Cattura annullata o negata dal portale.".into());}
                        values.get("uri").and_then(|v|v.get::<String>()).ok_or("Immagine non restituita dal portale.".into())
                    });
                let _=tx.try_send(result);
            });
        let mut options=HashMap::<String,glib::Variant>::new();
        options.insert("handle_token".into(),token.to_variant());
        options.insert("interactive".into(),true.to_variant());
        options.insert("modal".into(),false.to_variant());
        if let Some(target)=target{options.insert("target".into(),target.to_variant());}
        let reply=conn.call_sync(Some(PORTAL),PORTAL_PATH,SCREENSHOT,"Screenshot",
            Some(&("",options).to_variant()),None,gio::DBusCallFlags::NONE,5000,None::<&gio::Cancellable>);
        let result=(||->Result<Vec<u8>,String>{
            let reply=reply.map_err(|_|"Portale di cattura non disponibile o richiesta negata.")?;
            let actual=reply.get::<(glib::variant::ObjectPath,)>().ok_or("Richiesta del portale non valida.")?.0;
            if actual.as_str()!=path{return Err("Il portale non supporta il percorso di richiesta atteso.".into());}
            let start=Instant::now();
            loop{
                if cancel.load(Ordering::Acquire)||start.elapsed()>Duration::from_secs(120){
                    let _=conn.call_sync(Some(PORTAL),&path,REQUEST,"Close",None,None,
                        gio::DBusCallFlags::NONE,1000,None::<&gio::Cancellable>);
                    return Err("Cattura annullata o scaduta.".into());
                }
                while context.pending(){context.iteration(false);}
                match rx.try_recv(){
                    Ok(Ok(uri))=>return portal_file(&uri),
                    Ok(Err(message))=>return Err(message),
                    Err(mpsc::TryRecvError::Disconnected)=>return Err("Risposta del portale interrotta.".into()),
                    Err(mpsc::TryRecvError::Empty)=>thread::sleep(Duration::from_millis(25)),
                }
            }
        })();
        conn.signal_unsubscribe(subscription);
        result
    }).map_err(|_|"Contesto cattura non disponibile.".to_owned())?
}

fn monitors()->Vec<Rect>{
    let Some(display)=gdk::Display::default()else{return vec![];};let list=display.monitors();
    (0..list.n_items().min(16)).filter_map(|i|{
        let monitor=list.item(i)?.downcast::<gdk::Monitor>().ok()?;
        let geometry=monitor.geometry();
        let rect=Rect{x:geometry.x(),y:geometry.y(),w:geometry.width(),h:geometry.height()};
        rect.dimensions().then_some(rect)
    }).collect()
}
fn screen_size_allowed()->bool{
    let Some(display)=gdk::Display::default()else{return false;};
    let list=display.monitors();
    if list.n_items()==0||list.n_items()>16{return false;}
    let rects=monitors();
    if rects.len()!=list.n_items() as usize{return false;}
    let Some(scale)=(0..list.n_items()).filter_map(|i|list.item(i)?.downcast::<gdk::Monitor>().ok().map(|m|m.scale_factor())).max()else{return false;};
    if scale<1||scale>8{return false;}
    let x1=rects.iter().map(|r|r.x as i64).min().unwrap();
    let y1=rects.iter().map(|r|r.y as i64).min().unwrap();
    let x2=rects.iter().map(|r|r.x as i64+r.w as i64).max().unwrap();
    let y2=rects.iter().map(|r|r.y as i64+r.h as i64).max().unwrap();
    let w=(x2-x1)*scale as i64;let h=(y2-y1)*scale as i64;
    w>0&&h>0&&w<=16384&&h<=16384&&w*h<=MAX_PIXELS as i64
}
fn fit(view_w:f64,view_h:f64,w:i32,h:i32)->Option<(f64,f64,f64)>{
    if view_w<=0.0||view_h<=0.0||w<=0||h<=0{return None;}
    let scale=(view_w/w as f64).min(view_h/h as f64);
    Some(((view_w-w as f64*scale)/2.0,(view_h-h as f64*scale)/2.0,scale))
}
fn crop_rect(start:(f64,f64),end:(f64,f64),view:(f64,f64),image:(i32,i32))->Option<Rect>{
    let (left,top,scale)=fit(view.0,view.1,image.0,image.1)?;
    let map=|x:f64,y:f64|(((x-left)/scale).clamp(0.0,image.0 as f64),((y-top)/scale).clamp(0.0,image.1 as f64));
    let a=map(start.0,start.1);let b=map(end.0,end.1);
    let x=a.0.min(b.0).floor() as i32;let y=a.1.min(b.1).floor() as i32;
    let r=Rect{x,y,w:a.0.max(b.0).ceil() as i32-x,h:a.1.max(b.1).ceil() as i32-y};
    (r.w>=2&&r.h>=2&&r.dimensions()).then_some(r)
}
struct ImageState{original:Option<Pixbuf>,current:Option<Pixbuf>,selection:Option<Rect>,drag_start:Option<(f64,f64)>}
impl ImageState{
    fn new()->Self{Self{original:None,current:None,selection:None,drag_start:None}}
}
fn show_image(picture:&gtk::Picture,state:&ImageState){
    let texture=state.current.as_ref().map(gdk::Texture::for_pixbuf);
    picture.set_paintable(texture.as_ref());
}
fn save_new(path:&Path,bytes:&[u8])->Result<(),String>{
    // A user-chosen new filename only. Even after a chooser's overwrite
    // prompt, never silently truncate a file or follow a destination link.
    if !path.extension().and_then(|v|v.to_str()).is_some_and(|ext|ext.eq_ignore_ascii_case("png")){
        return Err("Scegli un nome con estensione .png.".into());
    }
    let mut file=OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
        .map_err(|_|"File già esistente o destinazione non scrivibile: scegli un nuovo nome.")?;
    if file.write_all(bytes).and_then(|_|file.sync_all()).is_err(){
        return Err("Salvataggio non riuscito: il nuovo file potrebbe essere incompleto.".into());
    }
    Ok(())
}
fn controls_enabled(image:&ImageState,crop:&gtk::Button,copy:&gtk::Button,save:&gtk::Button,reset:&gtk::Button){
    crop.set_sensitive(image.current.is_some()&&image.selection.is_some());
    let has=image.current.is_some();copy.set_sensitive(has);save.set_sensitive(has);reset.set_sensitive(has);
}
fn set_margins(widget:&impl IsA<gtk::Widget>,n:i32){
    widget.set_margin_start(n);widget.set_margin_end(n);widget.set_margin_top(n);widget.set_margin_bottom(n);
}
fn build(app:&gtk::Application){
    if let Some(window)=app.windows().first(){if window.is_visible(){window.present();}return;}
    let prefs=melania_config::load().unwrap_or_default();
    if let Some(display)=gdk::Display::default(){
        let theme=gtk::IconTheme::for_display(&display);
        for location in melania_config::bundled_icon_paths(){
            if location.is_dir(){theme.add_search_path(&location);}
        }
    }
    if let Some(settings)=gtk::Settings::default(){
        settings.set_property("gtk-icon-theme-name",melania_config::resolved_icon_theme(&prefs));
        settings.set_property("gtk-application-prefer-dark-theme",prefs.appearance_theme()=="dark");
    }

    let window=gtk::ApplicationWindow::builder().application(app).title("Cattura schermo · Melania").default_width(850).default_height(610).build();
    let theme_class=format!("melania-theme-{}",prefs.appearance_theme());
    let header=gtk::HeaderBar::new();header.add_css_class(&theme_class);
    let title=gtk::Label::new(Some("Cattura schermo"));title.add_css_class("title");
    header.set_title_widget(Some(&title));
    screenshot_window_controls::install(&window,&header);
    let css=gtk::CssProvider::new();css.load_from_data(include_str!("../../branding/window-chrome-win7.css"));
    if let Some(display)=gdk::Display::default(){
        gtk::style_context_add_provider_for_display(&display,&css,gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    window.set_titlebar(Some(&header));
    let root=gtk::Box::new(gtk::Orientation::Vertical,12);set_margins(&root,14);
    let row=gtk::Box::new(gtk::Orientation::Horizontal,8);
    let mut sources=vec![];let mut labels=vec![];
    if local_labwc()&&has_program("grim")&&screen_size_allowed(){
        sources.push(Source::All);labels.push("Tutti gli schermi".to_owned());
        for (i,rect) in monitors().into_iter().enumerate(){
            sources.push(Source::Monitor(rect));labels.push(format!("Monitor {} · {}×{}",i+1,rect.w,rect.h));
        }
        if has_program("slurp"){sources.push(Source::Area);labels.push("Area o contorno finestra visibile".into());}
    }
    sources.extend([Source::Portal(None),Source::Portal(Some(2)),Source::Portal(Some(4))]);
    labels.extend(["Scelta interattiva del portale".into(),"Finestra (portale)".into(),"Area (portale)".into()]);
    let refs:Vec<_>=labels.iter().map(String::as_str).collect();
    let picker=gtk::DropDown::from_strings(&refs);picker.set_hexpand(true);
    let source_label=gtk::Label::with_mnemonic("_Sorgente");
    source_label.set_mnemonic_widget(Some(&picker));
    let capture=gtk::Button::with_mnemonic("_Cattura");capture.add_css_class("suggested-action");
    row.append(&source_label);row.append(&picker);row.append(&capture);root.append(&row);
    let instruction=gtk::Label::new(Some("Scegli una sorgente e premi Cattura. Trascina un rettangolo sull’immagine per ritagliarla. L’ombra della finestra dipende dal portale."));
    instruction.set_wrap(true);instruction.set_xalign(0.0);root.append(&instruction);
    let overlay=gtk::Overlay::new();overlay.set_vexpand(true);overlay.set_hexpand(true);
    overlay.set_size_request(280,230);
    let picture=gtk::Picture::new();picture.set_content_fit(gtk::ContentFit::Contain);picture.set_can_shrink(true);
    picture.set_hexpand(true);picture.set_vexpand(true);overlay.set_child(Some(&picture));
    let area=gtk::DrawingArea::new();area.set_hexpand(true);area.set_vexpand(true);
    area.set_halign(gtk::Align::Fill);area.set_valign(gtk::Align::Fill);overlay.add_overlay(&area);
    root.append(&overlay);
    let status=gtk::Label::new(Some("Nessuna immagine acquisita. Nessun contenuto viene salvato automaticamente."));
    status.set_wrap(true);status.set_xalign(0.0);root.append(&status);
    let edit=gtk::Box::new(gtk::Orientation::Horizontal,8);
    let crop=gtk::Button::with_mnemonic("_Ritaglia");let reset=gtk::Button::with_mnemonic("Ripristina _originale");
    let copy=gtk::Button::with_mnemonic("Copia _immagine");let save=gtk::Button::with_mnemonic("Salva _PNG");
    save.add_css_class("suggested-action");
    for w in [&crop,&reset,&copy,&save]{edit.append(w);}
    root.append(&edit);window.set_child(Some(&root));
    let state=Rc::new(RefCell::new(ImageState::new()));
    controls_enabled(&state.borrow(),&crop,&copy,&save,&reset);
    let cancel=Arc::new(AtomicBool::new(false));
    // Native dialogs are not ordinary GTK toplevels owned by the application.
    // Keep an explicit reference until the response or the editor closes.
    let pending_save=Rc::new(RefCell::new(None::<gtk::FileChooserNative>));
    let closing=cancel.clone();let closing_save=pending_save.clone();window.connect_close_request(move |_|{
        closing.store(true,Ordering::Release);
        let chooser=closing_save.borrow_mut().take();
        if let Some(chooser)=chooser{chooser.destroy();}
        glib::Propagation::Proceed
    });
    let draw_state=state.clone();
    area.set_draw_func(move |_,cr,w,h|{
        let image=draw_state.borrow();
        if let (Some(pixbuf),Some(rect))=(&image.current,image.selection){
            if let Some((x,y,s))=fit(w as f64,h as f64,pixbuf.width(),pixbuf.height()){
                cr.rectangle(x+rect.x as f64*s,y+rect.y as f64*s,rect.w as f64*s,rect.h as f64*s);
                cr.set_source_rgba(0.1,0.5,0.9,0.23);let _=cr.fill_preserve();
                cr.set_source_rgb(0.13,0.55,0.98);cr.set_line_width(2.0);let _=cr.stroke();
            }
        }
    });
    let drag=gtk::GestureDrag::new();
    let s=state.clone();let display=area.clone();let crop_btn=crop.clone();
    drag.connect_drag_begin(move |_,x,y|{
        let mut image=s.borrow_mut();image.drag_start=image.current.as_ref().map(|_|(x,y));image.selection=None;
        crop_btn.set_sensitive(false);display.queue_draw();
    });
    let s=state.clone();let display=area.clone();let crop_btn=crop.clone();
    let update=Rc::new(move |dx,dy|{
        let mut image=s.borrow_mut();
        if let (Some(start),Some(pixbuf))=(image.drag_start,&image.current){
            image.selection=crop_rect(start,(start.0+dx,start.1+dy),(display.width() as f64,display.height() as f64),(pixbuf.width(),pixbuf.height()));
        }
        crop_btn.set_sensitive(image.selection.is_some());display.queue_draw();
    });
    let motion=update.clone();drag.connect_drag_update(move |_,x,y|motion(x,y));
    let s=state.clone();drag.connect_drag_end(move |_,x,y|{update(x,y);s.borrow_mut().drag_start=None;});
    area.add_controller(drag);
    let s=state.clone();let picture_c=picture.clone();let area_c=area.clone();let status_c=status.clone();
    let (crop_c,copy_c,save_c,reset_c)=(crop.clone(),copy.clone(),save.clone(),reset.clone());
    crop.connect_clicked(move |_|{
        let mut image=s.borrow_mut();
        if let (Some(r),Some(pixbuf))=(image.selection,image.current.as_ref()){
            image.current=Some(pixbuf.new_subpixbuf(r.x,r.y,r.w,r.h));image.selection=None;
            status_c.set_text(&format!("Immagine ritagliata · {}×{} px",r.w,r.h));
        }
        show_image(&picture_c,&image);area_c.queue_draw();controls_enabled(&image,&crop_c,&copy_c,&save_c,&reset_c);
    });
    let s=state.clone();let picture_c=picture.clone();let area_c=area.clone();let status_c=status.clone();
    let (crop_c,copy_c,save_c,reset_c)=(crop.clone(),copy.clone(),save.clone(),reset.clone());
    reset.connect_clicked(move |_|{
        let mut image=s.borrow_mut();image.current=image.original.clone();image.selection=None;
        show_image(&picture_c,&image);area_c.queue_draw();controls_enabled(&image,&crop_c,&copy_c,&save_c,&reset_c);
        status_c.set_text("Immagine originale ripristinata.");
    });
    let s=state.clone();let status_c=status.clone();
    copy.connect_clicked(move |_|{
        if let (Some(display),Some(pixbuf))=(gdk::Display::default(),s.borrow().current.as_ref()){
            display.clipboard().set_texture(&gdk::Texture::for_pixbuf(pixbuf));
            status_c.set_text("Immagine copiata. Incolla nell’applicazione desiderata.");
        }
    });
    let s=state.clone();let status_c=status.clone();let parent=window.clone();
    save.connect_clicked(move |_|{
        if pending_save.borrow().is_some(){return;}
        let Some(pixbuf)=s.borrow().current.clone()else{return;};
        let chooser=gtk::FileChooserNative::new(Some("Salva cattura PNG"),Some(&parent),gtk::FileChooserAction::Save,Some("_Salva"),Some("_Annulla"));
        chooser.set_modal(true);
        // Start in a local folder the user can recognize; the chooser still
        // controls the selected destination, and save_new never overwrites it.
        let _=chooser.set_current_folder(Some(&gio::File::for_path(glib::home_dir())));
        chooser.set_current_name("Cattura.png");
        let status=status_c.clone();let retained=pending_save.clone();
        chooser.connect_response(move |chooser,response|{
            if response==gtk::ResponseType::Accept{
                let result=(||{
                    let path=chooser.file().and_then(|f|f.path()).ok_or("Scegli una destinazione locale.")?;
                    let bytes=pixbuf.save_to_bufferv("png",&[]).map_err(|_|"Impossibile codificare l’immagine.")?;
                    save_new(&path,&bytes)
                })();
                status.set_text(&match result{Ok(())=>"Cattura salvata.".into(),Err(e)=>e});
            }
            retained.borrow_mut().take();
            chooser.destroy();
        });
        *pending_save.borrow_mut()=Some(chooser.clone());chooser.show();
    });
    let s=state.clone();let picture_c=picture.clone();let area_c=area.clone();let status_c=status.clone();
    let (crop_c,copy_c,save_c,reset_c)=(crop.clone(),copy.clone(),save.clone(),reset.clone());
    let parent=window.clone();let selector=picker.clone();let capture_cancel=cancel.clone();
    capture.connect_clicked(move |button|{
        let Some(source)=sources.get(selector.selected() as usize).cloned()else{return;};
        if !matches!(source,Source::Portal(_)) && !screen_size_allowed(){
            status_c.set_text("Configurazione schermi oltre il limite di cattura locale.");return;
        }
        if let Source::Monitor(rect)=source{
            if !monitors().contains(&rect){status_c.set_text("Configurazione schermi cambiata. Riapri Cattura schermo.");return;}
        }
        button.set_sensitive(false);selector.set_sensitive(false);status_c.set_text("Cattura in corso…");
        // Hide this tool before capture. One request per explicit button
        // click, no capture on launch, no recurring timer or service.
        parent.set_visible(false);
        let (tx,rx)=mpsc::sync_channel(1);
        let cancelled=capture_cancel.clone();
        thread::spawn(move ||{
            thread::sleep(Duration::from_millis(200));
            let result=match source{Source::Portal(target)=>portal(target,&cancelled),source=>direct(source,&cancelled)};
            let _=tx.send(result);
        });
        let (button,selector,parent)=(button.clone(),selector.clone(),parent.clone());
        let s=s.clone();let picture=picture_c.clone();let area=area_c.clone();let status=status_c.clone();
        let (crop,copy,save,reset)=(crop_c.clone(),copy_c.clone(),save_c.clone(),reset_c.clone());
        let cancelled=capture_cancel.clone();
        glib::timeout_add_local(Duration::from_millis(50),move ||{
            if cancelled.load(Ordering::Acquire){return glib::ControlFlow::Break;}
            let result=match rx.try_recv(){
                Ok(result)=>result,
                Err(mpsc::TryRecvError::Empty)=>return glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected)=>Err("Cattura interrotta.".into())
            };
            let decoded=result.and_then(|bytes|{
                let (w,h)=png_dimensions(&bytes)?;
                let pixbuf=Pixbuf::from_read(Cursor::new(bytes)).map_err(|_|"Immagine PNG non leggibile.".to_owned())?;
                if pixbuf.width()!=w||pixbuf.height()!=h{return Err("Dimensione immagine incoerente.".into());}
                Ok(pixbuf)
            });
            match decoded{
                Ok(pixbuf)=>{
                    status.set_text(&format!("Cattura acquisita · {}×{} px",pixbuf.width(),pixbuf.height()));
                    *s.borrow_mut()=ImageState{original:Some(pixbuf.clone()),current:Some(pixbuf),selection:None,drag_start:None};
                }
                Err(message)=>status.set_text(&message),
            }
            show_image(&picture,&s.borrow());area.queue_draw();
            controls_enabled(&s.borrow(),&crop,&copy,&save,&reset);
            button.set_sensitive(true);selector.set_sensitive(true);parent.present();
            glib::ControlFlow::Break
        });
    });
    window.present();
}

pub fn run()->glib::ExitCode{
    // Separate application instance and normal toplevel, not a Start popup.
    // Pass no capture options from argv: only the visible user action can
    // begin capture.
    let app=gtk::Application::builder().application_id("org.melaniadesktop.Screenshot").build();
    app.connect_activate(build);app.run_with_args(&["melania-screenshot"])
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn region_selection_and_limits(){
        assert_eq!(parse_region(b"-640,0 640x480\n"),Some(Rect{x:-640,y:0,w:640,h:480}));
        assert!(parse_region(b"0,0 999999x9").is_none());
        assert!(parse_region(b"0,0 2x2;command").is_none());
        assert!(parse_region(b"2147483647,0 2x2").is_none());
    }
    #[test]fn crop_handles_letterbox_clamp_and_reverse(){
        assert_eq!(crop_rect((100.0,150.0),(300.0,250.0),(400.0,400.0),(800,400)),
            Some(Rect{x:200,y:100,w:400,h:200}));
        assert_eq!(crop_rect((400.0,400.0),(-100.0,-100.0),(400.0,400.0),(800,400)),
            Some(Rect{x:0,y:0,w:800,h:400}));
        assert!(crop_rect((0.0,0.0),(400.0,60.0),(400.0,400.0),(800,400)).is_none());
    }
    #[test]fn rejects_malformed_and_oversized_png_before_decoder(){
        let mut header=vec![0u8;33];header[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR");
        header[16..20].copy_from_slice(&640u32.to_be_bytes());header[20..24].copy_from_slice(&480u32.to_be_bytes());
        assert_eq!(png_dimensions(&header).unwrap(),(640,480));
        header[16..20].copy_from_slice(&u32::MAX.to_be_bytes());assert!(png_dimensions(&header).is_err());
        assert!(png_dimensions(b"not png").is_err());
    }
    #[test]fn save_never_overwrites_or_follows_destination(){
        let root=std::env::temp_dir().join(format!("melania-shot-test-{}",std::process::id()));
        let _=fs::remove_dir_all(&root);fs::create_dir(&root).unwrap();
        let path=root.join("first.png");save_new(&path,b"first").unwrap();
        assert!(save_new(&path,b"second").is_err());assert_eq!(fs::read(&path).unwrap(),b"first");
        let link=root.join("link.png");std::os::unix::fs::symlink(&path,&link).unwrap();
        assert!(save_new(&link,b"second").is_err());assert_eq!(fs::read(&path).unwrap(),b"first");
        fs::remove_dir_all(root).unwrap();
    }
}
