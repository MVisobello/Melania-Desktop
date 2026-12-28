//! Actual local transfer review. No mutation before explicit choices and
//! no overwrite/replace option. All filesystem inspection and work is off GTK.
use gtk::{glib,prelude::*,Align,Box as GtkBox,Button,CheckButton,Entry,Label,Orientation,ScrolledWindow};
use melania_transfer::{self as transfer,conflicts::{self,Choice,Outcome,Plan,Review},SourceIdentity};
use std::{cell::{Cell,RefCell},path::PathBuf,rc::Rc,
    sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};

pub enum Result{Reviewed(Outcome),Aborted}
enum Prepared{Direct(Plan),Conflict(Review)}
type Completion=Rc<RefCell<Option<Box<dyn FnOnce(Result)>>>>;
fn mark(record:&str){
    if std::env::var_os("MELANIA_SMOKE_FILES_CONFLICTS").is_some(){
        use std::io::Write;
        let _=std::io::stderr().lock().write_all(format!("{record}\n").as_bytes());
    }
}
fn finish(browser:&super::Browser,done:&Completion,result:Result){
    browser.active_job.borrow_mut().take();
    browser.transfer_progress.set_visible(false);browser.transfer_progress.set_text(None);browser.transfer_cancel.set_visible(false);
    browser.transfer_cancel.set_label("Annulla copia");
    let callback=done.borrow_mut().take();
    if let Some(callback)=callback{callback(result);}
}
pub fn summary(result:&Outcome,moving:bool)->String{
    let suffix=if let Some(error)=&result.error{format!(" · Interrotto: {error}")}
        else if result.cancelled{" · Annullato".to_owned()}
        else if result.removable_synced{" · Scrittura sincronizzata; espelli prima di scollegare".to_owned()}else{String::new()};
    format!("{}: {} completati, {} saltati, {} restanti{}.",
        if moving{"Spostamento"}else{"Copia"},result.completed.len(),result.skipped.len(),result.remaining.len(),suffix)
}
pub fn start(browser:&super::Browser,sources:Vec<PathBuf>,target:PathBuf,moving:bool,
    expected:Option<Vec<SourceIdentity>>,done:impl FnOnce(Result)+'static){
    if browser.active_job.borrow().is_some(){
        browser.status.set_text("Attendi o annulla il trasferimento in corso.");done(Result::Aborted);return;
    }
    let completion:Completion=Rc::new(RefCell::new(Some(Box::new(done))));
    let cancel=Arc::new(AtomicBool::new(false));
    *browser.active_job.borrow_mut()=Some(cancel.clone());
    browser.transfer_progress.set_visible(true);browser.transfer_progress.pulse();
    browser.transfer_cancel.set_visible(true);browser.transfer_cancel.set_label("Annulla operazione");
    browser.status.set_text("Controllo dei nomi nella destinazione…");
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move ||{
        let result=conflicts::review(&sources,&target,moving).and_then(|review|{
            if expected.as_ref().is_some_and(|expected|!review.matches_expected(expected)){
                Err(std::io::Error::other("Un elemento raccolto è stato modificato. Raccoglilo di nuovo."))
            }else if review.has_conflicts(){Ok(Prepared::Conflict(review))}
            else{review.resolve(&vec![Choice::Normal;review.rows.len()]).map(Prepared::Direct)}
        });
        let _=tx.send(result);
    });
    let state=browser.clone();
    glib::timeout_add_local(Duration::from_millis(60),move ||{
        if cancel.load(Ordering::Acquire){
            finish(&state,&completion,Result::Aborted);state.status.set_text("Trasferimento annullato.");
            return glib::ControlFlow::Break;
        }
        match rx.try_recv(){
            Ok(Ok(prepared))=>{
                match prepared{
                    Prepared::Conflict(review)=>show_dialog(&state,review,cancel.clone(),completion.clone()),
                    Prepared::Direct(plan)=>execute(&state,plan,cancel.clone(),completion.clone(),false),
                }
                glib::ControlFlow::Break
            },
            Ok(Err(error))=>{finish(&state,&completion,Result::Aborted);state.status.set_text(&format!("Trasferimento non avviato: {error}"));glib::ControlFlow::Break},
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{finish(&state,&completion,Result::Aborted);state.status.set_text("Controllo destinazione interrotto.");glib::ControlFlow::Break},
            Err(std::sync::mpsc::TryRecvError::Empty)=>{state.transfer_progress.pulse();glib::ControlFlow::Continue},
        }
    });
}
struct ChoiceControl{index:usize,keep:CheckButton,rename_toggle:CheckButton,rename:Entry}
fn show_dialog(browser:&super::Browser,review:Review,cancel:Arc<AtomicBool>,done:Completion){
    let review=Rc::new(review);
    let dialog=gtk::Window::builder().title("Conflitti di trasferimento — Melania Files")
        .default_width(620).default_height(440).modal(true).build();
    if let Some(parent)=browser.status.root().and_then(|r|r.downcast::<gtk::Window>().ok()){dialog.set_transient_for(Some(&parent));}
    let body=GtkBox::new(Orientation::Vertical,12);
    body.set_margin_top(16);body.set_margin_bottom(16);body.set_margin_start(16);body.set_margin_end(16);
    let count=review.rows.iter().filter(|row|row.conflict).count();
    let heading=Label::new(Some(&format!("{count} {} nella destinazione",if count==1{"nome già occupato"}else{"nomi già occupati"})));
    heading.set_xalign(0.);heading.add_css_class("title-3");body.append(&heading);
    let note=Label::new(Some("Scegli cosa fare per ogni elemento. Nessun file esistente sarà sostituito. Gli elementi senza conflitti continueranno normalmente."));
    note.set_xalign(0.);note.set_wrap(true);body.append(&note);
    let scroll=ScrolledWindow::new();scroll.set_vexpand(true);
    let rows=GtkBox::new(Orientation::Vertical,10);let mut controls=Vec::new();
    for (index,row) in review.rows.iter().enumerate().filter(|(_,row)|row.conflict){
        let section=GtkBox::new(Orientation::Vertical,5);section.set_margin_bottom(8);
        let name=Label::new(Some(&row.source.file_name().unwrap_or_default().to_string_lossy()));
        name.set_xalign(0.);name.add_css_class("heading");name.set_wrap(true);section.append(&name);
        let origin=Label::new(Some(&format!("Da: {}\nA: {}",row.source.display(),row.target.display())));
        origin.set_xalign(0.);origin.set_wrap(true);origin.set_selectable(true);origin.add_css_class("dim-label");section.append(&origin);
        let buttons=GtkBox::new(Orientation::Horizontal,12);
        let skip=CheckButton::with_label("Salta");
        let keep=CheckButton::with_label("Mantieni entrambi");keep.set_group(Some(&skip));
        let rename_toggle=CheckButton::with_label("Rinomina…");rename_toggle.set_group(Some(&skip));
        skip.set_active(true);
        if review.moving&&row.same_path{keep.set_sensitive(false);rename_toggle.set_sensitive(false);skip.set_tooltip_text(Some("Il file è già in questa cartella"));}
        buttons.append(&skip);buttons.append(&keep);buttons.append(&rename_toggle);section.append(&buttons);
        let rename=Entry::new();rename.set_placeholder_text(Some("Nuovo nome (con estensione)"));
        rename.set_text(&row.source.file_name().unwrap_or_default().to_string_lossy());rename.set_visible(false);
        let name_field=rename.clone();
        rename_toggle.connect_toggled(move |toggle|name_field.set_visible(toggle.is_active()));
        section.append(&rename);rows.append(&section);
        controls.push(ChoiceControl{index,keep,rename_toggle,rename});
    }
    scroll.set_child(Some(&rows));body.append(&scroll);
    let feedback=Label::new(None);feedback.set_wrap(true);feedback.set_xalign(0.);body.append(&feedback);
    let actions=GtkBox::new(Orientation::Horizontal,8);actions.set_halign(Align::End);
    let dismiss=Button::with_label("Annulla");let confirm=Button::with_label("Continua");
    confirm.add_css_class("suggested-action");actions.append(&dismiss);actions.append(&confirm);body.append(&actions);
    let committed=Rc::new(Cell::new(false));
    let state=browser.clone();let closing=done.clone();let stop_close=cancel.clone();let committed_close=committed.clone();
    dialog.connect_close_request(move |_|{
        if !committed_close.get(){
            stop_close.store(true,Ordering::Release);
            finish(&state,&closing,Result::Aborted);state.status.set_text("Trasferimento annullato.");
        }
        glib::Propagation::Proceed
    });
    let weak=dialog.downgrade();dismiss.connect_clicked(move |_|if let Some(dialog)=weak.upgrade(){dialog.close();});
    let controls=Rc::new(controls);
    if std::env::var_os("MELANIA_SMOKE_FILES_CONFLICTS").is_some(){
        let mut widgets=vec![("confirm".to_string(),confirm.clone().upcast::<gtk::Widget>())];
        for control in controls.iter(){
            widgets.push((format!("keep-{}",control.index),control.keep.clone().upcast()));
            widgets.push((format!("rename-{}",control.index),control.rename_toggle.clone().upcast()));
        }
        let weak=dialog.downgrade();
        dialog.connect_map(move |_|{
            let weak=weak.clone();let widgets=widgets.clone();
            glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                if let Some(window)=weak.upgrade(){
                    for (name,widget) in widgets{
                        if let Some(rect)=widget.compute_bounds(&window){
                            mark(&format!("MELANIA_CONFLICT_CONTROL {name} {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32));
                        }
                    }
                }
            });
        });
        for control in controls.iter(){
            let index=control.index;
            control.rename.connect_map(move |entry|{
                let weak=entry.downgrade();
                glib::timeout_add_local_once(Duration::from_millis(180),move ||{
                    if let Some(entry)=weak.upgrade(){
                        if let Some(window)=entry.root().and_then(|r|r.downcast::<gtk::Window>().ok()){
                            if let Some(rect)=entry.compute_bounds(&window){
                                mark(&format!("MELANIA_CONFLICT_CONTROL entry-{index} {} {}",(rect.x()+rect.width()/2.) as i32,(rect.y()+rect.height()/2.) as i32));
                            }
                        }
                    }
                });
            });
        }
    }
    let state=browser.clone();let weak=dialog.downgrade();let sending=done.clone();
    let choices_review=review.clone();let list=rows.clone();
    confirm.connect_clicked(move |confirm_button|{
        if !confirm_button.is_sensitive(){return;}
        let mut choices=vec![Choice::Normal;choices_review.rows.len()];
        for control in controls.iter(){
            choices[control.index]=if control.keep.is_active(){Choice::KeepBoth}
                else if control.rename_toggle.is_active(){Choice::Rename(control.rename.text().to_string())}
                else{Choice::Skip};
        }
        confirm_button.set_sensitive(false);list.set_sensitive(false);feedback.set_text("Verifica delle scelte…");
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        let review=(*choices_review).clone();
        std::thread::spawn(move ||{let _=tx.send(review.resolve(&choices));});
        let state=state.clone();let weak=weak.clone();let done=sending.clone();let stop=cancel.clone();
        let committed=committed.clone();let confirm_button=confirm_button.clone();let list=list.clone();let feedback=feedback.clone();
        glib::timeout_add_local(Duration::from_millis(45),move ||{
            if stop.load(Ordering::Acquire)||done.borrow().is_none(){return glib::ControlFlow::Break;}
            match rx.try_recv(){
                Ok(Ok(plan))=>{
                    if let Some(dialog)=weak.upgrade(){committed.set(true);dialog.close();}
                    mark("MELANIA_CONFLICT_REVIEW_CONFIRMED");
                    execute(&state,plan,stop.clone(),done.clone(),true);glib::ControlFlow::Break
                },
                Ok(Err(error))=>{feedback.set_text(&format!("Nessuna modifica effettuata: {error}"));confirm_button.set_sensitive(true);list.set_sensitive(true);glib::ControlFlow::Break},
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{feedback.set_text("Verifica interrotta. Riprova.");confirm_button.set_sensitive(true);list.set_sensitive(true);glib::ControlFlow::Break},
                Err(std::sync::mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
            }
        });
    });
    dialog.set_child(Some(&body));dialog.present();
    browser.status.set_text("Scelta necessaria per i nomi già occupati.");
    mark(&format!("MELANIA_CONFLICT_REVIEW_READY count={count}"));
}
fn execute(browser:&super::Browser,plan:Plan,cancel:Arc<AtomicBool>,done:Completion,had_conflict:bool){
    let moving=plan.moving;
    browser.status.set_text("Trasferimento in corso…");
    let (tx,rx)=std::sync::mpsc::sync_channel(1);let (progress_tx,progress_rx)=std::sync::mpsc::sync_channel(4);
    let flushing=Arc::new(AtomicBool::new(false));let worker_flushing=flushing.clone();
    std::thread::spawn(move ||{
        let result=plan.execute_with_sync_status(&cancel,|progress|{let _=progress_tx.try_send(progress);},
            ||{worker_flushing.store(true,Ordering::Release);});
        let _=tx.send(result);
    });
    let state=browser.clone();
    glib::timeout_add_local(Duration::from_millis(65),move ||{
        let mut progressed=false;
        while let Ok(progress)=progress_rx.try_recv(){
            // Copied bytes may still be held in the kernel cache. Do not
            // present a durable 100% while the job remains in progress.
            state.transfer_progress.set_fraction(progress.fraction().min(0.99));progressed=true;
        }
        if flushing.load(Ordering::Acquire){
            state.status.set_text("Sincronizzazione sul dispositivo in corso… non scollegare.");
            state.transfer_progress.pulse();state.transfer_progress.set_text(Some("Sincronizzazione…"));
            progressed=true;
        }
        match rx.try_recv(){
            Ok(outcome)=>{
                if had_conflict{mark(&format!("MELANIA_CONFLICT_RESULT completed={} skipped={} remaining={} success={}",
                    outcome.completed.len(),outcome.skipped.len(),outcome.remaining.len(),outcome.error.is_none()&&!outcome.cancelled));}
                if !outcome.completed.is_empty(){
                    let state=state.clone();
                    super::history_ui::record(&state,if moving{transfer::history::Kind::Move}else{transfer::history::Kind::Copy},
                        outcome.receipts.clone(),outcome.completed.len());
                }
                finish(&state,&done,Result::Reviewed(outcome));glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{
                finish(&state,&done,Result::Aborted);state.status.set_text("Trasferimento interrotto: verifica i file prima di riprovare.");glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>{if !progressed{state.transfer_progress.pulse();}glib::ControlFlow::Continue},
        }
    });
}
