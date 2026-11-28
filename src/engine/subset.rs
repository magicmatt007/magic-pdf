//! Font subsetting: a TrueType font cut down to the glyphs some characters need, so
//! text written into a PDF in that font carries a few kilobytes of it instead of
//! the whole file.
//!
//! The result is a standalone TrueType font with the outlines (and the hinting
//! programs) of the kept glyphs, renumbered, and a character map for exactly the
//! given characters. Layout tables (kerning, ligatures) are left out: PDF text is
//! positioned glyph by glyph anyway.

use std::collections::{BTreeMap, BTreeSet};

use crate::i18n::t;
use ttf_parser::{Face, RawFace, Tag};

/// Why a font cannot be used for writing text into a PDF.
fn unusable() -> String {
    t("the font cannot be embedded").to_string()
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

fn put_u16(d: &mut [u8], at: usize, v: u16) {
    d[at..at + 2].copy_from_slice(&v.to_be_bytes());
}

fn put_u32(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// Whether the font (face `index` of `data`) may be embedded in documents and
/// subset, and has TrueType outlines.
pub fn usable(data: &[u8], index: u32) -> bool {
    let Ok(face) = Face::parse(data, index) else { return false };
    let allowed = !matches!(face.permissions(), Some(ttf_parser::Permissions::Restricted))
        && face.is_subsetting_allowed()
        && face.is_outline_embedding_allowed();
    let raw = face.raw_face();
    allowed && raw.table(Tag::from_bytes(b"glyf")).is_some() && raw.table(Tag::from_bytes(b"loca")).is_some()
}

/// The characters of `chars` the font has a glyph for.
pub fn covered(data: &[u8], index: u32, chars: impl IntoIterator<Item = char>) -> BTreeSet<char> {
    let Ok(face) = Face::parse(data, index) else { return BTreeSet::new() };
    chars.into_iter().filter(|&c| c.is_whitespace() || face.glyph_index(c).is_some_and(|g| g.0 != 0)).collect()
}

/// Face `index` of the TrueType font `data` with only the glyphs for `chars`.
pub fn subset(data: &[u8], index: u32, chars: &BTreeSet<char>) -> Result<Vec<u8>, String> {
    if !usable(data, index) {
        return Err(unusable());
    }
    let face = Face::parse(data, index).map_err(|_| unusable())?;
    let raw: &RawFace = face.raw_face();
    let table = |tag: &[u8; 4]| raw.table(Tag::from_bytes(tag));
    let bad = |_| unusable();
    let head = table(b"head").ok_or(()).map_err(bad)?;
    let maxp = table(b"maxp").ok_or(()).map_err(bad)?;
    let hhea = table(b"hhea").ok_or(()).map_err(bad)?;
    let hmtx = table(b"hmtx").ok_or(()).map_err(bad)?;
    let loca = table(b"loca").ok_or(()).map_err(bad)?;
    let glyf = table(b"glyf").ok_or(()).map_err(bad)?;
    let long_loca = u16_at(head, 50).ok_or_else(unusable)? == 1;
    let glyphs = u16_at(maxp, 4).ok_or_else(unusable)? as usize;
    let metrics = u16_at(hhea, 34).ok_or_else(unusable)?.max(1) as usize;
    let offset = |g: usize| -> Option<usize> {
        if long_loca { u32_at(loca, g * 4).map(|o| o as usize) } else { u16_at(loca, g * 2).map(|o| o as usize * 2) }
    };
    let glyph_data = |g: usize| -> &[u8] {
        match (offset(g), offset(g + 1)) {
            (Some(a), Some(b)) if a <= b && b <= glyf.len() => &glyf[a..b],
            _ => &[],
        }
    };

    // The glyphs to keep: .notdef, the characters' glyphs and the parts composite
    // glyphs are made of. New ids in that order.
    let mut new_id: BTreeMap<u16, u16> = BTreeMap::new();
    let mut order: Vec<u16> = Vec::new();
    let mut keep = |g: u16, order: &mut Vec<u16>| {
        if (g as usize) < glyphs && !new_id.contains_key(&g) {
            new_id.insert(g, order.len() as u16);
            order.push(g);
        }
    };
    keep(0, &mut order);
    let mut map: Vec<(char, u16)> = Vec::new();
    for &c in chars {
        if let Some(g) = face.glyph_index(c).filter(|g| g.0 != 0) {
            keep(g.0, &mut order);
            map.push((c, g.0));
        }
    }
    let mut i = 0;
    while i < order.len() {
        for part in components(glyph_data(order[i] as usize)).into_iter().map(|(_, g)| g) {
            keep(part, &mut order);
        }
        i += 1;
    }

    // Outlines (composite glyphs pointing at the new ids) and their offsets.
    let mut new_glyf: Vec<u8> = Vec::new();
    let mut new_loca: Vec<u8> = Vec::new();
    for &g in &order {
        new_loca.extend((new_glyf.len() as u32).to_be_bytes());
        let mut data = glyph_data(g as usize).to_vec();
        for (at, part) in components(&data) {
            put_u16(&mut data, at, new_id.get(&part).copied().unwrap_or(0));
        }
        new_glyf.extend(&data);
        while !new_glyf.len().is_multiple_of(4) {
            new_glyf.push(0);
        }
    }
    new_loca.extend((new_glyf.len() as u32).to_be_bytes());

    // Metrics: one advance and side bearing per glyph.
    let mut new_hmtx = Vec::with_capacity(order.len() * 4);
    for &g in &order {
        let g = g as usize;
        let (advance, lsb) = if g < metrics {
            (u16_at(hmtx, g * 4).unwrap_or(0), u16_at(hmtx, g * 4 + 2).unwrap_or(0))
        } else {
            (u16_at(hmtx, (metrics - 1) * 4).unwrap_or(0), u16_at(hmtx, metrics * 4 + (g - metrics) * 2).unwrap_or(0))
        };
        new_hmtx.extend(advance.to_be_bytes());
        new_hmtx.extend(lsb.to_be_bytes());
    }

    let mut new_head = head.to_vec();
    put_u32(&mut new_head, 8, 0); // checkSumAdjustment, set at the end
    put_u16(&mut new_head, 50, 1); // long offsets
    let mut new_maxp = maxp.to_vec();
    put_u16(&mut new_maxp, 4, order.len() as u16);
    let mut new_hhea = hhea.to_vec();
    put_u16(&mut new_hhea, 34, order.len() as u16);
    // post version 3: no glyph names.
    let mut new_post = table(b"post").map(|p| p.get(..32).unwrap_or(p).to_vec()).unwrap_or_default();
    new_post.resize(32, 0);
    put_u32(&mut new_post, 0, 0x0003_0000);
    let mapped: Vec<(char, u16)> = map.iter().map(|&(c, g)| (c, new_id[&g])).collect();

    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"cmap", cmap(&mapped)),
        (*b"glyf", new_glyf),
        (*b"head", new_head),
        (*b"hhea", new_hhea),
        (*b"hmtx", new_hmtx),
        (*b"loca", new_loca),
        (*b"maxp", new_maxp),
        (*b"post", new_post),
    ];
    for tag in [b"OS/2", b"name", b"cvt ", b"fpgm", b"prep", b"gasp"] {
        if let Some(t) = table(tag) {
            tables.push((*tag, t.to_vec()));
        }
    }
    Ok(write_font(tables))
}

/// The component glyphs of a composite glyph: (byte offset of the glyph id, id).
fn components(glyph: &[u8]) -> Vec<(usize, u16)> {
    const WORDS: u16 = 0x0001;
    const SCALE: u16 = 0x0008;
    const MORE: u16 = 0x0020;
    const XY_SCALE: u16 = 0x0040;
    const TWO_BY_TWO: u16 = 0x0080;
    let mut out = Vec::new();
    // A composite glyph has a negative number of contours.
    if glyph.len() < 10 || (u16_at(glyph, 0).unwrap_or(0) as i16) >= 0 {
        return out;
    }
    let mut at = 10;
    while let (Some(flags), Some(id)) = (u16_at(glyph, at), u16_at(glyph, at + 2)) {
        out.push((at + 2, id));
        at += 4 + if flags & WORDS != 0 { 4 } else { 2 };
        at += if flags & SCALE != 0 {
            2
        } else if flags & XY_SCALE != 0 {
            4
        } else if flags & TWO_BY_TWO != 0 {
            8
        } else {
            0
        };
        if flags & MORE == 0 {
            break;
        }
    }
    out
}

/// A character map with format 12 (all of Unicode) and format 4 (the BMP) subtables.
fn cmap(map: &[(char, u16)]) -> Vec<u8> {
    let mut sorted: Vec<(u32, u16)> = map.iter().map(|&(c, g)| (c as u32, g)).collect();
    sorted.sort();
    sorted.dedup_by_key(|e| e.0);
    // Format 12: one group per run of consecutive characters and glyphs.
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for &(c, g) in &sorted {
        match groups.last_mut() {
            Some((start, end, glyph)) if *end + 1 == c && *glyph + (c - *start) == g as u32 => *end = c,
            _ => groups.push((c, c, g as u32)),
        }
    }
    let mut f12 = Vec::new();
    f12.extend(12u16.to_be_bytes());
    f12.extend(0u16.to_be_bytes());
    f12.extend((16 + 12 * groups.len() as u32).to_be_bytes());
    f12.extend(0u32.to_be_bytes());
    f12.extend((groups.len() as u32).to_be_bytes());
    for (start, end, glyph) in &groups {
        f12.extend(start.to_be_bytes());
        f12.extend(end.to_be_bytes());
        f12.extend(glyph.to_be_bytes());
    }
    // Format 4: one segment per BMP character, then the closing 0xFFFF segment.
    let bmp: Vec<(u16, u16)> = sorted.iter().filter(|e| e.0 < 0xFFFF).map(|&(c, g)| (c as u16, g)).collect();
    let segs = bmp.len() + 1;
    let pow = (segs as u16).checked_next_power_of_two().map_or(0x8000, |p| if p as usize > segs { p / 2 } else { p });
    let search = 2 * pow;
    let mut f4 = Vec::new();
    f4.extend(4u16.to_be_bytes());
    f4.extend(((16 + 8 * segs) as u16).to_be_bytes());
    f4.extend(0u16.to_be_bytes());
    f4.extend(((2 * segs) as u16).to_be_bytes());
    f4.extend(search.to_be_bytes());
    f4.extend((pow.trailing_zeros() as u16).to_be_bytes());
    f4.extend(((2 * segs) as u16).wrapping_sub(search).to_be_bytes());
    for &(c, _) in &bmp {
        f4.extend(c.to_be_bytes());
    }
    f4.extend(0xFFFFu16.to_be_bytes());
    f4.extend(0u16.to_be_bytes()); // reserved
    for &(c, _) in &bmp {
        f4.extend(c.to_be_bytes());
    }
    f4.extend(0xFFFFu16.to_be_bytes());
    for &(c, g) in &bmp {
        f4.extend(g.wrapping_sub(c).to_be_bytes());
    }
    f4.extend(1u16.to_be_bytes());
    for _ in 0..segs {
        f4.extend(0u16.to_be_bytes());
    }
    let mut out = Vec::new();
    out.extend(0u16.to_be_bytes());
    out.extend(2u16.to_be_bytes());
    let first = 4 + 2 * 8;
    for (encoding, at) in [(1u16, first), (10u16, first + f4.len())] {
        out.extend(3u16.to_be_bytes());
        out.extend(encoding.to_be_bytes());
        out.extend((at as u32).to_be_bytes());
    }
    out.extend(f4);
    out.extend(f12);
    out
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, c| {
        let mut word = [0u8; 4];
        word[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// A TrueType file from its tables.
fn write_font(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let n = tables.len() as u16;
    let pow = 1u16 << (15 - n.leading_zeros());
    let mut out = Vec::new();
    out.extend(0x0001_0000u32.to_be_bytes());
    out.extend(n.to_be_bytes());
    out.extend((pow * 16).to_be_bytes());
    out.extend((pow.trailing_zeros() as u16).to_be_bytes());
    out.extend((n * 16 - pow * 16).to_be_bytes());
    let mut at = 12 + 16 * tables.len();
    let mut head_at = None;
    for (tag, data) in &tables {
        out.extend(tag);
        out.extend(checksum(data).to_be_bytes());
        out.extend((at as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        if tag == b"head" {
            head_at = Some(at);
        }
        at += data.len().div_ceil(4) * 4;
    }
    for (_, data) in &tables {
        out.extend(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    if let Some(h) = head_at {
        let adjust = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
        put_u32(&mut out, h + 8, adjust);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subset_keeps_the_characters_and_is_small() {
        let chars: BTreeSet<char> = "Zażółć gęślą jaźń Ωμέγα Привет äöü".chars().collect();
        let data = subset(crate::fonts::REGULAR, 0, &chars).unwrap();
        assert!(data.len() < 30_000, "{} bytes", data.len());
        let face = Face::parse(&data, 0).unwrap();
        for c in chars.iter().filter(|c| !c.is_whitespace()) {
            let g = face.glyph_index(*c).unwrap_or_else(|| panic!("{c} missing"));
            let original = Face::parse(crate::fonts::REGULAR, 0).unwrap();
            let og = original.glyph_index(*c).unwrap();
            assert_eq!(face.glyph_hor_advance(g), original.glyph_hor_advance(og), "{c}: same width");
            assert_eq!(face.glyph_bounding_box(g), original.glyph_bounding_box(og), "{c}: same outline");
        }
        assert!(face.glyph_index('x').is_none(), "nothing else");
    }

    #[test]
    fn composite_glyphs_keep_their_parts() {
        // Accented letters are often built from a base letter and an accent.
        let original = Face::parse(crate::fonts::REGULAR, 0).unwrap();
        let composite = "äöüéèçñåÅ".chars().find(|&c| {
            let g = original.glyph_index(c).unwrap();
            let raw = original.raw_face();
            let (loca, glyf) =
                (raw.table(Tag::from_bytes(b"loca")).unwrap(), raw.table(Tag::from_bytes(b"glyf")).unwrap());
            let head = raw.table(Tag::from_bytes(b"head")).unwrap();
            let long = u16_at(head, 50) == Some(1);
            let at = |i: usize| {
                if long { u32_at(loca, i * 4).unwrap() as usize } else { u16_at(loca, i * 2).unwrap() as usize * 2 }
            };
            !components(&glyf[at(g.0 as usize)..at(g.0 as usize + 1)]).is_empty()
        });
        let Some(c) = composite else { return };
        let data = subset(crate::fonts::REGULAR, 0, &[c].into_iter().collect()).unwrap();
        let face = Face::parse(&data, 0).unwrap();
        let g = face.glyph_index(c).unwrap();
        assert_eq!(face.glyph_bounding_box(g), original.glyph_bounding_box(original.glyph_index(c).unwrap()));
    }
}
