//! Two original fixture peers only. No ordinary presentation/input epoch.
use super::*;
use std::os::fd::AsRawFd;
use std::process::{Child,ChildStdin,ChildStdout,Command,Stdio};

const MIME:&str="text/plain;charset=utf-8";
const ALT:&str="text/plain";
const LIMIT:usize=64;
type Owner=(u32,u64,u32);
#[path="qemu_x11_wake_clipboard_usb.rs"]
mod usb;

fn tick()->u64 {
    let mut now=libc::timespec{tv_sec:0,tv_nsec:0};
    if unsafe{libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut now)}!=0 {return 0;}
    now.tv_sec as u64*1_000_000+now.tv_nsec as u64/1000
}

fn receipt(phase:&str,route:&str,source:&str,target:&str,
    owner:Option<Owner>,request:Option<Owner>,mime:&str,at:u64) {
    let (a,b,c)=owner.unwrap_or((0,0,0));let (x,y,z)=request.unwrap_or((0,0,0));
    let resource=|id|if id==0 {"-".to_owned()}else {format!("0x{id:x}")};
    println!("MELANIA_NATIVE_X11_WAKE_CLIP phase={phase} direction={route} source={source} target={target} owner_pid={a} owner_start={b} owner_resource={} request_pid={x} request_start={y} request_resource={} mime={mime} mono_us={at}",resource(c),resource(z));
}

pub(super) struct Scope {
    client:ClientId, role:WlSurface, wayland:Owner, x11:Owner, deadline:Instant,
    accepting:bool, source:Option<String>, reverse:Option<(u64,String,Owner)>,
    sent:bool, failed:bool,
}

fn nonblock(fd:i32)->bool {
    let flags=unsafe{libc::fcntl(fd,libc::F_GETFL)};
    flags>=0 && unsafe{libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK)}>=0
}

impl Scope {
    fn exact_focus(&self,focus:Option<NativeKeyboardTarget>)->bool {
        self.role.is_alive() && Instant::now()<self.deadline &&
        matches!(focus,Some(NativeKeyboardTarget::Wayland(role)) if role==self.role &&
            role.client().is_some_and(|c|c.id()==self.client)) &&
        qemu_x11_sleep_identity::fixture_process_start(self.wayland.0).ok()==Some(self.wayland.1)
    }
    pub(super) fn remains_pinned(&self,state:&BridgeState)->bool {
        !state.gpu_watch.revoked() && !state.lifecycle.seat_active() &&
        state.native_presentation_guard.permanently_revoked() && state.native_clipboard_epoch().is_none() &&
        qemu_x11_sleep_identity::capture(state).is_ok_and(|x|x.gtk_owner()==self.x11)
    }
    pub(super) fn reject(&mut self){self.failed=true;}
    pub(super) fn note_source(&mut self,ty:SelectionTarget,src:Option<SelectionSource>,
                              focus:Option<NativeKeyboardTarget>) {
        if ty!=SelectionTarget::Clipboard||!self.accepting||self.source.is_some()||!self.exact_focus(focus) {
            self.failed=true;return;
        }
        let mimes=src.map(|s|s.mime_types()).unwrap_or_default();
        self.source=[MIME,ALT].into_iter().find(|ty|mimes.iter().any(|m|m.as_str()==*ty)).map(str::to_owned);
        self.failed=self.source.is_none();
    }
    pub(super) fn send(&mut self,ty:SelectionTarget,mime:String,fd:OwnedFd,id:u64,
                       focus:Option<NativeKeyboardTarget>) {
        let Some((id_expected,data,owner))=self.reverse.as_ref() else {self.failed=true;return;};
        let at=tick();
        let raw=fd.as_raw_fd();
        if ty!=SelectionTarget::Clipboard || (mime!=MIME&&mime!=ALT) ||
            id!=*id_expected || self.sent || !self.exact_focus(focus) ||
            data.len()>LIMIT || !nonblock(raw) ||
            unsafe{libc::write(raw,data.as_ptr().cast(),data.len())}!=data.len() as isize {
            self.failed=true;return;
        }
        self.sent=true;
        receipt("requested","X2W","X11","WAYLAND",Some(*owner),Some(self.wayland),&mime,at);
    }
}

struct Broker(Child,ChildStdin,ChildStdout,Vec<u8>);
impl Drop for Broker {
    fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}
}
impl Broker {
    fn start(path:&Path,dpy:u32,x:Owner,token:&str)->Result<Self,Box<dyn Error>> {
        let mut child=Command::new(path).env("DISPLAY",format!(":{dpy}"))
            .env("MELANIA_NATIVE_QEMU_X11_WAKE_CLIP_BROKER","YES_DISPOSABLE_QEMU")
            .arg(x.0.to_string()).arg(x.1.to_string()).arg(format!("{:x}",x.2)).arg(token)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let (Some(input),Some(output))=(child.stdin.take(),child.stdout.take()) else {
            let _=child.kill();let _=child.wait();return Err("missing private clipboard broker pipes".into());
        };
        let broker=Self(child,input,output,Vec::new());
        if !nonblock(broker.2.as_raw_fd()) {return Err("clipboard output is not bounded".into());}
        Ok(broker)
    }
    fn line(&mut self)->Result<Option<String>,Box<dyn Error>> {
        if let Some(i)=self.3.iter().position(|&b|b==b'\n'){
            let out=self.3.drain(..=i).collect::<Vec<_>>();
            return Ok(Some(String::from_utf8(out[..i].to_vec())?));
        }
        if self.3.len()>=160 {return Err("oversize clipboard broker receipt".into());}
        let mut block=[0;160];
        match self.2.read(&mut block) {
            Ok(0)=>Err("clipboard broker exited before expected receipt".into()),
            Ok(n)=>{self.3.extend_from_slice(&block[..n]);Ok(None)},
            Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>Ok(None),
            Err(e)=>Err(e.into()),
        }
    }
}

fn focus_target(state:&mut BridgeState,target:NativeKeyboardTarget,offer:Option<u64>)
    ->Result<(),Box<dyn Error>> {
    let keyboard=state.seat.get_keyboard().ok_or("clipboard controls lack a keyboard object")?;
    let client=target.surface().client().ok_or("clipboard target client disappeared")?;
    if let Some(id)=offer {
        if !matches!(&target,NativeKeyboardTarget::Wayland(_)) ||
            state.qemu_x11_clipboard.as_ref().is_none_or(|scope|scope.client!=client.id() ||
                scope.reverse.as_ref().is_none_or(|(expected,_,_)|*expected!=id)) {
            return Err("clipboard offer focused a different client".into());
        }
    }
    keyboard.set_focus(state,Some(target),SERIAL_COUNTER.next_serial());
    if let Some(id)=offer {
        set_data_device_focus(&state.display_handle,&state.seat,Some(client));
        set_data_device_selection(&state.display_handle,&state.seat,vec![MIME.to_owned(),ALT.to_owned()],
            X11ClipboardOffer::QemuWake(id));
    }
    Ok(())
}

fn trigger(usb:&mut Option<usb::Usb>,state:&mut BridgeState,target:NativeKeyboardTarget,
    slot:u64,code:u32,offer:Option<u64>,deadline:Instant,
    pump:&mut impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    if let Some(usb)=usb {
        let evdev=match code {64=>46,65=>47,other=>other};
        return usb.gesture(state,target,slot,evdev,offer,deadline,pump);
    }
    focus_target(state,target,offer)?;
    let keyboard=state.seat.get_keyboard().ok_or("clipboard controls lack a keyboard object")?;
    for transition in [KeyState::Pressed,KeyState::Released] {
        keyboard.input::<(),_>(state,(code+8).into(),transition,SERIAL_COUNTER.next_serial(),
            (tick()/1000) as u32,|_,_,_|FilterResult::Forward);
    }
    Ok(())
}

pub(super) fn run(state:&mut BridgeState,display:&mut Display<BridgeState>,roles:&[(u64,WlSurface)],
    pin:&qemu_x11_sleep_identity::Identity,eligible:&dyn Fn()->bool,token:&str,
    usb_context:Option<libinput::Libinput>,
)->Result<(),Box<dyn Error>> {
    let choose=|id|roles.iter().find(|r|r.0==id).map(|r|r.1.clone()).ok_or("missing clipboard role");
    let left=choose(1)?;let right=choose(2)?;
    let client=left.client().ok_or("missing pinned Wayland client")?;
    let pid=client.get_data::<BridgeClientState>().and_then(|c|c.kernel_peer_pid)
        .ok_or("clipboard proof needs original Wayland socket credentials")?;
    let w=(pid,qemu_x11_sleep_identity::fixture_process_start(pid)?,left.id().protocol_id());
    let x=pin.gtk_owner();
    if x.0==w.0 {return Err("clipboard peers must be different original processes".into());}
    let window=qemu_x11_sleep_identity::mapped_role(state,2,&right).ok_or("missing original X11 window")?.clone();
    let wl=NativeKeyboardTarget::Wayland(left.clone());let xr=NativeKeyboardTarget::X11{role:right,window};
    let display_number=state.native_x11_display.ok_or("original local XWayland display missing")?;
    let path=pin.gtk_executable()?.with_file_name("clipboard-broker");
    use std::os::unix::fs::MetadataExt;
    let meta=std::fs::symlink_metadata(&path)?;
    if !meta.file_type().is_file()||meta.uid()!=0||meta.mode()&0o777!=0o555 {
        return Err("untrusted clipboard broker payload".into());
    }
    let valid=|s:&BridgeState|eligible() && s.native_clipboard_epoch().is_none() &&
        s.qemu_s3_dma_protocol.is_none() &&
        !s.gpu_watch.revoked() && !s.lifecycle.seat_active() && s.native_presentation_guard.permanently_revoked() &&
        qemu_x11_sleep_identity::matches_optional(s,Some(pin)) &&
        retained_sleep_or_vt_roles(s,2,true,true).is_ok_and(|retained|retained==roles) &&
        qemu_x11_sleep_identity::fixture_process_start(w.0).ok()==Some(w.1);
    if !valid(state) || state.qemu_x11_clipboard.is_some(){return Err("invalid protected clipboard lease".into());}
    let deadline=Instant::now()+Duration::from_secs(12);
    state.qemu_x11_clipboard=Some(Scope{client:client.id(),role:left,wayland:w,x11:x,deadline,
        accepting:false,source:None,reverse:None,sent:false,failed:false});
    let result=(||->Result<(),Box<dyn Error>> {
        let mut broker=Broker::start(&path,display_number,x,token)?;
        let mut input=usb_context.map(usb::Usb::resume).transpose()?;
        let seat=state.seat.clone();
        clear_data_device_selection(&state.display_handle,&seat);
        let (_unused,discard)=UnixStream::pair()?;
        if !matches!(request_data_device_client_selection(&seat,MIME.to_owned(),discard.into()),
            Err(smithay::wayland::selection::data_device::SelectionRequestError::NoSelection)) {
            return Err("stale Wayland selection at wake".into());
        }
        let ok=|s:&BridgeState|Instant::now()<deadline&&valid(s)&&
            s.qemu_x11_clipboard.as_ref().is_some_and(|scope|!scope.failed);
        let mut pump=|s:&mut BridgeState|->Result<(),Box<dyn Error>> {
            if !ok(s){return Err("clipboard wake lost deadline, pin or lease".into());}
            display.dispatch_clients(s)?;
            if !ok(s){return Err("clipboard wake changed during protocol dispatch".into());}
            display.flush_clients()?;
            std::thread::park_timeout(Duration::from_millis(6));
            Ok(())
        };
        fn next(pump:&mut impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
                broker:&mut Broker,s:&mut BridgeState)->Result<String,Box<dyn Error>> {
            loop{pump(s)?;if let Some(line)=broker.line()?{return Ok(line);}}
        }
        if next(&mut pump,&mut broker,state)?!="EMPTY_AND_PINNED"{return Err("stale X selection at wake".into());}
        println!("MELANIA_NATIVE_X11_WAKE_CLIP_STALE_BOTH_CLEARED=true");
        receipt("open","-","-","-",None,None,"-",tick());
        println!("MELANIA_NATIVE_X11_WAKE_CLIP_INPUT={}",
            if input.is_some() {"real_usb"} else {"fixture_control"});
        trigger(&mut input,state,wl.clone(),1,68,None,deadline,&mut pump)?;
        state.qemu_x11_clipboard.as_mut().unwrap().accepting=true;
        trigger(&mut input,state,wl.clone(),1,64,None,deadline,&mut pump)?;
        let mime=loop{pump(state)?;if let Some(mime)=state.qemu_x11_clipboard.as_ref().unwrap().source.clone(){break mime;}};
        state.qemu_x11_clipboard.as_mut().unwrap().accepting=false;
        receipt("owner","W2X","WAYLAND","X11",Some(w),None,"-",tick());
        let (mut reader,writer)=UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        request_data_device_client_selection(&seat,mime,writer.into())?;
        let mut actual=Vec::new();
        loop {
            pump(state)?;
            let mut chunk=[0;LIMIT];
            match reader.read(&mut chunk){
                Ok(0)=>break,
                Ok(n)=>{actual.extend_from_slice(&chunk[..n]);if actual.len()>LIMIT{return Err("oversize Wayland clipboard".into());}},
                Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>{},
                Err(e)=>return Err(e.into()),
            }
        }
        if actual!=format!("melania-wake:{token}:WAYLAND").as_bytes(){return Err("wrong bytes from original Wayland source".into());}
        broker.1.write_all(&actual)?;broker.1.write_all(b"\n")?;
        if next(&mut pump,&mut broker,state)?!="PUBLISHED"{return Err("missing temporary X selection owner".into());}
        trigger(&mut input,state,xr.clone(),2,68,None,deadline,&mut pump)?;
        pump(state)?;
        trigger(&mut input,state,xr.clone(),2,65,None,deadline,&mut pump)?;
        let line=next(&mut pump,&mut broker,state)?;
        let parts=line.split(' ').collect::<Vec<_>>();
        let ["SENT",xid,at]=parts.as_slice() else{return Err("missing exact XSelectionRequest".into());};
        receipt("requested","W2X","WAYLAND","X11",Some(w),
            Some((x.0,x.1,u32::from_str_radix(xid,16)?)),MIME,at.parse()?);
        for _ in 0..20 {pump(state)?;}
        trigger(&mut input,state,xr.clone(),2,64,None,deadline,&mut pump)?;broker.1.write_all(b"PULL\n")?;
        let line=next(&mut pump,&mut broker,state)?;
        let parts=line.splitn(4,' ').collect::<Vec<_>>();
        let ["RECEIVED",xid,at,actual]=parts.as_slice() else{return Err("missing original X selection receipt".into());};
        if *actual!=format!("melania-wake:{token}:X11"){return Err("wrong bytes from original X selection".into());}
        let owner=(x.0,x.1,u32::from_str_radix(xid,16)?);
        receipt("owner","X2W","X11","WAYLAND",Some(owner),None,"-",at.parse()?);
        let id=tick();
        state.qemu_x11_clipboard.as_mut().unwrap().reverse=Some((id,(*actual).to_owned(),owner));
        if input.is_none() {
            focus_target(state,wl.clone(),Some(id))?;
            for _ in 0..20 {pump(state)?;}
        }
        let offer=input.as_ref().map(|_|id);
        trigger(&mut input,state,wl,1,65,offer,deadline,&mut pump)?;
        loop{pump(state)?;if state.qemu_x11_clipboard.as_ref().unwrap().sent{break;}}
        for _ in 0..20 {pump(state)?;}
        trigger(&mut input,state,xr,2,87,None,deadline,&mut pump)?; // F11 clears original GTK X selection.
        broker.1.write_all(b"CHECK_CLEAR\n")?;
        if next(&mut pump,&mut broker,state)?!="FINAL_X11_EMPTY" {
            return Err("original X11 selection survived clipboard teardown".into());
        }
        Ok(())
    })();
    state.qemu_x11_clipboard=None;
    revoke_wayland_input_for_lost_seat(state);
    display.flush_clients()?;
    result?;
    let (_unused,fd)=UnixStream::pair()?;
    if !matches!(request_data_device_client_selection(&state.seat,MIME.to_owned(),fd.into()),
        Err(smithay::wayland::selection::data_device::SelectionRequestError::NoSelection)) {
        return Err("Wayland selection survived clipboard teardown".into());
    }
    println!("MELANIA_NATIVE_X11_WAKE_CLIP_FINAL_SELECTIONS_EMPTY=true");
    receipt("revoked","-","-","-",None,None,"-",tick());
    Ok(())
}
