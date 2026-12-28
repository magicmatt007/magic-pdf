//! User interface translations. Texts are written in English in the code and looked
//! up with [`t`]; texts with values use `{name}` placeholders and [`tf`].

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

mod de;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En = 0,
    De = 1,
}

static LANG: AtomicU8 = AtomicU8::new(0);

/// Languages for the settings: (setting value, name in that language).
pub const CHOICES: [(&str, &str); 3] = [("auto", "System"), ("en", "English"), ("de", "Deutsch")];

/// Sets the language from the setting ("auto", "en", "de").
pub fn set_language(setting: &str) {
    // Debug aid: MAGIC_PDF_LANG=de|en overrides the setting.
    let forced = std::env::var("MAGIC_PDF_LANG").ok();
    let lang = match forced.as_deref().unwrap_or(setting) {
        "de" => Lang::De,
        "en" => Lang::En,
        _ => detect(),
    };
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn language() -> Lang {
    if LANG.load(Ordering::Relaxed) == Lang::De as u8 { Lang::De } else { Lang::En }
}

/// The system language, if magic-pdf speaks it.
fn detect() -> Lang {
    let locale = sys_locale::get_locale().unwrap_or_default().to_lowercase();
    if locale.starts_with("de") { Lang::De } else { Lang::En }
}

fn german() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| de::TEXTS.iter().copied().collect())
}

/// The text in the current language (the English text if there is no translation).
pub fn t(s: &'static str) -> &'static str {
    translate(language(), s)
}

fn translate(lang: Lang, s: &'static str) -> &'static str {
    match lang {
        Lang::En => s,
        Lang::De => german().get(s).copied().unwrap_or(s),
    }
}

/// Translates `s` and fills in `{name}` placeholders.
pub fn tf(s: &'static str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    fill(t(s), args)
}

/// Fills in the placeholders in one pass over `s`, so braces in a value (a file name,
/// an error message) are not taken for placeholders.
fn fill(s: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let value = after
            .find('}')
            .and_then(|close| args.iter().find(|(name, _)| *name == &after[..close]).map(|(_, v)| (close, v)));
        match value {
            Some((close, v)) => {
                out.push_str(&v.to_string());
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_texts_keep_their_placeholders_and_shortcuts() {
        let placeholders = |s: &str| {
            let mut v: Vec<String> =
                s.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|(n, _)| n.to_string()).collect();
            v.sort();
            v
        };
        for (en, de) in de::TEXTS {
            assert_eq!(placeholders(en), placeholders(de), "{en:?} → {de:?}");
            assert_eq!(en.contains('\t'), de.contains('\t'), "shortcut column: {en:?}");
            if let Some((_, key)) = en.split_once('\t') {
                assert!(de.ends_with(key), "same shortcut: {en:?} → {de:?}");
            }
            assert!(!de.is_empty(), "{en:?}");
        }
        let mut seen = std::collections::HashSet::new();
        for (en, _) in de::TEXTS {
            assert!(seen.insert(en), "duplicate entry {en:?}");
        }
    }

    /// Every text the code passes to `t`/`tf` has a German translation.
    #[test]
    fn every_ui_text_is_translated() {
        fn scan(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    scan(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.to_string_lossy().contains("i18n") {
                    let src = std::fs::read_to_string(&p).unwrap();
                    let b = src.as_bytes();
                    for (i, _) in src.match_indices('(') {
                        // `t("…")` or `tf("…")`, not some other function; the text may
                        // start on the next line (as rustfmt puts long ones).
                        let start = match (i >= 2 && &b[i - 2..i] == b"tf", i >= 1 && b[i - 1] == b't') {
                            (true, _) => i - 2,
                            (false, true) => i - 1,
                            _ => continue,
                        };
                        if start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_') {
                            continue;
                        }
                        let after = &src[i + 1..];
                        let skipped = after.len() - after.trim_start().len();
                        if !after[skipped..].starts_with('"') {
                            continue;
                        }
                        let rest = &src[i + 1 + skipped + 1..];
                        let mut end = 0;
                        let mut escaped = false;
                        for (j, c) in rest.char_indices() {
                            if c == '"' && !escaped {
                                end = j;
                                break;
                            }
                            escaped = c == '\\' && !escaped;
                        }
                        let text = rest[..end].replace("\\t", "\t").replace("\\n", "\n").replace("\\\"", "\"");
                        out.push((text, p.display().to_string()));
                    }
                }
            }
        }
        let mut found = Vec::new();
        scan(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        assert!(found.len() > 200, "found {}", found.len());
        let german: std::collections::HashSet<&str> = de::TEXTS.iter().map(|(en, _)| *en).collect();
        let missing: Vec<_> = found.iter().filter(|(s, _)| !german.contains(s.as_str())).collect();
        assert!(missing.is_empty(), "texts without German translation: {missing:#?}");
    }

    /// English-looking texts in the code that bypass `t`/`tf` and have no German entry
    /// (a text can also be translated where it is shown, e.g. `t(label)`, if it has an
    /// entry). Catches labels passed to egui directly, which the test above cannot see.
    #[test]
    fn no_untranslated_ui_texts() {
        // Literals that are not shown to users, or are the same in every language.
        const NOT_UI: &[&str] =
            &["Name", "Content", "Description", "Deutsch", "Ctrl", "Accept: application/vnd.github+json"];
        const NOT_UI_LINES: &[&str] = &[
            "log::",
            "eprintln!",
            "println!",
            "expect(",
            "assert",
            "panic!",
            "anyhow!",
            "bail!",
            "context(",
            "unreachable!",
        ];
        fn looks_like_ui_text(s: &str) -> bool {
            let word: String = s.chars().take_while(char::is_ascii_alphabetic).collect();
            let mut chars = word.chars();
            let capitalised =
                chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_lowercase());
            if !capitalised || word.len() < 3 {
                return false;
            }
            let rest = &s[word.len()..];
            matches!(rest, "" | "." | "…")
                || (rest.starts_with([' ', ',', ':'])
                    && rest.trim_start_matches([' ', ',', ':']).starts_with(|c: char| c.is_ascii_alphabetic()))
        }
        fn literals(line: &str) -> Vec<(usize, String)> {
            let (b, mut out, mut i) = (line.as_bytes(), Vec::new(), 0);
            while i < b.len() {
                match b[i] {
                    // A char literal such as '"' or '\''.
                    b'\'' if b.get(i + 2) == Some(&b'\'') => i += 3,
                    b'\'' if b.get(i + 1) == Some(&b'\\') => i += line[i + 2..].find('\'').map_or(b.len(), |j| j + 3),
                    b'"' => {
                        let (start, mut j, mut escaped) = (i, i + 1, false);
                        while j < b.len() && (b[j] != b'"' || escaped) {
                            escaped = b[j] == b'\\' && !escaped;
                            j += 1;
                        }
                        out.push((start, line[start + 1..j.min(b.len())].to_string()));
                        i = j + 1;
                    }
                    _ => i += 1,
                }
            }
            out
        }
        fn scan(dir: &std::path::Path, german: &std::collections::HashSet<&str>, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                let name = p.to_string_lossy().to_string();
                if p.is_dir() {
                    // The engine's texts are errors, logged or wrapped in translated messages.
                    if !name.ends_with("engine") && !name.ends_with("i18n") {
                        scan(&p, german, out);
                    }
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") || name.ends_with("i18n.rs") {
                    continue;
                }
                let src = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
                // Up to the test module (single test-only lines come before it).
                let code = src.split("\n#[cfg(test)]\nmod ").next().unwrap_or_default();
                for (n, line) in code.lines().enumerate() {
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("//")
                        || trimmed.starts_with("#[")
                        || NOT_UI_LINES.iter().any(|m| line.contains(m))
                    {
                        continue;
                    }
                    for (at, text) in literals(line) {
                        let before = line[..at].trim_end();
                        let wrapped = before.ends_with("t(") && !before.ends_with("_t(") || before.ends_with("tf(");
                        // Texts with a German entry may be translated where they are used,
                        // but not when they are drawn right here.
                        let drawn = ["ui.label(", "ui.strong(", "ui.weak(", "slider_field("]
                            .iter()
                            .any(|c| before.contains(c) && !before.contains("t(if "));
                        if !wrapped
                            && looks_like_ui_text(&text)
                            && (drawn || !german.contains(text.as_str()))
                            && !NOT_UI.contains(&text.as_str())
                        {
                            out.push(format!("{name}:{}: {text:?}", n + 1));
                        }
                    }
                }
            }
        }
        let german: std::collections::HashSet<&str> = de::TEXTS.iter().map(|(en, _)| *en).collect();
        let mut found = Vec::new();
        scan(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &german, &mut found);
        assert!(
            found.is_empty(),
            "texts shown without translation (wrap them in t() and add a German entry): {found:#?}"
        );
    }

    /// The engine's error messages reach users: texts on lines that make an error
    /// go through `t`/`tf` too.
    #[test]
    fn engine_errors_are_translated() {
        const ERROR_MARKERS: &[&str] =
            &["Err(", "error(", "ok_or", "map_err", "unknown(", "Problem::Invalid(", "errors.push(", "Error {"];
        fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    files(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut paths = Vec::new();
        files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/engine"), &mut paths);
        let mut found = Vec::new();
        for p in paths {
            let src = std::fs::read_to_string(&p).unwrap();
            // Leave out test modules (they end at a closing brace in column 0).
            let mut in_test = false;
            let lines: Vec<&str> = src
                .lines()
                .map(|l| {
                    if l.starts_with("#[cfg(") && l.contains("test") {
                        in_test = true;
                    } else if in_test && l == "}" {
                        in_test = false;
                        return "";
                    }
                    if in_test { "" } else { l }
                })
                .collect();
            for (n, line) in lines.iter().enumerate() {
                let near = |l: &str| ERROR_MARKERS.iter().any(|m| l.contains(m)) && !l.contains("log::");
                let logged = |l: &str| l.contains("log::");
                if !(near(line) || n > 0 && near(lines[n - 1]))
                    || line.trim_start().starts_with("//")
                    || logged(line)
                    || n > 0 && logged(lines[n - 1])
                {
                    continue;
                }
                let mut rest = *line;
                while let Some(start) = rest.find('"') {
                    let before = rest[..start].trim_end();
                    let after = &rest[start + 1..];
                    let Some(end) = after.find('"') else { break };
                    let text = &after[..end];
                    rest = &after[end + 1..];
                    let words =
                        text.split_whitespace().filter(|w| w.chars().filter(char::is_ascii_alphabetic).count() >= 3);
                    let wrapped = before.ends_with("t(") || before.ends_with("tf(");
                    let prev_wrapped = n > 0 && before.is_empty() && {
                        let p = lines[n - 1].trim_end();
                        p.ends_with("t(") || p.ends_with("tf(")
                    };
                    if words.count() >= 2 && !wrapped && !prev_wrapped {
                        found.push(format!("{}:{}: {text:?}", p.display(), n + 1));
                    }
                }
            }
        }
        assert!(found.is_empty(), "engine messages not translated: {found:#?}");
    }

    #[test]
    fn lookup_and_placeholders() {
        // Without switching the language: other tests run at the same time and read
        // English texts.
        assert_eq!(translate(Lang::De, "Open…\tCtrl+O"), "Öffnen…\tCtrl+O");
        assert_eq!(translate(Lang::De, "not translated"), "not translated");
        let page = "Page {page} of {pages}";
        let args: &[(&str, &dyn std::fmt::Display)] = &[("page", &3), ("pages", &10)];
        assert_eq!(fill(translate(Lang::De, page), args), "Seite 3 von 10");
        assert_eq!(fill(translate(Lang::En, page), args), "Page 3 of 10");
    }

    /// Values are put in as they are: braces in a file name or an error message are
    /// not taken for placeholders of the text.
    #[test]
    fn values_with_braces_are_not_filled_in_again() {
        let args: &[(&str, &dyn std::fmt::Display)] = &[("na", &"draft {nb}.pdf"), ("nb", &"final.pdf")];
        assert_eq!(fill("Comparing {na} ↔ {nb}", args), "Comparing draft {nb}.pdf ↔ final.pdf");
        let args: &[(&str, &dyn std::fmt::Display)] = &[("e", &"bad token {file}"), ("file", &"a.pdf")];
        assert_eq!(fill("Saving {file} failed: {e}", args), "Saving a.pdf failed: bad token {file}");
        // Unknown placeholders and lone braces stay as they are.
        assert_eq!(fill("{x} {n} {", &[("n", &2)]), "{x} 2 {");
    }
}
