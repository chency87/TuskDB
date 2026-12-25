//! Selections of entries, as members, fields, counted values or a directory.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, Name};
use tuskdb_common::query::{EntryQuery, Field, Selection};
use tuskdb_contracts::v1::{self, AvailableField, Child, ErrorKind, Member, QueryResponse, child};
use tuskdb_store::model::{CountedValue, FieldName, Page, PageRequest};
use tuskdb_store::traits::Read;

use super::entries::member;
use super::paging::Paging;
use super::selection;
use super::service::Service;
use crate::Metadata;
use crate::failure::Failure;
use crate::guard::Permit;

/// Last item of a page. A directory lists its groups first and then its files.
#[derive(Serialize, Deserialize, Clone, Debug)]
enum Position {
    Entry(Name),
    Field(FieldName),
    Value(Value),
    /// After all groups and before the first file.
    Groups,
}

/// What the next page starts from, in the terms of one listing.
fn resume<K>(
    page: &PageRequest<Position>,
    after: impl FnOnce(Position) -> Option<K>,
) -> Result<PageRequest<K>, Failure> {
    // A position of another listing means that someone edited the cursor.
    let after = page.after.clone().map(after);
    let after = after.map(|after| after.ok_or(ErrorKind::InvalidCursor));
    Ok(PageRequest {
        after: after.transpose()?,
        limit: page.limit,
    })
}

impl<M: Metadata, B: BlobStore, C: Clock> Service<M, B, C> {
    pub(super) async fn select(
        &self,
        permit: Permit<v1::EntryQuery>,
        d: Deadline,
    ) -> Result<QueryResponse, Failure> {
        let (caller, mut request) = permit.into_parts();
        let paging: Paging<Position> =
            Paging::start(&*self.store, &caller, &mut request, d).await?;
        let read = paging.pinned.read(&caller);
        let query = selection(&request)?;
        let mut response = QueryResponse::default();
        let next = match query.selection() {
            Selection::Entries { .. } => {
                let page = resume(&paging.page, |position| match position {
                    Position::Entry(slug) => Some(slug),
                    _ => None,
                })?;
                let page = self.members(read, &query, page, d).await?;
                response.entries = page.items;
                page.next.map(Position::Entry)
            }
            Selection::Fields { .. } => {
                let page = resume(&paging.page, |position| match position {
                    Position::Field(field) => Some(field),
                    _ => None,
                })?;
                let page = self.store.fields(read, &query, page, d).await?;
                let fields = page.items.iter().map(|field| available(&query, field));
                response.fields = fields.collect::<Result<_, _>>()?;
                page.next.map(Position::Field)
            }
            Selection::Values(field) => {
                let page = resume(&paging.page, |position| match position {
                    Position::Value(value) => Some(value),
                    _ => None,
                })?;
                let page = self.store.values(read, &query, page, d).await?;
                if !page.items.is_empty() {
                    response.available = Some(offer(&query, *field));
                }
                let values = page.items.into_iter().map(counted);
                response.values = values.collect::<Result<_, _>>()?;
                page.next.map(Position::Value)
            }
            Selection::Children(_) => {
                let page = self.children(read, &query, &paging.page, d).await?;
                response.children = page.items;
                page.next
            }
        };
        response.next_cursor = paging.next(next);
        response.snapshot = paging.pinned.token.encode();
        response.at = paging.pinned.at;
        Ok(response)
    }

    async fn members(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<Name>,
        d: Deadline,
    ) -> Result<Page<Member, Name>, Failure> {
        let page = self.store.run(read, query, page, d).await?;
        let items = page.items.iter().map(|row| Ok(member(row)?.0));
        Ok(Page {
            items: items.collect::<Result<_, Failure>>()?,
            next: page.next,
        })
    }

    /// One page of a directory. A page that ends the groups goes on with files.
    async fn children(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: &PageRequest<Position>,
        d: Deadline,
    ) -> Result<Page<Child, Position>, Failure> {
        let mut items = Vec::new();
        let grouped = query.grouping_field().is_some();
        let after = match &page.after {
            Some(Position::Entry(slug)) => Some(slug.clone()),
            Some(Position::Groups) => None,
            None if !grouped => None,
            Some(Position::Field(_)) => return Err(ErrorKind::InvalidCursor.into()),
            Some(Position::Value(_)) | None => {
                let page = resume(page, |position| match position {
                    Position::Value(value) => Some(value),
                    _ => None,
                })?;
                let groups = self.store.values(read, query, page, d).await?;
                for group in groups.items {
                    let group = child::Child::Group(counted(group)?);
                    items.push(Child { child: Some(group) });
                }
                if let Some(value) = groups.next {
                    let next = Some(Position::Value(value));
                    return Ok(Page { items, next });
                }
                None
            }
        };
        // A page full of groups only asks whether any file follows.
        let left = page.limit - items.len();
        let limit = left.max(1);
        let files = PageRequest { after, limit };
        let files = self.members(read, query, files, d).await?;
        if left == 0 {
            let next = (!files.items.is_empty()).then_some(Position::Groups);
            return Ok(Page { items, next });
        }
        let members = files.items.into_iter().map(child::Child::Member);
        items.extend(members.map(|member| Child {
            child: Some(member),
        }));
        Ok(Page {
            items,
            next: files.next.map(Position::Entry),
        })
    }
}

/// What the next step can do with a field that has visible values.
fn offer(query: &EntryQuery<'_>, field: Field<'_>) -> AvailableField {
    let (filter, follow) = query.actions(field);
    let (namespace, name) = field.name();
    AvailableField {
        field: Some(v1::Field {
            namespace: namespace.to_owned(),
            name: name.map(str::to_owned),
        }),
        can_filter: Some(filter),
        can_follow: Some(follow),
    }
}

fn available(query: &EntryQuery<'_>, field: &FieldName) -> Result<AvailableField, Failure> {
    let field = Field::parse(&field.namespace, field.name.as_deref())?;
    Ok(offer(query, field))
}

fn counted(counted: CountedValue) -> Result<v1::CountedValue, Failure> {
    let value = serde_json::from_value(counted.value);
    Ok(v1::CountedValue {
        value: Some(value.map_err(|_| ErrorKind::Internal)?),
        count: counted.count,
        narrows: Some(counted.narrows),
    })
}
