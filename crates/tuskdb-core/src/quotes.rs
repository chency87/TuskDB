//! Passages of a source as the interface names them: selectors for a place in a text, and
//! the proposal that pins it. The proposal a reader gets and the check a commit makes
//! both come from here, so what one returns the other accepts.

mod search;

use std::ops::Range;

use tuskdb_common::model::{EntryId, RepresentationId};
use tuskdb_contracts::v1::{Proposal, Selector, TextLayout};
use uuid::Uuid;

pub(crate) use search::{Library, Passage, Wanted};

/// Characters of context kept on each side of a passage.
const CONTEXT: usize = 32;

const FRAGMENT: &str = "FragmentSelector";
const POSITION: &str = "TextPositionSelector";
const QUOTE: &str = "TextQuoteSelector";

/// One revision of a source, written `<source>/r<number>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceRevision {
    /// Source entry.
    pub source: EntryId,
    /// Counts from one.
    pub number: u64,
}

impl std::fmt::Display for SourceRevision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/r{}", self.source.0, self.number)
    }
}

impl SourceRevision {
    /// Read the written form.
    pub fn parse(text: &str) -> Option<Self> {
        let (source, number) = text.split_once("/r")?;
        let revision = Self {
            source: EntryId(source.parse::<Uuid>().ok()?),
            number: number.parse().ok()?,
        };
        (revision.to_string() == text).then_some(revision)
    }
}

/// Extracted text, loaded to be searched.
#[derive(Debug)]
pub struct SourceText {
    /// Representation that holds the text.
    pub id: RepresentationId,
    /// The whole text.
    pub text: String,
    /// Pages of the text, if the extractor gave them.
    pub layout: Option<TextLayout>,
}

impl SourceText {
    /// Describe a passage: its first page if that is known, its place, and its words with
    /// some context.
    pub fn selectors(&self, place: &Range<usize>) -> Vec<Selector> {
        let before = self.text[..place.start].char_indices().rev();
        let before = before
            .take(CONTEXT)
            .last()
            .map_or(place.start, |(at, _)| at);
        let after = self.text[place.end..].char_indices().nth(CONTEXT);
        let after = after.map_or(self.text.len(), |(at, _)| place.end + at);
        let position = Selector {
            r#type: POSITION.to_owned(),
            representation_id: Some(self.id.0.to_string()),
            start: Some(place.start as u64),
            end: Some(place.end as u64),
            ..Selector::default()
        };
        let quote = Selector {
            r#type: QUOTE.to_owned(),
            exact: Some(self.text[place.clone()].to_owned()),
            prefix: Some(self.text[before..place.start].to_owned()),
            suffix: Some(self.text[place.end..after].to_owned()),
            ..Selector::default()
        };
        let boxes = self.layout.iter().flat_map(|layout| &layout.boxes);
        let (start, end) = (place.start as u64, place.end as u64);
        let on = boxes.filter(|part| part.start() < end && start < part.end());
        let page = on.map(|part| part.page).min().map(|page| Selector {
            r#type: FRAGMENT.to_owned(),
            value: Some(format!("page={page}")),
            ..Selector::default()
        });
        page.into_iter().chain([position, quote]).collect()
    }

    /// Find the place that a proposal's selectors name, if they are exactly those that
    /// [Self::selectors] gives for it.
    pub fn place(&self, selectors: &[Selector]) -> Option<Range<usize>> {
        let position = selectors.iter().find(|given| given.r#type == POSITION)?;
        let start = usize::try_from(position.start?).ok()?;
        let end = usize::try_from(position.end?).ok()?;
        let words = self.text.get(start..end)?;
        let known = !words.is_empty() && self.selectors(&(start..end)) == selectors;
        known.then_some(start..end)
    }
}

/// Pin a passage of one revision.
pub fn proposal(
    revision: SourceRevision,
    representation: RepresentationId,
    selectors: Vec<Selector>,
) -> Proposal {
    Proposal {
        source: revision.source.0.to_string(),
        revision: revision.to_string(),
        representation_id: representation.0.to_string(),
        selectors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proposal_is_accepted_only_as_it_was_given() {
        let text = SourceText {
            id: RepresentationId(Uuid::from_u128(42)),
            text: "Café. We target 450 Wh/kg cells by 2028. Pilot lines start in 2027.".to_owned(),
            layout: None,
        };
        let start = text.text.find("target").expect("passage");
        let place = start..start + 22;
        let good = text.selectors(&place);
        assert_eq!(good[1].exact.as_deref(), Some("target 450 Wh/kg cells"));
        assert_eq!(good[1].prefix.as_deref(), Some("Café. We "));
        assert_eq!(
            good[1].suffix.as_deref(),
            Some(" by 2028. Pilot lines start in 2")
        );
        assert_eq!(text.place(&good), Some(place));

        let change = |change: fn(&mut Vec<Selector>)| {
            let mut selectors = good.clone();
            change(&mut selectors);
            text.place(&selectors)
        };
        for refused in [
            change(|s| s[0].representation_id = Some(Uuid::nil().to_string())),
            change(|s| s[0].start = Some(11)),
            change(|s| s[0].end = Some(900)),
            // Inside the two bytes of a character.
            change(|s| s[0].start = Some(4)),
            change(|s| s[1].exact = Some("target 500 Wh/kg cells".to_owned())),
            change(|s| _ = s.remove(1)),
            change(|s| _ = s.remove(0)),
        ] {
            assert_eq!(refused, None);
        }
    }

    #[test]
    fn revisions_have_one_spelling() {
        let id = Uuid::from_u128(9);
        let revision = SourceRevision {
            source: EntryId(id),
            number: 12,
        };
        assert_eq!(SourceRevision::parse(&revision.to_string()), Some(revision));
        for text in ["r1", &id.to_string(), &format!("{id}/r01"), "x/r1"] {
            assert_eq!(SourceRevision::parse(text), None, "{text}");
        }
    }
}
