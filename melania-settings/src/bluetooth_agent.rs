//! One-shot BlueZ Agent1 for an explicitly selected device. No default
//! agent registration, trust escalation, stored PIN, or host-preview pairing.
use gtk::{self,gio,glib,prelude::*};
use glib::variant::{ObjectPath,ToVariant};
use std::{cell::{Cell,RefCell},collections::HashMap,rc::Rc};
const AGENT:&str="/org/melaniadesktop/Settings/PairingAgent";
const BLUEZ:&str="org.bluez";
const XML:&str=r#"<node><interface name="org.bluez.Agent1">
<method name="Release"/>
<method name="Cancel"/>
<method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
<method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
<method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
<method name="DisplayPasskey"><arg type="o" direction="in"/><arg type="u" direction="in"/><arg type="q" direction="in"/></method>
<method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
<method name="RequestAuthorization"><arg type="o" direction="in"/></method>
<method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"#;

fn valid_address(s:&str)->bool{
    s.len()==17&&s.split(':').count()==6&&s.split(':').all(|part|part.len()==2&&part.bytes().all(|b|b.is_ascii_hexdigit()))
}
fn valid_pin(s:&str)->bool{
    !s.is_empty()&&s.len()<=16&&s.bytes().all(|b|b.is_ascii_graphic())
}
fn passkey(s:&str)->Option<u32>{
    if s.len()!=6||!s.bytes().all(|b|b.is_ascii_digit()){return None;}
    s.parse().ok()
}
fn reject(invocation:gio::DBusMethodInvocation){
    invocation.return_dbus_error("org.bluez.Error.Rejected","Richiesta non autorizzata o annullata");
}
fn cancel_prompt(pending:&Rc<RefCell<Option<(gtk::Dialog,gio::DBusMethodInvocation)>>>) {
    let item=pending.borrow_mut().take();
    if let Some((dialog,invocation))=item{reject(invocation);dialog.close();}
}
type Managed=HashMap<ObjectPath,HashMap<String,HashMap<String,glib::Variant>>>;
fn device_path(objects:&Managed,address:&str)->Result<String,String>{
    if !valid_address(address){return Err("Indirizzo Bluetooth non valido.".into());}
    let mut matching=objects.iter().filter_map(|(path,interfaces)|{
        let device=interfaces.get("org.bluez.Device1")?;
        let actual=device.get("Address")?.get::<String>()?;
        actual.eq_ignore_ascii_case(address).then(||(path,device))
    });
    let (path,device)=matching.next().ok_or("Dispositivo non più disponibile.")?;
    if matching.next().is_some(){return Err("Dispositivo ambiguo su più adattatori.".into());}
    if device.get("Paired").and_then(|v|v.get::<bool>())!=Some(false){
        return Err("Dispositivo già associato o stato non verificabile.".into());
    }
    Ok(path.to_string())
}
async fn call(bus:&gio::DBusConnection,owner:&str,path:&str,interface:&str,method:&str,params:Option<&glib::Variant>,timeout:i32)->Result<glib::Variant,String>{
    bus.call_future(Some(owner),path,interface,method,params,None,gio::DBusCallFlags::NO_AUTO_START,timeout).await
        .map_err(|_|format!("BlueZ: {method} non riuscito o non autorizzato."))
}
async fn pair(address:String,parent:glib::WeakRef<gtk::Window>,status:gtk::Label)->Result<(),String>{
    if !melania_services::sleep_session_allowed(|key|std::env::var(key).ok()){
        return Err("Associazione riservata alla sessione autonoma autorizzata.".into());
    }
    if !valid_address(&address){return Err("Indirizzo non valido.".into());}
    let bus=gio::bus_get_future(gio::BusType::System).await.map_err(|_|"Bus di sistema non disponibile.")?;
    let owner=call(&bus,"org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus","GetNameOwner",Some(&(BLUEZ,).to_variant()),4000).await?
        .get::<(String,)>().ok_or("Proprietario BlueZ non verificabile.")?.0;
    if !owner.starts_with(':'){return Err("Identità BlueZ non valida.".into());}
    let objects=call(&bus,&owner,"/","org.freedesktop.DBus.ObjectManager","GetManagedObjects",None,5000).await?
        .get::<(Managed,)>().ok_or("Inventario BlueZ non valido.")?.0;
    let device=device_path(&objects,&address)?;
    if parent.upgrade().is_none(){return Err("Finestra delle impostazioni chiusa.".into());}
    let node=gio::DBusNodeInfo::for_xml(XML).map_err(|_|"Interfaccia agente non valida.")?;
    let interface=node.lookup_interface("org.bluez.Agent1").ok_or("Interfaccia agente assente.")?;
    let pending=Rc::new(RefCell::new(None::<(gtk::Dialog,gio::DBusMethodInvocation)>));
    let active=Rc::new(Cell::new(true));
    let (expected,selected,prompt,live,reply,window)=(owner.clone(),device.clone(),pending.clone(),active.clone(),status.clone(),parent.clone());
    let registration=bus.register_object(AGENT,&interface).method_call(move |_,sender,_,_,method,args,invocation|{
        // A unique owner from the system bus, not a spoofable well-known
        // string or an arbitrary caller. Accept requests only for this device.
        if sender!=Some(expected.as_str())||!live.get(){reject(invocation);return;}
        if matches!(method,"Cancel"|"Release"){
            cancel_prompt(&prompt);
            if method=="Release"{live.set(false);}
            reply.set_text("Richiesta di associazione annullata.");invocation.return_value(None);return;
        }
        if args.n_children()==0||args.child_value(0).str()!=Some(selected.as_str()){
            reject(invocation);return;
        }
        let Some(parent)=window.upgrade()else{reject(invocation);return;};
        match method{
            "DisplayPinCode"=>{
                let pin=args.child_value(1);let Some(pin)=pin.str().filter(|v|valid_pin(v))else{reject(invocation);return;};
                reply.set_text(&format!("Digita sul dispositivo il PIN {pin}."));
                invocation.return_value(None);
            }
            "DisplayPasskey"=>{
                let Some(key)=args.child_value(1).get::<u32>().filter(|v|*v<=999999)else{reject(invocation);return;};
                reply.set_text(&format!("Digita sul dispositivo il codice {key:06}."));
                invocation.return_value(None);
            }
            "RequestPinCode"|"RequestPasskey"|"RequestConfirmation"|"RequestAuthorization"=>{
                if prompt.borrow().is_some(){reject(invocation);return;}
                let message=match method{
                    "RequestPinCode"=>"Inserisci il PIN indicato dal dispositivo.".to_owned(),
                    "RequestPasskey"=>"Inserisci le sei cifre indicate dal dispositivo.".to_owned(),
                    "RequestConfirmation"=>{
                        let Some(key)=args.child_value(1).get::<u32>().filter(|v|*v<=999999)else{reject(invocation);return;};
                        format!("Verifica che il dispositivo mostri lo stesso codice: {key:06}.")
                    }
                    _=>"Autorizzare l'associazione con il dispositivo selezionato?".into(),
                };
                let dialog=gtk::Dialog::builder().title("Associazione Bluetooth").transient_for(&parent).modal(true).build();
                dialog.add_button("Annulla",gtk::ResponseType::Cancel);dialog.add_button("Conferma",gtk::ResponseType::Accept);
                let label=gtk::Label::new(Some(&message));label.set_wrap(true);label.set_margin_top(12);label.set_margin_bottom(12);
                dialog.content_area().append(&label);
                let entry=gtk::Entry::new();entry.set_max_length(if method=="RequestPasskey"{6}else{16});
                if matches!(method,"RequestPinCode"|"RequestPasskey"){entry.set_visibility(false);dialog.content_area().append(&entry);}
                let kind=method.to_string();let pending=prompt.clone();
                *pending.borrow_mut()=Some((dialog.clone(),invocation));
                dialog.connect_response(move |dialog,response|{
                    let item=pending.borrow_mut().take();
                    if let Some((_,invocation))=item{
                        if response!=gtk::ResponseType::Accept{reject(invocation);}
                        else if kind=="RequestPinCode"{
                            let text=entry.text();if valid_pin(&text){invocation.return_value(Some(&(text.as_str(),).to_variant()));}else{reject(invocation);}
                        }else if kind=="RequestPasskey"{
                            if let Some(key)=passkey(&entry.text()){invocation.return_value(Some(&(key,).to_variant()));}else{reject(invocation);}
                        }else{invocation.return_value(None);}
                    }
                    entry.set_text("");dialog.close();
                });
                dialog.present();
            }
            // Pairing is not blanket permission for arbitrary service access.
            _=>reject(invocation),
        }
    }).build().map_err(|_|"Registrazione agente locale non riuscita.")?;
    let agent_path=ObjectPath::try_from(AGENT).expect("constant object path");
    let register=(agent_path.clone(),"KeyboardDisplay").to_variant();
    let registered=call(&bus,&owner,"/org/bluez","org.bluez.AgentManager1","RegisterAgent",Some(&register),5000).await;
    if let Err(error)=registered{
        let _=bus.unregister_object(registration);return Err(error);
    }
    // RegisterAgent, Pair and all replies use this one D-Bus connection.
    // RequestDefaultAgent is deliberately never called.
    let result=bus.call_future(Some(&owner),&device,"org.bluez.Device1","Pair",None,None,gio::DBusCallFlags::NO_AUTO_START,65000).await;
    if let Err(ref error)=result{
        if error.matches(gio::IOErrorEnum::TimedOut)||error.matches(gio::DBusError::NoReply){
            let _=call(&bus,&owner,&device,"org.bluez.Device1","CancelPairing",None,4000).await;
        }
    }
    active.set(false);cancel_prompt(&pending);
    let unregister=(agent_path,).to_variant();
    let _=call(&bus,&owner,"/org/bluez","org.bluez.AgentManager1","UnregisterAgent",Some(&unregister),4000).await;
    let _=bus.unregister_object(registration);
    result.map_err(|_|"Associazione non riuscita, rifiutata o scaduta.")?;
    let property=call(&bus,&owner,&device,"org.freedesktop.DBus.Properties","Get",Some(&("org.bluez.Device1","Paired").to_variant()),4000).await?;
    if property.get::<(glib::Variant,)>().and_then(|v|v.0.get::<bool>())!=Some(true){
        return Err("Associazione non confermata da BlueZ.".into());
    }
    Ok(())
}
pub fn attach(button:&gtk::Button,choices:&gtk::ComboBoxText,controls:&gtk::Box,status:&gtk::Label){
    let (choices,controls,status)=(choices.clone(),controls.clone(),status.clone());
    button.connect_clicked(move |button|{
        let Some(id)=choices.active_id().map(|id|id.to_string())else{return;};
        let Some(parent)=button.root().and_then(|r|r.downcast::<gtk::Window>().ok())else{return;};
        controls.set_sensitive(false);status.set_text("Associazione Bluetooth in corso…");
        let (controls,status,parent)=(controls.clone(),status.clone(),parent.downgrade());
        glib::MainContext::default().spawn_local(async move{
            let result=pair(id,parent,status.clone()).await;
            status.set_text(&match result{Ok(())=>"Associazione confermata. Aggiorna i dispositivi associati.".into(),Err(e)=>e});
            controls.set_sensitive(true);
        });
    });
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn validates_pin_passkey_and_address(){
        assert!(valid_address("AA:BB:CC:DD:EE:FF"));assert!(!valid_address("--help"));
        assert!(valid_pin("1234"));assert!(!valid_pin(""));assert!(!valid_pin("123\n"));
        assert_eq!(passkey("000123"),Some(123));assert_eq!(passkey("123"),None);assert_eq!(passkey("ABCDEF"),None);
    }
    #[test]fn inventory_roundtrip_rejects_ambiguous_or_already_paired(){
        let path=ObjectPath::try_from("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF").unwrap();
        let other=ObjectPath::try_from("/org/bluez/hci1/dev_AA_BB_CC_DD_EE_FF").unwrap();
        let device=|paired:bool|HashMap::from([("org.bluez.Device1".to_string(),HashMap::from([
            ("Address".to_string(),"AA:BB:CC:DD:EE:FF".to_variant()),
            ("Paired".to_string(),paired.to_variant()),
        ]))]);
        let mut objects=Managed::from([(path.clone(),device(false))]);
        let wire=(objects.clone(),).to_variant();
        let decoded=wire.get::<(Managed,)>().unwrap().0;
        assert_eq!(device_path(&decoded,"aa:bb:cc:dd:ee:ff").unwrap(),path.as_str());
        assert!(device_path(&decoded,"11:22:33:44:55:66").is_err());
        objects.insert(other.clone(),device(false));
        assert!(device_path(&objects,"AA:BB:CC:DD:EE:FF").is_err());
        objects.remove(&other);objects.insert(path,device(true));
        assert!(device_path(&objects,"AA:BB:CC:DD:EE:FF").is_err());
    }
    #[test]fn interface_is_parseable(){
        assert!(gio::DBusNodeInfo::for_xml(XML).unwrap().lookup_interface("org.bluez.Agent1").is_some());
    }
}
