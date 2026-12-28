//! Read-only archive tabs and explicit, cancellable ZIP operations.
//! Only private, verified local paths enter the archive worker. Opening a
//! ZIP never extracts or executes any of its members.
use gtk::{gio,glib,Align,Box as GtkBox,Button,Entry,Image,Label,ListBox,Orientation,ScrolledWindow};
use gtk::prelude::*;
use melania_files_core::zip_archive::{self,ArchiveIndex,Row};
use std::{cell::{Cell,RefCell},io,path::{Path,PathBuf},rc::Rc,
    sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};

const PREFIX:&str="melania-zip:";
const PAGE:usize=200;
pub fn is_zip(path:&Path)->bool{
    path.extension().and_then(|ext|ext.to_str()).is_some_and(|ext|ext.eq_ignore_ascii_case("zip"))
}
pub fn uri(path:&Path)->String{format!("{PREFIX}{}",gio::File::for_path(path).uri())}
pub fn path_from_uri(value:&str)->Option<PathBuf>{
    let file=value.strip_prefix(PREFIX)?;
    if !file.starts_with("file:///"){return None;}
    gio::File::for_uri(file).path().filter(|path|path.is_absolute()&&is_zip(path))
}
fn marker(record:&str){
    if std::env::var_os("MELANIA_SMOKE_FILES_ZIP").is_some(){
        use std::io::Write;
        let _=std::io::stderr().lock().write_all(format!("{record}\n").as_bytes());
    }
}

fn worker<T:Send+'static>(cancel:Arc<AtomicBool>,
    work:impl FnOnce(&AtomicBool)->io::Result<T>+Send+'static,
    done:impl FnOnce(io::Result<T>)+'static){
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{let _=tx.send(work(&cancel));});
    let mut done=Some(done);
    glib::timeout_add_local(Duration::from_millis(45),move ||{
        match rx.try_recv(){
            Ok(result)=>{if let Some(done)=done.take(){done(result);}glib::ControlFlow::Break}
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                if let Some(done)=done.take(){done(Err(io::Error::other("Operazione ZIP interrotta")));}glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
        }
    });
}
type Operation=Box<dyn FnOnce(PathBuf,&AtomicBool)->io::Result<()>+Send>;
/// An absolute, NEW path is approved in this modal before the worker writes.
/// Cancel during work is cooperative. Result never launches the extracted file.
fn operation(parent:Option<&gtk::Window>,title:&str,description:&str,default:PathBuf,
    zip_output:bool,work:Operation,status:Label){
    let dialog=gtk::Window::builder().title(title).default_width(550).modal(true).build();
    if let Some(parent)=parent{dialog.set_transient_for(Some(parent));}
    let body=GtkBox::new(Orientation::Vertical,12);
    body.set_margin_top(16);body.set_margin_bottom(16);body.set_margin_start(16);body.set_margin_end(16);
    let explanation=Label::new(Some(description));explanation.set_wrap(true);explanation.set_xalign(0.);
    body.append(&explanation);
    let destination=Entry::new();destination.set_text(&default.to_string_lossy());destination.set_hexpand(true);
    destination.set_tooltip_text(Some("Percorso assoluto di una destinazione nuova"));
    body.append(&destination);
    let progress=Label::new(Some("Nessuna sovrascrittura. Gli originali restano intatti."));
    progress.set_wrap(true);progress.set_xalign(0.);body.append(&progress);
    let row=GtkBox::new(Orientation::Horizontal,8);row.set_halign(Align::End);
    let cancel=Button::with_label("Annulla");let confirm=Button::with_label(if zip_output{"Comprimi"}else{"Estrai"});
    confirm.add_css_class("suggested-action");
    row.append(&cancel);row.append(&confirm);body.append(&row);dialog.set_child(Some(&body));
    let stop=Arc::new(AtomicBool::new(false));
    let running=Rc::new(Cell::new(false));
    let job=Rc::new(RefCell::new(Some(work)));
    let stop_close=stop.clone();let running_close=running.clone();let progress_close=progress.clone();
    dialog.connect_close_request(move |_|{
        if running_close.get(){stop_close.store(true,Ordering::Release);progress_close.set_text("Annullamento in corso…");glib::Propagation::Stop}
        else{glib::Propagation::Proceed}
    });
    let weak=dialog.downgrade();let stop_cancel=stop.clone();let running_cancel=running.clone();
    let progress_cancel=progress.clone();
    cancel.connect_clicked(move |_|{
        if running_cancel.get(){stop_cancel.store(true,Ordering::Release);progress_cancel.set_text("Annullamento in corso…");}
        else if let Some(dialog)=weak.upgrade(){dialog.close();}
    });
    let weak=dialog.downgrade();let entry=destination.clone();
    confirm.connect_clicked(move |button|{
        if running.get(){return;}
        let path=PathBuf::from(entry.text().as_str());
        if !path.is_absolute()||path.file_name().is_none()||(zip_output&&!is_zip(&path)){
            progress.set_text("Indica un percorso assoluto valido per una nuova destinazione ZIP o cartella.");return;
        }
        let Some(work)=job.borrow_mut().take()else{return;};
        let Some(dialog)=weak.upgrade()else{return;};
        running.set(true);button.set_sensitive(false);entry.set_sensitive(false);
        progress.set_text("Operazione in corso…");
        let done_running=running.clone();let done_progress=progress.clone();let done_status=status.clone();
        let done_cancel=cancel.clone();
        let done_dialog=dialog.clone();
        worker(stop.clone(),move |stop|work(path,stop),move |result|{
            done_running.set(false);
            match result{
                Ok(())=>{
                    super::history_ui::invalidate();
                    done_status.set_text(if zip_output{"Archivio ZIP creato."}else{"Estrazione completata."});
                    marker(if zip_output{"MELANIA_ZIP_COMPRESS_REAL=PASS"}else{"MELANIA_ZIP_EXTRACT_REAL=PASS"});
                    done_dialog.close();
                }
                Err(error)=>{
                    let message=format!("Operazione non completata: {error}");
                    done_status.set_text(&message);done_progress.set_text(&message);done_cancel.set_label("Chiudi");
                    marker("MELANIA_ZIP_OPERATION_REFUSED");
                }
            }
        });
    });
    let activate=confirm.downgrade();destination.connect_activate(move |_|if let Some(button)=activate.upgrade(){button.emit_clicked();});
    dialog.present();destination.grab_focus();destination.select_region(0,-1);
    marker(&format!("MELANIA_ZIP_DIALOG_READY compression={zip_output}"));
}
fn parent(widget:&impl IsA<gtk::Widget>)->Option<gtk::Window>{
    widget.root().and_then(|root|root.downcast::<gtk::Window>().ok())
}
pub fn compress_selection(browser:&super::Browser){
    let sources:Vec<_>=browser.selected_paths.borrow().iter().cloned().collect();
    if sources.is_empty(){return;}
    let leaf=if sources.len()==1{
        sources[0].file_name().map(|name|format!("{}.zip",name.to_string_lossy())).unwrap_or("Archivio.zip".into())
    }else{"Archivio.zip".into()};
    let output=browser.current.borrow().join(leaf);
    operation(parent(&browser.status).as_ref(),"Comprimi in ZIP",
        &format!("Comprimi {} elementi in un nuovo archivio ZIP.",sources.len()),output,true,
        Box::new(move |out,stop|zip_archive::compress(&sources,&out,stop)),browser.status.clone());
}
fn extract_archive(path:PathBuf,index:Option<Arc<ArchiveIndex>>,selection:Vec<PathBuf>,status:Label){
    let stem=path.file_stem().unwrap_or_default().to_string_lossy();
    let output=path.with_file_name(format!("{stem}-estratto"));
    let description=if selection.is_empty(){"Estrai l'intero archivio in una nuova cartella.".to_string()}
        else{format!("Estrai {} elementi selezionati in una nuova cartella.",selection.len())};
    operation(parent(&status).as_ref(),"Estrai da ZIP",&description,output,false,
        Box::new(move |out,stop|{
            let index=match index{Some(index)=>index,None=>Arc::new(zip_archive::inspect(&path,stop)?)};
            zip_archive::extract(&path,&index,&out,&selection,stop)
        }),status);
}
pub fn extract_selection(browser:&super::Browser){
    let paths=browser.selected_paths.borrow();
    if paths.len()!=1{return;}
    let Some(path)=paths.iter().next().filter(|path|is_zip(path)).cloned()else{return;};
    drop(paths);
    extract_archive(path,None,Vec::new(),browser.status.clone());
}

struct ArchiveTab{
    file:PathBuf,index:RefCell<Option<Arc<ArchiveIndex>>>,prefix:RefCell<PathBuf>,page:Cell<usize>,
    visible:RefCell<Vec<Row>>,list:ListBox,location:Label,status:Label,up:Button,
    prev:Button,next:Button,all:Button,selected:Button,scroll:ScrolledWindow,
    cancel:Arc<AtomicBool>,closed:Cell<bool>,
}
impl ArchiveTab{
    fn render(&self){
        let Some(index)=self.index.borrow().clone()else{return;};
        let prefix=self.prefix.borrow().clone();
        let children=index.children(&prefix);
        let count=children.len();
        let page=self.page.get().min(count.saturating_sub(1)/PAGE);self.page.set(page);
        let start=page*PAGE;
        let rows:Vec<_>=children.into_iter().skip(start).take(PAGE).collect();
        while let Some(child)=self.list.first_child(){self.list.remove(&child);}
        for entry in &rows{
            let row=GtkBox::new(Orientation::Horizontal,9);
            row.add_css_class("files-list-row-content");
            let icon=Image::from_icon_name(super::entry_icon(&entry.path,entry.directory));icon.set_pixel_size(28);
            row.append(&icon);
            let name=Label::new(Some(&entry.path.file_name().unwrap_or_default().to_string_lossy()));
            name.set_xalign(0.);name.set_hexpand(true);name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&name);
            let size=Label::new(Some(&entry.size.map(super::human_size).unwrap_or_default()));
            size.set_width_chars(12);size.set_xalign(1.);row.append(&size);
            let typ=Label::new(Some(if entry.directory{"Cartella"}else{"File"}));
            typ.set_width_chars(12);typ.set_xalign(0.);row.append(&typ);
            let item=gtk::ListBoxRow::new();item.set_child(Some(&row));item.add_css_class("files-list-row");
            self.list.append(&item);
        }
        *self.visible.borrow_mut()=rows;
        let archive=self.file.file_name().unwrap_or_default().to_string_lossy();
        self.location.set_text(&if prefix.as_os_str().is_empty(){archive.into_owned()}
            else{format!("{archive}  ›  {}",prefix.display())});
        self.status.set_text(&format!("{count} elementi · sola lettura · pagina {}/{}",page+1,count.saturating_sub(1)/PAGE+1));
        self.up.set_sensitive(!prefix.as_os_str().is_empty());self.prev.set_sensitive(page>0);
        self.next.set_sensitive((page+1)*PAGE<count);self.all.set_sensitive(true);
        self.selected.set_sensitive(false);self.scroll.vadjustment().set_value(0.);
        marker(&format!("MELANIA_ZIP_TAB_RENDER depth={} count={count}",prefix.components().count()));
        if std::env::var_os("MELANIA_SMOKE_FILES_ZIP").is_some(){
            let list=self.list.downgrade();let all=self.all.downgrade();let selected=self.selected.downgrade();let up=self.up.downgrade();
            glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                if let Some(list)=list.upgrade(){
                    if let Some(window)=list.root().and_then(|r|r.downcast::<gtk::Window>().ok()){
                        let mut controls=Vec::new();
                        if let Some(widget)=all.upgrade(){controls.push(("all",widget.upcast::<gtk::Widget>()));}
                        if let Some(widget)=selected.upgrade(){controls.push(("selected",widget.upcast::<gtk::Widget>()));}
                        if let Some(widget)=up.upgrade(){controls.push(("up",widget.upcast::<gtk::Widget>()));}
                        if let Some(row)=list.row_at_index(0){controls.push(("row0",row.upcast::<gtk::Widget>()));}
                        for (name,widget) in controls{
                            if let Some(rect)=widget.compute_bounds(&window){
                                marker(&format!("MELANIA_ZIP_CONTROL {name} {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32));
                            }
                        }
                    }
                }
            });
        }
    }
    fn selection(&self)->Vec<PathBuf>{
        let rows=self.visible.borrow();
        self.list.selected_rows().iter().filter_map(|row|rows.get(row.index() as usize).map(|row|row.path.clone())).collect()
    }
    fn extract(&self,selected:bool){
        let Some(index)=self.index.borrow().clone()else{return;};
        let selection=if selected{self.selection()}else{Vec::new()};
        if selected&&selection.is_empty(){return;}
        extract_archive(self.file.clone(),Some(index),selection,self.status.clone());
    }
}
pub fn create(file:PathBuf)->GtkBox{
    let root=GtkBox::new(Orientation::Vertical,0);
    let toolbar=GtkBox::new(Orientation::Horizontal,6);toolbar.add_css_class("files-win11-navigation");
    let up=super::navigation_icon_button("go-up-symbolic","Cartella superiore nell'archivio");
    let location=Label::new(Some(&file.file_name().unwrap_or_default().to_string_lossy()));
    location.add_css_class("files-win11-address");location.set_hexpand(true);location.set_xalign(0.);
    location.set_ellipsize(gtk::pango::EllipsizeMode::End);
    toolbar.append(&up);toolbar.append(&location);root.append(&toolbar);
    let actions=GtkBox::new(Orientation::Horizontal,6);actions.add_css_class("files-win11-commandbar");
    let all=super::file_command_button("Estrai tutto","archive-extract-symbolic","Estrai tutto in una nuova cartella",true);
    let selected=super::file_command_button("Estrai selezione","archive-extract-symbolic","Estrai gli elementi selezionati",true);
    let note=Label::new(Some("Archivio ZIP · sola lettura"));note.set_hexpand(true);note.set_xalign(1.);
    actions.append(&all);actions.append(&selected);actions.append(&note);root.append(&actions);
    let headings=GtkBox::new(Orientation::Horizontal,9);headings.add_css_class("files-list-header");
    for (name,width,expand) in [("Nome",0,true),("Dimensione",12,false),("Tipo",12,false)]{
        let label=Label::new(Some(name));label.set_xalign(0.);label.set_width_chars(width);label.set_hexpand(expand);headings.append(&label);
    }
    root.append(&headings);
    let scroll=ScrolledWindow::new();scroll.set_vexpand(true);scroll.add_css_class("files-grid");
    let list=ListBox::new();list.add_css_class("files-archive-list");list.set_selection_mode(gtk::SelectionMode::Multiple);list.set_activate_on_single_click(false);
    scroll.set_child(Some(&list));root.append(&scroll);
    let footer=GtkBox::new(Orientation::Horizontal,6);footer.add_css_class("files-footer");
    let status=Label::new(Some("Lettura della directory ZIP…"));status.set_hexpand(true);status.set_xalign(0.);
    let prev=Button::with_label("‹");let next=Button::with_label("›");
    prev.set_tooltip_text(Some("Pagina precedente"));next.set_tooltip_text(Some("Pagina successiva"));
    footer.append(&status);footer.append(&prev);footer.append(&next);root.append(&footer);
    for button in [&up,&prev,&next,&all,&selected]{button.set_sensitive(false);}
    let cancel=Arc::new(AtomicBool::new(false));
    let state=Rc::new(ArchiveTab{file:file.clone(),index:RefCell::new(None),prefix:RefCell::new(PathBuf::new()),
        page:Cell::new(0),visible:RefCell::new(Vec::new()),list:list.clone(),location,status,
        up:up.clone(),prev:prev.clone(),next:next.clone(),all:all.clone(),selected:selected.clone(),
        scroll,cancel:cancel.clone(),closed:Cell::new(false)});
    let closing=state.clone();
    root.connect_unrealize(move |_|{closing.closed.set(true);closing.cancel.store(true,Ordering::Release);});
    let weak=Rc::downgrade(&state);
    up.connect_clicked(move |_|if let Some(state)=weak.upgrade(){
        let parent=state.prefix.borrow().parent().map(Path::to_path_buf).unwrap_or_default();
        *state.prefix.borrow_mut()=parent;state.page.set(0);state.render();
    });
    let weak=Rc::downgrade(&state);prev.connect_clicked(move |_|if let Some(s)=weak.upgrade(){s.page.set(s.page.get().saturating_sub(1));s.render();});
    let weak=Rc::downgrade(&state);next.connect_clicked(move |_|if let Some(s)=weak.upgrade(){s.page.set(s.page.get()+1);s.render();});
    let weak=Rc::downgrade(&state);all.connect_clicked(move |_|if let Some(s)=weak.upgrade(){s.extract(false);});
    let weak=Rc::downgrade(&state);selected.connect_clicked(move |_|if let Some(s)=weak.upgrade(){s.extract(true);});
    let weak=Rc::downgrade(&state);list.connect_selected_rows_changed(move |_|if let Some(s)=weak.upgrade(){s.selected.set_sensitive(!s.selection().is_empty());});
    let weak=Rc::downgrade(&state);list.connect_row_activated(move |_,row|if let Some(s)=weak.upgrade(){
        let entry=s.visible.borrow().get(row.index() as usize).cloned();
        if let Some(entry)=entry{
            if entry.directory{*s.prefix.borrow_mut()=entry.path;s.page.set(0);s.render();}
            else{s.status.set_text("Per aprire un file, estrailo prima in una cartella.");}
        }
    });
    let weak=Rc::downgrade(&state);
    worker(cancel,move |stop|zip_archive::inspect(&file,stop),move |result|{
        if let Some(state)=weak.upgrade(){
            if state.closed.get(){return;}
            match result{
                Ok(index)=>{super::recent_tab::record(&state.file);*state.index.borrow_mut()=Some(Arc::new(index));state.render();}
                Err(error)=>state.status.set_text(&format!("Archivio non apribile: {error}")),
            }
        }
    });
    root
}
