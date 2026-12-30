//! Validate the final state of the touched keys before committing any of them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tuskdb_common::model::{
    AnchorId, BlobKey, CommitRef, ConflictKey, EntryId, Name, RepresentationId, Seq,
};

use crate::feed::ChangeEvent;
use crate::model::{
    Anchor, CatalogVersion, CommitRecord, ComparisonKey, Relation, Representation, Revision, Row,
    RowChange, RowKey, TenantState, VersionedRow, binding, conflicts, touches,
};
use crate::traits::StoreError;

use super::super::versions::{REPRESENTATION, REVISION};
use super::super::{save_blob, save_version, scrub_version};
use super::{
    Result, Sql, StoredChange, blob, broken, current, decode, is_erased, json, latest_revision,
    representation, row_key,
};

/// Rows scrubbed at a time, so an erasure holds few of a source's versions in memory.
const PAGE: usize = 32;

pub(super) struct Batch {
    changes: Vec<RowChange>,
    names: HashMap<Name, Option<EntryId>>,
    // Previous owner of each name whose row this batch replaces or deletes.
    released: HashMap<Name, EntryId>,
    conflicts: HashSet<ConflictKey>,
    touched: HashSet<(EntryId, Option<EntryId>)>,
    replacements: HashSet<EntryId>,
}

impl Batch {
    pub(super) fn prepare(
        db: &dyn Sql,
        event: &ChangeEvent,
        catalog: CatalogVersion,
        changes: Vec<RowChange>,
        mut known: HashMap<RowKey, VersionedRow>,
    ) -> Result<Self> {
        let at = event.at;
        let mut batch = Self {
            changes,
            names: HashMap::new(),
            released: HashMap::new(),
            conflicts: HashSet::new(),
            touched: HashSet::new(),
            replacements: HashSet::new(),
        };
        // Each row, and whether an earlier version of it is live.
        let mut rows = HashMap::with_capacity(batch.changes.len());
        let mut erased = HashSet::new();
        let mut redacted = HashSet::new();
        let mut catalog_changed = false;
        let mut principals = HashSet::new();
        let mut credentials = HashSet::new();
        let mut tenants = HashSet::new();
        // Release all old names before checking the new namespace, including swaps.
        for change in &batch.changes {
            let key = match change {
                RowChange::Put(row) => row.key(),
                RowChange::Delete(key) => key.clone(),
                RowChange::Catalog(next) => {
                    if catalog_changed || catalog.0.checked_add(1) != Some(next.version.0) {
                        return Err(broken());
                    }
                    catalog_changed = true;
                    continue;
                }
                RowChange::Account(id, _) => {
                    if !principals.insert(*id) {
                        return Err(broken());
                    }
                    continue;
                }
                RowChange::Credential(_, id, _) => {
                    if !credentials.insert(*id) {
                        return Err(broken());
                    }
                    continue;
                }
                RowChange::Tenant(id, _) => {
                    if !tenants.insert(*id) {
                        return Err(broken());
                    }
                    continue;
                }
                RowChange::Redact(id, seq) => {
                    if *seq >= at.seq || erased.contains(id) || !redacted.insert((*id, *seq)) {
                        return Err(broken());
                    }
                    redaction_target(db, *id, *seq)?;
                    batch.conflicts.insert(ConflictKey::Entry(*id));
                    batch.touched.insert((*id, None));
                    // Scrubbed text conflicts with citations to any of its blocks.
                    batch.replacements.insert(*id);
                    continue;
                }
                RowChange::Erase(id) => {
                    // Erasing twice would release the source's blobs twice.
                    if !erased.insert(*id) || is_erased(db, *id)? {
                        return Err(broken());
                    }
                    if db
                        .one(
                            "SELECT row_key FROM versions WHERE tenant_id = ?1 AND row_key = ?2 LIMIT 1",
                            &[&row_key(&RowKey::Entry(*id))],
                        )?
                        .is_none()
                    {
                        return Err(StoreError::NotFound);
                    }
                    batch.conflicts.insert(ConflictKey::Entry(*id));
                    batch.touched.insert((*id, None));
                    batch.replacements.insert(*id);
                    continue;
                }
            };
            let old = match known.remove(&key) {
                Some(version) => Some(version),
                None => current(db, &key)?,
            };
            if rows.insert(key.clone(), old.is_some()).is_some() {
                return Err(broken());
            }
            if key.append_only() && (old.is_some() || matches!(change, RowChange::Delete(_))) {
                return Err(broken());
            }
            if let Some(version) = &old {
                conflicts(&version.row, &mut batch.conflicts);
                touches(&version.row, &mut batch.touched);
                if let Some((name, owner)) = binding(&version.row) {
                    batch.names.insert(name.clone(), None);
                    batch.released.insert(name.clone(), owner);
                }
            } else if matches!(change, RowChange::Delete(_)) {
                return Err(broken());
            }
            if let RowKey::Entry(id) = key
                && replaces_body(old.as_ref(), change)
            {
                batch.replacements.insert(id);
            }
        }
        let mut sources = HashSet::new();
        let mut joined = HashSet::new();
        let mut captured = Captured::default();
        for change in &batch.changes {
            if let RowChange::Put(row) = change {
                captured.add(row)?;
            }
        }
        for change in &batch.changes {
            let RowChange::Put(row) = change else {
                continue;
            };
            if let Some((name, id)) = binding(row) {
                // The key of the live names refuses one that another entry has.
                if batch
                    .names
                    .insert(name.clone(), Some(id))
                    .flatten()
                    .is_some()
                {
                    return Err(broken());
                }
            }
            conflicts(row, &mut batch.conflicts);
            touches(row, &mut batch.touched);
            if row.blobs().any(|key| key.tenant != event.tenant) {
                return Err(StoreError::MissingBlob);
            }
            if let Row::Relation(Relation { kind, from, to, .. }) = row.as_ref()
                && !joined.insert((kind, *from, *to))
            {
                return Err(broken());
            }
            let source = match row.as_ref() {
                Row::Entry(entry) => {
                    let unmapped = entry.body.is_none() && !entry.blocks.is_empty();
                    if unmapped || erased.contains(&entry.id) {
                        return Err(broken());
                    }
                    continue;
                }
                Row::Comparison(comparison) => {
                    captured.check_comparison(db, &comparison.key)?;
                    comparison.key.source
                }
                Row::Anchor(anchor) => {
                    captured.check_anchor(db, anchor)?;
                    anchor.source
                }
                Row::Citation(citation) => {
                    if captured
                        .anchor(db, citation.anchor)?
                        .map(|(source, _)| source)
                        != Some(citation.source)
                    {
                        return Err(broken());
                    }
                    // An erased source gets no new citations. Those it has still change state.
                    if rows.get(&row.key()) == Some(&true) {
                        continue;
                    }
                    citation.source
                }
                Row::Source(source) => {
                    captured.check_source(db, source.entry)?;
                    source.entry
                }
                Row::Revision(revision) => {
                    captured.check_revision(db, revision)?;
                    revision.source
                }
                Row::Representation(made) => {
                    captured.check_representation(db, made)?;
                    continue;
                }
                _ => continue,
            };
            if !sources.insert(source) {
                continue;
            }
            if erased.contains(&source) || is_erased(db, source)? {
                return Err(broken());
            }
        }
        Ok(batch)
    }

    pub(super) fn publish(
        self,
        db: &dyn Sql,
        record: &CommitRecord,
        event: &ChangeEvent,
    ) -> Result<()> {
        let seq = event.at.seq.0.to_string();
        db.execute(
            "INSERT INTO commits (tenant_id, seq, commit_id, principal, payload)
             VALUES (?1, CAST(?2 AS BIGINT), ?3, ?4, ?5)",
            &[
                &seq,
                &event.at.id.0.to_string(),
                &record.principal.0.to_string(),
                &json(record)?,
            ],
        )?;
        // The commit has the answer to a retry in its record, so the key only points there.
        let key = &record.outcome.key;
        db.execute(
            "INSERT INTO outcomes (tenant_id, requester, request_key, seq, payload)
             VALUES (?1, ?2, ?3, CAST(?4 AS BIGINT), '')",
            &[&key.requester.0.to_string(), key.name.as_str(), &seq],
        )?;
        for (ordinal, change) in self.changes.iter().enumerate() {
            let key = save_change(db, change, event.at)?;
            let payload = match change {
                RowChange::Put(_) => String::new(),
                RowChange::Catalog(catalog) => json(&StoredChange::Catalog(catalog.version))?,
                _ => json(&StoredChange::Other(change.clone()))?,
            };
            db.execute(
                "INSERT INTO row_changes (tenant_id, seq, ordinal, row_key, payload)
                 VALUES (?1, CAST(?2 AS BIGINT), CAST(?3 AS BIGINT), ?4, ?5)",
                &[&seq, &ordinal.to_string(), &key, &payload],
            )?;
        }
        // Increments above must precede decrements when a replacement reuses a blob
        // from the very version being redacted. Never retire that blob mid-batch.
        for change in &self.changes {
            match change {
                RowChange::Redact(id, seq) => scrub(db, redaction_target(db, *id, *seq)?)?,
                RowChange::Erase(id) => erase(db, *id)?,
                _ => {}
            }
        }
        self.save_indexes(db, &seq)?;
        db.execute(
            "INSERT INTO outbox (tenant_id, seq, payload) VALUES (?1, CAST(?2 AS BIGINT), ?3)",
            &[&seq, &json(event)?],
        )
    }

    fn save_indexes(mut self, db: &dyn Sql, seq: &str) -> Result<()> {
        for (name, id) in self.names {
            let previous = self.released.get(&name);
            if previous.is_some() && previous == id.as_ref() {
                continue;
            }
            let owner = id.map(|id| id.0.to_string()).unwrap_or_default();
            db.execute(
                "INSERT INTO names (tenant_id, name, seq, owner) VALUES (?1, ?2, CAST(?3 AS BIGINT), ?4)",
                &[name.as_str(), seq, &owner],
            )?;
            // Only a new claim inserts, so the key rejects a name that is still owned.
            match (previous.is_some(), id) {
                (true, None) => {
                    db.execute(
                        "DELETE FROM live_names WHERE tenant_id = ?1 AND name = ?2",
                        &[name.as_str()],
                    )?;
                }
                (true, Some(_)) => db.execute(
                    "UPDATE live_names SET owner = ?2 WHERE tenant_id = ?1 AND name = ?3",
                    &[&owner, name.as_str()],
                )?,
                (false, Some(_)) => db.execute(
                    "INSERT INTO live_names (tenant_id, name, owner) VALUES (?1, ?2, ?3)",
                    &[name.as_str(), &owner],
                )?,
                (false, None) => return Err(broken()),
            }
            self.conflicts.insert(ConflictKey::Name(name));
        }
        for key in self.conflicts {
            db.execute(
                "INSERT INTO conflicts (tenant_id, conflict_key, seq)
                 VALUES (?1, ?2, CAST(?3 AS BIGINT))",
                &[&json(&key)?, seq],
            )?;
        }
        for (entry, other) in self.touched {
            let other = other.map(|id| id.0.to_string()).unwrap_or_default();
            db.execute(
                "INSERT INTO touches (tenant_id, entry_id, seq, other_id)
                 VALUES (?1, ?2, CAST(?3 AS BIGINT), ?4)",
                &[&entry.0.to_string(), seq, &other],
            )?;
        }
        for id in self.replacements {
            db.execute(
                "INSERT INTO replacements (tenant_id, entry_id, seq) VALUES (?1, ?2, CAST(?3 AS BIGINT))",
                &[&id.0.to_string(), seq],
            )?;
        }
        Ok(())
    }
}

// What a batch captures. Its rows can refer to each other in any order.
#[derive(Default)]
struct Captured {
    entries: HashSet<EntryId>,
    sources: HashSet<EntryId>,
    // Raw bytes of each new revision and representation.
    revisions: HashMap<EntryId, (u64, [u8; 32])>,
    representations: HashMap<RepresentationId, [u8; 32]>,
    anchors: HashMap<AnchorId, (EntryId, u64)>,
}

impl Captured {
    fn add(&mut self, row: &Row) -> Result<()> {
        let fresh = match row {
            Row::Entry(entry) => self.entries.insert(entry.id),
            // One origin per entry, and one new revision of a source per commit.
            Row::Source(source) => self.sources.insert(source.entry),
            Row::Revision(Revision {
                source,
                number,
                blob,
                ..
            }) => {
                let revision = (*number, blob.sha256);
                self.revisions.insert(*source, revision).is_none()
            }
            Row::Representation(made) => {
                let input = made.key.input;
                self.representations.insert(made.id, input).is_none()
            }
            Row::Anchor(anchor) => {
                let place = (anchor.source, anchor.revision);
                self.anchors.insert(anchor.id, place).is_none()
            }
            _ => true,
        };
        if fresh { Ok(()) } else { Err(broken()) }
    }

    fn check_source(&self, db: &dyn Sql, entry: EntryId) -> Result<()> {
        let known = self.entries.contains(&entry) || current(db, &RowKey::Entry(entry))?.is_some();
        if known && !is_source(db, entry)? {
            Ok(())
        } else {
            Err(broken())
        }
    }

    fn check_revision(&self, db: &dyn Sql, revision: &Revision) -> Result<()> {
        let source = revision.source;
        let latest = latest_revision(db, source)?.map_or(0, |latest| latest.number);
        let known = self.sources.contains(&source) || is_source(db, source)?;
        if known && latest.checked_add(1) == Some(revision.number) {
            Ok(())
        } else {
            Err(broken())
        }
    }

    // Without a source that still holds its raw bytes, nothing could ever erase the text.
    fn check_representation(&self, db: &dyn Sql, made: &Representation) -> Result<()> {
        let input = &made.key.input;
        let new = self.revisions.values().any(|(_, bytes)| bytes == input);
        let held = new || is_held(db, input)?;
        if held && representation(db, made.id)?.is_none() {
            Ok(())
        } else {
            Err(broken())
        }
    }
}

impl Captured {
    /// Source and revision of an anchor.
    fn anchor(&self, db: &dyn Sql, id: AnchorId) -> Result<Option<(EntryId, u64)>> {
        if let Some(place) = self.anchors.get(&id) {
            return Ok(Some(*place));
        }
        let stored = current(db, &RowKey::Anchor(id))?;
        Ok(stored.and_then(|version| match version.row.as_ref() {
            Row::Anchor(anchor) => Some((anchor.source, anchor.revision)),
            _ => None,
        }))
    }

    // Whether the representation was made from the bytes of this revision.
    fn is_made_from(
        &self,
        db: &dyn Sql,
        id: RepresentationId,
        (source, number): (EntryId, u64),
    ) -> Result<bool> {
        let bytes = match self.revisions.get(&source) {
            Some((new, bytes)) if *new == number => Some(*bytes),
            _ => current(db, &RowKey::Revision(source, number))?.and_then(|version| match version
                .row
                .as_ref()
            {
                Row::Revision(revision) => Some(revision.blob.sha256),
                _ => None,
            }),
        };
        let input = match self.representations.get(&id) {
            Some(input) => Some(*input),
            None => representation(db, id)?.map(|made| made.key.input),
        };
        Ok(bytes.is_some() && bytes == input)
    }

    fn check_anchor(&self, db: &dyn Sql, anchor: &Anchor) -> Result<()> {
        let place = (anchor.source, anchor.revision);
        let complete = anchor.quote_hash.is_some() && !anchor.selectors.is_null();
        match anchor.representation {
            Some(id) if complete && self.is_made_from(db, id, place)? => Ok(()),
            _ => Err(broken()),
        }
    }

    fn check_comparison(&self, db: &dyn Sql, key: &ComparisonKey) -> Result<()> {
        let later = self
            .anchor(db, key.anchor)?
            .is_some_and(|(source, revision)| source == key.source && revision < key.revision);
        let place = (key.source, key.revision);
        if later && self.is_made_from(db, key.representation, place)? {
            Ok(())
        } else {
            Err(broken())
        }
    }
}

fn is_source(db: &dyn Sql, entry: EntryId) -> Result<bool> {
    let row = db.one(
        "SELECT row_key FROM versions
         WHERE tenant_id = ?1 AND source_id = ?2 AND category = 'source' LIMIT 1",
        &[&entry.0.to_string()],
    )?;
    Ok(row.is_some())
}

/// Whether a source that is not erased has a revision with these raw bytes.
fn is_held(db: &dyn Sql, input: &[u8; 32]) -> Result<bool> {
    let row = db.one(
        "SELECT v.row_key FROM versions v
         WHERE v.tenant_id = ?1 AND v.target_id = ?2 AND v.category = 'revision'
         AND NOT EXISTS (SELECT 1 FROM erased z
                         WHERE z.tenant_id = ?1 AND z.entry_id = v.source_id) LIMIT 1",
        &[&hex::encode(input)],
    )?;
    Ok(row.is_some())
}

fn replaces_body(old: Option<&VersionedRow>, change: &RowChange) -> bool {
    let (Some(old), RowChange::Put(next)) = (old, change) else {
        return true;
    };
    !matches!((old.row.as_ref(), next.as_ref()), (Row::Entry(a), Row::Entry(b))
        if a.body == b.body && a.blocks == b.blocks)
}

fn save_change(db: &dyn Sql, change: &RowChange, at: CommitRef) -> Result<String> {
    match change {
        RowChange::Put(row) => {
            for key in row.blobs() {
                update_reference(db, key, 1)?;
            }
            if let Row::Entry(entry) = row.as_ref() {
                db.execute(
                    "INSERT INTO entry_access (tenant_id, entry_id, kind, label)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (tenant_id, entry_id)
                     DO UPDATE SET kind = excluded.kind, label = excluded.label",
                    &[
                        &entry.id.0.to_string(),
                        entry.kind.as_str(),
                        entry.label.as_str(),
                    ],
                )?;
            }
            let key = row.key();
            let version = VersionedRow {
                at,
                row: row.clone(),
                redacted: false,
            };
            save_version(db, &key, at.seq, Some(&version))?;
            let stored = row_key(&key);
            if matches!(row.as_ref(), Row::Citation(_)) {
                db.execute(
                    "INSERT INTO live_citations (tenant_id, row_key, seq)
                     VALUES (?1, ?2, CAST(?3 AS BIGINT))
                     ON CONFLICT (tenant_id, row_key) DO UPDATE SET seq = excluded.seq",
                    &[&stored, &at.seq.0.to_string()],
                )?;
            }
            return Ok(stored);
        }
        RowChange::Delete(key) => {
            save_version(db, key, at.seq, None)?;
            if matches!(key, RowKey::Citation(..)) {
                db.execute(
                    "DELETE FROM live_citations WHERE tenant_id = ?1 AND row_key = ?2",
                    &[&row_key(key)],
                )?;
            }
        }
        RowChange::Catalog(catalog) => db.execute(
            "INSERT INTO catalogs (tenant_id, revision, commit_id, payload)
             VALUES (?1, CAST(?2 AS BIGINT), ?3, ?4)",
            &[
                &catalog.version.0.to_string(),
                &at.id.0.to_string(),
                &json(catalog)?,
            ],
        )?,
        RowChange::Credential(principal, credential, issued) => db.execute(
            "INSERT INTO credentials (tenant_id, credential_id, principal_id, payload)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (tenant_id, credential_id) DO UPDATE SET payload = excluded.payload",
            &[
                &credential.0.to_string(),
                &principal.0.to_string(),
                &json(issued)?,
            ],
        )?,
        RowChange::Account(principal, account) => db.execute(
            "INSERT INTO principals (tenant_id, principal_id, payload) VALUES (?1, ?2, ?3)
             ON CONFLICT (tenant_id, principal_id) DO UPDATE SET payload = excluded.payload",
            &[&principal.0.to_string(), &json(account)?],
        )?,
        RowChange::Tenant(id, tenant) => db.execute(
            "INSERT INTO tenants (tenant_id, managed_id, name, active, payload)
             VALUES (?1, ?2, NULLIF(?3, ''), ?4, ?5)
             ON CONFLICT (tenant_id, managed_id) DO UPDATE
             SET name = excluded.name, active = excluded.active, payload = excluded.payload",
            &[
                &id.0.to_string(),
                match tenant.state {
                    TenantState::Active | TenantState::Suspended => tenant.name.as_str(),
                    TenantState::Deleting => "",
                },
                &(tenant.state == TenantState::Active).to_string(),
                &json(tenant)?,
            ],
        )?,
        RowChange::Redact(..) | RowChange::Erase(_) => {}
    }
    Ok(String::new())
}

fn update_reference(db: &dyn Sql, key: BlobKey, delta: isize) -> Result<()> {
    let mut record = blob(db, key)?.ok_or(StoreError::MissingBlob)?;
    record.adjust(delta)?;
    save_blob(db, key, record)
}

fn redaction_target(db: &dyn Sql, id: EntryId, seq: Seq) -> Result<VersionedRow> {
    let key = row_key(&RowKey::Entry(id));
    let payload = db
        .one(
            "SELECT payload FROM versions
         WHERE tenant_id = ?1 AND row_key = ?2 AND seq = CAST(?3 AS BIGINT) AND payload <> ''",
            &[&key, &seq.0.to_string()],
        )?
        .ok_or(StoreError::NotFound)?;
    let row: VersionedRow = decode(&payload)?;
    if row.redacted {
        return Err(broken());
    }
    Ok(row)
}

fn scrub(db: &dyn Sql, mut version: VersionedRow) -> Result<()> {
    match Arc::make_mut(&mut version.row) {
        Row::Entry(entry) => {
            entry.properties.clear();
            entry.blocks.clear();
            if let Some(key) = entry.body.take() {
                update_reference(db, key, -1)?;
            }
        }
        Row::Comparison(comparison) => comparison.candidates.clear(),
        Row::Anchor(anchor) => {
            anchor.representation = None;
            anchor.selectors = serde_json::Value::Null;
            anchor.quote_hash = None;
        }
        _ => return Err(broken()),
    }
    version.redacted = true;
    scrub_version(db, &version)
}

fn erase(db: &dyn Sql, id: EntryId) -> Result<()> {
    let source = id.0.to_string();
    db.execute(
        "INSERT INTO erased (tenant_id, entry_id) VALUES (?1, ?2)
         ON CONFLICT (tenant_id, entry_id) DO NOTHING",
        &[&source],
    )?;
    // Keyset pages keep erasure independent of the source's total revision count.
    // A single sequence can contain several comparisons for the same source.
    for category in ["entry", "anchor", "comparison"] {
        let mut seq = String::from("0");
        let mut key = String::new();
        loop {
            let page = db.query(
                &format!(
                    "SELECT payload FROM versions
                 WHERE tenant_id = ?1 AND source_id = ?2 AND category = ?3 AND payload <> ''
                 AND (seq, row_key) > (CAST(?4 AS BIGINT), ?5)
                 ORDER BY seq, row_key LIMIT {PAGE}"
                ),
                &[&source, category, &seq, &key],
            )?;
            if page.is_empty() {
                break;
            }
            for payload in page {
                let version: VersionedRow = decode(&payload)?;
                seq = version.at.seq.0.to_string();
                key = row_key(&version.row.key());
                if !version.redacted {
                    scrub(db, version)?;
                }
            }
        }
    }
    release_revisions(db, id)
}

// The revision rows stay, so history still names what was captured. Their bytes are
// released, and so is any text made from bytes that no other source holds.
fn release_revisions(db: &dyn Sql, id: EntryId) -> Result<()> {
    let end = format!("{REVISION}{}~", id.0);
    let mut key = format!("{REVISION}{}", id.0);
    loop {
        let page = db.query(
            &format!("SELECT payload FROM versions WHERE tenant_id = ?1 AND row_key > ?2 AND row_key < ?3
             ORDER BY row_key LIMIT {PAGE}"),
            &[&key, &end],
        )?;
        if page.is_empty() {
            return Ok(());
        }
        for payload in page {
            let version: VersionedRow = decode(&payload)?;
            key = row_key(&version.row.key());
            let Row::Revision(revision) = version.row.as_ref() else {
                return Err(broken());
            };
            update_reference(db, revision.blob, -1)?;
            if !is_held(db, &revision.blob.sha256)? {
                delete_representations(db, &revision.blob.sha256)?;
            }
        }
    }
}

// Extracted properties repeat the source's content, so the rows go too, along with what
// refers to them in the change set.
fn delete_representations(db: &dyn Sql, input: &[u8; 32]) -> Result<()> {
    let start = format!("{REPRESENTATION}{}", hex::encode(input));
    let end = format!("{start}~");
    loop {
        let page = db.query(
            &format!("SELECT payload FROM versions WHERE tenant_id = ?1 AND row_key > ?2 AND row_key < ?3
             ORDER BY row_key LIMIT {PAGE}"),
            &[&start, &end],
        )?;
        if page.is_empty() {
            return Ok(());
        }
        for payload in page {
            let version: VersionedRow = decode(&payload)?;
            for blob in version.row.blobs() {
                update_reference(db, blob, -1)?;
            }
            let key = row_key(&version.row.key());
            let seq = version.at.seq.0.to_string();
            for table in ["versions", "row_changes", "properties"] {
                db.execute(
                    &format!(
                        "DELETE FROM {table} WHERE tenant_id = ?1 AND row_key = ?2
                         AND seq = CAST(?3 AS BIGINT)"
                    ),
                    &[&key, &seq],
                )?;
            }
        }
    }
}
