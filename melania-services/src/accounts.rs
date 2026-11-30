//! Current-user AccountsService adapter. Privileged account administration
//! and password changes are deliberately delegated to the OS.
use super::{command,command_with_timeout,sleep_session_allowed,Result,ServiceError};
const SERVICE:&str="org.freedesktop.Accounts";
const INTERFACE:&str="org.freedesktop.Accounts.User";
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Account {pub username:String,pub real_name:String,pub administrator:bool,pub locked:bool}

fn parse_string(value:&str)->Result<String>{
    let value=value.strip_prefix("s \"").and_then(|v|v.strip_suffix('"'))
        .ok_or_else(||ServiceError::Unexpected("Proprietà account non valida".into()))?;
    let mut result=String::new();let mut chars=value.chars();
    while let Some(c)=chars.next(){
        if c=='\\'{
            match chars.next(){Some('\\')=>result.push('\\'),Some('"')=>result.push('"'),
                _=>return Err(ServiceError::Unexpected("Codifica account non supportata".into()))}
        }else if c.is_control(){return Err(ServiceError::Unexpected("Carattere account non valido".into()));}
        else{result.push(c);}
        if result.len()>1024{return Err(ServiceError::Unexpected("Proprietà account troppo lunga".into()));}
    }
    Ok(result)
}
fn user_path()->Result<String>{
    let uid=unsafe{libc::geteuid()};
    let result=command("busctl",&["--system","call",SERVICE,"/org/freedesktop/Accounts",SERVICE,"FindUserById","x",&uid.to_string()])?;
    let expected=format!("/org/freedesktop/Accounts/User{uid}");
    if result!=format!("o \"{expected}\""){return Err(ServiceError::Unexpected("Oggetto account non corrispondente all'utente corrente".into()));}
    Ok(expected)
}
fn prop(path:&str,name:&str)->Result<String>{
    command("busctl",&["--system","get-property",SERVICE,path,INTERFACE,name])
}
pub fn current()->Result<Account>{
    let path=user_path()?;
    let username=parse_string(&prop(&path,"UserName")?)?;
    let real_name=parse_string(&prop(&path,"RealName")?)?;
    let administrator=match prop(&path,"AccountType")?.as_str(){
        "i 0"=>false,"i 1"=>true,_=>return Err(ServiceError::Unexpected("Tipo account non valido".into()))};
    let locked=match prop(&path,"Locked")?.as_str(){
        "b true"=>true,"b false"=>false,_=>return Err(ServiceError::Unexpected("Stato account non valido".into()))};
    Ok(Account{username,real_name,administrator,locked})
}
fn valid_real_name(name:&str)->bool{
    name==name.trim()&&!name.is_empty()&&!name.starts_with('-')&&name.len()<=128&&!name.chars().any(|c|c.is_control()||matches!(c,'"'|'\\'|':'))
}
pub fn set_real_name(name:&str)->Result<()>{
    if unsafe{libc::geteuid()}==0||!sleep_session_allowed(|key|std::env::var(key).ok()){
        return Err(ServiceError::Failed("Modifica disponibile solo nella sessione autonoma autorizzata".into()));
    }
    if !valid_real_name(name){return Err(ServiceError::InvalidValue("Nome visualizzato non valido".into()));}
    let path=user_path()?;
    command_with_timeout("busctl",&["--system","call",SERVICE,&path,INTERFACE,"SetRealName","s",name],"20s",false)?;
    if parse_string(&prop(&path,"RealName")?)?!=name{return Err(ServiceError::Failed("Modifica nome non confermata".into()));}
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn parse_safe_names(){
        assert_eq!(parse_string(r#"s "Mario Rossi""#).unwrap(),"Mario Rossi");
        assert_eq!(parse_string(r#"s "A \"B\"""#).unwrap(),"A \"B\"");
        assert!(parse_string("b true").is_err());
        assert!(valid_real_name("Mario Rossi"));assert!(!valid_real_name(""));assert!(!valid_real_name("--help"));assert!(!valid_real_name("a\nb"));
    }
}
