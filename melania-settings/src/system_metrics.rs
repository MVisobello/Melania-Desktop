//! Bounded, read-only Linux resource sampling. No subprocesses, privilege
//! escalation, persistent process history, command-line arguments or telemetry.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const MAX_PROCESSES: usize = 4096;
const MAX_DEVICES: usize = 32;
const MAX_PROC_FILE: u64 = 128 * 1024;
const MAX_SAMPLE: Duration = Duration::from_millis(850);

#[derive(Clone, Debug)]
pub struct Memory {
    pub total: u64,
    pub used: Option<u64>,
    pub swap: Option<(u64, u64)>, // used, total bytes
}

#[derive(Clone, Debug)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    pub cpu: Option<f64>, // percentage of all logical CPUs combined
    pub rss: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Rate {
    pub name: String,
    pub read: Option<f64>,
    pub write: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Gpu {
    pub name: String,
    pub busy: Option<u64>,
    pub vram: Option<(u64,u64)>,
}

#[derive(Clone, Debug)]
pub struct Battery {
    pub name: String,
    pub capacity: Option<u64>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cpu: Option<f64>,
    pub cpu_available: bool,
    pub memory: Option<Memory>,
    pub processes: Vec<Process>,
    pub processes_available: bool,
    pub limited: bool,
    pub disks: Vec<Rate>,
    pub network: Vec<Rate>,
    pub gpus: Vec<Gpu>,
    pub batteries: Vec<Battery>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cpu { total: u64, idle: u64 }
type Counters = HashMap<String,(u64,u64)>;
type ProcessTicks = HashMap<(u32,u64),u64>;

#[derive(Default)]
pub struct Sampler {
    previous_cpu: Option<Cpu>,
    previous_processes: ProcessTicks,
    previous_disks: Counters,
    previous_network: Counters,
    previous_time: Option<Instant>,
}

fn read_limit(path: &Path, max: u64) -> Option<String> {
    let mut buffer=Vec::new();
    File::open(path).ok()?.take(max.checked_add(1)?).read_to_end(&mut buffer).ok()?;
    if buffer.len() as u64>max {return None;}
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

fn clean(name:&str)->String {
    name.chars().filter(|ch| !ch.is_control()).take(64).collect()
}

fn parse_cpu(s:&str)->Option<Cpu>{
    let line=s.lines().find(|line|line.starts_with("cpu "))?;
    let fields=line.split_whitespace().skip(1).take(8)
        .map(str::parse::<u64>).collect::<Result<Vec<_>,_>>().ok()?;
    if fields.len()!=8 {return None;}
    // guest and guest_nice are already accounted for in user and nice.
    let total=fields.iter().try_fold(0u64,|sum,n|sum.checked_add(*n))?;
    let idle=fields[3].checked_add(fields[4])?;
    Some(Cpu{total,idle})
}
fn cpu_delta(previous:Cpu,current:Cpu)->Option<(u64,f64)>{
    let total=current.total.checked_sub(previous.total)?;
    let idle=current.idle.checked_sub(previous.idle)?;
    if total==0 || idle>total {return None;}
    Some((total,100.0*(total-idle) as f64/total as f64))
}

fn kb_field(text:&str,name:&str)->Option<u64>{
    let line=text.lines().find_map(|line|line.strip_prefix(name))?;
    let mut words=line.split_whitespace();
    let value=words.next()?.parse::<u64>().ok()?;
    if words.next()? != "kB" {return None;}
    value.checked_mul(1024)
}
fn parse_memory(text:&str)->Option<Memory>{
    let total=kb_field(text,"MemTotal:")?;
    if total==0{return None;}
    let used=kb_field(text,"MemAvailable:").and_then(|n|total.checked_sub(n));
    let swap=kb_field(text,"SwapTotal:").zip(kb_field(text,"SwapFree:"))
        .and_then(|(total,free)|Some((total.checked_sub(free)?,total)));
    Some(Memory{total,used,swap})
}

fn parse_process_stat(text:&str,pid:u32)->Option<(String,u64,u64)>{
    let (prefix,tail)=text.split_once('(')?;
    if prefix.trim().parse::<u32>().ok()?!=pid{return None;}
    // comm can contain spaces and closing parentheses; the final ')' is
    // the kernel's delimiter, and all later fields are fixed-format.
    let (comm,rest)=tail.rsplit_once(')')?;
    let fields=rest.split_whitespace().take(20).collect::<Vec<_>>();
    let ticks=fields.get(11)?.parse::<u64>().ok()?.checked_add(fields.get(12)?.parse().ok()?)?;
    let start=fields.get(19)?.parse().ok()?;
    Some((clean(comm),ticks,start))
}
fn parse_disk_counters(text:&str,devices:&HashSet<String>)->Counters{
    text.lines().filter_map(|line|{
        let f=line.split_whitespace().take(10).collect::<Vec<_>>();
        let name=*f.get(2)?;
        if !devices.contains(name){return None;}
        // Linux diskstats sector counters always report 512-byte sectors.
        let read=f.get(5)?.parse::<u64>().ok()?.checked_mul(512)?;
        let written=f.get(9)?.parse::<u64>().ok()?.checked_mul(512)?;
        Some((name.to_owned(),(read,written)))
    }).take(MAX_DEVICES).collect()
}
fn parse_network_counters(text:&str)->Counters{
    text.lines().filter_map(|line|{
        let (name,values)=line.split_once(':')?;
        let name=name.trim();
        if name.is_empty() || name=="lo"{return None;}
        let f=values.split_whitespace().take(9).collect::<Vec<_>>();
        Some((clean(name),(f.first()?.parse().ok()?,f.get(8)?.parse().ok()?)))
    }).take(MAX_DEVICES).collect()
}
fn rates(previous:&Counters,current:&Counters,elapsed:Option<f64>)->Vec<Rate>{
    let mut result=current.iter().map(|(name,(read,write))|{
        let delta=previous.get(name).zip(elapsed.filter(|n|*n>0.0));
        let read=delta.and_then(|((old,_),seconds)|Some(read.checked_sub(*old)? as f64/seconds));
        let write=delta.and_then(|((_,old),seconds)|Some(write.checked_sub(*old)? as f64/seconds));
        Rate{name:name.clone(),read,write}
    }).collect::<Vec<_>>();
    result.sort_by(|a,b|a.name.cmp(&b.name));
    result
}

fn read_number(path:&Path)->Option<u64>{read_limit(path,128)?.trim().parse().ok()}
fn scan_devices(root:&Path,accept:impl Fn(&str)->bool)->Vec<(String,PathBuf)>{
    let mut result=fs::read_dir(root).ok().into_iter().flatten().take(MAX_DEVICES*4)
        .filter_map(|entry|{
            let entry=entry.ok()?;
            let name=entry.file_name().to_str()?.to_owned();
            if !accept(&name){return None;}
            Some((name,entry.path()))
        }).take(MAX_DEVICES).collect::<Vec<_>>();
    result.sort_by(|a,b|a.0.cmp(&b.0));
    result
}
fn block_devices()->HashSet<String>{
    scan_devices(Path::new("/sys/block"),|name|!name.starts_with("loop")&&!name.starts_with("ram")).into_iter()
        .map(|(name,_)|name).collect()
}
fn scan_gpu()->Vec<Gpu>{
    scan_devices(Path::new("/sys/class/drm"),|name|name.strip_prefix("card")
        .is_some_and(|n|!n.is_empty()&&n.bytes().all(|c|c.is_ascii_digit()))).into_iter().filter_map(|(name,path)|{
        let device=path.join("device");
        let busy=read_number(&device.join("gpu_busy_percent")).filter(|n|*n<=100);
        let vram=read_number(&device.join("mem_info_vram_used"))
            .zip(read_number(&device.join("mem_info_vram_total")))
            .filter(|(used,total)|*total>0&&used<=total);
        Some(Gpu{name:clean(&name),busy,vram})
    }).collect()
}
fn scan_battery()->Vec<Battery>{
    scan_devices(Path::new("/sys/class/power_supply"),|_|true).into_iter().filter_map(|(name,path)|{
        if read_limit(&path.join("type"),128)?.trim()!="Battery"{return None;}
        let capacity=read_number(&path.join("capacity")).filter(|n|*n<=100);
        let status=read_limit(&path.join("status"),128).map(|s|clean(s.trim()));
        Some(Battery{name:clean(&name),capacity,status})
    }).collect()
}

impl Sampler{
    pub fn sample(&mut self,stop:&AtomicBool)->Option<Snapshot>{
        let started=Instant::now();
        let now=started;
        let elapsed=self.previous_time.map(|t|now.saturating_duration_since(t).as_secs_f64());
        let cpu=read_limit(Path::new("/proc/stat"),MAX_PROC_FILE).and_then(|s|parse_cpu(&s));
        let delta=cpu.zip(self.previous_cpu).and_then(|(current,previous)|cpu_delta(previous,current));
        let memory=read_limit(Path::new("/proc/meminfo"),MAX_PROC_FILE).and_then(|s|parse_memory(&s));
        let disks=read_limit(Path::new("/proc/diskstats"),MAX_PROC_FILE)
            .map(|text|parse_disk_counters(&text,&block_devices())).unwrap_or_default();
        let net=read_limit(Path::new("/proc/net/dev"),MAX_PROC_FILE)
            .map(|text|parse_network_counters(&text)).unwrap_or_default();
        let mut result=Snapshot{cpu:delta.map(|(_,percent)|percent),cpu_available:cpu.is_some(),memory,
            disks:rates(&self.previous_disks,&disks,elapsed),
            network:rates(&self.previous_network,&net,elapsed),gpus:scan_gpu(),batteries:scan_battery(),
            ..Default::default()};
        let mut observed=ProcessTicks::new();
        if let Ok(entries)=fs::read_dir("/proc"){
            result.processes_available=true;
            let mut scanned=0;
            for entry in entries.take(MAX_PROCESSES+512).flatten(){
                if stop.load(Ordering::Relaxed){return None;}
                if started.elapsed()>MAX_SAMPLE || scanned>=MAX_PROCESSES{
                    result.limited=true;break;
                }
                let Some(pid)=entry.file_name().to_str().and_then(|s|s.parse::<u32>().ok())else{continue;};
                scanned+=1;
                let path=entry.path();
                let Some((name,ticks,start))=read_limit(&path.join("stat"),8192)
                    .and_then(|s|parse_process_stat(&s,pid))else{continue;};
                let rss=read_limit(&path.join("status"),8192).and_then(|s|kb_field(&s,"VmRSS:"));
                // start time is part of the key, preventing reused PIDs
                // inheriting the CPU history of a previous process.
                let key=(pid,start);
                let cpu=self.previous_processes.get(&key).zip(delta)
                    .and_then(|(old,(total,_))|Some(ticks.checked_sub(*old)? as f64*100.0/total as f64))
                    .filter(|value|*value<=100.0);
                observed.insert(key,ticks);
                result.processes.push(Process{pid,name,cpu,rss});
            }
        }
        if stop.load(Ordering::Relaxed){return None;}
        self.previous_cpu=cpu;
        self.previous_processes=observed;
        self.previous_disks=disks;
        self.previous_network=net;
        self.previous_time=Some(now);
        Some(result)
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn correct_cpu_and_counter_reset(){
        let a=parse_cpu("cpu  100 2 50 400 20 1 4 3 999 999\n").unwrap();
        let b=parse_cpu("cpu  130 2 60 450 20 1 4 3 1000 1000\n").unwrap();
        let (total,percent)=cpu_delta(a,b).unwrap();
        assert_eq!(total,90);
        assert!((percent-44.44444).abs()<0.001);
        assert!(cpu_delta(b,a).is_none());
        assert!(cpu_delta(a,a).is_none());
    }
    #[test]fn memory_uses_available_and_checks_units(){
        let m=parse_memory("MemTotal: 1024000 kB\nMemAvailable: 512000 kB\nSwapTotal: 100 kB\nSwapFree: 70 kB").unwrap();
        assert_eq!(m.used,Some(512000*1024));
        assert_eq!(m.swap,Some((30*1024,100*1024)));
        assert!(parse_memory("MemTotal: 0 kB").is_none());
        assert_eq!(parse_memory("MemTotal: 500 kB\nMemAvailable: 600 kB").unwrap().used,None);
        assert!(parse_memory("MemTotal: 100 MB").is_none());
    }
    #[test]fn process_name_delimiter_and_ticks(){
        // state, parent, group, session, tty, tpgid, flags, minflt, cminflt,
        // majflt, cmajflt, utime, stime, cutime, cstime, priority,nice,
        // threads,itrealvalue,starttime
        let text="42 (stage ) worker) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 123";
        assert_eq!(parse_process_stat(text,42),Some(("stage ) worker".into(),23,123)));
        assert!(parse_process_stat(text,43).is_none());
        assert!(parse_process_stat("42 (bad) S 1",42).is_none());
    }
    #[test]fn rates_respect_actual_elapsed_time_and_missing_baseline(){
        let disks=HashSet::from(["sda".to_owned()]);
        let first=parse_disk_counters("8 0 sda 1 0 2 1 4 0 8\n8 1 sda1 1 0 9 1 4 0 8",&disks);
        let second=parse_disk_counters("8 0 sda 1 0 6 1 4 0 12",&disks);
        assert_eq!(first.len(),1);
        assert_eq!(rates(&first,&second,Some(2.0))[0].read,Some(1024.0));
        assert_eq!(rates(&first,&second,None)[0].write,None);
        assert_eq!(rates(&second,&first,Some(2.0))[0].write,None);
        let net=parse_network_counters("lo: 1 0 0 0 0 0 0 0 2\neth0: 123 0 0 0 0 0 0 0 456");
        assert_eq!(net["eth0"],(123,456));
        assert!(!net.contains_key("lo"));
    }
    #[test]fn actual_local_sample_and_cancellation(){
        let stop=AtomicBool::new(false);
        let mut sampler=Sampler::default();
        let first=sampler.sample(&stop).unwrap();
        assert!(first.cpu.is_none()); // no fabricated initial percentages
        assert!(first.memory.as_ref().is_some_and(|m|m.total>0));
        assert!(first.processes.iter().any(|p|p.pid==std::process::id()));
        std::thread::sleep(Duration::from_millis(120));
        let next=sampler.sample(&stop).unwrap();
        assert!(next.cpu.is_some_and(|n|n.is_finite()&&(0.0..=100.0).contains(&n)));
        stop.store(true,Ordering::Relaxed);
        assert!(sampler.sample(&stop).is_none());
    }
}
