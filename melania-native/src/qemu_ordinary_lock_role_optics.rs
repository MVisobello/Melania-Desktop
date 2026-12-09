//! Disposable ordinary-lock optical evidence. This module cannot unlock.
use super::qemu_ordinary_lock_echo::EchoChannel;
use melania_native::native_gbm_scanout::{qemu_ordinary_lock_optics,QemuOrdinaryLockOpticalFront};
use std::{error::Error,io::{Read,Write},os::fd::OwnedFd,time::Instant};

/// Observe the same actual singleton route before/after a held black flip.
/// The deadline is inherited from the real trusted Wayland lock request.
pub(super) fn observe(fd:OwnedFd,live:&dyn Fn()->bool,deadline:&std::cell::Cell<Option<Instant>>,
    prewarm:bool,desktop:Option<&melania_native::owned_shm::RetainedShmPixels>,
    auth_staged:&std::cell::Cell<bool>,
    mut observed:impl FnMut(Option<QemuOrdinaryLockOpticalFront>,&dyn Fn()->Result<(),Box<dyn Error>>, [u8;16], Option<[u8;16]>)
        ->Result<(),Box<dyn Error>>)
    ->Result<(),Box<dyn Error>>
{
    let mut previous:Option<QemuOrdinaryLockOpticalFront>=None;
    let mut previous_nonce=None;
    let mut black_seen=false;
    qemu_ordinary_lock_optics(fd,desktop,auth_staged,prewarm,live,&mut |front,verify|{
        verify()?;
        let Some(front)=front else {
            if !prewarm || deadline.get().is_some() {return Err("unexpected ordinary prewarm stage".into());}
            return observed(None,verify,[0;16],None);
        };
        let deadline=deadline.get().ok_or("ordinary optics needs actual lock request timestamp")?;
        if front.restored_desktop {
            if !black_seen || desktop.is_none() || front.black || front.desktop_candidate!=Some(front.fb) {
                return Err("unbound restored Notes front".into());
            }
            return observed(Some(front),verify,[0;16],None);
        }
        let left=deadline.checked_duration_since(Instant::now())
            .filter(|time|!time.is_zero())
            .ok_or_else(||format!("ordinary lock deadline reached before QMP (black={})",front.black))?;
        if front.mode.size()!=(1280,800) {return Err("wrong optical proof dimensions".into());}
        println!("MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_REMAINING_MS={} black={}",left.as_millis(),front.black);
        let marker=if !front.black {
            if previous.is_some() {return Err("duplicate visible optical front".into());}
            "visible"
        } else {
            let old=previous.ok_or("black optical front lacks known visible predecessor")?;
            if black_seen || front.connector!=old.connector || front.encoder!=old.encoder ||
                front.crtc!=old.crtc || front.previous_fb!=old.fb || front.fb==old.fb ||
                front.mode!=old.mode || front.position!=old.position {
                return Err("black frame did not replace the exact visible KMS front".into());
            }
            "black"
        };
        let nonce=fresh_nonce(&previous_nonce.into_iter().collect::<Vec<_>>())?;
        observed(Some(front),verify,nonce,None)?;
        let receipt=exchange(front,marker,nonce,deadline,verify)?;
        observed(Some(front),verify,nonce,Some(receipt))?;
        previous_nonce=Some(nonce);
        if front.black {black_seen=true;} else {previous=Some(front);}
        Ok(())
    })?;
    if !black_seen {return Err("ordinary lock optics lacked black capture".into());}
    Ok(())
}


pub(super) fn fresh_nonce(previous:&[[u8;16]])->Result<[u8;16],Box<dyn Error>> {
    let mut nonce=[0u8;16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    if nonce==[0;16] || previous.contains(&nonce) {
        return Err("invalid or reused ordinary-lock optics nonce".into());
    }
    Ok(nonce)
}

pub(super) fn exchange(front:QemuOrdinaryLockOpticalFront,marker:&str,nonce:[u8;16],deadline:Instant,
    verify:&dyn Fn()->Result<(),Box<dyn Error>>)->Result<[u8;16],Box<dyn Error>>
{
    verify()?;
    let echo=EchoChannel::open_private()?;
    let challenge=nonce.iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
    println!("MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_AWAITING phase={marker} connector={} crtc={} old_fb={} fb={} nonce={challenge}",
        front.connector,front.crtc,front.previous_fb,front.fb);
    std::io::stdout().flush()?;
    let receipt=echo.receive(nonce,deadline)?.into_nonce();
    verify()?;
    if receipt!=nonce || Instant::now()>=deadline {
        return Err("ordinary lock optics QMP receipt did not match".into());
    }
    println!("MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_RECEIVED={marker}");
    Ok(receipt)
}
