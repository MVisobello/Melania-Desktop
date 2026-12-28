//! GTK-only resource monitor, sampled by one bounded worker only while visible.
//! Read-only by design: no signals to processes and no host settings changes.
use crate::system_metrics::{Sampler,Snapshot,Rate};
use gtk::{prelude::*,Align, Box as GtkBox, Button, DropDown, Label, Orientation, ProgressBar};
use std::{
    cell::{Cell,RefCell},
    rc::Rc,
    sync::{Arc,atomic::{AtomicBool,Ordering},mpsc::{self,Receiver}},
    time::Duration,
};

const REFRESH: Duration=Duration::from_secs(2);
const PROCESS_ROWS:usize=24;

fn label(text:&str,class:&str)->Label{
    let l=Label::new(Some(text));l.set_xalign(0.0);l.set_wrap(true);l.add_css_class(class);l
}
fn size(bytes:u64)->String{
    let units=["B","KiB","MiB","GiB","TiB"];
    let mut value=bytes as f64;
    let mut unit=0;
    while value>=1024.0 && unit<units.len()-1 {value/=1024.0;unit+=1;}
    format!("{value:.1} {}",units[unit])
}
fn speed(value:Option<f64>)->String{
    value.filter(|v|v.is_finite()&&*v>=0.0)
        .map(|v|format!("{}/s",size(v as u64))).unwrap_or_else(||"—".into())
}
fn percent(value:Option<f64>)->String{
    value.map(|value|format!("{value:.1}%")).unwrap_or_else(||"—".into())
}
fn device_rates(values:&[Rate],first:&str,second:&str)->String{
    if values.is_empty(){return "Dati non disponibili".into();}
    let mut rows=values.iter().take(6).map(|v|
        format!("{} · {} {} · {} {}",v.name,first,speed(v.read),second,speed(v.write))).collect::<Vec<_>>();
    if values.len()>6{rows.push(format!("Altri {} dispositivi",values.len()-6));}
    rows.join("\n")
}
fn gpu_info(snapshot:&Snapshot)->String{
    if snapshot.gpus.is_empty(){return "Nessuna GPU DRM rilevata".into();}
    snapshot.gpus.iter().take(6).map(|gpu|{
        let load=gpu.busy.map(|n|format!("{n}%")).unwrap_or_else(||"utilizzo non esposto".into());
        let memory=gpu.vram.map(|(used,total)|format!(" · VRAM {} / {}",size(used),size(total))).unwrap_or_default();
        format!("{} · {}{}",gpu.name,load,memory)
    }).collect::<Vec<_>>().join("\n")
}
fn battery_info(snapshot:&Snapshot)->String{
    if snapshot.batteries.is_empty(){return "Nessuna batteria rilevata".into();}
    snapshot.batteries.iter().take(6).map(|b|{
        let capacity=b.capacity.map(|n|format!("{n}%")).unwrap_or_else(||"carica non disponibile".into());
        let status=match b.status.as_deref(){
            Some("Charging")=>"In carica",
            Some("Discharging")=>"In scarica",
            Some("Full")=>"Carica completa",
            Some("Not charging")=>"Non in carica",
            _=>"Stato non disponibile",
        };
        format!("{} · {} · {}",b.name,capacity,status)
    }).collect::<Vec<_>>().join("\n")
}

#[derive(Clone)]
struct Metric {caption:Label,bar:ProgressBar}
impl Metric{
    fn new(parent:&GtkBox,name:&str)->Self{
        parent.append(&label(name,"settings-row-title"));
        let caption=label("Rilevamento…","settings-row-description");
        let bar=ProgressBar::new();bar.set_hexpand(true);
        bar.set_visible(false);parent.append(&caption);parent.append(&bar);
        Self{caption,bar}
    }
    fn update(&self,text:&str,value:Option<f64>){
        self.caption.set_text(text);
        self.bar.set_visible(value.is_some());
        if let Some(value)=value{self.bar.set_fraction(value.clamp(0.0,1.0));}
    }
}

#[derive(Clone)]
struct View{
    status:Label,cpu:Metric,memory:Metric,swap:Metric,gpu:Label,disks:Label,
    network:Label,battery:Label,rows:GtkBox,sort:DropDown,
}
fn process_line(pid:&str,name:&str,cpu:&str,rss:&str,heading:bool)->GtkBox{
    let row=GtkBox::new(Orientation::Horizontal,8);
    if !heading{row.add_css_class("settings-info-row");}
    for (i,text) in [pid,name,cpu,rss].into_iter().enumerate(){
        let l=label(text,if heading{"settings-row-title"}else{"settings-row-description"});
        l.set_wrap(false);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_tooltip_text(Some(text));
        match i{
            0=>l.set_width_chars(7),
            1=>{l.set_hexpand(true);l.set_max_width_chars(30);},
            2=>{l.set_width_chars(9);l.set_xalign(1.0);},
            _=>{l.set_width_chars(13);l.set_xalign(1.0);},
        }
        row.append(&l);
    }
    row
}
impl View{
    fn render_processes(&self,snapshot:&Snapshot)->Vec<u32>{
        while let Some(child)=self.rows.first_child(){self.rows.remove(&child);}
        if !snapshot.processes_available || snapshot.processes.is_empty(){
            self.rows.append(&label("Processi non accessibili in questa sessione.","settings-row-description"));
            return Vec::new();
        }
        let mut processes=snapshot.processes.iter().collect::<Vec<_>>();
        let by_ram=self.sort.selected()==1;
        processes.sort_by(|a,b|{
            let ordering=if by_ram {b.rss.cmp(&a.rss)}
                else{b.cpu.unwrap_or(-1.0).total_cmp(&a.cpu.unwrap_or(-1.0))};
            ordering.then_with(||b.rss.cmp(&a.rss)).then_with(||a.pid.cmp(&b.pid))
        });
        self.rows.append(&process_line("PID","Processo","CPU","RAM RSS",true));
        let mut visible=Vec::new();
        for p in processes.into_iter().take(PROCESS_ROWS){
            visible.push(p.pid);
            let cpu=percent(p.cpu);let rss=p.rss.map(size).unwrap_or_else(||"—".into());
            self.rows.append(&process_line(&p.pid.to_string(),&p.name,&cpu,&rss,false));
        }
        visible
    }
    fn render(&self,snapshot:&Snapshot){
        self.cpu.update(&snapshot.cpu.map(|v|format!("{} · totale macchina",percent(Some(v))))
            .unwrap_or_else(||if snapshot.cpu_available{"In attesa di due campioni CPU".into()}else{"Dati CPU non disponibili".into()}),snapshot.cpu.map(|x|x/100.0));
        match &snapshot.memory{
            Some(m)=>{
                let text=m.used.map(|used|format!("{} / {}",size(used),size(m.total)))
                    .unwrap_or_else(||format!("{} totali · disponibile non esposto",size(m.total)));
                self.memory.update(&text,m.used.map(|used|used as f64/m.total as f64));
                match m.swap{
                    Some((_,0))=>self.swap.update("Swap non configurato",None),
                    Some((used,total))=>self.swap.update(&format!("{} / {}",size(used),size(total)),Some(used as f64/total as f64)),
                    None=>self.swap.update("Dati non disponibili",None),
                }
            },
            None=>{self.memory.update("Dati non disponibili",None);self.swap.update("Dati non disponibili",None);}
        }
        self.gpu.set_text(&gpu_info(snapshot));
        self.disks.set_text(&device_rates(&snapshot.disks,"Lett.","Scritt."));
        self.network.set_text(&device_rates(&snapshot.network,"Ricev.","Invio"));
        self.battery.set_text(&battery_info(snapshot));
        let shown=self.render_processes(snapshot);
        self.status.set_text(&format!("Aggiornamento ogni 2 s · {} processi leggibili{}",
            snapshot.processes.len(),if snapshot.limited{" · campione limitato"}else{""}));
        // CI validates a live kernel process, real measured CPU and memory,
        // and actual rendering. Diagnostic markers do not modify sampling.
        if std::env::var_os("MELANIA_SETTINGS_AUDIT").is_some(){
            if let Some(pid)=std::env::var("MELANIA_MONITOR_TEST_PID").ok().and_then(|s|s.parse::<u32>().ok()){
                if shown.contains(&pid) && snapshot.cpu.is_some() && snapshot.memory.as_ref().is_some_and(|m|m.used.is_some())
                    && snapshot.processes.iter().any(|p|p.pid==pid&&p.cpu.is_some_and(|v|v>0.0)&&p.rss.is_some_and(|v|v>0)){
                    eprintln!("MELANIA_MONITOR_SAMPLE_OK pid={pid} processes={}",snapshot.processes.len());
                }
            }
        }
    }
}

struct Worker {stop:Arc<AtomicBool>,receiver:Receiver<Snapshot>}
impl Worker{
    fn start()->Self{
        let stop=Arc::new(AtomicBool::new(false));
        let stopped=stop.clone();
        let (tx,receiver)=mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut sampler=Sampler::default();
            while !stopped.load(Ordering::Relaxed){
                if let Some(snapshot)=sampler.sample(&stopped){
                    match tx.try_send(snapshot){
                        Ok(())|Err(mpsc::TrySendError::Full(_))=>{},
                        Err(mpsc::TrySendError::Disconnected(_))=>break,
                    }
                }
                // Cancellation is observed promptly even between samples.
                for _ in 0..(REFRESH.as_millis()/50){
                    if stopped.load(Ordering::Relaxed){break;}
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
        Self{stop,receiver}
    }
}
impl Drop for Worker{
    fn drop(&mut self){self.stop.store(true,Ordering::Relaxed);}
}
fn card(parent:&GtkBox,title:&str)->GtkBox{
    let card=GtkBox::new(Orientation::Vertical,7);
    card.add_css_class("settings-card");card.set_hexpand(true);
    card.append(&label(title,"settings-section-heading"));parent.append(&card);card
}
fn reading(parent:&GtkBox,title:&str)->Label{
    parent.append(&label(title,"settings-row-title"));
    let value=label("Rilevamento…","settings-row-description");parent.append(&value);value
}

pub fn page()->GtkBox{
    let page=super::page("Monitor di sistema");
    let description=label("Risorse e processi locali · sola lettura. I dati non vengono salvati o trasmessi.","settings-row-description");
    page.append(&description);
    let controls=GtkBox::new(Orientation::Horizontal,8);
    let status=label("Rilevamento risorse…","settings-row-description");status.set_hexpand(true);
    let pause=Button::with_label("Pausa");pause.add_css_class("settings-save");
    pause.set_halign(Align::End);controls.append(&status);controls.append(&pause);page.append(&controls);
    let cards=GtkBox::new(Orientation::Horizontal,10);cards.set_homogeneous(true);page.append(&cards);
    let resources=card(&cards,"Risorse");
    let cpu=Metric::new(&resources,"CPU");
    let memory=Metric::new(&resources,"Memoria RAM");
    let swap=Metric::new(&resources,"Swap");
    let devices=card(&cards,"Dispositivi");
    let gpu=reading(&devices,"GPU");let battery=reading(&devices,"Batteria");
    let disks=reading(&devices,"Dischi · lettura e scrittura");
    let network=reading(&devices,"Rete · ricezione e invio");
    let processes=card(&page,"Processi");
    let sort_row=GtkBox::new(Orientation::Horizontal,10);
    let sort=DropDown::from_strings(&["CPU","Memoria RAM"]);
    let sort_label=label("Ordina per","settings-row-description");sort_label.set_hexpand(true);
    sort_row.append(&sort_label);sort_row.append(&sort);processes.append(&sort_row);
    processes.append(&label("Primi 24 processi · CPU sul totale macchina · RAM residente (RSS)","settings-row-description"));
    let rows=GtkBox::new(Orientation::Vertical,2);processes.append(&rows);
    let view=View{status:status.clone(),cpu,memory,swap,gpu,disks,network,battery,rows,sort:sort.clone()};
    let worker:Rc<RefCell<Option<Worker>>>=Rc::new(RefCell::new(None));
    let paused=Rc::new(Cell::new(false));
    let generation=Rc::new(Cell::new(0u64));
    let latest:Rc<RefCell<Option<Snapshot>>>=Rc::new(RefCell::new(None));
    let view_for_sort=view.clone();let result_for_sort=latest.clone();
    sort.connect_selected_notify(move |_|{
        if let Some(snapshot)=result_for_sort.borrow().as_ref(){view_for_sort.render_processes(snapshot);}
    });
    let worker_for_pause=worker.clone();let paused_for_pause=paused.clone();let status_for_pause=status.clone();
    pause.connect_clicked(move |button|{
        let next=!paused_for_pause.get();paused_for_pause.set(next);
        if next{
            worker_for_pause.borrow_mut().take();button.set_label("Riprendi");
            status_for_pause.set_text("In pausa · ultimo campione visualizzato");
        }else{
            *worker_for_pause.borrow_mut()=Some(Worker::start());button.set_label("Pausa");
            status_for_pause.set_text("Rilevamento risorse…");
        }
    });
    let worker_map=worker.clone();let generation_map=generation.clone();
    let paused_map=paused.clone();let latest_map=latest.clone();
    page.connect_map(move |_|{
        let token=generation_map.get().wrapping_add(1);generation_map.set(token);
        if !paused_map.get(){*worker_map.borrow_mut()=Some(Worker::start());}
        let gen=generation_map.clone();let worker=worker_map.clone();
        let view=view.clone();let latest=latest_map.clone();
        gtk::glib::timeout_add_local(Duration::from_millis(150),move ||{
            if gen.get()!=token{return gtk::glib::ControlFlow::Break;}
            let snapshot=worker.borrow().as_ref().and_then(|w|w.receiver.try_recv().ok());
            if let Some(snapshot)=snapshot{
                view.render(&snapshot);*latest.borrow_mut()=Some(snapshot);
            }
            gtk::glib::ControlFlow::Continue
        });
    });
    page.connect_unmap(move |_|{
        generation.set(generation.get().wrapping_add(1));worker.borrow_mut().take();
        if std::env::var_os("MELANIA_SETTINGS_AUDIT").is_some(){eprintln!("MELANIA_MONITOR_STOPPED");}
    });
    page
}
