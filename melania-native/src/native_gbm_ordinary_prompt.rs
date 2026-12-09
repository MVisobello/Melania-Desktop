//! Offscreen-only seam for the disposable two-head prompt optics probe.
//! It owns local dumb XRGB buffers, not client memory or DMA-BUFs. It never
//! submits a flip/modeset, publishes a protocol event or grants ordinary input.
//! The calling black loop must retain original black BOs and obtain a fresh
//! host receipt for both heads before calling. No production caller exists.
//! The existing emergency commit_pair(None) is blocking readback, not a
//! fresh per-head BlackReceipt; future code must not present it as such.
use super::{verify_pair, OrdinaryDualHead, Timing, Topology};
use crate::{native_drm_master::verify_drm_master, session_lock::BlackoutCoverage};
use drm::{
    buffer::{Buffer, DrmFourcc},
    control::{crtc, dumbbuffer::DumbBuffer, framebuffer, Device as ControlDevice},
};
use smithay::backend::drm::DrmDeviceFd;
use std::{
    error::Error,
    os::fd::AsFd,
    time::{Duration, Instant},
};

const MAX_MAP: usize = 16 * 1024 * 1024;
const BOUND: Duration = Duration::from_secs(2);
const BLACK: [u8; 4] = [0, 0, 0, 0];
const NEUTRAL: [u8; 4] = [96, 96, 96, 0];

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Pattern {
    width: usize,
    height: usize,
    pitch: usize,
    visible: usize,
    len: usize,
    black_only: bool,
    bulk_neutral: bool,
}
impl Pattern {
    fn new((width, height): (u16, u16), pitch: u32, len: usize) -> Result<Self> {
        let (width, height, pitch) = (usize::from(width), usize::from(height), pitch as usize);
        let visible = width.checked_mul(4).ok_or("prompt row overflow")?;
        let span = height.checked_mul(pitch).ok_or("prompt mapping overflow")?;
        if width == 0 || height == 0 || pitch < visible || span > len || len > MAX_MAP {
            return Err("invalid or unbounded prompt mapping".into());
        }
        Ok(Self {
            width,
            height,
            pitch,
            visible,
            len,
            black_only: false,
            bulk_neutral: false,
        })
    }
    fn pixel(self, x: usize, y: usize) -> [u8; 4] {
        let w = self.width.min(72);
        let h = self.height.min(12);
        let left = (self.width - w) / 2;
        let top = (self.height - h) / 2;
        if !self.black_only && x >= left && x < left + w && y >= top && y < top + h {
            NEUTRAL
        } else {
            BLACK
        }
    }
    fn paint(self, dst: &mut [u8]) -> Result<()> {
        if self.bulk_neutral { return self.paint_neutral_bulk(dst); }
        if dst.len() != self.len {
            return Err("prompt mapping changed before paint".into());
        }
        dst.fill(0);
        for y in 0..self.height {
            let at = y * self.pitch;
            for (x, pixel) in dst[at..at + self.visible].chunks_exact_mut(4).enumerate() {
                pixel.copy_from_slice(&self.pixel(x, y));
            }
        }
        Ok(())
    }
    fn verify(self, mapped: &[u8]) -> Result<()> {
        if self.bulk_neutral { return self.verify_neutral_bulk(mapped); }
        if mapped.len() != self.len {
            return Err("prompt mapping changed before verification".into());
        }
        for (y, row) in mapped[..self.height * self.pitch]
            .chunks_exact(self.pitch)
            .enumerate()
        {
            if !row[..self.visible]
                .chunks_exact(4)
                .enumerate()
                .all(|(x, p)| p == self.pixel(x, y))
                || row[self.visible..].iter().any(|b| *b != 0)
            {
                return Err("protected-prompt row or padding mismatch".into());
            }
        }
        if mapped[self.height * self.pitch..].iter().any(|b| *b != 0) {
            return Err("protected-prompt trailing padding mismatch".into());
        }
        Ok(())
    }
    fn neutral_rect(self) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let w = self.width.min(72);
        let h = self.height.min(12);
        let left = (self.width - w) / 2;
        let top = (self.height - h) / 2;
        (top..top + h, left * 4..(left + w) * 4)
    }
    fn paint_neutral_bulk(self, dst: &mut [u8]) -> Result<()> {
        if dst.len() != self.len {
            return Err("prompt mapping changed before paint".into());
        }
        dst.fill(0);
        if !self.black_only {
            let (rows, cols) = self.neutral_rect();
            let stripe = NEUTRAL.repeat(cols.len() / 4);
            for y in rows {
                let at = y * self.pitch;
                dst[at + cols.start..at + cols.end].copy_from_slice(&stripe);
            }
        }
        Ok(())
    }
    fn verify_neutral_bulk(self, mapped: &[u8]) -> Result<()> {
        if mapped.len() != self.len {
            return Err("prompt mapping changed before verification".into());
        }
        // Keep full verification of the independently remapped BO. Compare
        // byte slices with one expected row of each kind; do not sample pixels.
        // Width is u16 and the scratch size depends on width, never pitch.
        let black_row = vec![0; self.visible];
        let (neutral_rows, neutral_cols) = self.neutral_rect();
        let gray_row = if self.black_only {
            None
        } else {
            let mut row = black_row.clone();
            for pixel in row[neutral_cols].chunks_exact_mut(4) {
                pixel.copy_from_slice(&NEUTRAL);
            }
            Some(row)
        };
        for (y, row) in mapped[..self.height * self.pitch]
            .chunks_exact(self.pitch)
            .enumerate()
        {
            let expected = if neutral_rows.contains(&y) {
                gray_row.as_deref().unwrap_or(&black_row)
            } else {
                black_row.as_slice()
            };
            if &row[..self.visible] != expected
                || row[self.visible..].iter().any(|b| *b != 0)
            {
                return Err("protected-prompt row or padding mismatch".into());
            }
        }
        if mapped[self.height * self.pitch..].iter().any(|b| *b != 0) {
            return Err("protected-prompt trailing padding mismatch".into());
        }
        Ok(())
    }
}

// Drop may delete these slots because the module never submits them or
// exports handles to another caller. Future adoption must first transfer
// ownership to an object which cannot unwind while front or rollback is unknown.
struct Offscreen<'a> {
    card: &'a DrmDeviceFd,
    bo: Option<DumbBuffer>,
    fb: Option<framebuffer::Handle>,
}
impl Drop for Offscreen<'_> {
    fn drop(&mut self) {
        if let Some(fb) = self.fb.take() {
            let _ = self.card.destroy_framebuffer(fb);
        }
        if let Some(bo) = self.bo.take() {
            let _ = self.card.destroy_dumb_buffer(bo);
        }
    }
}


fn control_crtc(raw: u32) -> Result<crtc::Handle> {
    drm::control::from_u32(raw).ok_or_else(|| "invalid held blackout CRTC".into())
}

fn guest() -> bool {
    cfg!(target_endian = "little")
        && std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_PROMPT_PREPARE").as_deref()
            == Ok("YES_DISPOSABLE_QEMU")
        && [
            "/sys/class/dmi/id/sys_vendor",
            "/sys/class/dmi/id/product_name",
        ]
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .any(|v| v.contains("QEMU") || v.contains("Bochs"))
        && std::fs::read_link("/proc/self/fd/0")
            .is_ok_and(|p| p == std::path::Path::new("/dev/tty1"))
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none()
}

#[derive(Clone, Copy)]
enum Content { Neutral, NeutralBulk, Black }

pub(super) struct UnsubmittedProtectedPair<'a> {
    slots: Vec<Offscreen<'a>>,
    heads: [OrdinaryDualHead; 2],
}
impl UnsubmittedProtectedPair<'_> {
    pub(super) fn heads(&self) -> [OrdinaryDualHead; 2] { self.heads }
    // Only the actual synchronous render owner calls this after strict
    // independent exact-original-front confirmation.
    pub(super) fn discard(self) -> Result<()> { discard_slots(self.slots) }
}

pub(super) fn prepare_protected_replacement<'a>(
    card: &'a DrmDeviceFd,
    still_owned: &dyn Fn() -> Result<()>,
    baseline: &Topology,
    timings: &[Timing],
    black: [OrdinaryDualHead; 2],
    coverage: &BlackoutCoverage<crtc::Handle>,
    deadline: Instant,
    content: super::ProtectedRoundtripContent,
) -> Result<UnsubmittedProtectedPair<'a>> {
    let content=match content {
        super::ProtectedRoundtripContent::Black=>Content::Black,
        super::ProtectedRoundtripContent::NeutralPrompt|
        super::ProtectedRoundtripContent::NeutralPromptForScopedReplay=>Content::NeutralBulk,
    };
    let (slots, heads) = prepare_pair(card, still_owned, baseline, timings, black, coverage, deadline, content)?;
    Ok(UnsubmittedProtectedPair { slots, heads })
}

pub(super) fn prepare_and_discard(
    card: &DrmDeviceFd,
    still_owned: &dyn Fn() -> Result<()>,
    baseline: &Topology,
    timings: &[Timing],
    black: [OrdinaryDualHead; 2],
    coverage: &BlackoutCoverage<crtc::Handle>,
    deadline: Instant,
) -> Result<()> {
    let (slots, _) = prepare_pair(card, still_owned, baseline, timings, black, coverage, deadline, Content::Neutral)?;
    discard_slots(slots)?;
    let guarded = || -> Result<()> {
        if Instant::now() >= deadline { return Err("expired protected-prompt discard".into()); }
        still_owned()?;
        verify_drm_master(card.as_fd())?;
        Ok(())
    };
    verify_pair(card, &guarded, baseline, timings, black)
}

fn prepare_pair<'a>(
    card: &'a DrmDeviceFd,
    still_owned: &dyn Fn() -> Result<()>,
    baseline: &Topology,
    timings: &[Timing],
    black: [OrdinaryDualHead; 2],
    coverage: &BlackoutCoverage<crtc::Handle>,
    deadline: Instant,
    content: Content,
) -> Result<(Vec<Offscreen<'a>>, [OrdinaryDualHead; 2])> {
    if !guest()
        || baseline.active.len() != 2
        || timings.len() != 2
        || black[0].head != 0
        || black[1].head != 1
        || black[0].mode.size() != (1280, 800)
        || black[1].mode.size() != (1024, 768)
    {
        return Err(
            "ordinary protected-prompt preparation requires covered disposable dual outputs".into(),
        );
    }
    let crtcs = [control_crtc(black[0].crtc)?, control_crtc(black[1].crtc)?];
    if !coverage.complete_for(&crtcs) {
        return Err("black coverage does not match both current prompt routes".into());
    }
    let now = Instant::now();
    if deadline <= now || deadline.saturating_duration_since(now) > BOUND {
        return Err("invalid ordinary prompt preparation deadline".into());
    }
    let guarded = || -> Result<()> {
        if Instant::now() >= deadline {
            return Err("ordinary protected-prompt preparation expired".into());
        }
        still_owned()?;
        verify_drm_master(card.as_fd())?;
        Ok(())
    };
    verify_pair(card, &guarded, baseline, timings, black)?;
    let mut created = Vec::with_capacity(2);
    for head in black {
        verify_pair(card, &guarded, baseline, timings, black)?;
        let size = head.mode.size();
        let wanted = (u32::from(size.0), u32::from(size.1));
        let bo = card.create_dumb_buffer(wanted, DrmFourcc::Xrgb8888, 32)?;
        let mut slot = Offscreen {
            card,
            bo: Some(bo),
            fb: None,
        };
        let bo = slot.bo.as_mut().expect("owned prompt BO");
        if bo.size() != wanted || bo.format() != DrmFourcc::Xrgb8888 {
            return Err("prompt BO format or size changed".into());
        }
        let pitch = bo.pitch();
        {
            let mut mapped = card.map_dumb_buffer(bo)?;
            let pattern = Pattern { black_only: matches!(content, Content::Black),
                bulk_neutral: matches!(content, Content::NeutralBulk),
                ..Pattern::new(size, pitch, mapped.len())? };
            pattern.paint(mapped.as_mut())?;
        }
        // Verify transparently through a new mapping of the same kernel BO,
        // not through the painter's original mutable mapping.
        guarded()?;
        {
            let mapped = card.map_dumb_buffer(bo)?;
            let pattern = Pattern { black_only: matches!(content, Content::Black),
                bulk_neutral: matches!(content, Content::NeutralBulk),
                ..Pattern::new(size, pitch, mapped.len())? };
            pattern.verify(mapped.as_ref())?;
        }
        verify_pair(card, &guarded, baseline, timings, black)?;
        let fb = card.add_framebuffer(bo, 24, 32)?;
        slot.fb = Some(fb);
        if card.get_framebuffer(fb)?.size() != wanted
            || black.iter().any(|h| h.fb == u32::from(fb))
            || created.iter().any(|old: &Offscreen<'_>| old.fb == Some(fb))
        {
            return Err("new protected-prompt framebuffer was not unique and exact".into());
        }
        created.push(slot);
    }
    verify_pair(card, &guarded, baseline, timings, black)?;
    if created.len() != 2 {
        return Err("missing exact two-slot protected-prompt pair".into());
    }
    let mut heads = black;
    for (head, slot) in heads.iter_mut().zip(&created) {
        head.previous_fb = head.fb;
        head.fb = u32::from(slot.fb.ok_or("missing exact verified owned framebuffer")?);
    }
    Ok((created, heads))
}

fn discard_slots(mut created: Vec<Offscreen<'_>>) -> Result<()> {
    for slot in &mut created {
        let fb = slot.fb.ok_or("missing owned offscreen framebuffer")?;
        slot.card.destroy_framebuffer(fb)?;
        slot.fb = None;
        let bo = slot.bo.take().ok_or("missing owned offscreen BO")?;
        slot.card.destroy_dumb_buffer(bo)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_full_content_opaque_xrgb_grey_on_black_with_separate_head_sizes() {
        for (size, pitch) in [((1280, 800), 5184), ((1024, 768), 4160)] {
            let len = pitch as usize * usize::from(size.1) + 16;
            let info = Pattern { bulk_neutral: true, ..Pattern::new(size, pitch, len).unwrap() };
            let mut mapped = vec![0xa5; len];
            info.paint(&mut mapped).unwrap();
            info.verify(&mapped).unwrap();
            // An independent coordinate/count oracle, not the painter's matcher.
            let (w, h) = (usize::from(size.0), usize::from(size.1));
            let (lx, ly) = ((w - 72) / 2, (h - 12) / 2);
            let mut count = 0;
            for y in 0..h {
                let row = &mapped[y * pitch as usize..(y + 1) * pitch as usize];
                for (x, p) in row[..w * 4].chunks_exact(4).enumerate() {
                    if (lx..lx + 72).contains(&x) && (ly..ly + 12).contains(&y) {
                        assert_eq!(p, [96, 96, 96, 0]);
                        count += 1;
                    } else {
                        assert_eq!(p, [0, 0, 0, 0]);
                    }
                }
                assert!(row[w * 4..].iter().all(|b| *b == 0));
            }
            assert_eq!(count, 72 * 12);
            assert!(mapped[h * pitch as usize..].iter().all(|b| *b == 0));
            for corrupt in [
                w * 4, // padded byte immediately after the first row
                ly * pitch as usize + lx * 4 + 3, // opaque XRGB reserved byte
                h * pitch as usize, // mapping tail
                (h - 1) * pitch as usize + (w - 1) * 4, // far black corner
            ] {
                mapped[corrupt] ^= 1;
                assert!(info.verify(&mapped).is_err());
                mapped[corrupt] ^= 1;
            }
        }
    }
    #[test]
    fn rollback_candidate_is_exactly_black_including_rectangle_and_padding() {
        let pattern = Pattern { black_only: true, ..Pattern::new((128, 64), 528, 33_800).unwrap() };
        let mut pixels = vec![255; 33_800];
        pattern.paint(&mut pixels).unwrap();
        pattern.verify(&pixels).unwrap();
        assert!(pixels.iter().all(|&b| b == 0));
        pixels[32 * 528 + 64 * 4] = 96;
        assert!(pattern.verify(&pixels).is_err());
    }
    #[test]
    fn bulk_rows_match_scalar_reference_for_small_odd_and_padded_maps() {
        for (w, h) in [(1usize, 1usize), (9, 15), (73, 13), (91, 23)] {
            let stride = w * 4 + 19;
            let len = stride * h + 11;
            for bulk_neutral in [false, true] {
                let pattern = Pattern { bulk_neutral,
                    ..Pattern::new((w as u16, h as u16), stride as u32, len).unwrap() };
                let (tw, th) = (w.min(72), h.min(12));
                let (x0, y0) = ((w-tw)/2, (h-th)/2);
                let mut scalar=vec![0; len];
                for y in y0..y0+th {
                    for x in x0..x0+tw {
                        let at=y*stride+x*4;
                        scalar[at..at+4].copy_from_slice(&[96,96,96,0]);
                    }
                }
                let mut pixels=vec![255; len];
                pattern.paint(&mut pixels).unwrap();
                assert_eq!(pixels,scalar);
                pattern.verify(&scalar).unwrap();
                for index in [0, (y0*stride+x0*4)+3, w*4, stride*h, len-1] {
                    scalar[index]^=1;
                    assert!(pattern.verify(&scalar).is_err());
                    scalar[index]^=1;
                }
            }
        }
    }

    #[test]
    fn malformed_pitch_extent_length_and_buffer_corruption_are_refused() {
        assert!(Pattern::new((0, 5), 32, 160).is_err());
        assert!(Pattern::new((5, 0), 32, 160).is_err());
        assert!(Pattern::new((5, 5), 19, 160).is_err());
        assert!(Pattern::new((5, 5), 32, 159).is_err());
        assert!(Pattern::new((5, 5), 32, MAX_MAP + 1).is_err());
        let p = Pattern::new((5, 5), 32, 168).unwrap();
        let mut pixels = [0; 168];
        assert!(p.paint(&mut pixels[..167]).is_err());
        p.paint(&mut pixels).unwrap();
        for at in [0, 20, 167] {
            pixels[at] ^= 1;
            assert!(p.verify(&pixels).is_err());
            pixels[at] ^= 1;
        }
        p.verify(&pixels).unwrap();
    }
}
