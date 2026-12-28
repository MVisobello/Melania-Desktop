//! Per-output background layers. The original interactive desktop layer remains
//! compositor-assigned, including its single icon grid. Secondary layers never
//! duplicate icons or change the panel / lock-screen role.
use gtk::{self,gdk,gdk_pixbuf::Pixbuf,gio,prelude::*};
use gtk::{Application,ApplicationWindow,Picture};
use gtk4_layer_shell::{Edge,Layer,LayerShell};
use melania_config::{Preferences,output_wallpapers::{self as config,Mode,Rect}};
use std::{cell::Cell,rc::Rc,path::{Path,PathBuf},time::{Duration,Instant}};

struct Secondary {
    monitor:gdk::Monitor,window:ApplicationWindow,picture:Picture,
    entered:Rc<Cell<bool>>,created:Instant
}
impl Drop for Secondary {fn drop(&mut self){self.window.close();}}
#[derive(Clone,Debug,PartialEq,Eq)]
struct Output {monitor:gdk::Monitor,key:Option<String>,rect:Rect}
fn outputs(display:&gdk::Display)->Vec<Output>{
    let model=display.monitors();
    let mut list=Vec::new();
    for index in 0..model.n_items().min(config::MAX_OUTPUTS as u32){
        let Some(monitor)=model.item(index).and_then(|item|item.downcast::<gdk::Monitor>().ok()) else {continue};
        if !monitor.is_valid(){continue;}
        let g=monitor.geometry();
        let rect=Rect{x:g.x(),y:g.y(),width:g.width(),height:g.height()};
        if rect.valid(){list.push(Output{key:config::monitor_key(&monitor),monitor,rect});}
    }
    // Never use duplicate output identities. The common image remains safe.
    for index in 0..list.len(){
        if let Some(key)=list[index].key.clone(){
            if list.iter().filter(|o|o.key.as_ref()==Some(&key)).count()>1 {
                for o in &mut list{if o.key.as_ref()==Some(&key){o.key=None;}}
            }
        }
    }
    list
}
fn secondary(app:&Application, monitor:&gdk::Monitor)->Secondary{
    let window=ApplicationWindow::builder().application(app).title("Sfondo Melania")
        .decorated(false).default_width(1).default_height(1).build();
    window.init_layer_shell();
    window.set_namespace(Some("melania-wallpaper"));
    window.set_layer(Layer::Background);
    window.set_monitor(Some(monitor));
    for edge in [Edge::Top,Edge::Bottom,Edge::Left,Edge::Right]{window.set_anchor(edge,true);}
    window.set_exclusive_zone(-1);
    let picture=Picture::new();
    picture.set_can_shrink(true);
    picture.set_can_target(false);
    window.set_child(Some(&picture));
    // wl_surface enter/leave (via GDK) describes actual presentation on the
    // requested output; wl_output alone can include disabled connectors.
    // Avoid a persistent output-management client, which can expose old
    // compositor bugs when custom display modes are re-enabled.
    let entered=Rc::new(Cell::new(false));
    let state=entered.clone();
    let target=monitor.clone();
    window.connect_realize(move |window|{
        if let Some(surface)=window.surface(){
            let state_on=state.clone();let target_on=target.clone();
            surface.connect_enter_monitor(move |_,output|{
                if output==&target_on{state_on.set(true);}
            });
            let state_off=state.clone();let target_off=target.clone();
            surface.connect_leave_monitor(move |_,output|{
                if output==&target_off{state_off.set(false);}
            });
        }
    });
    let vanished=entered.clone();
    window.connect_unrealize(move |_|vanished.set(false));
    window.present();
    Secondary{monitor:monitor.clone(),window,picture,entered,created:Instant::now()}
}
fn admitted(path:&Path)->bool{
    path.is_absolute()&&std::fs::metadata(path).is_ok_and(|m|m.is_file()&&m.len()<=40_000_000)&&
        Pixbuf::file_info(path).is_some_and(|(_,w,h)|w>0&&h>0&&w<=8192&&h<=8192&&i64::from(w)*i64::from(h)<=32_000_000)
}
fn path_for(output:&Output,prefs:&Preferences,options:&config::OutputWallpapers)->PathBuf{
    if std::env::var_os("MELANIA_WALLPAPER").is_none()&&options.mode==Mode::PerOutput {
        if let Some(path)=output.key.as_ref().and_then(|key|options.images.get(key)).map(PathBuf::from){
            if admitted(&path){return path;}
        }
    }
    super::wallpaper_path(prefs)
}
fn ordinary(picture:&Picture,path:&Path,prefs:&Preferences){
    picture.set_content_fit(super::wallpaper_fit(&prefs.desktop_wallpaper_fit));
    if admitted(path){picture.set_file(Some(&gio::File::for_path(path)));}
    else{picture.set_paintable(None::<&gdk::Paintable>);}
}
fn span_tile(source:&Pixbuf,rect:Rect,union:Rect,fit:&str)->Option<gdk::Texture>{
    // Render only the region belonging to this output; never allocate a giant
    // virtual desktop canvas. All tiles share the same logical transform.
    let (sx,sy,ox,oy)=config::span_transform(union,(source.width(),source.height()),fit)?;
    let dest=Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb,false,8,rect.width,rect.height)?;
    dest.fill(0x102b4dff);
    let xoff=ox-f64::from(rect.x);let yoff=oy-f64::from(rect.y);
    let x0=(xoff.ceil() as i32).clamp(0,rect.width);
    let y0=(yoff.ceil() as i32).clamp(0,rect.height);
    let x1=((xoff+f64::from(source.width())*sx).floor() as i32).clamp(0,rect.width);
    let y1=((yoff+f64::from(source.height())*sy).floor() as i32).clamp(0,rect.height);
    if x1>x0&&y1>y0 {
        source.composite(&dest,x0,y0,x1-x0,y1-y0,xoff,yoff,sx,sy,gtk::gdk_pixbuf::InterpType::Bilinear,255);
    }
    Some(gdk::Texture::for_pixbuf(&dest))
}
fn render(picture:&Picture,output:&Output,prefs:&Preferences,options:&config::OutputWallpapers,span:Option<(&Pixbuf,Rect)>){
    if let Some((source,union))=span{
        if let Some(tile)=span_tile(source,output.rect,union,&prefs.desktop_wallpaper_fit){
            picture.set_content_fit(gtk::ContentFit::Fill);
            picture.set_paintable(Some(&tile));
            return;
        }
    }
    ordinary(picture,&path_for(output,prefs,options),prefs);
}
/// Only the regular labwc session admits extra background layers. The current
/// experimental retained native path explicitly allows one primary desktop;
/// don't attempt unsupported additional surfaces there.
pub fn supported()->bool{std::env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()==Ok("labwc")}
pub fn install(app:&Application,primary:&ApplicationWindow,primary_picture:&Picture){
    if !supported(){return;}
    let Some(display)=gdk::Display::default()else{return;};
    let weak_app=app.downgrade();
    let weak_primary=primary.downgrade();
    let weak_picture=primary_picture.downgrade();
    let mut extra:Vec<Secondary>=Vec::new();
    let mut fallback=None;
    let mut last=None;
    gtk::glib::timeout_add_local(Duration::from_millis(650),move||{
        let (Some(app),Some(primary),Some(picture))=(weak_app.upgrade(),weak_primary.upgrade(),weak_picture.upgrade())else{return gtk::glib::ControlFlow::Break;};
        let mut list=outputs(&display);
        let prefs=melania_config::load().unwrap_or_default();
        let options=config::load().unwrap_or_default();
        let common_signature=(prefs.desktop_wallpaper.clone(),prefs.desktop_wallpaper_fit.clone());
        let current=primary.surface().and_then(|s|display.monitor_at_surface(&s));
        // Keep one inert secondary surface for each connected non-primary
        // monitor, even while disabled. Its enter/leave events are how we
        // discover enabled topology without issuing display configuration.
        extra.retain(|background|current.as_ref()!=Some(&background.monitor)
            &&list.iter().any(|o|o.monitor==background.monitor)
            &&(background.window.is_visible()||background.created.elapsed()<Duration::from_secs(3)));
        for output in list.iter().filter(|o|current.as_ref()!=Some(&o.monitor)){
            if !extra.iter().any(|existing|existing.monitor==output.monitor){
                extra.push(secondary(&app,&output.monitor));
            }
        }
        list.retain(|output|current.as_ref()==Some(&output.monitor)
            ||extra.iter().any(|background|background.monitor==output.monitor&&background.entered.get()));
        let primary_output=current.as_ref().and_then(|current|list.iter().find(|o|&o.monitor==current));
        if primary_output.is_none(){
            // During a topology transition retain the original interactive
            // layer with its common wallpaper and no stale panorama slice.
            if fallback.as_ref()!=Some(&common_signature){
                ordinary(&picture,&super::wallpaper_path(&prefs),&prefs);
                fallback=Some(common_signature);
            }
            last=None;
            return gtk::glib::ControlFlow::Continue;
        }
        fallback=None;
        let primary_output=primary_output.expect("matched active output");
        let current=primary_output.monitor.clone();
        // Use the compositor-assigned surface monitor, not index 0.
        let signature=(list.clone(),current,prefs.desktop_wallpaper.clone(),prefs.desktop_wallpaper_fit.clone(),options.clone());
        if last.as_ref()==Some(&signature){return gtk::glib::ControlFlow::Continue;}
        last=Some(signature);
        let bounds=config::bounds(&list.iter().map(|o|o.rect).collect::<Vec<_>>());
        let common=super::wallpaper_path(&prefs);
        let span=if options.mode==Mode::Span&&bounds.is_some()&&admitted(&common){
            Pixbuf::from_file(&common).ok().zip(bounds)
        }else{None};
        let span=span.as_ref().map(|(image,bounds)|(image,*bounds));
        render(&picture,primary_output,&prefs,&options,span);
        for background in &extra{
            if let Some(output)=list.iter().find(|o|o.monitor==background.monitor){
                render(&background.picture,output,&prefs,&options,span);
            }
        }
        if std::env::var_os("MELANIA_SMOKE_OUTPUT_WALLPAPERS").is_some(){
            // Diagnostics reveal actual compositor-provided names and geometry
            // to isolated tests; no preferences or image paths printed.
            for output in &list{
                eprintln!("MELANIA_WALLPAPER_OUTPUT connector={} key={} x={} y={} w={} h={} primary={}",
                    output.monitor.connector().as_deref().unwrap_or("-"),output.key.as_deref().unwrap_or("-"),
                    output.rect.x,output.rect.y,output.rect.width,output.rect.height,output.monitor==primary_output.monitor);
            }
            eprintln!("MELANIA_WALLPAPER_MODE={:?} outputs={} span={}",options.mode,list.len(),span.is_some());
        }
        gtk::glib::ControlFlow::Continue
    });
}
