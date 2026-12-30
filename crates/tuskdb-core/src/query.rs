//! Query service: every read, from one snapshot and under the caller's current access.
//!
//! The database selects, filters, orders and pages. The service chooses the snapshot,
//! reads blobs within a limit, and says what was found in the words of the interface.

mod entries;
mod evidence;
mod history;
mod paging;
mod read;
mod select;
mod service;

use std::collections::BTreeSet;

use pbjson_types::value::Kind;
use tuskdb_common::model::{Caller, Permission};
use tuskdb_common::query::{
    EntryQuery, Field, MAX_FILTERS, MAX_HOPS, MAX_LAYOUT, QueryError, Scalar, Selection, Step,
    page_limit,
};
use tuskdb_contracts::v1::{self, ErrorKind, query_step};

use crate::failure::Failure;
use crate::guard::{Filter, Guard, Request};

pub use service::Service;

use QueryError::{InvalidQuery, TooLarge};

/// Decode an entry selection for query or explain. Returns a shape or budget error
/// before any provider lookup. The caller resolves the snapshot and cursor separately.
pub fn selection(input: &v1::EntryQuery) -> Result<EntryQuery<'_>, QueryError> {
    if input.steps.len() > MAX_FILTERS + MAX_HOPS || input.layout.len() > MAX_LAYOUT {
        return Err(TooLarge);
    }
    if input.snapshot.is_some() && (input.at.is_some() || input.session.is_some()) {
        return Err(InvalidQuery);
    }
    let select = input.select.as_deref().unwrap_or("entries");
    if (select != "entries" && (input.member_slug.is_some() || input.sort.is_some()))
        || (select != "fields" && input.namespace.is_some())
        || (select != "values" && input.group_by.is_some())
        || (select != "children" && !input.layout.is_empty())
    {
        return Err(InvalidQuery);
    }
    let selection = match select {
        "entries" => Selection::Entries {
            member_slug: input.member_slug.as_deref(),
            descending: match input.sort.as_deref().unwrap_or("slug_asc") {
                "slug_asc" => false,
                "slug_desc" => true,
                _ => return Err(InvalidQuery),
            },
        },
        "fields" => Selection::Fields {
            namespace: input.namespace.as_deref(),
        },
        "values" => Selection::Values(field(input.group_by.as_ref().ok_or(InvalidQuery)?)?),
        "children" => {
            Selection::Children(input.layout.iter().map(field).collect::<Result<_, _>>()?)
        }
        _ => return Err(InvalidQuery),
    };
    let steps = input.steps.iter().map(step).collect::<Result<_, _>>()?;
    page_limit(input.page_size)?;
    EntryQuery::new(steps, selection)
}

fn field(input: &v1::Field) -> Result<Field<'_>, QueryError> {
    Field::parse(&input.namespace, input.name.as_deref())
}

fn step(input: &v1::QueryStep) -> Result<Step<'_>, QueryError> {
    match input.step.as_ref().ok_or(InvalidQuery)? {
        query_step::Step::Follow(follow) => {
            let field = Field::parse(&follow.direction, Some(&follow.name))?;
            Ok(Step::Follow(field))
        }
        query_step::Step::Filter(filter) => {
            let field = Field::parse(&filter.namespace, filter.name.as_deref())?;
            let value = match filter.value.as_ref().and_then(|v| v.kind.as_ref()) {
                Some(Kind::StringValue(s)) => Scalar::String(s),
                Some(Kind::NumberValue(n)) => Scalar::Number(*n),
                Some(Kind::BoolValue(b)) => Scalar::Boolean(*b),
                _ => return Err(InvalidQuery),
            };
            Ok(Step::Filter(field, value))
        }
    }
}

/// Build the guard of query and explain: permission, then a valid selection.
pub fn guard() -> Guard<v1::EntryQuery> {
    Guard::default().then(ValidSelection)
}

macro_rules! read_request {
    ($($request:ty),+) => {$(
        impl Request for $request {
            const MALFORMED: ErrorKind = ErrorKind::InvalidQuery;

            fn needs(&self) -> BTreeSet<Permission> {
                [Permission::Read].into()
            }
        }
    )+};
}

read_request!(
    v1::EntryQuery,
    v1::ResolveRequest,
    v1::ReadRequest,
    v1::LookupQuoteRequest,
    v1::ProvenanceRequest,
    v1::HistoryRequest
);

/// Deployment limits on one read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryLimits {
    /// `query.max_bytes`, for everything a read returns from blobs or searches for a quote.
    pub bytes: u64,
}

impl Default for QueryLimits {
    fn default() -> Self {
        Self { bytes: 64 << 20 }
    }
}

struct ValidSelection;

impl Filter<v1::EntryQuery> for ValidSelection {
    fn check(&self, _: &Caller, request: &v1::EntryQuery) -> Result<(), ErrorKind> {
        let checked = selection(request).map(|_| ());
        checked.map_err(|error| Failure::from(error).kind())
    }
}
