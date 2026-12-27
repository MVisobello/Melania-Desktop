//! Secret Service status and explicit activation. No passwords are handled
//! by this page; unlocking and item management belong to the installed vault.
use gtk::{self,prelude::*,Box as GtkBox,Button,Label,Orientation};
use melania_services::{self as services,secret_service as vault};
use std::time::Duration;
fn label(text:&str)->Label{
    let l=Label::new(Some(text));l.set_xalign(0.0);l.set_wrap(true);l.add_css_class("settings-row-description");l
}
pub fn append(page:&GtkBox){
    let section=GtkBox::new(Orientation::Vertical,8);section.add_css_class("settings-card");
    section.append(&label("Portachiavi delle password"));
    section.append(&label("Secret Service protegge le credenziali tramite il portachiavi di Linux. Melania non legge né salva le password qui."));
    let status=label("Verifica lo stato del servizio.");
    let refresh=Button::with_label("Verifica portachiavi");
    let activate=Button::with_label("Avvia il servizio");activate.set_sensitive(false);
    let allowed=services::sleep_session_allowed(|key|std::env::var(key).ok());
    let (reply,start)=(status.clone(),activate.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);start.set_sensitive(false);
        let (button,reply,start)=(button.clone(),reply.clone(),start.clone());
        crate::settings_async::run_bounded("secret-service-status",Duration::from_secs(5),vault::status,move |result|{
            button.set_sensitive(true);
            match result{
                Some(Ok(vault::SecretServiceState::Running))=>reply.set_text("Servizio attivo. Lo stato di sblocco non è verificato."),
                Some(Ok(vault::SecretServiceState::Inactive))=>{reply.set_text(if allowed{"Servizio inattivo: puoi richiederne l'avvio."}else{"Servizio inattivo. Avvio bloccato in questa sessione."});start.set_sensitive(allowed);},
                Some(Err(error))=>reply.set_text(&error.to_string()),
                None=>reply.set_text("Stato non verificabile."),
            }
        });
    });
    let (reply,reload)=(status.clone(),refresh.clone());
    activate.connect_clicked(move |button|{
        button.set_sensitive(false);reload.set_sensitive(false);
        let (reply,reload)=(reply.clone(),reload.clone());
        crate::settings_async::run_bounded("secret-service-activate",Duration::from_secs(23),vault::activate,move |result|{
            reply.set_text(&match result{Some(Ok(()))=>"Servizio attivo. Sblocco gestito dal fornitore.".into(),Some(Err(e))=>e.to_string(),None=>"Avvio non confermato.".into()});reload.set_sensitive(true);
        });
    });
    section.append(&status);section.append(&refresh);section.append(&activate);
    crate::system_integrations::append_tool(&section,crate::system_integrations::Tool::Keyring);
    page.append(&section);
}
