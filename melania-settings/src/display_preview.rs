//! Settings is a client of the compositor's temporary display transaction.
//! It never applies a mode itself or owns/restarts the rollback clock.
use gtk::{glib,prelude::*,Box as GtkBox,Button,Label,Orientation};
use melania_control::display_mode::{self,ModeCommand,ModeReply,MODE_SOCKET_ENV};
use std::{cell::RefCell,path::PathBuf,rc::Rc,sync::mpsc::{self,SyncSender},
    time::{Duration,Instant}};

const POLL:Duration=Duration::from_millis(850);

#[derive(Default)]
struct State {
    active:Option<(u64,Instant)>,
    applying:bool,
    pending:Option<ModeCommand>,
    decision:Option<ModeCommand>,
    next_poll:Option<Instant>,
}

impl State {
    fn status(&mut self,reply:ModeReply,started:Instant,now:Instant) {
        self.applying=reply==ModeReply::Pending;
        self.active=match reply {
            ModeReply::Preview{generation,remaining_ms}=>started.checked_add(Duration::from_millis(remaining_ms))
                .filter(|end|*end>now)
                .map(|end|(generation,match self.active {
                    Some((current,prev_end)) if current==generation=>end.min(prev_end),
                    _=>end,
                })),
            _=>None,
        };
    }

    fn generation(&self,now:Instant)->Option<u64> {
        self.active.filter(|(_,end)|*end>now).map(|(id,_)|id)
    }

    fn can_decide(&self,now:Instant)->bool {
        self.generation(now).is_some() && self.decision.is_none() &&
            matches!(self.pending,None|Some(ModeCommand::Status))
    }

    fn choose(&mut self,choice:fn(u64)->ModeCommand,now:Instant)->bool {
        if !self.can_decide(now) {return false;}
        self.decision=self.generation(now).map(choice);
        self.decision.is_some()
    }

    fn decision_for_current_generation(&mut self,now:Instant)->Option<ModeCommand> {
        if self.pending.is_some() {return None;}
        let request=self.decision.take()?;
        let generation=match request {
            ModeCommand::Keep(id)|ModeCommand::Revert(id)=>id,
            ModeCommand::Status=>return None,
        };
        (Some(generation)==self.generation(now)).then_some(request)
    }
}

type Request=(ModeCommand,Instant);
type Reply=(ModeCommand,Instant,Option<ModeReply>);

fn enqueue(tx:&SyncSender<Request>,state:&mut State,request:ModeCommand,now:Instant)->bool {
    if state.pending.is_some() {return false;}
    if tx.try_send((request,now)).is_err() {return false;}
    state.pending=Some(request);
    true
}

pub fn append_mode_preview(page:&GtkBox) {
    // No experimental endpoint is guessed or installed on the user's host.
    let Some(path)=std::env::var_os(MODE_SOCKET_ENV).map(PathBuf::from) else {return;};
    if !path.is_absolute() {return;}
    append_mode_preview_with(page,path,true,display_mode::request);
}

/// Share the real banner and wire client with a disposable, exact-generation
/// fixture. Never offer Keep on the isolated Revert-only backend.
#[cfg(test)]
pub(crate) fn append_decision_mode_preview_fixture(page:&GtkBox,path:PathBuf,
    expected:ModeCommand,accepted:std::sync::Arc<std::sync::atomic::AtomicBool>){
    let can_keep=match expected {
        ModeCommand::Keep(1)=>true,
        ModeCommand::Revert(1)=>false,
        _=>panic!("only the first exact retained decision may be observed"),
    };
    append_mode_preview_with(page,path,can_keep,move |path,command|{
        let reply=display_mode::request(path,command)?;
        if command==expected && reply==ModeReply::Accepted {
            accepted.store(true,std::sync::atomic::Ordering::Release);
        }
        Ok(reply)
    });
}

fn append_mode_preview_with(
    page:&GtkBox,path:PathBuf,can_keep:bool,
    mut request:impl FnMut(&std::path::Path,ModeCommand)->std::io::Result<ModeReply>+Send+'static,
) {
    let banner=GtkBox::new(Orientation::Vertical,8);
    banner.add_css_class("settings-card");
    banner.set_widget_name("melania-display-preview");
    banner.set_visible(false);
    let title=Label::new(Some("Mantenere le nuove impostazioni dello schermo?"));
    title.add_css_class("settings-section-heading");
    title.set_xalign(0.0);
    title.set_wrap(true);
    let countdown=Label::new(None);
    countdown.set_xalign(0.0);
    countdown.set_wrap(true);
    let row=GtkBox::new(Orientation::Horizontal,8);
    let revert=Button::with_label("Ripristina");
    let keep=Button::with_label("Mantieni");
    keep.add_css_class("suggested-action");
    row.append(&revert);
    row.append(&keep);
    keep.set_visible(can_keep);
    banner.append(&title);
    banner.append(&countdown);
    banner.append(&row);
    page.append(&banner);

    // One bounded worker per page. A peer that stops replying cannot stall
    // GTK or indirectly spawn more workers. Destroying the page drops its
    // command senders; there are no retained GTK references on the worker.
    let (tx,rx)=mpsc::sync_channel::<Request>(1);
    let (reply_tx,reply_rx)=mpsc::sync_channel::<Reply>(1);
    std::thread::spawn(move || {
        while let Ok((cmd,started))=rx.recv() {
            if reply_tx.send((cmd,started,request(&path,cmd).ok())).is_err() {break;}
        }
    });
    let state=Rc::new(RefCell::new(State::default()));
    for (button,choice) in [(&keep,ModeCommand::Keep as fn(u64)->ModeCommand),(&revert,ModeCommand::Revert)] {
        let tx=tx.clone();
        let state=state.clone();
        let keep=keep.downgrade();
        let revert=revert.downgrade();
        button.connect_clicked(move |_|{
            if !can_keep && matches!(choice(1),ModeCommand::Keep(_)) {return;}
            let now=Instant::now();
            let mut state=state.borrow_mut();
            if state.choose(choice,now) {
                if let Some(command)=state.decision_for_current_generation(now) {
                    enqueue(&tx,&mut state,command,now);
                }
                if let Some(b)=keep.upgrade(){b.set_sensitive(false);}
                if let Some(b)=revert.upgrade(){b.set_sensitive(false);}
            }
        });
    }

    let (weak_page,weak_banner,weak_countdown,weak_keep,weak_revert,weak_row,weak_title)=
        (page.downgrade(),banner.downgrade(),countdown.downgrade(),keep.downgrade(),revert.downgrade(),row.downgrade(),title.downgrade());
    glib::timeout_add_local(Duration::from_millis(100),move ||{
        let (Some(page),Some(banner),Some(countdown),Some(keep),Some(revert),Some(row),Some(title))=
            (weak_page.upgrade(),weak_banner.upgrade(),weak_countdown.upgrade(),weak_keep.upgrade(),weak_revert.upgrade(),weak_row.upgrade(),weak_title.upgrade())
            else {return glib::ControlFlow::Break;};
        let now=Instant::now();
        let mut state=state.borrow_mut();
        if let Ok((cmd,started,reply))=reply_rx.try_recv() {
            state.pending=None;
            state.next_poll=Some(now+POLL);
            match cmd {
                ModeCommand::Status=>if let Some(reply)=reply {
                    state.status(reply,started,now);
                },
                _=>{
                    // An accepted Revert is an acknowledgement, NOT proof
                    // that the backend already presented the old mode.
                    state.active=None;
                    state.applying=false;
                    state.next_poll=None;
                },
            }
        }
        let visible=state.active.filter(|(_,end)|*end>now);
        if let Some((_,end))=visible {
            let seconds=end.saturating_duration_since(now).as_nanos().div_ceil(1_000_000_000);
            title.set_text(if can_keep {"Mantenere le nuove impostazioni dello schermo?"}
                else {"Anteprima della frequenza dello schermo"});
            countdown.set_text(&format!("Ripristino automatico tra {seconds} s"));
            row.set_visible(true);
            banner.set_visible(true);
        } else if state.applying {
            title.set_text("Applicazione delle impostazioni dello schermo…");
            countdown.set_text("La conferma sarà disponibile dopo il cambio.");
            row.set_visible(false);
            banner.set_visible(true);
        } else {
            banner.set_visible(false);
        }
        // Queue one click behind an in-flight status read, recheck its
        // generation, and send it before any further polling.
        if let Some(command)=state.decision_for_current_generation(now) {
            enqueue(&tx,&mut state,command,now);
        }
        keep.set_sensitive(can_keep && state.can_decide(now));
        revert.set_sensitive(state.can_decide(now));
        if state.next_poll.is_none() ||
            (page.is_mapped() && state.next_poll.is_some_and(|next|now>=next)) {
            enqueue(&tx,&mut state,ModeCommand::Status,now);
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconnect_can_shorten_but_never_extend_the_same_countdown() {
        let start=Instant::now();
        let mut state=State::default();
        state.status(ModeReply::Preview{generation:3,remaining_ms:50000},start,start);
        let later=start+Duration::from_secs(2);
        state.status(ModeReply::Preview{generation:3,remaining_ms:50000},later,later);
        assert_eq!(state.active,Some((3,start+Duration::from_secs(50))));
        assert_eq!(state.generation(start+Duration::from_secs(50)),None);
        state.status(ModeReply::Preview{generation:4,remaining_ms:50000},later,later);
        assert_eq!(state.active,Some((4,later+Duration::from_secs(50))));
    }

    #[test]
    fn pending_change_does_not_make_a_decision_or_timer_available() {
        let now=Instant::now();
        let mut state=State::default();
        state.status(ModeReply::Pending,now,now);
        assert!(state.applying);
        assert_eq!(state.generation(now),None);
        state.status(ModeReply::Preview{generation:7,remaining_ms:50000},now,now);
        assert!(!state.applying);
        assert_eq!(state.generation(now),Some(7));
    }

    #[test]
    fn decision_survives_status_poll_but_never_moves_to_another_generation() {
        let now=Instant::now();
        let reply=|generation|ModeReply::Preview{generation,remaining_ms:50000};
        let mut state=State::default();
        state.status(reply(7),now,now);
        state.pending=Some(ModeCommand::Status);
        assert!(state.choose(ModeCommand::Keep,now));
        assert!(!state.choose(ModeCommand::Revert,now));
        assert_eq!(state.decision_for_current_generation(now),None);
        state.pending=None;
        state.status(reply(7),now,now);
        assert_eq!(state.decision_for_current_generation(now),Some(ModeCommand::Keep(7)));

        state.pending=Some(ModeCommand::Status);
        assert!(state.choose(ModeCommand::Revert,now));
        state.pending=None;
        state.status(reply(8),now,now);
        assert_eq!(state.decision_for_current_generation(now),None);
    }

    fn find_button(host:&gtk::Widget,label:&str)->Option<Button> {
        if let Ok(button)=host.clone().downcast::<Button>() {
            if button.label().as_deref()==Some(label) {return Some(button);}
        }
        let mut child=host.first_child();
        while let Some(widget)=child {
            if let Some(button)=find_button(&widget,label){return Some(button);}
            child=widget.next_sibling();
        }
        None
    }

    fn spin_until(stage:&str,mut predicate:impl FnMut()->bool) {
        let main=glib::MainContext::default();
        let end=Instant::now()+Duration::from_secs(6);
        while Instant::now()<end {
            for _ in 0..32 {if !main.iteration(false) {break;}}
            if predicate(){return;}
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(predicate(),"GTK preview did not reach expected state: {stage}");
    }

    #[test]
    #[ignore="requires Xvfb"]
    fn gtk_preview_buttons_send_the_current_generation() {
        use std::sync::{Arc,atomic::{AtomicU64,Ordering::SeqCst}};
        gtk::init().unwrap();
        let active=Arc::new(AtomicU64::new(3));
        let backend=active.clone();
        let (seen_tx,seen_rx)=mpsc::channel();
        let window=gtk::Window::new();
        window.set_default_size(420,220);
        let page=GtkBox::new(Orientation::Vertical,0);
        page.append(&Label::new(Some("Schermo")));
        window.set_child(Some(&page));
        append_mode_preview_with(&page,PathBuf::from("/placeholder"),true,move |_,cmd|{
            let generation=backend.load(SeqCst);
            Ok(match cmd {
                ModeCommand::Status if generation!=0=>ModeReply::Preview{generation,remaining_ms:50000},
                ModeCommand::Status=>ModeReply::Idle,
                ModeCommand::Keep(id)|ModeCommand::Revert(id) if id==generation=>{
                    backend.store(0,SeqCst);
                    seen_tx.send(cmd).unwrap();
                    ModeReply::Accepted
                },
                _=>ModeReply::Rejected,
            })
        });
        let page_widget=page.clone().upcast::<gtk::Widget>();
        let keep=find_button(&page_widget,"Mantieni").unwrap();
        let revert=find_button(&page_widget,"Ripristina").unwrap();
        window.present();
        spin_until("map Settings page",||page.is_mapped());
        spin_until("show generation 3 Keep button",||keep.is_mapped()&&keep.is_sensitive());
        keep.emit_clicked();
        spin_until("hide generation 3 after Keep",||!keep.is_mapped());
        assert_eq!(seen_rx.try_recv().unwrap(),ModeCommand::Keep(3));
        active.store(4,SeqCst);
        spin_until("show generation 4 Revert button",||revert.is_mapped()&&revert.is_sensitive());
        revert.emit_clicked();
        spin_until("hide generation 4 after Revert",||!revert.is_mapped());
        assert_eq!(seen_rx.try_recv().unwrap(),ModeCommand::Revert(4));
        window.close();
    }
}
