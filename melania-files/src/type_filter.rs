//! Interactive local listing filter. Redirect the first printable key to the
//! existing search entry, then let GTK's native text/input-method editing run.
use gtk::{gdk,glib,prelude::*};

fn printable_start(key:gdk::Key,modifiers:gdk::ModifierType)->Option<char>{
    if modifiers.intersects(gdk::ModifierType::CONTROL_MASK|gdk::ModifierType::ALT_MASK|
        gdk::ModifierType::SUPER_MASK|gdk::ModifierType::HYPER_MASK|gdk::ModifierType::META_MASK){return None;}
    // Space must retain GtkButton selection/activation semantics on a listing.
    let c=key.to_unicode()?;
    (!c.is_control()&&!c.is_whitespace()).then_some(c)
}
pub fn install(listing:&gtk::ScrolledWindow,search:&gtk::Entry,view_strip:&gtk::ScrolledWindow){
    listing.set_focusable(true);
    let list=listing.downgrade();
    let seen=std::rc::Rc::new(std::cell::Cell::new(false));
    // A real page starts at its listing, not a random toolbar button; don't
    // intercept focus while GTK is already editing an actual text field.
    listing.connect_map(move |_|{
        let weak=list.clone();let seen=seen.clone();
        glib::idle_add_local_once(move ||{
            if let Some(listing)=weak.upgrade(){
                if !listing.is_mapped(){return;}
                let first=!seen.replace(true);
                let editing=listing.root().and_then(|r|r.downcast::<gtk::Window>().ok())
                    .and_then(|w|gtk::prelude::GtkWindowExt::focus(&w))
                    .is_some_and(|focus|focus.is::<gtk::Editable>()||focus.is::<gtk::TextView>());
                if first||!editing{listing.grab_focus();}
            }
        });
    });
    let capture=gtk::EventControllerKey::new();
    capture.set_propagation_phase(gtk::PropagationPhase::Capture);
    let entry=search.downgrade();let list=listing.downgrade();let strip=view_strip.downgrade();
    capture.connect_key_pressed(move |controller,key,_,modifiers|{
        let (Some(entry),Some(listing))=(entry.upgrade(),list.upgrade()) else{return glib::Propagation::Proceed;};
        if key==gdk::Key::Escape&&!entry.text().is_empty()&&!strip.upgrade().is_some_and(|w|w.is_visible()){
            entry.set_text("");listing.grab_focus();return glib::Propagation::Stop;
        }
        let Some(character)=printable_start(key,modifiers) else{return glib::Propagation::Proceed;};
        // This capture controller belongs only to the actual scroll/listing,
        // never the sidebar, path entry, rename/new-file dialogs or toolbar.
        if !entry.grab_focus(){return glib::Propagation::Proceed;}
        entry.set_position(-1);
        let before=entry.text();
        // GTK forwards the current event (including active input method) to
        // the real entry. A backend that declines an ordinary scalar can
        // still insert it through GtkEditable, rather than lose the first key.
        let handled=controller.forward(&entry);
        if !handled&&entry.text()==before{
            let mut position=entry.position();
            entry.insert_text(&character.to_string(),&mut position);
            entry.set_position(position);
        }
        if std::env::var_os("MELANIA_SMOKE_FILES_TYPE_FILTER").is_some(){
            eprintln!("MELANIA_FILES_TYPE_FILTER_STARTED");
        }
        glib::Propagation::Stop
    });
    listing.add_controller(capture);

    let escape=gtk::EventControllerKey::new();
    escape.set_propagation_phase(gtk::PropagationPhase::Capture);
    let entry=search.downgrade();let list=listing.downgrade();let strip=view_strip.downgrade();
    escape.connect_key_pressed(move |_,key,_,_|{
        if key!=gdk::Key::Escape||strip.upgrade().is_some_and(|w|w.is_visible()){
            return glib::Propagation::Proceed;
        }
        if let (Some(entry),Some(listing))=(entry.upgrade(),list.upgrade()){
            if !entry.text().is_empty(){
                entry.set_text("");
                listing.grab_focus();
                return glib::Propagation::Stop;
            }
        }
        glib::Propagation::Proceed
    });
    search.add_controller(escape);
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn direct_printable_only_and_no_shortcuts(){
        let none=gdk::ModifierType::empty();
        assert_eq!(printable_start(gdk::Key::a,none),Some('a'));
        assert_eq!(printable_start(gdk::Key::A,gdk::ModifierType::SHIFT_MASK),Some('A'));
        for key in [gdk::Key::space,gdk::Key::Return,gdk::Key::Escape,gdk::Key::F2,gdk::Key::Delete,gdk::Key::Left,gdk::Key::Tab]{
            assert_eq!(printable_start(key,none),None);
        }
        for mods in [gdk::ModifierType::CONTROL_MASK,gdk::ModifierType::ALT_MASK,gdk::ModifierType::SUPER_MASK]{
            assert_eq!(printable_start(gdk::Key::a,mods),None);
        }
    }
}
