//! Real backlight control for Melania's Schermo settings.
//! brightnessctl targets the sysfs backlight class only (never keyboard LEDs).
//! Opening Settings performs read-only queries; changes require a button click.
use gtk::{self,prelude::*};
use gtk::{Box as GtkBox,Button,Label,Orientation,Scale};
use std::process::Command;

fn label(message:&str,class:&str)->Label {
    let text=Label::new(Some(message));
    text.set_xalign(0.0);
    text.set_wrap(true);
    text.add_css_class(class);
    text
}
fn raw_brightness(operation:&str)->Option<u64>{
    let output=Command::new("brightnessctl")
        .args(["-c","backlight",operation]).output().ok()?;
    if !output.status.success(){return None;}
    String::from_utf8_lossy(&output.stdout).trim().parse::<u64>().ok()
}
fn parse_percent(current:u64,maximum:u64)->Option<f64>{
    if maximum==0 || current>maximum{return None;}
    Some((current as f64*100.0/maximum as f64).clamp(0.0,100.0))
}
fn backlight_percent()->Option<f64>{
    parse_percent(raw_brightness("get")?,raw_brightness("max")?)
}

/// A real backlight slider is revealed only when brightnessctl detects
/// one. Device detection never blocks GTK page creation.
pub fn append_backlight(page:&GtkBox) {
    let status=label("Rilevamento retroilluminazione in corso…","settings-row-description");
    page.append(&status);
    let row=GtkBox::new(Orientation::Horizontal,9);
    row.add_css_class("settings-action-row");
    let value=Scale::with_range(Orientation::Horizontal,5.0,100.0,1.0);
    value.set_hexpand(true);
    value.set_tooltip_text(Some("Luminosità dello schermo interno, dal 5% al 100%"));
    let apply=Button::with_label("Applica luminosità");
    apply.add_css_class("settings-save");
    let refresh=Button::with_label("Aggiorna");
    refresh.add_css_class("settings-save");
    row.append(&value);
    row.append(&apply);
    row.append(&refresh);
    let current=label("","settings-row-description");
    let feedback=label("","settings-action-feedback");
    let controls=GtkBox::new(Orientation::Vertical,8);
    controls.append(&current);
    controls.append(&row);
    controls.append(&feedback);
    controls.set_visible(false);
    page.append(&controls);

    let ready_status=status.clone();
    let ready_controls=controls.clone();
    let ready_value=value.clone();
    let ready_current=current.clone();
    crate::settings_async::run("backlight-detect",backlight_percent,move |result|{
        match result.flatten() {
            Some(percent)=>{
                ready_value.set_value(percent.max(5.0));
                ready_current.set_text(&format!("Luminosità attuale: {percent:.0}%"));
                ready_controls.set_visible(true);
                ready_status.set_visible(false);
            },
            None=>ready_status.set_text(
                "Luminosità non disponibile: nessun dispositivo di retroilluminazione controllabile."),
        }
    });

    let level=value.clone();
    let current_status=current.clone();
    let message=feedback.clone();
    let refresh_button=refresh.clone();
    apply.connect_clicked(move |button|{
        let requested=format!("{}%",level.value().round().clamp(5.0,100.0) as u8);
        button.set_sensitive(false);
        refresh_button.set_sensitive(false);
        message.set_text("Applicazione luminosità in corso…");
        let action=button.clone();
        let reload=refresh_button.clone();
        let slider=level.clone();
        let reading=current_status.clone();
        let feedback=message.clone();
        // Only this explicit user click may write to the real backlight.
        crate::settings_async::run("backlight-set",move ||{
            let changed=Command::new("brightnessctl")
                .args(["-c","backlight","set",requested.as_str()]).status();
            let success=changed.is_ok_and(|result|result.success());
            (success,if success {backlight_percent()}else{None})
        },move |result|{
            action.set_sensitive(true);
            reload.set_sensitive(true);
            match result {
                Some((true,Some(actual)))=>{
                    slider.set_value(actual.max(5.0));
                    reading.set_text(&format!("Luminosità attuale: {actual:.0}%"));
                    feedback.set_text("Luminosità applicata.");
                },
                Some((true,None))=>feedback.set_text(
                    "Comando inviato, ma il valore non è verificabile."),
                _=>feedback.set_text(
                    "Impossibile regolare la luminosità. Verifica dispositivo e permessi."),
            }
        });
    });
    let level=value.clone();
    let status=current.clone();
    let message=feedback.clone();
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);
        message.set_text("Lettura luminosità in corso…");
        let action=button.clone();
        let slider=level.clone();
        let reading=status.clone();
        let feedback=message.clone();
        crate::settings_async::run("backlight-refresh",backlight_percent,move |result|{
            action.set_sensitive(true);
            match result.flatten() {
                Some(actual)=>{
                    slider.set_value(actual.max(5.0));
                    reading.set_text(&format!("Luminosità attuale: {actual:.0}%"));
                    feedback.set_text("");
                },
                None=>feedback.set_text("Impossibile leggere la luminosità dello schermo."),
            }
        });
    });
}

/// Enumerate actual session monitors, then optionally inspect/test advertised
/// output modes on a compositor exposing wlr-output-management.
pub fn append_outputs(page:&GtkBox){
    use melania_services as services;
    use std::{cell::RefCell,rc::Rc,time::Duration};
    let section=GtkBox::new(Orientation::Vertical,8);section.add_css_class("settings-card");
    section.append(&label("Monitor della sessione","settings-row-title"));
    let monitors=GtkBox::new(Orientation::Vertical,5);
    fn render(target:&GtkBox,model:&gtk::gio::ListModel){
        while let Some(child)=target.first_child(){target.remove(&child);}
        for i in 0..model.n_items().min(32){
            let Some(monitor)=model.item(i).and_downcast::<gtk::gdk::Monitor>()else{continue;};
            let rect=monitor.geometry();let hz=f64::from(monitor.refresh_rate())/1000.0;
            let name=monitor.model().map(|s|s.to_string()).unwrap_or_else(||format!("Monitor {}",i+1));
            target.append(&label(&format!("{name} · {} × {} logici · {:.2} Hz · Scala {} · Posizione {},{}",
                rect.width(),rect.height(),hz,monitor.scale_factor(),rect.x(),rect.y()),"settings-row-description"));
        }
        if target.first_child().is_none(){target.append(&label("Nessun monitor rilevato.","settings-row-description"));}
    }
    if let Some(display)=gtk::gdk::Display::default(){
        let model=display.monitors();render(&monitors,&model);
        let weak=monitors.downgrade();
        model.connect_items_changed(move |model,_,_,_|{if let Some(target)=weak.upgrade(){render(&target,model);}});
    }
    section.append(&monitors);
    let status=label("Le modalità e il test di scala richiedono wlr-output-management. Nessuna modifica effettiva al display.","settings-row-description");
    let refresh=Button::with_label("Leggi modalità disponibili");
    let outputs=gtk::ComboBoxText::new();let modes=gtk::ComboBoxText::new();
    let scale=gtk::SpinButton::with_range(1.0,3.0,0.25);scale.set_digits(2);
    let test=Button::with_label("Verifica modalità (senza applicare)");
    for w in [&outputs,&modes]{w.set_sensitive(false);}
    scale.set_sensitive(false);test.set_sensitive(false);
    let inventory=Rc::new(RefCell::new(Vec::<services::DisplayOutput>::new()));
    let (data,options,ratio,action)=(inventory.clone(),modes.clone(),scale.clone(),test.clone());
    outputs.connect_changed(move |combo|{
        options.remove_all();options.set_sensitive(false);ratio.set_sensitive(false);action.set_sensitive(false);
        let Some(id)=combo.active_id()else{return;};
        let snapshot=data.borrow();
        let Some(output)=snapshot.iter().find(|o|o.name==id.as_str())else{return;};
        if !output.enabled||output.modes.is_empty(){return;}
        for mode in &output.modes{options.append(Some(mode),mode);}
        if let Some(mode)=&output.current{options.set_active_id(Some(mode));}else{options.set_active(Some(0));}
        ratio.set_value(output.scale.clamp(1.0,3.0));options.set_sensitive(true);ratio.set_sensitive(true);action.set_sensitive(true);
    });
    let (data,choices,options,ratio,action,reply)=(inventory.clone(),outputs.clone(),modes.clone(),scale.clone(),test.clone(),status.clone());
    refresh.connect_clicked(move |button|{
        button.set_sensitive(false);choices.set_sensitive(false);options.set_sensitive(false);ratio.set_sensitive(false);action.set_sensitive(false);
        choices.remove_all();data.borrow_mut().clear();
        let (button,data,choices,reply)=(button.clone(),data.clone(),choices.clone(),reply.clone());
        crate::settings_async::run_bounded("output-inventory",Duration::from_secs(6),services::display_outputs,move |result|{
            button.set_sensitive(true);
            match result{
                Some(Ok(found))=>{
                    *data.borrow_mut()=found;
                    for output in data.borrow().iter(){choices.append(Some(&output.name),&format!("{} · {}",output.name,if output.enabled{"Attivo"}else{"Disattivato"}));}
                    if data.borrow().is_empty(){reply.set_text("Nessun output disponibile.");}
                    else{choices.set_sensitive(true);choices.set_active(Some(0));reply.set_text("Scegli una modalità pubblicizzata.");}
                }
                Some(Err(e))=>reply.set_text(&format!("Gestione output non disponibile: {e}")),
                None=>reply.set_text("Servizio output non disponibile."),
            }
        });
    });
    let (choices,options,ratio,reply,refresh_button)=(outputs.clone(),modes.clone(),scale.clone(),status.clone(),refresh.clone());
    test.connect_clicked(move |button|{
        let (Some(name),Some(mode))=(choices.active_id(),options.active_id())else{return;};
        let name=name.to_string();let mode=mode.to_string();let value=ratio.value();
        button.set_sensitive(false);refresh_button.set_sensitive(false);choices.set_sensitive(false);options.set_sensitive(false);ratio.set_sensitive(false);
        let (button,refresh_button,choices,options,ratio,reply)=(button.clone(),refresh_button.clone(),choices.clone(),options.clone(),ratio.clone(),reply.clone());
        crate::settings_async::run_bounded("output-test",Duration::from_secs(12),move ||services::test_display_mode(&name,&mode,value),move |result|{
            for w in [&button,&refresh_button]{w.set_sensitive(true);}
            choices.set_sensitive(true);options.set_sensitive(true);ratio.set_sensitive(true);
            reply.set_text(&match result{Some(Ok(()))=>"Test accettato dal compositore. Configurazione non modificata.".into(),Some(Err(e))=>e.to_string(),None=>"Test non confermato.".into()});
        });
    });
    for w in [refresh.upcast::<gtk::Widget>(),outputs.upcast(),modes.upcast(),scale.upcast(),test.upcast(),status.upcast()]{section.append(&w);}
    page.append(&section);
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn valid_brightness_ratio_is_bounded_and_not_divided_by_zero(){
        assert_eq!(parse_percent(50,100),Some(50.0));
        assert_eq!(parse_percent(0,200),Some(0.0));
        assert_eq!(parse_percent(100,100),Some(100.0));
        assert_eq!(parse_percent(120,100),None);
        assert_eq!(parse_percent(1,0),None);
    }
}
