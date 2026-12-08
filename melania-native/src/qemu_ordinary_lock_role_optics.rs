//! First real ordinary lock role/optics fixture. No LOCKED or unlock.
use super::qemu_ordinary_lock_echo::EchoChannel;
use melania_native::native_gbm_scanout::{qemu_ordinary_lock_optics,QemuOrdinaryLockOpticalFront};
use std::{error::Error,io::{Read,Write},os::fd::OwnedFd,time::Instant};

/// Observe the same actual singleton route before/after a held black flip.
/// The deadline is inherited from the real trusted Wayland lock request.
pub(super) fn observe(fd:OwnedFd,live:&dyn Fn()->bool,deadline:Instant)
    ->Result<(),Box<dyn Error>>
{
    let mut previous:Option<QemuOrdinaryLockOpticalFront>=None;
    let mut previous_nonce=None;
    let mut black_seen=false;
    qemu_ordinary_lock_optics(fd,live,&mut |front,verify|{
        verify()?;
        if front.mode.size()!=(1280,800) || Instant::now()>=deadline {
            return Err("optical proof saw wrong size or passed its deadline".into());
        }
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
        let echo=EchoChannel::open_private()?;
        let mut nonce=[0u8;16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        if nonce==[0;16] || previous_nonce==Some(nonce) {
            return Err("invalid or reused ordinary-lock optics nonce".into());
        }
        let challenge=nonce.iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        println!("MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_AWAITING phase={marker} connector={} crtc={} old_fb={} fb={} nonce={challenge}",
            front.connector,front.crtc,front.previous_fb,front.fb);
        std::io::stdout().flush()?;
        let receipt=echo.receive(nonce,deadline)?;
        verify()?;
        if receipt.into_nonce()!=nonce || Instant::now()>=deadline {
            return Err("ordinary lock optics QMP receipt did not match".into());
        }
        println!("MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_RECEIVED={marker}");
        previous_nonce=Some(nonce);
        if front.black {black_seen=true;} else {previous=Some(front);}
        Ok(())
    })?;
    if !black_seen {return Err("ordinary lock optics lacked black capture".into());}
    Ok(())
}
