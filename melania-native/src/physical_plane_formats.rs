//! Read only the kernel-advertised formats of the *active* primary plane.
//! Do not build a Smithay DrmDevice here: its teardown can restore a mode.
use std::collections::BTreeSet;

use smithay::backend::allocator::{Format, Fourcc, Modifier};

const HEADER: usize = 24;
const MODIFIER_ROW: usize = 24;
const MAX_FORMATS: usize = 256;
const MAX_MODIFIERS: usize = 256;
const MAX_BLOB: usize = 8192;

fn read<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N], &'static str> {
    data.get(at..at.checked_add(N).ok_or("offset overflow")?)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("truncated KMS format blob")
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, &'static str> {
    Ok(u32::from_ne_bytes(read(data, at)?))
}

fn u64_at(data: &[u8], at: usize) -> Result<u64, &'static str> {
    Ok(u64::from_ne_bytes(read(data, at)?))
}

/// Linux DRM format blob v1 (native endian UAPI). Read slices instead of
/// casting the blob to aligned structs or trusting its offsets.
pub(crate) fn exact_rgb_formats(bytes: &[u8]) -> Result<BTreeSet<(u32, u64)>, &'static str> {
    if bytes.len() < HEADER || bytes.len() > MAX_BLOB ||
        u32_at(bytes, 0)? != 1 || u32_at(bytes, 4)? != 0
    {
        return Err("unrecognized DRM format blob version/flags or size");
    }
    let count = u32_at(bytes, 8)? as usize;
    let format_at = u32_at(bytes, 12)? as usize;
    let rows = u32_at(bytes, 16)? as usize;
    let modifier_at = u32_at(bytes, 20)? as usize;
    if !(1..=MAX_FORMATS).contains(&count) || !(1..=MAX_MODIFIERS).contains(&rows) ||
        format_at < HEADER || format_at % 4 != 0 || modifier_at % 8 != 0
    {
        return Err("unbounded format/modifier table");
    }
    let end_formats = format_at.checked_add(count * 4).ok_or("format table overflow")?;
    let end_modifiers = modifier_at.checked_add(rows * MODIFIER_ROW).ok_or("modifier table overflow")?;
    if end_formats > modifier_at || end_modifiers > bytes.len() {
        return Err("overlapping or truncated format/modifier table");
    }
    let mut matched = BTreeSet::new();
    for row in 0..rows {
        let start = modifier_at + MODIFIER_ROW * row;
        let interested = u64_at(bytes, start)?;
        let offset = u32_at(bytes, start + 8)? as usize;
        let modifier = u64_at(bytes, start + 16)?;
        if u32_at(bytes, start + 12)? != 0 || interested != 0 && offset >= count {
            return Err("invalid modifier mask origin or padding");
        }
        let mut bits = interested;
        while bits != 0 {
            let at = offset + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if at >= count {
                return Err("modifier mask refers to a missing format");
            }
            let code = u32_at(bytes, format_at + at * 4)?;
            if modifier != u64::from(Modifier::Invalid) &&
                [Fourcc::Xrgb8888 as u32, Fourcc::Argb8888 as u32].contains(&code)
            {
                matched.insert((code, modifier));
            }
        }
    }
    Ok(matched)
}

/// Only explicit modifiers advertised by both plane and EGL are allowed.
/// Fixed order keeps the same device inventories reproducible.
pub(crate) fn renderable_on_plane(
    plane: &BTreeSet<(u32,u64)>, renderer: impl IntoIterator<Item=Format>,
) -> [(Fourcc,Vec<Modifier>);2] {
    let render: BTreeSet<_> = renderer.into_iter()
        .map(|pair| (pair.code as u32,u64::from(pair.modifier))).collect();
    [Fourcc::Xrgb8888, Fourcc::Argb8888].map(|code| {
        let modifiers=plane.intersection(&render)
            .filter(|&&(plane_code, modifier)| plane_code == code as u32 &&
                modifier != u64::from(Modifier::Invalid))
            .map(|&(_,modifier)| Modifier::from(modifier)).collect();
        (code,modifiers)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn blob(formats: &[u32], rows: &[(u64,u32,u64)]) -> Vec<u8> {
        let offset = (HEADER + formats.len()*4 + 7) & !7;
        let mut bytes=Vec::new();
        for v in [1,0,formats.len() as u32,HEADER as u32,rows.len() as u32,offset as u32] {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        for f in formats { bytes.extend_from_slice(&f.to_ne_bytes()); }
        bytes.resize(offset,0);
        for (mask,origin,modifier) in rows {
            bytes.extend_from_slice(&mask.to_ne_bytes());
            bytes.extend_from_slice(&origin.to_ne_bytes());
            bytes.extend_from_slice(&0u32.to_ne_bytes());
            bytes.extend_from_slice(&modifier.to_ne_bytes());
        }
        bytes
    }
    #[test]
    fn exact_modifier_does_not_bleed_to_nearby_formats_or_implicit() {
        let x=Fourcc::Xrgb8888;
        let a=Fourcc::Argb8888;
        let tiled=0x0100000000000001;
        let b=blob(&[x as u32,a as u32],&[(1,0,tiled),(2,0,0),(1,0,u64::from(Modifier::Invalid))]);
        let plane=exact_rgb_formats(&b).unwrap();
        let fmt=|code,m|Format{code,modifier:Modifier::from(m)};
        let [(_,xr),(_,ar)]=renderable_on_plane(&plane,[fmt(x,0),fmt(x,tiled),fmt(a,tiled)]);
        assert_eq!(xr,[Modifier::from(tiled)]);
        assert!(ar.is_empty());
    }
    #[test]
    fn later_mask_windows_are_checked_against_their_true_origin() {
        let x=Fourcc::Xrgb8888 as u32;
        let mut formats=vec![0;66];
        formats[65]=x;
        assert_eq!(exact_rgb_formats(&blob(&formats,&[(2,64,0)])).unwrap(),[(x,0)].into());
        assert!(exact_rgb_formats(&blob(&formats,&[(4,64,0)])).is_err());
    }
    #[test]
    fn rejects_every_truncation_overlaps_version_and_out_of_bound_masks() {
        let mut b=blob(&[Fourcc::Xrgb8888 as u32],&[(1,0,0)]);
        for n in 0..b.len() { assert!(exact_rgb_formats(&b[..n]).is_err()); }
        b[20..24].copy_from_slice(&24u32.to_ne_bytes());
        assert!(exact_rgb_formats(&b).is_err());
        let mut v=blob(&[Fourcc::Xrgb8888 as u32],&[(1,0,0)]);
        v[..4].copy_from_slice(&2u32.to_ne_bytes());
        assert!(exact_rgb_formats(&v).is_err());
        assert!(exact_rgb_formats(&blob(&[Fourcc::Xrgb8888 as u32],&[(2,0,0)])).is_err());
    }
}
