//! Native display mode picker. Hidden until the compositor exports a
//! verified catalog; the compositor owns every modeset and rollback timer.
use gtk::{glib,prelude::*,Box as GtkBox,Button,DropDown,Label,Orientation as GtkOrientation,StringList};
use melania_control::{
    display_catalog::{self,CatalogCommand,CatalogReply,DisplayChoice,Orientation},
    display_mode::MODE_SOCKET_ENV,
};
use std::{cell::RefCell,path::PathBuf,rc::Rc,sync::{atomic::{AtomicBool,Ordering},mpsc,Arc},time::Duration};

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Head {revision:u64,connector:u32,current:u8,modes:u8}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Row {index:u8,width:u16,height:u16,rate:u32}
impl Row {
    fn label(self)->String {
        let rate=self.rate/1000;
        let fraction=self.rate%1000;
        if fraction==0 {format!("{} × {} · {rate} Hz",self.width,self.height)}
        else {
            let exact=format!("{rate},{fraction:03}");
            format!("{} × {} · {} Hz",self.width,self.height,exact.trim_end_matches('0'))
        }
    }
}

fn heads(mut request:impl FnMut(CatalogCommand)->Option<CatalogReply>)->Option<Vec<Head>> {
    let CatalogReply::Catalog{revision,heads:count}=request(CatalogCommand::List)? else {return None;};
    if count==0 || count>display_catalog::MAX_HEADS || revision==0 {return None;}
    let mut list=Vec::<Head>::with_capacity(usize::from(count));
    for index in 0..count {
        let CatalogReply::Head{revision:observed,connector,current,modes,..}=
            request(CatalogCommand::Head{revision,index})? else {return None;};
        if observed!=revision || connector==0 || current>=modes || modes>display_catalog::MAX_MODES ||
            list.iter().any(|head|head.connector==connector) {return None;}
        list.push(Head{revision,connector,current,modes});
    }
    Some(list)
}

fn modes(head:Head,mut request:impl FnMut(CatalogCommand)->Option<CatalogReply>)->Option<Vec<Row>> {
    let mut list=Vec::with_capacity(usize::from(head.modes));
    for index in 0..head.modes {
        let CatalogReply::Mode{revision,connector,index:reported,width,height,refresh_millihz}=
            request(CatalogCommand::Mode{revision:head.revision,connector:head.connector,index})?
            else {return None;};
        if (revision,connector,reported)!=(head.revision,head.connector,index) ||
            width==0 || height==0 || refresh_millihz==0 {return None;}
        list.push(Row{index,width,height,rate:refresh_millihz});
    }
    Some(list)
}

enum Work {List,Modes(Head),Apply(DisplayChoice)}
enum Result {Heads(Option<Vec<Head>>),Modes(Head,Option<Vec<Row>>),Applied(bool)}
#[derive(Default)]
struct State {heads:Vec<Head>,loaded:Option<Head>,rows:Vec<Row>,busy:bool,attempted:Option<Head>}

fn replace_labels(picker:&DropDown,labels:Vec<String>) {
    let refs=labels.iter().map(String::as_str).collect::<Vec<_>>();
    picker.set_model(Some(&StringList::new(&refs)));
}

pub fn append_native_modes(page:&GtkBox) {
    let Some(path)=std::env::var_os(MODE_SOCKET_ENV).map(PathBuf::from) else {return;};
    if !path.is_absolute() {return;}

    let card=GtkBox::new(GtkOrientation::Vertical,8);
    card.add_css_class("settings-card");
    card.set_widget_name("melania-native-mode-selector");
    card.set_visible(false);
    let note=Label::new(Some("Risoluzione e frequenza"));
    note.set_xalign(0.0);
    note.add_css_class("settings-section-heading");
    let screen=DropDown::from_strings(&[]);
    screen.set_tooltip_text(Some("Monitor"));
    let mode=DropDown::from_strings(&[]);
    mode.set_tooltip_text(Some("Risoluzione e frequenza del monitor"));
    let status=Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    let buttons=GtkBox::new(GtkOrientation::Horizontal,8);
    let refresh=Button::with_label("Aggiorna monitor");
    let apply=Button::with_label("Prova per 50 secondi");
    apply.add_css_class("suggested-action");
    apply.set_sensitive(false);
    buttons.append(&refresh);
    buttons.append(&apply);
    card.append(&note);
    card.append(&screen);
    card.append(&mode);
    card.append(&buttons);
    card.append(&status);
    page.append(&card);

    let (tx,rx)=mpsc::sync_channel::<Work>(1);
    let (reply_tx,reply_rx)=mpsc::sync_channel::<Result>(1);
    let stopped=Arc::new(AtomicBool::new(false));
    let worker_stop=stopped.clone();
    std::thread::spawn(move || {
        let request=|command| {
            if worker_stop.load(Ordering::Acquire) {return None;}
            display_catalog::request(&path,command).ok()
        };
        while let Ok(next)=rx.recv() {
            if worker_stop.load(Ordering::Acquire) {break;}
            let result=match next {
                Work::List=>Result::Heads(heads(request)),
                Work::Modes(head)=>Result::Modes(head,modes(head,request)),
                Work::Apply(choice)=>Result::Applied(request(CatalogCommand::Try(choice))==Some(CatalogReply::Queued)),
            };
            if reply_tx.send(result).is_err() {break;}
        }
    });
    let state=Rc::new(RefCell::new(State::default()));
    state.borrow_mut().busy=tx.try_send(Work::List).is_ok();
    {
        let tx=tx.clone();
        let state=state.clone();
        let (mode,apply)=(mode.downgrade(),apply.downgrade());
        refresh.connect_clicked(move |button|{
            let mut state=state.borrow_mut();
            if !state.busy && tx.try_send(Work::List).is_ok() {
                state.busy=true;
                button.set_sensitive(false);
                if let Some(mode)=mode.upgrade() {mode.set_sensitive(false);}
                if let Some(apply)=apply.upgrade() {apply.set_sensitive(false);}
            }
        });
    }
    {
        let (mode,apply)=(mode.downgrade(),apply.downgrade());
        screen.connect_selected_notify(move |_|{
            // The async reply might not arrive until a later UI tick.
            // Keep the old connector's rows inert in that interval.
            // Do not borrow state; notifications are also emitted during
            // model replacement while the UI reconciliation holds it.
            if let Some(mode)=mode.upgrade() {mode.set_sensitive(false);}
            if let Some(apply)=apply.upgrade() {apply.set_sensitive(false);}
        });
    }
    {
        let (screen,mode)=(screen.downgrade(),mode.downgrade());
        let tx=tx.clone();
        let state=state.clone();
        apply.connect_clicked(move |button|{
            let (Some(screen),Some(mode))=(screen.upgrade(),mode.upgrade()) else {return;};
            let mut state=state.borrow_mut();
            if state.busy {return;}
            let (Some(head),Some(row))=(state.heads.get(screen.selected() as usize).copied(),
                state.rows.get(mode.selected() as usize).copied()) else {return;};
            if state.loaded!=Some(head) || head.current==row.index {return;}
            let choice=DisplayChoice{revision:head.revision,connector:head.connector,mode:row.index,
                orientation:Orientation::Normal};
            if tx.try_send(Work::Apply(choice)).is_ok() {
                state.busy=true;
                button.set_sensitive(false);
            }
        });
    }
    let (card,screen,mode,status,apply,refresh)=(card.downgrade(),screen.downgrade(),mode.downgrade(),
        status.downgrade(),apply.downgrade(),refresh.downgrade());
    glib::timeout_add_local(Duration::from_millis(100),move ||{
        let (Some(card),Some(screen),Some(mode),Some(status),Some(apply),Some(refresh))=
            (card.upgrade(),screen.upgrade(),mode.upgrade(),status.upgrade(),apply.upgrade(),refresh.upgrade()) else {
                stopped.store(true,Ordering::Release);
                return glib::ControlFlow::Break;
            };
        let mut state=state.borrow_mut();
        if let Ok(result)=reply_rx.try_recv() {
            state.busy=false;
            match result {
                Result::Heads(list)=>{
                    state.loaded=None;
                    state.attempted=None;
                    state.rows.clear();
                    state.heads=list.unwrap_or_default();
                    replace_labels(&screen,state.heads.iter().enumerate().map(|(index,head)|
                        format!("Schermo {} · connettore {}",index+1,head.connector)).collect());
                    replace_labels(&mode,Vec::new());
                    if !state.heads.is_empty() {screen.set_selected(0);}
                    card.set_visible(!state.heads.is_empty());
                    status.set_text("");
                },
                Result::Modes(head,list)=>{
                    if state.heads.get(screen.selected() as usize)==Some(&head) {
                        state.rows=list.unwrap_or_default();
                        state.loaded=(!state.rows.is_empty()).then_some(head);
                        replace_labels(&mode,state.rows.iter().map(|row|{
                            let label=row.label();
                            if row.index==head.current {format!("{label} (attuale)")} else {label}
                        }).collect());
                        mode.set_selected(u32::from(head.current));
                        status.set_text(if state.loaded.is_none() {"Configurazione cambiata. Aggiorna i monitor."} else {""});
                    }
                },
                Result::Applied(accepted)=>{
                    // A queued request is not a displayed mode. The per-
                    // session confirmation card appears only after KMS.
                    status.set_text(if accepted {"Richiesta inviata. Attendi la conferma sullo schermo."}
                        else {"Modifica non accettata. Aggiorna i monitor e riprova."});
                    state.loaded=None;
                    state.rows.clear();
                    replace_labels(&mode,Vec::new());
                },
            }
        }
        let selected=state.heads.get(screen.selected() as usize).copied();
        if let Some(head)=selected {
            if !state.busy && state.attempted!=Some(head) && tx.try_send(Work::Modes(head)).is_ok() {
                state.attempted=Some(head);
                state.loaded=None;
                state.rows.clear();
                state.busy=true;
                replace_labels(&mode,Vec::new());
                status.set_text("Lettura delle modalità del monitor…");
            }
        }
        let usable=!state.busy && state.loaded.is_some() && state.loaded==selected;
        mode.set_sensitive(usable);
        apply.set_sensitive(usable && state.rows.get(mode.selected() as usize)
            .is_some_and(|row|Some(row.index)!=selected.map(|head|head.current)));
        refresh.set_sensitive(!state.busy);
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_never_accepts_rows_from_a_different_catalog() {
        let head=Head{revision:4,connector:43,current:0,modes:1};
        let pull=|revision,connector,index|modes(head,|_|Some(CatalogReply::Mode{
            revision,connector,index,width:1920,height:1080,refresh_millihz:59940}));
        assert_eq!(pull(4,43,0).unwrap()[0].label(),"1920 × 1080 · 59,94 Hz");
        assert!(pull(5,43,0).is_none());
        assert!(pull(4,42,0).is_none());
        assert!(pull(4,43,1).is_none());
    }
}
