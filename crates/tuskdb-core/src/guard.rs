//! The one entrance to every operation, whatever the protocol. An adapter passes on the
//! credential it found and never judges it.
//!
//! 1. The [Gate] authenticates the credential, then admits the tenant. It needs no request,
//!    so it can refuse before a large body is read.
//! 2. The [Guard] of the operation reads the JSON body, only for a caller that passed the
//!    gate, and refuses a field that the request does not have.
//! 3. The guard runs its filters over the decoded request: permission, limits, form. It
//!    returns a [Permit], and operations accept nothing else.
//!
//! Filters decide what a request alone can tell. Whether a caller may touch a particular
//! entry depends on stored rows. The same policy, [tuskdb_security::policy], decides that
//! inside each query and again under the commit lock.

mod rate;

use std::collections::BTreeSet;
use std::time::Duration;

use serde::de::DeserializeOwned;
use thiserror::Error;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Caller, Deadline, Permission, PrincipalKind};
use tuskdb_contracts::v1::ErrorKind;
use tuskdb_security::auth::{AuthError, Authenticator, Credential};
use tuskdb_security::policy::listed;

use crate::failure::{Failure, RETRY_AFTER};

pub use rate::RateLimit;

/// Why a request was turned away before its operation ran.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("request refused: {kind:?}")]
pub struct Refusal {
    /// Public error kind.
    pub kind: ErrorKind,
    /// How long to wait before trying again, when waiting helps.
    pub retry_after: Option<Duration>,
}

impl From<ErrorKind> for Refusal {
    fn from(kind: ErrorKind) -> Self {
        Self {
            kind,
            retry_after: (kind == ErrorKind::Overloaded).then_some(RETRY_AFTER),
        }
    }
}

impl From<AuthError> for Refusal {
    fn from(error: AuthError) -> Self {
        // The caller never learns which check a credential failed.
        match error {
            AuthError::Invalid | AuthError::Revoked | AuthError::Expired => {
                ErrorKind::Unauthenticated
            }
            AuthError::Unavailable => ErrorKind::Overloaded,
            AuthError::Broken => ErrorKind::Internal,
            AuthError::Timeout(_) => ErrorKind::DeadlineExceeded,
        }
        .into()
    }
}

/// The first two checks, shared by every operation of the process.
pub struct Gate<A, C> {
    authenticator: A,
    rate: RateLimit<C>,
}

/// A caller that passed the gate. Only [Gate::enter] creates one, and a guard uses it up, so
/// each request passes the gate before anything reads it.
#[derive(Debug)]
pub struct Entrant(Caller);

impl<A: Authenticator, C: Clock> Gate<A, C> {
    /// Build the gate from the deployment's authenticator and rate limit.
    pub fn new(authenticator: A, rate: RateLimit<C>) -> Self {
        Self {
            authenticator,
            rate,
        }
    }

    /// Authenticate a credential, then count the request against its tenant's limit.
    ///
    /// # Arguments
    ///
    /// * `credential` - The credential as the adapter found it.
    /// * `d` - The request's deadline.
    ///
    /// # Errors
    ///
    /// Returns Unauthenticated for a credential that is not valid, RateLimited with the
    /// time to wait, or Overloaded or DeadlineExceeded if verification could not finish.
    // Stating Send here spares callers with a concrete authenticator from proving it.
    #[allow(clippy::manual_async_fn)]
    pub fn enter(
        &self,
        credential: &Credential,
        d: Deadline,
    ) -> impl Future<Output = Result<Entrant, Refusal>> + Send {
        async move {
            let caller = self.authenticator.verify(credential, d).await?;
            // TuskDB's own workers must not use up the rate of the tenant they serve.
            if caller.principal.kind == PrincipalKind::Account {
                self.rate.admit(caller.tenant).map_err(|wait| Refusal {
                    kind: ErrorKind::RateLimited,
                    retry_after: Some(wait),
                })?;
            }
            Ok(Entrant(caller))
        }
    }
}

/// A decoded request that names the permissions it uses.
pub trait Request {
    /// What a caller is told about a body that is not such a request.
    const MALFORMED: ErrorKind = ErrorKind::InvalidUpdate;

    /// Permissions the credential must list, whatever entries the request touches.
    fn needs(&self) -> BTreeSet<Permission>;
}

// The wire types skip fields they do not know, so that clients can read the answers of a
// newer server. In a request such a field is a misspelling, or asks for something that this
// server cannot do, and the caller has to learn of it.
fn decode<R: Request + DeserializeOwned>(body: &[u8]) -> Result<R, Failure> {
    let mut unknown = None;
    let mut json = serde_json::Deserializer::from_slice(body);
    let request = serde_ignored::deserialize(&mut json, |path| {
        // The path shows each optional level as a question mark.
        unknown.get_or_insert_with(|| path.to_string().replace(".?.", "."));
    });
    let request = request.and_then(|request| json.end().map(|()| request));
    let malformed = |hint| Failure::from(R::MALFORMED).hint(hint);
    let request = request.map_err(|error| malformed(error.to_string()))?;
    match unknown {
        Some(field) => Err(malformed(format!("unknown field {field:?}"))),
        None => Ok(request),
    }
}

/// One check of a decoded request. It reads no store.
pub trait Filter<R>: Send + Sync {
    /// Accept the request or name the error the caller receives.
    ///
    /// # Errors
    ///
    /// Returns the public error kind of the first rule the request breaks.
    fn check(&self, caller: &Caller, request: &R) -> Result<(), ErrorKind>;
}

/// An ordered chain of filters. The permission filter is always first, so a caller learns
/// nothing else about a request it may not make.
pub struct Guard<R> {
    filters: Vec<Box<dyn Filter<R>>>,
}

impl<R: Request> Default for Guard<R> {
    fn default() -> Self {
        Self {
            filters: vec![Box::new(HoldsPermission)],
        }
    }
}

impl<R: Request> Guard<R> {
    /// Append a filter to run after the present ones.
    #[must_use]
    pub fn then(mut self, filter: impl Filter<R> + 'static) -> Self {
        self.filters.push(Box::new(filter));
        self
    }

    /// Read the JSON body of a request, then check it.
    ///
    /// # Arguments
    ///
    /// * `entrant` - Caller that passed the gate.
    /// * `body` - The whole body.
    ///
    /// # Errors
    ///
    /// Returns the request's [Request::MALFORMED] kind, with a hint that names the first
    /// unknown field or says why the body cannot be read, or the refusal of [Guard::check].
    pub fn admit(&self, entrant: Entrant, body: &[u8]) -> Result<Permit<R>, Failure>
    where
        R: DeserializeOwned,
    {
        Ok(self.check(entrant, decode(body)?)?)
    }

    /// Run every filter over a request that did not come as JSON, such as the start of an
    /// upload, and stop at the first refusal.
    ///
    /// # Arguments
    ///
    /// * `entrant` - Caller that passed the gate.
    /// * `request` - Decoded request.
    ///
    /// # Errors
    ///
    /// Returns the refusing filter's error kind.
    pub fn check(&self, entrant: Entrant, request: R) -> Result<Permit<R>, Refusal> {
        let Entrant(caller) = entrant;
        for filter in &self.filters {
            filter.check(&caller, &request)?;
        }
        Ok(Permit { caller, request })
    }
}

/// Proof that a request passed its guard. Only [Guard::check] creates one, so it also
/// proves who is calling.
#[derive(Debug)]
pub struct Permit<R> {
    caller: Caller,
    request: R,
}

impl<R> Permit<R> {
    /// The verified caller.
    pub fn caller(&self) -> &Caller {
        &self.caller
    }

    /// Hand both to the operation.
    pub(crate) fn into_parts(self) -> (Caller, R) {
        (self.caller, self.request)
    }

    /// The admitted request.
    pub fn request(&self) -> &R {
        &self.request
    }
}

struct HoldsPermission;

impl<R: Request> Filter<R> for HoldsPermission {
    fn check(&self, caller: &Caller, request: &R) -> Result<(), ErrorKind> {
        for permission in request.needs() {
            listed(caller, permission).map_err(|_| ErrorKind::PermissionDenied)?;
        }
        Ok(())
    }
}
