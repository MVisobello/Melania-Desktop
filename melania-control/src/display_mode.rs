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
pub enum ModeReply { Preview { generation:u64, remaining_ms:u64 }, Idle, Accepted, Rejected }

impl ModeReply {
    pub fn wire(self)->String {
        match self {
            Self::Preview{generation,remaining_ms}=>format!("MODE PREVIEW {generation} {remaining_ms}\n"),
            Self::Idle=>"MODE IDLE\n".into(),
            Self::Accepted=>"MODE OK\n".into(),
            Self::Rejected=>"MODE REJECTED\n".into(),
        }
    }

    pub fn parse(line:&str)->Option<Self> {
        if line.len()>crate::MAX_COMMAND {return None;}
        let line=line.strip_suffix('\n')?;
        match line.split(' ').collect::<Vec<_>>().as_slice() {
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
}
