//! Find quoted passages in extracted text. Quotes and texts are compared in the normalized
//! form of [crate::text], and a passage is always given in bytes of the original text.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::clock::Timeout;
use crate::text::{normalize, walk};

/// Version of these rules together with those of [crate::text]. A change to either needs
/// a new version, because results already recorded keep theirs.
pub const MATCHER: &str = "1";

/// The most passages this matcher version reports for one quote.
pub const CANDIDATES: usize = 5;

/// Find where each quote occurs in a text, up to `limit` places per quote. Occurrences
/// may overlap. A blank quote occurs nowhere.
///
/// The text is normalized once for all quotes. A place covers whole characters of the
/// original, so it can begin before the quote where one character stands for several.
///
/// # Arguments
///
/// * `text` - The extracted text.
/// * `quotes` - What to look for.
/// * `limit` - The most places to report for one quote.
/// * `check` - Called before each pass over the text, to stop work nobody waits for.
///
/// # Errors
///
/// Returns the Timeout of `check`.
///
/// # Examples
///
/// ```
/// use tuskdb_common::anchoring::find;
///
/// let text = "We target 450\nWh/kg cells.";
/// let found = find(text, &["450 Wh/kg", "500 Wh/kg"], 2, || Ok(()));
/// assert_eq!(found, Ok(vec![vec![10..19], vec![]]));
/// ```
pub fn find(
    text: &str,
    quotes: &[&str],
    limit: usize,
    check: impl Fn() -> Result<(), Timeout>,
) -> Result<Vec<Vec<Range<usize>>>, Timeout> {
    check()?;
    let normal = normalize(text);
    let mut found = Vec::with_capacity(quotes.len());
    for quote in quotes {
        check()?;
        found.push(places(&normal, normalize(quote).trim(), limit));
    }
    check()?;
    let bounds = found.iter().flatten();
    let mut starts: BTreeMap<_, _> = bounds.clone().map(|place| (place.start, 0)).collect();
    let mut ends: BTreeMap<_, _> = bounds.map(|place| (place.end, 0)).collect();
    let mut position = 0;
    walk(text, |c, origin| {
        if let Some(start) = starts.get_mut(&position) {
            *start = origin.start;
        }
        position += c.len_utf8();
        if let Some(end) = ends.get_mut(&position) {
            *end = origin.end;
        }
    });
    let original = |places: Vec<Range<usize>>| {
        let places = places.into_iter();
        let mut places: Vec<_> = places
            .map(|place| starts[&place.start]..ends[&place.end])
            .collect();
        places.dedup();
        places
    };
    Ok(found.into_iter().map(original).collect())
}

fn places(text: &str, quote: &str, limit: usize) -> Vec<Range<usize>> {
    let mut places = Vec::new();
    let mut from = 0;
    let Some(first) = quote.chars().next() else {
        return places;
    };
    while places.len() < limit
        && let Some(offset) = text[from..].find(quote)
    {
        let start = from + offset;
        places.push(start..start + quote.len());
        from = start + first.len_utf8();
    }
    places
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // Places are ranges, not their contents.
mod tests {
    use super::*;

    fn all(text: &str, quotes: &[&str], limit: usize) -> Vec<Vec<Range<usize>>> {
        find(text, quotes, limit, || Ok(())).expect("no deadline")
    }

    fn passages<'a>(text: &'a str, quote: &str) -> Vec<&'a str> {
        let places = all(text, &[quote], 10).remove(0);
        places.into_iter().map(|place| &text[place]).collect()
    }

    #[test]
    fn a_passage_is_the_original_text() {
        let text = "The e\u{fb03}cient \u{201c}solid\u{201d} bat-\n  teries\u{a0} reach\r\n450 \u{2014} soon.";
        for (quote, passage) in [
            (
                "efficient \"solid\"",
                "e\u{fb03}cient \u{201c}solid\u{201d}",
            ),
            (" batteries reach 450 ", "bat-\n  teries\u{a0} reach\r\n450"),
            ("450 - soon", "450 \u{2014} soon"),
            // A ligature is one character, so the passage takes all of it.
            ("icient", "\u{fb03}cient"),
        ] {
            assert_eq!(passages(text, quote), [passage], "{quote}");
        }
        for quote in ["", "  ", "Efficient", "bat teries"] {
            assert!(passages(text, quote).is_empty(), "{quote}");
        }
    }

    #[test]
    fn every_place_counts_up_to_the_limit() {
        assert_eq!(
            all("aaaa", &["aa", "aaaa", "b"], 9),
            [vec![0..2, 1..3, 2..4], vec![0..4], vec![]]
        );
        assert_eq!(all("aaaa", &["a"], 2), [vec![0..1, 1..2]]);
        // Three normalized dots come from one character, which is one place.
        assert_eq!(all("so\u{2026}", &["."], 9), [vec![2..5]]);
    }

    #[test]
    fn a_search_stops_between_quotes() {
        let checks = std::cell::Cell::new(0);
        let check = || {
            checks.set(checks.get() + 1);
            if checks.get() > 3 {
                Err(Timeout)
            } else {
                Ok(())
            }
        };
        assert_eq!(find("text", &["t"; 1000], 1, check), Err(Timeout));
        assert_eq!(checks.get(), 4);
    }
}
