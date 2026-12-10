//! Text normalisation for identity keys and sorting.
//!
//! * [`norm`] — NFC, trimmed, inner whitespace collapsed. Applied to every stored name.
//! * [`name_key`] — case-folded identity key used to merge "The Beatles" and
//!   "the beatles " into one artist within a provider.
//! * [`sort_key`] — key for ordering lists: case-folded, diacritics removed,
//!   leading articles moved out of the way ("The Beatles" sorts under B).

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Leading articles ignored when sorting (configurable later via settings).
pub const DEFAULT_ARTICLES: &[&str] = &[
    "the", "a", "an", "le", "la", "les", "il", "lo", "gli", "der", "die", "das", "el", "los", "las",
];

/// NFC, trim, collapse internal whitespace.
pub fn norm(s: &str) -> String {
    let nfc: String = s.nfc().collect();
    nfc.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fold(s: &str) -> String {
    norm(s).to_lowercase()
}

/// Removes diacritics and spells out letters that have no decomposition
/// ("Søren" sorts with "Soren", "Straße" with "Strasse").
fn strip_marks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.nfd().filter(|c| !is_combining_mark(*c)) {
        match c {
            'ø' => out.push('o'),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ß' => out.push_str("ss"),
            'đ' | 'ð' => out.push('d'),
            'ł' => out.push('l'),
            'þ' => out.push_str("th"),
            'ı' => out.push('i'),
            c => out.push(c),
        }
    }
    out.nfc().collect()
}

/// Drops leading punctuation ("...I Care", "(What's the Story)", "'Til")
/// unless nothing would be left.
fn trim_leading_punctuation(s: &str) -> &str {
    let t = s.trim_start_matches(|c: char| !c.is_alphanumeric());
    if t.is_empty() { s } else { t }
}

/// Identity key: normalised and lower-cased (diacritics are kept, since
/// "Bjork" and "Björk" may genuinely differ).
pub fn name_key(s: &str) -> String {
    fold(s)
}

/// Sort key: lower-cased, diacritics removed, leading article dropped.
pub fn sort_key(s: &str) -> String {
    sort_key_with(s, DEFAULT_ARTICLES)
}

pub fn sort_key_with(s: &str, articles: &[&str]) -> String {
    let folded = strip_marks(trim_leading_punctuation(&fold(s)));
    for a in articles {
        if let Some(rest) = folded.strip_prefix(a)
            && let Some(rest) = rest.strip_prefix(' ')
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
        // Elided articles: "l'amour" → "amour".
        if a.len() == 2
            && a.ends_with(['e', 'a'])
            && let Some(rest) = folded.strip_prefix(&format!("{}'", &a[..1]))
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    folded
}

/// Album identity within a provider: album title + album artists + an
/// optional discriminator (folder, MusicBrainz release ID, version), per the
/// "split albums by" option (spec A01 §3.1).
pub fn album_key(title: &str, album_artists: &[String], discriminator: Option<&str>) -> String {
    let mut artists: Vec<String> = album_artists.iter().map(|a| name_key(a)).collect();
    artists.sort();
    artists.dedup();
    let mut k = format!("{}\u{1f}{}", name_key(title), artists.join("\u{1e}"));
    if let Some(d) = discriminator.filter(|d| !d.is_empty()) {
        k.push('\u{1f}');
        k.push_str(&norm(d));
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_collapses_whitespace_and_composes() {
        assert_eq!(norm("  Bjo\u{308}rk   Live \t"), "Björk Live");
    }

    #[test]
    fn name_key_merges_case_and_spacing_only() {
        assert_eq!(name_key("The  Beatles "), name_key("the beatles"));
        assert_ne!(name_key("Björk"), name_key("Bjork"));
    }

    #[test]
    fn sort_key_drops_articles_and_marks() {
        assert_eq!(sort_key("The Beatles"), "beatles");
        assert_eq!(sort_key("Édith Piaf"), "edith piaf");
        assert_eq!(sort_key("L'Amour"), "amour");
        assert_eq!(sort_key("The"), "the", "a bare article is kept");
        assert_eq!(sort_key("Theory of a Deadman"), "theory of a deadman");
        assert_eq!(sort_key("Søren Bebe Trio"), "soren bebe trio");
        assert_eq!(sort_key("Straße"), "strasse");
        assert_eq!(
            sort_key("...I Care Because You Do"),
            "i care because you do"
        );
        assert_eq!(sort_key("…I Care Because You Do"), "i care because you do");
        assert_eq!(sort_key("♡"), "♡", "symbol-only titles keep their key");
    }

    #[test]
    fn album_key_ignores_artist_order_and_case() {
        let a = album_key("Abbey Road", &["The Beatles".into(), "X".into()], None);
        let b = album_key("abbey road", &["x".into(), "the beatles".into()], None);
        assert_eq!(a, b);
        assert_ne!(
            a,
            album_key(
                "Abbey Road",
                &["The Beatles".into(), "X".into()],
                Some("/music/2019 remaster")
            )
        );
    }
}
