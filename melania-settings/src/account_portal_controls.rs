//! Real current-account and portal diagnostics; no credentials or capture.
use gtk::{self,prelude::*,Box as GtkBox,Button,Label,Orientation};
use melania_services::{accounts,portals,sleep_session_allowed};
use std::time::Duration;
fn label(text:&str)->Label{
    let l=Label::new(Some(text));l.set_xalign(0.0);l.set_wrap(true);l.add_css_class("settings-row-description");l
}
pub fn account(parent:&GtkBox){
    let b=GtkBox::new(Orientation::Vertical,8);b.add_css_class("settings-card");
    b.append(&label("Profilo AccountsService"));
    let status=label("Aggiorna per leggere il profilo Linux.");
    let name=gtk::Entry::new();name.set_placeholder_text(Some("Nome visualizzato"));name.set_max_length(128);name.set_sensitive(false);
    let refresh=Button::with_label("Aggiorna profilo");
    let apply=Button::with_label("Salva nome visualizzato");apply.set_sensitive(false);
    let allowed=sleep_session_allowed(|key|std::env::var(key).ok());
    let (entry,save,reply)=(name.clone(),apply.clone(),status.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);entry.set_sensitive(false);save.set_sensitive(false);
        let (button,entry,save,reply)=(button.clone(),entry.clone(),save.clone(),reply.clone());
        crate::settings_async::run_bounded("account-read",Duration::from_secs(22),accounts::current,move |result|{
            button.set_sensitive(true);
            match result{
                Some(Ok(profile))=>{
                    entry.set_text(&profile.real_name);
                    entry.set_sensitive(allowed&&!profile.locked);save.set_sensitive(allowed&&!profile.locked);
                    reply.set_text(&format!("{} · {} · {}{}",profile.username,
                        if profile.administrator{"Amministratore"}else{"Standard"},
                        if profile.locked{"Bloccato"}else{"Attivo"},
                        if allowed{""}else{" · Sola lettura nell'anteprima"}));
                }
                Some(Err(error))=>reply.set_text(&error.to_string()),
                None=>reply.set_text("Profilo non verificabile."),
            }
        });
    });
    let (entry,reload,reply)=(name.clone(),refresh.clone(),status.clone());
    apply.connect_clicked(move |button|{
        let value=entry.text().to_string();
        button.set_sensitive(false);entry.set_sensitive(false);reload.set_sensitive(false);
        let (reload,reply)=(reload.clone(),reply.clone());
        crate::settings_async::run_bounded("account-save",Duration::from_secs(32),move ||accounts::set_real_name(&value),move |result|{
            reload.set_sensitive(true);
            reply.set_text(&match result{Some(Ok(()))=>"Nome aggiornato. Rileggi il profilo.".into(),Some(Err(e))=>e.to_string(),None=>"Modifica non confermata.".into()});
        });
    });
    b.append(&status);b.append(&refresh);b.append(&name);b.append(&apply);parent.append(&b);
}
pub fn portal(parent:&GtkBox){
    let b=GtkBox::new(Orientation::Vertical,8);b.add_css_class("settings-card");
    b.append(&label("Portali XDG e applicazioni sandbox"));
    b.append(&label("Verifica le interfacce esposte dal bus della sessione. Non vengono effettuate catture dello schermo."));
    let status=label("Stato non ancora verificato.");
    let refresh=Button::with_label("Verifica portali");
    let activate=Button::with_label("Avvia portale della sessione");activate.set_sensitive(false);
    let allowed=sleep_session_allowed(|key|std::env::var(key).ok());
    let (reply,start)=(status.clone(),activate.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);start.set_sensitive(false);
        let (button,reply,start)=(button.clone(),reply.clone(),start.clone());
        crate::settings_async::run_bounded("portal-probe",Duration::from_secs(25),move ||{
            if portals::running()?{portals::features().map(Some)}else{Ok(None)}
        },move |result|{
            button.set_sensitive(true);
            match result{
                Some(Ok(Some(features)))=>{
                    let lines=features.iter().map(|f|format!("{}: {}",f.name,f.version.map(|v|format!("versione {v}")).unwrap_or_else(||"non verificata".into()))).collect::<Vec<_>>();
                    reply.set_text(&lines.join("\n"));
                }
                Some(Ok(None))=>{reply.set_text("Portale non attivo nel bus corrente.");start.set_sensitive(allowed);}
                Some(Err(error))=>reply.set_text(&error.to_string()),
                None=>reply.set_text("Servizio non verificabile."),
            }
        });
    });
    let (reply,reload)=(status.clone(),refresh.clone());
    activate.connect_clicked(move |button|{
        button.set_sensitive(false);reload.set_sensitive(false);
        let (reply,reload)=(reply.clone(),reload.clone());
        crate::settings_async::run_bounded("portal-start",Duration::from_secs(26),portals::activate,move |result|{
            reload.set_sensitive(true);
            reply.set_text(&match result{Some(Ok(()))=>"Portale attivo. Verifica le interfacce.".into(),Some(Err(e))=>e.to_string(),None=>"Avvio non confermato.".into()});
        });
    });
    b.append(&status);b.append(&refresh);b.append(&activate);parent.append(&b);
}
