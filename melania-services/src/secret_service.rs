//! No secret content crosses this adapter. Standard D-Bus activation of
//! org.freedesktop.secrets delegates encryption and unlocking to provider.
use super::{command,command_with_timeout,sleep_session_allowed,Result,ServiceError};
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SecretServiceState{Running,Inactive}
pub fn parse_owner(text:&str)->Result<SecretServiceState>{
    match text.trim(){"b true"=>Ok(SecretServiceState::Running),"b false"=>Ok(SecretServiceState::Inactive),
        _=>Err(ServiceError::Unexpected("Stato Secret Service non valido".into()))}
}
pub fn status()->Result<SecretServiceState>{
    parse_owner(&command("busctl",&["--user","call","org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus","NameHasOwner","s","org.freedesktop.secrets"])?)
}
pub fn activate()->Result<()>{
    if !sleep_session_allowed(|key|std::env::var(key).ok()){
        return Err(ServiceError::Failed("Attivazione consentita solo nella sessione autonoma autorizzata".into()));
    }
    if status()?==SecretServiceState::Running{return Ok(());}
    let reply=command_with_timeout("busctl",&["--user","call","org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus","StartServiceByName","su","org.freedesktop.secrets","0"],"10s",false)?;
    if !matches!(reply.as_str(),"u 1"|"u 2")||status()?!=SecretServiceState::Running{
        return Err(ServiceError::Failed("Avvio del portachiavi non confermato".into()));
    }
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn owner_status_is_strict(){
        assert_eq!(parse_owner("b true").unwrap(),SecretServiceState::Running);
        assert_eq!(parse_owner("b false").unwrap(),SecretServiceState::Inactive);
        assert!(parse_owner("b maybe").is_err());
    }
}
