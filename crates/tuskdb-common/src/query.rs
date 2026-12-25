//! Pure entry selection rules. Catalog and access checks require a snapshot in the service.

use thiserror::Error;

/// Maximum number of supplied predicates, including positional layout steps.
pub const MAX_FILTERS: usize = 8;
/// Maximum number of changes of subject.
pub const MAX_HOPS: usize = 4;
/// Maximum number of directory grouping fields.
pub const MAX_LAYOUT: usize = 8;
/// Default and maximum page size.
pub const MAX_PAGE: u32 = 100;

/// Numbers stay below this size, so every client reads them exactly.
pub const MAX_NUMBER: f64 = 9_007_199_254_740_992.0;

/// Whether text can be the slug of an entry.
pub fn is_slug(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    !text.is_empty() && text.bytes().all(plain)
}

/// Errors distinguished by the public query interface.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum QueryError {
    /// Syntax, types or selection options disagree.
    #[error("invalid entry query")]
    InvalidQuery,
    /// The unnormalized request exceeds a budget.
    #[error("entry query exceeds a limit")]
    TooLarge,
}

/// Fields that TuskDB itself gives every entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum System {
    AccessLabel,
    AnchorStatus,
    CitationState,
    CitedSourceId,
    MissingEmbedding,
}

impl System {
    /// Every field, in the order of the names.
    pub const ALL: [Self; 5] = [
        Self::AccessLabel,
        Self::AnchorStatus,
        Self::CitationState,
        Self::CitedSourceId,
        Self::MissingEmbedding,
    ];

    /// Return the public spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AccessLabel => "access_label",
            Self::AnchorStatus => "anchor_status",
            Self::CitationState => "citation_state",
            Self::CitedSourceId => "cited_source_id",
            Self::MissingEmbedding => "missing_embedding",
        }
    }
}

/// A descriptor borrows the exact application spelling from the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field<'a> {
    Kind,
    Property(&'a str),
    Outgoing(&'a str),
    Incoming(&'a str),
    Extracted(&'a str),
    System(System),
}

/// Property values have distinct types even when their printed values agree.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Scalar<'a> {
    Boolean(bool),
    Number(f64),
    String(&'a str),
}

/// A change of subject separates two independent conjunctions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step<'a> {
    Filter(Field<'a>, Scalar<'a>),
    Follow(Field<'a>),
}

/// Valid options depend on the selected result.
#[derive(Clone, Debug, PartialEq)]
pub enum Selection<'a> {
    Entries {
        member_slug: Option<&'a str>,
        descending: bool,
    },
    Fields {
        namespace: Option<&'a str>,
    },
    Values(Field<'a>),
    Children(Vec<Field<'a>>),
}

/// A checked selection before lookup of relation names and tenant permissions.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryQuery<'a> {
    steps: Vec<Step<'a>>,
    selection: Selection<'a>,
    filters_left: usize,
    hops_left: usize,
}

use QueryError::{InvalidQuery, TooLarge};

/// Check a page size and apply the default. Returns an invalid-query error for zero and a
/// size error above the maximum.
pub fn page_limit(size: Option<u32>) -> Result<usize, QueryError> {
    match size.unwrap_or(MAX_PAGE) {
        0 => Err(InvalidQuery),
        size if size > MAX_PAGE => Err(TooLarge),
        size => Ok(size as usize),
    }
}

impl<'a> Field<'a> {
    /// Namespaces as the interface spells them.
    pub const NAMESPACES: [&'static str; 6] = [
        "kind",
        "property",
        "outgoing",
        "incoming",
        "extracted",
        "system",
    ];

    /// Parse a namespace and optional name. Reject malformed or unknown system fields.
    pub fn parse(namespace: &str, name: Option<&'a str>) -> Result<Self, QueryError> {
        if namespace == "kind" && name.is_none() {
            return Ok(Self::Kind);
        }
        let name = name
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or(InvalidQuery)?;
        match namespace {
            "property" => Ok(Self::Property(name)),
            "outgoing" => Ok(Self::Outgoing(name)),
            "incoming" => Ok(Self::Incoming(name)),
            "extracted" => Ok(Self::Extracted(name)),
            "system" => {
                let known = System::ALL.into_iter().find(|field| field.as_str() == name);
                known.map(Self::System).ok_or(InvalidQuery)
            }
            _ => Err(InvalidQuery),
        }
    }

    /// Return the namespace and name as the interface spells them.
    pub fn name(self) -> (&'static str, Option<&'a str>) {
        match self {
            Self::Kind => ("kind", None),
            Self::Property(name) => ("property", Some(name)),
            Self::Outgoing(name) => ("outgoing", Some(name)),
            Self::Incoming(name) => ("incoming", Some(name)),
            Self::Extracted(name) => ("extracted", Some(name)),
            Self::System(field) => ("system", Some(field.as_str())),
        }
    }

    fn relation(self) -> bool {
        matches!(self, Self::Incoming(_) | Self::Outgoing(_))
    }

    fn accepts(self, value: Scalar<'_>) -> bool {
        let property = matches!(self, Self::Property(_) | Self::Extracted(_));
        match value {
            Scalar::Boolean(_) => property,
            Scalar::Number(n) => property && n.is_finite() && n.abs() < MAX_NUMBER,
            Scalar::String(s) => !s.contains('\0') && (property || !s.is_empty()),
        }
    }
}

impl<'a> EntryQuery<'a> {
    /// Check supplied steps and projection before any deduplication.
    /// Returns the validated request or an invalid-query or size error.
    pub fn new(steps: Vec<Step<'a>>, selection: Selection<'a>) -> Result<Self, QueryError> {
        if steps.len() > MAX_FILTERS + MAX_HOPS {
            return Err(TooLarge);
        }
        let mut filters_left = MAX_FILTERS;
        let mut hops_left = MAX_HOPS;
        let mut run = 0;
        for (index, step) in steps.iter().enumerate() {
            match *step {
                Step::Follow(field) => {
                    hops_left = hops_left.checked_sub(1).ok_or(TooLarge)?;
                    if !field.relation() {
                        return Err(InvalidQuery);
                    }
                    run = index + 1;
                }
                Step::Filter(field, value) => {
                    filters_left = filters_left.checked_sub(1).ok_or(TooLarge)?;
                    if !field.accepts(value)
                        || (!field.relation()
                            && steps[run..index].iter().any(
                                |s| matches!(s, Step::Filter(f,v) if *f == field && *v != value),
                            ))
                    {
                        return Err(InvalidQuery);
                    }
                }
            }
        }
        match &selection {
            Selection::Entries {
                member_slug: Some(slug),
                ..
            } if !is_slug(slug) => return Err(InvalidQuery),
            Selection::Fields {
                namespace: Some(ns),
            } if !Field::NAMESPACES.contains(ns) => return Err(InvalidQuery),
            Selection::Values(field)
                if !field.relation()
                    && steps[run..]
                        .iter()
                        .any(|s| matches!(s, Step::Filter(f,_) if f == field)) =>
            {
                return Err(InvalidQuery);
            }
            Selection::Children(layout) => {
                if layout.len() > MAX_LAYOUT {
                    return Err(TooLarge);
                }
                if layout
                    .iter()
                    .enumerate()
                    .any(|(i, f)| layout[..i].contains(f))
                {
                    return Err(InvalidQuery);
                }
            }
            _ => {}
        }
        Ok(Self {
            steps,
            selection,
            filters_left,
            hops_left,
        })
    }

    /// Return the supplied steps in path order, including duplicates for binding.
    pub fn steps(&self) -> &[Step<'a>] {
        &self.steps
    }

    /// Return the requested projection with defaults applied.
    pub fn selection(&self) -> &Selection<'a> {
        &self.selection
    }

    /// Return the filters since the last change of subject.
    pub fn run(&self) -> &[Step<'a>] {
        let hop = |step: &Step<'_>| matches!(step, Step::Follow(_));
        let start = self.steps.iter().rposition(hop).map_or(0, |at| at + 1);
        &self.steps[start..]
    }

    /// Whether one more step may filter by a field, and whether it may follow it.
    pub fn actions(&self, field: Field<'_>) -> (bool, bool) {
        let mut run = self.run().iter();
        let used = run.any(|step| matches!(step, Step::Filter(earlier, _) if *earlier == field));
        let filter = self.filters_left > 0 && (field.relation() || !used);
        (filter, self.hops_left > 0 && field.relation())
    }

    /// Return remaining filter and hop counts for discovery and cursor binding.
    pub fn remaining(&self) -> (usize, usize) {
        (self.filters_left, self.hops_left)
    }

    /// Return the next grouping field for children, or None for a flat listing.
    pub fn grouping_field(&self) -> Option<Field<'a>> {
        let Selection::Children(layout) = &self.selection else {
            return None;
        };
        if self.filters_left == 0 || self.hops_left != MAX_HOPS {
            return None;
        }
        // With at most eight descriptors, a prefix is exactly a run of low set bits.
        let mut seen = 0u16;
        for step in &self.steps {
            let Step::Filter(field, _) = step else {
                return None;
            };
            seen |= 1 << layout.iter().position(|f| f == field)?;
        }
        let prefix = seen.trailing_ones() as usize;
        if seen >> prefix != 0 {
            return None;
        }
        layout.get(prefix).copied()
    }
}
