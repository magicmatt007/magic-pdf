//! Installed fonts: finding the one a PDF's font names, for writing text in it.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// The family a PDF font name stands for, as installed fonts call it, and whether
/// the name says bold or italic. "ABCDEF+TimesNewRomanPS-BoldItalicMT" →
/// ("Times New Roman", bold, italic).
pub fn family_of(pdf_name: &str) -> (String, bool, bool) {
    // A subset's name starts with six capitals and "+".
    let name = match pdf_name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.chars().all(|c| c.is_ascii_uppercase()) => rest,
        _ => pdf_name,
    };
    let (family, style) = name.split_once(['-', ',']).unwrap_or((name, ""));
    let lower = name.to_lowercase();
    let bold = ["bold", "black", "heavy", "semibold", "demi"].iter().any(|w| lower.contains(w));
    let italic = lower.contains("italic") || lower.contains("oblique");
    let _ = style;
    let mut family = family.to_string();
    for suffix in ["PSMT", "MT", "PS"] {
        if family.len() > suffix.len() + 2
            && let Some(f) = family.strip_suffix(suffix)
        {
            family = f.to_string();
            break;
        }
    }
    // Words from the capitals: "TimesNewRoman" → "Times New Roman" ("SegoeUI" →
    // "Segoe UI").
    let mut spaced = String::new();
    let chars: Vec<char> = family.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0
            && c.is_uppercase()
            && (chars[i - 1].is_lowercase()
                || chars.get(i + 1).is_some_and(|n| n.is_lowercase()) && chars[i - 1].is_uppercase())
        {
            spaced.push(' ');
        }
        spaced.push(c);
    }
    (spaced, bold, italic)
}

/// For a PDF font name like a standard PDF font's (Helvetica, Times, Courier and
/// the Windows fonts they stand in for), installed families that look like it.
pub fn standard_alternatives(pdf_name: &str) -> &'static [&'static str] {
    alternatives(&family_of(pdf_name).0)
}

fn alternatives(family: &str) -> &'static [&'static str] {
    match family.to_lowercase().as_str() {
        "helvetica" | "arial" => &["Arial", "Helvetica", "Liberation Sans", "Nimbus Sans", "Arimo"],
        "times" | "times roman" | "times new roman" => {
            &["Times New Roman", "Times", "Liberation Serif", "Nimbus Roman", "Tinos"]
        }
        "courier" | "courier new" => &["Courier New", "Courier", "Liberation Mono", "Nimbus Mono PS", "Cousine"],
        _ => &[],
    }
}

/// An installed font file: its bytes and the face in it.
pub struct InstalledFont {
    pub path: PathBuf,
    pub index: u32,
}

fn collection() -> &'static Mutex<fontique::Collection> {
    static COLLECTION: OnceLock<Mutex<fontique::Collection>> = OnceLock::new();
    COLLECTION.get_or_init(|| {
        Mutex::new(fontique::Collection::new(fontique::CollectionOptions { shared: false, system_fonts: true }))
    })
}

/// The installed face of the family the PDF font `pdf_name` names, closest to its
/// weight and slant (`bold`/`italic` from the font's own flags as well).
pub fn find(pdf_name: &str, bold: bool, italic: bool) -> Option<InstalledFont> {
    let (family, name_bold, name_italic) = family_of(pdf_name);
    let (bold, italic) = (bold || name_bold, italic || name_italic);
    let mut collection = collection().lock().ok()?;
    let mut names = vec![family.clone(), family.replace(' ', "")];
    names.extend(alternatives(&family).iter().map(|s| s.to_string()));
    let info = names.iter().find_map(|n| collection.family_by_name(n))?;
    let want = if bold { 700.0 } else { 400.0 };
    let font = info.fonts().iter().min_by(|a, b| {
        let score = |f: &fontique::FontInfo| {
            let slanted = !matches!(f.style(), fontique::FontStyle::Normal);
            (f.weight().value() - want).abs() + if slanted != italic { 1000.0 } else { 0.0 }
        };
        score(a).total_cmp(&score(b))
    })?;
    match font.source().kind() {
        fontique::SourceKind::Path(p) => Some(InstalledFont { path: p.to_path_buf(), index: font.index() }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helvetica_finds_an_installed_lookalike_in_the_right_weight() {
        // Only where one is installed (Arial, Liberation Sans, ...).
        let Some(regular) = find("Helvetica", false, false) else { return };
        let bold = find("ABCDEF+Helvetica-Bold", false, false).expect("bold too");
        let weight = |f: &InstalledFont| {
            let data = std::fs::read(&f.path).unwrap();
            ttf_parser::Face::parse(&data, f.index).unwrap().weight().to_number()
        };
        assert!(weight(&regular) < 600 && weight(&bold) >= 600, "{:?} {:?}", regular.path, bold.path);
    }

    #[test]
    fn pdf_font_names_give_installed_family_names() {
        assert_eq!(family_of("ABCDEF+TimesNewRomanPS-BoldItalicMT"), ("Times New Roman".into(), true, true));
        assert_eq!(family_of("ArialMT"), ("Arial".into(), false, false));
        assert_eq!(family_of("Arial-BoldMT"), ("Arial".into(), true, false));
        assert_eq!(family_of("QWERTY+Calibri-Light"), ("Calibri".into(), false, false));
        assert_eq!(family_of("SegoeUI-Semibold"), ("Segoe UI".into(), true, false));
        assert_eq!(family_of("Helvetica-Oblique"), ("Helvetica".into(), false, true));
        assert_eq!(family_of("ArialNarrow,Bold"), ("Arial Narrow".into(), true, false));
    }
}
