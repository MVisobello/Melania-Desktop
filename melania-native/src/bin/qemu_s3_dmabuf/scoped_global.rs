//! Fixture-only exact Wayland-peer filter for the optional S3 DMA-BUF lane.
//! A matching peer is only provenance, never PAM, KMS, or epoch authority.
use smithay::{
    backend::allocator::{dmabuf::Dmabuf, Buffer, Format, Fourcc, Modifier},
    reexports::wayland_server::{backend::ClientId, protocol::wl_surface::WlSurface, Client, Resource},
};

#[derive(Debug, Clone)]
pub(crate) struct RetainedPeer {
    id: ClientId,
    surface: WlSurface,
}

impl RetainedPeer {
    pub(crate) fn pin(surface: &WlSurface) -> Option<Self> {
        Some(Self {id: surface.client()?.id(), surface: surface.clone()})
    }

    pub(crate) fn filter(&self) -> impl Fn(&Client) -> bool + Send + Sync + 'static {
        // Only retain the backend identity, not a wl_surface proxy, in the
        // bind filter. Monotonic sleep scope, graphics and PAM are checked
        // separately by the synchronous import handler at use time.
        filter_client(self.id.clone())
    }

    pub(crate) fn accepts_import(&self, client: &Client) -> bool {
        self.surface.is_alive() && client.id() == self.id && self.surface.client().is_some_and(|owner| owner.id() == self.id)
    }

    pub(crate) fn accepts_commit(&self, client: &Client, surface: &WlSurface) -> bool {
        self.accepts_import(client) && surface == &self.surface
    }
}

pub(crate) fn filter_client(id: ClientId) -> impl Fn(&Client) -> bool + Send + Sync + 'static {
    move |client| client.id() == id
}

pub(crate) fn fixture_formats() -> [Format; 1] {
    [Format {code: Fourcc::Xrgb8888, modifier: Modifier::Linear}]
}

pub(crate) fn fixture_layout(image: &Dmabuf) -> bool {
    let size = image.size();
    size.w == 360 && size.h == 224
        && image.format() == fixture_formats()[0]
        && image.num_planes() == 1
        && !image.y_inverted()
        && image.offsets().next() == Some(0)
        && image.strides().next().is_some_and(|s| (360 * 4..=8192).contains(&s))
}
