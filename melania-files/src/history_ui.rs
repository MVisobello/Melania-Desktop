//! A single serialized in-memory transfer history for all Files tabs/windows.
//! The worker captures bounded fingerprints, and Undo COPY uses recoverable
//! GIO trash only. No path, digest or content is written to a history file.
use gtk::{gio,glib,prelude::*,Button};
use melania_transfer::{conflicts::VerifiedPair,history::{Direction,History,Kind,Report,State}};
use std::{cell::{Cell,RefCell},io,path::Path,sync::{Arc,OnceLock,mpsc,atomic::AtomicBool},time::Duration};

type Reply<T>=mpsc::SyncSender<(T,State)>;
enum Request{
    Record(Kind,Vec<VerifiedPair>,usize,Reply<std::io::Result<usize>>),
    Apply(Direction,Arc<AtomicBool>,Reply<Report>),
    Invalidate(Reply<()>),
}
static WORKER:OnceLock<mpsc::SyncSender<Request>>=OnceLock::new();
fn service()->&'static mpsc::SyncSender<Request>{
    WORKER.get_or_init(||{
        let (tx,rx)=mpsc::sync_channel(32);
        std::thread::spawn(move ||{
            let mut history=History::default();
            while let Ok(request)=rx.recv(){
                match request{
                    Request::Record(kind,receipts,count,reply)=>{
                        let result=if receipts.len()!=count{history.invalidate_redo();Err(io::Error::other("Identità del risultato non verificata"))}
                            else{history.record_verified(kind,receipts,&AtomicBool::new(false))};
                        if result.is_err(){history.barrier();}
                        let _=reply.send((result,history.state()));
                    }
                    Request::Apply(direction,stop,reply)=>{
                        let report=history.apply(direction,&stop,recoverable_trash);
                        let _=reply.send((report,history.state()));
                    }
                    Request::Invalidate(reply)=>{history.barrier();let _=reply.send(((),history.state()));}
                }
            }
        });
        tx
    })
}
fn recoverable_trash(path:&Path)->io::Result<()>{
    let uri=gio::File::for_path(path).uri();
    // Existing GIO trash implementation never uses a permanent delete.
    super::gio_backend::move_to_trash(&uri).map_err(io::Error::other)
}
thread_local!{
    static VIEWS:RefCell<Vec<(glib::WeakRef<Button>,glib::WeakRef<Button>)>>=const{RefCell::new(Vec::new())};
    static STATE:Cell<State>=Cell::new(State::default());
    static PENDING:Cell<usize>=const{Cell::new(0)};
}
fn marker(line:&str){
    if std::env::var_os("MELANIA_SMOKE_FILES_HISTORY").is_some(){
        use std::io::Write;
        let _=std::io::stderr().lock().write_all(format!("{line}\n").as_bytes());
    }
}
fn update_controls(){
    let state=STATE.with(Cell::get);let busy=PENDING.with(|p|p.get()>0);
    marker(&format!("MELANIA_HISTORY_CONTROLS undo={} redo={} busy={busy}",state.undo&&!busy,state.redo&&!busy));
    VIEWS.with(|views|views.borrow_mut().retain(|(undo,redo)|{
        if let (Some(undo),Some(redo))=(undo.upgrade(),redo.upgrade()){
            undo.set_sensitive(state.undo&&!busy);redo.set_sensitive(state.redo&&!busy);
            true
        }else{false}
    }));
}
fn set_state(state:State){STATE.with(|old|old.set(state));update_controls();}
fn pending(increment:bool){
    PENDING.with(|p|p.set(if increment{p.get().saturating_add(1)}else{p.get().saturating_sub(1)}));
    update_controls();
}
fn monitor<T:'static>(rx:mpsc::Receiver<(T,State)>,done:impl FnOnce(Option<T>)+'static){
    let mut done=Some(done);
    glib::timeout_add_local(Duration::from_millis(50),move ||match rx.try_recv(){
        Ok((result,state))=>{
            set_state(state);pending(false);if let Some(done)=done.take(){done(Some(result));}
            glib::ControlFlow::Break
        },
        Err(mpsc::TryRecvError::Disconnected)=>{
            set_state(State::default());pending(false);if let Some(done)=done.take(){done(None);}
            glib::ControlFlow::Break
        },
        Err(mpsc::TryRecvError::Empty)=>glib::ControlFlow::Continue,
    });
}
pub fn register(browser:&super::Browser,undo:&Button,redo:&Button){
    VIEWS.with(|views|views.borrow_mut().push((undo.downgrade(),redo.downgrade())));
    let state=browser.clone();undo.connect_clicked(move |_|perform(&state,Direction::Undo));
    let state=browser.clone();redo.connect_clicked(move |_|perform(&state,Direction::Redo));
    update_controls();
}
pub fn record(browser:&super::Browser,kind:Kind,receipts:Vec<VerifiedPair>,count:usize){
    let (tx,rx)=mpsc::sync_channel(1);
    if service().try_send(Request::Record(kind,receipts,count,tx)).is_err(){
        set_state(State::default());browser.status.set_text("Operazione completata; cronologia non disponibile.");return;
    }
    pending(true);let status=browser.status.clone();
    monitor(rx,move |result|{
        match result{
            Some(Ok(count))=>marker(&format!("MELANIA_HISTORY_RECORDED kind={kind:?} count={count}")),
            Some(Err(error))=>{status.set_text(&format!("Operazione completata, non annullabile: {error}"));marker("MELANIA_HISTORY_RECORD_REFUSED")},
            None=>status.set_text("Operazione completata; cronologia non disponibile."),
        }
    });
}
pub fn invalidate(){
    if WORKER.get().is_none(){return;}
    let (tx,rx)=mpsc::sync_channel(1);
    if service().try_send(Request::Invalidate(tx)).is_ok(){pending(true);monitor(rx,|_|{});}
    else{set_state(State::default());}
}
fn perform(browser:&super::Browser,direction:Direction){
    if browser.active_job.borrow().is_some()||PENDING.with(|p|p.get()>0){browser.status.set_text("Attendi il completamento della verifica o del trasferimento.");return;}
    let state=STATE.with(Cell::get);
    if (direction==Direction::Undo&&!state.undo)||(direction==Direction::Redo&&!state.redo){
        browser.status.set_text("Nessuna operazione disponibile nella cronologia.");return;
    }
    let stop=Arc::new(AtomicBool::new(false));let (tx,rx)=mpsc::sync_channel(1);
    if service().try_send(Request::Apply(direction,stop.clone(),tx)).is_err(){browser.status.set_text("Cronologia non disponibile.");return;}
    *browser.active_job.borrow_mut()=Some(stop);
    browser.transfer_progress.set_visible(true);browser.transfer_progress.pulse();browser.transfer_cancel.set_visible(true);
    browser.transfer_cancel.set_label("Annulla operazione");
    browser.status.set_text(if direction==Direction::Undo{"Verifica e annullamento…"}else{"Verifica e ripetizione…"});
    pending(true);let state=browser.clone();
    monitor(rx,move |report|{
        state.active_job.borrow_mut().take();state.transfer_progress.set_visible(false);state.transfer_cancel.set_visible(false);
        state.transfer_cancel.set_label("Annulla copia");
        super::refresh(&state);
        match report{
            Some(report)=>{
                let operation=if direction==Direction::Undo{"Annullamento"}else{"Ripetizione"};
                let details=if report.kind==Some(Kind::Copy)&&direction==Direction::Undo{" · copie nel Cestino"}else{""};
                let suffix=report.message.map(|message|format!(" · {message}")).unwrap_or_default();
                state.status.set_text(&format!("{operation}: {} completati, {} restanti{details}{suffix}.",report.completed,report.remaining));
                marker(&format!("MELANIA_HISTORY_APPLIED direction={direction:?} completed={} remaining={}",report.completed,report.remaining));
            }
            None=>state.status.set_text("Cronologia interrotta; verifica gli elementi prima di riprovare."),
        }
    });
}
