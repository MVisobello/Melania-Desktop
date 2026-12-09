//! Test-client transport for the isolated protected S3 DMA-BUF lane.
//! This is an include module, not a separately connected client binary.
//! The caller owns the original connection, wl_surface and serial witness.
use std::{
    error::Error,
    fs::OpenOptions,
    os::{fd::AsRawFd, unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt}},
    path::Path,
};
use smithay::{
    backend::{
        allocator::{
            dmabuf::{Dmabuf, DmabufAllocator},
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Allocator, Fourcc, Modifier,
        },
        egl::{EGLContext, EGLDisplay},
        renderer::{gles::GlesRenderer, Bind, Color32F, Frame, Renderer},
    },
    utils::{DeviceFd, Rectangle, Transform},
};
use wayland_client::{protocol::wl_buffer, Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const WIDTH: i32 = 360;
const HEIGHT: i32 = 224;
const NODE: &str = "/dev/dri/card0";

#[link(name = "drm")]
unsafe extern "C" {
    fn drmIsMaster(fd: libc::c_int) -> libc::c_int;
}

/// Local ownership of the freshly allocated image through release. Drop
/// this after the original Wayland client observes the callback/release.
pub(crate) struct FixtureImage {
    buffer: Dmabuf,
}

impl FixtureImage {
    pub(crate) fn for_authenticated_right_redraw() -> Result<Self> {
        Self::paint([211, 93, 167])
    }

    pub(crate) fn for_pre_sleep_presentation() -> Result<Self> {
        Self::paint([222, 143, 45])
    }

    /// Build a different buffer to back the pre-suspend stale params.
    /// This does not submit a frame or register it on a later epoch.
    pub(crate) fn for_pre_sleep_stale_params() -> Result<Self> {
        Self::paint([64, 102, 111])
    }

    fn paint([r, g, b]: [u8; 3]) -> Result<Self> {
        if std::env::var("MELANIA_QEMU_S3_DMABUF_CLIENT").as_deref() != Ok("YES_DISPOSABLE_QEMU")
            || !["/sys/class/dmi/id/sys_vendor", "/sys/class/dmi/id/product_name"]
                .iter()
                .filter_map(|path| std::fs::read_to_string(path).ok())
                .any(|value| ["QEMU", "Bochs", "KVM"].iter().any(|name| value.contains(name)))
        {
            return Err("S3 DMA-BUF fixture client requires explicit disposable QEMU".into());
        }
        let card = OpenOptions::new().read(true).write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(NODE)?;
        let metadata = card.metadata()?;
        let path = Path::new(NODE).symlink_metadata()?;
        if !metadata.file_type().is_char_device()
            || !path.file_type().is_char_device()
            || (metadata.rdev(), metadata.ino(), metadata.dev()) != (path.rdev(), path.ino(), path.dev())
        {
            return Err("S3 DMA-BUF fixture client opened an unexpected DRM device".into());
        }
        // SAFETY: this is a live owned device FD. No modeset is performed,
        // and unlike DrmDeviceFd this wrapper never attempts SET_MASTER.
        if unsafe { drmIsMaster(card.as_raw_fd()) } != 0 {
            return Err("S3 DMA-BUF fixture client did not open a non-master device file".into());
        }
        let gbm = GbmDevice::new(DeviceFd::from(std::os::fd::OwnedFd::from(card)))?;
        let mut allocator = DmabufAllocator(GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING));
        let display = unsafe { EGLDisplay::new(gbm) }?;
        let mut renderer = unsafe { GlesRenderer::new(EGLContext::new(&display)?) }?;
        let mut image = allocator.create_buffer(WIDTH as u32, HEIGHT as u32, Fourcc::Xrgb8888, &[Modifier::Linear])?;
        {
            let size = (WIDTH, HEIGHT).into();
            let mut target = renderer.bind(&mut image)?;
            let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
            frame.clear(Color32F::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0),
                &[Rectangle::from_size(size)])?;
            frame.finish()?.wait()?;
        }
        Ok(Self {buffer: image})
    }

    /// Async create is intentional: stale params must return a nonfatal
    /// failed event on the same connection, not a create_immed protocol tear
    /// down. The caller adopts only a positive created event on a fresh
    /// params/global and keeps this image until the original surface's
    /// release/callback. Dispatch created-child opcode 0 as wl_buffer.
    pub(crate) fn stage_params<State>(
        &self, global: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, queue: &QueueHandle<State>,
    ) -> Result<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1>
    where State: Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()> + 'static
    {
        let modifier: u64 = Modifier::Linear.into();
        let mut planes = self.buffer.handles().zip(self.buffer.offsets()).zip(self.buffer.strides());
        let ((fd, offset), stride) = planes.next().ok_or("S3 fixture DMA-BUF has no plane")?;
        if planes.next().is_some() || stride < (WIDTH as u32) * 4 {
            return Err("S3 fixture DMA-BUF has unexpected plane layout".into());
        }
        let params = global.create_params(queue, ());
        params.add(fd, 0, offset, stride, (modifier >> 32) as u32, modifier as u32);
        Ok(params)
    }

    pub(crate) fn create(params: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1) {
        params.create(WIDTH, HEIGHT, Fourcc::Xrgb8888 as u32,
            zwp_linux_buffer_params_v1::Flags::empty());
    }
}

// Type alias for the original fixture's Dispatch implementation. A
// protocol "created" event here is still not a display presentation.
pub(crate) type CreatedBuffer = wl_buffer::WlBuffer;
