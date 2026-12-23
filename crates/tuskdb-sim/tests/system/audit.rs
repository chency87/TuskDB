//! Check stored data against the invariants of document 07, section 5, without the services
//! that wrote it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures_util::TryStreamExt;
use prost::Message;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::model::{
    BlobKey, Caller, CredentialId, Kinds, Permission, Principal, PrincipalId, PrincipalKind,
    Scopes, Seq, Snapshot, TenantId,
};
use tuskdb_common::{blocks, text};
use tuskdb_contracts::v1::SubscribeResponse;
use tuskdb_core::Metadata;
use tuskdb_store::model::{
    CitationState, Entry, PageRequest, Representation, Revision, Row, RowKey,
};
use tuskdb_store::traits::Read;
use uuid::Uuid;

use crate::deployment::{Deployment, deadline};

/// Everything a tenant holds at one commit, as an account that may read all of it sees it.
pub struct Contents {
    pub entries: Vec<Entry>,
    pub revisions: Vec<Revision>,
    pub representations: Vec<Representation>,
    rows: Vec<Row>,
}

/// A caller with the auditor's account and every permission of its grants.
pub fn reader(tenant: &str, account: &str) -> Caller {
    let id = |text: &str| -> Uuid { text.parse().expect("ID") };
    Caller {
        tenant: TenantId(id(tenant)),
        credential: CredentialId(Uuid::nil()),
        principal: Principal {
            id: PrincipalId(id(account)),
            kind: PrincipalKind::Account,
            scopes: Scopes([(Permission::Read, Kinds::Every)].into()),
        },
    }
}

async fn whole<M: Metadata>(tusk: &Deployment<M>, key: &BlobKey) -> Vec<u8> {
    let chunks = tusk.blobs.get(key, None, deadline()).await;
    let chunks = chunks.unwrap_or_else(|error| panic!("I1: {key:?}: {error}"));
    let chunks: Vec<_> = chunks.try_collect().await.expect("bytes");
    let bytes = chunks.concat();
    assert_eq!(Sha256::digest(&bytes)[..], key.sha256, "I1: {key:?}");
    bytes
}

/// All commits of a tenant with their events in JSON form, in order.
pub async fn feed<M: Metadata>(tusk: &Deployment<M>, tenant: TenantId) -> Vec<Value> {
    let events = tusk.store.read(tenant, Seq(1), 10_000, deadline()).await;
    let events = events.expect("feed");
    let head = tusk.store.applied_head(tenant, deadline()).await;
    let head = head.expect("head").map_or(0, |head| head.seq.0);
    assert_eq!(events.len() as u64, head, "I2: one event for each commit");
    let mut commits = Vec::with_capacity(events.len());
    for (expected, event) in (1..).zip(events) {
        let commit = SubscribeResponse::decode(&*event.payload).expect("payload");
        assert_eq!(commit.seq, expected, "I2: no gap");
        assert_eq!(commit.commit_id, event.at.id.0.to_string());
        commits.push(serde_json::to_value(commit.events).expect("JSON"));
    }
    commits
}

pub async fn contents<M: Metadata>(tusk: &Deployment<M>, reader: &Caller) -> Contents {
    let head = tusk.store.applied_head(reader.tenant, deadline()).await;
    let snapshot = Snapshot {
        tenant: reader.tenant,
        base: head.expect("head").expect("a commit").seq,
        own: vec![],
    };
    let read = Read {
        snapshot: &snapshot,
        caller: reader,
    };
    let mut rows = Vec::new();
    let mut after: Option<RowKey> = None;
    loop {
        // Small pages, so that paging is exercised too.
        let page = PageRequest { after, limit: 7 };
        let page = tusk.store.export(read, page, deadline()).await;
        let page = page.expect("page of rows");
        rows.extend(page.items.into_iter().map(|row| (*row.row).clone()));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    let mut contents = Contents {
        entries: vec![],
        revisions: vec![],
        representations: vec![],
        rows: vec![],
    };
    for row in rows {
        match row {
            Row::Entry(entry) => contents.entries.push(entry),
            Row::Revision(revision) => contents.revisions.push(revision),
            Row::Representation(made) => contents.representations.push(made),
            row => contents.rows.push(row),
        }
    }
    contents
}

/// Check every invariant that concerns the features built so far, and that the revisions
/// recorded `before` are all still there.
pub async fn check<M: Metadata>(
    tusk: &Deployment<M>,
    reader: &Caller,
    before: &[Revision],
) -> Contents {
    feed(tusk, reader.tenant).await;
    let contents = contents(tusk, reader).await;

    // I1 and the block maps of I4.
    let mut bodies = HashMap::new();
    for entry in &contents.entries {
        let body = match &entry.body {
            Some(key) => whole(tusk, key).await,
            None => vec![],
        };
        let ranges = entry.blocks.iter().map(|block| block.range.clone());
        let mapped = blocks::map(&body, ranges.collect()).expect("I4: valid map");
        assert_eq!(
            mapped,
            entry.blocks,
            "I4: hashes of {}",
            entry.slug.as_str()
        );
        bodies.insert(entry.id, mapped);
    }
    let mut texts = HashMap::new();
    for revision in &contents.revisions {
        let raw = whole(tusk, &revision.blob).await;
        assert_eq!(raw.len() as u64, revision.size, "I1: whole file");
    }
    for made in &contents.representations {
        let text = whole(tusk, &made.text).await;
        texts.insert(made.id, String::from_utf8(text).expect("UTF-8 text"));
        if let Some(layout) = &made.layout {
            whole(tusk, layout).await;
        }
    }

    // I4: every anchor quotes its text, and every citation has the state its block implies.
    for row in &contents.rows {
        match row {
            Row::Anchor(anchor) => {
                let text = &texts[&anchor.representation.expect("text of an anchor")];
                let selectors = anchor.selectors.as_array().expect("selectors");
                let named = |kind: &str| {
                    let mut selectors = selectors.iter();
                    let found = selectors.find(|selector| selector["type"] == kind);
                    found.unwrap_or_else(|| panic!("I4: no {kind}"))
                };
                let at = |field: &str| {
                    let offset = &named("TextPositionSelector")[field];
                    offset
                        .as_str()
                        .and_then(|at| at.parse::<usize>().ok())
                        .expect("offset")
                };
                let words = &text[at("start")..at("end")];
                assert_eq!(named("TextQuoteSelector")["exact"], words, "I4: quote");
                assert_eq!(anchor.quote_hash, Some(text::hash(words)), "I4: quote hash");
            }
            Row::Citation(citation) => {
                let mut blocks = bodies[&citation.entry].iter();
                let block = blocks.find(|block| block.range.id == citation.block);
                let expected = match block {
                    None => CitationState::Dropped,
                    Some(block) if block.text_hash == citation.text_hash => CitationState::Current,
                    Some(_) => CitationState::Stale,
                };
                assert_eq!(citation.state, expected, "I4: state of a citation");
            }
            _ => {}
        }
    }

    // I5 and I7.
    let mut names = BTreeSet::new();
    for entry in &contents.entries {
        assert!(
            names.insert(entry.slug.as_str()),
            "I5: {}",
            entry.slug.as_str()
        );
    }
    for revision in before {
        assert!(contents.revisions.contains(revision), "I7: {revision:?}");
    }
    let mut last = BTreeMap::new();
    for revision in &contents.revisions {
        let last = last.entry(revision.source).or_insert(0);
        assert_eq!(
            revision.number,
            *last + 1,
            "I7: revisions count without a gap"
        );
        *last = revision.number;
    }
    contents
}
