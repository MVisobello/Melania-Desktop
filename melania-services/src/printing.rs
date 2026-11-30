//! CUPS operations scoped to the current user's print jobs and defaults.
use super::{command,command_with_timeout,Result,ServiceError};

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Printer {pub name:String,pub enabled:bool,pub default:bool}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct PrintJob {pub id:String,pub owner:String,pub bytes:u64}
fn valid_queue(name:&str)->bool{
    !name.is_empty()&&name.len()<=127&&name.as_bytes()[0].is_ascii_alphanumeric()
        &&name.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'))
}
fn valid_job(id:&str)->bool{
    id.rsplit_once('-').is_some_and(|(queue,n)|valid_queue(queue)&&n.parse::<u32>().is_ok_and(|n|n>0))
}
pub fn parse_printers(text:&str,default:Option<&str>)->Result<Vec<Printer>>{
    let mut list=Vec::new();
    for line in text.lines().filter(|l|l.starts_with("printer ")){
        let mut fields=line.split_whitespace();fields.next();
        let name=fields.next().unwrap_or("");
        if !valid_queue(name)||list.iter().any(|p:&Printer|p.name==name)||list.len()>=128{
            return Err(ServiceError::Unexpected("Elenco stampanti non valido".into()));
        }
        let state=fields.collect::<Vec<_>>().join(" ");
        list.push(Printer{name:name.into(),enabled:!state.starts_with("disabled")&&!state.starts_with("is disabled"),default:default==Some(name)});
    }
    Ok(list)
}
pub fn printers()->Result<Vec<Printer>>{
    // lpstat -a succeeds even on an empty configured queue list on common
    // CUPS releases; do not turn an unreachable daemon into an empty list.
    command("lpstat",&["-r"])?;
    let available=command("lpstat",&["-a"])?;
    if available.trim().is_empty(){return Ok(Vec::new());}
    let text=command("lpstat",&["-p"])?;
    let default=command("lpstat",&["-d"]).ok();
    let default=default.as_deref().and_then(|s|s.strip_prefix("system default destination: ")).map(str::trim);
    parse_printers(&text,default)
}
pub fn set_default_printer(name:&str)->Result<()>{
    if unsafe{libc::geteuid()}==0||!valid_queue(name)||!printers()?.iter().any(|p|p.name==name){
        return Err(ServiceError::InvalidValue("Stampante non disponibile".into()));
    }
    // lpoptions changes the user's default, not the CUPS server default.
    command("lpoptions",&["-d",name])?;
    if !printers()?.iter().any(|p|p.name==name&&p.default){
        return Err(ServiceError::Failed("Stampante predefinita non confermata".into()));
    }
    Ok(())
}
pub fn parse_jobs(text:&str,user:&str)->Result<Vec<PrintJob>>{
    let mut list=Vec::new();
    for line in text.lines().filter(|l|!l.trim().is_empty()){
        let mut parts=line.split_whitespace();
        let (Some(id),Some(owner),Some(bytes))=(parts.next(),parts.next(),parts.next()) else{continue;};
        if owner!=user{continue;}
        if !valid_job(id)||list.iter().any(|j:&PrintJob|j.id==id)||list.len()>=256{
            return Err(ServiceError::Unexpected("Coda di stampa non valida".into()));
        }
        let bytes=bytes.parse::<u64>().map_err(|_|ServiceError::Unexpected("Dimensione stampa non valida".into()))?;
        list.push(PrintJob{id:id.into(),owner:owner.into(),bytes});
    }
    Ok(list)
}
pub fn my_jobs()->Result<Vec<PrintJob>>{
    let user=command("id",&["-un"])?;
    if user.is_empty()||user.chars().any(|c|c.is_control()||c.is_whitespace()){
        return Err(ServiceError::Unexpected("Utente di stampa non valido".into()));
    }
    parse_jobs(&command("lpstat",&["-W","not-completed","-u",&user])?,&user)
}
pub fn cancel_my_job(job:&PrintJob)->Result<()>{
    if unsafe{libc::geteuid()}==0||!valid_job(&job.id)||!my_jobs()?.iter().any(|j|j==job){
        return Err(ServiceError::InvalidValue("Lavoro di stampa non più disponibile".into()));
    }
    command_with_timeout("cancel",&[&job.id],"8s",false)?;
    if my_jobs()?.iter().any(|j|j.id==job.id){
        return Err(ServiceError::Failed("Annullamento non confermato".into()));
    }
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn queues_and_defaults_are_real(){
        let list=parse_printers("printer Office is idle. enabled since yesterday\nprinter PDF disabled since today",Some("Office")).unwrap();
        assert_eq!(list.len(),2);assert!(list[0].default&&list[0].enabled);assert!(!list[1].enabled);
        assert!(parse_printers("printer --help is idle.",None).is_err());
    }
    #[test]fn only_own_jobs_and_safe_ids(){
        let jobs=parse_jobs("Office-12 alice 2048 today\nOffice-13 bob 4096 today","alice").unwrap();
        assert_eq!(jobs,vec![PrintJob{id:"Office-12".into(),owner:"alice".into(),bytes:2048}]);
        assert!(parse_jobs("--all-12 alice 42","alice").is_err());
        assert!(parse_jobs("Office-12 alice invalid","alice").is_err());
    }
}
