//! The steps of one commit, in the order of design 06, "Order of a commit".

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use tuskdb_blob::traits::BlobStore;
use tuskdb_common::anchoring::MATCHER;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    AnchorId, Caller, CommitId, CommitRef, ConflictKey, Deadline, EntryId, Name, Permission,
    RelationId, RepresentationId, Seq, SessionId,
};
use tuskdb_contracts::v1::{self, CommitRequest, CommitResponse, ErrorKind};
use tuskdb_security::auth::AccessReader;
use tuskdb_security::policy::{Access, allowed};
use tuskdb_store::model::{
    Anchor, Catalog, Citation, CommitRecord, EntryRef, Relation, Representation, RepresentationKey,
    ResultId, Row, RowKey, StoredOutcome,
};
use tuskdb_store::traits::CommitTx;
use uuid::Uuid;

use super::CommitLimits;
use super::draft::{Draft, NewVersion, Rights};
use super::request::{Context, Evidence, Extract, Plan, Precondition, Put, Target, Update};
use super::upload::Stored;
use crate::Metadata;
use crate::failure::{Failure, Reply};
use crate::guard::Permit;
use crate::history::{ATTEMPTS, stage};
use crate::quotes::{Passage, SourceRevision};
use crate::snapshot::{Token, position};
use crate::work::blocking;

/// Orders the metadata store and the blob store. It keeps no state between calls.
pub struct Service<M, B, C, G> {
    pub(super) store: Arc<M>,
    pub(super) blobs: Arc<B>,
    pub(super) clock: C,
    pub(super) ids: G,
    pub(super) limits: CommitLimits,
}

/// Everything decided before the head lock is taken.
struct Prepared {
    plan: Plan,
    session: Option<SessionId>,
    base: Seq,
    seen_own: Vec<Seq>,
    preconditions: Vec<Condition>,
    contents: Vec<Stored>,
    /// Passages of citations, by the index of their update.
    passages: HashMap<usize, Passage>,
}

/// The entries one update names.
enum Named {
    Entry(EntryId),
    Ends(EntryId, EntryId),
    /// The ends are known once the relation is loaded.
    Relation(RelationId),
}

/// What one update writes.
enum Resolved {
    Entry(EntryId),
    /// A relation or a citation closed. The answer names neither.
    Closed,
    Relation(Relation),
    /// The citing entry, and the anchor its block cites.
    Citation(EntryId, AnchorId),
    /// Text of a source, and whether it was there already.
    Text(RepresentationId, bool),
}

/// The entries and names of one commit while its updates are resolved in order.
#[derive(Default)]
struct Scope<'a> {
    created: BTreeMap<&'a Name, EntryId>,
    new: HashSet<EntryId>,
    changed: HashSet<EntryId>,
    /// Existing entries that a relation or citation names, and whether they state it.
    linked: HashMap<EntryId, bool>,
    /// Entries that get a version, a relation, a citation or a text. An erased one cannot.
    gaining: BTreeSet<EntryId>,
    /// Citations to confirm.
    confirmed: BTreeSet<RowKey>,
    /// Citations to close.
    uncited: BTreeSet<RowKey>,
    /// Relations to close. The rows are there once they are loaded.
    removed: BTreeMap<RelationId, Option<Relation>>,
    /// Types and ends whose relation an earlier update closes, and those related again.
    freed: HashSet<ConflictKey>,
    replaced: HashSet<ConflictKey>,
    /// Conflict keys in update order, each once.
    keys: Vec<ConflictKey>,
    claimed: HashSet<ConflictKey>,
}

enum Condition {
    EntryAt(EntryRef, Seq),
    Absent(Name),
}

impl<M: Metadata, B: BlobStore, C: Clock, G> Service<M, B, C, G>
where
    G: Fn() -> Uuid + Send + Sync + 'static,
{
    /// Build the service.
    ///
    /// # Arguments
    ///
    /// * `store` - Metadata provider.
    /// * `blobs` - Blob provider that verifies digests.
    /// * `clock` - The clock both providers use.
    /// * `ids` - Source of unique IDs that nobody can guess.
    /// * `limits` - The same limits as the commit guard's.
    pub fn new(store: Arc<M>, blobs: Arc<B>, clock: C, ids: G, limits: CommitLimits) -> Self {
        Self {
            store,
            blobs,
            clock,
            ids,
            limits,
        }
    }

    /// Apply every update of the request in one commit, or none.
    ///
    /// Repeating a request with its key returns the first result. After a timeout the
    /// outcome is unknown, and the same request with the same key finds it out.
    ///
    /// # Errors
    ///
    /// Returns WriteConflict if another writer changed an entry or name after the base,
    /// PreconditionFailed, NameTaken, SchemaViolation, or another kind that
    /// names the rule the request broke. Nothing was written in any of these cases.
    pub fn commit(&self, permit: Permit<CommitRequest>, d: Deadline) -> impl Reply<CommitResponse> {
        self.run(permit, d)
    }

    async fn run(
        &self,
        permit: Permit<CommitRequest>,
        d: Deadline,
    ) -> Result<CommitResponse, Failure> {
        let (caller, request) = permit.into_parts();
        let tenant = caller.tenant;
        let requester = caller.clone();
        let plan = blocking(move || Plan::decode(&requester, request)).await?;
        let access = self.access(&caller, d).await?;
        authorize(&caller, access.as_ref(), &plan.needs)?;
        if let Some(outcome) = self.store.prior_outcome(tenant, &plan.key, d).await? {
            return replay(&plan, &outcome);
        }
        let prepared = self.prepare(&caller, plan, d).await?;
        for _ in 0..ATTEMPTS {
            let catalog = self.store.catalog(tenant, d).await?;
            if let Some(response) = self.publish(&caller, &prepared, &catalog, d).await? {
                return Ok(response);
            }
        }
        Err(ErrorKind::Overloaded.into())
    }

    /// Read the caller's current access.
    pub(super) async fn access(
        &self,
        caller: &Caller,
        d: Deadline,
    ) -> Result<Option<Access>, Failure> {
        let (principal, credential) = (caller.principal.id, caller.credential);
        let access = self.store.access(caller.tenant, principal, credential, d);
        Ok(access.await?)
    }

    async fn prepare(&self, caller: &Caller, plan: Plan, d: Deadline) -> Result<Prepared, Failure> {
        let tenant = caller.tenant;
        let (session, base, seen_own) = match &plan.context {
            Context::Session(id) => {
                let row = self.store.session(caller, *id, d).await?;
                (Some(*id), row.base, Vec::new())
            }
            Context::Base(at) => (
                None,
                position(&*self.store, tenant, *at, d)
                    .await?
                    .map_or(Seq(0), |at| at.seq),
                Vec::new(),
            ),
            Context::Snapshot(token) => {
                let session = token.verify(&*self.store, caller, d).await?;
                if session.is_some_and(|session| session.base != token.base) {
                    return Err(moved());
                }
                (token.session, token.base, token.own.clone())
            }
        };
        let mut preconditions = Vec::with_capacity(plan.preconditions.len());
        for precondition in &plan.preconditions {
            preconditions.push(match precondition {
                Precondition::EntryAt(entry, at) => Condition::EntryAt(
                    entry.clone(),
                    position(&*self.store, tenant, *at, d)
                        .await?
                        .map_or(Seq(0), |at| at.seq),
                ),
                Precondition::Absent(name) => Condition::Absent(name.clone()),
            });
        }
        let contents = self.store_bodies(tenant, &plan.updates, d).await?;
        let passages = self.find_passages(caller, &plan.updates, d).await?;
        Ok(Prepared {
            plan,
            session,
            base,
            seen_own,
            preconditions,
            contents,
            passages,
        })
    }

    /// Decide and write under the head lock. Returns None if the catalog moved after it
    /// was loaded. Every early return drops the transaction, which rolls it back.
    async fn publish(
        &self,
        caller: &Caller,
        prepared: &Prepared,
        catalog: &Catalog,
        d: Deadline,
    ) -> Result<Option<CommitResponse>, Failure> {
        let plan = &prepared.plan;
        let mut tx = self.store.begin(caller.tenant, d).await?;
        let head = tx.lock_head().await?;
        let access = tx.access(caller.principal.id, Some(caller.credential));
        let access = access.await?;
        authorize(caller, access.as_ref(), &plan.needs)?;
        if let Some(outcome) = tx.prior_outcome(&plan.key).await? {
            return replay(plan, &outcome).map(Some);
        }
        if let Some(id) = prepared.session
            && tx.lock_session(caller, id).await?.base != prepared.base
        {
            return Err(moved());
        }
        let rights = Rights::new(caller, access.as_ref());
        if tx.catalog_version().await? != catalog.version {
            return Ok(None);
        }
        let mut draft = Draft::new(catalog, &rights);
        let targets = self.load(&mut tx, prepared, &mut draft).await?;
        // Text that was there already is not a change, so it makes no commit.
        if targets
            .iter()
            .all(|target| matches!(target, Resolved::Text(_, true)))
        {
            let outcome = StoredOutcome {
                key: plan.key.clone(),
                request_hash: plan.hash,
                commit: None,
                base: prepared.base,
                results: results(plan, &targets),
            };
            tx.record_noop(&outcome).await?;
            tx.commit().await?;
            return Ok(Some(respond(plan, &outcome, Vec::new())));
        }
        let mut citations = Vec::new();
        for entry in draft.replaced() {
            citations.extend(tx.citations(entry).await?);
        }
        let written = draft.finish(citations)?;
        let at = CommitRef {
            seq: Seq(head.0.checked_add(1).ok_or(ErrorKind::Internal)?),
            id: CommitId((self.ids)()),
        };
        let record = self.record(caller, prepared, catalog, results(plan, &targets), at);
        tx.reserve_blobs(&written.blobs).await?;
        stage(
            &mut tx,
            caller.tenant,
            &record,
            &written.changes,
            written.events,
        )
        .await?;
        tx.commit().await?;
        Ok(Some(respond(plan, &record.outcome, written.warnings)))
    }

    /// Find and authorize everything the commit names, apply the updates, then check
    /// conflicts, preconditions, and that new names and relations are free.
    ///
    /// Every entry has to be visible before anything else is reported. Any other answer
    /// would show that a hidden entry exists.
    async fn load(
        &self,
        tx: &mut M::Tx,
        prepared: &Prepared,
        draft: &mut Draft<'_>,
    ) -> Result<Vec<Resolved>, Failure> {
        let updates = &prepared.plan.updates;
        let mut scope = Scope::default();
        let mut named = Vec::with_capacity(updates.len());
        for update in updates {
            named.push(scope.resolve(tx, update, &self.ids).await?);
        }
        scope.load(tx, draft).await?;
        let mut targets = Vec::with_capacity(updates.len());
        for ((update, named), content) in updates.iter().zip(named).zip(&prepared.contents) {
            targets.push(if let Update::PutRepresentation(made) = update {
                let id = RepresentationId((self.ids)());
                let (id, there) = insert_text(tx, draft, made, content, id).await?;
                Resolved::Text(id, there)
            } else {
                scope.claim(draft, update, named, &self.ids)?
            });
        }
        apply(draft, prepared, &targets)?;
        let changed = tx.changed_after(&scope.keys, prepared.base, &prepared.seen_own);
        if let Some((key, at)) = changed.await?.into_iter().next() {
            let failure = Failure::conflict(at.0, prepared.base.0);
            return Err(match key {
                ConflictKey::Entry(id) => failure.entry(id),
                ConflictKey::Name(name) => failure.hint(name.as_str()),
                ConflictKey::RelationEnds(kind, from, _) => {
                    failure.entry(from).hint(kind.0.as_str())
                }
                ConflictKey::Block(id, block) => failure.entry(id).hint(block.0.as_str()),
                _ => failure,
            });
        }
        for condition in &prepared.preconditions {
            check(tx, draft, condition).await?;
        }
        scope.check_free(tx).await?;
        Ok(targets)
    }

    fn record(
        &self,
        caller: &Caller,
        prepared: &Prepared,
        catalog: &Catalog,
        results: Vec<ResultId>,
        at: CommitRef,
    ) -> CommitRecord {
        CommitRecord {
            principal: caller.principal.id,
            credential: caller.credential,
            session: prepared.session,
            base: prepared.base,
            seen_own: prepared.seen_own.clone(),
            catalog: catalog.version,
            created: self.clock.wall_time(),
            message: prepared.plan.message.clone(),
            outcome: StoredOutcome {
                key: prepared.plan.key.clone(),
                request_hash: prepared.plan.hash,
                commit: Some(at),
                base: prepared.base,
                results,
            },
        }
    }
}

fn taken(slug: &Name) -> Failure {
    Failure::from(ErrorKind::NameTaken).hint(slug.as_str())
}

fn moved() -> Failure {
    Failure::from(ErrorKind::PreconditionFailed).hint("the session was refreshed meanwhile")
}

impl<'a> Scope<'a> {
    /// Look up the entries that one update names. An earlier update of the commit may
    /// have created a name. The only failure is a name that nothing has.
    async fn resolve(
        &mut self,
        tx: &mut impl CommitTx,
        update: &'a Update,
        ids: &impl Fn() -> Uuid,
    ) -> Result<Named, Failure> {
        Ok(match update {
            Update::Put(put) => Named::Entry(match &put.target {
                Target::New(slug) => {
                    let id = EntryId(ids());
                    self.created.entry(slug).or_insert(id);
                    self.new.insert(id);
                    id
                }
                Target::Existing(id) => self.change(*id),
            }),
            Update::SetProperties(entry, _) => {
                let id = self.find(tx, entry).await?;
                Named::Entry(self.change(id))
            }
            Update::AddRelation(link) => {
                let from = self.find(tx, &link.from).await?;
                let to = self.find(tx, &link.to).await?;
                self.link(from, true);
                self.link(to, false);
                Named::Ends(from, to)
            }
            Update::RemoveRelation(id) => {
                if self.removed.insert(*id, None).is_some() {
                    return Err(ErrorKind::NotFound.into());
                }
                Named::Relation(*id)
            }
            Update::Uncite(entry, block, anchor) => {
                let entry = self.find(tx, entry).await?;
                self.name(entry, true);
                let key = RowKey::Citation(entry, block.clone(), *anchor);
                self.confirmed.remove(&key);
                if !self.uncited.insert(key) {
                    return Err(ErrorKind::NotFound.into());
                }
                Named::Entry(entry)
            }
            Update::Cite(cite) => {
                let entry = self.find(tx, &cite.entry).await?;
                self.link(entry, true);
                match &cite.evidence {
                    Evidence::Anchor(id) => {
                        let key = RowKey::Citation(entry, cite.block.clone(), *id);
                        if self.uncited.contains(&key) {
                            return Err(ErrorKind::NotFound.into());
                        }
                        self.confirmed.insert(key);
                    }
                    Evidence::Quote(revision, _) | Evidence::Proposal(revision, ..) => {
                        self.link(revision.source, false);
                    }
                }
                Named::Entry(entry)
            }
            Update::PutRepresentation(made) => {
                self.link(made.revision.source, false);
                Named::Entry(made.revision.source)
            }
        })
    }

    async fn find(&self, tx: &mut impl CommitTx, entry: &EntryRef) -> Result<EntryId, Failure> {
        match entry {
            EntryRef::Name(name) if self.created.contains_key(name) => Ok(self.created[name]),
            entry => find(tx, entry).await,
        }
    }

    fn change(&mut self, id: EntryId) -> EntryId {
        if !self.new.contains(&id) {
            self.changed.insert(id);
            self.gaining.insert(id);
        }
        id
    }

    /// Name an entry in a relation, citation or text to add.
    fn link(&mut self, id: EntryId, states: bool) {
        self.name(id, states);
        if !self.new.contains(&id) {
            self.gaining.insert(id);
        }
    }

    /// Name an entry in a relation or citation to close.
    fn name(&mut self, id: EntryId, states: bool) {
        if !self.new.contains(&id) {
            *self.linked.entry(id).or_default() |= states;
        }
    }

    /// Record the conflict keys of one update and assign its new IDs.
    fn claim(
        &mut self,
        draft: &Draft<'_>,
        update: &Update,
        named: Named,
        ids: &impl Fn() -> Uuid,
    ) -> Result<Resolved, Failure> {
        Ok(match (update, named) {
            (Update::Put(put), Named::Entry(id)) => {
                if let Target::New(slug) = &put.target {
                    if !self.add(ConflictKey::Name(slug.clone())) {
                        return Err(taken(slug));
                    }
                } else {
                    self.add(ConflictKey::Entry(id));
                }
                Resolved::Entry(id)
            }
            (Update::SetProperties(..), Named::Entry(id)) => {
                if self.changed.contains(&id) {
                    self.add(ConflictKey::Entry(id));
                }
                Resolved::Entry(id)
            }
            // A citation changes one block's evidence, not the entry.
            (Update::Cite(cite), Named::Entry(id)) => {
                self.add(ConflictKey::Block(id, cite.block.clone()));
                let anchor = match &cite.evidence {
                    Evidence::Anchor(anchor) => *anchor,
                    _ => AnchorId(ids()),
                };
                Resolved::Citation(id, anchor)
            }
            (Update::Uncite(_, block, _), Named::Entry(id)) => {
                self.add(ConflictKey::Block(id, block.clone()));
                Resolved::Closed
            }
            (Update::RemoveRelation(_), Named::Relation(id)) => {
                let relation = self.removed.get(&id).and_then(Option::as_ref);
                let Relation { kind, from, to, .. } = relation.ok_or(ErrorKind::Internal)?;
                let ends = ConflictKey::RelationEnds(kind.clone(), *from, *to);
                self.freed.insert(ends);
                self.add(ConflictKey::Relation(id));
                Resolved::Closed
            }
            // A relation changes neither entry, so its only key is its type and ends.
            (Update::AddRelation(link), Named::Ends(from, to)) => {
                let symmetric = draft.relation_type(&link.kind)?.symmetric;
                let key = ConflictKey::relation_ends(link.kind.clone(), from, to, symmetric);
                let ConflictKey::RelationEnds(kind, from, to) = key.clone() else {
                    return Err(ErrorKind::Internal.into());
                };
                if self.freed.contains(&key) {
                    self.replaced.insert(key.clone());
                }
                if !self.add(key) {
                    return Err(ErrorKind::RelationExists.into());
                }
                Resolved::Relation(Relation {
                    id: RelationId(ids()),
                    kind,
                    from,
                    to,
                    properties: link.properties.clone(),
                })
            }
            _ => return Err(ErrorKind::Internal.into()),
        })
    }

    /// Add a conflict key. Returns false if an earlier update has it too.
    fn add(&mut self, key: ConflictKey) -> bool {
        let first = self.claimed.insert(key.clone());
        if first {
            self.keys.push(key);
        }
        first
    }

    /// Read every existing entry the commit names. One that is missing looks like one
    /// that is hidden.
    async fn load(&mut self, tx: &mut impl CommitTx, draft: &mut Draft<'_>) -> Result<(), Failure> {
        let confirmed = load_edges(tx, self.confirmed.iter().cloned(), as_citation).await?;
        for citation in &confirmed {
            self.link(citation.source, false);
        }
        let uncited = load_edges(tx, self.uncited.iter().cloned(), as_citation).await?;
        for citation in &uncited {
            self.name(citation.source, false);
        }
        let removed = self.removed.keys().copied().map(RowKey::Relation);
        for relation in load_edges(tx, removed, as_relation).await? {
            self.name(relation.from, false);
            self.name(relation.to, false);
            self.removed.insert(relation.id, Some(relation));
        }
        let ids: BTreeSet<_> = self.changed.iter().chain(self.linked.keys()).collect();
        let ids: Vec<_> = ids.into_iter().copied().collect();
        let keys: Vec<_> = ids.iter().map(|id| RowKey::Entry(*id)).collect();
        let rows = tx.current(&keys).await?;
        if rows.len() < keys.len() {
            return Err(ErrorKind::NotFound.into());
        }
        let mut entries = Vec::with_capacity(rows.len());
        for version in &rows {
            let Row::Entry(entry) = &*version.row else {
                return Err(ErrorKind::Internal.into());
            };
            draft.visible(entry)?;
            entries.push(entry);
        }
        let gaining: Vec<_> = self.gaining.iter().copied().collect();
        if let Some(id) = tx.erased(&gaining).await?.first() {
            return Err(Failure::from(ErrorKind::Erased).entry(*id));
        }
        for entry in entries {
            if self.changed.contains(&entry.id) {
                draft.load(entry.clone())?;
            } else {
                draft.link(entry, self.linked.get(&entry.id) == Some(&true))?;
            }
        }
        for citation in confirmed {
            draft.confirm(citation);
        }
        for citation in uncited {
            draft.uncite(citation);
        }
        for relation in self.removed.values().flatten() {
            draft.unrelate(relation.clone())?;
        }
        Ok(())
    }

    /// Refuse a name or a relation that is already there.
    async fn check_free(&self, tx: &mut impl CommitTx) -> Result<(), Failure> {
        for slug in self.created.keys() {
            if tx.name_owner(slug).await?.is_some() {
                return Err(taken(slug));
            }
        }
        for key in &self.keys {
            let ConflictKey::RelationEnds(kind, from, to) = key else {
                continue;
            };
            // Nothing can already join an entry that this commit creates. The relation that
            // joined these ends may be one that this commit closes.
            if self.new.contains(from) || self.new.contains(to) || self.replaced.contains(key) {
                continue;
            }
            if let Some(live) = tx.relation_between(kind, *from, *to).await? {
                let failure = Failure::from(ErrorKind::RelationExists).entry(*from);
                return Err(failure.hint(format!("relation {}", live.id.0)));
            }
        }
        Ok(())
    }
}

/// Check that the caller holds every permission somewhere. Each entry is checked later.
pub(super) fn authorize(
    caller: &Caller,
    access: Option<&Access>,
    needs: &BTreeSet<Permission>,
) -> Result<(), Failure> {
    for permission in needs {
        if allowed(caller, access, *permission)?.is_empty() {
            return Err(ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

fn as_relation(row: &Row) -> Option<&Relation> {
    match row {
        Row::Relation(relation) => Some(relation),
        _ => None,
    }
}

fn as_citation(row: &Row) -> Option<&Citation> {
    match row {
        Row::Citation(citation) => Some(citation),
        _ => None,
    }
}

/// Read relations or citations that the request names. One that is missing looks like one that
/// is hidden.
async fn load_edges<T: Clone>(
    tx: &mut impl CommitTx,
    keys: impl Iterator<Item = RowKey>,
    edge: impl Fn(&Row) -> Option<&T>,
) -> Result<Vec<T>, Failure> {
    let keys: Vec<_> = keys.collect();
    let rows = tx.current(&keys).await?;
    if rows.len() < keys.len() {
        return Err(ErrorKind::NotFound.into());
    }
    let edges = rows.iter().map(|version| edge(&version.row).cloned());
    let edges: Option<_> = edges.collect();
    edges.ok_or_else(|| ErrorKind::Internal.into())
}

/// Look up the revision and any text that has the same key, then insert the new text.
async fn insert_text(
    tx: &mut impl CommitTx,
    draft: &mut Draft<'_>,
    made: &Extract,
    content: &Stored,
    id: RepresentationId,
) -> Result<(RepresentationId, bool), Failure> {
    let SourceRevision { source, number } = made.revision;
    let revision = tx.current(&[RowKey::Revision(source, number)]).await?.pop();
    let revision = revision.ok_or(ErrorKind::NotFound)?;
    let Row::Revision(revision) = &*revision.row else {
        return Err(ErrorKind::Internal.into());
    };
    let key = RepresentationKey {
        input: revision.blob.sha256,
        producer: made.producer.clone(),
        version: made.version.clone(),
        config: made.config.clone(),
    };
    let stored = tx.current(&[RowKey::Representation(key.clone())]).await?;
    let stored = stored.first().and_then(|stored| match &*stored.row {
        Row::Representation(stored) => Some(stored.clone()),
        _ => None,
    });
    let text = Representation {
        id,
        key,
        text: content.body.ok_or(ErrorKind::Internal)?,
        layout: content.layout,
        extracted: made.properties.clone(),
    };
    draft.represent(made.revision, text, stored)
}

async fn find(tx: &mut impl CommitTx, entry: &EntryRef) -> Result<EntryId, Failure> {
    match entry {
        EntryRef::Id(id) => Ok(*id),
        EntryRef::Name(name) => tx
            .name_owner(name)
            .await?
            .ok_or_else(|| ErrorKind::NotFound.into()),
    }
}

async fn check(
    tx: &mut impl CommitTx,
    draft: &Draft<'_>,
    condition: &Condition,
) -> Result<(), Failure> {
    let holds = match condition {
        Condition::Absent(name) => tx.name_owner(name).await?.is_none(),
        Condition::EntryAt(entry, at) => {
            let id = find(tx, entry).await?;
            let row = tx.current(&[RowKey::Entry(id)]).await?.pop();
            let row = row.ok_or(ErrorKind::NotFound)?;
            if let Row::Entry(entry) = &*row.row {
                draft.visible(entry)?;
            }
            row.at.seq <= *at
        }
    };
    if holds {
        return Ok(());
    }
    let hint = match condition {
        Condition::Absent(name) => format!("{:?} exists", name.as_str()),
        Condition::EntryAt(..) => "the entry changed after the stated commit".to_owned(),
    };
    Err(Failure::from(ErrorKind::PreconditionFailed).hint(hint))
}

/// Run the updates in request order.
fn apply(draft: &mut Draft<'_>, prepared: &Prepared, targets: &[Resolved]) -> Result<(), Failure> {
    let updates = prepared.plan.updates.iter().zip(&prepared.contents);
    for (index, ((update, content), target)) in updates.zip(targets).enumerate() {
        match (update, target) {
            (Update::AddRelation(_), Resolved::Relation(relation)) => {
                draft.relate(relation.clone());
            }
            (Update::Cite(cite), Resolved::Citation(entry, id)) => {
                // A citation to confirm was handed over when it was loaded.
                if !matches!(cite.evidence, Evidence::Anchor(_)) {
                    let passage = prepared.passages.get(&index).ok_or(ErrorKind::NotFound)?;
                    draft.cite(*entry, cite.block.clone(), anchor(*id, passage)?);
                }
            }
            // Text was inserted when it was looked up, and what to close was handed over when
            // it was loaded.
            (Update::PutRepresentation(_), Resolved::Text(..))
            | (Update::RemoveRelation(_) | Update::Uncite(..), Resolved::Closed) => {}
            (Update::SetProperties(_, patch), Resolved::Entry(id)) => draft.patch(*id, patch)?,
            (Update::Put(put), Resolved::Entry(id)) => {
                let version = NewVersion {
                    kind: put.kind.clone(),
                    label: put.label.clone(),
                    properties: put.properties.clone(),
                    body: content.body,
                    blocks: content.blocks.clone(),
                };
                match &put.target {
                    Target::New(slug) => draft.create(*id, slug.clone(), version)?,
                    Target::Existing(_) => draft.replace(*id, version)?,
                }
            }
            _ => return Err(ErrorKind::Internal.into()),
        }
    }
    Ok(())
}

fn anchor(id: AnchorId, passage: &Passage) -> Result<Anchor, Failure> {
    let selectors = serde_json::to_value(&passage.selectors);
    Ok(Anchor {
        id,
        source: passage.revision.source,
        revision: passage.revision.number,
        representation: Some(passage.representation),
        matcher: Name::new(MATCHER).map_err(|_| ErrorKind::Internal)?,
        selectors: selectors.map_err(|_| ErrorKind::Internal)?,
        quote_hash: Some(passage.quote_hash),
    })
}

/// One result per update that has an ID to report, in update order.
fn results(plan: &Plan, targets: &[Resolved]) -> Vec<ResultId> {
    let updates = plan.updates.iter().zip(targets);
    let results = updates.filter_map(|(update, target)| {
        let (id, reused) = match (update, target) {
            (Update::Put(put), Resolved::Entry(id)) => {
                (id.0, matches!(put.target, Target::Existing(_)))
            }
            (_, Resolved::Relation(relation)) => (relation.id.0, false),
            (Update::Cite(cite), Resolved::Citation(_, id)) => {
                (id.0, matches!(cite.evidence, Evidence::Anchor(_)))
            }
            (_, Resolved::Text(id, there)) => (id.0, *there),
            _ => return None,
        };
        Some(ResultId {
            id,
            reused,
            revision: None,
        })
    });
    results.collect()
}

fn replay(plan: &Plan, outcome: &StoredOutcome) -> Result<CommitResponse, Failure> {
    if outcome.request_hash == plan.hash {
        // Warnings are advice about the first attempt and are not kept.
        Ok(respond(plan, outcome, Vec::new()))
    } else {
        Err(ErrorKind::IdempotencyMismatch.into())
    }
}

/// Describe a stored outcome. The first answer and a retry's answer are built alike.
fn respond(plan: &Plan, outcome: &StoredOutcome, warnings: Vec<String>) -> CommitResponse {
    let mut entries = HashMap::new();
    let mut anchors = Vec::new();
    let mut representation_ids = Vec::new();
    let mut results = outcome.results.iter().map(|result| result.id.to_string());
    for update in &plan.updates {
        let id = match update {
            Update::SetProperties(..) | Update::RemoveRelation(_) | Update::Uncite(..) => {
                continue;
            }
            _ => results.next(),
        };
        let Some(id) = id else {
            break;
        };
        match update {
            Update::Put(Put {
                target: Target::New(slug),
                ..
            }) => _ = entries.insert(slug.as_str().to_owned(), id),
            Update::Cite(_) => anchors.push(id),
            Update::PutRepresentation(_) => representation_ids.push(id),
            _ => {}
        }
    }
    let assigned = outcome.results.iter().filter(|result| !result.reused);
    CommitResponse {
        commit: outcome.commit.map(|at| v1::CommitRef {
            seq: at.seq.0,
            id: at.id.0.to_string(),
        }),
        assigned_ids: assigned.map(|result| result.id.to_string()).collect(),
        entries,
        anchors,
        representation_ids,
        warnings,
        snapshot: outcome.commit.and_then(|at| following(plan, outcome, at)),
        ..CommitResponse::default()
    }
}

/// The request's snapshot plus the new commit. Without a session there is none.
fn following(plan: &Plan, outcome: &StoredOutcome, at: CommitRef) -> Option<String> {
    let mut token = match &plan.context {
        Context::Session(session) => Token {
            session: Some(*session),
            base: outcome.base,
            own: Vec::new(),
            tip: None,
        },
        Context::Snapshot(token) if token.session.is_some() => token.clone(),
        Context::Snapshot(_) | Context::Base(_) => return None,
    };
    token.own.push(at.seq);
    token.tip = Some(at.id);
    Some(token.encode())
}
