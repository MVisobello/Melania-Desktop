//! Explicit text clipboard history, memory-only and opt-in per panel process.
//! Wayland does not guarantee clipboard reads by an unfocused client.
//! Do not monitor all clipboard changes or store secrets on disk.
use gtk::{self,gdk,gio,glib,prelude::*,Box as GtkBox,Button,Label,Orientation};
use std::{cell::{Cell,RefCell},rc::Rc};
const MAX_ITEMS:usize=20;
const MAX_BYTES:usize=8192;

#[derive(Default)]
struct History{items:Vec<String>}
impl History{
    fn remember(&mut self,text:String)->bool{
        if text.trim().is_empty()||text.len()>MAX_BYTES{return false;}
        self.items.retain(|entry|entry!=&text);
        self.items.insert(0,text);self.items.truncate(MAX_ITEMS);true
    }
}
fn render(list:&GtkBox,history:&Rc<RefCell<History>>,clipboard:&gdk::Clipboard,status:&Label){
    while let Some(child)=list.first_child(){list.remove(&child);}
    for (index,text) in history.borrow().items.iter().enumerate(){
        let row=GtkBox::new(Orientation::Horizontal,5);
        let caption:String=text.chars().map(|ch|if ch.is_control(){' '}else{ch}).take(80).collect();
        let select=Button::with_label(&caption);select.set_hexpand(true);
        select.set_tooltip_text(Some("Copia nuovamente questo testo"));
        let value=text.clone();let copy_clipboard=clipboard.clone();let reply=status.clone();
        select.connect_clicked(move |_|{copy_clipboard.set_text(&value);reply.set_text("Testo copiato.");});
        let remove=Button::from_icon_name("edit-delete-symbolic");remove.set_tooltip_text(Some("Rimuovi dalla cronologia"));
        let history=history.clone();let target=list.clone();let clipboard=clipboard.clone();let reply=status.clone();
        remove.connect_clicked(move |_|{
            if index<history.borrow().items.len(){history.borrow_mut().items.remove(index);}
            render(&target,&history,&clipboard,&reply);
        });
        row.append(&select);row.append(&remove);list.append(&row);
    }
    if list.first_child().is_none(){list.append(&Label::new(Some("Nessun testo salvato.")));}
}
pub fn button()->gtk::MenuButton{
    let button=gtk::MenuButton::new();button.set_icon_name("edit-paste-symbolic");
    button.add_css_class("melania-tray-button");button.set_tooltip_text(Some("Appunti"));
    let popup=gtk::Popover::new();popup.add_css_class("melania-workspace-popover");
    let root=GtkBox::new(Orientation::Vertical,8);root.set_margin_top(10);root.set_margin_bottom(10);
    root.set_margin_start(10);root.set_margin_end(10);root.set_size_request(300,-1);
    let status=Label::new(Some("Salva soltanto i testi che scegli. La cronologia resta in memoria."));
    status.set_wrap(true);status.set_max_width_chars(40);
    let capture=Button::with_label("Salva gli appunti correnti");
    let clear=Button::with_label("Cancella cronologia");
    let list=GtkBox::new(Orientation::Vertical,5);
    let scroll=gtk::ScrolledWindow::new();scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic);
    scroll.set_max_content_height(300);scroll.set_propagate_natural_height(true);scroll.set_child(Some(&list));
    root.append(&status);root.append(&capture);root.append(&scroll);root.append(&clear);
    popup.set_child(Some(&root));button.set_popover(Some(&popup));
    let Some(display)=gdk::Display::default()else{capture.set_sensitive(false);clear.set_sensitive(false);return button;};
    let clipboard=display.clipboard();let history=Rc::new(RefCell::new(History::default()));
    render(&list,&history,&clipboard,&status);
    let pending=Rc::new(RefCell::new(None::<gio::Cancellable>));
    let serial=Rc::new(Cell::new(0u64));
    let (state,target,reply,clip,job,epoch)=(history.clone(),list.clone(),status.clone(),clipboard.clone(),pending.clone(),serial.clone());
    capture.connect_clicked(move |button|{
        if job.borrow().is_some(){return;}
        let token=gio::Cancellable::new();*job.borrow_mut()=Some(token.clone());
        let next=epoch.get().wrapping_add(1);epoch.set(next);button.set_sensitive(false);
        let (button,state,target,reply,clip,job,epoch)=(button.clone(),state.clone(),target.clone(),reply.clone(),clip.clone(),job.clone(),epoch.clone());
        let (timer_job,timer_epoch)=(job.clone(),epoch.clone());
        glib::timeout_add_local_once(std::time::Duration::from_secs(3),move ||{
            if timer_epoch.get()==next{if let Some(token)=timer_job.borrow().as_ref(){token.cancel();}}
        });
        // Use the offered text stream, reading at most MAX_BYTES + 1,
        // rather than allocating an unbounded clipboard string.
        let read_clip=clip.clone();
        let read_token=token.clone();
        clip.read_async(&["text/plain;charset=utf-8","text/plain"],glib::Priority::DEFAULT,Some(&token),move |result|{
            let finish=move |text:Option<String>|{
                if epoch.get()!=next{return;}
                job.borrow_mut().take();button.set_sensitive(true);
                if text.is_some_and(|text|state.borrow_mut().remember(text)){
                    reply.set_text("Testo salvato nella cronologia.");render(&target,&state,&read_clip,&reply);
                }else{reply.set_text("Testo non disponibile, vuoto o troppo lungo (massimo 8 KiB).");}
            };
            match result{
                Ok((stream,_))=>{
                    // read_all_async is bounded by the fixed buffer length.
                    let cancel=read_token.clone();
                    stream.read_all_async(vec![0u8;MAX_BYTES+1],glib::Priority::DEFAULT,Some(&cancel),move |result|{
                        let text=match result{
                            Ok((buffer,n,None)) if n<=MAX_BYTES=>String::from_utf8(buffer[..n].to_vec()).ok(),
                            _=>None,
                        };finish(text);
                    });
                }
                Err(_)=>finish(None),
            }
        });
    });
    let (state,target,reply,clip)=(history.clone(),list.clone(),status.clone(),clipboard.clone());
    clear.connect_clicked(move |_|{
        serial.set(serial.get().wrapping_add(1));
        if let Some(token)=pending.borrow_mut().take(){token.cancel();}
        capture.set_sensitive(true);state.borrow_mut().items.clear();render(&target,&state,&clip,&reply);
        reply.set_text("Cronologia cancellata. Gli appunti correnti non sono stati modificati.");
    });
    button
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn history_bounds_and_deduplication(){
        let mut h=History::default();assert!(!h.remember(" ".into()));assert!(!h.remember("x".repeat(MAX_BYTES+1)));
        for i in 0..30{assert!(h.remember(i.to_string()));}
        assert_eq!(h.items.len(),20);h.remember("12".into());assert_eq!(h.items[0],"12");
        assert_eq!(h.items.iter().filter(|s|s.as_str()=="12").count(),1);
    }
}
