//! The rules of a commit over rows that are already loaded. Nothing here reads a store, so
//! every rule can be tested with plain values.

use std::collections::hash_map::Entry::Vacant;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use tuskdb_common::model::{
    AnchorId, BlobKey, BlockId, Caller, EntryId, MappedBlock, Name, Permission, RelationType,
    RepresentationId,
};
use tuskdb_common::schema::Checker;
use tuskdb_contracts::v1::{
    AnchorChange, BlockRef, CitationChange, EntryChange, ErrorKind, Event, RelationChange,
    RepresentationReady, event,
};
use tuskdb_security::policy::{Access, Allowed, allowed};
use tuskdb_store::model::{
    Anchor, Catalog, Citation, CitationState, Entry, Relation, RelationDefinition, Representation,
    Row, RowChange, RowKey, SchemaMode,
};

use crate::failure::Failure;
use crate::quotes::SourceRevision;
use crate::wire::address;

/// Label of an entry that names none. It exists in every tenant.
pub(crate) const DEFAULT_LABEL: &str = "default";

/// A put after its body was stored and its blocks were hashed.
pub(super) struct NewVersion {
    pub kind: Name,
    pub label: Option<Name>,
    pub properties: BTreeMap<String, Value>,
    pub body: Option<BlobKey>,
    pub blocks: Vec<MappedBlock>,
}

/// Entries on which the caller may do each thing. An absent permission covers none.
pub(super) struct Rights<'a> {
    read: Option<Allowed<'a>>,
    write: Option<Allowed<'a>>,
    represent: Option<Allowed<'a>>,
}

impl<'a> Rights<'a> {
    pub(super) fn new(caller: &'a Caller, access: Option<&'a Access>) -> Self {
        let on = |permission| allowed(caller, access, permission).ok();
        Self {
            read: on(Permission::Read),
            write: on(Permission::Write),
            represent: on(Permission::Represent),
        }
    }
}

struct Change {
    before: Option<Entry>,
    after: Entry,
}

/// Entries as this commit will leave them. Updates apply in request order, and each entry
/// gets one final version.
pub(super) struct Draft<'a> {
    catalog: &'a Catalog,
    rights: &'a Rights<'a>,
    changes: Vec<Change>,
    places: HashMap<EntryId, usize>,
    /// Entries that relations and citations name and this commit leaves alone.
    linked: HashMap<EntryId, Entry>,
    relations: Vec<Relation>,
    anchors: Vec<(Anchor, EntryId, BlockId)>,
    confirmed: Vec<Citation>,
    /// Live relations and citations that this commit closes.
    removed: Vec<Relation>,
    uncited: Vec<Citation>,
    texts: Vec<(Representation, SourceRevision)>,
}

/// What a commit writes and announces.
#[derive(Debug, Default)]
pub(super) struct Written {
    pub changes: Vec<RowChange>,
    pub events: Vec<Event>,
    pub warnings: Vec<String>,
    /// Blobs the new rows reference, whether or not this commit brought them.
    pub blobs: Vec<BlobKey>,
}

impl<'a> Draft<'a> {
    pub(super) fn new(catalog: &'a Catalog, rights: &'a Rights<'a>) -> Self {
        Self {
            catalog,
            rights,
            changes: Vec::new(),
            places: HashMap::new(),
            linked: HashMap::new(),
            relations: Vec::new(),
            anchors: Vec::new(),
            confirmed: Vec::new(),
            removed: Vec::new(),
            uncited: Vec::new(),
            texts: Vec::new(),
        }
    }

    /// Start from the live, visible version of an entry that the commit changes.
    pub(super) fn load(&mut self, entry: Entry) -> Result<(), Failure> {
        let id = entry.id;
        self.writable(&entry.kind, &entry.label)
            .map_err(|failure| failure.entry(id))?;
        self.add(Change {
            before: Some(entry.clone()),
            after: entry,
        });
        Ok(())
    }

    /// Remember a visible entry that a relation or a citation names. The one that makes the
    /// statement needs write access. The other end of a relation, and the source of a
    /// citation, only need read.
    pub(super) fn link(&mut self, entry: &Entry, states: bool) -> Result<(), Failure> {
        if states {
            self.writable(&entry.kind, &entry.label)
                .map_err(|failure| failure.entry(entry.id))?;
        }
        self.linked.insert(entry.id, entry.clone());
        Ok(())
    }

    /// Return the definition of a type that accepts new relations.
    pub(super) fn relation_type(
        &self,
        kind: &RelationType,
    ) -> Result<&RelationDefinition, Failure> {
        let known = self.catalog.relations.get(kind);
        known.filter(|known| !known.retired).ok_or_else(|| {
            let hint = format!("unknown relation type {:?}", kind.0.as_str());
            Failure::from(ErrorKind::NotFound).hint(hint)
        })
    }

    /// Add a relation whose ends are loaded, linked or created.
    pub(super) fn relate(&mut self, relation: Relation) {
        self.relations.push(relation);
    }

    /// Close a relation whose ends are loaded or linked. It takes the same access as adding it:
    /// write on the end that states it, which can be either one of a symmetric relation.
    pub(super) fn unrelate(&mut self, relation: Relation) -> Result<(), Failure> {
        let states = |id| {
            let entry = self.named(id)?;
            let writable = self.writable(&entry.kind, &entry.label);
            writable.map_err(|failure| failure.entry(id))
        };
        // A retired type still says whether it is symmetric.
        let known = self.catalog.relations.get(&relation.kind);
        let either = known.is_some_and(|known| known.symmetric);
        states(relation.from).or_else(|denied| match either {
            true => states(relation.to),
            false => Err(denied),
        })?;
        self.removed.push(relation);
        Ok(())
    }

    /// Close a citation, whatever its state is. The anchor stays.
    pub(super) fn uncite(&mut self, citation: Citation) {
        self.uncited.push(citation);
    }

    /// Cite a new anchor from a block.
    pub(super) fn cite(&mut self, entry: EntryId, block: BlockId, anchor: Anchor) {
        self.anchors.push((anchor, entry, block));
    }

    /// State that the source still supports a block that cites it, whatever its text is now.
    pub(super) fn confirm(&mut self, citation: Citation) {
        self.confirmed.push(citation);
    }

    /// Insert text made from a source that is linked, unless the same text is there.
    pub(super) fn represent(
        &mut self,
        revision: SourceRevision,
        made: Representation,
        stored: Option<Representation>,
    ) -> Result<(RepresentationId, bool), Failure> {
        let source = self.named(revision.source)?;
        let represent = self.rights.represent.as_ref();
        if !represent.is_some_and(|allowed| allowed.covers(&source.kind, &source.label)) {
            return Err(Failure::from(ErrorKind::PermissionDenied).entry(source.id));
        }
        // An earlier update of the commit may have inserted it.
        let mut earlier = self.texts.iter().map(|(made, _)| made);
        let earlier = earlier.find(|earlier| earlier.key == made.key);
        if let Some(there) = stored.or(earlier.cloned()) {
            let made = Representation {
                id: there.id,
                ..made
            };
            return if made == there {
                Ok((there.id, true))
            } else {
                Err(ErrorKind::RepresentationExists.into())
            };
        }
        let id = made.id;
        self.texts.push((made, revision));
        Ok((id, false))
    }

    /// Refuse to say anything about an entry the caller cannot read.
    pub(super) fn visible(&self, entry: &Entry) -> Result<(), Failure> {
        let covered = |read: &Allowed<'_>| read.covers(&entry.kind, &entry.label);
        if self.rights.read.as_ref().is_some_and(covered) {
            Ok(())
        } else {
            Err(ErrorKind::NotFound.into())
        }
    }

    /// Create an entry under a slug. The caller checks that the slug is free.
    pub(super) fn create(
        &mut self,
        id: EntryId,
        slug: Name,
        version: NewVersion,
    ) -> Result<(), Failure> {
        let label = match version.label {
            Some(label) => label,
            None => Name::new(DEFAULT_LABEL).map_err(|_| ErrorKind::Internal)?,
        };
        self.registered(&version.kind, &label)?;
        self.writable(&version.kind, &label)?;
        let entry = Entry {
            id,
            slug,
            kind: version.kind,
            label,
            properties: version.properties,
            body: version.body,
            blocks: version.blocks,
        };
        self.add(Change {
            before: None,
            after: entry,
        });
        Ok(())
    }

    /// Replace the content of a live entry. The body and its map always change together.
    pub(super) fn replace(&mut self, id: EntryId, version: NewVersion) -> Result<(), Failure> {
        let current = self.current(id)?;
        let label = version.label.unwrap_or_else(|| current.label.clone());
        let slug = current.slug.clone();
        self.registered(&version.kind, &label)?;
        self.writable(&version.kind, &label)
            .map_err(|failure| failure.entry(id))?;
        self.set(Entry {
            id,
            slug,
            kind: version.kind,
            label,
            properties: version.properties,
            body: version.body,
            blocks: version.blocks,
        });
        Ok(())
    }

    /// Apply a JSON merge patch to the properties. Everything else stays.
    pub(super) fn patch(&mut self, id: EntryId, patch: &Value) -> Result<(), Failure> {
        let mut entry = self.current(id)?.clone();
        let mut properties = Value::Object(entry.properties.into_iter().collect());
        merge(&mut properties, patch);
        let Value::Object(properties) = properties else {
            return Err(ErrorKind::InvalidUpdate.into());
        };
        entry.properties = properties.into_iter().collect();
        self.set(entry);
        Ok(())
    }

    /// Entries whose existing citations have to be compared with a new body or map.
    pub(super) fn replaced(&self) -> Vec<EntryId> {
        let replaced = |change: &&Change| {
            let after = &change.after;
            let before = change.before.as_ref();
            before.is_some_and(|b| b.body != after.body || b.blocks != after.blocks)
        };
        let changes = self.changes.iter().filter(replaced);
        changes.map(|change| change.after.id).collect()
    }

    /// Check final properties, move citation states and describe the commit. `citations`
    /// are the live citations of the entries that [Draft::replaced] names.
    pub(super) fn finish(self, citations: Vec<Citation>) -> Result<Written, Failure> {
        let mut written = Written::default();
        let mut checkers = HashMap::new();
        for change in &self.changes {
            let entry = &change.after;
            check_schema(self.catalog, &mut checkers, entry, &mut written.warnings)?;
            written.blobs.extend(entry.body);
            let event = entry_event(change.before.as_ref(), entry);
            written.events.push(event);
        }
        for relation in &self.relations {
            self.check_ends(relation)?;
            let added = event::Kind::RelationAdded(relation_change(relation));
            written.events.push(Event { kind: Some(added) });
        }
        for relation in &self.removed {
            let removed = event::Kind::RelationRemoved(relation_change(relation));
            written.events.push(Event {
                kind: Some(removed),
            });
        }
        let mut rows = Vec::with_capacity(self.changes.len());
        for (made, revision) in &self.texts {
            written.events.push(text_event(made, revision));
            written.blobs.push(made.text);
            written.blobs.extend(made.layout);
            rows.push(Row::Representation(made.clone()));
        }
        for (anchor, entry, block) in &self.anchors {
            written.events.push(anchor_event(anchor, *entry, block)?);
            rows.push(Row::Anchor(anchor.clone()));
        }
        let mut moved: BTreeMap<_, Vec<String>> = BTreeMap::new();
        for (before, citation) in self.settle(citations)? {
            if before.as_ref() == Some(&citation) {
                continue;
            }
            if before.is_none_or(|before| before.state != citation.state) {
                let place = (citation.entry, citation.block.clone(), Some(citation.state));
                let anchors = moved.entry(place).or_default();
                anchors.push(citation.anchor.0.to_string());
            }
            rows.push(Row::Citation(citation));
        }
        let mut closed: Vec<_> = self
            .removed
            .iter()
            .map(|r| RowKey::Relation(r.id))
            .collect();
        for citation in self.uncited {
            let anchor = citation.anchor.0.to_string();
            let place = (citation.entry, citation.block.clone(), None);
            moved.entry(place).or_default().push(anchor);
            closed.push(Row::Citation(citation).key());
        }
        written.events.extend(moved.into_iter().map(citation_event));
        rows.extend(
            self.changes
                .into_iter()
                .map(|change| Row::Entry(change.after)),
        );
        rows.extend(self.relations.into_iter().map(Row::Relation));
        let changes = rows.into_iter().map(|row| RowChange::Put(Arc::new(row)));
        written.changes = changes
            .chain(closed.into_iter().map(RowChange::Delete))
            .collect();
        Ok(written)
    }

    /// Check the kinds that both ends have after this commit. A symmetric relation has no
    /// first end, so its kinds may fit either way.
    fn check_ends(&self, relation: &Relation) -> Result<(), Failure> {
        let kind = |id| self.named(id).map(|entry| &entry.kind);
        let (from, to) = (kind(relation.from)?, kind(relation.to)?);
        let known = self.relation_type(&relation.kind)?;
        let fits = |a, b| known.from_kinds.contains(a) && known.to_kinds.contains(b);
        if fits(from, to) || (known.symmetric && fits(to, from)) {
            return Ok(());
        }
        let [name, from, to] = [&relation.kind.0, from, to].map(Name::as_str);
        let hint = format!("{name:?} cannot join {from:?} to {to:?}");
        Err(Failure::from(ErrorKind::InvalidUpdate).hint(hint))
    }

    /// Work out the final state of each citation that stays, next to what it was. A new or
    /// confirmed one takes the text its block has now. The others are compared with it.
    fn settle(
        &self,
        citations: Vec<Citation>,
    ) -> Result<Vec<(Option<Citation>, Citation)>, Failure> {
        let mut texts: HashMap<EntryId, HashMap<&BlockId, [u8; 32]>> = HashMap::new();
        let created = self.anchors.iter().map(|(_, entry, _)| *entry);
        let known = citations.iter().chain(&self.confirmed);
        for entry in known.map(|citation| citation.entry).chain(created) {
            if let Vacant(texts) = texts.entry(entry) {
                let blocks = self.named(entry)?.blocks.iter();
                texts.insert(blocks.map(|b| (&b.range.id, b.text_hash)).collect());
            }
        }
        let text = |entry: EntryId, block: &BlockId| texts[&entry].get(block).copied();
        let supported = |entry: EntryId, block: &BlockId| {
            text(entry, block).ok_or_else(|| {
                let failure = Failure::from(ErrorKind::BlockNotFound).entry(entry);
                failure.hint(block.0.as_str())
            })
        };
        let mut settled = BTreeMap::new();
        let uncited: HashSet<_> = self.uncited.iter().map(place).collect();
        let stay = |citation: &Citation| !uncited.contains(&place(citation));
        for before in citations.into_iter().filter(stay) {
            let mut after = before.clone();
            after.state = match text(before.entry, &before.block) {
                None => CitationState::Dropped,
                Some(text) if text == before.text_hash => CitationState::Current,
                Some(_) => CitationState::Stale,
            };
            settled.insert(place(&before), (Some(before), after));
        }
        for before in &self.confirmed {
            let after = Citation {
                text_hash: supported(before.entry, &before.block)?,
                state: CitationState::Current,
                ..before.clone()
            };
            settled.insert(place(before), (Some(before.clone()), after));
        }
        for (anchor, entry, block) in &self.anchors {
            let after = Citation {
                entry: *entry,
                block: block.clone(),
                anchor: anchor.id,
                source: anchor.source,
                text_hash: supported(*entry, block)?,
                state: CitationState::Current,
            };
            settled.insert(place(&after), (None, after));
        }
        Ok(settled.into_values().collect())
    }

    /// An entry as this commit leaves it, changed or not.
    fn named(&self, id: EntryId) -> Result<&Entry, Failure> {
        match self.linked.get(&id) {
            Some(entry) => Ok(entry),
            None => self.current(id),
        }
    }

    fn add(&mut self, change: Change) {
        self.places.insert(change.after.id, self.changes.len());
        self.changes.push(change);
    }

    fn current(&self, id: EntryId) -> Result<&Entry, Failure> {
        let place = self.places.get(&id).ok_or(ErrorKind::NotFound)?;
        Ok(&self.changes[*place].after)
    }

    fn set(&mut self, entry: Entry) {
        if let Some(place) = self.places.get(&entry.id) {
            self.changes[*place].after = entry;
        }
    }

    /// Check that the caller may write an entry of this kind and label.
    pub(super) fn writable(&self, kind: &Name, label: &Name) -> Result<(), Failure> {
        let write = self.rights.write.as_ref();
        if write.is_some_and(|write| write.covers(kind, label)) {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied.into())
        }
    }

    fn registered(&self, kind: &Name, label: &Name) -> Result<(), Failure> {
        let missing = |what: &str, name: &Name| {
            let hint = format!("unknown {what} {:?}", name.as_str());
            Err(Failure::from(ErrorKind::NotFound).hint(hint))
        };
        if !self.catalog.kinds.contains_key(kind) {
            return missing("kind", kind);
        }
        let retired = self.catalog.labels.get(label);
        if retired == Some(&false) || label.as_str() == DEFAULT_LABEL {
            Ok(())
        } else {
            missing("access label", label)
        }
    }
}

/// JSON merge patch (RFC 7396): null removes a field, an object merges, the rest replaces.
fn merge(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(serde_json::Map::new());
    }
    let Value::Object(target) = target else {
        return;
    };
    for (key, value) in patch {
        if value.is_null() {
            target.remove(key);
        } else {
            merge(target.entry(key.as_str()).or_insert(Value::Null), value);
        }
    }
}

fn check_schema(
    catalog: &Catalog,
    checkers: &mut HashMap<Name, Checker>,
    entry: &Entry,
    warnings: &mut Vec<String>,
) -> Result<(), Failure> {
    let Some(kind) = catalog.kinds.get(&entry.kind) else {
        return Err(ErrorKind::NotFound.into());
    };
    if kind.mode == SchemaMode::Off {
        return Ok(());
    }
    if !checkers.contains_key(&entry.kind) {
        let checker = Checker::new(&kind.schema)
            .map_err(|error| Failure::from(ErrorKind::Internal).hint(error.to_string()))?;
        checkers.insert(entry.kind.clone(), checker);
    }
    let properties = entry.properties.iter();
    let properties = properties.map(|(key, value)| (key.clone(), value.clone()));
    let found = checkers[&entry.kind].violations(&Value::Object(properties.collect()));
    let slug = entry.slug.as_str();
    let found = found.into_iter().map(|text| format!("{slug}: {text}"));
    if kind.mode == SchemaMode::Warn {
        warnings.extend(found);
        return Ok(());
    }
    let found: Vec<_> = found.collect();
    if !found.is_empty() {
        return Err(Failure::from(ErrorKind::SchemaViolation).hint(found.join("; ")));
    }
    Ok(())
}

fn entry_event(before: Option<&Entry>, after: &Entry) -> Event {
    let parts = before.map(|before| {
        [
            ("kind", before.kind != after.kind),
            ("access_label", before.label != after.label),
            ("properties", before.properties != after.properties),
            ("body", before.body != after.body),
            ("blocks", before.blocks != after.blocks),
        ]
    });
    let changed = parts.into_iter().flatten().filter(|(_, changed)| *changed);
    let change = EntryChange {
        entry_id: after.id.0.to_string(),
        kind: after.kind.as_str().to_owned(),
        slug: after.slug.as_str().to_owned(),
        changed_parts: changed.map(|(part, _)| part.to_owned()).collect(),
    };
    let kind = match before {
        None => event::Kind::EntryCreated(change),
        Some(_) => event::Kind::EntryUpdated(change),
    };
    Event { kind: Some(kind) }
}

fn relation_change(relation: &Relation) -> RelationChange {
    RelationChange {
        relation_id: relation.id.0.to_string(),
        r#type: relation.kind.0.as_str().to_owned(),
        from: relation.from.0.to_string(),
        to: relation.to.0.to_string(),
    }
}

fn text_event(made: &Representation, revision: &SourceRevision) -> Event {
    let ready = RepresentationReady {
        representation_id: made.id.0.to_string(),
        revision: revision.to_string(),
        blob: address(&made.key.input),
        producer: made.key.producer.as_str().to_owned(),
        producer_version: made.key.version.as_str().to_owned(),
        config_hash: made.key.config.as_str().to_owned(),
    };
    Event {
        kind: Some(event::Kind::RepresentationReady(ready)),
    }
}

fn anchor_event(anchor: &Anchor, entry: EntryId, block: &BlockId) -> Result<Event, Failure> {
    let revision = SourceRevision {
        source: anchor.source,
        number: anchor.revision,
    };
    let representation = anchor.representation.ok_or(ErrorKind::Internal)?;
    let change = AnchorChange {
        anchor: anchor.id.0.to_string(),
        source: anchor.source.0.to_string(),
        revision: revision.to_string(),
        representation_id: representation.0.to_string(),
        matcher_version: anchor.matcher.as_str().to_owned(),
        status: None,
        cited_by: vec![BlockRef {
            entry: entry.0.to_string(),
            block: block.0.as_str().to_owned(),
        }],
    };
    Ok(Event {
        kind: Some(event::Kind::AnchorCreated(change)),
    })
}

fn place(citation: &Citation) -> (EntryId, BlockId, AnchorId) {
    (citation.entry, citation.block.clone(), citation.anchor)
}

/// Describe the citations of one block that came to the same state, or were removed.
fn citation_event(
    ((entry, block, state), anchors): ((EntryId, BlockId, Option<CitationState>), Vec<String>),
) -> Event {
    let change = CitationChange {
        entry: entry.0.to_string(),
        block: block.0.as_str().to_owned(),
        anchors,
    };
    let kind = match state {
        Some(CitationState::Stale) => event::Kind::CitationStale(change),
        Some(CitationState::Dropped) => event::Kind::CitationDropped(change),
        Some(CitationState::Current) => event::Kind::CitationCurrent(change),
        None => event::Kind::CitationRemoved(change),
    };
    Event { kind: Some(kind) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::merge;

    #[test]
    fn patches_merge_as_rfc_7396_says() {
        for (target, patch, expected) in [
            (json!({"a": "b"}), json!({"a": "c"}), json!({"a": "c"})),
            (
                json!({"a": "b", "b": "c"}),
                json!({"a": null}),
                json!({"b": "c"}),
            ),
            (json!({"a": ["b"]}), json!({"a": "c"}), json!({"a": "c"})),
            (json!({"a": "c"}), json!({"a": ["b"]}), json!({"a": ["b"]})),
            (
                json!({"a": {"b": "c"}}),
                json!({"a": {"b": "d", "c": null}}),
                json!({"a": {"b": "d"}}),
            ),
            (
                json!({"e": null}),
                json!({"a": 1}),
                json!({"e": null, "a": 1}),
            ),
            (
                json!({}),
                json!({"a": {"bb": {"ccc": null}}}),
                json!({"a": {"bb": {}}}),
            ),
        ] {
            let mut merged = target.clone();
            merge(&mut merged, &patch);
            assert_eq!(merged, expected, "{target} with {patch}");
        }
    }
}
