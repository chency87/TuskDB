//! One error for callers. Internal causes become the public kinds of the interface
//! specification, and nothing else leaves a service.

use std::fmt;
use std::time::Duration;

use tuskdb_blob::traits::BlobError;
use tuskdb_common::clock::Timeout;
use tuskdb_common::model::{CommitRef, EntryId};
use tuskdb_common::query::QueryError;
use tuskdb_contracts::v1::{ErrorDetail, ErrorKind, Proposal};
use tuskdb_security::auth::AuthError;
use tuskdb_security::policy::Denied;
use tuskdb_store::feed::FeedError;
use tuskdb_store::traits::StoreError;

use crate::guard::Refusal;
use crate::wire::commit;

/// The answer of a service, which a server can await on any thread.
///
/// Services return this and not a plain `async fn`: the compiler then proves `Send` once,
/// for any provider, and callers with a concrete provider need no proof of their own.
pub trait Reply<T>: Future<Output = Result<T, Failure>> + Send {}
impl<T, F: Future<Output = Result<T, Failure>> + Send> Reply<T> for F {}

/// How long to wait when a store was briefly unavailable.
pub(crate) const RETRY_AFTER: Duration = Duration::from_millis(100);

/// Why an operation did not happen. It carries only what the caller may know.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure(Box<ErrorDetail>);

impl Failure {
    /// Add an explanation for the caller.
    #[must_use]
    pub fn hint(mut self, text: impl Into<String>) -> Self {
        self.0.hint = Some(text.into());
        self
    }

    /// Name the entry concerned.
    #[must_use]
    pub fn entry(mut self, id: EntryId) -> Self {
        self.0.entry = Some(id.0.to_string());
        self
    }

    /// The public error kind.
    pub fn kind(&self) -> ErrorKind {
        self.0.error()
    }

    /// The wire form.
    pub fn detail(&self) -> &ErrorDetail {
        &self.0
    }

    pub(crate) fn ambiguous(candidates: Vec<Proposal>) -> Self {
        let mut failure = Self::from(ErrorKind::AmbiguousQuote);
        failure.0.candidates = candidates;
        failure
    }

    pub(crate) fn not_yet_applied(applied: Option<CommitRef>) -> Self {
        let mut failure = Self::from(ErrorKind::NotYetApplied);
        failure.0.applied = applied.map(commit);
        failure
    }

    /// Requests of both services are decoded by the same code, which calls a malformed one
    /// an invalid update.
    pub(crate) fn in_query(mut self) -> Self {
        if self.kind() == ErrorKind::InvalidUpdate {
            self.0.error = ErrorKind::InvalidQuery.into();
        }
        self
    }

    pub(crate) fn conflict(changed_at: u64, base: u64) -> Self {
        let mut failure = Self::from(ErrorKind::WriteConflict);
        failure.0.changed_at = Some(changed_at);
        failure.0.base = Some(base);
        failure
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind().as_str_name())?;
        self.0
            .hint
            .as_ref()
            .map_or(Ok(()), |hint| write!(f, ": {hint}"))
    }
}

impl std::error::Error for Failure {}

impl From<ErrorKind> for Failure {
    #[track_caller]
    fn from(kind: ErrorKind) -> Self {
        // The caller learns only that something is wrong inside, so log where it was noticed.
        if kind == ErrorKind::Internal {
            let at = std::panic::Location::caller();
            tracing::error!(%at, "internal error");
        }
        let retry = matches!(kind, ErrorKind::Overloaded | ErrorKind::NotYetApplied);
        Self(Box::new(ErrorDetail {
            error: kind.into(),
            retry_after_ms: retry.then_some(RETRY_AFTER.as_millis() as u64),
            ..ErrorDetail::default()
        }))
    }
}

impl From<StoreError> for Failure {
    #[track_caller]
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Unavailable => ErrorKind::Overloaded,
            StoreError::Timeout(_) => ErrorKind::DeadlineExceeded,
            StoreError::SessionExpired => ErrorKind::SessionExpired,
            StoreError::Denied => ErrorKind::PermissionDenied,
            StoreError::NotFound => ErrorKind::NotFound,
            StoreError::MissingBlob => ErrorKind::BlobMissing,
            StoreError::InvalidQuery | StoreError::UnsupportedQuery => ErrorKind::InvalidQuery,
            // The rules of the service should have refused the request first.
            StoreError::Constraint | StoreError::DuplicateRequest => ErrorKind::Internal,
        }
        .into()
    }
}

impl From<BlobError> for Failure {
    #[track_caller]
    fn from(error: BlobError) -> Self {
        match error {
            BlobError::Missing => ErrorKind::BlobMissing,
            BlobError::TooLarge => ErrorKind::TooLarge,
            BlobError::Timeout(_) => ErrorKind::DeadlineExceeded,
            BlobError::Unavailable => ErrorKind::Overloaded,
            BlobError::Incompatible | BlobError::Range | BlobError::Length | BlobError::Digest => {
                ErrorKind::Internal
            }
        }
        .into()
    }
}

impl From<QueryError> for Failure {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::InvalidQuery => ErrorKind::InvalidQuery,
            QueryError::TooLarge => ErrorKind::TooLarge,
        }
        .into()
    }
}

impl From<FeedError> for Failure {
    #[track_caller]
    fn from(error: FeedError) -> Self {
        match error {
            FeedError::Truncated { oldest } => {
                let mut failure = Self::from(ErrorKind::FeedTruncated);
                failure.0.oldest_retained = Some(oldest.0);
                failure
            }
            FeedError::Timeout(_) => ErrorKind::DeadlineExceeded.into(),
            FeedError::Unavailable => ErrorKind::Overloaded.into(),
            FeedError::Broken => ErrorKind::Internal.into(),
        }
    }
}

impl From<Refusal> for Failure {
    #[track_caller]
    fn from(refusal: Refusal) -> Self {
        let mut failure = Self::from(refusal.kind);
        // Rounded up, so that waiting as long as stated is enough.
        let wait = refusal
            .retry_after
            .map(|wait| wait.as_nanos().div_ceil(1_000_000));
        let wait = wait.map(|wait| u64::try_from(wait).unwrap_or(u64::MAX));
        failure.0.retry_after_ms = wait.or(failure.0.retry_after_ms);
        failure
    }
}

impl From<AuthError> for Failure {
    #[track_caller]
    fn from(error: AuthError) -> Self {
        Refusal::from(error).into()
    }
}

impl From<Timeout> for Failure {
    fn from(_: Timeout) -> Self {
        ErrorKind::DeadlineExceeded.into()
    }
}

impl From<Denied> for Failure {
    fn from(_: Denied) -> Self {
        ErrorKind::PermissionDenied.into()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tracing::field::{Field, Visit};
    use tracing::{Event, Metadata, Subscriber, span};

    use super::*;

    /// Keeps the fields of every event.
    struct Log(Arc<Mutex<String>>);

    impl Visit for Log {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            let mut log = self.0.lock().expect("log");
            log.push_str(&format!("{field}={value:?} "));
        }
    }

    impl Subscriber for Log {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }
        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn event(&self, event: &Event<'_>) {
            event.record(&mut Log(self.0.clone()));
        }
        fn enter(&self, _: &span::Id) {}
        fn exit(&self, _: &span::Id) {}
    }

    #[test]
    fn an_internal_error_is_logged_where_it_was_noticed() {
        fn direct() -> Result<(), Failure> {
            Err(ErrorKind::Internal)?
        }
        fn stored() -> Result<(), Failure> {
            Err(StoreError::Constraint)?
        }
        fn expected() -> Result<(), Failure> {
            Err(StoreError::NotFound)?
        }
        for (fails, places) in [(direct as fn() -> _, 1), (stored, 1), (expected, 0)] {
            let log = Arc::new(Mutex::new(String::new()));
            let failed = tracing::subscriber::with_default(Log(log.clone()), fails);
            assert!(failed.is_err());
            let log = log.lock().expect("log");
            // This test, not the conversion that every error passes through.
            let line = |text: &str| text.starts_with(concat!("at=", file!(), ":"));
            let lines = log.split(' ').filter(|text| line(text));
            let lines: Vec<_> = lines.collect();
            assert_eq!(lines.len(), places, "{log}");
            let noticed = lines
                .iter()
                .filter_map(|text| text.split(':').nth(1)?.parse::<u32>().ok());
            assert!(noticed.into_iter().all(|at| at > line!() - 50), "{log}");
        }
    }
}
