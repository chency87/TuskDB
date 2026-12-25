//! Decode a commit request into domain values. Everything here is wrong or right without
//! looking at stored data.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use serde_json::Value;
use tuskdb_common::model::{
    AnchorId, BlockId, BlockRange, Caller, EntryId, Name, Permission, RelationId, RelationType,
    RepresentationId, SessionId, UploadId,
};
use tuskdb_contracts::v1::{
    self, CommitRequest, ErrorKind, cite, commit_request, precondition, put, update,
};
use tuskdb_store::model::{EntryRef, IdempotencyKey};

use crate::failure::Failure;
use crate::guard::Request;
use crate::history::digest;
use crate::quotes::SourceRevision;
use crate::snapshot::Token;
use crate::wire::{
    At, entry, invalid, name, object, quote, revision, selector, session, upload, uuid, written,
};

/// What the writer read before writing.
#[derive(Clone, Debug)]
pub(super) enum Context {
    Session(SessionId),
    Base(At),
    Snapshot(Token),
}

#[derive(Clone, Debug)]
pub(super) enum Precondition {
    EntryAt(EntryRef, At),
    Absent(Name),
}

#[derive(Clone, Debug)]
pub(super) enum Update {
    Put(Put),
    SetProperties(EntryRef, Value),
    AddRelation(Link),
    RemoveRelation(RelationId),
    Cite(Cite),
    /// An entry, its block and an anchor that the block cites.
    Uncite(EntryRef, BlockId, AnchorId),
    PutRepresentation(Extract),
}

#[derive(Clone, Debug)]
pub(super) struct Put {
    pub target: Target,
    pub kind: Name,
    pub content: Content,
    pub blocks: Vec<BlockRange>,
    pub properties: BTreeMap<String, Value>,
    pub label: Option<Name>,
}

/// A relation to add, with its ends in the order the writer stated.
#[derive(Clone, Debug)]
pub(super) struct Link {
    pub kind: RelationType,
    pub from: EntryRef,
    pub to: EntryRef,
    pub properties: BTreeMap<String, Value>,
}

/// A block of an entry and what supports it.
#[derive(Clone, Debug)]
pub(super) struct Cite {
    pub entry: EntryRef,
    pub block: BlockId,
    pub evidence: Evidence,
}

/// Text that an extractor made from the bytes of a revision.
#[derive(Clone, Debug)]
pub(super) struct Extract {
    pub revision: SourceRevision,
    pub producer: Name,
    pub version: Name,
    pub config: Name,
    pub text: UploadId,
    pub layout: Option<UploadId>,
    pub properties: BTreeMap<String, Value>,
}

#[derive(Clone, Debug)]
pub(super) enum Evidence {
    /// Words to find in the revision's texts.
    Quote(SourceRevision, String),
    /// A place that a reader was given.
    Proposal(SourceRevision, RepresentationId, Vec<v1::Selector>),
    /// An anchor the block already cites.
    Anchor(AnchorId),
}

#[derive(Clone, Debug)]
pub(super) enum Target {
    Existing(EntryId),
    New(Name),
}

#[derive(Clone, Debug)]
pub(super) enum Content {
    None,
    Inline(Bytes),
    Uploaded(UploadId),
}

/// A whole request, ready to be checked against stored data.
#[derive(Clone, Debug)]
pub(super) struct Plan {
    pub key: IdempotencyKey,
    pub hash: [u8; 32],
    pub context: Context,
    pub preconditions: Vec<Precondition>,
    pub updates: Vec<Update>,
    /// Permissions that the updates use.
    pub needs: BTreeSet<Permission>,
    pub message: Option<String>,
}

impl Plan {
    pub(super) fn decode(caller: &Caller, mut request: CommitRequest) -> Result<Self, Failure> {
        let name = Name::new(std::mem::take(&mut request.idempotency_key))
            .map_err(|_| invalid("idempotency_key is required"))?;
        let hash = digest("commit", &request)?;
        let needs = request.needs();
        let context = match request
            .context
            .ok_or_else(|| invalid("a base is required"))?
        {
            commit_request::Context::Session(id) => Context::Session(session(&id)?),
            commit_request::Context::Base(at) => Context::Base(selector(Some(at))?),
            commit_request::Context::Snapshot(text) => Context::Snapshot(Token::decode(&text)?),
        };
        if request.updates.is_empty() {
            return Err(invalid("a commit needs at least one update"));
        }
        let preconditions = request.preconditions.into_iter().map(precondition);
        let updates = request
            .updates
            .into_iter()
            .enumerate()
            .map(|(index, update)| {
                update_from(update).map_err(|failure| {
                    let hint = failure.detail().hint.as_deref().unwrap_or("not supported");
                    let hint = format!("update {index}: {hint}");
                    failure.hint(hint)
                })
            });
        Ok(Self {
            key: IdempotencyKey {
                requester: caller.principal.id,
                name,
            },
            hash,
            context,
            preconditions: preconditions.collect::<Result<_, _>>()?,
            updates: updates.collect::<Result<_, _>>()?,
            needs,
            message: Some(request.message).filter(|message| !message.is_empty()),
        })
    }
}

fn update_from(update: v1::Update) -> Result<Update, Failure> {
    match update.kind.ok_or(ErrorKind::UnsupportedUpdate)? {
        update::Kind::Put(put) => put_from(put).map(Update::Put),
        update::Kind::SetProperties(set) => Ok(Update::SetProperties(
            entry(set.entry)?,
            Value::Object(object(set.patch.unwrap_or_default())?),
        )),
        update::Kind::AddRelation(add) => Ok(Update::AddRelation(Link {
            kind: RelationType(name(&add.r#type)?),
            from: entry(add.from)?,
            to: entry(add.to)?,
            properties: object(add.properties.unwrap_or_default())?
                .into_iter()
                .collect(),
        })),
        update::Kind::RemoveRelation(id) => Ok(Update::RemoveRelation(RelationId(uuid(&id)?))),
        update::Kind::Cite(cite) => cite_from(cite).map(Update::Cite),
        update::Kind::Uncite(edge) => Ok(Update::Uncite(
            entry(edge.entry)?,
            BlockId(name(&edge.block)?),
            AnchorId(uuid(&edge.anchor)?),
        )),
        update::Kind::PutRepresentation(made) => Ok(Update::PutRepresentation(Extract {
            revision: written(&made.revision)?,
            producer: name(&made.producer)?,
            version: name(&made.producer_version)?,
            config: name(&made.config_hash)?,
            text: upload(&made.text)?,
            layout: made.layout.as_deref().map(upload).transpose()?,
            properties: object(made.extracted.unwrap_or_default())?
                .into_iter()
                .collect(),
        })),
        _ => Err(ErrorKind::UnsupportedUpdate.into()),
    }
}

fn put_from(put: v1::Put) -> Result<Put, Failure> {
    let target = match put
        .target
        .ok_or_else(|| invalid("put needs an entry or a slug"))?
    {
        put::Target::EntryId(id) => Target::Existing(EntryId(uuid(&id)?)),
        put::Target::Slug(slug) => Target::New(slug_from(&slug)?),
    };
    let content = match put.content {
        None => Content::None,
        Some(put::Content::Body(body)) => Content::Inline(body.into()),
        Some(put::Content::Upload(id)) => Content::Uploaded(upload(&id)?),
    };
    if matches!(content, Content::None) && !put.blocks.is_empty() {
        return Err(invalid("blocks need a body"));
    }
    let blocks = put.blocks.into_iter().map(|block| {
        let (Some(start), Some(end)) = (block.start, block.end) else {
            return Err(invalid("a block needs a start and an end"));
        };
        let id = BlockId(name(&block.id)?);
        Ok(BlockRange { id, start, end })
    });
    Ok(Put {
        target,
        kind: name(&put.kind)?,
        content,
        blocks: blocks.collect::<Result<_, _>>()?,
        properties: object(put.properties.unwrap_or_default())?
            .into_iter()
            .collect(),
        label: put.access_label.as_deref().map(name).transpose()?,
    })
}

fn cite_from(cite: v1::Cite) -> Result<Cite, Failure> {
    let evidence = cite
        .evidence
        .ok_or_else(|| invalid("a citation needs a quote, a proposal or an anchor"))?;
    Ok(Cite {
        entry: entry(cite.entry)?,
        block: BlockId(name(&cite.block)?),
        evidence: match evidence {
            cite::Evidence::Quote(given) => {
                let revision = revision(&given.source, &given.revision)?;
                Evidence::Quote(revision, quote(given.quote)?)
            }
            cite::Evidence::Proposal(given) => Evidence::Proposal(
                revision(&given.source, &given.revision)?,
                RepresentationId(uuid(&given.representation_id)?),
                given.selectors,
            ),
            cite::Evidence::Anchor(id) => Evidence::Anchor(AnchorId(uuid(&id)?)),
        },
    })
}

fn precondition(input: v1::Precondition) -> Result<Precondition, Failure> {
    match input
        .condition
        .ok_or_else(|| invalid("empty precondition"))?
    {
        precondition::Condition::EntryAt(at) => Ok(Precondition::EntryAt(
            entry(at.entry)?,
            selector(at.commit)?,
        )),
        precondition::Condition::Absent(absent) => Ok(Precondition::Absent(name(&absent)?)),
    }
}

fn slug_from(text: &str) -> Result<Name, Failure> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if text.bytes().all(plain) {
        name(text)
    } else {
        Err(invalid(
            "a slug has only lowercase letters, digits and hyphens",
        ))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::wire::json;

    fn request(value: Value) -> CommitRequest {
        serde_json::from_value(value).expect("commit request")
    }

    fn with(properties: Value) -> CommitRequest {
        request(json!({"base": {"seq": 1}, "updates":
            [{"put": {"slug": "page", "kind": "Page", "properties": properties}}]}))
    }

    #[test]
    fn equal_requests_have_one_digest() {
        // Each decoded map orders its fields differently.
        let fields = json!({"a": 1, "b": [{"x": 1, "y": null}], "c": "d", "e": 2, "f": 3});
        let first = digest("commit", &with(fields.clone())).expect("digest");
        for _ in 0..16 {
            assert_eq!(digest("commit", &with(fields.clone())), Ok(first));
        }
        let mut other = with(fields);
        other.message = "changed".to_owned();
        assert_ne!(digest("commit", &other), Ok(first));
    }

    #[test]
    fn numbers_keep_one_spelling() {
        let read = |value: Value| {
            let value = serde_json::from_value(value).expect("protobuf value");
            json(value).map(|value| value.to_string())
        };
        for (value, text) in [
            (json!(2027.0), "2027"),
            (json!(-0.0), "0"),
            (json!(0.5), "0.5"),
            (json!(null), "null"),
            (json!([9_007_199_254_740_991.0]), "[9007199254740991]"),
        ] {
            assert_eq!(read(value), Ok(text.to_owned()));
        }
        assert!(read(json!(9_007_199_254_740_992.0)).is_err());
        let nan = pbjson_types::Value::from(f64::NAN);
        assert!(json(nan).is_err());
    }
}
