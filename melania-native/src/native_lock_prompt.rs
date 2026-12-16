//! Compositor-owned visual layer for the experimental native lock prompt.
//! There is no scene, text input, username, credential or authentication
//! receipt in this interface. A paint plan by itself proves no KMS coverage.
//! This is brought up with standalone tests before connecting live scanout.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PromptState {
    Ready,
    Checking,
    Resuming,
    WakeLocked,
    Rejected,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PromptLanguage {
    English,
    Italian,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Solid {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) rgb: [u8; 3],
}

impl Solid {
    fn contains(self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.width).contains(&x)
            && (self.y..self.y + self.height).contains(&y)
    }
}

/// Top-left physical pixel coordinates. Colors are opaque byte-exact RGB;
/// paint in order after clearing to opaque black. This never changes input
/// routing, authorizes an unlock, or indicates that a head was presented.
#[derive(Debug)]
pub(crate) struct PromptPaint {
    width: i32,
    height: i32,
    solids: Vec<Solid>,
}

const BLACK: [u8; 3] = [0, 0, 0];
const PANEL: [u8; 3] = [24, 31, 44];
const FIELD: [u8; 3] = [10, 15, 24];
const WHITE: [u8; 3] = [249, 250, 252];
const BLUE: [u8; 3] = [138, 187, 255];
const RED: [u8; 3] = [255, 164, 164];

impl PromptPaint {
    /// Unsupported geometry or unconfirmed orientation yields no prompt.
    /// The caller must keep these outputs black and input isolated.
    pub(crate) fn new(
        size: (i32, i32),
        normal_orientation: bool,
        scale_milli: u32,
        language: PromptLanguage,
        state: PromptState,
    ) -> Option<Self> {
        let (width, height) = size;
        if !normal_orientation
            || !(1..=16_384).contains(&width)
            || !(1..=16_384).contains(&height)
            || !(500..=4_000).contains(&scale_milli)
        {
            return None;
        }
        let preferred = ((2 * scale_milli + 500) / 1_000).max(1) as i32;
        // A nonzero border around the entire card separates it from scanout
        // edges. Unsupported tiny heads must never clip the instructions.
        let unit = preferred.min((width - 2) / 146).min((height - 2) / 62);
        if unit < 1 {
            return None;
        }
        let left = (width - 146 * unit) / 2;
        let top = (height - 62 * unit) / 2;
        let mut plan = Self { width, height, solids: Vec::with_capacity(400) };
        let mut rect = |x, y, w, h, rgb| plan.solids.push(Solid {
            x: left + x * unit, y: top + y * unit,
            width: w * unit, height: h * unit, rgb,
        });
        rect(0, 0, 146, 62, PANEL);
        rect(12, 24, 122, 18, if state == PromptState::Rejected { RED } else { BLUE });
        rect(13, 25, 120, 16, FIELD);
        let (title, status) = messages(language, state);
        label(&mut rect, 12, 10, title, WHITE);
        label(&mut rect, 18, 30, "PASSWORD", WHITE);
        label(&mut rect, 12, 48, status, if state == PromptState::Rejected { RED } else { BLUE });
        Some(plan)
    }

    pub(crate) fn size(&self) -> (i32,i32) {
        (self.width,self.height)
    }

    pub(crate) fn solids(&self) -> &[Solid] {
        &self.solids
    }

    /// Check exact opaque RGBA bytes after the GPU paint, in top-left row
    /// order. Validate row bounds and all pixels, including the black margin.
    /// Readbacks that use a bottom-left origin must be reordered by the
    /// caller. This check is intentionally independent of KMS flip receipts.
    pub(crate) fn matches_row(&self, y: i32, rgba: &[u8], scratch: &mut [[u8; 3]]) -> bool {
        if !(0..self.height).contains(&y)
            || scratch.len() != self.width as usize
            || rgba.len() != self.width as usize * 4
        {
            return false;
        }
        scratch.fill(BLACK);
        for solid in self.solids().iter().filter(|s| s.contains(s.x, y)) {
            scratch[solid.x as usize..(solid.x + solid.width) as usize].fill(solid.rgb);
        }
        rgba.chunks_exact(4).zip(scratch).all(|(p, rgb)| p == [rgb[0], rgb[1], rgb[2], 255])
    }
}

fn messages(language: PromptLanguage, state: PromptState) -> (&'static str, &'static str) {
    match (language, state) {
        (PromptLanguage::English, PromptState::Ready) => ("SESSION LOCKED", "ENTER TO UNLOCK"),
        (PromptLanguage::English, PromptState::Resuming) => ("SESSION LOCKED", "RESUMING"),
        (PromptLanguage::English, PromptState::WakeLocked) => ("SESSION LOCKED", "INPUT UNAVAILABLE"),
        (PromptLanguage::English, PromptState::Checking) => ("SESSION LOCKED", "CHECKING"),
        (PromptLanguage::English, PromptState::Rejected) => ("SESSION LOCKED", "INCORRECT PASSWORD"),
        (PromptLanguage::Italian, PromptState::Ready) => ("SESSIONE BLOCCATA", "INVIO PER SBLOCCARE"),
        (PromptLanguage::Italian, PromptState::Resuming) => ("SESSIONE BLOCCATA", "RIATTIVAZIONE"),
        (PromptLanguage::Italian, PromptState::WakeLocked) => ("SESSIONE BLOCCATA", "INPUT NON ATTIVO"),
        (PromptLanguage::Italian, PromptState::Checking) => ("SESSIONE BLOCCATA", "VERIFICA IN CORSO"),
        (PromptLanguage::Italian, PromptState::Rejected) => ("SESSIONE BLOCCATA", "PASSWORD ERRATA"),
    }
}

fn label(
    emit: &mut impl FnMut(i32, i32, i32, i32, [u8; 3]),
    x: i32,
    y: i32,
    text: &str,
    rgb: [u8; 3],
) {
    for (col, ch) in text.bytes().enumerate() {
        let glyph = glyph(ch);
        for (row, bits) in glyph.into_iter().enumerate() {
            for dx in 0..5 {
                if bits & 1 << (4 - dx) != 0 {
                    emit(x + col as i32 * 6 + dx, y + row as i32, 1, 1, rgb);
                }
            }
        }
    }
}

// Small built-in stencil, restricted to the UI strings above. No system
// font loading or untrusted/shared texture dependency in the first paint.
fn glyph(ch: u8) -> [u8; 7] {
    match ch {
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'B' => [30, 17, 17, 30, 17, 17, 30],
        b'C' => [14, 17, 16, 16, 16, 17, 14],
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        b'G' => [14, 17, 16, 23, 17, 17, 15],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'I' => [31, 4, 4, 4, 4, 4, 31],
        b'K' => [17, 18, 20, 24, 20, 18, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'M' => [17, 27, 21, 21, 17, 17, 17],
        b'N' => [17, 25, 21, 19, 17, 17, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'V' => [17, 17, 17, 17, 17, 10, 4],
        b'W' => [17, 17, 17, 21, 21, 21, 10],
        b'Z' => [31, 1, 2, 4, 8, 16, 31],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LANGS: [PromptLanguage; 2] = [PromptLanguage::English, PromptLanguage::Italian];
    const STATES: [PromptState; 5] = [PromptState::Ready, PromptState::Checking, PromptState::Rejected, PromptState::Resuming, PromptState::WakeLocked];

    #[test]
    fn built_in_strings_fit_and_have_all_letters() {
        for language in LANGS {
            for state in STATES {
                let (title, status) = messages(language, state);
                for text in [title, status, "PASSWORD"] {
                    assert!(text.len() * 6 <= 122);
                    assert!(text.bytes().all(|c| c == b' ' || glyph(c) != [0; 7]));
                }
            }
        }
    }

    #[test]
    fn geometry_is_centered_unclipped_and_bounded_at_mixed_dpi() {
        for size in [(148, 64), (1024, 768), (1280, 801), (3840, 2160), (16_384, 16_384)] {
            for scale in [500, 1000, 1250, 1500, 1750, 2000, 4000] {
                for language in LANGS {
                    for state in STATES {
                        let p = PromptPaint::new(size, true, scale, language, state).unwrap();
                        assert_eq!(p.size(), size);
                        let panel = p.solids()[0];
                        assert!((size.0 - 2 * panel.x - panel.width).abs() <= 1);
                        assert!((size.1 - 2 * panel.y - panel.height).abs() <= 1);
                        assert!(p.solids().len() <= 1_000);
                        for rect in p.solids() {
                            assert!(rect.width > 0 && rect.height > 0);
                            assert!(panel.contains(rect.x, rect.y));
                            assert!(panel.contains(rect.x + rect.width - 1, rect.y + rect.height - 1));
                            assert!(!rect.contains(0, 0));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn undersized_rotated_or_unknown_outputs_stay_black_only() {
        for (size, upright, scale) in [
            ((147, 64), true, 1000), ((148, 63), true, 1000),
            ((16385, 100), true, 1000), ((1000, 0), true, 1000),
            ((1024, 768), false, 1000), ((1024, 768), true, 0),
            ((1024, 768), true, 4001), ((i32::MIN, 768), true, u32::MAX),
        ] {
            assert!(PromptPaint::new(size, upright, scale, LANGS[0], STATES[0]).is_none());
        }
    }

    fn rasterize(p: &PromptPaint) -> Vec<u8> {
        let mut pixels = [0, 0, 0, 255].repeat((p.width * p.height) as usize);
        for s in p.solids() {
            for y in s.y..s.y + s.height {
                for x in s.x..s.x + s.width {
                    let i = ((y * p.width + x) * 4) as usize;
                    pixels[i..i + 3].copy_from_slice(&s.rgb);
                }
            }
        }
        pixels
    }

    #[test]
    fn verifier_rejects_nonopaque_bad_margins_and_other_prompt_states() {
        let ready = PromptPaint::new((320, 180), true, 1000, LANGS[1], STATES[0]).unwrap();
        let rejected = PromptPaint::new((320, 180), true, 1000, LANGS[1], STATES[2]).unwrap();
        let mut pixels = rasterize(&ready);
        let width_bytes = ready.width as usize * 4;
        let mut scratch = vec![BLACK; ready.width as usize];
        for (y, row) in pixels.chunks_exact(width_bytes).enumerate() {
            assert!(ready.matches_row(y as i32, row, &mut scratch));
        }
        assert!(pixels.chunks_exact(width_bytes).enumerate().any(|(y, row)| !rejected.matches_row(y as i32, row, &mut scratch)));
        assert!(!ready.matches_row(-1, &pixels[..width_bytes], &mut scratch));
        assert!(!ready.matches_row(180, &pixels[..width_bytes], &mut scratch));
        assert!(!ready.matches_row(0, &pixels[..width_bytes - 4], &mut scratch));
        assert!(!ready.matches_row(0, &pixels[..width_bytes], &mut scratch[1..]));
        pixels[3] = 0;
        assert!(!ready.matches_row(0, &pixels[..width_bytes], &mut scratch));
        pixels[3] = 255;
        pixels[2] = 1;
        assert!(!ready.matches_row(0, &pixels[..width_bytes], &mut scratch));
    }
}
