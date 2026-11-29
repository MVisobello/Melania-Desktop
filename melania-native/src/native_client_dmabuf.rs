//! A strictly QEMU-opt-in GPU importer for *real Wayland client* DMA-BUFs.
//!
//! This is NOT a production graphics pipeline: the existing compositor still
//! composes wl_shm snapshots on the CPU and its DRM worker has no external
//! client-buffer scene renderer. No Wayland DRM global may be advertised
//! without an actual libseat-owned GBM/EGL renderer. A successful import is
//! only a real GLES texture import, not permission for wl_surface.frame or
//! wl_buffer.release, a KMS ACK, an acquire fence or a native login session.
use smithay::backend::{
    allocator::{dmabuf::Dmabuf, Buffer, Format, Fourcc},
    renderer::{gles::{GlesRenderer,GlesTexture},ImportDma},
};

// Applies to the visible pixels and, for LINEAR buffers, the entire
// advertised byte span including row padding and plane offset. A small
// logical image must not bypass the import budget with enormous strides.
pub const MAX_CLIENT_BUFFER_BYTES:usize=16*1024*1024;
pub const MAX_CLIENT_SURFACE_EDGE:usize=2048;
pub const MAX_CLIENT_IMPORTS:usize=4;

/// VM-only two successive genuine client GPU frames on one XDG surface.
/// The second DMA-BUF is admissible ONLY after the first confirmed KMS
/// presentation; a third cannot pass by reusing the first ticket.
/// This does not authorize native/physical import or direct GPU scanout.
pub fn qemu_gpu_frame_allowed(acknowledged:u64,two_gpu:bool)->bool {
    acknowledged==0 || (two_gpu && acknowledged==1)
}
pub fn qemu_gpu_frame_required(frame:u64,two_gpu:bool)->bool {
    frame==1 || (two_gpu && frame==2)
}

/// Keep format advertisements restricted to the single-plane 32-bit layouts
/// this experimental bridge can validate, rather than mirroring the whole EGL
/// modifier table (including formats the compositor could never use).
fn supported_format(code:Fourcc)->bool {
    matches!(code,
        Fourcc::Xrgb8888 | Fourcc::Argb8888 |
        Fourcc::Xbgr8888 | Fourcc::Abgr8888)
}

/// The registry is a finite, ordered promise to clients, not the raw EGL
/// driver's (potentially unordered) modifier set. In particular, even when
/// the active driver reports more than 64 combinations, never omit the linear
/// ARGB/XRGB formats that the real QEMU buffer path actually imports.
/// This changes only the advertised capabilities; imported buffers must
/// still pass the same GPU-specific has_dmabuf_format and size checks.
pub const MAX_ADVERTISED_CLIENT_FORMATS:usize=64;

fn client_format_priority(code:Fourcc)->u8 {
    match code {
        Fourcc::Argb8888=>0,
        Fourcc::Xrgb8888=>1,
        Fourcc::Abgr8888=>2,
        Fourcc::Xbgr8888=>3,
        _=>4,
    }
}

fn ordered_advertised_formats(formats:impl IntoIterator<Item=Format>)->Vec<Format> {
    use smithay::backend::allocator::Modifier;
    let mut candidates:Vec<_>=formats.into_iter()
        .filter(|format|supported_format(format.code))
        .collect();
    // Format order from EGL driver iteration is not part of the protocol.
    // Sort linear first, then packed-RGB preference, then the modifier's
    // stable diagnostic representation, before the bounded registry cap.
    // This is only a deterministic order, NOT a synthetic import capability.
    candidates.sort_by_cached_key(|format|(
        format.modifier!=Modifier::Linear,
        client_format_priority(format.code),
        format!("{:?}",format.modifier),
    ));
    candidates.dedup();
    // Never let a driver with dozens of ARGB vendor modifiers consume the
    // entire finite Wayland registry before XRGB/ABGR/XBGR are considered.
    // Reserve every genuinely advertised LINEAR entry first; then choose
    // opaque modifiers fairly by format, one per round. No capabilities are
    // synthesized: every selected entry is copied from the EGL driver set.
    let mut selected:Vec<Format>=candidates.iter().copied()
        .filter(|format|format.modifier==Modifier::Linear)
        .take(MAX_ADVERTISED_CLIENT_FORMATS).collect();
    let mut non_linear:Vec<Vec<Format>>=(0..4).map(|priority|{
        candidates.iter().copied()
            .filter(|format|format.modifier!=Modifier::Linear &&
                    client_format_priority(format.code)==priority)
            .collect()
    }).collect();
    let mut round=0;
    while selected.len()<MAX_ADVERTISED_CLIENT_FORMATS {
        let mut added=false;
        for bucket in &mut non_linear {
            if round<bucket.len() && selected.len()<MAX_ADVERTISED_CLIENT_FORMATS {
                selected.push(bucket[round]);
                added=true;
            }
        }
        if !added {break;}
        round+=1;
    }
    selected
}

pub fn client_import_formats(renderer:&GlesRenderer)->Vec<Format> {
    ordered_advertised_formats(renderer.dmabuf_formats().iter().copied())
}

/// Enforce the *bounded Wayland registry* at import time, not merely the
/// underlying EGL driver's larger capability table. Otherwise a client can
/// submit an unadvertised modifier that was excluded by the 64-entry cap,
/// bypassing the format contract established by the active compositor GPU.
fn admitted_client_format(advertised:&[Format],requested:Format)->bool {
    advertised.contains(&requested)
}

/// Check untrusted Wayland metadata before sending any FD to EGL. For now,
/// disallow multi-plane YUV, large images and oversized offsets; a future
/// GPU scene renderer will need per-plane and explicit-fence lifetime rules.
pub fn validate_client_dmabuf(buffer:&Dmabuf)->Result<(),String> {
    let size=buffer.size();
    let width=usize::try_from(size.w)
        .map_err(|_|"negative client DMA-BUF width")?;
    let height=usize::try_from(size.h)
        .map_err(|_|"negative client DMA-BUF height")?;
    if width==0 || height==0 || width>MAX_CLIENT_SURFACE_EDGE ||
       height>MAX_CLIENT_SURFACE_EDGE {
        return Err("client DMA-BUF geometry out of bounded QEMU range".into());
    }
    let row=width.checked_mul(4).ok_or("client DMA-BUF row overflow")?;
    let bytes=row.checked_mul(height).ok_or("client DMA-BUF byte budget overflow")?;
    if bytes>MAX_CLIENT_BUFFER_BYTES {
        return Err("client DMA-BUF exceeds the 16 MiB per-import budget".into());
    }
    if !supported_format(buffer.format().code) || buffer.num_planes()!=1 {
        return Err("client DMA-BUF requires supported packed RGB and one plane".into());
    }
    // The bounded QEMU path has no per-client orientation/interlace
    // conversion. In particular, Y_INVERT must not silently present an
    // upside-down surface, and INTERLACED/BOTTOM_FIRST cannot be interpreted
    // as progressive RGB. Fail closed until the real GPU scene supports
    // these protocol flags explicitly.
    // Smithay 0.7.0 exposes only y_inverted(), not the full bitmask.
    // Do not call the non-existent Dmabuf::flags API. This import guard
    // rejects Y_INVERT on the actual client buffer; INTERLACED and
    // BOTTOM_FIRST still need raw protocol flag admission in a later change.
    if buffer.y_inverted() {
        return Err("client DMA-BUF requires progressive non-inverted flags".into());
    }
    let stride=buffer.strides().next()
        .ok_or("client DMA-BUF has no plane stride")? as usize;
    let offset=buffer.offsets().next()
        .ok_or("client DMA-BUF has no plane offset")? as usize;
    // A LINEAR stride must cover the visible row. For opaque GPU modifiers
    // the driver defines the layout, so a smaller advertised stride is not
    // proof of an invalid allocation. Keep the independent metadata ceiling
    // and kernel-FD allocation checks for every modifier.
    if stride>MAX_CLIENT_SURFACE_EDGE*16 ||
       (buffer.format().modifier==smithay::backend::allocator::Modifier::Linear &&
        stride<row) {
        return Err("client DMA-BUF stride outside bounded packed-RGB layout".into());
    }
    // The QEMU bridge handles 32-bit packed RGB only. A LINEAR row or
    // first pixel beginning between four-byte texel boundaries is not a
    // valid layout for its tightly packed GLES/readback contract. Reject
    // untrusted metadata before passing the FD to the active EGL driver.
    // Tiled/compressed modifiers have opaque vendor-specific layouts and
    // must not be subjected to this LINEAR-only byte-alignment assumption.
    if buffer.format().modifier==smithay::backend::allocator::Modifier::Linear &&
       (stride%4!=0 || offset%4!=0) {
        return Err("client LINEAR packed-RGB stride/offset must be 4-byte aligned".into());
    }
    // Only LINEAR has a defined last-row byte extent. For tiled or
    // compressed modifiers the stride is metadata in a vendor-specific
    // layout: treating it as a byte pitch invents a potentially huge
    // allocation and incorrectly rejects valid driver-advertised buffers.
    // The separate kernel-FD budget still applies to every modifier.
    if buffer.format().modifier==smithay::backend::allocator::Modifier::Linear {
        let last=height.checked_sub(1)
            .and_then(|rows|rows.checked_mul(stride))
            .and_then(|length|length.checked_add(offset))
            .and_then(|length|length.checked_add(row))
            .ok_or("client DMA-BUF plane address overflow")?;
        if last>MAX_CLIENT_BUFFER_BYTES {
            return Err("client LINEAR DMA-BUF plane exceeds 16 MiB stride/offset budget".into());
        }
    }
    Ok(())
}

/// A single-plane LINEAR DMA-BUF has an exact minimum byte extent:
/// offset + (height - 1) * stride + width * 4. Validate that extent against
/// the actual kernel-reported DMA-BUF FD length, not just metadata that an
/// untrusted Wayland client provided. Also bound the *whole* kernel-backed
/// allocation: a tiny visible rectangle must not pin an arbitrarily large
/// DMA-BUF merely by specifying a small stride and plane offset. Kernel DMA-BUF supports SEEK_END to
/// report its allocation size; refusal or an unknown size fails closed.
///
/// Non-linear/tiled modifiers may have vendor-specific compression/headers:
/// their logical stride is NOT necessarily a minimum physical file extent.
/// Do not enforce a LINEAR minimum extent on those layouts, but the kernel
/// allocation itself must still fit the import budget. This provides neither an acquire
/// fence nor permission for wl_buffer.release/Wayland frame callbacks.
fn validate_client_plane_backing(buffer:&Dmabuf)->Result<(),String> {
    use std::os::fd::AsRawFd;
    use smithay::backend::allocator::Modifier;
    let linear=buffer.format().modifier==Modifier::Linear;
    let size=buffer.size();
    let width=usize::try_from(size.w).map_err(|_|"negative DMA-BUF backing width")?;
    let height=usize::try_from(size.h).map_err(|_|"negative DMA-BUF backing height")?;
    let row=width.checked_mul(4).ok_or("DMA-BUF backing row overflow")?;
    let stride=buffer.strides().next()
        .ok_or("LINEAR DMA-BUF backing stride missing")? as usize;
    let offset=buffer.offsets().next()
        .ok_or("LINEAR DMA-BUF backing offset missing")? as usize;
    // Opaque/tiled modifiers do not define a LINEAR last-row extent.
    // Calculate that extent only when the layout actually is LINEAR.
    let required=if linear {
        Some(height.checked_sub(1)
            .and_then(|rows|rows.checked_mul(stride))
            .and_then(|bytes|bytes.checked_add(offset))
            .and_then(|bytes|bytes.checked_add(row))
            .ok_or("LINEAR DMA-BUF backing extent overflow")?)
    } else {
        None
    };
    let fd=buffer.handles().next().ok_or("LINEAR DMA-BUF plane FD missing")?;
    // lseek(0, SEEK_END) on DMA-BUF returns the true allocation size on
    // supported Linux kernels. Do not use stat.st_size, a guessed GBM pitch,
    // or an untrusted client-provided file length as a substitute.
    let actual=unsafe {libc::lseek(fd.as_raw_fd(),0,libc::SEEK_END)};
    if actual < 0 {
        return Err("DMA-BUF kernel backing size unavailable".into());
    }
    // Even an opaque/tiled layout needs a real non-empty kernel allocation.
    // A zero-length FD cannot back any image and must never reach EGL.
    if actual == 0 {
        return Err("DMA-BUF FD has zero-length kernel backing".into());
    }
    // Even with opaque/tiled modifiers the plane's byte offset identifies
    // its first address in the allocation. It must refer to an existing
    // byte, not an address beyond (or exactly at) EOF. Do not infer a
    // vendor-specific row extent for these formats.
    if (offset as u64) >= actual as u64 {
        return Err("DMA-BUF plane offset outside kernel allocation".into());
    }
    if required.is_some_and(|extent| (actual as u64) < extent as u64) {
        return Err("LINEAR DMA-BUF FD shorter than advertised plane extent".into());
    }
    // The earlier visible-byte check bounds the minimum addressed pixels.
    // Without checking the *actual* allocation, a client could import a
    // multi-gigabyte BO as a nominal 360x224 wl_buffer and bypass the four-
    // import (64 MiB total) residency budget before EGL sees the FD.
    if (actual as u64) > MAX_CLIENT_BUFFER_BYTES as u64 {
        return Err("DMA-BUF FD exceeds 16 MiB allocation budget".into());
    }
    Ok(())
}

/// Check the Linux DMA-BUF implicit *writer* fence using the real kernel
/// dma_buf poll operation (POLLIN), not an EGL/Wayland acknowledgement.
/// A pending GPU write must not stall the compositor's Wayland dispatch
/// thread: the caller reports import failure and the client may submit a
/// newly synchronized buffer later. This is NOT explicit Wayland syncobj
/// acquire/release support or evidence of a DRM page flip.
fn poll_implicit_writer_ready(fd:std::os::fd::RawFd)->Result<(),String> {
    if fd<0 {return Err("client DMA-BUF acquire fence has invalid FD".into());}
    let mut pollfd=libc::pollfd {
        fd,
        events:libc::POLLIN,
        revents:0,
    };
    // Linux dma_buf_poll: POLLIN means the exclusive/write fence completed.
    // Zero timeout is deliberate: never block the live Wayland event loop.
    // EINTR does not mean the producer fence is pending. Retry a strictly
    // bounded number of zero-timeout syscalls; never sleep in Wayland dispatch.
    let mut interruptions=0u8;
    let rc=loop {
        pollfd.revents=0;
        let rc=unsafe {libc::poll(&mut pollfd,1,0)};
        if rc>=0 {break rc;}
        let error=std::io::Error::last_os_error();
        if error.kind()==std::io::ErrorKind::Interrupted && interruptions<3 {
            interruptions+=1;
            continue;
        }
        return Err(format!("client DMA-BUF acquire poll failed: {error}"));
    };
    if rc==0 {
        return Err("client DMA-BUF implicit writer fence still pending".into());
    }
    if pollfd.revents & (libc::POLLERR|libc::POLLHUP|libc::POLLNVAL)!=0 {
        return Err("client DMA-BUF implicit fence reported invalid or hung-up FD".into());
    }
    if pollfd.revents & libc::POLLIN==0 {
        return Err("client DMA-BUF implicit writer fence is not readable".into());
    }
    Ok(())
}

fn ensure_implicit_client_writer_ready(buffer:&Dmabuf)->Result<(),String> {
    use std::os::fd::AsRawFd;
    let mut planes=0usize;
    for handle in buffer.handles() {
        poll_implicit_writer_ready(handle.as_raw_fd())?;
        planes+=1;
    }
    if planes!=1 {
        return Err("client DMA-BUF acquire fence needs one packed-RGB plane".into());
    }
    Ok(())
}

/// Import admission is not a permanent acquire guarantee: a client may
/// submit new producer work after wl_buffer creation, before wl_surface.commit.
/// Check the same kernel-backed plane again immediately before GPU sampling.
/// This bounded implicit-fence check does not implement explicit syncobj,
/// prevent hostile concurrent writes, or establish a presentation receipt.
pub fn client_sampling_format(buffer:&Dmabuf)->Result<Fourcc,String> {
    ensure_implicit_client_writer_ready(buffer)?;
    Ok(buffer.format().code)
}

/// Import a *client-supplied* DMA-BUF on the renderer that belongs to the
/// currently active libseat DRM device. The caller must retain both the
/// returned GlesTexture and the wl_buffer until the import's lifetime ends,
/// and must release them BEFORE closing the original libseat DRM FD.
/// A successful EGL import is NOT proof of scanout or a synchronized frame.
pub fn import_client_dmabuf(
    renderer:&mut GlesRenderer,buffer:&Dmabuf,
)->Result<GlesTexture,String> {
    validate_client_dmabuf(buffer)?;
    validate_client_plane_backing(buffer)?;
    if !renderer.has_dmabuf_format(buffer.format()) ||
       !admitted_client_format(&client_import_formats(renderer),buffer.format()) {
        return Err("client DMA-BUF format/modifier not in active bounded Wayland GPU registry".into());
    }
    // Fail closed before touching EGL if the producer's implicit GPU writes
    // have not completed. This never signals a release fence or KMS receipt.
    ensure_implicit_client_writer_ready(buffer)?;
    renderer.import_dmabuf(buffer,None)
        .map_err(|error|format!("client DMA-BUF GLES texture import failed: {error}"))
}

/// Composite the actual imported Wayland texture with premultiplied alpha
/// using GLES, into a caller-owned GPU render target. This operation can
/// also target a GBM scanout buffer once the KMS worker shares GPU resources.
/// It does not submit DRM, acknowledge presentation, or release wl_buffer.
fn compose_client_texture_to_target(
    renderer:&mut GlesRenderer,
    target:&mut smithay::backend::renderer::gles::GlesTarget<'_>,
    texture:&GlesTexture,source_format:Fourcc,
)->Result<(),String> {
    use smithay::{
        backend::renderer::{Color32F,Frame,Renderer,Texture},
        utils::{Rectangle,Transform},
    };
    let width=texture.width() as i32;
    let height=texture.height() as i32;
    if width!=360 || height!=224 {
        return Err("QEMU GPU client composition must match verified 360x224 scene".into());
    }
    validate_gpu_composition_format(source_format)?;
    if !matches!(source_format,Fourcc::Argb8888 | Fourcc::Abgr8888) {
        return Err("alpha composition requires an alpha-bearing client format".into());
    }
    let dest=Rectangle::from_size((width,height).into());
    let src=Rectangle::from_size((f64::from(width),f64::from(height)).into());
    let mut frame=renderer.render(target,(width,height).into(),Transform::Normal)
        .map_err(|error|format!("client GPU composition frame failed: {error}"))?;
    frame.clear(Color32F::new(
        f32::from(QEMU_SCENE_BGRA[2])/255.0,
        f32::from(QEMU_SCENE_BGRA[1])/255.0,
        f32::from(QEMU_SCENE_BGRA[0])/255.0,1.0,
    ),&[dest]).map_err(|error|format!("client GPU background clear failed: {error}"))?;
    // Real premultiplied-alpha source-over remains on the GPU.
    frame.render_texture_from_to(
        texture,src,dest,&[dest],&[],Transform::Normal,1.0,None,&[],
    ).map_err(|error|format!("client GPU texture composition failed: {error}"))?;
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=finish");
    let sync=frame.finish()
        .map_err(|error|format!("client GPU composition finish failed: {error}"))?;
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=finish_returned");
    // Distinguish a driver crash inside the fence wait from a crash before it.
    // Keep the synchronization mandatory: no unsynchronized readback fallback.
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=fence_wait_entered");
    // The guest may abort inside the driver before the next log record. Flush
    // the boundary marker explicitly so a missing fence_completed cannot be
    // confused with a buffered stdout line during QEMU crash triage.
    std::io::Write::flush(&mut std::io::stdout())
        .map_err(|error|format!("client GPU fence diagnostic flush failed: {error}"))?;
    // This fence was created by frame.finish() on this very renderer.
    // No foreign producer fence is being substituted here. Smithay 0.7
    // finishes the frame on the same EGL context; glFinish on that context
    // synchronously completes its prior GL commands, including composition.
    // The QEMU driver crashed on its second redundant self-fence wait.
    // Keep the fence alive through checked completion, then destroy it.
    // Client DMA-BUF producer synchronization is handled separately.
    // No unsynchronized readback or CPU fallback is permitted.
    eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_SYNC=same_context_finish");
    let gl_error=renderer.with_context(|gl| unsafe {
        eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_SYNC=gl_finish_entered");
        gl.Finish();
        eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_SYNC=gl_finish_returned");
        gl.GetError()
    }).map_err(|error|format!("client GPU composition context finish failed: {error}"))?;
    eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_SYNC=context_returned");
    if gl_error!=0 {
        return Err(format!("client GPU composition GL completion failed: 0x{gl_error:04x}"));
    }
    drop(sync);
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=fence_completed");
    Ok(())
}

/// The bounded opaque client occupies the ENTIRE 360x224 target with no
/// scaling or transform. Full-cover opaque source-over is exactly a copy.
/// Smithay 0.7 exposes GLES3 framebuffer blit, avoiding its textured
/// shader draw for XRGB/XBGR. Retain the imported texture/FBO until GL
/// completion. No CPU fallback or direct client readback is permitted.
fn compose_opaque_client_texture_to_target(
    renderer:&mut GlesRenderer,
    target:&mut smithay::backend::renderer::gles::GlesTarget<'_>,
    texture:&GlesTexture,source_format:Fourcc,
)->Result<(),String> {
    use smithay::{
        backend::renderer::{Bind,Blit,Texture,TextureFilter},
        utils::Rectangle,
    };
    if !matches!(source_format,Fourcc::Xrgb8888 | Fourcc::Xbgr8888) ||
        texture.width()!=360 || texture.height()!=224 {
        return Err("opaque GPU blit requires exact full-cover packed XRGB/XBGR".into());
    }
    // Binding creates a separate read FBO attached to the same imported
    // texture. No source pixels are modified. The destination renderbuffer
    // belongs to the compositor and remains the only readback source.
    let mut source_texture=(*texture).clone();
    let source=renderer.bind(&mut source_texture)
        .map_err(|error|format!("opaque GPU source framebuffer failed: {error}"))?;
    let region=Rectangle::from_size((360,224).into());
    eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_OPAQUE_BLIT=entered");
    renderer.blit(&source,target,region,region,TextureFilter::Nearest)
        .map_err(|error|format!("opaque GPU framebuffer blit failed: {error}"))?;
    let gl_error=renderer.with_context(|gl| unsafe {
        gl.Finish();
        gl.GetError()
    }).map_err(|error|format!("opaque GPU blit completion failed: {error}"))?;
    if gl_error!=0 {
        return Err(format!("opaque GPU blit GL completion failed: 0x{gl_error:04x}"));
    }
    drop(source);
    eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_OPAQUE_BLIT=complete");
    Ok(())
}

/// Fail closed before touching the GLES target for unsupported client formats.
fn validate_gpu_composition_format(source_format:Fourcc)->Result<(),String> {
    match source_format {
        Fourcc::Xrgb8888 | Fourcc::Xbgr8888 |
        Fourcc::Argb8888 | Fourcc::Abgr8888 => Ok(()),
        _ => Err("GPU composition requires supported packed RGB".into()),
    }
}

/// Transitional QEMU path: alpha composition occurs on an actual GLES
/// framebuffer, then the opaque completed image is downloaded for the
/// existing CPU scene/KMS worker. This is NOT zero-copy or native scanout.
/// No fallback to CPU blending on GPU failure, and no wl_buffer release.
pub fn readback_qemu_client_bgra(
    renderer:&mut GlesRenderer,texture:&GlesTexture,source_format:Fourcc,
)->Result<Vec<u8>,String> {
    use smithay::{
        backend::renderer::{gles::GlesRenderbuffer,Bind,ExportMem,Offscreen,Renderer,Texture,TextureMapping},
        utils::Rectangle,
    };
    let width=texture.width() as usize;
    let height=texture.height() as usize;
    if width!=360 || height!=224 {
        return Err("QEMU GPU client readback must match verified 360x224 scene".into());
    }
    // Reject unsupported client formats before allocating any GL resource.
    // The draw helper also validates, but that happens after binding an FBO.
    validate_gpu_composition_format(source_format)?;
    // The staging bridge never samples its output as a texture. Use a
    // renderbuffer and read the exact same bound framebuffer, avoiding a
    // second FBO attachment and its texture read/write sync bookkeeping.
    // The previous QEMU run presented frame 1 but segfaulted at frame 2;
    // keep explicit stage markers to localize any remaining driver fault.
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=cleanup_previous");
    renderer.cleanup_texture_cache()
        .map_err(|error|format!("client GPU previous resource cleanup failed: {error}"))?;
    // Keep temporary GLES resources scoped even when any stage fails. The
    // outer cleanup must run on both Ok and Err to avoid carrying stale GL
    // objects into the next imported Wayland client frame.
    let pixels=(|| -> Result<Vec<u8>,String> {
        println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=allocate");
        let mut composed:GlesRenderbuffer=renderer.create_buffer(
            Fourcc::Abgr8888,(width as i32,height as i32).into(),
        ).map_err(|error|format!("client GPU composition allocation failed: {error}"))?;
        let mut target=renderer.bind(&mut composed)
            .map_err(|error|format!("client GPU composition target failed: {error}"))?;
        println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=compose");
        if matches!(source_format,Fourcc::Xrgb8888 | Fourcc::Xbgr8888) {
            compose_opaque_client_texture_to_target(renderer,&mut target,texture,source_format)?;
        } else {
            compose_client_texture_to_target(renderer,&mut target,texture,source_format)?;
            println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_ALPHA_DRAW=complete");
        }
        println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_COMPOSITED=360x224");
        let region=Rectangle::from_size((width as i32,height as i32).into());
        println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=download");
        let mapping=renderer.copy_framebuffer(&target,region,Fourcc::Abgr8888)
            .map_err(|error|format!("QEMU composited GPU framebuffer download failed: {error}"))?;
        let flipped=mapping.flipped();
        println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=map");
        let mapped=renderer.map_texture(&mapping)
            .map_err(|error|format!("QEMU GPU client pixel map failed: {error}"))?;
        // Target is opaque; packing never applies source alpha twice.
        // Copy before dropping the PBO mapping, framebuffer and renderbuffer.
        convert_rgba_readback_to_bgra(mapped,width,height,flipped,Fourcc::Xrgb8888)
    })();
    // The closure has dropped its mapping, target and renderbuffer even
    // after an error. Always drain Smithay's pending GPU resource cleanup
    // before the next frame, and preserve BOTH errors if cleanup also fails.
    let pixels=resolve_gpu_staging_cleanup(pixels,|| {
        renderer.cleanup_texture_cache()
            .map_err(|error|format!("client GPU completed resource cleanup failed: {error}"))
    })?;
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=cleanup_completed");
    println!("MELANIA_NATIVE_CLIENT_DMABUF_GLES_STAGE=complete");
    Ok(pixels)
}

/// Preserve the original GLES failure while reporting a secondary cleanup
/// failure. This helper is independent of the driver and regression tested.
fn resolve_gpu_staging_cleanup<T,F>(
    staged:Result<T,String>,cleanup:F,
)->Result<T,String>
where F:FnOnce()->Result<(),String> {
    // Execute cleanup unconditionally, including after a failed GPU stage.
    match (staged,cleanup()) {
        (Ok(pixels),Ok(())) => Ok(pixels),
        (Err(error),Ok(())) => Err(error),
        (Ok(_),Err(error)) => Err(error),
        (Err(stage),Err(cleanup)) => Err(format!("{stage}; cleanup also failed: {cleanup}")),
    }
}

// Shared background for the actual GPU composition and the reference
// CPU source-over unit tests. The transitional KMS transport is opaque XRGB.
const QEMU_SCENE_BGRA:[u8;3]=[58,33,27];

fn over_opaque_background(premultiplied:u8,background:u8,alpha:u8)->u8 {
    let remaining=255u16-u16::from(alpha);
    let background_part=(u16::from(background)*remaining+127)/255;
    (u16::from(premultiplied)+background_part).min(255) as u8
}

fn convert_rgba_readback_to_bgra(
    rgba:&[u8],width:usize,height:usize,flipped:bool,source_format:Fourcc,
)->Result<Vec<u8>,String> {
    // XRGB/XBGR have no alpha channel: GLES may return an unspecified
    // fourth byte. Never treat it as transparency during CPU staging.
    let opaque=match source_format {
        Fourcc::Xrgb8888 | Fourcc::Xbgr8888 => true,
        Fourcc::Argb8888 | Fourcc::Abgr8888 => false,
        _ => return Err("client GPU readback requires supported packed RGB".into()),
    };
    let row=width.checked_mul(4).ok_or("client readback row overflow")?;
    let len=row.checked_mul(height).ok_or("client readback allocation overflow")?;
    if width==0 || height==0 || width>MAX_CLIENT_SURFACE_EDGE ||
       height>MAX_CLIENT_SURFACE_EDGE || len>MAX_CLIENT_BUFFER_BYTES ||
       rgba.len()!=len {
        return Err("client GPU readback dimensions or size invalid".into());
    }
    let mut pixels=vec![0;len];
    for y in 0..height {
        let source_y=if flipped {height-1-y} else {y};
        let src=&rgba[source_y*row..(source_y+1)*row];
        let dst=&mut pixels[y*row..(y+1)*row];
        for (src,dst) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            // Imported ARGB8888 client colors are premultiplied. Match
            // the opaque real QEMU scene background before XRGB scanout,
            // otherwise partial alpha becomes an incorrectly solid color.
            // Preserve the B,G,R byte order and discard alpha only AFTER
            // the per-channel source-over operation.
            if opaque {
                dst.copy_from_slice(&[src[2],src[1],src[0],0]);
                continue;
            }
            let alpha=src[3];
            dst.copy_from_slice(&[
                over_opaque_background(src[2],QEMU_SCENE_BGRA[0],alpha),
                over_opaque_background(src[1],QEMU_SCENE_BGRA[1],alpha),
                over_opaque_background(src[0],QEMU_SCENE_BGRA[2],alpha),
                0,
            ]);
        }
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::backend::allocator::{dmabuf::DmabufFlags,Modifier};

    fn buffer(width:i32,height:i32,stride:u32,offset:u32,
              format:Fourcc,planes:u32)->Dmabuf {
        let mut b=Dmabuf::builder(
            (width,height),format,Modifier::Linear,DmabufFlags::empty());
        for index in 0..planes {
            let file=std::fs::File::open("/dev/null").unwrap();
            assert!(b.add_plane(file.into(),index,offset,stride));
        }
        b.build().unwrap()
    }
    // A GLES target already contains the opaque scene background. The CPU
    // transport must only swizzle its pixels, never apply source-over again.
    // This also guards against trusting the undefined alpha byte of XRGB.
    #[test]
    fn gpu_staging_cleanup_reports_both_stage_and_cleanup_errors() {
        assert_eq!(resolve_gpu_staging_cleanup(Ok(7u8),||Ok(())),Ok(7));
        assert_eq!(
            resolve_gpu_staging_cleanup::<u8,_>(Err("GLES draw failed".into()),||Ok(())),
            Err("GLES draw failed".into())
        );
        assert_eq!(
            resolve_gpu_staging_cleanup(Ok(7u8),||Err("GPU cleanup failed".into())),
            Err("GPU cleanup failed".into())
        );
        let result=resolve_gpu_staging_cleanup::<u8,_>(
            Err("GLES draw failed".into()),||Err("GPU cleanup failed".into()));
        let error=result.unwrap_err();
        assert!(error.contains("GLES draw failed"));
        assert!(error.contains("GPU cleanup failed"));
    }

    #[test]
    fn gpu_staging_cleanup_runs_exactly_once_after_success() {
        let mut calls=0usize;
        let result=resolve_gpu_staging_cleanup(Ok(42u8),|| {
            calls+=1;
            Ok(())
        });
        assert_eq!(result,Ok(42));
        assert_eq!(calls,1,"successful staging must drain exactly once");
    }

    #[test]
    fn gpu_staging_cleanup_failure_after_failed_stage_is_not_silenced() {
        let mut calls=0usize;
        let result=resolve_gpu_staging_cleanup::<u8,_>(
            Err("frame finish failed".into()),|| {
                calls+=1;
                Err("cache cleanup failed".into())
            });
        assert_eq!(calls,1,"failure path must attempt cleanup exactly once");
        let error=result.unwrap_err();
        assert!(error.contains("frame finish failed"));
        assert!(error.contains("cache cleanup failed"));
    }

    #[test]
    fn gpu_staging_cleanup_runs_even_after_failed_stage() {
        let mut calls=0usize;
        let result=resolve_gpu_staging_cleanup::<u8,_>(
            Err("draw failed".into()),|| { calls+=1; Ok(()) });
        assert_eq!(result,Err("draw failed".into()));
        assert_eq!(calls,1,"cleanup must run exactly once on failure");
    }

    #[test]
    fn gpu_composition_preflight_rejects_unsupported_format() {
        for format in [
            Fourcc::Xrgb8888,Fourcc::Xbgr8888,
            Fourcc::Argb8888,Fourcc::Abgr8888,
        ] {
            assert_eq!(validate_gpu_composition_format(format),Ok(()));
        }
        assert!(validate_gpu_composition_format(Fourcc::Rgb565).is_err());
    }

    #[test]
    fn gpu_readback_rejects_truncated_and_oversized_pixel_mappings() {
        // A GLES mapping is untrusted until its byte extent matches the
        // advertised rectangle. Never index a short map or silently accept
        // trailing bytes, even when the format itself is supported.
        let width=2usize;
        let height=2usize;
        let exact=[0u8;16];
        assert_eq!(
            convert_rgba_readback_to_bgra(&exact,width,height,false,Fourcc::Xrgb8888)
                .unwrap().len(),16
        );
        for bytes in [&exact[..15],&exact[..0]] {
            assert_eq!(
                convert_rgba_readback_to_bgra(bytes,width,height,false,Fourcc::Xrgb8888),
                Err("client GPU readback dimensions or size invalid".into())
            );
        }
        let oversized=[0u8;17];
        assert_eq!(
            convert_rgba_readback_to_bgra(&oversized,width,height,true,Fourcc::Argb8888),
            Err("client GPU readback dimensions or size invalid".into())
        );
        assert_eq!(
            convert_rgba_readback_to_bgra(&exact,0,height,false,Fourcc::Xrgb8888),
            Err("client GPU readback dimensions or size invalid".into())
        );
        assert_eq!(
            convert_rgba_readback_to_bgra(&exact,width,height,false,Fourcc::Rgb565),
            Err("client GPU readback requires supported packed RGB".into())
        );
    }

    #[test]
    fn composited_opaque_readback_never_blends_background_twice() {
        let rgba=[100, 70, 40, 0, 12, 34, 56, 128];
        let pixels=convert_rgba_readback_to_bgra(
            &rgba,2,1,false,Fourcc::Xrgb8888).unwrap();
        assert_eq!(pixels,vec![40,70,100,0,56,34,12,0]);
        let flipped=convert_rgba_readback_to_bgra(
            &rgba,1,2,true,Fourcc::Xrgb8888).unwrap();
        assert_eq!(flipped,vec![56,34,12,0,40,70,100,0]);
    }

    #[test]
    fn advertised_linear_modifiers_are_deterministic_and_not_dropped() {
        use smithay::backend::allocator::Modifier;
        let linear=|code|Format{code,modifier:Modifier::Linear};
        let formats=[
            linear(Fourcc::Xbgr8888),
            linear(Fourcc::Rgb565), // must never be promised to clients
            linear(Fourcc::Xrgb8888),
            linear(Fourcc::Argb8888),
            linear(Fourcc::Abgr8888),
            linear(Fourcc::Argb8888), // a duplicate EGL entry
        ];
        let first=ordered_advertised_formats(formats);
        let reversed=ordered_advertised_formats(formats.into_iter().rev());
        assert_eq!(first,reversed);
        assert_eq!(first,vec![
            linear(Fourcc::Argb8888),
            linear(Fourcc::Xrgb8888),
            linear(Fourcc::Abgr8888),
            linear(Fourcc::Xbgr8888),
        ]);
        assert!(first.len()<=MAX_ADVERTISED_CLIENT_FORMATS);
    }

    #[test]
    fn crowded_egl_modifiers_preserve_each_supported_rgb_format() {
        use smithay::backend::allocator::Modifier;
        // 96 actual-looking distinct vendor modifier IDs for ARGB alone
        // must not evict XRGB, ABGR and XBGR from a 64-entry registry.
        let mut formats:Vec<Format>=(1u64..=96).map(|id|Format{
            code:Fourcc::Argb8888,modifier:Modifier::from(id),
        }).collect();
        for (index,code) in [Fourcc::Xrgb8888,Fourcc::Abgr8888,
                             Fourcc::Xbgr8888].into_iter().enumerate() {
            formats.push(Format{code,modifier:Modifier::from(1000u64+index as u64)});
        }
        let selected=ordered_advertised_formats(formats.clone());
        assert_eq!(selected.len(),MAX_ADVERTISED_CLIENT_FORMATS);
        for code in [Fourcc::Argb8888,Fourcc::Xrgb8888,
                     Fourcc::Abgr8888,Fourcc::Xbgr8888] {
            assert!(selected.iter().any(|format|format.code==code),
                "supported EGL RGB format starved by vendor modifiers: {code:?}");
        }
        assert!(selected.iter().all(|format|formats.contains(format)));
        formats.reverse();
        assert_eq!(selected,ordered_advertised_formats(formats));
    }

    #[test]
    fn real_import_admission_matches_bounded_wayland_modifier_registry() {
        use smithay::backend::allocator::Modifier;
        // The real EGL driver may support 96 ARGB vendor modifiers, but
        // the Wayland registry promises at most 64. A hidden 96th entry
        // must not pass import admission merely because EGL supports it.
        let driver:Vec<Format>=(1u64..=96).map(|id|Format{
            code:Fourcc::Argb8888,modifier:Modifier::from(id),
        }).collect();
        let registry=ordered_advertised_formats(driver.clone());
        assert_eq!(registry.len(),MAX_ADVERTISED_CLIENT_FORMATS);
        for entry in &registry {
            assert!(admitted_client_format(&registry,*entry));
            assert!(driver.contains(entry));
        }
        let excluded=driver.iter().copied()
            .find(|entry|!registry.contains(entry)).unwrap();
        assert!(!admitted_client_format(&registry,excluded));
        assert!(!admitted_client_format(&registry,Format{
            code:Fourcc::Rgb565,modifier:Modifier::Linear,
        }));
        assert!(!admitted_client_format(&[],driver[0]));
    }

    #[test]
    fn advertised_modifier_priority_never_fabricates_gpu_support() {
        use smithay::backend::allocator::Modifier;
        let linear=Format{code:Fourcc::Argb8888,modifier:Modifier::Linear};
        // No new formats may be inserted into an empty/unrelated driver set.
        assert!(ordered_advertised_formats(Vec::<Format>::new()).is_empty());
        assert!(ordered_advertised_formats(vec![
            Format{code:Fourcc::Rgb565,modifier:Modifier::Linear}
        ]).is_empty());
        assert_eq!(ordered_advertised_formats(vec![linear]),vec![linear]);
    }

    fn memfd_geometry(
        len:u64,offset:u32,stride:u32,width:i32,height:i32,modifier:Modifier,
    )->Dmabuf {
        use std::os::fd::FromRawFd;
        let name=std::ffi::CString::new("melania-linear-plane-fixture").unwrap();
        let raw=unsafe {libc::memfd_create(name.as_ptr(),libc::MFD_CLOEXEC)};
        assert!(raw>=0,"test memfd_create failed");
        let file=unsafe {std::fs::File::from_raw_fd(raw)};
        file.set_len(len).unwrap();
        let mut buffer=Dmabuf::builder(
            (width,height),Fourcc::Argb8888,modifier,DmabufFlags::empty(),
        );
        assert!(buffer.add_plane(file.into(),0,offset,stride));
        buffer.build().unwrap()
    }
    fn linear_memfd_geometry(len:u64,offset:u32,stride:u32,width:i32,height:i32)->Dmabuf {
        memfd_geometry(len,offset,stride,width,height,Modifier::Linear)
    }
    fn linear_memfd(len:u64,offset:u32,stride:u32)->Dmabuf {
        linear_memfd_geometry(len,offset,stride,360,224)
    }

    // Validate the entire protocol bitfield for callers that still have it.
    // Smithay 0.7.0's Dmabuf handle has no flags() accessor, so this is
    // NOT yet wired into the imported client buffer path for field flags.
    fn validate_client_protocol_flags(flags:smithay::backend::allocator::dmabuf::DmabufFlags)
        ->Result<(),String> {
        if flags.is_empty() {Ok(())}
        else {Err("client DMA-BUF requires progressive non-inverted flags".into())}
    }

    #[test]
    fn client_dmabuf_rejects_unimplemented_orientation_and_field_flags() {
        // The bridge does not implement Y_INVERT or interlaced fields.
        // Real kernel-backed descriptors are used, not metadata-only mocks.
        use std::os::fd::FromRawFd;
        for flags in [
            DmabufFlags::Y_INVERT,
            DmabufFlags::INTERLACED,
            DmabufFlags::BOTTOM_FIRST,
        ] {
            let name=std::ffi::CString::new("melania-dmabuf-flags").unwrap();
            let raw=unsafe {libc::memfd_create(name.as_ptr(),libc::MFD_CLOEXEC)};
            assert!(raw>=0);
            let file=unsafe {std::fs::File::from_raw_fd(raw)};
            file.set_len((360*224*4) as u64).unwrap();
            let mut builder=Dmabuf::builder(
                (360,224),Fourcc::Argb8888,Modifier::Linear,flags);
            assert!(builder.add_plane(file.into(),0,0,360*4));
            let buffer=builder.build().unwrap();
            // All three flags are rejected by the protocol admission
            // predicate. Only Y_INVERT can currently be read back from a
            // Smithay 0.7.0 Dmabuf instance; the remaining two flags must
            // be intercepted before construction, and are NOT yet safe.
            assert_eq!(validate_client_protocol_flags(flags),
                Err("client DMA-BUF requires progressive non-inverted flags".into()));
            if flags==DmabufFlags::Y_INVERT {
                assert_eq!(validate_client_dmabuf(&buffer),
                    Err("client DMA-BUF requires progressive non-inverted flags".into()));
            }
        }
        let normal=linear_memfd((360*224*4) as u64,0,360*4);
        assert_eq!(validate_client_dmabuf(&normal),Ok(()));
        assert_eq!(validate_client_plane_backing(&normal),Ok(()));
    }

    #[test]
    fn opaque_modifier_stride_is_not_assumed_to_cover_linear_pixel_row() {
        // The driver owns the byte layout for non-LINEAR modifiers. An
        // opaque modifier may legitimately report a stride smaller than
        // width * 4; the separate FD and offset checks remain mandatory.
        let opaque=memfd_geometry(4096,0,64,360,224,Modifier::Invalid);
        let linear=memfd_geometry(4096,0,64,360,224,Modifier::Linear);
        assert_eq!(validate_client_dmabuf(&opaque),Ok(()));
        assert_eq!(validate_client_plane_backing(&opaque),Ok(()));
        assert_eq!(validate_client_dmabuf(&linear),
            Err("client DMA-BUF stride outside bounded packed-RGB layout".into()));
    }

    #[test]
    fn linear_packed_rgb_rejects_misaligned_stride_or_first_pixel() {
        // Real memfds with enough bytes for their advertised plane: the
        // failure is solely the 32-bit texel alignment, not FD truncation.
        let aligned=linear_memfd(360*224*4+4096,4096,360*4);
        let bad_offset=linear_memfd(360*224*4+4096,1,360*4);
        let bad_stride=linear_memfd(360*224*4+4096,0,360*4+1);
        assert_eq!(validate_client_dmabuf(&aligned),Ok(()));
        for b in [&bad_offset,&bad_stride] {
            assert_eq!(validate_client_dmabuf(b),
                Err("client LINEAR packed-RGB stride/offset must be 4-byte aligned".into()));
        }
    }

    #[test]
    fn linear_dma_buf_fd_must_back_the_actual_last_row() {
        let stride=1536u32;
        let offset=4096u32;
        let needed=usize::try_from(offset).unwrap()
            + 223*usize::try_from(stride).unwrap() + 360*4;
        let exact=linear_memfd(needed as u64,offset,stride);
        assert!(validate_client_dmabuf(&exact).is_ok());
        assert_eq!(validate_client_plane_backing(&exact),Ok(()));
        let short=linear_memfd(needed as u64-1,offset,stride);
        assert!(validate_client_dmabuf(&short).is_ok());
        assert_eq!(validate_client_plane_backing(&short),
                   Err("LINEAR DMA-BUF FD shorter than advertised plane extent".into()));
        let zero=linear_memfd(0,offset,stride);
        assert!(validate_client_plane_backing(&zero).is_err());
    }

    #[test]
    fn linear_plane_budget_counts_real_stride_padding_not_only_visible_pixels() {
        // Both buffers advertise the same small visible 360x1024 content.
        // Their real, kernel-backed memfd extents differ only in stride.
        // The generous padding in the second buffer would bypass a quota
        // computed from width * height * 4 alone.
        let height=1024i32;
        let valid_stride=16384u32;
        let valid_extent=1023u64*u64::from(valid_stride)+360*4;
        let valid=linear_memfd_geometry(valid_extent,0,valid_stride,360,height);
        assert!(valid_extent<=MAX_CLIENT_BUFFER_BYTES as u64);
        assert_eq!(validate_client_dmabuf(&valid),Ok(()));
        assert_eq!(validate_client_plane_backing(&valid),Ok(()));

        let excessive_stride=32768u32;
        let excessive_extent=1023u64*u64::from(excessive_stride)+360*4;
        let excessive=linear_memfd_geometry(excessive_extent,0,excessive_stride,360,height);
        assert!(excessive_extent>MAX_CLIENT_BUFFER_BYTES as u64);
        assert!(excessive_extent<64*1024*1024);
        assert_eq!(
            validate_client_dmabuf(&excessive),
            Err("client LINEAR DMA-BUF plane exceeds 16 MiB stride/offset budget".into())
        );
        // The FD genuinely backs the advertised extent: both the logical
        // stride/offset budget and the whole-FD residency check reject it.
        assert_eq!(validate_client_plane_backing(&excessive),
                   Err("DMA-BUF FD exceeds 16 MiB allocation budget".into()));
    }

    #[test]
    fn linear_fd_allocation_budget_cannot_hide_behind_tiny_visible_image() {
        // Real kernel memfds: identical client-visible 360x224 geometry and
        // 1440-byte row stride, but radically different backing lengths.
        // All metadata checks pass; the oversized BO must fail *before* EGL.
        let minimum=(360*224*4) as u64;
        let exact=linear_memfd(minimum,0,360*4);
        let at_limit=linear_memfd(MAX_CLIENT_BUFFER_BYTES as u64,0,360*4);
        let over_limit=linear_memfd(MAX_CLIENT_BUFFER_BYTES as u64+1,0,360*4);
        let huge=linear_memfd(128*1024*1024,0,360*4);
        for b in [&exact,&at_limit,&over_limit,&huge] {
            assert_eq!(validate_client_dmabuf(b),Ok(()));
        }
        assert_eq!(validate_client_plane_backing(&exact),Ok(()));
        assert_eq!(validate_client_plane_backing(&at_limit),Ok(()));
        for b in [&over_limit,&huge] {
            assert_eq!(validate_client_plane_backing(b),
                       Err("DMA-BUF FD exceeds 16 MiB allocation budget".into()));
        }
    }

    #[test]
    fn opaque_modifier_plane_offset_must_point_inside_real_allocation() {
        // The modifier is deliberately opaque: no fake row-size rule.
        // The actual FD and byte offset, however, must be consistent.
        let valid=memfd_geometry(4096,4095,1440,360,224,Modifier::Invalid);
        let at_eof=memfd_geometry(4096,4096,1440,360,224,Modifier::Invalid);
        let past_eof=memfd_geometry(4096,8192,1440,360,224,Modifier::Invalid);
        for b in [&valid,&at_eof,&past_eof] {
            assert_eq!(validate_client_dmabuf(b),Ok(()));
        }
        assert_eq!(validate_client_plane_backing(&valid),Ok(()));
        for b in [&at_eof,&past_eof] {
            assert_eq!(validate_client_plane_backing(b),
                Err("DMA-BUF plane offset outside kernel allocation".into()));
        }
    }

    #[test]
    fn opaque_modifier_does_not_invent_linear_last_row_extent() {
        // 360x1024 is within the visible 16 MiB budget. An opaque
        // modifier's 32768 stride is within the metadata ceiling but is not necessarily a byte pitch.
        // The kernel allocation, not a fabricated LINEAR extent, bounds
        // the resource. A LINEAR buffer with the same metadata is rejected.
        let opaque=memfd_geometry(4096,0,32768,360,1024,Modifier::Invalid);
        assert_eq!(validate_client_dmabuf(&opaque),Ok(()));
        assert_eq!(validate_client_plane_backing(&opaque),Ok(()));
        let linear=memfd_geometry(4096,0,32768,360,1024,Modifier::Linear);
        assert_eq!(validate_client_dmabuf(&linear),
            Err("client LINEAR DMA-BUF plane exceeds 16 MiB stride/offset budget".into()));
    }

    #[test]
    fn non_linear_modifier_still_has_real_kernel_allocation_budget() {
        // An opaque layout needs no invented LINEAR last-row extent,
        // but must not pin an oversized BO through an arbitrary modifier.
        let zero=memfd_geometry(0,0,1440,360,224,Modifier::Invalid);
        let small=memfd_geometry(4096,0,1440,360,224,Modifier::Invalid);
        let oversized=memfd_geometry(
            MAX_CLIENT_BUFFER_BYTES as u64+1,0,1440,360,224,Modifier::Invalid);
        assert_eq!(validate_client_dmabuf(&zero),Ok(()));
        assert_eq!(validate_client_plane_backing(&zero),
                   Err("DMA-BUF FD has zero-length kernel backing".into()));
        assert_eq!(validate_client_dmabuf(&small),Ok(()));
        assert_eq!(validate_client_plane_backing(&small),Ok(()));
        assert_eq!(validate_client_dmabuf(&oversized),Ok(()));
        assert_eq!(validate_client_plane_backing(&oversized),
                   Err("DMA-BUF FD exceeds 16 MiB allocation budget".into()));
    }

    #[test]
    fn non_linear_backing_does_not_invent_linear_row_extent() {
        // 2048x2048 has exactly 16 MiB of visible pixels, but an opaque
        // modifier's stride is NOT a physical LINEAR pitch. Requiring the
        // fabricated 64 MiB last-row span would reject this allocation.
        let tiled=memfd_geometry(4096,0,32768,2048,2048,Modifier::Invalid);
        assert_eq!(validate_client_dmabuf(&tiled),Ok(()));
        assert_eq!(validate_client_plane_backing(&tiled),Ok(()));
        // The same metadata with a LINEAR modifier must fail closed.
        let linear=memfd_geometry(4096,0,32768,2048,2048,Modifier::Linear);
        assert!(validate_client_dmabuf(&linear).is_err());
        assert!(validate_client_plane_backing(&linear).is_err());
    }

    #[test]
    fn linear_dma_buf_unseekable_or_truncated_import_is_fail_closed() {
        // A typed Dmabuf carrying a readable but unbacked /dev/null FD
        // can have superficially valid dimensions. It cannot reach EGL.
        let empty=buffer(360,224,360*4,0,Fourcc::Xrgb8888,1);
        assert!(validate_client_dmabuf(&empty).is_ok());
        assert!(validate_client_plane_backing(&empty).is_err());
        let valid=linear_memfd((360*224*4) as u64,0,360*4);
        assert_eq!(validate_client_plane_backing(&valid),Ok(()));
    }

    #[test]
    fn accepts_one_bounded_packed_rgb_plane() {
        let b=buffer(360,224,360*4,0,Fourcc::Xrgb8888,1);
        assert!(validate_client_dmabuf(&b).is_ok());
    }
    #[test]
    fn rejects_bad_geometry_large_stride_and_backing_offsets() {
        for b in [
            buffer(0,224,1440,0,Fourcc::Xrgb8888,1),
            buffer(2049,1,8196,0,Fourcc::Xrgb8888,1),
            buffer(2048,2048,4096,0,Fourcc::Xrgb8888,1),
            buffer(360,224,10,0,Fourcc::Xrgb8888,1),
            buffer(360,224,1440,65*1024*1024,Fourcc::Xrgb8888,1),
        ] {
            assert!(validate_client_dmabuf(&b).is_err());
        }
    }
    #[test]
    fn rejects_unhandled_multiplane_and_yuv_layouts() {
        let two=buffer(360,224,1440,0,Fourcc::Argb8888,2);
        let rgb565=buffer(360,224,720,0,Fourcc::Rgb565,1);
        assert!(validate_client_dmabuf(&two).is_err());
        assert!(validate_client_dmabuf(&rgb565).is_err());
    }
    #[test]
    fn readback_swizzles_rgba_into_opaque_bgra_and_flips_bottom_up() {
        // Two rows: top RED/GREEN, bottom BLUE/WHITE.
        let data=[
            0,0,255,255, 255,255,255,255,
            255,0,0,255, 0,255,0,255,
        ];
        let pixels=convert_rgba_readback_to_bgra(&data,2,2,true,Fourcc::Argb8888).unwrap();
        assert_eq!(&pixels[..8],[0,0,255,0,0,255,0,0]);
        assert_eq!(&pixels[8..],[255,0,0,0,255,255,255,0]);
    }
    #[test]
    fn imported_argb_premultiplied_alpha_blends_over_real_kms_background() {
        // First texel: premultiplied ARGB at 50% alpha. The second is
        // fully transparent, third opaque; no alpha escapes XRGB scanout.
        let rgba=[
            42,23,93,128,
            0,0,0,0,
            84,46,186,255,
        ];
        let pixels=convert_rgba_readback_to_bgra(&rgba,3,1,false,Fourcc::Argb8888).unwrap();
        assert_eq!(&pixels[0..4],&[122,39,55,0]);
        assert_eq!(&pixels[4..8],&[58,33,27,0]);
        assert_eq!(&pixels[8..12],&[186,46,84,0]);
        // A non-premultiplied, overly bright channel cannot wrap.
        assert_eq!(over_opaque_background(250,58,128),255);
    }
    #[test]
    fn readback_rejects_wrong_stride_length_and_zero_dimensions() {
        assert!(convert_rgba_readback_to_bgra(&[0;4],2,1,false,Fourcc::Argb8888).is_err());
        assert!(convert_rgba_readback_to_bgra(&[],0,2,false,Fourcc::Argb8888).is_err());
        assert!(convert_rgba_readback_to_bgra(&[0;4],1,1,false,Fourcc::Argb8888).is_ok());
    }
    #[test]
    fn opaque_xrgb_xbgr_ignore_undefined_readback_alpha() {
        // EGL can return arbitrary alpha bytes for formats with no alpha
        // channel. Those pixels must remain fully opaque in the KMS image.
        let rgba=[84,46,186,0, 10,20,30,128];
        for format in [Fourcc::Xrgb8888,Fourcc::Xbgr8888] {
            let pixels=convert_rgba_readback_to_bgra(
                &rgba,2,1,false,format).unwrap();
            assert_eq!(pixels,[186,46,84,0,30,20,10,0]);
        }
        // ARGB/ABGR input must be genuinely premultiplied: alpha=0
        // requires zero color channels. Unlike XRGB, it blends entirely
        // into the opaque scene background; partial alpha still blends.
        let premultiplied=[0,0,0,0, 10,20,30,128];
        for format in [Fourcc::Argb8888,Fourcc::Abgr8888] {
            let pixels=convert_rgba_readback_to_bgra(
                &premultiplied,2,1,false,format).unwrap();
            assert_eq!(pixels,[58,33,27,0,59,36,23,0]);
        }
        assert!(convert_rgba_readback_to_bgra(
            &rgba[..4],1,1,false,Fourcc::Rgb565).is_err());
    }

    #[test]
    fn kernel_poll_implicit_writer_fence_does_not_block_wayland() {
        use std::{io::{Read,Write},os::{fd::AsRawFd,unix::net::UnixStream}};
        let (mut reader,mut producer)=UnixStream::pair().unwrap();
        // This is a REAL kernel poll readiness test using a local socket as
        // the controllable FD, not proof of a GPU fence or scanout.
        assert!(poll_implicit_writer_ready(reader.as_raw_fd()).unwrap_err()
            .contains("pending"));
        producer.write_all(b"ready").unwrap();
        assert!(poll_implicit_writer_ready(reader.as_raw_fd()).is_ok());
        let mut received=[0u8;5];
        reader.read_exact(&mut received).unwrap();
        assert_eq!(&received,b"ready");
        assert!(poll_implicit_writer_ready(reader.as_raw_fd()).is_err());
        drop(producer);
        assert!(poll_implicit_writer_ready(reader.as_raw_fd()).is_err());
        assert!(poll_implicit_writer_ready(-1).is_err());
    }

    #[test]
    fn client_sampling_rechecks_kernel_readiness_after_import_admission() {
        use std::{io::{Read,Write},os::{fd::OwnedFd,unix::net::UnixStream}};
        let (mut consumer,mut producer)=UnixStream::pair().unwrap();
        let mut builder=Dmabuf::builder(
            (360,224),Fourcc::Argb8888,Modifier::Linear,DmabufFlags::empty());
        let fd:OwnedFd=consumer.try_clone().unwrap().into();
        assert!(builder.add_plane(fd,0,0,1440));
        let buffer=builder.build().unwrap();
        // A real controllable kernel FD, not a GPU or sync_file fixture.
        // Readiness at import must not be reused as readiness at sampling.
        producer.write_all(b"1").unwrap();
        ensure_implicit_client_writer_ready(&buffer).unwrap();
        let mut byte=[0u8;1];
        consumer.read_exact(&mut byte).unwrap();
        assert!(client_sampling_format(&buffer).unwrap_err().contains("pending"));
        producer.write_all(b"2").unwrap();
        assert_eq!(client_sampling_format(&buffer).unwrap(),Fourcc::Argb8888);
        consumer.read_exact(&mut byte).unwrap();
        assert_eq!(byte,*b"2");
        drop(producer);
        assert!(client_sampling_format(&buffer).is_err());
    }

    #[test]
    fn kernel_poll_accepts_readable_fd_without_fabricating_completion() {
        use std::os::fd::AsRawFd;
        // /dev/zero is intentionally NOT a DMA-BUF and only checks that
        // the wrapper uses POLLIN correctly; live QEMU verifies GBM FDs.
        let readable=std::fs::File::open("/dev/zero").unwrap();
        assert!(poll_implicit_writer_ready(readable.as_raw_fd()).is_ok());
    }

    #[test]
    fn second_real_client_gpu_frame_needs_explicit_mode_and_first_kms_ack() {
        assert!(qemu_gpu_frame_allowed(0,false));
        assert!(!qemu_gpu_frame_allowed(1,false));
        assert!(!qemu_gpu_frame_allowed(2,false));
        assert!(qemu_gpu_frame_allowed(0,true));
        assert!(qemu_gpu_frame_allowed(1,true));
        assert!(!qemu_gpu_frame_allowed(2,true));
        assert!(!qemu_gpu_frame_allowed(u64::MAX,true));
        assert!(qemu_gpu_frame_required(1,false));
        assert!(!qemu_gpu_frame_required(2,false));
        assert!(qemu_gpu_frame_required(1,true));
        assert!(qemu_gpu_frame_required(2,true));
        assert!(!qemu_gpu_frame_required(3,true));
        assert!(!qemu_gpu_frame_required(0,true));
    }
    #[test]
    fn imported_textures_remain_bounded_even_with_multiple_clients() {
        assert_eq!(MAX_CLIENT_IMPORTS,4);
        assert!(MAX_CLIENT_IMPORTS*MAX_CLIENT_BUFFER_BYTES<=64*1024*1024);
    }
}
