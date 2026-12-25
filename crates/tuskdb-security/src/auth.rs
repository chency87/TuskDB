//! Identity verification for request admission. The caller comes from the credential alone.

mod api_key;

use secrecy::SecretString;
use thiserror::Error;
use tuskdb_common::clock::Timeout;
use tuskdb_common::model::{Caller, CredentialId, Deadline, PrincipalId, TenantId};

use crate::policy::Access;

pub use api_key::{ApiKeys, Secret, issue};

/// Opaque credential presented by the transport. Debug output redacts its contents.
#[derive(Debug)]
pub struct Credential(pub SecretString);

/// Distinct internal failures. No error includes credential material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AuthError {
    /// Credential unknown or malformed.
    #[error("invalid credential")]
    Invalid,
    /// The issuer revoked the credential.
    #[error("revoked credential")]
    Revoked,
    /// The credential is past its validity period.
    #[error("expired credential")]
    Expired,
    /// The issuer could not be reached.
    #[error("authentication unavailable")]
    Unavailable,
    /// What is stored about the caller cannot be read. Trying again does not help.
    #[error("stored access is broken")]
    Broken,
    /// Verification exceeded the caller's deadline.
    #[error(transparent)]
    Timeout(#[from] Timeout),
}

/// The one lookup that checking an API key needs. The metadata store implements it.
pub trait AccessReader: Send + Sync + 'static {
    /// Return a principal's account with one of its credentials, or None for an unknown
    /// principal. Fail closed when the current state cannot be established by d.
    fn access(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        credential: CredentialId,
        d: Deadline,
    ) -> impl Future<Output = Result<Option<Access>, AuthError>> + Send;
}

/// The authenticator and the services share one store.
impl<R: AccessReader> AccessReader for std::sync::Arc<R> {
    fn access(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        credential: CredentialId,
        d: Deadline,
    ) -> impl Future<Output = Result<Option<Access>, AuthError>> + Send {
        R::access(self, tenant, principal, credential, d)
    }
}

/// A credential verifier for one configured identity backend.
pub trait Authenticator: Send + Sync + 'static {
    /// Return only the issuer-authorized identity and scopes. Reject invalid, revoked
    /// or expired credentials and fail closed when verification cannot finish by d.
    fn verify(
        &self,
        credential: &Credential,
        d: Deadline,
    ) -> impl Future<Output = Result<Caller, AuthError>> + Send;
}
