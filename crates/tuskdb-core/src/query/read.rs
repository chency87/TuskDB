//! One entry with the parts that a caller asks for.

use std::collections::BTreeSet;

use prost::Message;
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, EntryId, RepresentationId};
use tuskdb_contracts::v1::{
    self, BlockRange, ErrorKind, ReadOptions, ReadRequest, ReadResponse, TextLayout,
};
use tuskdb_store::model::{
    EntryRef, Listing, PageRequest, Representation, Revision, Row, RowKey, Texts, VersionedRow,
};
use tuskdb_store::traits::Read;

use super::entries::member;
use super::service::{ROWS, Service};
use crate::Metadata;
use crate::failure::Failure;
use crate::guard::Permit;
use crate::quotes::{Library, SourceRevision};
use crate::snapshot::Pinned;
use crate::wire::{address, commit, entry, fields, invalid, uuid, written};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Body,
    Properties,
    Relations,
    Citations,
    Revisions,
    Raw,
    Representations,
    Text,
    Layout,
}

impl Part {
    fn parse(text: &str) -> Result<Self, Failure> {
        Ok(match text {
            "body" => Self::Body,
            "properties" => Self::Properties,
            "relations" => Self::Relations,
            "citations" => Self::Citations,
            "revisions" => Self::Revisions,
            "raw" => Self::Raw,
            "representations" => Self::Representations,
            "text" => Self::Text,
            "layout" => Self::Layout,
            _ => return Err(invalid(format!("unknown part {text:?}"))),
        })
    }
}

/// A decoded request.
struct Ask {
    entry: EntryRef,
    parts: BTreeSet<Part>,
    revision: Option<SourceRevision>,
    representation: Option<RepresentationId>,
    options: ReadOptions,
}

impl Ask {
    fn decode(request: ReadRequest) -> Result<Self, Failure> {
        let parts = request.parts.iter().map(|part| Part::parse(part));
        let representation = request.representation_id.as_deref().map(uuid);
        let ask = Self {
            entry: entry(request.entry)?,
            parts: parts.collect::<Result<_, _>>()?,
            revision: request.revision.as_deref().map(written).transpose()?,
            representation: representation.transpose()?.map(RepresentationId),
            options: request.options.unwrap_or_default(),
        };
        if ask.representation.is_none() && (ask.wants(Part::Text) || ask.wants(Part::Layout)) {
            return Err(invalid("text and layout need a representation_id"));
        }
        Ok(ask)
    }

    fn wants(&self, part: Part) -> bool {
        self.parts.contains(&part)
    }

    fn wants_text(&self) -> bool {
        let parts = [Part::Representations, Part::Text, Part::Layout];
        parts.into_iter().any(|part| self.wants(part))
    }
}

impl<M: Metadata, B: BlobStore, C: Clock> Service<M, B, C> {
    pub(super) async fn open(
        &self,
        permit: Permit<ReadRequest>,
        d: Deadline,
    ) -> Result<ReadResponse, Failure> {
        let (caller, request) = permit.into_parts();
        let ask = Ask::decode(request)?;
        let options = ask.options.clone();
        let pinned = Pinned::choose(&*self.store, &caller, options, d).await?;
        let read = pinned.read(&caller);
        let id = self.find(read, &ask.entry, d).await?.entry;
        let row = self.store.entry(read, id, d).await?;
        let row = row.ok_or(ErrorKind::NotFound)?;
        let (member, found) = member(&row)?;
        let blocks = found.blocks.iter().map(|block| BlockRange {
            id: block.range.id.0.to_string(),
            start: Some(block.range.start),
            end: Some(block.range.end),
        });
        let mut response = ReadResponse {
            entry: Some(member),
            kind: found.kind.to_string(),
            access_label: found.label.to_string(),
            redacted: row.redacted,
            blob: found.body.map(|key| address(&key.sha256)),
            blocks: blocks.collect(),
            ..ReadResponse::default()
        };
        let library = Library::new(&*self.store, &*self.blobs, &self.clock, self.limits.bytes);
        if let Some(key) = found.body.filter(|_| ask.wants(Part::Body)) {
            response.body = Some(library.whole(&key, d).await?.into());
        }
        if ask.wants(Part::Properties) {
            response.properties = Some(fields(&found.properties)?);
        }
        if ask.wants(Part::Relations) {
            let hint = "too many relations for one read; follow them with query";
            let rows = self.all(read, &Listing::Relations(id), hint, d).await?;
            response.relations = rows.iter().map(relation).collect::<Result<_, _>>()?;
        }
        if ask.wants(Part::Citations) {
            let hint = "too many citations for one read; ask for the provenance of a block";
            let listing = Listing::Citations(id, None);
            let rows = self.all(read, &listing, hint, d).await?;
            response.citations = self.cited(read, &rows, d).await?;
        }
        if ask.wants(Part::Raw) || ask.wants_text() {
            let used = self.revision(read, id, ask.revision, d).await?;
            response.revisions = vec![captured(&used)?];
            let used = revision(&used)?;
            if ask.wants(Part::Raw) {
                response.raw = Some(library.whole(&used.blob, d).await?.into());
            }
            if ask.wants_text() {
                let texts = self.texts(read, &library, (&ask, used), d).await?;
                response.representations = texts;
            }
        }
        if ask.wants(Part::Revisions) {
            let rows = self.revisions(read, id, ROWS, d).await?;
            response.revisions = rows.iter().map(captured).collect::<Result<_, _>>()?;
        }
        response.at = pinned.at;
        Ok(response)
    }

    /// Newest revisions of a source. An entry that is no source has none.
    async fn revisions(
        &self,
        read: Read<'_>,
        source: EntryId,
        limit: usize,
        d: Deadline,
    ) -> Result<Vec<VersionedRow>, Failure> {
        let page = PageRequest { after: None, limit };
        let listing = Listing::Revisions(source);
        Ok(self.store.list(read, &listing, page, d).await?.items)
    }

    /// The named revision of a source, or its newest.
    async fn revision(
        &self,
        read: Read<'_>,
        source: EntryId,
        named: Option<SourceRevision>,
        d: Deadline,
    ) -> Result<VersionedRow, Failure> {
        let mut rows = match named {
            None => self.revisions(read, source, 1, d).await?,
            Some(named) if named.source != source => {
                return Err(invalid("the revision belongs to another source"));
            }
            Some(named) => {
                let key = RowKey::Revision(source, named.number);
                self.rows(read, vec![key], d).await?
            }
        };
        let missing = || Failure::from(ErrorKind::NotFound).hint("no such revision");
        rows.pop().ok_or_else(missing)
    }

    /// The representations of a revision, or only the one asked for, with their texts.
    async fn texts(
        &self,
        read: Read<'_>,
        library: &Library<'_, M, B, C>,
        (ask, used): (&Ask, &Revision),
        d: Deadline,
    ) -> Result<Vec<v1::Representation>, Failure> {
        let page = PageRequest {
            after: None,
            limit: ROWS,
        };
        let texts = Texts {
            source: used.source,
            revision: used.number,
            only: ask.representation,
        };
        let page = self.store.representations(read, texts, page, d);
        let page = page.await?.ok_or(ErrorKind::NotFound)?;
        if page.next.is_some() {
            let hint = "too many representations of one revision; name one";
            return Err(Failure::from(ErrorKind::TooLarge).hint(hint));
        }
        let mut texts = Vec::with_capacity(page.items.len());
        for found in page.items {
            let mut text = made(used, &found)?;
            if ask.wants(Part::Text) {
                let body = library.whole(&found.text, d).await?;
                let body = String::from_utf8(body.into());
                text.text = Some(body.map_err(|_| ErrorKind::Internal)?);
            }
            if let Some(key) = found.layout.filter(|_| ask.wants(Part::Layout)) {
                let layout = TextLayout::decode(library.whole(&key, d).await?);
                text.layout = Some(layout.map_err(|_| ErrorKind::Internal)?);
            }
            texts.push(text);
        }
        if texts.is_empty() && ask.representation.is_some() {
            let hint = "no such representation of this revision";
            return Err(Failure::from(ErrorKind::NotFound).hint(hint));
        }
        Ok(texts)
    }
}

fn relation(row: &VersionedRow) -> Result<v1::Relation, Failure> {
    let Row::Relation(link) = &*row.row else {
        return Err(ErrorKind::Internal.into());
    };
    Ok(v1::Relation {
        relation_id: link.id.0.to_string(),
        r#type: link.kind.0.to_string(),
        from: link.from.0.to_string(),
        to: link.to.0.to_string(),
        properties: Some(fields(&link.properties)?),
    })
}

fn revision(row: &VersionedRow) -> Result<&Revision, Failure> {
    match &*row.row {
        Row::Revision(revision) => Ok(revision),
        _ => Err(ErrorKind::Internal.into()),
    }
}

fn written_as(revision: &Revision) -> String {
    let written = SourceRevision {
        source: revision.source,
        number: revision.number,
    };
    written.to_string()
}

fn captured(row: &VersionedRow) -> Result<v1::Revision, Failure> {
    let found = revision(row)?;
    Ok(v1::Revision {
        revision: written_as(found),
        blob: address(&found.blob.sha256),
        media_type: found.media_type.clone(),
        size: found.size,
        commit: Some(commit(row.at)),
    })
}

fn made(revision: &Revision, found: &Representation) -> Result<v1::Representation, Failure> {
    Ok(v1::Representation {
        revision: written_as(revision),
        representation_id: found.id.0.to_string(),
        producer: found.key.producer.to_string(),
        producer_version: found.key.version.to_string(),
        config_hash: found.key.config.to_string(),
        text_blob: address(&found.text.sha256),
        layout_blob: found.layout.map(|key| address(&key.sha256)),
        extracted: Some(fields(&found.extracted)?),
        text: None,
        layout: None,
    })
}
