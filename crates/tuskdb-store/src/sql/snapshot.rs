//! Persistent snapshots select the last visible version per key, including tombstones.
//! Access uses current grants, kinds and labels even when the data snapshot predates them.
//!
//! Every read touches only the keys it needs. The visible version of a key is one
//! descending probe of its `(key, seq)` index at the base, after a walk over its versions
//! within the overlay. Pages walk an index in result order and stop after the last row.

mod plan;
mod selection;
mod values;

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::Value;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    Caller, CommitRef, Deadline, EntryId, Name, Permission, RepresentationId, Seq, SessionId,
    Snapshot, TenantId,
};
use tuskdb_common::query::EntryQuery;
use tuskdb_security::policy::{Access, Allowed, allowed};

use crate::model::{
    AnchorInput, AnchorScope, Catalog, ComparisonKey, CountedValue, Described, EntryRef, FieldName,
    Listing, Page, PageRequest, Representation, RepresentationKey, Resolved, Row, RowKey, Texts,
    VersionedRow,
};
use crate::traits::{Read, SnapshotStore, StoreError};

use super::statements::commit_ref;
use super::{Driver, Result, Sql, Store, access, decode, head, padded, row_key};
use selection::SelectionPlan;

/// Decode only the requested rows. A bounded query fetches one extra row to
/// distinguish a full last page from a continuation.
fn page<T, K>(
    mut rows: Vec<String>,
    limit: usize,
    decode_row: impl Fn(&str) -> Result<T>,
    key: impl FnOnce(&T) -> Result<K>,
) -> Result<Page<T, K>> {
    let more = rows.len() > limit;
    rows.truncate(limit);
    let items = rows
        .iter()
        .map(|row| decode_row(row))
        .collect::<Result<Vec<_>>>()?;
    let next = if more {
        Some(key(items.last().ok_or(StoreError::Constraint)?)?)
    } else {
        None
    };
    Ok(Page { items, next })
}

impl<C: Clock, G: Send + Sync + 'static, D: Driver> Store<C, G, D> {
    // Move one owned request into the blocking task. All statements of the page share
    // one read transaction, from the current access check to the last row.
    async fn with_view<T: Send + 'static>(
        &self,
        read: Read<'_>,
        d: Deadline,
        run: impl FnOnce(View<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if read.caller.tenant != read.snapshot.tenant {
            return Err(StoreError::Denied);
        }
        let snapshot = read.snapshot.clone();
        let caller = read.caller.clone();
        self.read_db(snapshot.tenant, d, move |db| {
            let access = access(db, caller.principal.id, Some(caller.credential))?;
            run(View::open(db, access.as_ref(), &caller, &snapshot)?)
        })
        .await
    }

    /// Compile a selection and read it with the catalog, if relation types matter to it.
    async fn select<T: Send + 'static>(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        d: Deadline,
        run: impl FnOnce(&SelectionPlan, &View<'_>, &Catalog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let plan = SelectionPlan::compile(query)?;
        let (catalogs, tenant) = (self.catalogs.clone(), read.snapshot.tenant);
        self.with_view(read, d, move |view| {
            let catalog = if plan.uses_relations() {
                catalogs.current(view.db, tenant)?
            } else {
                Arc::default()
            };
            run(&plan, &view, &catalog)
        })
        .await
    }
}

impl<C: Clock, G: Send + Sync + 'static, D: Driver> SnapshotStore for Store<C, G, D> {
    async fn applied_head(&self, tenant: TenantId, d: Deadline) -> Result<Option<CommitRef>> {
        self.read_db(tenant, d, head).await
    }

    async fn own_commits(
        &self,
        tenant: TenantId,
        session: SessionId,
        after: Seq,
        d: Deadline,
    ) -> Result<Vec<Seq>> {
        // No stored position lies beyond the largest signed column value.
        let Ok(after) = i64::try_from(after.0) else {
            return Ok(Vec::new());
        };
        self.read_db(tenant, d, move |db| {
            db.query(
                "SELECT CAST(seq AS TEXT) FROM commits c
                 WHERE tenant_id = ?1 AND session_id = ?2 AND seq > CAST(?3 AS BIGINT)
                 ORDER BY c.seq",
                &[&session.0.to_string(), &after.to_string()],
            )?
            .iter()
            .map(|seq| decode(seq))
            .collect()
        })
        .await
    }

    async fn resolve(
        &self,
        read: Read<'_>,
        entry: &EntryRef,
        d: Deadline,
    ) -> Result<Option<Resolved>> {
        let entry = entry.clone();
        self.with_view(read, d, move |view| view.resolve(&entry))
            .await
    }

    async fn entry(
        &self,
        read: Read<'_>,
        id: EntryId,
        d: Deadline,
    ) -> Result<Option<VersionedRow>> {
        self.with_view(read, d, move |view| view.entry(id)).await
    }

    async fn export(
        &self,
        read: Read<'_>,
        request: PageRequest<RowKey>,
        d: Deadline,
    ) -> Result<Page<VersionedRow, RowKey>> {
        self.with_view(read, d, move |view| view.scan(None, request))
            .await
    }

    async fn list(
        &self,
        read: Read<'_>,
        listing: &Listing,
        request: PageRequest<RowKey>,
        d: Deadline,
    ) -> Result<Page<VersionedRow, RowKey>> {
        let listing = listing.clone();
        self.with_view(read, d, move |view| view.scan(Some(&listing), request))
            .await
    }

    async fn describe(
        &self,
        read: Read<'_>,
        commits: &[Seq],
        d: Deadline,
    ) -> Result<Vec<Described>> {
        let commits = commits.to_vec();
        self.with_view(read, d, move |view| view.describe(&commits))
            .await
    }

    async fn representations(
        &self,
        read: Read<'_>,
        texts: Texts,
        request: PageRequest<RepresentationKey>,
        d: Deadline,
    ) -> Result<Option<Page<Representation, RepresentationKey>>> {
        self.with_view(read, d, move |view| view.representations(texts, request))
            .await
    }

    async fn anchor_inputs(
        &self,
        read: Read<'_>,
        scope: &AnchorScope,
        matcher: &Name,
        request: PageRequest<ComparisonKey>,
        d: Deadline,
    ) -> Result<Page<AnchorInput, ComparisonKey>> {
        let (scope, matcher) = (scope.clone(), matcher.clone());
        self.with_view(read, d, move |view| {
            view.missing_comparisons(&scope, &matcher, request)
        })
        .await
    }

    async fn run(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<Name>,
        d: Deadline,
    ) -> Result<Page<VersionedRow, Name>> {
        self.select(read, query, d, |plan, view, catalog| {
            plan.run(view, catalog, page)
        })
        .await
    }

    async fn values(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<Value>,
        d: Deadline,
    ) -> Result<Page<CountedValue, Value>> {
        self.select(read, query, d, |plan, view, catalog| {
            plan.values(view, catalog, page)
        })
        .await
    }

    async fn fields(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<FieldName>,
        d: Deadline,
    ) -> Result<Page<FieldName, FieldName>> {
        self.select(read, query, d, |plan, view, catalog| {
            plan.fields(view, catalog, page)
        })
        .await
    }

    async fn entry_history(
        &self,
        read: Read<'_>,
        id: EntryId,
        request: PageRequest<Seq>,
        d: Deadline,
    ) -> Result<Page<CommitRef, Seq>> {
        self.with_view(read, d, move |view| view.history(id, request))
            .await
    }
}

/// Values for the numbered placeholders of one statement. `?1` is the tenant and
/// `?N` the value bound N - 1th, so a fragment can reuse a placeholder anywhere.
#[derive(Default)]
struct Query {
    params: Vec<String>,
    base: Option<String>,
    access: Option<String>,
}

impl Query {
    fn bind(&mut self, value: impl Into<String>) -> String {
        self.params.push(value.into());
        format!("?{}", self.params.len() + 1)
    }
}

struct View<'a> {
    db: &'a dyn Sql,
    base: i64,
    // Validated overlay positions, each above the base and at most the head.
    own: Vec<Seq>,
    overlay: String,
    access: Allowed<'a>,
}

// Check the base and the overlay owner from indexed columns without decoding commits.
// Only validated positions within the signed range are formatted as literals. An
// overlay can be arbitrarily long, so one parameter per position could exceed limits.
fn visibility(db: &dyn Sql, caller: &Caller, snapshot: &Snapshot) -> Result<(i64, String)> {
    let head = head(db)?.map_or(Seq(0), |at| at.seq);
    if snapshot.base > head {
        return Err(StoreError::NotFound);
    }
    let base = i64::try_from(snapshot.base.0).map_err(|_| StoreError::NotFound)?;
    let own = &snapshot.own;
    let (Some(first), Some(last)) = (own.first(), own.last()) else {
        return Ok((base, String::new()));
    };
    if *first <= snapshot.base || own.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(StoreError::Denied);
    }
    if *last > head {
        return Err(StoreError::NotFound);
    }
    let overlay = own
        .iter()
        .map(|seq| seq.0.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let counts = db
        .one(
            &format!(
                "SELECT CAST(COUNT(*) AS TEXT) || ':'
                     || CAST(COUNT(CASE WHEN principal = ?2 AND credential = ?3
                                        AND session_id <> '' THEN 1 END) AS TEXT) || ':'
                     || CAST(COUNT(DISTINCT session_id) AS TEXT)
                 FROM commits WHERE tenant_id = ?1 AND seq IN ({overlay})"
            ),
            &[
                &caller.principal.id.0.to_string(),
                &caller.credential.0.to_string(),
            ],
        )?
        .ok_or(StoreError::Constraint)?;
    let expected = own.len().to_string();
    let mut counts = counts.split(':');
    if counts.next() != Some(expected.as_str()) {
        return Err(StoreError::NotFound);
    }
    if counts.next() != Some(expected.as_str()) || counts.next() != Some("1") {
        return Err(StoreError::Denied);
    }
    Ok((base, overlay))
}

/// Predicate that selects the rows of a listing from an index of alias `r`.
fn listed(query: &mut Query, listing: &Listing) -> String {
    let any = |query: &mut Query, values: Vec<String>| {
        let bound = values.into_iter().map(|value| query.bind(value));
        let bound: Vec<_> = bound.collect();
        if bound.is_empty() {
            "NULL".to_owned()
        } else {
            bound.join(",")
        }
    };
    // Keys that start with a prefix. The tilde follows every character used in them.
    let range = |query: &mut Query, prefix: String| {
        let end = query.bind(format!("{prefix}~"));
        let start = query.bind(prefix);
        format!("r.row_key > {start} AND r.row_key < {end}")
    };
    match listing {
        Listing::Relations(entry) => {
            let entry = query.bind(entry.0.to_string());
            format!(
                "r.row_key IN (SELECT o.row_key FROM versions o
                     WHERE o.tenant_id = ?1 AND o.source_id = {entry} AND o.category = 'relation'
                     UNION ALL
                     SELECT i.row_key FROM versions i
                     WHERE i.tenant_id = ?1 AND i.target_id = {entry} AND i.category = 'relation')"
            )
        }
        Listing::Citations(entry, block) => {
            let block = block.as_ref().map_or(String::new(), |block| {
                format!("{}!", hex::encode(block.0.as_str()))
            });
            range(query, format!("4{}!{block}", entry.0))
        }
        Listing::Citing(anchor) => {
            let key = query.bind(row_key(&RowKey::Anchor(*anchor)));
            let anchor = query.bind(anchor.0.to_string());
            format!(
                "r.row_key IN (SELECT c.row_key FROM versions c
                     WHERE c.tenant_id = ?1 AND c.category = 'citation' AND c.anchor_id = {anchor}
                     AND c.target_id = (SELECT a.source_id FROM versions a
                         WHERE a.tenant_id = ?1 AND a.row_key = {key}
                         ORDER BY a.seq DESC LIMIT 1))"
            )
        }
        Listing::Revisions(source) => range(query, format!("7{}", source.0)),
        Listing::Sources(entries) => {
            let entries = entries.iter().map(|entry| entry.0.to_string());
            let entries = any(query, entries.collect());
            format!(
                "r.row_key IN (SELECT o.row_key FROM versions o
                     WHERE o.tenant_id = ?1 AND o.source_id IN ({entries})
                     AND o.category = 'source')"
            )
        }
        Listing::Rows(keys) => {
            let keys = any(query, keys.iter().map(row_key).collect());
            format!("r.row_key IN ({keys})")
        }
    }
}

/// Predicate that the current kind of the entry is one of these, or any for None.
fn among(query: &mut Query, kinds: Option<&BTreeSet<&Name>>) -> String {
    let Some(kinds) = kinds else {
        return "1 = 1".to_owned();
    };
    let kinds = kinds.iter().map(|kind| query.bind(kind.as_str()));
    let kinds: Vec<_> = kinds.collect();
    if kinds.is_empty() {
        "1 = 0".to_owned()
    } else {
        format!("l.kind IN ({})", kinds.join(","))
    }
}

impl<'a> View<'a> {
    fn open(
        db: &'a dyn Sql,
        access: Option<&'a Access>,
        caller: &'a Caller,
        snapshot: &Snapshot,
    ) -> Result<Self> {
        let access = allowed(caller, access, Permission::Read)?;
        let (base, overlay) = visibility(db, caller, snapshot)?;
        Ok(Self {
            db,
            base,
            own: snapshot.own.clone(),
            overlay,
            access,
        })
    }

    fn base(&self, query: &mut Query) -> String {
        if let Some(base) = &query.base {
            return base.clone();
        }
        let base = format!("CAST({} AS BIGINT)", query.bind(self.base.to_string()));
        query.base = Some(base.clone());
        base
    }

    /// SQL expression for the newest visible `seq` of `key` in `table`'s `column`. A
    /// `filter` on alias `h` skips versions, such as tombstones for a history check.
    fn latest(
        &self,
        query: &mut Query,
        table: &str,
        column: &str,
        key: &str,
        filter: &str,
    ) -> String {
        let base = self.base(query);
        let older = format!(
            "(SELECT h.seq FROM {table} h
              WHERE h.tenant_id = ?1 AND h.{column} = {key} AND h.seq <= {base}{filter}
              ORDER BY h.seq DESC LIMIT 1)"
        );
        let (Some(first), Some(last)) = (self.own.first(), self.own.last()) else {
            return older;
        };
        // Overlay positions all follow the base, so an overlay version always wins. The plus
        // keeps the list out of the index search, which would probe the key once for every
        // position. A key usually has few versions in the range, however long the session is.
        format!(
            "COALESCE((SELECT h.seq FROM {table} h
                       WHERE h.tenant_id = ?1 AND h.{column} = {key}
                       AND h.seq BETWEEN {} AND {} AND +h.seq IN ({}){filter}
                       ORDER BY h.seq DESC LIMIT 1),
                      {older})",
            first.0, last.0, self.overlay
        )
    }

    fn version(&self, query: &mut Query, key: &str) -> String {
        self.latest(query, "versions", "row_key", key, "")
    }

    // Current grants over the current kind and label `l` of the entry version `e`.
    fn access(&self, query: &mut Query) -> String {
        if let Some(access) = &query.access {
            return access.clone();
        }
        // A tombstone has an empty kind and never passes.
        let covered = match &self.access {
            Allowed::EveryLabel(kinds) => among(query, kinds.as_ref()),
            Allowed::Labels(labels) if labels.is_empty() => "1 = 0".to_owned(),
            Allowed::Labels(labels) => {
                let pairs = labels.iter().map(|(label, kinds)| {
                    let label = query.bind(label.as_str());
                    format!("(l.label = {label} AND {})", among(query, kinds.as_ref()))
                });
                format!("({})", pairs.collect::<Vec<_>>().join(" OR "))
            }
        };
        let access = format!(
            "e.kind <> '' AND {covered}
             AND NOT EXISTS (SELECT 1 FROM erased z
                             WHERE z.tenant_id = ?1 AND z.entry_id = e.source_id)"
        );
        query.access = Some(access.clone());
        access
    }

    /// Predicate that the entry with row key `key` is visible and readable. With
    /// `history`, check its newest non-deleted version instead, so that a source
    /// deleted at a merge still authorizes its redirect.
    fn readable(&self, query: &mut Query, key: &str, history: bool) -> String {
        let filter = if history { " AND h.kind <> ''" } else { "" };
        let latest = self.latest(query, "versions", "row_key", key, filter);
        let access = self.access(query);
        format!(
            "EXISTS (SELECT 1 FROM versions e
                     JOIN entry_access l ON l.tenant_id = ?1 AND l.entry_id = e.source_id
                     WHERE e.tenant_id = ?1 AND e.row_key = {key} AND e.seq = {latest}
                     AND {access})"
        )
    }

    fn one(&self, sql: &str, query: &Query) -> Result<Option<String>> {
        let params = query.params.iter().map(String::as_str).collect::<Vec<_>>();
        self.db.one(sql, &params)
    }

    fn query(&self, sql: &str, query: &Query) -> Result<Vec<String>> {
        let params = query.params.iter().map(String::as_str).collect::<Vec<_>>();
        self.db.query(sql, &params)
    }

    // Fetch at most one row beyond the page.
    fn rows(&self, mut query: Query, sql: &str, limit: usize) -> Result<Vec<String>> {
        if limit == 0 {
            return Err(StoreError::InvalidQuery);
        }
        let count = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let count = query.bind(count.to_string());
        self.query(&format!("{sql} LIMIT CAST({count} AS BIGINT)"), &query)
    }

    fn is_readable(&self, id: EntryId, history: bool) -> Result<bool> {
        let mut query = Query::default();
        let key = query.bind(row_key(&RowKey::Entry(id)));
        let readable = self.readable(&mut query, &key, history);
        Ok(self
            .one(&format!("SELECT '1' WHERE {readable}"), &query)?
            .is_some())
    }

    fn entry(&self, id: EntryId) -> Result<Option<VersionedRow>> {
        let mut query = Query::default();
        let key = query.bind(row_key(&RowKey::Entry(id)));
        let latest = self.version(&mut query, &key);
        let access = self.access(&mut query);
        self.one(
            &format!(
                "SELECT e.payload FROM versions e
                 JOIN entry_access l ON l.tenant_id = ?1 AND l.entry_id = e.source_id
                 WHERE e.tenant_id = ?1 AND e.row_key = {key} AND e.seq = {latest} AND {access}"
            ),
            &query,
        )?
        .map(|payload| decode(&payload))
        .transpose()
    }

    fn resolve(&self, entry: &EntryRef) -> Result<Option<Resolved>> {
        let mut id = match entry {
            EntryRef::Id(id) => *id,
            EntryRef::Name(name) => {
                let mut query = Query::default();
                let name = query.bind(name.as_str());
                let latest = self.latest(&mut query, "names", "name", &name, "");
                let owner = self.one(
                    &format!(
                        "SELECT n.owner FROM names n
                         WHERE n.tenant_id = ?1 AND n.name = {name} AND n.seq = {latest}"
                    ),
                    &query,
                )?;
                let Some(owner) = owner.filter(|s| !s.is_empty()) else {
                    return Ok(None);
                };
                parse_id(&owner)?
            }
        };
        let mut redirects = Vec::new();
        loop {
            let mut query = Query::default();
            let key = query.bind(row_key(&RowKey::Redirect(id)));
            let latest = self.version(&mut query, &key);
            let target = self.one(
                &format!(
                    "SELECT r.target_id FROM versions r
                     WHERE r.tenant_id = ?1 AND r.row_key = {key} AND r.seq = {latest}"
                ),
                &query,
            )?;
            let Some(target) = target.filter(|s| !s.is_empty()) else {
                let readable = self.is_readable(id, false)?;
                let found = Resolved {
                    entry: id,
                    redirects,
                };
                return Ok(readable.then_some(found));
            };
            if redirects.contains(&id) || !self.is_readable(id, true)? {
                return Ok(None);
            }
            redirects.push(id);
            id = parse_id(&target)?;
        }
    }

    // Walk versions in key order from the cursor and keep the visible one per key.
    // Payloads are read only for the page rows. Both ends of each edge are checked.
    fn scan(
        &self,
        listing: Option<&Listing>,
        request: PageRequest<RowKey>,
    ) -> Result<Page<VersionedRow, RowKey>> {
        let descending = matches!(listing, Some(Listing::Revisions(_)));
        let (after, order) = if descending {
            ("<", " DESC")
        } else {
            (">", "")
        };
        let mut query = Query::default();
        let mut terms = vec!["r.tenant_id = ?1".to_owned()];
        if let Some(listing) = listing {
            terms.push(listed(&mut query, listing));
        }
        if let Some(key) = &request.after {
            terms.push(format!("r.row_key {after} {}", query.bind(row_key(key))));
        }
        terms.push(format!(
            "r.seq = {} AND r.payload <> ''",
            self.version(&mut query, "r.row_key")
        ));
        terms.push(self.visible(&mut query, false));
        let sql = format!(
            "SELECT r.payload FROM versions r WHERE {} ORDER BY r.row_key{order}",
            terms.join(" AND ")
        );
        let rows = self.rows(query, &sql, request.limit)?;
        page(rows, request.limit, decode, |row: &VersionedRow| {
            Ok(row.row.key())
        })
    }

    /// Predicate that the caller may read row `r` and both ends of an edge. With `history`,
    /// entries that are not live any more count too.
    fn visible(&self, query: &mut Query, history: bool) -> String {
        let source = self.readable(query, "'0' || r.source_id", history);
        let merged = self.readable(query, "'0' || r.source_id", true);
        let target = self.readable(query, "'0' || r.target_id", history);
        // A representation is readable through any readable source with its raw bytes.
        let held = format!(
            "EXISTS (SELECT 1 FROM versions v
                         WHERE v.tenant_id = ?1 AND v.target_id = r.target_id
                         AND v.category = 'revision' AND v.seq = {} AND {})",
            self.version(query, "v.row_key"),
            self.readable(query, "'0' || v.source_id", history)
        );
        format!(
            "((r.category = 'redirect' AND {merged})
                  OR (r.category = 'representation' AND {held})
                  OR (r.category NOT IN ('redirect','representation') AND {source}))
                 AND (r.category NOT IN ('redirect','relation','citation') OR {target})"
        )
    }

    fn describe(&self, commits: &[Seq]) -> Result<Vec<Described>> {
        let mut described = Vec::with_capacity(commits.len());
        for seq in commits {
            let seen = i64::try_from(seq.0).is_ok_and(|seq| seq <= self.base);
            if !seen && !self.own.contains(seq) {
                continue;
            }
            let mut query = Query::default();
            let at = query.bind(seq.0.to_string());
            let record = self.one(
                &format!(
                    "SELECT c.payload FROM commits c
                     WHERE c.tenant_id = ?1 AND c.seq = CAST({at} AS BIGINT)"
                ),
                &query,
            )?;
            let Some(record) = record else {
                continue;
            };
            let visible = self.visible(&mut query, true);
            let hidden = self.one(
                &format!(
                    "SELECT r.row_key FROM row_changes x JOIN versions r
                       ON r.tenant_id = ?1 AND r.row_key = x.row_key AND r.seq = x.seq
                     WHERE x.tenant_id = ?1 AND x.seq = CAST({at} AS BIGINT)
                     AND NOT ({visible}) LIMIT 1"
                ),
                &query,
            )?;
            described.push(Described {
                record: decode(&record)?,
                open: hidden.is_none(),
            });
        }
        Ok(described)
    }

    // Rows written once are visible from their own commit on.
    fn sees(&self, query: &mut Query, alias: &str) -> String {
        let base = self.base(query);
        if self.overlay.is_empty() {
            format!("{alias}.seq <= {base}")
        } else {
            format!(
                "({alias}.seq <= {base} OR {alias}.seq IN ({}))",
                self.overlay
            )
        }
    }

    // One key range holds all text made from the revision's bytes.
    fn representations(
        &self,
        texts: Texts,
        request: PageRequest<RepresentationKey>,
    ) -> Result<Option<Page<Representation, RepresentationKey>>> {
        let Texts {
            source,
            revision,
            only,
        } = texts;
        if !self.is_readable(source, false)? {
            return Ok(None);
        }
        let mut query = Query::default();
        let key = query.bind(row_key(&RowKey::Revision(source, revision)));
        let sees = self.sees(&mut query, "r");
        let sql = format!(
            "SELECT r.target_id FROM versions r
             WHERE r.tenant_id = ?1 AND r.row_key = {key} AND {sees}"
        );
        let Some(input) = self.one(&sql, &query)? else {
            return Ok(None);
        };
        let mut query = Query::default();
        let start = match request.after {
            Some(after) => row_key(&RowKey::Representation(after)),
            None => format!("8{input}"),
        };
        let start = query.bind(start);
        let end = query.bind(format!("8{input}~"));
        let sees = self.sees(&mut query, "p");
        let named = only.map_or(String::new(), |id| {
            format!(
                " AND p.representation_id = {}",
                query.bind(id.0.to_string())
            )
        });
        let sql = format!(
            "SELECT p.payload FROM versions p
             WHERE p.tenant_id = ?1 AND p.row_key > {start} AND p.row_key < {end} AND {sees}{named}
             ORDER BY p.row_key"
        );
        let rows = self.rows(query, &sql, request.limit)?;
        let made = |payload: &str| {
            let version: VersionedRow = decode(payload)?;
            match Arc::unwrap_or_clone(version.row) {
                Row::Representation(made) => Ok(made),
                _ => Err(StoreError::Constraint),
            }
        };
        page(rows, request.limit, made, |made| Ok(made.key.clone())).map(Some)
    }

    // Join each anchor to later revisions of its source and to the text made from them,
    // and keep the combinations without a result. Nothing records that work is waiting.
    fn missing_comparisons(
        &self,
        scope: &AnchorScope,
        matcher: &Name,
        request: PageRequest<ComparisonKey>,
    ) -> Result<Page<AnchorInput, ComparisonKey>> {
        let mut query = Query::default();
        let mut terms = vec![
            "a.tenant_id = ?1 AND r.tenant_id = ?1 AND p.tenant_id = ?1
             AND a.category = 'anchor' AND a.row_key > '9' AND a.row_key < ':'
             AND r.category = 'revision' AND r.source_id = a.source_id
             AND r.revision > a.revision
             AND p.category = 'representation' AND p.target_id = r.target_id"
                .to_owned(),
        ];
        // The join starts at the table that the scope narrows. SQLite keeps this order.
        let tables = match scope {
            AnchorScope::All => ["a", "r", "p"],
            AnchorScope::Anchor(id) => {
                let key = query.bind(row_key(&RowKey::Anchor(*id)));
                terms.push(format!("a.row_key = {key}"));
                ["a", "r", "p"]
            }
            AnchorScope::Representation(id) => {
                let id = query.bind(id.0.to_string());
                terms.push(format!("p.representation_id = {id}"));
                ["p", "r", "a"]
            }
            AnchorScope::Revision(source, number) => {
                let key = query.bind(row_key(&RowKey::Revision(*source, *number)));
                terms.push(format!("r.row_key = {key}"));
                ["r", "p", "a"]
            }
        };
        if let Some(after) = &request.after {
            let anchor = query.bind(row_key(&RowKey::Anchor(after.anchor)));
            let revision = query.bind(padded(after.revision));
            let made = query.bind(after.representation.0.to_string());
            terms.push(format!(
                "a.row_key >= {anchor} AND (a.row_key, r.revision, p.representation_id)
                 > ({anchor}, {revision}, {made})"
            ));
        }
        for alias in tables {
            terms.push(self.sees(&mut query, alias));
        }
        terms.push(self.readable(&mut query, "'0' || a.source_id", false));
        let name = query.bind(matcher.as_str());
        terms.push(format!(
            "NOT EXISTS (SELECT 1 FROM versions c
                         WHERE c.tenant_id = ?1 AND c.row_key = '5' || a.source_id || a.anchor_id
                             || r.revision || p.representation_id || {name} AND {})",
            self.sees(&mut query, "c")
        ));
        let [first, second, third] = tables;
        let sql = format!(
            "SELECT r.revision || ':' || p.representation_id || ':' || a.payload
             FROM versions {first} CROSS JOIN versions {second} CROSS JOIN versions {third}
             WHERE {} ORDER BY a.row_key, r.revision, p.representation_id",
            terms.join(" AND ")
        );
        let rows = self.rows(query, &sql, request.limit)?;
        let input = |row: &str| {
            let mut parts = row.splitn(3, ':');
            let mut part = || parts.next().ok_or(StoreError::Constraint);
            let revision = part()?.parse().map_err(|_| StoreError::Constraint)?;
            let made = part()?.parse().map_err(|_| StoreError::Constraint)?;
            let version: VersionedRow = decode(part()?)?;
            let Row::Anchor(anchor) = Arc::unwrap_or_clone(version.row) else {
                return Err(StoreError::Constraint);
            };
            Ok(AnchorInput {
                key: ComparisonKey {
                    source: anchor.source,
                    anchor: anchor.id,
                    revision,
                    representation: RepresentationId(made),
                    matcher: matcher.clone(),
                },
                selectors: anchor.selectors,
            })
        };
        page(rows, request.limit, input, |last: &AnchorInput| {
            Ok(last.key.clone())
        })
    }

    // Identities merged into `id`, following only readable redirects visible here.
    fn lineage(&self, id: EntryId) -> Result<Vec<EntryId>> {
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = vec![id];
        while let Some(target) = pending.pop() {
            if !seen.insert(target) || !self.is_readable(target, true)? {
                continue;
            }
            ids.push(target);
            let mut query = Query::default();
            let target = query.bind(target.0.to_string());
            let latest = self.version(&mut query, "r.row_key");
            for source in self.query(
                &format!(
                    "SELECT r.source_id FROM versions r
                     WHERE r.tenant_id = ?1 AND r.target_id = {target}
                     AND r.category = 'redirect' AND r.seq = {latest}"
                ),
                &query,
            )? {
                pending.push(parse_id(&source)?);
            }
        }
        Ok(ids)
    }

    // Take at most one page beyond the cursor per identity, then merge. The merge
    // commit can touch several identities and appears once.
    fn history(&self, id: EntryId, request: PageRequest<Seq>) -> Result<Page<CommitRef, Seq>> {
        if request.limit == 0 {
            return Err(StoreError::InvalidQuery);
        }
        let lineage = self.lineage(id)?;
        if lineage.is_empty() {
            return Ok(Page {
                items: Vec::new(),
                next: None,
            });
        }
        // A cursor beyond the signed range precedes nothing and bounds nothing.
        let upper = match request.after.map(|after| i64::try_from(after.0)) {
            Some(Ok(after)) => self.base.min(after - 1),
            None | Some(Err(_)) => self.base,
        };
        let own = self
            .own
            .iter()
            .filter(|seq| request.after.is_none_or(|after| **seq < after))
            .map(|seq| seq.0.to_string())
            .collect::<Vec<_>>();
        let mut query = Query::default();
        let upper = query.bind(upper.to_string());
        let count = i64::try_from(request.limit.saturating_add(1)).unwrap_or(i64::MAX);
        let count = query.bind(count.to_string());
        let other = self.readable(&mut query, "'0' || x.other_id", true);
        let shown = format!("(x.other_id = '' OR {other})");
        let ids = lineage
            .iter()
            .map(|id| query.bind(id.0.to_string()))
            .collect::<Vec<_>>();
        let mut parts = ids
            .iter()
            .map(|id| {
                format!(
                    "SELECT newest.seq FROM (SELECT DISTINCT x.seq FROM touches x
                       WHERE x.tenant_id = ?1 AND x.entry_id = {id}
                       AND x.seq <= CAST({upper} AS BIGINT) AND {shown}
                       ORDER BY x.seq DESC LIMIT CAST({count} AS BIGINT)) newest"
                )
            })
            .collect::<Vec<_>>();
        if !own.is_empty() {
            parts.push(format!(
                "SELECT x.seq FROM touches x
                 WHERE x.tenant_id = ?1 AND x.entry_id IN ({}) AND x.seq IN ({}) AND {shown}",
                ids.join(","),
                own.join(",")
            ));
        }
        let rows = self.query(
            &format!(
                "SELECT CAST(c.seq AS TEXT) || ':' || c.commit_id
                 FROM ({}) merged JOIN commits c ON c.tenant_id = ?1 AND c.seq = merged.seq
                 ORDER BY c.seq DESC LIMIT CAST({count} AS BIGINT)",
                parts.join(" UNION ")
            ),
            &query,
        )?;
        page(rows, request.limit, commit_ref, |at: &CommitRef| Ok(at.seq))
    }
}

fn parse_id(value: &str) -> Result<EntryId> {
    value
        .parse()
        .map(EntryId)
        .map_err(|_| StoreError::Constraint)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use std::cell::RefCell;
    use std::num::NonZeroUsize;
    use std::time::{Instant, SystemTime};

    use tuskdb_common::model::{
        AnchorId, BlockId, CredentialId, Kinds, Principal, PrincipalId, PrincipalKind,
        RelationType, RepresentationId, Scopes,
    };
    use tuskdb_common::query::{Field, Scalar, Selection, Step};
    use uuid::Uuid;

    use super::*;
    use crate::conformance::metadata;
    use crate::sql::commit::{citations, latest_revision, relation_between, representation};
    use crate::sql::driver::{Bind, Scoped};
    use crate::sql::pool::Stop;
    use crate::sqlite::SqliteStore;

    #[derive(Clone, Copy)]
    struct TestClock;

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn wall_time(&self) -> SystemTime {
            SystemTime::now()
        }
        async fn sleep_until(&self, deadline: Deadline) {
            tokio::time::sleep_until(deadline.0.into()).await;
        }
    }

    // Record SQLite's plan for every read before running it. A full-table read shows
    // up as a SCAN step and per-key aggregation as a GROUP BY temporary B-tree.
    struct Plans<'a> {
        db: &'a rusqlite::Connection,
        tenant: &'a str,
        steps: RefCell<Vec<String>>,
    }

    impl Plans<'_> {
        fn explain(&self, sql: &str, params: &[&str]) {
            let mut stmt = self
                .db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("plan statement");
            let values = std::iter::once(self.tenant).chain(params.iter().copied());
            let steps = stmt
                .query_map(rusqlite::params_from_iter(values), |row| row.get(3))
                .expect("plan rows")
                .collect::<std::result::Result<Vec<String>, _>>()
                .expect("plan details");
            self.steps.borrow_mut().extend(steps);
        }
    }

    impl Sql for Plans<'_> {
        fn execute(&self, sql: &str, params: &[&str]) -> Result<()> {
            Bind::execute(self.db, sql, self.tenant, params)
        }
        fn one(&self, sql: &str, params: &[&str]) -> Result<Option<String>> {
            self.explain(sql, params);
            Bind::one(self.db, sql, self.tenant, params)
        }
        fn query(&self, sql: &str, params: &[&str]) -> Result<Vec<String>> {
            self.explain(sql, params);
            Bind::query(self.db, sql, self.tenant, params)
        }
    }

    fn name(value: &str) -> Name {
        Name::new(value).expect("valid name")
    }

    fn first<K>() -> PageRequest<K> {
        PageRequest {
            after: None,
            limit: 1,
        }
    }

    #[tokio::test]
    async fn snapshot_reads_seek_keys_without_scanning_history() {
        // Arrange
        let dir = tempfile::tempdir().expect("test directory");
        let path = dir.path().join("metadata.sqlite");
        let store = SqliteStore::open(
            &path,
            TestClock,
            || SessionId(Uuid::from_u128(1)),
            NonZeroUsize::new(4).expect("positive pool size"),
            std::time::Duration::from_secs(10),
        )
        .await
        .expect("create database");
        // Another tenant's rows share every index, so a missing tenant prefix would scan.
        metadata::check_tenants(&store, &TestClock).await;
        metadata::seed(&store, &TestClock).await;
        metadata::merge(&store, &TestClock).await;
        drop(store);
        let tenant = TenantId(Uuid::from_u128(1));
        let id = tenant.0.to_string();
        let db = rusqlite::Connection::open(path).expect("open database");
        let scoped = Scoped {
            db: &db,
            tenant: &id,
            stop: &Stop::default(),
        };
        let plans = Plans {
            db: &db,
            tenant: &id,
            steps: RefCell::default(),
        };
        let caller = Caller {
            tenant,
            credential: CredentialId(Uuid::from_u128(4)),
            principal: Principal {
                id: PrincipalId(Uuid::from_u128(3)),
                kind: PrincipalKind::Account,
                scopes: Scopes([(Permission::Read, Kinds::Only([name("Page")].into()))].into()),
            },
        };
        let page = EntryId(Uuid::from_u128(5));
        let former = EntryId(Uuid::from_u128(15));
        let slug = EntryQuery::new(
            vec![],
            Selection::Entries {
                member_slug: Some("northwind"),
                descending: false,
            },
        )
        .expect("slug lookup");
        let traversal = EntryQuery::new(
            vec![
                Step::Filter(Field::Property("active"), Scalar::Boolean(true)),
                Step::Follow(Field::Outgoing("uses")),
                Step::Filter(Field::Incoming("uses"), Scalar::String("northwind")),
            ],
            Selection::Entries {
                member_slug: None,
                descending: true,
            },
        )
        .expect("traversal");
        let old = Snapshot {
            tenant,
            base: Seq(3),
            own: vec![],
        };
        let overlay = Snapshot {
            tenant,
            base: Seq(2),
            own: vec![Seq(4)],
        };

        let all = EntryQuery::new(
            vec![],
            Selection::Entries {
                member_slug: None,
                descending: false,
            },
        )
        .expect("listing");
        let cited = EntryQuery::new(
            vec![
                Step::Filter(Field::System("citation_state"), Scalar::String("stale")),
                Step::Filter(Field::System("cited_source_id"), Scalar::String(&id)),
            ],
            Selection::Entries {
                member_slug: None,
                descending: false,
            },
        )
        .expect("citation filters");
        let partners = EntryQuery::new(
            vec![
                Step::Filter(Field::Outgoing("works_with"), Scalar::String("northwind")),
                Step::Follow(Field::Outgoing("works_with")),
            ],
            Selection::Entries {
                member_slug: None,
                descending: false,
            },
        )
        .expect("symmetric relation");
        let access = access(&scoped, caller.principal.id, Some(caller.credential)).expect("access");

        // Act
        for snapshot in [&old, &overlay] {
            let mut view = View::open(&scoped, access.as_ref(), &caller, snapshot).expect("view");
            view.db = &plans;
            view.entry(page).expect("entry");
            view.resolve(&EntryRef::Name(name("northwind")))
                .expect("name");
            view.resolve(&EntryRef::Id(former)).expect("redirect");
            let after = PageRequest {
                after: Some(RowKey::Entry(page)),
                limit: 1,
            };
            view.scan(None, after).expect("export page");
            let block = BlockId(name("b7"));
            for listing in [
                Listing::Relations(page),
                Listing::Citations(page, None),
                Listing::Citations(page, Some(block)),
                Listing::Citing(AnchorId(Uuid::from_u128(8))),
                Listing::Revisions(page),
                Listing::Sources(vec![page, former]),
                Listing::Rows(vec![RowKey::Entry(page), RowKey::Redirect(former)]),
            ] {
                let first = PageRequest {
                    after: None,
                    limit: 1,
                };
                view.scan(Some(&listing), first).expect("listing");
            }
            view.describe(&[Seq(1), Seq(2)]).expect("commits");
            let start = ComparisonKey {
                source: page,
                anchor: AnchorId(Uuid::from_u128(8)),
                revision: 1,
                representation: RepresentationId(Uuid::from_u128(9)),
                matcher: name("1"),
            };
            for scope in [
                AnchorScope::All,
                AnchorScope::Anchor(start.anchor),
                AnchorScope::Representation(start.representation),
                AnchorScope::Revision(page, 2),
            ] {
                let request = PageRequest {
                    after: Some(start.clone()),
                    limit: 1,
                };
                view.missing_comparisons(&scope, &start.matcher, request)
                    .expect("missing comparisons");
            }
            let history = PageRequest {
                after: Some(Seq(5)),
                limit: 1,
            };
            view.history(page, history).expect("history page");
            let catalog = metadata::catalog();
            for query in [&all, &slug, &traversal, &cited, &partners] {
                let first = PageRequest {
                    after: None,
                    limit: 1,
                };
                SelectionPlan::compile(query)
                    .and_then(|plan| plan.run(&view, &catalog, first))
                    .expect("selection page");
            }
        }

        // Every member is read once for these, but nothing of any other entry or version.
        let mut view = View::open(&scoped, access.as_ref(), &caller, &old).expect("view");
        let members = Plans {
            db: &db,
            tenant: &id,
            steps: RefCell::default(),
        };
        view.db = &members;
        let catalog = metadata::catalog();
        for field in [
            Field::Kind,
            Field::Property("active"),
            Field::Extracted("title"),
            Field::Outgoing("uses"),
            Field::Incoming("works_with"),
            Field::System("cited_source_id"),
            Field::System("anchor_status"),
        ] {
            let query = EntryQuery::new(vec![], Selection::Values(field)).expect("values");
            let plan = SelectionPlan::compile(&query).expect("values");
            plan.values(&view, &catalog, first()).expect("values");
            let query = EntryQuery::new(vec![], Selection::Children(vec![field])).expect("groups");
            let plan = SelectionPlan::compile(&query).expect("groups");
            plan.run(&view, &catalog, first())
                .expect("ungrouped members");
        }
        let discovery = Selection::Fields { namespace: None };
        let query = EntryQuery::new(vec![], discovery).expect("fields");
        let plan = SelectionPlan::compile(&query).expect("fields");
        plan.fields(&view, &catalog, first()).expect("fields");
        let members = members.steps.into_inner();
        let scans = members.iter().filter(|step| {
            // The collected members and what was found for them have no index.
            let collected = ["m", "members", "found", "counted", "CONSTANT ROW"];
            let scan = step.strip_prefix("SCAN ");
            scan.is_some_and(|table| !collected.contains(&table))
                || (step.contains("versions") && step.ends_with("(tenant_id=?)"))
        });
        assert_eq!(scans.collect::<Vec<_>>(), Vec::<&String>::new());

        citations(&plans, page).expect("citations of one entry");
        relation_between(&plans, &RelationType(name("uses")), page, former).expect("relation");
        latest_revision(&plans, page).expect("revision");
        representation(&plans, RepresentationId(Uuid::from_u128(9))).expect("representation");

        // Assert
        // Only constants, the entries a hop starts from and the bounded per-identity history
        // pages may be scanned.
        let steps = plans.steps.into_inner();
        let scans = steps
            .iter()
            .filter(|step| {
                (step.starts_with("SCAN ")
                    && !matches!(
                        step.as_str(),
                        "SCAN CONSTANT ROW" | "SCAN newest" | "SCAN merged" | "SCAN near"
                            | "SCAN found"
                            | "SCAN links"
                            | "SCAN edges"
                    ))
                    || step.contains("GROUP BY")
                    // Seeking versions by tenant alone reads all of its history.
                    || (step.contains("versions") && step.ends_with("(tenant_id=?)"))
            })
            .collect::<Vec<_>>();
        assert!(!steps.is_empty());
        // An edit loads the live citations by their versions, not by searching all versions.
        assert!(steps.iter().any(|step| step.starts_with("SEARCH l USING")));
        // An overlay read walks a key's versions once, not once per own commit.
        let probes = |step: &&String| step.starts_with("SEARCH h ") && step.contains("seq=?");
        assert_eq!(steps.iter().find(probes), None);
        // Both ends narrow the lookup, however many relations either has.
        assert!(steps.iter().any(|step| {
            step.contains("target_id=? AND category=? AND kind=? AND source_id=?")
        }));
        assert!(scans.is_empty(), "{scans:?}");
    }
}
