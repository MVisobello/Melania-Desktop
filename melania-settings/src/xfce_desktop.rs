//! XFCE-style desktop wallpaper and icon visibility, applied to Melania's
//! own GTK4 background layer. The host desktop wallpaper is never altered.
use gtk::{self, prelude::*};
use gtk::{Box as GtkBox, Button, DropDown, Entry, Label, Orientation, Switch};
use melania_config::{self,Preferences};
use std::{fs,path::Path};

fn label(value:&str,class:&str)->Label {
    let l=Label::new(Some(value));l.set_xalign(0.0);l.set_wrap(true);
    l.add_css_class(class);l
}
fn valid_wallpaper(path:&str)->bool {
    if path.is_empty(){return true;}
    if path.len()>1024 || path.chars().any(char::is_control) {return false;}
    let file=Path::new(path);
    if !file.is_absolute() || !fs::metadata(file).is_ok_and(|m|m.is_file()&&m.len()<=40_000_000){
        return false;
    }
    file.extension().and_then(|ext|ext.to_str()).is_some_and(|ext|
        matches!(ext.to_ascii_lowercase().as_str(),"png"|"jpg"|"jpeg"|"webp"|"bmp"))
}
/// Independent optional output layout preferences. Reopening this page lists
/// the connected outputs; disconnected profiles remain saved but inactive.
fn output_wallpaper_controls(body:&GtkBox) {
    use gtk::gdk;
    use melania_config::output_wallpapers::{self as config,Mode};
    body.append(&label("Sfondi su più schermi","settings-section-heading"));
    body.append(&label("L'immagine comune e il suo adattamento valgono anche per il panorama. La Scrivania interattiva resta una sola; ogni altro schermo ha il proprio sfondo.","settings-row-description"));
    let prefs=config::load().unwrap_or_default();
    let mode=DropDown::from_strings(&["Stesso sfondo su tutti gli schermi","Sfondo diverso per schermo","Un solo panorama su tutti gli schermi"]);
    mode.set_selected(match prefs.mode{Mode::Common=>0,Mode::PerOutput=>1,Mode::Span=>2});
    body.append(&mode);
    let list=GtkBox::new(Orientation::Vertical,8);
    body.append(&list);
    let mut entries:Vec<(String,Entry)>=Vec::new();
    if let Some(display)=gdk::Display::default(){
        let monitors=display.monitors();
        let mut candidates=Vec::new();
        for index in 0..monitors.n_items().min(config::MAX_OUTPUTS as u32){
            if let Some(monitor)=monitors.item(index).and_then(|obj|obj.downcast::<gdk::Monitor>().ok()){
                if monitor.is_valid(){candidates.push((config::monitor_key(&monitor),monitor));}
            }
        }
        for (key,monitor) in &candidates{
            let Some(key)=key.as_ref().filter(|key|candidates.iter().filter(|(k,_)|k.as_ref()==Some(*key)).count()==1)else{continue;};
            let text=format!("{} · {}",monitor.connector().as_deref().unwrap_or("Schermo"),monitor.model().as_deref().unwrap_or("Modello non disponibile"));
            list.append(&label(&text,"settings-row-title"));
            let row=GtkBox::new(Orientation::Horizontal,8);
            let entry=Entry::new();entry.set_hexpand(true);
            entry.set_placeholder_text(Some("Vuoto = sfondo comune"));
            if let Some(path)=prefs.images.get(key){entry.set_text(path);}
            let browse=Button::with_label("Sfoglia…");browse.add_css_class("settings-save");
            row.append(&entry);row.append(&browse);list.append(&row);
            let chosen=entry.clone();
            browse.connect_clicked(move |_|{
                let chooser=gtk::FileChooserNative::new(Some("Sfondo di questo schermo"),None::<&gtk::Window>,gtk::FileChooserAction::Open,Some("Seleziona"),Some("Annulla"));
                let entry=chosen.clone();
                chooser.connect_response(move |dialog,response|{
                    if response==gtk::ResponseType::Accept{
                        if let Some(path)=dialog.file().and_then(|f|f.path()){entry.set_text(&path.to_string_lossy());}
                    }
                });
                chooser.show();
            });
            entries.push((key.clone(),entry));
        }
    }
    if entries.is_empty(){list.append(&label("Nessuno schermo con identità non ambigua disponibile. Verrà usato lo sfondo comune.","settings-row-description"));}
    list.set_sensitive(prefs.mode==Mode::PerOutput);
    mode.connect_selected_notify(move |mode|list.set_sensitive(mode.selected()==1));
    let apply=Button::with_label("Applica layout per schermi");apply.add_css_class("settings-save");body.append(&apply);
    let feedback=label("Disponibile nella sessione standard Melania con supporto layer-shell multi-output. Le preferenze si applicano agli schermi connessi; riapri la pagina per aggiornare l'elenco.","settings-row-description");
    body.append(&feedback);
    apply.connect_clicked(move |_|{
        let mut latest=match config::load(){Ok(v)=>v,Err(e)=>{feedback.set_text(&format!("Impossibile leggere i profili: {e}"));return;}};
        latest.mode=match mode.selected(){1=>Mode::PerOutput,2=>Mode::Span,_=>Mode::Common};
        if latest.mode==Mode::PerOutput {
            for (key,input) in &entries{
                let path=input.text().trim().to_owned();
                if path.is_empty(){latest.images.remove(key);continue;}
                if !valid_wallpaper(&path)||!config::valid_image_path(&path)||!gtk::gdk_pixbuf::Pixbuf::file_info(&path).is_some_and(|(_,w,h)|w>0&&h>0&&w<=8192&&h<=8192&&i64::from(w)*i64::from(h)<=32_000_000){
                    feedback.set_text("Immagine non valida: scegli una foto locale fino a 40 MB e 32 megapixel.");return;
                }
                latest.images.insert(key.clone(),path);
            }
            if latest.images.len()>config::MAX_OUTPUTS {
                feedback.set_text("Limite di otto profili raggiunto; ripristina i profili prima di aggiungerne altri.");return;
            }
        }
        match config::save(&latest){Ok(())=>feedback.set_text("Layout salvato. Gli sfondi si aggiornano automaticamente nella sessione compatibile."),Err(e)=>feedback.set_text(&format!("Impossibile salvare il layout: {e}"))}
    });
    let reset=Button::with_label("Rimuovi tutti i profili degli schermi");reset.add_css_class("settings-save");
    body.append(&reset);
    reset.connect_clicked(move |button|{
        // Removing the profiles never touches image files or the common
        // wallpaper; the page should be reopened before another edit.
        if config::save(&config::OutputWallpapers::default()).is_ok(){
            button.set_label("Profili rimossi · riapri la pagina");
            button.set_sensitive(false);
            apply.set_sensitive(false);
        }
    });
}

pub fn page()->GtkBox {
    let prefs=melania_config::load().unwrap_or_default();
    let body=GtkBox::new(Orientation::Vertical,12);
    body.add_css_class("settings-body");
    body.append(&label("Scrivania e sfondo","settings-heading"));
    let path=Entry::new();
    path.set_text(&prefs.desktop_wallpaper);
    path.set_placeholder_text(Some("Vuoto = sfondo originale di Melania"));
    path.set_hexpand(true);
    let browse=Button::with_label("Sfoglia…");
    browse.add_css_class("settings-save");
    let chooser_row=GtkBox::new(Orientation::Horizontal,8);
    chooser_row.append(&path);
    chooser_row.append(&browse);
    body.append(&label("Immagine di sfondo","settings-section-heading"));
    body.append(&chooser_row);
    let path_for_browse=path.clone();
    browse.connect_clicked(move |_|{
        let chooser=gtk::FileChooserNative::new(
            Some("Seleziona sfondo Melania"),
            None::<&gtk::Window>,
            gtk::FileChooserAction::Open,
            Some("Seleziona"),Some("Annulla")
        );
        let entry=path_for_browse.clone();
        chooser.connect_response(move |dialog,response|{
            if response==gtk::ResponseType::Accept {
                if let Some(file)=dialog.file().and_then(|file|file.path()) {
                    entry.set_text(&file.to_string_lossy());
                }
            }
        });
        chooser.show();
    });

    body.append(&label("Adattamento dell'immagine","settings-section-heading"));
    let fit=DropDown::from_strings(&[
        "Riempi lo schermo (ritaglia)",
        "Adatta interamente (bordi possibili)",
        "Allunga allo schermo"
    ]);
    fit.set_selected(match prefs.desktop_wallpaper_fit.as_str(){
        "contain"=>1,"fill"=>2,_=>0
    });
    body.append(&fit);

    let row=GtkBox::new(Orientation::Horizontal,12);
    row.add_css_class("settings-card");
    let words=GtkBox::new(Orientation::Vertical,4);
    words.set_hexpand(true);
    words.append(&label("Mostra icone sulla scrivania","settings-row-title"));
    words.append(&label(
        "Nasconde o mostra i file sulla superficie desktop; non elimina nessun file.",
        "settings-row-description"));
    row.append(&words);
    let icons=Switch::builder().active(prefs.desktop_show_icons).build();
    icons.set_valign(gtk::Align::Center);
    row.append(&icons);
    body.append(&row);

    let trash_row=GtkBox::new(Orientation::Horizontal,12);
    trash_row.add_css_class("settings-card");
    let trash_words=GtkBox::new(Orientation::Vertical,4);
    trash_words.set_hexpand(true);
    trash_words.append(&label("Mostra il Cestino","settings-row-title"));
    trash_words.append(&label("Mostra o nasconde soltanto l'icona; il contenuto del Cestino resta intatto.",
        "settings-row-description"));
    trash_row.append(&trash_words);
    let trash=Switch::builder().active(prefs.desktop_show_trash).build();
    trash.set_valign(gtk::Align::Center);
    trash_row.append(&trash);
    body.append(&trash_row);

    let actions=GtkBox::new(Orientation::Horizontal,8);
    let apply=Button::with_label("Applica alla scrivania");
    apply.add_css_class("settings-save");
    let reset=Button::with_label("Ripristina sfondo e icone");
    reset.add_css_class("settings-save");
    actions.append(&apply);
    actions.append(&reset);
    body.append(&actions);
    let feedback=label("",
        "settings-row-description");
    body.append(&feedback);

    let input=path.clone();
    let mode=fit.clone();
    let visibility=icons.clone();
    let trash_visibility=trash.clone();
    let status=feedback.clone();
    apply.connect_clicked(move |_|{
        let image=input.text().trim().to_string();
        if !valid_wallpaper(&image){
            status.set_text("File non valido: seleziona un'immagine locale supportata, fino a 40 MB.");
            return;
        }
        let mut latest=match melania_config::load(){
            Ok(config)=>config,
            Err(error)=>{status.set_text(&format!("Lettura preferenze non riuscita: {error}"));return;}
        };
        latest.desktop_wallpaper=image;
        latest.desktop_wallpaper_fit=match mode.selected(){
            1=>"contain",2=>"fill",_=>"cover"
        }.to_owned();
        latest.desktop_show_icons=visibility.is_active();
        latest.desktop_show_trash=trash_visibility.is_active();
        match melania_config::save(&latest){
            Ok(())=>status.set_text(
                "Preferenze salvate. Lo sfondo e le icone verranno aggiornati sulla scrivania Melania."),
            Err(error)=>status.set_text(&format!("Impossibile salvare: {error}")),
        }
    });

    let status=feedback.clone();
    reset.connect_clicked(move |_|{
        let mut latest=match melania_config::load(){
            Ok(config)=>config,
            Err(error)=>{status.set_text(&format!("Lettura preferenze non riuscita: {error}"));return;}
        };
        let defaults=Preferences::default();
        latest.desktop_wallpaper=defaults.desktop_wallpaper;
        latest.desktop_wallpaper_fit=defaults.desktop_wallpaper_fit;
        latest.desktop_show_icons=defaults.desktop_show_icons;
        latest.desktop_show_trash=defaults.desktop_show_trash;
        match melania_config::save(&latest){
            Ok(())=>{
                path.set_text("");
                fit.set_selected(0);
                icons.set_active(true);
                trash.set_active(true);
                status.set_text("Sfondo originale e icone ripristinati, senza modificare i file.");
            }
            Err(error)=>status.set_text(&format!("Impossibile ripristinare: {error}")),
        }
    });
    output_wallpaper_controls(&body);
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_remote_or_non_image_wallpapers(){
        assert!(valid_wallpaper(""));
        assert!(!valid_wallpaper("https://site.example/wallpaper.png"));
        assert!(!valid_wallpaper("../../image.png"));
        assert!(!valid_wallpaper("/tmp/nonexistent-file-melania-wallpaper.png"));
        assert!(!valid_wallpaper("/etc/passwd"));
    }
}
