//! Live, per-user panel preferences rendered in Melania's Settings UI.
//! No xfconf, no host panel changes and no fake controls.
use gtk::{self, prelude::*};
use gtk::{Box as GtkBox, Button, DropDown, Label, Orientation, Scale, SpinButton, Switch};
use melania_config::{self, Preferences};

fn label(txt:&str,style:&str)->Label {
    let l=Label::new(Some(txt));l.set_xalign(0.0);l.set_wrap(true);l.add_css_class(style);l
}
fn row(title:&str,description:&str,control:&impl IsA<gtk::Widget>)->GtkBox {
    let wrapper=GtkBox::new(Orientation::Horizontal,12);
    wrapper.add_css_class("settings-card");
    let text=GtkBox::new(Orientation::Vertical,4);
    text.set_hexpand(true);
    text.append(&label(title,"settings-row-title"));
    text.append(&label(description,"settings-row-description"));
    wrapper.append(&text);
    wrapper.append(control);
    wrapper
}
fn item_name(id:&str)->&str{
    match id{"overview"=>"Finestre aperte","settings"=>"Impostazioni pannello",
        "workspaces"=>"Spazi di lavoro","clipboard"=>"Appunti","quick"=>"Controlli rapidi",
        "notifications"=>"Notifiche","clock"=>"Orologio e calendario",_=>id}
}
fn render_items(list:&GtkBox,layout:&std::rc::Rc<std::cell::RefCell<melania_config::PanelLayout>>,status:&Label){
    while let Some(child)=list.first_child(){list.remove(&child);}
    let snapshot=layout.borrow().clone();
    for (index,id) in snapshot.order.iter().enumerate(){
        let wrapper=GtkBox::new(Orientation::Horizontal,8);wrapper.add_css_class("settings-card");
        let title=label(item_name(id),"settings-row-title");title.set_hexpand(true);wrapper.append(&title);
        let visible=gtk::CheckButton::new();visible.set_active(snapshot.visible(id));
        visible.set_sensitive(melania_config::PanelLayout::optional(id));
        visible.set_tooltip_text(Some(if visible.is_sensitive(){"Mostra elemento"}else{"Controllo essenziale"}));
        let state=layout.clone();let key=id.clone();let feedback=status.clone();
        visible.connect_toggled(move |check|{
            let mut next=state.borrow().clone();
            next.hidden.retain(|v|v!=&key);
            if !check.is_active()&&melania_config::PanelLayout::optional(&key){next.hidden.push(key.clone());}
            match melania_config::save_panel_layout(&next){
                Ok(())=>{*state.borrow_mut()=next;feedback.set_text("Disposizione aggiornata.");},
                Err(error)=>feedback.set_text(&format!("Salvataggio: {error}")),
            }
        });
        wrapper.append(&visible);
        for (glyph,delta,hint) in [("go-up-symbolic",-1,"Sposta prima"),("go-down-symbolic",1,"Sposta dopo")]{
            let button=Button::from_icon_name(glyph);button.set_tooltip_text(Some(hint));
            let other=index as i32+delta;
            button.set_sensitive(other>=0&&(other as usize)<snapshot.order.len());
            let state=layout.clone();let target=list.clone();let feedback=status.clone();let key=id.clone();
            button.connect_clicked(move |_|{
                let mut next=state.borrow().clone();
                let Some(current)=next.order.iter().position(|v|v==&key) else{return;};
                let other=current as i32+delta;
                if other<0||other as usize>=next.order.len(){return;}
                next.order.swap(current,other as usize);
                match melania_config::save_panel_layout(&next){
                    Ok(())=>{*state.borrow_mut()=next;render_items(&target,&state,&feedback);feedback.set_text("Disposizione aggiornata.");},
                    Err(error)=>feedback.set_text(&format!("Salvataggio: {error}")),
                }
            });
            wrapper.append(&button);
        }
        list.append(&wrapper);
    }
}
fn panel_item_editor()->GtkBox{
    let editor=GtkBox::new(Orientation::Vertical,8);
    editor.append(&label("Elementi della barra","settings-heading"));
    editor.append(&label("Cambia l'ordine o nascondi gli elementi facoltativi. Le modifiche sono immediate.","settings-row-description"));
    let list=GtkBox::new(Orientation::Vertical,6);editor.append(&list);
    let status=label("","settings-row-description");
    let state=std::rc::Rc::new(std::cell::RefCell::new(melania_config::load_panel_layout()));
    render_items(&list,&state,&status);
    let reset=Button::with_label("Ripristina ordine elementi");reset.add_css_class("settings-save");
    let target=list.clone();let feedback=status.clone();
    reset.connect_clicked(move |_|{
        let defaults=melania_config::PanelLayout::default();
        match melania_config::save_panel_layout(&defaults){
            Ok(())=>{*state.borrow_mut()=defaults;render_items(&target,&state,&feedback);feedback.set_text("Ordine originale ripristinato.");},
            Err(error)=>feedback.set_text(&format!("Ripristino: {error}")),
        }
    });
    editor.append(&reset);editor.append(&status);editor
}
pub fn page()->GtkBox {
    let prefs=melania_config::load().unwrap_or_default();
    let body=GtkBox::new(Orientation::Vertical,12);
    body.add_css_class("settings-body");
    body.append(&label("Pannello e barra delle applicazioni","settings-heading"));
    let height=SpinButton::with_range(52.0,96.0,1.0);
    height.set_value(prefs.panel_height as f64);
    height.set_numeric(true);
    height.set_valign(gtk::Align::Center);
    body.append(&row("Altezza del pannello",
        "Da 52 a 96 pixel logici; il valore originale resta 52.",&height));

    let position=DropDown::from_strings(&["In basso","In alto"]);
    position.set_selected(if prefs.panel_position=="top" {1} else {0});
    position.set_valign(gtk::Align::Center);
    body.append(&row("Posizione dello schermo",
        "Sposta anche il menu Start, il calendario e i pannelli rapidi sullo stesso bordo.",
        &position));

    let auto_hide=Switch::builder().active(prefs.panel_auto_hide).build();
    auto_hide.set_valign(gtk::Align::Center);
    body.append(&row("Nascondi automaticamente",
        "Lascia una sottile zona di richiamo sul bordo; sposta il puntatore per riaprire la barra.",
        &auto_hide));

    let opacity=Scale::with_range(Orientation::Horizontal,40.0,100.0,1.0);
    opacity.set_value(prefs.panel_opacity as f64);
    opacity.set_draw_value(true);
    opacity.set_digits(0);
    opacity.set_hexpand(true);
    opacity.set_size_request(160,-1);
    opacity.set_valign(gtk::Align::Center);
    body.append(&row("Opacità del pannello",
        "Dal 40% al 100%. Il valore Aero iniziale è 94%; non modifica le finestre.",
        &opacity));

    let group=Switch::builder().active(prefs.group_windows).build();group.set_valign(gtk::Align::Center);
    body.append(&row("Raggruppa finestre","Un pulsante per applicazione; si aggiorna senza riavvio.",&group));
    let previews=Switch::builder().active(prefs.preview_windows).build();previews.set_valign(gtk::Align::Center);
    body.append(&row("Anteprime al passaggio del mouse","Cattura della finestra con Smithay; titolo e icona con Labwc.",&previews));
    let feedback=label("",
        "settings-row-description");
    let action_row=GtkBox::new(Orientation::Horizontal,10);
    action_row.add_css_class("settings-action-row");
    let save=Button::with_label("Applica al pannello");
    save.add_css_class("settings-save");
    let reset=Button::with_label("Ripristina pannello");
    reset.add_css_class("settings-save");
    action_row.append(&save);
    action_row.append(&reset);
    body.append(&action_row);
    body.append(&feedback);
    body.append(&panel_item_editor());
    let info=feedback.clone();
    let h=height.clone();
    let p=position.clone();
    let hide=auto_hide.clone();
    let alpha=opacity.clone();let group_apply=group.clone();let preview_apply=previews.clone();
    save.connect_clicked(move |_|{
        // Reload before updating to avoid overwriting other Settings values
        // that were changed in another Melania window meanwhile.
        let mut latest=match melania_config::load(){
            Ok(saved)=>saved,
            Err(error)=>{info.set_text(&format!("Impossibile leggere le preferenze: {error}"));return;}
        };
        latest.panel_height=h.value_as_int().clamp(52,96) as u16;
        latest.panel_position=if p.selected()==1 {"top"} else {"bottom"}.to_string();
        latest.panel_auto_hide=hide.is_active();
        latest.panel_opacity=alpha.value().round().clamp(40.0,100.0) as u8;
        latest.group_windows=group_apply.is_active();latest.preview_windows=preview_apply.is_active();
        match melania_config::save(&latest) {
            Ok(())=>info.set_text(
                "Preferenze salvate. Il pannello Melania applica automaticamente la nuova configurazione."),
            Err(error)=>info.set_text(&format!("Impossibile salvare: {error}")),
        }
    });

    let info=feedback.clone();
    reset.connect_clicked(move |_|{
        // Reset geometry and panel options; leave unrelated user settings intact.
        let mut latest=match melania_config::load() {
            Ok(saved)=>saved,
            Err(error)=>{info.set_text(&format!("Impossibile leggere le preferenze: {error}"));return;}
        };
        let defaults=Preferences::default();
        latest.panel_height=defaults.panel_height;
        latest.panel_position=defaults.panel_position;
        latest.panel_auto_hide=defaults.panel_auto_hide;
        latest.panel_opacity=defaults.panel_opacity;
        latest.group_windows=defaults.group_windows;latest.preview_windows=defaults.preview_windows;
        match melania_config::save(&latest) {
            Ok(())=>{
                height.set_value(f64::from(defaults.panel_height));
                position.set_selected(0);
                auto_hide.set_active(false);
                opacity.set_value(f64::from(defaults.panel_opacity));
                group.set_active(defaults.group_windows);previews.set_active(defaults.preview_windows);
                info.set_text("Pannello ripristinato alla disposizione originale di Melania.");
            }
            Err(error)=>info.set_text(&format!("Impossibile ripristinare: {error}")),
        }
    });
    body
}
