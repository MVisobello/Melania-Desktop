//! Shared GTK device controls, independent of the window compositor.
//! User actions are explicit and use the Linux services, not mock state.
use gtk::{self,gio,prelude::*,Box as GtkBox,Button,Label,Orientation};
use melania_services as services;
use std::{cell::RefCell,rc::Rc,time::Duration};

fn label(text:&str)->Label{
    let l=Label::new(Some(text));l.set_xalign(0.0);l.set_wrap(true);l.add_css_class("settings-row-description");l
}
fn section(parent:&GtkBox,title:&str)->GtkBox{
    let b=GtkBox::new(Orientation::Vertical,8);b.add_css_class("settings-card");
    let heading=label(title);heading.add_css_class("settings-row-title");b.append(&heading);parent.append(&b);b
}
fn feedback<T>(result:Option<services::Result<T>>,status:&Label){
    match result{Some(Ok(_))=>status.set_text("Operazione confermata."),
        Some(Err(e))=>status.set_text(&e.to_string()),None=>status.set_text("Servizio non risponde; aggiorna lo stato.")}
}
pub fn append_audio(parent:&GtkBox){
    let b=section(parent,"Dispositivi di ingresso e uscita");
    b.append(&label("Le modifiche riguardano il server audio Linux, anche fuori dall'anteprima."));
    for (title,list,select) in [
        ("Uscita audio",services::audio_sinks as fn()->services::Result<Vec<services::QuickDevice>>,services::select_audio_sink as fn(&str)->services::Result<()>),
        ("Ingresso / microfono",services::audio_sources,services::select_audio_source)]{
        b.append(&label(title));
        let row=GtkBox::new(Orientation::Horizontal,6);
        let combo=gtk::ComboBoxText::new();combo.set_hexpand(true);combo.set_sensitive(false);
        let refresh=Button::with_label("Aggiorna");let apply=Button::with_label("Seleziona");apply.set_sensitive(false);
        let status=label("");
        let (choices,action,reply)=(combo.clone(),apply.clone(),status.clone());
        refresh.connect_clicked(move |button|{
            button.set_sensitive(false);choices.set_sensitive(false);action.set_sensitive(false);choices.remove_all();
            let (button,choices,action,reply)=(button.clone(),choices.clone(),action.clone(),reply.clone());
            crate::settings_async::run_bounded("audio-device-list",Duration::from_secs(10),list,move |result|{
                button.set_sensitive(true);
                match result{
                    Some(Ok(devices))=>{
                        let mut active=None;
                        for device in &devices{
                            choices.append(Some(&device.id),&format!("{}{}",device.label,if device.active{" · Predefinito"}else{""}));
                            if device.active{active=Some(device.id.clone());}
                        }
                        if let Some(id)=active{choices.set_active_id(Some(&id));}else if !devices.is_empty(){choices.set_active(Some(0));}
                        choices.set_sensitive(!devices.is_empty());action.set_sensitive(!devices.is_empty());
                        reply.set_text(if devices.is_empty(){"Nessun dispositivo."}else{"Scegli un dispositivo."});
                    }
                    other=>feedback(other,&reply),
                }
            });
        });
        let (choices,refresh_button,reply)=(combo.clone(),refresh.clone(),status.clone());
        apply.connect_clicked(move |button|{
            let Some(id)=choices.active_id().map(|id|id.to_string())else{return;};
            button.set_sensitive(false);choices.set_sensitive(false);refresh_button.set_sensitive(false);
            let (reply,refresh_button)=(reply.clone(),refresh_button.clone());
            crate::settings_async::run_bounded("audio-select",Duration::from_secs(16),move ||select(&id),move |result|{
                feedback(result,&reply);refresh_button.set_sensitive(true);
            });
        });
        row.append(&combo);row.append(&refresh);row.append(&apply);b.append(&row);b.append(&status);
    }
    let b=section(parent,"Volume per applicazione");
    let refresh=Button::with_label("Aggiorna applicazioni in riproduzione");
    let choices=gtk::ComboBoxText::new();choices.set_sensitive(false);
    let scale=gtk::Scale::with_range(Orientation::Horizontal,0.0,100.0,1.0);scale.set_draw_value(true);scale.set_sensitive(false);
    let apply=Button::with_label("Applica volume");let mute=Button::with_label("Attiva/disattiva muto");
    apply.set_sensitive(false);mute.set_sensitive(false);
    let status=label("Aggiorna per vedere gli stream audio attivi.");
    let streams=Rc::new(RefCell::new(Vec::<services::AudioStream>::new()));
    let (selected,level,apply_choice,mute_choice)=(streams.clone(),scale.clone(),apply.clone(),mute.clone());
    choices.connect_changed(move |combo|{
        let stream=combo.active_id().and_then(|id|selected.borrow().iter().find(|s|s.id.to_string()==id.as_str()).cloned());
        if let Some(stream)=stream{
            level.set_value(f64::from(stream.percent.min(100)));mute_choice.set_label(if stream.muted{"Riattiva audio"}else{"Disattiva audio"});
            level.set_sensitive(true);apply_choice.set_sensitive(true);mute_choice.set_sensitive(true);
        }else{level.set_sensitive(false);apply_choice.set_sensitive(false);mute_choice.set_sensitive(false);}
    });
    let (items,combo,reply,level,apply_button,mute_button)=(streams.clone(),choices.clone(),status.clone(),scale.clone(),apply.clone(),mute.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);combo.set_sensitive(false);combo.remove_all();items.borrow_mut().clear();
        level.set_sensitive(false);apply_button.set_sensitive(false);mute_button.set_sensitive(false);
        let (button,items,combo,reply)=(button.clone(),items.clone(),combo.clone(),reply.clone());
        crate::settings_async::run_bounded("audio-stream-list",Duration::from_secs(6),services::audio_streams,move |result|{
            button.set_sensitive(true);
            match result{
                Some(Ok(data))=>{
                    *items.borrow_mut()=data;
                    for stream in items.borrow().iter(){combo.append(Some(&stream.id.to_string()),&format!("{} · #{}",stream.name,stream.id));}
                    if items.borrow().is_empty(){reply.set_text("Nessuna applicazione in riproduzione.");}
                    else{combo.set_sensitive(true);combo.set_active(Some(0));reply.set_text("Scegli uno stream audio.");}
                }
                other=>feedback(other,&reply),
            }
        });
    });
    for (button,change_mute) in [(&apply,false),(&mute,true)]{
        let (items,combo,level,reply,refresh,apply,mute)=(streams.clone(),choices.clone(),scale.clone(),status.clone(),refresh.clone(),apply.clone(),mute.clone());
        button.connect_clicked(move |_|{
            let Some(stream)=combo.active_id().and_then(|id|items.borrow().iter().find(|s|s.id.to_string()==id.as_str()).cloned())else{return;};
            let value=level.value().round() as u8;let next_mute=!stream.muted;
            combo.set_sensitive(false);level.set_sensitive(false);apply.set_sensitive(false);mute.set_sensitive(false);refresh.set_sensitive(false);
            let (items,combo,level,reply,refresh,apply,mute)=(items.clone(),combo.clone(),level.clone(),reply.clone(),refresh.clone(),apply.clone(),mute.clone());
            crate::settings_async::run_bounded("audio-stream-change",Duration::from_secs(14),move ||{
                if change_mute{services::set_stream_mute(&stream,next_mute)}else{services::set_stream_volume(&stream,value)}
            },move |result|{
                refresh.set_sensitive(true);
                match result{
                    Some(Ok(actual))=>{
                        if let Some(saved)=items.borrow_mut().iter_mut().find(|s|s.id==actual.id){*saved=actual.clone();}
                        level.set_value(f64::from(actual.percent.min(100)));mute.set_label(if actual.muted{"Riattiva audio"}else{"Disattiva audio"});
                        combo.set_sensitive(true);level.set_sensitive(true);apply.set_sensitive(true);mute.set_sensitive(true);reply.set_text("Modifica confermata.");
                    }
                    other=>feedback(other,&reply),
                }
            });
        });
    }
    for w in [refresh.upcast::<gtk::Widget>(),choices.upcast(),scale.upcast(),apply.upcast(),mute.upcast(),status.upcast()]{b.append(&w);}
}
pub fn append_power(parent:&GtkBox){
    let b=section(parent,"Sospensione e ibernazione");
    let status=label("Verifica le capacità di logind. Le azioni sono bloccate nelle anteprime e senza blocco sicuro.");
    let refresh=Button::with_label("Verifica disponibilità");
    let suspend=Button::with_label("Sospendi");let hibernate=Button::with_label("Iberna");
    suspend.set_sensitive(false);hibernate.set_sensitive(false);
    let confirm=gtk::CheckButton::with_label("Confermo di sospendere o ibernare il computer");
    let (s,h,reply)=(suspend.clone(),hibernate.clone(),status.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);s.set_sensitive(false);h.set_sensitive(false);
        let (button,s,h,reply)=(button.clone(),s.clone(),h.clone(),reply.clone());
        crate::settings_async::run_bounded("power-capabilities",Duration::from_secs(10),move ||{
            (services::sleep_session_allowed(|key|std::env::var(key).ok()),
             services::sleep_available(services::SleepMode::Suspend),services::sleep_available(services::SleepMode::Hibernate))
        },move |result|{
            button.set_sensitive(true);
            if let Some((allowed,support_s,support_h))=result{
                let desc=|r:&services::Result<bool>|match r{Ok(true)=>"Disponibile",Ok(false)=>"Non autorizzata o non supportata",Err(_)=>"Non verificabile"};
                reply.set_text(&format!("Sospensione: {} · Ibernazione: {}{}",desc(&support_s),desc(&support_h),if allowed{""}else{" · Azioni bloccate in questa sessione"}));
                s.set_sensitive(allowed&&matches!(support_s,Ok(true)));h.set_sensitive(allowed&&matches!(support_h,Ok(true)));
            }else{reply.set_text("Capacità non verificabili.");}
        });
    });
    for (button,mode) in [(&suspend,services::SleepMode::Suspend),(&hibernate,services::SleepMode::Hibernate)]{
        let (confirm,reply,s,h,refresh)=(confirm.clone(),status.clone(),suspend.clone(),hibernate.clone(),refresh.clone());
        button.connect_clicked(move |_|{
            if !confirm.is_active(){reply.set_text("Conferma prima l'azione.");return;}
            confirm.set_active(false);s.set_sensitive(false);h.set_sensitive(false);refresh.set_sensitive(false);
            let (reply,refresh)=(reply.clone(),refresh.clone());
            crate::settings_async::run_bounded("power-sleep",Duration::from_secs(50),move ||services::request_sleep(mode),move |result|{
                refresh.set_sensitive(true);feedback(result,&reply);
            });
        });
    }
    for w in [status.upcast::<gtk::Widget>(),refresh.upcast(),confirm.upcast(),suspend.upcast(),hibernate.upcast()]{b.append(&w);}
}
fn removable(volume:&gio::Volume)->bool{
    volume.drive().is_some_and(|drive|drive.is_media_removable()||drive.is_removable())
}
fn render_volumes(list:&GtkBox,status:&Label){
    while let Some(child)=list.first_child(){list.remove(&child);}
    let volumes=gio::VolumeMonitor::get().volumes();
    for volume in volumes.into_iter().filter(removable).take(64){
        let row=GtkBox::new(Orientation::Vertical,5);row.add_css_class("settings-card");
        row.append(&label(&format!("{} · {}",volume.name(),if volume.get_mount().is_some(){"Montato"}else{"Non montato"})));
        let actions=GtkBox::new(Orientation::Horizontal,6);
        if let Some(mount)=volume.get_mount(){
            if mount.root().uri()!="file:///"{
                for (title,eject,allowed) in [("Smonta",false,mount.can_unmount()),("Espelli",true,mount.can_eject())]{
                    if !allowed{continue;}
                    let button=Button::with_label(title);let target=mount.clone();let list=list.clone();let status=status.clone();
                    button.connect_clicked(move |_|{
                        let parent=list.root().and_then(|r|r.downcast::<gtk::Window>().ok());
                        let dialog=gtk::MessageDialog::new(parent.as_ref(),gtk::DialogFlags::MODAL,gtk::MessageType::Question,gtk::ButtonsType::None,"Rimuovere il dispositivo?");
                        dialog.set_secondary_text(Some("Chiudi i file e attendi la fine delle copie. L'operazione non sarà forzata."));
                        dialog.add_button("Annulla",gtk::ResponseType::Cancel);dialog.add_button(title,gtk::ResponseType::Accept);
                        let (target,list,status)=(target.clone(),list.clone(),status.clone());
                        dialog.connect_response(move |dialog,response|{
                            dialog.close();if response!=gtk::ResponseType::Accept{return;}
                            let op=gtk::MountOperation::new(list.root().and_then(|r|r.downcast::<gtk::Window>().ok()).as_ref());
                            let cancel=gio::Cancellable::new();let (list_done,status_done)=(list.clone(),status.clone());
                            list.set_sensitive(false);
                            let done=move |result:Result<(),gtk::glib::Error>|{
                                status_done.set_text(&match result{Ok(())=>"Operazione completata.".into(),Err(e)=>format!("Operazione non riuscita: {e}")});
                                list_done.set_sensitive(true);render_volumes(&list_done,&status_done);
                            };
                            if eject{target.eject_with_operation(gio::MountUnmountFlags::NONE,Some(&op),Some(&cancel),done);}
                            else{target.unmount_with_operation(gio::MountUnmountFlags::NONE,Some(&op),Some(&cancel),done);}
                        });dialog.present();
                    });actions.append(&button);
                }
            }
        }else if volume.can_mount(){
            let button=Button::with_label("Monta");let target=volume.clone();let list=list.clone();let status=status.clone();
            button.connect_clicked(move |_|{
                let op=gtk::MountOperation::new(list.root().and_then(|r|r.downcast::<gtk::Window>().ok()).as_ref());
                let cancel=gio::Cancellable::new();let (list_done,status_done)=(list.clone(),status.clone());
                list.set_sensitive(false);
                target.mount(gio::MountMountFlags::NONE,Some(&op),Some(&cancel),move |result|{
                    status_done.set_text(&match result{Ok(())=>"Volume montato.".into(),Err(e)=>format!("Montaggio non riuscito: {e}")});
                    list_done.set_sensitive(true);render_volumes(&list_done,&status_done);
                });
            });actions.append(&button);
        }
        row.append(&actions);list.append(&row);
    }
    if list.first_child().is_none(){list.append(&label("Nessun volume rimovibile rilevato."));}
}
pub fn append_storage(parent:&GtkBox){
    let b=section(parent,"Unità rimovibili");
    let auto=gtk::CheckButton::with_label("Monta automaticamente le nuove unità rimovibili");
    auto.set_active(melania_config::load().is_ok_and(|prefs|prefs.automount_removable));
    let auto_status=label("Disponibile nella sessione autonoma autorizzata; mai nelle anteprime. I volumi protetti richiedono il montaggio manuale.");
    let reply=auto_status.clone();
    auto.connect_toggled(move |check|{
        match melania_config::load().and_then(|mut prefs|{
            prefs.automount_removable=check.is_active();melania_config::save(&prefs)
        }){
            Ok(())=>reply.set_text(if check.is_active(){"Montaggio automatico abilitato per la sessione autonoma."}else{"Montaggio automatico disabilitato."}),
            Err(error)=>reply.set_text(&format!("Impossibile salvare la preferenza: {error}")),
        }
    });
    b.append(&auto);b.append(&auto_status);
    let status=label("Monta, smonta o espelli senza forzare. Le unità sono quelle esposte da GIO nel sistema Linux.");
    let list=GtkBox::new(Orientation::Vertical,6);let refresh=Button::with_label("Aggiorna dispositivi");
    let (target,reply)=(list.clone(),status.clone());
    refresh.connect_clicked(move |_|{if target.is_sensitive(){render_volumes(&target,&reply);}});
    b.append(&refresh);b.append(&list);b.append(&status);
    render_volumes(&list,&status);
}
