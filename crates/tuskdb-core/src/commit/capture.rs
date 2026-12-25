//! Keep every version of the files that knowledge is taken from. TuskDB stores the bytes
//! and never opens them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlobKey, Caller, CommitId, CommitRef, Deadline, EntryId, Name, Origin, Permission, Seq,
    TenantId,
};
use tuskdb_contracts::v1::{
    self, CaptureRequest, CaptureResponse, CapturedFile, ErrorKind, Event, capture_file, event,
};
use tuskdb_store::model::{
    Catalog, CommitRecord, Entry, IdempotencyKey, ResultId, Revision, Row, RowChange, RowKey,
    Source, StoredOutcome,
};
use tuskdb_store::traits::CommitTx;
use uuid::Uuid;

use super::draft::{Draft, NewVersion, Rights};
use super::request::Content;
use super::service::{Service, authorize};
use crate::Metadata;
use crate::control::{SOURCE_KIND, holds_revisions};
use crate::failure::{Failure, Reply};
use crate::guard::Permit;
use crate::history::{ATTEMPTS, digest, stage};
use crate::quotes::SourceRevision;
use crate::wire::{address, invalid, name, upload};
use crate::work::{PARALLEL, blocking};

/// A decoded request.
struct Plan {
    key: IdempotencyKey,
    hash: [u8; 32],
    label: Option<Name>,
    files: Vec<File>,
}

struct File {
    origin: Origin,
    media_type: Name,
    content: Content,
}

/// A file whose bytes are in storage.
struct Stored {
    blob: BlobKey,
    size: u64,
}

/// What the capture of one file comes to.
struct Captured {
    revision: SourceRevision,
    created: bool,
}

impl Plan {
    fn decode(caller: &Caller, mut request: CaptureRequest) -> Result<Self, Failure> {
        let key = Name::new(std::mem::take(&mut request.idempotency_key))
            .map_err(|_| invalid("idempotency_key is required"))?;
        let hash = digest("capture", &request)?;
        if request.files.is_empty() {
            return Err(invalid("a capture needs at least one file"));
        }
        let mut origins = HashSet::with_capacity(request.files.len());
        let mut files = Vec::with_capacity(request.files.len());
        for file in request.files {
            let origin = Origin::new(file.origin);
            let origin = origin.map_err(|error| invalid(format!("an origin {error}")))?;
            if !origins.insert(origin.clone()) {
                return Err(invalid(format!(
                    "origin {:?} is listed twice",
                    origin.as_str()
                )));
            }
            let content = match file.content {
                Some(capture_file::Content::Data(data)) => Content::Inline(data.into()),
                Some(capture_file::Content::Upload(id)) => Content::Uploaded(upload(&id)?),
                None => return Err(invalid("a file needs its bytes or an upload")),
            };
            files.push(File {
                origin,
                media_type: name(&file.media_type)?,
                content,
            });
        }
        Ok(Self {
            key: IdempotencyKey {
                requester: caller.principal.id,
                name: key,
            },
            hash,
            label: request.access_label.as_deref().map(name).transpose()?,
            files,
        })
    }

    fn replay(&self, outcome: &StoredOutcome) -> Result<CaptureResponse, Failure> {
        if outcome.request_hash == self.hash {
            Ok(respond(outcome))
        } else {
            Err(ErrorKind::IdempotencyMismatch.into())
        }
    }
}

impl<M: Metadata, B: BlobStore, C: Clock, G> Service<M, B, C, G>
where
    G: Fn() -> Uuid + Send + Sync + 'static,
{
    /// Record the current bytes of up to `commit.max_updates` files in one commit. A file
    /// whose bytes did not change since its last capture keeps its revision, and if none
    /// did there is no commit.
    ///
    /// # Errors
    ///
    /// Returns InvalidUpdate if the tenant has not named the kind of its sources, Erased
    /// for an origin whose source was erased, and PermissionDenied for a source that the
    /// caller may not write. Nothing was recorded in any of these cases.
    pub fn capture(
        &self,
        permit: Permit<CaptureRequest>,
        d: Deadline,
    ) -> impl Reply<CaptureResponse> {
        async move {
            let (caller, request) = permit.into_parts();
            let tenant = caller.tenant;
            let requester = caller.clone();
            let plan = blocking(move || Plan::decode(&requester, request)).await?;
            let access = self.access(&caller, d).await?;
            authorize(&caller, access.as_ref(), &[Permission::Write].into())?;
            if let Some(outcome) = self.store.prior_outcome(tenant, &plan.key, d).await? {
                return plan.replay(&outcome);
            }
            let stored = self.store_files(tenant, &plan.files, d).await?;
            for _ in 0..ATTEMPTS {
                let catalog = self.store.catalog(tenant, d).await?;
                let answer = self.record_files(&caller, (&plan, &stored), &catalog, d);
                if let Some(response) = answer.await? {
                    return Ok(response);
                }
            }
            Err(ErrorKind::Overloaded.into())
        }
    }

    /// Store the bytes that the request carries and look up those that it names.
    async fn store_files(
        &self,
        tenant: TenantId,
        files: &[File],
        d: Deadline,
    ) -> Result<Vec<Stored>, Failure> {
        let named = files.iter().filter_map(|file| match &file.content {
            Content::Uploaded(id) => Some(*id),
            _ => None,
        });
        let uploads = self.find_uploads(tenant, named, d).await?;
        let inline = files.iter().filter_map(|file| match &file.content {
            Content::Inline(data) => Some(data.clone()),
            _ => None,
        });
        let inline: Vec<Bytes> = inline.collect();
        let hashed = blocking(move || {
            let keyed = inline.into_iter().map(|data| {
                let sha256 = Sha256::digest(&data).into();
                (BlobKey { tenant, sha256 }, data)
            });
            Ok(keyed.collect::<Vec<_>>())
        });
        let hashed = hashed.await?;
        let keys: Vec<_> = hashed.iter().map(|(key, _)| *key).collect();
        let mut keys = keys.into_iter();
        let distinct: HashMap<_, _> = hashed.into_iter().collect();
        self.upload(distinct.into_iter().collect(), d).await?;
        let mut stored = Vec::with_capacity(files.len());
        for file in files {
            let (blob, size) = match &file.content {
                Content::Inline(data) => {
                    let blob = keys.next().ok_or(ErrorKind::Internal)?;
                    (blob, Some(data.len() as u64))
                }
                Content::Uploaded(id) => (uploads[id], None),
                Content::None => return Err(ErrorKind::Internal.into()),
            };
            stored.push(async move {
                let size = match size {
                    Some(size) => size,
                    None => self.size(&blob, d).await?,
                };
                Ok::<_, Failure>(Stored { blob, size })
            });
        }
        let stored = stream::iter(stored).buffered(PARALLEL);
        stored.try_collect().await
    }

    /// Compare each file with its latest revision under the head lock and record what is
    /// new. Returns None if the catalog moved after it was loaded.
    async fn record_files(
        &self,
        caller: &Caller,
        (plan, stored): (&Plan, &[Stored]),
        catalog: &Catalog,
        d: Deadline,
    ) -> Result<Option<CaptureResponse>, Failure> {
        let mut tx = self.store.begin(caller.tenant, d).await?;
        let head = tx.lock_head().await?;
        let access = tx.access(caller.principal.id, Some(caller.credential));
        let access = access.await?;
        authorize(caller, access.as_ref(), &[Permission::Write].into())?;
        if let Some(outcome) = tx.prior_outcome(&plan.key).await? {
            return plan.replay(&outcome).map(Some);
        }
        if tx.catalog_version().await? != catalog.version {
            return Ok(None);
        }
        let rights = Rights::new(caller, access.as_ref());
        let mut draft = Draft::new(catalog, &rights);
        let known = known_sources(&mut tx, &draft, &plan.files).await?;
        let mut captured = Vec::with_capacity(stored.len());
        let mut rows = Vec::new();
        for (file, stored) in plan.files.iter().zip(stored) {
            let known = known.get(&file.origin);
            let (source, number) = match known {
                Some((source, Some(latest))) if latest.blob == stored.blob => {
                    captured.push(Captured {
                        revision: SourceRevision {
                            source: *source,
                            number: latest.number,
                        },
                        created: false,
                    });
                    continue;
                }
                Some((source, latest)) => (
                    *source,
                    latest.as_ref().map_or(0, |latest| latest.number) + 1,
                ),
                None => {
                    let source = EntryId((self.ids)());
                    create_source(&mut draft, source, plan.label.clone(), catalog)?;
                    rows.push(Row::Source(Source {
                        entry: source,
                        origin: file.origin.clone(),
                    }));
                    (source, 1)
                }
            };
            rows.push(Row::Revision(Revision {
                source,
                number,
                blob: stored.blob,
                media_type: file.media_type.as_str().to_owned(),
                size: stored.size,
                captured: self.clock.wall_time(),
                captured_by: caller.principal.id,
            }));
            captured.push(Captured {
                revision: SourceRevision { source, number },
                created: true,
            });
        }
        let at = CommitRef {
            seq: Seq(head.0.checked_add(1).ok_or(ErrorKind::Internal)?),
            id: CommitId((self.ids)()),
        };
        let changed = !rows.is_empty();
        let outcome = StoredOutcome {
            key: plan.key.clone(),
            request_hash: plan.hash,
            commit: changed.then_some(at),
            base: head,
            results: captured.iter().map(result).collect(),
        };
        if !changed {
            tx.record_noop(&outcome).await?;
            tx.commit().await?;
            return Ok(Some(respond(&outcome)));
        }
        let mut written = draft.finish(Vec::new())?;
        for row in rows {
            if let Row::Revision(revision) = &row {
                written.blobs.push(revision.blob);
                written.events.push(revised(revision));
            }
            written.changes.push(RowChange::Put(Arc::new(row)));
        }
        let record = CommitRecord {
            principal: caller.principal.id,
            credential: caller.credential,
            session: None,
            base: head,
            seen_own: Vec::new(),
            catalog: catalog.version,
            created: self.clock.wall_time(),
            message: None,
            outcome,
        };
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
        Ok(Some(respond(&record.outcome)))
    }
}

/// Find the sources that have one of the origins, with their latest revisions, and check
/// that the caller may write each.
async fn known_sources(
    tx: &mut impl CommitTx,
    draft: &Draft<'_>,
    files: &[File],
) -> Result<HashMap<Origin, (EntryId, Option<Revision>)>, Failure> {
    let keys = files.iter().map(|file| RowKey::Source(file.origin.clone()));
    let sources = tx.current(&keys.collect::<Vec<_>>()).await?;
    let mut known = HashMap::with_capacity(sources.len());
    for source in &sources {
        if let Row::Source(source) = &*source.row {
            known.insert(source.origin.clone(), (source.entry, None));
        }
    }
    let ids: Vec<_> = known.values().map(|(entry, _)| *entry).collect();
    let keys: Vec<_> = ids.iter().map(|id| RowKey::Entry(*id)).collect();
    for entry in tx.current(&keys).await? {
        if let Row::Entry(entry) = &*entry.row {
            may_capture(draft, entry)?;
        }
    }
    if let Some(id) = tx.erased(&ids).await?.first() {
        return Err(Failure::from(ErrorKind::Erased).entry(*id));
    }
    let latest = tx.latest_revisions(&ids).await?;
    let mut latest: HashMap<_, _> = latest.into_iter().map(|r| (r.source, r)).collect();
    for (entry, revision) in known.values_mut() {
        *revision = latest.remove(entry);
    }
    Ok(known)
}

/// A connector needs only to write. One that may not learns nothing about a source that it
/// cannot read either.
fn may_capture(draft: &Draft<'_>, entry: &Entry) -> Result<(), Failure> {
    let denied = draft.writable(&entry.kind, &entry.label);
    denied.map_err(|failure| match draft.visible(entry) {
        Ok(()) => failure.entry(entry.id),
        Err(hidden) => hidden,
    })
}

/// Create the entry of a new source. Its ID is its first name, which writers can change.
fn create_source(
    draft: &mut Draft<'_>,
    id: EntryId,
    label: Option<Name>,
    catalog: &Catalog,
) -> Result<(), Failure> {
    let kind = catalog
        .settings
        .iter()
        .find(|(name, _)| name.as_str() == SOURCE_KIND);
    let kind = kind.and_then(|(_, kind)| kind.as_str());
    let kind = kind.map(name).transpose()?;
    // The kind can have been redefined since the setting was made.
    let kind = kind.filter(|kind| catalog.kinds.get(kind).is_some_and(holds_revisions));
    let kind =
        kind.ok_or_else(|| invalid(format!("the setting {SOURCE_KIND} names no source kind")))?;
    let version = NewVersion {
        kind,
        label,
        properties: [].into(),
        body: None,
        blocks: Vec::new(),
    };
    draft.create(id, name(&id.0.to_string())?, version)
}

fn result(captured: &Captured) -> ResultId {
    ResultId {
        id: captured.revision.source.0,
        reused: !captured.created,
        revision: Some(captured.revision.number),
    }
}

fn revised(revision: &Revision) -> Event {
    let source = SourceRevision {
        source: revision.source,
        number: revision.number,
    };
    Event {
        kind: Some(event::Kind::SourceRevised(v1::SourceRevision {
            source: revision.source.0.to_string(),
            revision: source.to_string(),
            blob: address(&revision.blob.sha256),
            media_type: revision.media_type.clone(),
        })),
    }
}

/// Describe a stored outcome. The first answer and a retry's answer are built alike.
fn respond(outcome: &StoredOutcome) -> CaptureResponse {
    let files = outcome.results.iter().map(|result| {
        let revision = SourceRevision {
            source: EntryId(result.id),
            number: result.revision.unwrap_or_default(),
        };
        CapturedFile {
            source: result.id.to_string(),
            revision: revision.to_string(),
            created: Some(!result.reused),
        }
    });
    CaptureResponse {
        files: files.collect(),
        commit: outcome.commit.map(|at| v1::CommitRef {
            seq: at.seq.0,
            id: at.id.0.to_string(),
        }),
    }
}
