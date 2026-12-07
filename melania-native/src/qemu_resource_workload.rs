//! Fixed, independently verified submission times for the disposable
//! two-XDG-window resource workload. This does not count presentation:
//! the compositor must independently log its actual KMS receipts.

use std::{io::{self, Read},path::Path,thread,time::{Duration,Instant}};

const MS:u64=1_000_000;
pub const WINDOW_SECS:u64=12;
const WINDOW:u64=WINDOW_SECS*1000*MS;
const MARGIN:u64=250*MS;
const PERIOD:u64=500*MS;
const MAX_DISPATCH_SKEW:u64=100*MS;
const ACTIVE_COUNT:u32=24;
const PLAN_PATH:&str="/run/melania-native-qemu/resource-window.plan";

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Workload {Idle,Active}

impl Workload {
    pub fn from_env()->Result<Option<Self>,io::Error> {
        let mode=std::env::var("MELANIA_QEMU_RESOURCE_FIXED_WORKLOAD");
        match mode.as_deref() {
            Err(std::env::VarError::NotPresent)=>Ok(None),
            Ok("IDLE_12S")=>Ok(Some(Self::Idle)),
            Ok("ACTIVE_12S_24")=>Ok(Some(Self::Active)),
            _=>Err(io::Error::other("invalid isolated resource workload")),
        }
    }

    pub fn last_frame(self)->u32 {
        match self {Self::Idle=>4,Self::Active=>4+ACTIVE_COUNT}
    }

    pub fn samples(self)->u32 {
        match self {Self::Idle=>0,Self::Active=>ACTIVE_COUNT}
    }

    pub fn label(self)->&'static str {
        match self {Self::Idle=>"idle",Self::Active=>"active"}
    }

    pub fn wait_plan(self)->Result<Schedule,io::Error> {
        let deadline=Instant::now()+Duration::from_secs(15);
        loop {
            let path=Path::new(PLAN_PATH);
            match std::fs::File::open(path) {
                Ok(file)=>{
                    let mut line=String::new();
                    file.take(129).read_to_string(&mut line)?;
                    return Schedule::parse(self,&line,clock_ns()?).map_err(io::Error::other);
                },
                Err(error) if error.kind()==io::ErrorKind::NotFound && Instant::now()<deadline=>
                    thread::sleep(Duration::from_millis(25)),
                Err(error)=>return Err(error),
            }
        }
    }
}

pub struct Schedule {mode:Workload,start:u64}

pub fn clock_ns()->Result<u64,io::Error> {
    let time=rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    u64::try_from(time.tv_sec).ok().and_then(|s|s.checked_mul(1_000_000_000))
        .and_then(|ns|u64::try_from(time.tv_nsec).ok().filter(|n|*n<1_000_000_000)
            .and_then(|fraction|ns.checked_add(fraction)))
        .ok_or_else(||io::Error::other("invalid guest monotonic clock"))
}

impl Schedule {
    fn parse(mode:Workload,line:&str,now:u64)->Result<Self,&'static str> {
        if line.len()>128 || !line.ends_with('\n') || line.lines().count()!=1 || !line.is_ascii() {
            return Err("invalid resource workload plan payload");
        }
        let parts=line.split_ascii_whitespace().collect::<Vec<_>>();
        let ["MELANIA1",label,start]=parts.as_slice() else {return Err("invalid resource workload plan");};
        if *label!=mode.label() {return Err("resource plan workload does not match the client");}
        let start=start.parse::<u64>().map_err(|_|"invalid resource workload start")?;
        if !matches!(start.checked_sub(now),Some(750_000_000..=15_000_000_000)) ||
            start.checked_add(WINDOW+MARGIN).is_none() {
            return Err("resource workload start is stale, too early, or overflows");
        }
        Ok(Self{mode,start})
    }

    fn target(&self,index:u32)->Option<u64> {
        match index {
            3=>Some(self.start-MARGIN), // changing sentinel before the measurement
            n if n==self.mode.last_frame()=>Some(self.start+WINDOW+MARGIN),
            n if self.mode==Workload::Active && (4..4+ACTIVE_COUNT).contains(&n)=>
                Some(self.start+MARGIN+u64::from(n-4)*PERIOD),
            _=>None,
        }
    }

    pub fn wait_frame(&self,index:u32)->Result<(),io::Error> {
        let target=self.target(index).ok_or_else(||io::Error::other("invalid timed workload frame"))?;
        loop {
            let now=clock_ns()?;
            if now>=target {
                return if now-target<=MAX_DISPATCH_SKEW {Ok(())}
                    else {Err(io::Error::other("guest workload missed a fixed submission instead of bursting to catch up"))};
            }
            thread::sleep(Duration::from_nanos(target-now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workload_keeps_distinct_brackets_and_exact_interval_grid() {
        let start=18_000*MS;
        let idle=Schedule::parse(Workload::Idle,"MELANIA1 idle 18000000000\n",start-900*MS).unwrap();
        assert_eq!(idle.target(3),Some(start-MARGIN));
        assert_eq!(idle.target(4),Some(start+WINDOW+MARGIN));
        assert_eq!(idle.target(5),None);
        let active=Schedule::parse(Workload::Active,"MELANIA1 active 18000000000\n",start-900*MS).unwrap();
        let stamps=(4..active.mode.last_frame()).map(|frame|active.target(frame).unwrap()).collect::<Vec<_>>();
        assert_eq!(stamps.len(),24);
        assert!(stamps.windows(2).all(|pair|pair[1]-pair[0]==PERIOD));
        assert_eq!(stamps[0],start+MARGIN);
        assert_eq!(stamps[23],start+WINDOW-MARGIN);
        assert_eq!(active.target(28),Some(start+WINDOW+MARGIN));
        assert_eq!(active.target(29),None);
    }

    #[test]
    fn workload_refuses_stale_ambiguous_mismatched_and_overflowing_plans() {
        for line in ["MELANIA1 idle 1000\n","MELANIA1 active 2000000000\n",
            "MELANIA1 idle 2000000000\nrepeat\n","MELANIA1 idle 2000000000",
            "MELANIA1 idle -1\n","MELANIA1 idle 40000000000\n"] {
            assert!(Schedule::parse(Workload::Idle,line,1_000*MS).is_err());
        }
        let line=format!("MELANIA1 idle {}\n",u64::MAX-1_000);
        assert!(Schedule::parse(Workload::Idle,&line,u64::MAX-900*MS).is_err());
    }
}
