//! Explicit, bounded system controls for NetworkManager and BlueZ.
//! No host service is changed while a Settings page is merely opened.
//! Commands take constant arguments only: never pass a user-provided shell string.
use gtk::{self, prelude::*};
use gtk::{Box as GtkBox, Button, Label, Orientation};
use std::process::Command;

fn label(text: &str, class: &str) -> Label {
    let label=Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class(class);
    label
}

fn control_row(title: &str, description: &str, button: &Button) -> GtkBox {
    let row=GtkBox::new(Orientation::Horizontal,12);
    row.add_css_class("settings-card");
    let description_column=GtkBox::new(Orientation::Vertical,4);
    description_column.set_hexpand(true);
    description_column.append(&label(title,"settings-row-title"));
    description_column.append(&label(description,"settings-row-description"));
    row.append(&description_column);
    button.add_css_class("settings-save");
    button.set_valign(gtk::Align::Center);
    row.append(button);
    row
}

fn parse_wifi_radio(output: &str) -> Option<bool> {
    match output.trim() {
        "enabled" => Some(true),
        "disabled" => Some(false),
        _ => None,
    }
}
fn wifi_radio() -> Option<bool> {
    let output=Command::new("nmcli").args(["radio","wifi"]).output().ok()?;
    if !output.status.success() {return None;}
    parse_wifi_radio(&String::from_utf8_lossy(&output.stdout))
}

fn parse_bluetooth_power(output: &str) -> Option<bool> {
    // bluetoothctl show is controller-specific. A missing controller is not
    // silently treated as an available, powered-off radio.
    if !output.lines().any(|line|line.trim_start().starts_with("Controller ")) {
        return None;
    }
    output.lines().find_map(|line| {
        match line.trim().strip_prefix("Powered: ")?.trim() {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        }
    })
}
fn bluetooth_power() -> Option<bool> {
    let output=Command::new("bluetoothctl").arg("show").output().ok()?;
    if !output.status.success() {return None;}
    parse_bluetooth_power(&String::from_utf8_lossy(&output.stdout))
}

/// Wi-Fi detection and button operations are asynchronous. No service
/// command can block GTK first paint or navigation to the Network page.
pub fn append_wifi(page: &GtkBox) {
    let status=label("Rilevamento Wi-Fi…","settings-row-description");
    let button=Button::with_label("Wi-Fi");
    button.set_sensitive(false);
    button.set_tooltip_text(Some(
        "Modifica la radio Wi-Fi di Linux; disattivarla può interrompere la connessione."
    ));
    let row=control_row("Wi-Fi",
        "Attiva o disattiva la radio Wi-Fi del sistema. Una disattivazione interrompe le connessioni wireless.",
        &button);
    row.set_visible(false);
    let feedback=label("","settings-action-feedback");
    page.append(&status);
    page.append(&row);
    page.append(&feedback);
    let ready_button=button.clone();
    let ready_row=row.clone();
    let ready_status=status.clone();
    crate::settings_async::run("wifi-detect",wifi_radio,move |result|{
        match result.flatten(){
            Some(enabled)=>{
                ready_button.set_label(if enabled {"Disattiva Wi-Fi"}else{"Attiva Wi-Fi"});
                ready_button.set_sensitive(true);
                ready_row.set_visible(true);
                ready_status.set_visible(false);
            },
            None=>ready_status.set_text(
                "Controllo Wi-Fi non disponibile tramite NetworkManager."),
        }
    });
    button.connect_clicked(move |button|{
        button.set_sensitive(false);
        feedback.set_text("Aggiornamento Wi-Fi in corso…");
        let ui_button=button.clone();
        let ui_feedback=feedback.clone();
        crate::settings_async::run("wifi-toggle",move ||{
            // Verify current state only after an explicit user click.
            let Some(current)=wifi_radio() else{return (false,None);};
            let next=if current {"off"}else{"on"};
            let successful=Command::new("nmcli").args(["radio","wifi",next])
                .status().is_ok_and(|status|status.success());
            (successful,if successful {wifi_radio()}else{None})
        },move |result|{
            ui_button.set_sensitive(true);
            match result {
                Some((true,Some(actual)))=>{
                    ui_button.set_label(if actual {"Disattiva Wi-Fi"}else{"Attiva Wi-Fi"});
                    ui_feedback.set_text(if actual {"Wi-Fi attivo."}else{"Wi-Fi disattivato."});
                },
                Some((true,None))=>ui_feedback.set_text(
                    "Comando inviato, ma lo stato Wi-Fi non è verificabile."),
                _=>ui_feedback.set_text(
                    "Impossibile cambiare il Wi-Fi. Verifica NetworkManager e i permessi."),
            }
        });
    });
}

/// Bluetooth adapter detection and explicit power operations stay off GTK.
pub fn append_bluetooth(page: &GtkBox) {
    let status=label("Rilevamento Bluetooth…","settings-row-description");
    let button=Button::with_label("Bluetooth");
    button.set_sensitive(false);
    button.set_tooltip_text(Some("Accende o spegne l'adattatore Bluetooth predefinito di Linux."));
    let row=control_row("Bluetooth",
        "Controlla l'adattatore predefinito. Spegnerlo disconnette i dispositivi associati.",
        &button);
    row.set_visible(false);
    let feedback=label("","settings-action-feedback");
    page.append(&status);
    page.append(&row);
    page.append(&feedback);
    let ready_button=button.clone();
    let ready_row=row.clone();
    let ready_status=status.clone();
    crate::settings_async::run("bluetooth-detect",bluetooth_power,move |result|{
        match result.flatten(){
            Some(enabled)=>{
                ready_button.set_label(if enabled {"Disattiva Bluetooth"}else{"Attiva Bluetooth"});
                ready_button.set_sensitive(true);
                ready_row.set_visible(true);
                ready_status.set_visible(false);
            },
            None=>ready_status.set_text(
                "Nessun controller Bluetooth gestibile tramite BlueZ."),
        }
    });
    button.connect_clicked(move |button|{
        button.set_sensitive(false);
        feedback.set_text("Aggiornamento Bluetooth in corso…");
        let ui_button=button.clone();
        let ui_feedback=feedback.clone();
        crate::settings_async::run("bluetooth-toggle",move ||{
            let Some(current)=bluetooth_power() else{return (false,None);};
            let next=if current {"off"}else{"on"};
            let successful=Command::new("bluetoothctl").args(["power",next])
                .status().is_ok_and(|status|status.success());
            (successful,if successful {bluetooth_power()}else{None})
        },move |result|{
            ui_button.set_sensitive(true);
            match result{
                Some((true,Some(actual)))=>{
                    ui_button.set_label(if actual {"Disattiva Bluetooth"}else{"Attiva Bluetooth"});
                    ui_feedback.set_text(if actual {"Bluetooth attivo."}else{"Bluetooth disattivato."});
                },
                Some((true,None))=>ui_feedback.set_text(
                    "Comando inviato, ma il controller non risponde."),
                _=>ui_feedback.set_text(
                    "Impossibile cambiare il Bluetooth. Verifica BlueZ e i permessi."),
            }
        });
    });
}

/// Explicit wireless operations shared by both Melania compositors.
pub fn append_wifi_networks(page:&GtkBox){
    use melania_services as services;
    use std::{cell::RefCell,rc::Rc,time::Duration};
    let section=GtkBox::new(Orientation::Vertical,8);section.add_css_class("settings-card");
    section.append(&label("Reti Wi-Fi disponibili","settings-row-title"));
    section.append(&label("La connessione modifica la rete Linux anche nella sessione ospitante. Le password non vengono ricordate.","settings-row-description"));
    let scan=Button::with_label("Cerca reti");scan.add_css_class("settings-save");
    let choices=gtk::ComboBoxText::new();choices.set_hexpand(true);choices.set_sensitive(false);
    let secret=gtk::PasswordEntry::new();secret.set_placeholder_text(Some("Password della rete"));secret.set_show_peek_icon(true);secret.set_visible(false);
    let connect=Button::with_label("Connetti");connect.add_css_class("settings-save");connect.set_sensitive(false);
    let status=label("Avvia una ricerca per vedere le reti vicine.","settings-action-feedback");
    let networks=Rc::new(RefCell::new(Vec::<services::WifiAccessPoint>::new()));
    let selected=networks.clone();let password=secret.clone();let action=connect.clone();let feedback=status.clone();
    choices.connect_changed(move |combo|{
        password.set_text("");
        let ap=combo.active_id().and_then(|id|selected.borrow().iter().find(|ap|ap.bssid==id.as_str()).cloned());
        let key=ap.as_ref().and_then(|ap|ap.key_management());
        password.set_visible(matches!(key,Some("wpa-psk"|"sae")));
        action.set_sensitive(key.is_some() && ap.as_ref().is_some_and(|ap|!ap.active));
        if let Some(ap)=ap{
            feedback.set_text(if ap.active{"Rete già connessa."}else if key.is_none(){"Autenticazione non supportata: usa la configurazione avanzata di NetworkManager."}else{"Seleziona Connetti per cambiare rete."});
        }
    });
    let items=networks.clone();let combo=choices.clone();let action=connect.clone();let feedback=status.clone();let password=secret.clone();
    scan.connect_clicked(move |button|{
        button.set_sensitive(false);combo.set_sensitive(false);action.set_sensitive(false);password.set_text("");password.set_visible(false);
        items.borrow_mut().clear();combo.remove_all();feedback.set_text("Ricerca reti in corso…");
        let (button,combo,items,feedback)=(button.clone(),combo.clone(),items.clone(),feedback.clone());
        crate::settings_async::run_bounded("wifi-scan",Duration::from_secs(16),move ||services::wifi_access_points(true),move |result|{
            button.set_sensitive(true);
            match result{
                Some(Ok(aps))=>{
                    *items.borrow_mut()=aps;
                    for ap in items.borrow().iter(){
                        let security=if ap.key_management()==Some("open"){"Aperta"}else{ap.security.as_str()};
                        combo.append(Some(&ap.bssid),&format!("{} · {}% · {}{}",ap.ssid,ap.signal,security,if ap.active{" · Connessa"}else{""}));
                    }
                    if items.borrow().is_empty(){feedback.set_text("Nessuna rete visibile.");}
                    else{combo.set_sensitive(true);combo.set_active(Some(0));}
                }
                Some(Err(error))=>feedback.set_text(&error.to_string()),
                None=>feedback.set_text("Ricerca interrotta o scaduta."),
            }
        });
    });
    let feedback=status.clone();let selector=choices.clone();let scan_button=scan.clone();let password=secret.clone();let available=networks.clone();
    connect.connect_clicked(move |button|{
        let Some(id)=selector.active_id().map(|s|s.to_string())else{return;};
        let Some(ap)=available.borrow().iter().find(|a|a.bssid==id).cloned()else{return;};
        let key=ap.key_management();
        if key.is_none()||ap.active{return;}
        let pass=if key==Some("open"){None}else{Some(password.text().to_string())};
        password.set_text("");button.set_sensitive(false);selector.set_sensitive(false);scan_button.set_sensitive(false);password.set_sensitive(false);
        feedback.set_text("Connessione in corso…");
        let (button,selector,scan_button,password,feedback)=(button.clone(),selector.clone(),scan_button.clone(),password.clone(),feedback.clone());
        crate::settings_async::run_bounded("wifi-connect",Duration::from_secs(65),move ||services::connect_wifi_access_point(&id,pass.as_deref()),move |result|{
            scan_button.set_sensitive(true);password.set_sensitive(true);
            selector.set_sensitive(true);
            match result{
                Some(Ok(()))=>{feedback.set_text("Connessione confermata. Cerca di nuovo le reti per aggiornare lo stato.");button.set_sensitive(false);}
                Some(Err(error))=>{feedback.set_text(&error.to_string());button.set_sensitive(true);}
                None=>{feedback.set_text("Stato non confermato. Aggiorna prima di riprovare.");button.set_sensitive(false);}
            }
        });
    });
    section.append(&scan);section.append(&choices);section.append(&secret);section.append(&connect);section.append(&status);page.append(&section);
}

pub fn append_bluetooth_devices(page:&GtkBox){
    use melania_services as services;
    use std::time::Duration;
    let section=GtkBox::new(Orientation::Vertical,8);section.add_css_class("settings-card");
    section.append(&label("Dispositivi Bluetooth","settings-row-title"));
    section.append(&label("Ricerca dispositivi vicini, associa con PIN o codice di conferma e gestisci quelli già associati. Le nuove associazioni sono disponibili solo nella sessione autonoma autorizzata.","settings-row-description"));
    let scan=Button::with_label("Cerca dispositivi vicini");scan.add_css_class("settings-save");
    let discovered=gtk::ComboBoxText::new();discovered.set_sensitive(false);
    let pair=Button::with_label("Associa dispositivo selezionato");pair.add_css_class("settings-save");pair.set_sensitive(false);
    let pair_allowed=services::sleep_session_allowed(|key|std::env::var(key).ok());
    let pair_action=pair.clone();discovered.connect_changed(move |combo|{pair_action.set_sensitive(pair_allowed&&combo.active_id().is_some());});
    let paired=gtk::ComboBoxText::new();paired.set_sensitive(false);
    let refresh=Button::with_label("Aggiorna associati");refresh.add_css_class("settings-save");
    let actions=GtkBox::new(Orientation::Horizontal,6);
    let connect=Button::with_label("Connetti");let disconnect=Button::with_label("Disconnetti");let forget=Button::with_label("Dissocia");
    for button in [&connect,&disconnect,&forget]{button.set_sensitive(false);actions.append(button);}
    let status=label("","settings-action-feedback");
    crate::bluetooth_agent::attach(&pair,&discovered,&section,&status);
    let list=discovered.clone();let feedback=status.clone();let refresh_button=refresh.clone();let scan_actions=actions.clone();
    scan.connect_clicked(move |button|{
        button.set_sensitive(false);refresh_button.set_sensitive(false);scan_actions.set_sensitive(false);list.remove_all();list.set_sensitive(false);
        feedback.set_text("Ricerca Bluetooth in corso…");
        let (button,list,feedback,refresh_button,scan_actions)=(button.clone(),list.clone(),feedback.clone(),refresh_button.clone(),scan_actions.clone());
        crate::settings_async::run_bounded("bluetooth-scan",Duration::from_secs(20),services::discover_bluetooth_devices,move |result|{
            button.set_sensitive(true);refresh_button.set_sensitive(true);scan_actions.set_sensitive(true);
            match result{
                Some(Ok(devices))=>{
                    for d in &devices{list.append(Some(&d.id),&format!("{} · {}",d.label,d.id));}
                    list.set_sensitive(!devices.is_empty());if !devices.is_empty(){list.set_active(Some(0));}
                    feedback.set_text(if devices.is_empty(){"Nessun dispositivo rilevato."}else{"Dispositivi conosciuti da BlueZ dopo la ricerca."});
                }
                Some(Err(error))=>feedback.set_text(&error.to_string()),
                None=>feedback.set_text("Ricerca non confermata."),
            }
        });
    });
    let list=paired.clone();let feedback=status.clone();let scan_button=scan.clone();let pair_refresh=pair.clone();let available=discovered.clone();
    let action_buttons=[connect.clone(),disconnect.clone(),forget.clone()];
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);scan_button.set_sensitive(false);pair_refresh.set_sensitive(false);list.remove_all();list.set_sensitive(false);
        for b in &action_buttons{b.set_sensitive(false);}
        let (button,list,feedback,scan_button,action_buttons,pair_refresh,available)=(button.clone(),list.clone(),feedback.clone(),scan_button.clone(),action_buttons.clone(),pair_refresh.clone(),available.clone());
        feedback.set_text("Lettura dispositivi associati…");
        crate::settings_async::run_bounded("bluetooth-paired",Duration::from_secs(10),services::paired_bluetooth_devices,move |result|{
            button.set_sensitive(true);scan_button.set_sensitive(true);pair_refresh.set_sensitive(pair_allowed&&available.active_id().is_some());
            match result{
                Some(Ok(devices))=>{
                    for d in &devices{list.append(Some(&d.id),&format!("{} · {}",d.label,if d.active{"Connesso"}else{"Disconnesso"}));}
                    if !devices.is_empty(){list.set_active(Some(0));list.set_sensitive(true);for b in &action_buttons{b.set_sensitive(true);}}
                    feedback.set_text(if devices.is_empty(){"Nessun dispositivo associato."}else{"Scegli un dispositivo."});
                }
                Some(Err(error))=>feedback.set_text(&error.to_string()),
                None=>feedback.set_text("Elenco non disponibile."),
            }
        });
    });
    let confirm=gtk::CheckButton::with_label("Confermo di voler rimuovere l'associazione");
    for (button,operation,remove) in [(&connect,services::connect_paired_bluetooth as fn(&str)->services::Result<()>,false),
        (&disconnect,services::disconnect_bluetooth,false),(&forget,services::forget_bluetooth,true)]{
        let list=paired.clone();let feedback=status.clone();let refresh=refresh.clone();let scan=scan.clone();let actions=actions.clone();let confirm=confirm.clone();let pair_action=pair.clone();
        button.connect_clicked(move |_|{
            let Some(id)=list.active_id().map(|id|id.to_string())else{return;};
            if remove&&!confirm.is_active(){feedback.set_text("Conferma prima la rimozione dell'associazione.");return;}
            confirm.set_active(false);list.set_sensitive(false);refresh.set_sensitive(false);scan.set_sensitive(false);actions.set_sensitive(false);pair_action.set_sensitive(false);
            feedback.set_text("Operazione Bluetooth in corso…");
            let (feedback,refresh,scan,actions)=(feedback.clone(),refresh.clone(),scan.clone(),actions.clone());
            // Require a fresh inventory after every action, including failure.
            crate::settings_async::run_bounded("bluetooth-action",Duration::from_secs(45),move ||operation(&id),move |result|{
                scan.set_sensitive(true);refresh.set_sensitive(true);actions.set_sensitive(true);
                refresh.emit_by_name::<()>("clicked",&[]);
                match result{
                    Some(Ok(()))=>feedback.set_text("Operazione confermata. Aggiorna l'elenco."),
                    Some(Err(error))=>feedback.set_text(&error.to_string()),
                    None=>feedback.set_text("Stato non confermato. Aggiorna l'elenco."),
                }
            });
        });
    }
    section.append(&scan);section.append(&discovered);section.append(&pair);section.append(&refresh);section.append(&paired);section.append(&actions);section.append(&confirm);section.append(&status);page.append(&section);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wifi_state_is_strictly_parsed() {
        assert_eq!(parse_wifi_radio("enabled\n"),Some(true));
        assert_eq!(parse_wifi_radio("disabled"),Some(false));
        assert_eq!(parse_wifi_radio("unavailable"),None);
        assert_eq!(parse_wifi_radio("enabled; echo unsafe"),None);
    }
    #[test]
    fn bluetooth_requires_a_real_controller_and_boolean_power() {
        assert_eq!(parse_bluetooth_power("Controller AA:BB:CC test\n    Powered: yes\n"),Some(true));
        assert_eq!(parse_bluetooth_power("Controller AA:BB:CC test\n    Powered: no\n"),Some(false));
        assert_eq!(parse_bluetooth_power("Powered: yes"),None);
        assert_eq!(parse_bluetooth_power("Controller aa\nPowered: maybe"),None);
    }
}
