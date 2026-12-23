//! One normalization for block hashes and quotes, so that text extraction and formatting
//! do not change what a passage is. Changing a rule changes stored hashes.

use std::ops::Range;

use sha2::{Digest, Sha256};
use unicode_normalization::char::{canonical_combining_class, decompose_compatible};
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfkc_quick};

/// Return the normalized form of a passage: soft hyphens removed, a word split by a hyphen
/// at a line end joined, compatibility characters such as ligatures replaced, typographic
/// quotes and dashes made plain, and each run of white space made one space.
///
/// # Examples
///
/// ```
/// use tuskdb_common::text::normalize;
///
/// assert_eq!(normalize("e\u{fb03}cient  bat-\nteries \u{2013} \u{201c}450\u{201d}"),
///            "efficient batteries - \"450\"");
/// ```
pub fn normalize(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    walk(text, |c, _| result.push(c));
    result
}

/// Return the SHA-256 of the normalized form.
pub fn hash(text: &str) -> [u8; 32] {
    Sha256::digest(normalize(text)).into()
}

/// Visit the characters of the normalized form in order, each with the bytes of the
/// original that it stands for.
pub(crate) fn walk(text: &str, mut visit: impl FnMut(char, Range<usize>)) {
    let mut space: Option<Range<usize>> = None;
    let mut emit = |c: char, origin: Range<usize>| {
        if c.is_whitespace() {
            let start = space.as_ref().map_or(origin.start, |space| space.start);
            space = Some(start..origin.end);
            return;
        }
        if let Some(space) = space.take() {
            visit(' ', space);
        }
        let plain = match c {
            '\u{2018}'..='\u{201b}' => '\'',
            '\u{201c}'..='\u{201f}' => '"',
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            c => c,
        };
        visit(plain, origin);
    };
    // Compatibility composition only joins characters within one segment.
    let mut segment = String::new();
    let mut origin = 0..0;
    for (at, c) in joined(text) {
        if !segment.is_empty() && starts_segment(c) {
            segment.nfkc().for_each(|c| emit(c, origin.clone()));
            segment.clear();
        }
        if segment.is_empty() {
            origin.start = at;
        }
        segment.push(c);
        origin.end = at + c.len_utf8();
    }
    segment.nfkc().for_each(|c| emit(c, origin.clone()));
    if let Some(space) = space {
        visit(' ', space);
    }
}

// Whether nothing before this character can combine with it (UAX #15, section 9).
fn starts_segment(c: char) -> bool {
    if c.is_ascii() {
        return true;
    }
    let mut first = None;
    decompose_compatible(c, |part| _ = first.get_or_insert(part));
    first.is_none_or(|first| {
        canonical_combining_class(first) == 0
            && is_nfkc_quick(std::iter::once(first)) == IsNormalized::Yes
    })
}

// Drop soft hyphens, and a hyphen with its line break between two letters. Give each
// character that is left with its offset.
fn joined(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut rest = text;
    let mut previous = None;
    std::iter::from_fn(move || {
        loop {
            let c = rest.chars().next()?;
            let at = text.len() - rest.len();
            rest = &rest[c.len_utf8()..];
            let soft = c == '\u{ad}';
            if (soft || matches!(c, '-' | '\u{2010}'))
                && previous.is_some_and(char::is_alphabetic)
                && let Some(next) = next_line(rest)
                && next.starts_with(char::is_alphabetic)
            {
                rest = next;
                continue;
            }
            if soft {
                continue;
            }
            previous = Some(c);
            return Some((at, c));
        }
    })
}

// The start of the next line's text, if only blanks precede the line break.
fn next_line(text: &str) -> Option<&str> {
    let blank = [' ', '\t', '\r'];
    let line = text.trim_start_matches(blank).strip_prefix('\n')?;
    Some(line.trim_start_matches(blank))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_artifacts_do_not_change_a_passage() {
        let plain = "Northwind's efficient batteries - \"450 Wh/kg\"";
        for text in [
            "Northwind\u{2019}s e\u{fb03}cient batteries \u{2014} \u{201c}450 Wh/kg\u{201d}",
            "Northwind's effi\u{ad}cient bat-\r\n  teries -\n\"450\u{a0}Wh/kg\"",
            "Northwind's efficient bat\u{ad}\nteries - \"450 Wh/kg\"",
            "Northwind's  efficient\tbatteries \u{2212} \"450 Wh/kg\"",
        ] {
            assert_eq!(normalize(text), plain);
            assert_eq!(hash(text), hash(plain));
        }
    }

    #[test]
    fn different_text_stays_different() {
        for (a, b) in [
            ("450 Wh/kg", "500 Wh/kg"),
            ("Target", "target"),
            ("a b", "ab"),
            // Not a split word: digits, a blank line, or a dash.
            ("2027-\n2028", "20272028"),
            ("end-\n\nstart", "endstart"),
            ("end\u{2014}\nstart", "endstart"),
        ] {
            assert_ne!(hash(a), hash(b), "{a:?} {b:?}");
        }
    }

    #[test]
    fn segments_normalize_like_the_whole_text() {
        // Characters that compose, reorder or decompose, in pseudo-random order.
        let parts = [
            'a',
            'e',
            '\u{301}',
            '\u{323}',
            '\u{308}',
            '\u{e9}',
            '\u{fb03}',
            '\u{1100}',
            '\u{1161}',
            '\u{11a8}',
            '\u{ac00}',
            '\u{ffc2}',
            '\u{ffa1}',
            '\u{bc6}',
            '\u{bbe}',
            '\u{3099}',
            '\u{30ab}',
            '\u{ff76}',
            '\u{ff9e}',
            '\u{2126}',
            '\u{1d15e}',
            '\u{344}',
            '\u{4e2d}',
            '7',
        ];
        let mut state = 1_u32;
        for _ in 0..20_000 {
            let mut next = || {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 16) as usize
            };
            let text: String = (0..next() % 8)
                .map(|_| parts[next() % parts.len()])
                .collect();
            let whole: String = text.nfkc().collect();
            // Nothing here is a space, dash or quote, so only composition can differ.
            if !whole.contains(' ') {
                assert_eq!(normalize(&text), whole, "{text:?}");
            }
            let mut end = 0;
            walk(&text, |_, origin| {
                assert!(text.get(origin.clone()).is_some() && origin.end >= end);
                end = origin.end;
            });
            assert!(end <= text.len());
        }
    }

    #[test]
    fn normalizing_twice_changes_nothing() {
        for text in [
            "caf\u{65}\u{301} \u{fb01}n",
            " a-\nb ",
            "x\u{ad}y",
            "\u{a8}z",
            "",
        ] {
            let once = normalize(text);
            assert_eq!(normalize(&once), once);
        }
    }
}
