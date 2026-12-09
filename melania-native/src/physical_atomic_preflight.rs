//! Dedicated physical VT, never display-manager code. Allocations are private
//! and the only checked KMS request is TEST_ONLY against the existing modes.
//! No connector is activated and no trial framebuffer is ever presented.
use std::{env, error::Error, fs, os::fd::AsFd, path::{Path,PathBuf},
          process::Command, time::{Duration,Instant}};
use smithay::{
    backend::{
        allocator::{gbm::{GbmAllocator,GbmBufferFlags,GbmDevice},dmabuf::DmabufAllocator,
            Allocator,Buffer},
        drm::{gbm::framebuffer_from_dmabuf,DrmDeviceFd},
        egl::{EGLContext,EGLDisplay},
        renderer::{gles::GlesRenderer,Bind,Color32F,Frame,Renderer},
        session::{libseat::LibSeatSession,Session,Event as SessionEvent},
        udev::UdevBackend,
    },
    reexports::rustix::fs::OFlags,
    utils::{DeviceFd,Rectangle,Transform},
};
use drm::{ClientCapability, Device as _};
use crate::{
    native_atomic_output_test::{self,ActiveTarget},
    native_drm_node_identity::verify_libseat_drm_primary_card,
    native_gpu_watch::NativeGpuWatch,
    native_output_topology::{self,ActiveOutputRoute},
    physical_plane_formats::{exact_rgb_formats,renderable_on_plane},
};

const MAX_HEADS:usize=2;
const MAX_BYTES:usize=96*1024*1024;
const PHYSICAL_ACK:&str="ATOMIC_TEST_ONLY_NO_DISPLAY_CHANGE";

fn local_vt(device:&Path, active:&str, session_vt:Option<&str>, controlling:bool)->Option<PathBuf> {
    let name=device.file_name()?.to_str()?;
    let number=name.strip_prefix("tty")?;
    if device.parent()!=Some(Path::new("/dev")) || number.starts_with('0') ||
        number.is_empty() || number.len()>2 || !number.bytes().all(|c|c.is_ascii_digit()) ||
        number.parse::<u8>().ok().is_none_or(|n|!(1..=63).contains(&n)) ||
        active.trim()!=name || !controlling || session_vt.is_some_and(|vt|vt!=number) {
        return None;
    }
    Some(device.to_path_buf())
}

fn current_vt()->Result<PathBuf,String> {
    let device=fs::read_link("/proc/self/fd/0").map_err(|e|format!("stdin: {e}"))?;
    let active=fs::read_to_string("/sys/class/tty/tty0/active")
        .map_err(|e|format!("active kernel VT: {e}"))?;
    // tcgetsid ties the descriptor to this actual controlling login session.
    // Redirecting stdin from an arbitrary VT is not sufficient.
    let controlling=unsafe {
        let own=libc::getsid(0);
        libc::isatty(0)==1 && own>0 && libc::tcgetsid(0)==own
    };
    let session_vt=env::var("XDG_VTNR").ok();
    local_vt(&device,&active,session_vt.as_deref(),controlling)
        .ok_or_else(||"physical atomic preflight requires the active controlling VT".to_string())
}

fn physical_platform(code:Option<i32>, stdout:&[u8])->bool {
    code==Some(1) && (stdout==b"none\n" || stdout==b"none")
}

fn candidate_plan(routes:&[ActiveOutputRoute])->Result<usize,String> {
    native_output_topology::validate_active_routes(routes)?;
    if routes.len()>MAX_HEADS || routes.iter().enumerate().any(|(i,r)|
            routes[..i].iter().any(|p|p.original_fb==r.original_fb)) {
        return Err("dry-run requires at most two independent console scanouts".into());
    }
    routes.iter().try_fold(0usize,|total,r|{
        let bytes=crate::renderer::validate_gbm_output_dimensions(
            u32::from(r.width),u32::from(r.height),1)?;
        total.checked_add(bytes).filter(|n|*n<=MAX_BYTES)
            .ok_or_else(||"physical atomic candidate cohort exceeds memory budget".to_string())
    })
}

pub fn run()->Result<(),Box<dyn Error>> {
    if env::var("MELANIA_NATIVE_PHYSICAL_ATOMIC_PREFLIGHT").as_deref()!=Ok(PHYSICAL_ACK) ||
        unsafe{libc::geteuid()}==0 ||
        ["DISPLAY","WAYLAND_DISPLAY","SSH_CONNECTION","SSH_TTY","MELANIA_KMS_TEST_ONLY"]
            .iter().any(|name|env::var_os(name).is_some()) ||
        !matches!(env::var("LIBSEAT_BACKEND").as_deref(),
            Err(env::VarError::NotPresent)|Ok("logind")) {
        return Err("explicit nonroot local physical TEST_ONLY acknowledgement is required".into());
    }
    let console=current_vt()?;
    let detector=Command::new("/usr/bin/systemd-detect-virt")
        .env_clear().env("PATH","/usr/bin:/bin").output()?;
    if !physical_platform(detector.status.code(),&detector.stdout) {
        return Err("physical platform was not proven; virtualized and unclassified systems are refused".into());
    }

    let (mut session,notifier)=LibSeatSession::new()?;
    let udev=UdevBackend::new(session.seat())?;
    let gpu=NativeGpuWatch::from_discovered(
        udev.device_list().map(|(id,path)|(id as u64,path.to_path_buf())));
    let path=gpu.single_primary_card().map_err(|e|
        format!("physical atomic primary DRM selection: {e:?}"))?.to_path_buf();
    let mut paused_or_changed=false;
    let mut events=calloop::EventLoop::<bool>::try_new()?;
    events.handle().insert_source(notifier,|event,_,revoked|{
        if matches!(event,SessionEvent::PauseSession) {*revoked=true;}
    })?;
    events.handle().insert_source(udev,|_,_,revoked|*revoked=true)?;
    events.dispatch(Some(Duration::ZERO),&mut paused_or_changed)?;
    if !session.is_active() || paused_or_changed || current_vt()?!=console {
        return Err("physical KMS lease revoked before device open".into());
    }
    let fd=session.open(&path,OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)?;
    let result=(||->Result<usize,Box<dyn Error>> {
        let identity=verify_libseat_drm_primary_card(&path,&fd,None)?;
        let card=DrmDeviceFd::new(DeviceFd::from(fd.try_clone()?));
        let deadline=Instant::now()+Duration::from_secs(8);
        let mut guard=||->Result<(),String> {
            events.dispatch(Some(Duration::ZERO),&mut paused_or_changed).map_err(|e|e.to_string())?;
            if !session.is_active() || paused_or_changed || current_vt()?!=console ||
                Instant::now()>=deadline {
                return Err("physical TEST_ONLY lease, VT or allotted window expired".into());
            }
            verify_libseat_drm_primary_card(&path,&fd,Some(identity)).map_err(|e|e.to_string())?;
            crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|e|e.to_string())?;
            Ok(())
        };
        guard()?;
        // Descriptor capabilities only; do not construct a device whose Drop restores a mode.
        card.set_client_capability(ClientCapability::Atomic,true)?;
        let (before,before_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
        candidate_plan(&before.active)?;
        for &route in &before.active {
            if native_atomic_output_test::read_orientation(&card,route)?!=
                crate::native_mode_preview::OutputOrientation::Normal ||
                !before_timings.iter().any(|mode|mode.crtc==route.crtc && mode.position==(0,0)) {
                return Err("physical TEST_ONLY requires zero-offset unrotated original planes".into());
            }
        }
        let gbm=GbmDevice::new(card.clone())?;
        let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT));
        let display=unsafe {EGLDisplay::new(gbm.clone())}?;
        let egl_formats:Vec<_>=display.dmabuf_render_formats().iter().copied().collect();
        let context=EGLContext::new(&display)?;
        let mut renderer=unsafe {GlesRenderer::new(context)}?;
        let mut targets=Vec::with_capacity(before.active.len());
        let mut owned=Vec::with_capacity(before.active.len());
        for &route in &before.active {
            guard()?;
            let blob=native_atomic_output_test::active_primary_format_blob(&card,route)?;
            let scanout_formats=exact_rgb_formats(&blob)?;
            let mut candidate=None;
            for (code,modifiers) in renderable_on_plane(&scanout_formats,egl_formats.iter().copied()) {
                if modifiers.is_empty() {continue;}
                guard()?;
                let Ok(buffer)=allocator.create_buffer(u32::from(route.width),u32::from(route.height),
                    code,&modifiers) else {continue;};
                let actual=buffer.format();
                if actual.code!=code || !modifiers.contains(&actual.modifier) {
                    // GBM must not silently return an implicit or different layout.
                    continue;
                }
                // Use the advertised fourcc exactly; no opaque reinterpretation
                // or legacy framebuffer fallback.
                let Ok(framebuffer)=framebuffer_from_dmabuf(&card,&gbm,&buffer,false,false) else {continue;};
                candidate=Some((framebuffer,buffer));
                break;
            }
            let (framebuffer,mut buffer)=candidate
                .ok_or("no explicit primary-plane layout was both renderable and allocatable")?;
            let fence={
                let size=(i32::from(route.width),i32::from(route.height));
                let mut bound=renderer.bind(&mut buffer)?;
                let mut frame=renderer.render(&mut bound,size.into(),Transform::Normal)?;
                frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
                frame.finish()?
            };
            while !fence.is_reached() {
                guard()?;
                std::thread::park_timeout(Duration::from_millis(5));
            }
            guard()?;
            targets.push(ActiveTarget{route,owned_framebuffer:*framebuffer.as_ref()});
            // Drop KMS framebuffer registration before its underlying BO.
            owned.push((framebuffer,buffer));
        }
        // This helper cannot accept Present. Baseline identity and all CRTC
        // state are verified before/after one request for the entire cohort.
        let checked=native_atomic_output_test::test_active_targets(&card,&targets,&mut guard)?;
        drop(owned);
        guard()?;
        let (after,after_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
        native_output_topology::verify_unchanged_scanout_epoch(&before,&before_timings,&after,&after_timings)?;
        if checked!=before.active.len() {return Err("only a partial physical cohort was tested".into());}
        Ok(checked)
    })();
    // Always release the libseat token, including partial allocation and
    // kernel TEST_ONLY errors; there are no display writes to roll back.
    session.close(fd)?;
    let outputs=result?;
    println!("MELANIA_NATIVE_PHYSICAL_ATOMIC_TEST_ONLY=true outputs={outputs} live_fronts_unchanged=true");
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_real_active_controlling_console_is_eligible() {
        let accepted=|path,active,vt,session|local_vt(Path::new(path),active,vt,session).is_some();
        assert!(accepted("/dev/tty4","tty4\n",Some("4"),true));
        assert!(!accepted("/dev/tty4","tty4",Some("4"),false));
        assert!(!accepted("/dev/tty4","tty5",Some("4"),true));
        assert!(!accepted("/dev/tty4","tty4",Some("5"),true));
        assert!(!accepted("/dev/pts/4","tty4",Some("4"),true));
        assert!(!accepted("/dev/tty0","tty0",None,true));
        assert!(!accepted("/dev/tty64","tty64",Some("64"),true));
    }
    #[test]
    fn only_a_bounded_independent_candidate_cohort_is_admitted() {
        let route=|id:u32,width,height| ActiveOutputRoute{
            connector:drm::control::from_u32(id).unwrap(),
            crtc:drm::control::from_u32(id+10).unwrap(),
            original_encoder:drm::control::from_u32(id+20).unwrap(),
            original_fb:drm::control::from_u32(id+30).unwrap(),
            width,height,
        };
        let left=route(1,1920,1080);
        let right=route(2,3840,2160);
        assert_eq!(candidate_plan(&[left,right]),Ok(41_472_000));
        assert!(candidate_plan(&[]).is_err());
        assert!(candidate_plan(&[left,right,route(3,1920,1080)]).is_err());
        assert!(candidate_plan(&[left,ActiveOutputRoute{original_fb:left.original_fb,..right}]).is_err());
        assert!(candidate_plan(&[route(1,4096,4096),route(2,4096,4096)]).is_err());
    }
    #[test]
    fn unknown_and_virtual_platforms_are_not_physical_evidence() {
        assert!(physical_platform(Some(1),b"none\n"));
        assert!(!physical_platform(Some(0),b"none\n"));
        assert!(!physical_platform(Some(0),b"kvm\n"));
        assert!(!physical_platform(Some(1),b"unknown\n"));
        assert!(!physical_platform(None,b"none\n"));
    }
}
