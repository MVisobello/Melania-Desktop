//! Native GTK controls for CUPS, with explicit confirmed job cancellation.
use gtk::{self,prelude::*,Box as GtkBox,Button,Label,Orientation};
use melania_services::printing;
use std::{cell::RefCell,rc::Rc,time::Duration};

fn label(text:&str)->Label{
    let l=Label::new(Some(text));l.set_xalign(0.0);l.set_wrap(true);l.add_css_class("settings-row-description");l
}
pub fn append(page:&GtkBox){
    let section=GtkBox::new(Orientation::Vertical,8);section.add_css_class("settings-card");
    section.append(&label("Stampanti e lavori di stampa"));
    section.append(&label("CUPS: mostra le stampanti configurate e i tuoi lavori. Il predefinito è personale; l'annullamento riguarda soltanto la tua coda."));
    let refresh=Button::with_label("Aggiorna stampanti e coda");
    let printers=gtk::ComboBoxText::new();let jobs=gtk::ComboBoxText::new();
    let default=Button::with_label("Imposta come predefinita");
    let cancel=Button::with_label("Annulla lavoro");
    let confirm=gtk::CheckButton::with_label("Confermo l'annullamento del lavoro selezionato");
    let status=label("Aggiorna per interrogare CUPS.");
    let state=Rc::new(RefCell::new(Vec::<printing::PrintJob>::new()));
    for widget in [printers.upcast_ref::<gtk::Widget>(),jobs.upcast_ref(),default.upcast_ref(),cancel.upcast_ref()]{widget.set_sensitive(false);}
    let (p,j,d,c,s,data)=(printers.clone(),jobs.clone(),default.clone(),cancel.clone(),status.clone(),state.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);p.set_sensitive(false);j.set_sensitive(false);d.set_sensitive(false);c.set_sensitive(false);
        p.remove_all();j.remove_all();data.borrow_mut().clear();
        let (button,p,j,d,c,s,data)=(button.clone(),p.clone(),j.clone(),d.clone(),c.clone(),s.clone(),data.clone());
        crate::settings_async::run_bounded("cups-inventory",Duration::from_secs(22),move ||(printing::printers(),printing::my_jobs()),move |result|{
            button.set_sensitive(true);
            let Some((queues,work))=result else{s.set_text("CUPS non risponde.");return;};
            let mut messages=Vec::new();
            match queues{
                Ok(queues)=>{
                    let mut current=None;
                    for queue in &queues{
                        p.append(Some(&queue.name),&format!("{}{}{}",queue.name,if queue.default{" · Predefinita"}else{""},if queue.enabled{""}else{" · Disabilitata"}));
                        if queue.default{current=Some(queue.name.clone());}
                    }
                    if let Some(id)=current{p.set_active_id(Some(&id));}else if !queues.is_empty(){p.set_active(Some(0));}
                    p.set_sensitive(!queues.is_empty());d.set_sensitive(!queues.is_empty());
                    messages.push(format!("Stampanti: {}",queues.len()));
                }
                Err(e)=>messages.push(e.to_string()),
            }
            match work{
                Ok(work)=>{
                    *data.borrow_mut()=work;
                    for job in data.borrow().iter(){j.append(Some(&job.id),&format!("{} · {} byte",job.id,job.bytes));}
                    let present=!data.borrow().is_empty();if present{j.set_active(Some(0));}
                    j.set_sensitive(present);c.set_sensitive(present);
                    messages.push(format!("Lavori personali: {}",data.borrow().len()));
                }
                Err(e)=>messages.push(e.to_string()),
            }
            s.set_text(&messages.join(" · "));
        });
    });
    let (p,j,c,s,r)=(printers.clone(),jobs.clone(),cancel.clone(),status.clone(),refresh.clone());
    default.connect_clicked(move |button|{
        let Some(id)=p.active_id().map(|id|id.to_string())else{return;};
        for w in [p.upcast_ref::<gtk::Widget>(),j.upcast_ref(),c.upcast_ref(),r.upcast_ref(),button.upcast_ref()]{w.set_sensitive(false);}
        let (s,r)=(s.clone(),r.clone());
        crate::settings_async::run_bounded("cups-default",Duration::from_secs(40),move ||printing::set_default_printer(&id),move |result|{
            s.set_text(&match result{Some(Ok(()))=>"Stampante predefinita confermata. Aggiorna l'elenco.".into(),Some(Err(e))=>e.to_string(),None=>"Stato non confermato.".into()});r.set_sensitive(true);
        });
    });
    let (p,j,d,s,r,data,ack)=(printers.clone(),jobs.clone(),default.clone(),status.clone(),refresh.clone(),state.clone(),confirm.clone());
    let reset_confirm=confirm.clone();jobs.connect_changed(move |_|reset_confirm.set_active(false));
    cancel.connect_clicked(move |button|{
        if !ack.is_active(){s.set_text("Conferma prima l'annullamento.");return;}
        let Some(job)=j.active_id().and_then(|id|data.borrow().iter().find(|job|job.id==id.as_str()).cloned())else{return;};
        ack.set_active(false);
        for w in [p.upcast_ref::<gtk::Widget>(),j.upcast_ref(),d.upcast_ref(),r.upcast_ref(),button.upcast_ref()]{w.set_sensitive(false);}
        let (s,r)=(s.clone(),r.clone());
        crate::settings_async::run_bounded("cups-cancel",Duration::from_secs(30),move ||printing::cancel_my_job(&job),move |result|{
            s.set_text(&match result{Some(Ok(()))=>"Lavoro annullato. Aggiorna la coda.".into(),Some(Err(e))=>e.to_string(),None=>"Stato non confermato.".into()});r.set_sensitive(true);
        });
    });
    // Confirmation is visible only alongside the selected personal job.
    section.append(&refresh);section.append(&printers);section.append(&default);section.append(&jobs);
    section.append(&confirm);
    section.append(&cancel);section.append(&status);page.append(&section);
}
