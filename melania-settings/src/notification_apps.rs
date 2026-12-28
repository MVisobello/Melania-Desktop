//! Settings row for ordinary application notifications. The daemon identifies
//! senders from the session bus; the settings page never trusts display names.
use gtk::{prelude::*, Box as GtkBox, Button, Orientation, Switch};
use melania_notify_core::{app_rules::{eligible_executable, read_rules, rules_path, set_blocked},
    read_snapshot,snapshot_path};
use std::{cell::Cell,collections::BTreeSet,path::Path,rc::Rc,time::Duration};

pub fn append(page:&GtkBox){
    page.append(&super::section("Notifiche delle applicazioni"));
    page.append(&super::text("Disattiva i futuri avvisi ordinari di singole applicazioni. Le notifiche urgenti, di sistema e di autenticazione, nonché quelle di origine non verificabile, restano consentite. Non disturbare rimane indipendente.", "settings-row-description"));
    let refresh=Button::with_label("Aggiorna elenco applicazioni");
    refresh.add_css_class("settings-save");
    refresh.set_halign(gtk::Align::Start);
    page.append(&refresh);
    let list=GtkBox::new(Orientation::Vertical,8);
    page.append(&list);
    let feedback=super::text("","settings-subtitle");
    page.append(&feedback);
    // Keep the catalogue refresh explicit: a page at startup should not poll
    // notification history, and refreshing must not disrupt an active switch.
    let load=Rc::new(move || {
        while let Some(child)=list.first_child(){list.remove(&child);}
        let path=match rules_path(){
            Ok(path)=>path,
            Err(error)=>{list.append(&super::text(&format!("Impossibile leggere le preferenze: {error}"),"settings-row-description"));return;},
        };
        let rules=match read_rules(&path){
            Ok(rules)=>rules,
            Err(error)=>{list.append(&super::text(&format!("Preferenze non disponibili: {error}. Nessun avviso è bloccato da regole non valide.","settings-row-description")));return;},
        };
        let snapshot=snapshot_path().and_then(|path|read_snapshot(&path));
        let active=snapshot.is_ok();
        let mut keys:BTreeSet<String>=rules.blocked.iter().cloned().collect();
        if let Ok(snapshot)=snapshot{
            keys.extend(snapshot.applications.into_iter().filter(|key|eligible_executable(key)));
        }
        if keys.is_empty(){
            list.append(&super::text(if active{
                "Nessuna applicazione identificata. Quando un'app invia un avviso ordinario, aggiorna l'elenco."
            }else{
                "Servizio notifiche Melania non disponibile. Riprova dalla sessione Melania."
            },"settings-row-description"));
            return;
        }
        if !active {list.append(&super::text("Servizio notifiche non disponibile. Puoi comunque modificare le regole già salvate.","settings-row-description"));}
        for key in keys{
            let row=GtkBox::new(Orientation::Horizontal,18);
            row.add_css_class("settings-card");
            let name=Path::new(&key).file_name().and_then(|name|name.to_str()).unwrap_or("Applicazione");
            let details=GtkBox::new(Orientation::Vertical,5);
            details.set_hexpand(true);
            details.append(&super::text(name,"settings-row-title"));
            let executable=super::text(&key,"settings-row-description");
            executable.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            executable.set_tooltip_text(Some(&key));
            details.append(&executable);
            row.append(&details);
            let enabled=!rules.blocked.contains(&key);
            let toggle=Switch::builder().active(enabled).build();
            toggle.add_css_class("settings-switch");
            toggle.set_valign(gtk::Align::Center);
            toggle.set_halign(gtk::Align::End);
            toggle.set_hexpand(false);
            toggle.set_vexpand(false);
            toggle.set_size_request(54,30);
            toggle.set_tooltip_text(Some(&format!("Consenti gli avvisi ordinari di {name}")));
            let updating=Rc::new(Cell::new(false));
            let previous=Rc::new(Cell::new(enabled));
            let fixture=key.ends_with("/DemoMail");
            let path=path.clone();let key=key.clone();let status=feedback.clone();
            toggle.connect_active_notify(move |switch|{
                if updating.get(){return;}
                let enabled=switch.is_active();
                match set_blocked(&path,&key,!enabled){
                    Ok(_)=>{
                        previous.set(enabled);
                        status.set_text(if enabled{"Avvisi ordinari consentiti."}else{"Avvisi ordinari disattivati; gli avvisi protetti restano consentiti."});
                    }
                    Err(error)=>{
                        updating.set(true);switch.set_active(previous.get());updating.set(false);
                        status.set_text(&format!("Impossibile salvare: {error}"));
                    }
                }
            });
            // Real control geometry for the isolated GTK integration test.
            // No simulated preference changes: Xvfb clicks this actual switch.
            if std::env::var_os("MELANIA_SMOKE_NOTIFICATION_APPS").is_some(){
                let weak=toggle.downgrade();
                if fixture{
                    gtk::glib::timeout_add_local(Duration::from_millis(100),move ||{
                        let Some(toggle)=weak.upgrade() else{return gtk::glib::ControlFlow::Break;};
                        if toggle.is_mapped(){
                            if let Some(window)=toggle.root().and_then(|root|root.downcast::<gtk::Window>().ok()){
                                if let Some(rect)=toggle.compute_bounds(&window){
                                    eprintln!("MELANIA_NOTIFICATION_SWITCH_RECT {} {}",
                                        (rect.x()+rect.width()/2.0) as i32,
                                        (rect.y()+rect.height()/2.0) as i32);
                                }
                            }
                        }
                        gtk::glib::ControlFlow::Continue
                    });
                }
            }
            row.append(&toggle);list.append(&row);
        }
    });
    let once=load.clone();
    refresh.connect_clicked(move |_|once());
    // Defer reading until the notifications page is first mapped. On return
    // refresh the catalogue from the real daemon and the latest saved rules.
    page.connect_map(move |_|load());
}
