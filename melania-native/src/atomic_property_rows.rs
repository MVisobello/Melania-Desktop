//! Owned canonical atomic property rows. No device I/O, ownership proof,
//! event handling or permission is introduced here.
use drm::control::{atomic::AtomicModeReq, property, RawResourceHandle};
use std::collections::{btree_map::Entry, BTreeMap};

pub(crate) type RowKey = (RawResourceHandle, RawResourceHandle);

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct AtomicPropertyRows(BTreeMap<RowKey, u64>);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FlatAtomicRows {
    pub(crate) objects: Vec<u32>,
    pub(crate) counts: Vec<u32>,
    pub(crate) properties: Vec<u32>,
    pub(crate) values: Vec<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RowsError {
    Empty,
    TooMany,
    Duplicate,
    InvalidPair,
}

impl AtomicPropertyRows {
    /// Stock drm-rs .add_raw_property overwrites a previous value by key.
    /// Zero is an explicit kernel property clear, not a row removal.
    pub(crate) fn set(&mut self, object: RawResourceHandle, prop: property::Handle, value: u64) {
        self.0.insert((object, prop.into()), value);
    }

    /// Future safety-critical callers can reject duplicates without changing
    /// stock writer semantics. Even an identical duplicate is refused here.
    pub(crate) fn insert_once(&mut self, key: RowKey, value: u64) -> Result<(), RowsError> {
        match self.0.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(value);
                Ok(())
            }
            Entry::Occupied(_) => Err(RowsError::Duplicate),
        }
    }

    pub(crate) fn stock_request(&self) -> AtomicModeReq {
        let mut req = AtomicModeReq::new();
        for (&(object, prop), &value) in &self.0 {
            req.add_raw_property(object, prop.into(), value);
        }
        req
    }

    /// These are the exact four arrays Linux's atomic ABI expects. Do not
    /// reinterpret or depend on drm-rs private struct layout.
    pub(crate) fn flatten(&self) -> Result<FlatAtomicRows, RowsError> {
        if self.0.is_empty() {
            return Err(RowsError::Empty);
        }
        let mut flat = FlatAtomicRows {
            objects: vec![],
            counts: vec![],
            properties: vec![],
            values: vec![],
        };
        for (&(object, prop), &value) in &self.0 {
            let object = object.get();
            if flat.objects.last() != Some(&object) {
                flat.objects.push(object);
                flat.counts.push(0u32);
            }
            let count = flat.counts.last_mut().ok_or(RowsError::Empty)?;
            *count = count.checked_add(1).ok_or(RowsError::TooMany)?;
            flat.properties.push(prop.into());
            flat.values.push(value);
        }
        u32::try_from(flat.objects.len()).map_err(|_| RowsError::TooMany)?;
        u32::try_from(flat.properties.len()).map_err(|_| RowsError::TooMany)?;
        Ok(flat)
    }

    pub(crate) fn selected_pair_values(&self, pair: [RowKey; 2]) -> Option<[u64; 2]> {
        Some([*self.0.get(&pair[0])?, *self.0.get(&pair[1])?])
    }

    /// Structural preview only. Caller's exact kernel plane-property proof
    /// must establish that both distinct keys really denote primary FB_ID.
    /// No missing or extra rows or any changed route/geometry are allowed.
    pub(crate) fn verify_fb_only_pair(
        &self,
        candidate: &Self,
        pair: [RowKey; 2],
    ) -> Result<(), RowsError> {
        let invalid = RowsError::InvalidPair;
        let [a, b] = pair;
        if a.0 == b.0 || self.0.len() != candidate.0.len() {
            return Err(invalid);
        }
        let find = |rows: &Self, key| {
            rows.0
                .get(&key)
                .copied()
                .and_then(|v| u32::try_from(v).ok())
                .and_then(std::num::NonZeroU32::new)
        };
        let old = [
            find(self, a).ok_or(RowsError::InvalidPair)?,
            find(self, b).ok_or(RowsError::InvalidPair)?,
        ];
        let new = [
            find(candidate, a).ok_or(RowsError::InvalidPair)?,
            find(candidate, b).ok_or(RowsError::InvalidPair)?,
        ];
        if old[0] == old[1]
            || new[0] == new[1]
            || old.iter().any(|id| new.contains(id))
            || self
                .0
                .iter()
                .any(|(key, value)| !pair.contains(key) && candidate.0.get(key) != Some(value))
        {
            return Err(RowsError::InvalidPair);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(obj: u32, prop: u32) -> RowKey {
        (obj.try_into().unwrap(), prop.try_into().unwrap())
    }

    #[test]
    fn stock_request_matches_actual_drm_rs_last_write_and_zero_clear() {
        let updates = [
            (key(45, 99), 64),
            (key(2, 7), 11),
            (key(45, 5), 123),
            (key(45, 99), 0),
        ];
        let mut direct = AtomicModeReq::new();
        let mut rows = AtomicPropertyRows::default();
        for ((obj, prop), value) in updates {
            direct.add_raw_property(obj, prop.into(), value);
            rows.set(obj, prop.into(), value);
        }
        // drm-rs 0.14 exposes no equality, getter or exporter; both produce
        // actual public request values, and derived Debug compares their
        // internal arrays without layout casts or reading a device.
        assert_eq!(format!("{direct:?}"), format!("{:?}", rows.stock_request()));
        assert_eq!(
            rows.flatten(),
            Ok(FlatAtomicRows {
                objects: vec![2, 45],
                counts: vec![1, 2],
                properties: vec![7, 5, 99],
                values: vec![11, 123, 0]
            })
        );
    }

    #[test]
    fn checked_duplicate_keeps_original_and_canonical_order_is_independent() {
        let mut forward = AtomicPropertyRows::default();
        let mut reverse = AtomicPropertyRows::default();
        assert_eq!(forward.flatten(), Err(RowsError::Empty));
        let updates = [(key(2, 7), 0), (key(11, 7), 4), (key(11, 17), 1)];
        for (key, value) in updates {
            forward.insert_once(key, value).unwrap();
        }
        for (key, value) in updates.into_iter().rev() {
            reverse.insert_once(key, value).unwrap();
        }
        assert_eq!(
            forward.insert_once(key(11, 7), 8),
            Err(RowsError::Duplicate)
        );
        assert_eq!(
            forward.insert_once(key(11, 7), 4),
            Err(RowsError::Duplicate)
        );
        assert_eq!(forward.flatten(), reverse.flatten());
    }

    #[test]
    fn only_two_independent_owned_fb_rows_may_change() {
        let primary = [key(21, 51), key(23, 51)];
        let geometry = key(23, 52);
        let make = |left, right, width| {
            let mut rows = AtomicPropertyRows::default();
            for (key, value) in [(primary[0], left), (primary[1], right), (geometry, width)] {
                rows.insert_once(key, value).unwrap();
            }
            rows
        };
        let old = make(8, 9, 800);
        assert!(old.verify_fb_only_pair(&make(10, 11, 800), primary).is_ok());
        for rows in [
            make(10, 11, 900),
            make(10, 10, 800),
            make(9, 8, 800),
            make(10, 0, 800),
            make(10, u64::MAX, 800),
            make(8, 11, 800),
        ] {
            assert_eq!(
                old.verify_fb_only_pair(&rows, primary),
                Err(RowsError::InvalidPair)
            );
        }
        let mut unknown = make(10, 11, 800);
        unknown.0.remove(&geometry);
        unknown.insert_once(key(23, 55), 800).unwrap();
        assert_eq!(
            old.verify_fb_only_pair(&unknown, primary),
            Err(RowsError::InvalidPair)
        );
        assert_eq!(
            old.verify_fb_only_pair(&make(10, 11, 800), [primary[0], primary[0]]),
            Err(RowsError::InvalidPair)
        );
    }
}
