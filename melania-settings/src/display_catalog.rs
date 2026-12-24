//! Native display mode picker. Hidden until the compositor exports a
//! verified catalog; the compositor owns every modeset and rollback timer.
use gtk::{glib,prelude::*,Box as GtkBox,Button,DropDown,Label,Orientation as GtkOrientation,StringList};
use melania_control::{
    display_catalog::{self,CatalogCommand,CatalogReply,DisplayChoice,Orientation},
    display_mode::MODE_SOCKET_ENV,
};
use std::{cell::RefCell,path::PathBuf,rc::Rc,sync::{atomic::{AtomicBool,Ordering},mpsc,Arc},time::{Duration,Instant}};

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Head {
    revision:u64,connector:u32,current:u8,modes:u8,
    orientation:Orientation,orientations:u8,
}

impl Head {
    fn orientation_choices(self)->impl Iterator<Item=Orientation> {
        Orientation::ALL.into_iter().filter(move |orientation|self.orientations & orientation.bit()!=0)
    }

    fn choice(self,row:Row,orientation:Orientation)->Option<DisplayChoice> {
        (self.orientations & orientation.bit()!=0 &&
            ((row.index!=self.current) != (orientation!=self.orientation)))
            .then_some(DisplayChoice{revision:self.revision,connector:self.connector,mode:row.index,orientation})
    }
}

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
        let CatalogReply::Head{revision:observed,connector,current,modes,orientations}=
            request(CatalogCommand::Head{revision,index})? else {return None;};
        if observed!=revision || connector==0 || current>=modes || modes>display_catalog::MAX_MODES ||
            (orientations & !0x0f)!=0 || orientations==0 ||
            list.iter().any(|head|head.connector==connector) {return None;}
        let orientation=if orientations==Orientation::Normal.bit() {
            // Compatibility with unrotated-only compositors.
            Orientation::Normal
        } else {
            let CatalogReply::CurrentOrientation{revision:seen,connector:bound,orientation}=
                request(CatalogCommand::CurrentOrientation{revision,connector})? else {return None;};
            if (seen,bound)!=(revision,connector) || orientations & orientation.bit()==0 {return None;}
            orientation
        };
        list.push(Head{revision,connector,current,modes,orientation,orientations});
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
enum Result {Heads(Option<Vec<Head>>),Modes(Head,Option<Vec<Row>>),Applied(Option<CatalogReply>)}
#[derive(Default)]
struct State {heads:Vec<Head>,loaded:Option<Head>,rows:Vec<Row>,busy:bool,attempted:Option<Head>,
    next_list:Option<Instant>,preferred_connector:Option<u32>}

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
    let rotation=DropDown::from_strings(&[]);
    rotation.set_tooltip_text(Some("Orientamento del monitor"));
    rotation.set_visible(false);
    let status=Label::new(None);
    status.set_widget_name("melania-native-mode-feedback");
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
    card.append(&rotation);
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
                Work::Apply(choice)=>Result::Applied(request(CatalogCommand::Try(choice))),
            };
            if reply_tx.send(result).is_err() {break;}
        }
    });
    let state=Rc::new(RefCell::new(State::default()));
    state.borrow_mut().busy=tx.try_send(Work::List).is_ok();
    {
        let tx=tx.clone();
        let state=state.clone();
        let (mode,rotation,apply)=(mode.downgrade(),rotation.downgrade(),apply.downgrade());
        refresh.connect_clicked(move |button|{
            let mut state=state.borrow_mut();
            if !state.busy && tx.try_send(Work::List).is_ok() {
                state.busy=true;
                state.next_list=None;
                button.set_sensitive(false);
                if let Some(mode)=mode.upgrade() {mode.set_sensitive(false);}
                if let Some(rotation)=rotation.upgrade() {rotation.set_sensitive(false);rotation.set_visible(false);}
                if let Some(apply)=apply.upgrade() {apply.set_sensitive(false);}
            }
        });
    }
    {
        let (mode,rotation,apply)=(mode.downgrade(),rotation.downgrade(),apply.downgrade());
        screen.connect_selected_notify(move |_|{
            // The async reply might not arrive until a later UI tick.
            // Keep the old connector's rows inert in that interval.
            // Do not borrow state; notifications are also emitted during
            // model replacement while the UI reconciliation holds it.
            if let Some(mode)=mode.upgrade() {mode.set_sensitive(false);}
                if let Some(rotation)=rotation.upgrade() {rotation.set_sensitive(false);rotation.set_visible(false);}
            if let Some(apply)=apply.upgrade() {apply.set_sensitive(false);}
        });
    }
    {
        let (screen,mode,rotation)=(screen.downgrade(),mode.downgrade(),rotation.downgrade());
        let tx=tx.clone();
        let state=state.clone();
        apply.connect_clicked(move |button|{
            let (Some(screen),Some(mode),Some(rotation))=(screen.upgrade(),mode.upgrade(),rotation.upgrade()) else {return;};
            let mut state=state.borrow_mut();
            if state.busy {return;}
            let (Some(head),Some(row))=(state.heads.get(screen.selected() as usize).copied(),
                state.rows.get(mode.selected() as usize).copied()) else {return;};
            if state.loaded!=Some(head) {return;}
            let Some(orientation)=head.orientation_choices().nth(rotation.selected() as usize) else {return;};
            let Some(choice)=head.choice(row,orientation) else {return;};
            if tx.try_send(Work::Apply(choice)).is_ok() {
                state.busy=true;
                button.set_sensitive(false);
            }
        });
    }
    let (card,screen,mode,rotation,status,apply,refresh)=(card.downgrade(),screen.downgrade(),mode.downgrade(),
        rotation.downgrade(),status.downgrade(),apply.downgrade(),refresh.downgrade());
    glib::timeout_add_local(Duration::from_millis(100),move ||{
        let (Some(card),Some(screen),Some(mode),Some(rotation),Some(status),Some(apply),Some(refresh))=
            (card.upgrade(),screen.upgrade(),mode.upgrade(),rotation.upgrade(),status.upgrade(),apply.upgrade(),refresh.upgrade()) else {
                stopped.store(true,Ordering::Release);
                return glib::ControlFlow::Break;
            };
        let mut state=state.borrow_mut();
        if let Ok(result)=reply_rx.try_recv() {
            state.busy=false;
            match result {
                Result::Heads(list)=>{
                    if let Some(connector)=state.heads.get(screen.selected() as usize).map(|head|head.connector) {
                        state.preferred_connector=Some(connector);
                    }
                    state.loaded=None;
                    state.attempted=None;
                    state.rows.clear();
                    state.heads=list.unwrap_or_default();
                    replace_labels(&screen,state.heads.iter().enumerate().map(|(index,head)|
                        format!("Schermo {} · connettore {}",index+1,head.connector)).collect());
                    replace_labels(&mode,Vec::new());
                    if !state.heads.is_empty() {
                        let selected=state.preferred_connector.and_then(|id|
                            state.heads.iter().position(|head|head.connector==id)).unwrap_or(0);
                        screen.set_selected(selected as u32);
                        state.next_list=None;
                        status.set_text("");
                    } else {
                        // The installed compositor may not be quiescent
                        // yet, especially while this very Settings window
                        // maps or a preview owns both fronts. Retry READS
                        // only; never retry the user's Apply command.
                        state.next_list=Some(Instant::now()+Duration::from_secs(1));
                    }
                    card.set_visible(!state.heads.is_empty());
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
                        let choices=head.orientation_choices().collect::<Vec<_>>();
                        replace_labels(&rotation,choices.iter().map(|orientation|match orientation {
                            Orientation::Normal=>"Normale".to_string(),
                            _=>format!("{}°",orientation.degrees()),
                        }).collect());
                        if let Some(index)=choices.iter().position(|orientation|*orientation==head.orientation) {
                            rotation.set_selected(index as u32);
                        }
                        if state.loaded.is_none() {
                            state.next_list=Some(Instant::now()+Duration::from_secs(1));
                            status.set_text("Configurazione cambiata. Attendi il nuovo elenco dei monitor.");
                        } else {status.set_text("");}
                    }
                },
                Result::Applied(answer)=>{
                    // A queued request is not a displayed mode. The per-
                    // session confirmation card appears only after KMS.
                    // Distinguish an explicit rejection from unknown
                    // transport; a timeout must not trigger another Try.
                    status.set_text(match answer {
                        Some(CatalogReply::Queued)=>"Richiesta inviata. Attendi la conferma sullo schermo.",
                        Some(CatalogReply::Rejected)=>"Modifica non accettata. Attendi il nuovo elenco dei monitor.",
                        _=>"Risposta non disponibile. Attendi lo stato aggiornato del compositore.",
                    });
                    state.loaded=None;
                    state.rows.clear();
                    state.next_list=Some(Instant::now()+Duration::from_secs(1));
                    replace_labels(&mode,Vec::new());
                },
            }
        }
        if !state.busy && state.next_list.is_some_and(|when|Instant::now()>=when) &&
            tx.try_send(Work::List).is_ok() {
            state.next_list=None;
            state.busy=true;
            state.loaded=None;
            state.rows.clear();
            replace_labels(&mode,Vec::new());
        }
        let selected=state.heads.get(screen.selected() as usize).copied();
        if let Some(head)=selected {
            if !state.busy && state.next_list.is_none() && state.attempted!=Some(head) && tx.try_send(Work::Modes(head)).is_ok() {
                state.attempted=Some(head);
                state.loaded=None;
                state.rows.clear();
                state.busy=true;
                replace_labels(&mode,Vec::new());
                status.set_text("Lettura delle modalità del monitor…");
            }
        }
        let usable=!state.busy && state.next_list.is_none() && state.loaded.is_some() && state.loaded==selected;
        mode.set_sensitive(usable);
        rotation.set_visible(usable && selected.is_some_and(|head|head.orientations.count_ones()>1));
        rotation.set_sensitive(usable);
        apply.set_sensitive(usable && selected.is_some_and(|head|
            state.rows.get(mode.selected() as usize).copied().is_some_and(|row|
                head.orientation_choices().nth(rotation.selected() as usize)
                    .is_some_and(|orientation|head.choice(row,orientation).is_some()))));
        refresh.set_sensitive(!state.busy);
        glib::ControlFlow::Continue
    });
}

/// Scale-only row sharing the verified mode preview banner. The UI never
/// guesses an endpoint, writes a host preference, or starts the timer.
fn scale_label(units:u32)->String {
    format!("{:.1}%",f64::from(units)*100.0/120.0).replace(".0%","%").replace('.',",")
}

pub fn append_native_scale(page:&GtkBox) {
    use melania_control::display_catalog::ScaleCommand;
    // Keep the existing secondary selector identity. Each row consumes only
    // the catalog of its own output, and sends an exact revision/connector.
    append_native_scale_row(page,ScaleCommand::Options,
        "Scala del monitor secondario","melania-native-scale-selector");
    append_native_scale_row(page,ScaleCommand::PrimaryOptions,
        "Scala del monitor principale","melania-native-primary-scale-selector");
}

fn append_native_scale_row(page:&GtkBox,query:melania_control::display_catalog::ScaleCommand,
    heading:&str,widget_name:&str) {
    use melania_control::display_catalog::{ScaleChoice,ScaleCommand,ScaleReply};
    let Some(path)=std::env::var_os(MODE_SOCKET_ENV).map(PathBuf::from) else {return;};
    if !path.is_absolute() {return;}
    let card=GtkBox::new(GtkOrientation::Vertical,8);
    card.set_widget_name(widget_name);
    card.add_css_class("settings-card");
    card.set_visible(false);
    let title=Label::new(Some(heading));
    title.set_xalign(0.0);
    title.add_css_class("settings-section-heading");
    let status=Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    let selector=DropDown::from_strings(&[]);
    selector.set_tooltip_text(Some("Scala del monitor nativo"));
    selector.set_sensitive(false);
    let apply=Button::with_label("Prova scala per 50 secondi");
    apply.add_css_class("suggested-action");
    apply.set_sensitive(false);
    let feedback=Label::new(None);
    feedback.set_widget_name("melania-native-scale-feedback");
    feedback.set_wrap(true);
    feedback.set_xalign(0.0);
    for widget in [title.upcast_ref::<gtk::Widget>(),status.upcast_ref(),selector.upcast_ref(),
        apply.upcast_ref(),feedback.upcast_ref()] {card.append(widget);}
    page.append(&card);

    // One bounded worker and one outstanding request for the entire row.
    // Merely opening Schermo sends OPTIONS; only a deliberate click sends TRY.
    let (tx,rx)=mpsc::sync_channel::<ScaleCommand>(1);
    let (answer_tx,answer_rx)=mpsc::sync_channel(1);
    std::thread::spawn(move || {
        while let Ok(command)=rx.recv() {
            if answer_tx.send((command,display_catalog::request_scale(&path,command).ok())).is_err() {break;}
        }
    });
    #[derive(Default)]
    struct ScaleState {
        offered:Option<(u64,u32,u32,u16)>,
        busy:bool,
        applied:bool,
        next:Option<std::time::Instant>,
    }
    let state=Rc::new(RefCell::new(ScaleState::default()));
    {
        let state=state.clone();
        let tx=tx.clone();
        let selector=selector.downgrade();
        let feedback=feedback.downgrade();
        apply.connect_clicked(move |button|{
            let (Some(selector),Some(feedback))=(selector.upgrade(),feedback.upgrade()) else {return;};
            let mut state=state.borrow_mut();
            if state.busy || state.applied {return;}
            let Some((revision,connector,_,mask))=state.offered else {return;};
            let Some(index)=selector.selected().checked_sub(1) else {return;};
            let Some(scale120)=display_catalog::scale_options(mask).nth(index as usize) else {return;};
            let choice=ScaleChoice{revision,connector,scale120};
            if tx.try_send(ScaleCommand::Try(choice)).is_ok() {
                state.busy=true;
                button.set_sensitive(false);
                feedback.set_text("Richiesta al compositore in corso…");
            }
        });
    }
    let (card,status,selector,apply,feedback)=(card.downgrade(),status.downgrade(),
        selector.downgrade(),apply.downgrade(),feedback.downgrade());
    glib::timeout_add_local(Duration::from_millis(100),move ||{
        let (Some(card),Some(status),Some(selector),Some(apply),Some(feedback))=
            (card.upgrade(),status.upgrade(),selector.upgrade(),apply.upgrade(),feedback.upgrade())
            else {return glib::ControlFlow::Break;};
        let now=std::time::Instant::now();
        let mut state=state.borrow_mut();
        if let Ok((command,answer))=answer_rx.try_recv() {
            state.busy=false;
            state.next=Some(now+Duration::from_secs(1));
            match (command,answer) {
                (command,Some(ScaleReply::Options{revision,connector,current120,mask})) if command==query=>{
                    let catalog=(revision,connector,current120,mask);
                    if state.offered!=Some(catalog) {
                        status.set_text(&format!("Connettore {connector} · scala attuale {}",scale_label(current120)));
                        let mut labels=vec![format!("{} (attuale)",scale_label(current120))];
                        labels.extend(display_catalog::scale_options(mask).map(scale_label));
                        replace_labels(&selector,labels);
                        selector.set_selected(0);
                    }
                    state.offered=Some(catalog);
                    state.applied=false;
                    card.set_visible(true);
                },
                (ScaleCommand::Try(_),Some(ScaleReply::Queued))=>{
                    state.applied=true;
                    feedback.set_text("Richiesta inviata. Attendi la conferma sullo schermo.");
                },
                (ScaleCommand::Try(_),Some(ScaleReply::Rejected))=>{
                    state.offered=None;
                    feedback.set_text("Modifica non accettata. Attendi il nuovo elenco delle scale.");
                },
                (ScaleCommand::Try(_),_)=>{
                    state.offered=None;
                    state.applied=true;
                    feedback.set_text("Risposta non disponibile. Attendi lo stato aggiornato del compositore.");
                },
                (ScaleCommand::Query|ScaleCommand::Options|ScaleCommand::PrimaryOptions,_)=>{
                    state.offered=None;
                    // During a preview the existing confirmation banner is
                    // authoritative. Never leave a stale scale selectable.
                    card.set_visible(false);
                },
            }
        }
        if !state.busy && state.next.is_none_or(|next|now>=next) && tx.try_send(query).is_ok() {
            state.busy=true;
        }
        let usable=state.offered.is_some() && !state.applied;
        selector.set_sensitive(usable);
        let selected=selector.selected();
        apply.set_sensitive(usable && !state.busy && selected>0 &&
            state.offered.is_some_and(|(_,_,_,mask)|selected<=mask.count_ones()));
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_labels_preserve_fractional_display_values() {
        assert_eq!(scale_label(120),"100%");
        assert_eq!(scale_label(150),"125%");
        assert_eq!(scale_label(180),"150%");
        assert_eq!(scale_label(175),"145,8%");
    }

    #[test]
    fn rotated_capable_head_carries_its_current_orientation_and_allows_orientation_only() {
        let request=|command|match command {
            CatalogCommand::List=>Some(CatalogReply::Catalog{revision:13,heads:1}),
            CatalogCommand::Head{revision:13,index:0}=>Some(CatalogReply::Head{
                revision:13,connector:25,current:0,modes:1,orientations:5}),
            CatalogCommand::CurrentOrientation{revision:13,connector:25}=>
                Some(CatalogReply::CurrentOrientation{
                    revision:13,connector:25,orientation:Orientation::Degrees180}),
            _=>None,
        };
        let head=heads(request).unwrap()[0];
        let row=Row{index:0,width:1920,height:1080,rate:60000};
        assert_eq!(head.orientation_choices().collect::<Vec<_>>(),[Orientation::Normal,Orientation::Degrees180]);
        assert!(head.choice(row,Orientation::Degrees90).is_none());
        assert!(head.choice(row,Orientation::Degrees180).is_none());
        assert!(head.choice(Row{index:1,..row},Orientation::Normal).is_none());
        assert_eq!(head.choice(row,Orientation::Normal),Some(DisplayChoice{
            revision:13,connector:25,mode:0,orientation:Orientation::Normal}));
        assert!(heads(|command|match request(command) {
            Some(CatalogReply::CurrentOrientation{connector,orientation,..})=>
                Some(CatalogReply::CurrentOrientation{revision:12,connector,orientation}),
            other=>other
        }).is_none());
    }

    #[test]
    fn current_portrait_mask_does_not_invent_an_unavailable_normal_orientation() {
        let request=|command|match command {
            CatalogCommand::List=>Some(CatalogReply::Catalog{revision:14,heads:1}),
            CatalogCommand::Head{revision:14,index:0}=>Some(CatalogReply::Head{
                revision:14,connector:43,current:0,modes:1,orientations:2|8}),
            CatalogCommand::CurrentOrientation{revision:14,connector:43}=>
                Some(CatalogReply::CurrentOrientation{revision:14,connector:43,orientation:Orientation::Degrees90}),
            _=>None,
        };
        let head=heads(request).unwrap()[0];
        let row=Row{index:0,width:1024,height:768,rate:74993};
        assert_eq!(head.orientation_choices().collect::<Vec<_>>(),[Orientation::Degrees90,Orientation::Degrees270]);
        assert!(head.choice(row,Orientation::Normal).is_none());
        assert_eq!(head.choice(row,Orientation::Degrees270),Some(DisplayChoice{
            revision:14,connector:43,mode:0,orientation:Orientation::Degrees270}));
    }

    #[test]
    fn settings_never_accepts_rows_from_a_different_catalog() {
        let head=Head{revision:4,connector:43,current:0,modes:1,
            orientation:Orientation::Normal,orientations:1};
        let pull=|revision,connector,index|modes(head,|_|Some(CatalogReply::Mode{
            revision,connector,index,width:1920,height:1080,refresh_millihz:59940}));
        assert_eq!(pull(4,43,0).unwrap()[0].label(),"1920 × 1080 · 59,94 Hz");
        assert!(pull(5,43,0).is_none());
        assert!(pull(4,42,0).is_none());
        assert!(pull(4,43,1).is_none());
    }
}
