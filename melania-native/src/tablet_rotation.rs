//! Shared transform for the panel image and the associated touchscreen.
//! No display write is performed here. The compositor must carry the same
//! plan through its output commit and input mapping, not apply either alone.
use crate::input_registry::TabletPosture;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PanelRotation {
    Normal,
    Quarter,
    Half,
    ThreeQuarters,
}

impl PanelRotation {
    pub fn from_sensor(value: &str) -> Option<Self> {
        match value {
            "normal" => Some(Self::Normal),
            "left-up" => Some(Self::Quarter),
            "bottom-up" => Some(Self::Half),
            "right-up" => Some(Self::ThreeQuarters),
            _ => None,
        }
    }

    fn logical_size(self, panel: (u32, u32)) -> (u32, u32) {
        match self {
            Self::Quarter | Self::ThreeQuarters => (panel.1, panel.0),
            Self::Normal | Self::Half => panel,
        }
    }

    // Inverse of the displayed image transform. The input is physical panel
    // space; the return value is unrotated scene space, both normalized.
    fn panel_to_scene(self, (x, y): (f64, f64)) -> (f64, f64) {
        match self {
            Self::Normal => (x, y),
            Self::Quarter => (y, 1.0 - x),
            Self::Half => (1.0 - x, 1.0 - y),
            Self::ThreeQuarters => (1.0 - y, x),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchPanelBinding {
    pub output_id: u64,
    pub touch_id: u64,
    pub generation: u64,
    pub internal: bool,
    pub panel_pixels: (u32, u32),
    // A real backend capability, not a sensor or connector-name heuristic.
    pub supports_paired_commit: bool,
}

impl TouchPanelBinding {
    pub fn can_offer_rotation(self, valid_sensor: bool) -> bool {
        valid_sensor
            && self.internal
            && self.supports_paired_commit
            && self.generation != 0
            && self.output_id != 0
            && self.touch_id != 0
            && (1..=32768).contains(&self.panel_pixels.0)
            && (1..=32768).contains(&self.panel_pixels.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabletRotationPlan {
    binding: TouchPanelBinding,
    rotation: PanelRotation,
    logical_size: (f64, f64),
}

impl TabletRotationPlan {
    pub fn auto(
        binding: TouchPanelBinding,
        posture: TabletPosture,
        rotation_unlocked: bool,
        manual_change_pending: bool,
        sensor_orientation: &str,
        output_scale: f64,
    ) -> Option<Self> {
        let rotation = PanelRotation::from_sensor(sensor_orientation)?;
        if !binding.can_offer_rotation(true)
            || posture != TabletPosture::Tablet
            || !rotation_unlocked
            || manual_change_pending
            || !output_scale.is_finite()
            || !(0.5..=8.0).contains(&output_scale)
        {
            return None;
        }
        let (w, h) = rotation.logical_size(binding.panel_pixels);
        Some(Self {
            binding,
            rotation,
            logical_size: (f64::from(w) / output_scale, f64::from(h) / output_scale),
        })
    }

    pub fn image_rotation(&self) -> PanelRotation {
        self.rotation
    }

    pub fn logical_size(&self) -> (f64, f64) {
        self.logical_size
    }

    /// The caller adds the output's logical layout origin and applies its
    /// usual half-open bounds before client hit testing.
    pub fn logical_touch(
        &self,
        output_id: u64,
        touch_id: u64,
        generation: u64,
        (x, y): (f64, f64),
    ) -> Option<(f64, f64)> {
        if (output_id, touch_id, generation)
            != (self.binding.output_id, self.binding.touch_id, self.binding.generation)
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return None;
        }
        let (x, y) = self.rotation.panel_to_scene((x, y));
        Some((x * self.logical_size.0, y * self.logical_size.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PANEL: TouchPanelBinding = TouchPanelBinding {
        output_id: 1,
        touch_id: 2,
        generation: 3,
        internal: true,
        panel_pixels: (1920, 1080),
        supports_paired_commit: true,
    };

    #[test]
    fn inverse_touch_tracks_the_image_at_all_four_corners_and_hidpi() {
        let inputs = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
        let cases = [
            ("normal", PanelRotation::Normal, (960.0, 540.0), [0, 1, 2, 3]),
            ("left-up", PanelRotation::Quarter, (540.0, 960.0), [2, 0, 3, 1]),
            ("bottom-up", PanelRotation::Half, (960.0, 540.0), [3, 2, 1, 0]),
            ("right-up", PanelRotation::ThreeQuarters, (540.0, 960.0), [1, 3, 0, 2]),
        ];
        for (sensor, rotation, size, expected) in cases {
            let plan = TabletRotationPlan::auto(PANEL, TabletPosture::Tablet, true, false, sensor, 2.0).unwrap();
            assert_eq!(plan.image_rotation(), rotation);
            assert_eq!(plan.logical_size(), size);
            for (index, point) in inputs.into_iter().enumerate() {
                let (x, y) = inputs[expected[index]];
                assert_eq!(plan.logical_touch(1, 2, 3, point), Some((x * size.0, y * size.1)));
            }
        }
    }

    #[test]
    fn rejects_external_display_unsupported_backend_and_invalid_bindings() {
        for binding in [
            TouchPanelBinding { internal: false, ..PANEL },
            TouchPanelBinding { touch_id: 0, ..PANEL },
            TouchPanelBinding { generation: 0, ..PANEL },
            TouchPanelBinding { supports_paired_commit: false, ..PANEL },
        ] {
            assert!(!binding.can_offer_rotation(true));
            assert!(TabletRotationPlan::auto(binding, TabletPosture::Tablet, true, false, "normal", 1.0).is_none());
        }
        assert!(!PANEL.can_offer_rotation(false));
    }

    #[test]
    fn refuses_lock_manual_confirmation_and_stale_device_coordinates() {
        for (posture, unlocked, manual, sample, scale) in [
            (TabletPosture::Laptop, true, false, "normal", 1.0),
            (TabletPosture::Unknown, true, false, "normal", 1.0),
            (TabletPosture::Tablet, false, false, "normal", 1.0),
            (TabletPosture::Tablet, true, true, "normal", 1.0),
            (TabletPosture::Tablet, true, false, "undefined", 1.0),
            (TabletPosture::Tablet, true, false, "normal", f64::NAN),
        ] {
            assert!(TabletRotationPlan::auto(PANEL, posture, unlocked, manual, sample, scale).is_none());
        }
        let plan = TabletRotationPlan::auto(PANEL, TabletPosture::Tablet, true, false, "normal", 1.0).unwrap();
        assert_eq!(plan.logical_touch(1, 2, 3, (0.25, 0.5)), Some((480.0, 540.0)));
        assert!(plan.logical_touch(7, 2, 3, (0.25, 0.5)).is_none());
        assert!(plan.logical_touch(1, 7, 3, (0.25, 0.5)).is_none());
        assert!(plan.logical_touch(1, 2, 4, (0.25, 0.5)).is_none());
        assert!(plan.logical_touch(1, 2, 3, (f64::NAN, 1.0)).is_none());
    }
}
