//! Portal diagnostics use the current session bus only. Never invoke
//! Screenshot/ScreenCast or capture pixels just to test availability.
use super::{command,command_with_timeout,sleep_session_allowed,Result,ServiceError};
const SERVICE:&str="org.freedesktop.portal.Desktop";
const PATH:&str="/org/freedesktop/portal/desktop";
const FEATURES:[&str;5]=["FileChooser","OpenURI","Settings","Screenshot","ScreenCast"];
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct PortalFeature{pub name:&'static str,pub version:Option<u32>}
pub fn running()->Result<bool>{
    let value=command("busctl",&["--user","call","org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus","NameHasOwner","s",SERVICE])?;
    match value.as_str(){"b true"=>Ok(true),"b false"=>Ok(false),_=>Err(ServiceError::Unexpected("Stato portale non valido".into()))}
}
fn version(text:&str)->Option<u32>{text.strip_prefix("u ")?.parse::<u32>().ok().filter(|v|*v>0)}
pub fn features()->Result<Vec<PortalFeature>>{
    if !running()?{return Err(ServiceError::Failed("Portale non attivo nel bus della sessione".into()));}
    let mut result=Vec::new();
    for name in FEATURES{
        let iface=format!("org.freedesktop.portal.{name}");
        let available=command("busctl",&["--user","--auto-start=no","get-property",SERVICE,PATH,&iface,"version"])
            .ok().and_then(|v|version(&v));
        result.push(PortalFeature{name,version:available});
    }
    Ok(result)
}
pub fn activate()->Result<()>{
    if !sleep_session_allowed(|key|std::env::var(key).ok()){
        return Err(ServiceError::Failed("Avvio portali riservato al login autonomo autorizzato".into()));
    }
    if running()?{return Ok(());}
    let result=command_with_timeout("busctl",&["--user","call","org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus","StartServiceByName","su",SERVICE,"0"],"15s",false)?;
    if !matches!(result.as_str(),"u 1"|"u 2")||!running()?{return Err(ServiceError::Failed("Avvio portale non confermato".into()));}
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn positive_version_only(){assert_eq!(version("u 4"),Some(4));assert_eq!(version("u 0"),None);assert_eq!(version("s 4"),None);}
}
