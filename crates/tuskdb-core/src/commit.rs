//! Commit service. Its guard refuses what the request alone shows to be wrong.
//!
//! [Service::commit] then decodes the request, stores its bodies, and decides and writes
//! everything else in one transaction under the tenant's head lock. The rules themselves
//! are in `draft`, which reads no store.

mod blob;
mod capture;
mod draft;
mod evidence;
mod request;
mod service;
mod session;
mod upload;

use std::collections::BTreeSet;

use tuskdb_common::model::{Caller, Permission};
use tuskdb_contracts::v1::{
    CaptureRequest, CloseSessionRequest, CommitRequest, ErrorKind, OpenSessionRequest,
    PutBlobStart, RefreshSessionRequest, Update, capture_file, put, update,
};

use tuskdb_security::policy::listed;

use crate::guard::{Filter, Guard, Request};

pub(crate) use draft::DEFAULT_LABEL;
pub use service::Service;

/// Require a known update before dispatch. Prost drops unrecognized oneof tags,
/// leaving an empty case that must fail the whole commit with unsupported_update.
pub fn update_kind(update: &Update) -> Result<&update::Kind, ErrorKind> {
    update.kind.as_ref().ok_or(ErrorKind::UnsupportedUpdate)
}

/// Deployment limits on one commit, checked before any staging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitLimits {
    /// `commit.max_updates`, which also bounds the preconditions of a commit and the files
    /// of a capture.
    pub updates: usize,
    /// `commit.inline_body_max`, in bytes for each body or file sent in the call.
    pub inline_body: usize,
    /// `commit.max_bytes`, for all bodies a commit names together, and again for all
    /// source text that its citations are checked against.
    pub bytes: u64,
}

impl Default for CommitLimits {
    fn default() -> Self {
        Self {
            updates: 1_000,
            inline_body: 256 << 10,
            bytes: 256 << 20,
        }
    }
}

/// Build the guard of `capture`: permission, then size.
pub fn capture_guard(limits: CommitLimits) -> Guard<CaptureRequest> {
    Guard::default().then(limits)
}

/// Permissions of which an uploader needs one. Bytes can only end up in a commit or a
/// representation.
const UPLOADERS: [Permission; 2] = [Permission::Write, Permission::Represent];

/// Build the guard of `put_blob`.
pub fn upload_guard() -> Guard<PutBlobStart> {
    Guard::default().then(MayStore)
}

struct MayStore;

impl Filter<PutBlobStart> for MayStore {
    fn check(&self, caller: &Caller, _: &PutBlobStart) -> Result<(), ErrorKind> {
        let mut uses = UPLOADERS.into_iter();
        if uses.any(|permission| listed(caller, permission).is_ok()) {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied)
        }
    }
}

impl Request for CaptureRequest {
    fn needs(&self) -> BTreeSet<Permission> {
        [Permission::Write].into()
    }
}

impl Filter<CaptureRequest> for CommitLimits {
    fn check(&self, _: &Caller, request: &CaptureRequest) -> Result<(), ErrorKind> {
        let sizes = request.files.iter().filter_map(|file| match &file.content {
            Some(capture_file::Content::Data(data)) => Some(data.len()),
            _ => None,
        });
        let fits = sizes.clone().all(|size| size <= self.inline_body)
            && sizes.sum::<usize>() as u64 <= self.bytes;
        if fits && request.files.len() <= self.updates {
            Ok(())
        } else {
            Err(ErrorKind::TooLarge)
        }
    }
}

/// Build the commit guard: permission, then size, then known updates.
pub fn guard(limits: CommitLimits) -> Guard<CommitRequest> {
    Guard::default().then(limits).then(KnownUpdates)
}

impl Request for CommitRequest {
    fn needs(&self) -> BTreeSet<Permission> {
        // An empty commit still asks to write.
        if self.updates.is_empty() {
            return [Permission::Write].into();
        }
        self.updates
            .iter()
            .flat_map(|update| match update.kind {
                Some(update::Kind::PutRepresentation(_)) => &[Permission::Represent][..],
                Some(update::Kind::PutEmbeddings(_)) => &[Permission::Embed],
                // The writer quotes the source.
                Some(update::Kind::Cite(_)) => &[Permission::Write, Permission::Read],
                _ => &[Permission::Write],
            })
            .copied()
            .collect()
    }
}

macro_rules! session_request {
    ($($request:ty),+) => {$(
        impl Request for $request {
            /// Any caller may hold a session. It reads and changes no entry.
            fn needs(&self) -> BTreeSet<Permission> {
                BTreeSet::new()
            }
        }
    )+};
}

session_request!(
    OpenSessionRequest,
    RefreshSessionRequest,
    CloseSessionRequest,
    PutBlobStart
);

impl Filter<CommitRequest> for CommitLimits {
    fn check(&self, _: &Caller, request: &CommitRequest) -> Result<(), ErrorKind> {
        let oversized = |update: &Update| {
            matches!(&update.kind, Some(update::Kind::Put(put))
                if matches!(&put.content, Some(put::Content::Body(body))
                    if body.len() > self.inline_body))
        };
        let counts = [request.updates.len(), request.preconditions.len()];
        if counts.iter().any(|count| *count > self.updates) || request.updates.iter().any(oversized)
        {
            return Err(ErrorKind::TooLarge);
        }
        Ok(())
    }
}

struct KnownUpdates;

impl Filter<CommitRequest> for KnownUpdates {
    fn check(&self, _: &Caller, request: &CommitRequest) -> Result<(), ErrorKind> {
        request
            .updates
            .iter()
            .try_for_each(|update| update_kind(update).map(|_| ()))
    }
}
