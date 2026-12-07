//! Dedicated protocol for temporary display configuration. One request per
//! connection; a UI may reconnect to read the current compositor deadline.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ModeCommand { Status, Keep(u64), Revert(u64) }

impl ModeCommand {
    pub fn parse(line:&str)->Option<Self> {
        if line.len()>crate::MAX_COMMAND {return None;}
        let line=line.strip_suffix('\n')?;
        match line.split(' ').collect::<Vec<_>>().as_slice() {
            ["MODE","STATUS"]=>Some(Self::Status),
            ["MODE",action,generation]=>{
                if generation.is_empty() || !generation.bytes().all(|b|b.is_ascii_digit()) {
                    return None;
                }
                let id=generation.parse::<u64>().ok().filter(|n|*n>0)?;
                match *action {"KEEP"=>Some(Self::Keep(id)),"REVERT"=>Some(Self::Revert(id)),_=>None}
            },
            _=>None,
        }
    }

    pub fn wire(self)->String {
        match self {
            Self::Status=>"MODE STATUS\n".into(),
            Self::Keep(n)=>format!("MODE KEEP {n}\n"),
            Self::Revert(n)=>format!("MODE REVERT {n}\n"),
        }
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ModeReply { Preview { generation:u64, remaining_ms:u64 }, Pending, Idle, Accepted, Rejected }

impl ModeReply {
    pub fn wire(self)->String {
        match self {
            Self::Preview{generation,remaining_ms}=>format!("MODE PREVIEW {generation} {remaining_ms}\n"),
            Self::Pending=>"MODE PENDING\n".into(),
            Self::Idle=>"MODE IDLE\n".into(),
            Self::Accepted=>"MODE OK\n".into(),
            Self::Rejected=>"MODE REJECTED\n".into(),
        }
    }

    pub fn parse(line:&str)->Option<Self> {
        if line.len()>crate::MAX_COMMAND {return None;}
        let line=line.strip_suffix('\n')?;
        match line.split(' ').collect::<Vec<_>>().as_slice() {
            ["MODE","PENDING"]=>Some(Self::Pending),
            ["MODE","IDLE"]=>Some(Self::Idle),
            ["MODE","OK"]=>Some(Self::Accepted),
            ["MODE","REJECTED"]=>Some(Self::Rejected),
            ["MODE","PREVIEW",g,t]=>{
                if [*g,*t].iter().any(|v|v.is_empty()||!v.bytes().all(|b|b.is_ascii_digit())) {
                    return None;
                }
                let generation=g.parse::<u64>().ok().filter(|n|*n>0)?;
                let remaining_ms=t.parse::<u64>().ok().filter(|n|(1..=50000).contains(n))?;
                Some(Self::Preview{generation,remaining_ms})
            },
            _=>None,
        }
    }
}

/// Explicit endpoint exported by the compositor to its own Settings app.
pub const MODE_SOCKET_ENV:&str="MELANIA_DISPLAY_PREVIEW_SOCKET";

/// One bounded request on a fresh same-session socket. Caller should run
/// this away from the UI thread, with at most one outstanding connection.
pub fn request(path:&std::path::Path,command:ModeCommand)->std::io::Result<ModeReply> {
    request_text(path,&command.wire(),crate::MAX_COMMAND).and_then(|line|
        ModeReply::parse(&line).ok_or_else(||std::io::Error::other("invalid display preview reply")))
}

pub(crate) fn request_text(path:&std::path::Path,wire:&str,response_limit:usize)
    ->std::io::Result<String> {
    let runtime=std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(||
        std::io::Error::other("missing display preview runtime directory"))?;
    exchange_at(std::path::Path::new(&runtime),path,wire,response_limit)
}

#[cfg(test)]
fn request_at(runtime:&std::path::Path,path:&std::path::Path,command:ModeCommand)
    ->std::io::Result<ModeReply> {
    exchange_at(runtime,path,&command.wire(),crate::MAX_COMMAND).and_then(|line|
        ModeReply::parse(&line).ok_or_else(||std::io::Error::other("invalid display preview reply")))
}

fn exchange_at(runtime:&std::path::Path,path:&std::path::Path,wire:&str,response_limit:usize)
    ->std::io::Result<String> {
    use std::{io::{self,Read,Write},net::Shutdown,os::unix::{fs::{FileTypeExt,MetadataExt,PermissionsExt},
        net::UnixStream},time::Duration};
    let err=||io::Error::other("invalid display preview endpoint");
    if wire.len()>crate::MAX_COMMAND || !(1..=128).contains(&response_limit) {
        return Err(io::Error::other("display IPC message is too large"));
    }
    let name=path.file_name().and_then(|name|name.to_str()).ok_or_else(err)?;
    let pid=name.strip_prefix("melania-").and_then(|name|name.strip_suffix("-display-preview.sock"))
        .filter(|s|!s.is_empty() && s.bytes().all(|b|b.is_ascii_digit())).ok_or_else(err)?;
    if pid=="0" || !path.is_absolute() || path.parent()!=Some(runtime) {return Err(err());}
    let dir=std::fs::symlink_metadata(runtime)?;
    let socket=std::fs::symlink_metadata(path)?;
    if !dir.file_type().is_dir() || dir.permissions().mode()&0o777!=0o700 ||
        !socket.file_type().is_socket() || socket.uid()!=dir.uid() || socket.permissions().mode()&0o777!=0o600 {
        return Err(err());
    }
    let mut stream=UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(wire.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut bytes=Vec::new();
    stream.take((response_limit+1) as u64).read_to_end(&mut bytes)?;
    if bytes.len()>response_limit {return Err(io::Error::other("display IPC reply is too large"));}
    String::from_utf8(bytes).map_err(|error|io::Error::new(io::ErrorKind::InvalidData,error))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_framing_and_nonzero_generation() {
        for cmd in [ModeCommand::Status,ModeCommand::Keep(u64::MAX),ModeCommand::Revert(7)] {
            assert_eq!(ModeCommand::parse(&cmd.wire()),Some(cmd));
        }
        for invalid in ["MODE KEEP 0\n","MODE KEEP +1\n","MODE REVERT 1","MODE STATUS\nMODE KEEP 1\n",
            "MODE KEEP 1\r\n","MODE KEEP 18446744073709551616\n"] {
            assert_eq!(ModeCommand::parse(invalid),None);
        }
    }
    #[test]
    fn preview_reply_is_generation_bound_and_has_bounded_relative_time() {
        let reply=ModeReply::Preview{generation:3,remaining_ms:50000};
        assert_eq!(ModeReply::parse(&reply.wire()),Some(reply));
        for invalid in ["MODE PREVIEW 0 1\n","MODE PREVIEW 3 0\n","MODE PREVIEW 3 50001\n","MODE OK\nTRAIL\n"] {
            assert_eq!(ModeReply::parse(invalid),None);
        }
    }
    #[test]
    fn client_requires_a_private_session_socket_and_one_complete_reply() {
        use std::{fs,io::{Read,Write},os::unix::{fs::PermissionsExt,net::UnixListener}};
        let dir=std::env::temp_dir().join(format!("melania-mode-client-{}",std::process::id()));
        fs::DirBuilder::new().create(&dir).unwrap();
        fs::set_permissions(&dir,fs::Permissions::from_mode(0o700)).unwrap();
        let path=dir.join("melania-420-display-preview.sock");
        let listener=UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path,fs::Permissions::from_mode(0o666)).unwrap();
        assert!(request_at(&dir,&path,ModeCommand::Keep(5)).is_err());
        fs::set_permissions(&path,fs::Permissions::from_mode(0o600)).unwrap();
        let worker=std::thread::spawn(move || {
            let (mut client,_)=listener.accept().unwrap();
            let mut input=String::new();
            client.read_to_string(&mut input).unwrap();
            assert_eq!(input,"MODE KEEP 5\n");
            client.write_all(b"MODE OK\n").unwrap();
        });
        assert_eq!(request_at(&dir,&path,ModeCommand::Keep(5)).unwrap(),ModeReply::Accepted);
        worker.join().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
