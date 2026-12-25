//! API keys. A key names its tenant, principal and credential, so one lookup finds what it is
//! checked against. The credential's row holds a fingerprint, never the key.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use secrecy::ExposeSecret;
use secrecy::zeroize::Zeroizing;
use sha2::{Digest, Sha256};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Caller, CredentialId, Deadline, Principal, PrincipalId, TenantId};
use uuid::Uuid;

use super::{AccessReader, AuthError, Authenticator, Credential};
use crate::policy::{Access, Fingerprint};

/// Lets people and scanners recognize a leaked key.
const PREFIX: &str = "tusk_";
const ID: usize = 16;
const SECRET: usize = 32;
const KEY: usize = 3 * ID + SECRET;
// Four characters carry three bytes, so the last group can spell one byte too many.
const BUFFER: usize = KEY.next_multiple_of(3);

/// Random bytes of a new key, cleared from memory when dropped.
pub type Secret = Zeroizing<[u8; SECRET]>;

// A plain hash is enough because the secret is 32 random bytes, which cannot be guessed.
fn fingerprint(secret: &[u8]) -> Fingerprint {
    Fingerprint(Sha256::digest(secret).into())
}

/// Build a key to show once and the fingerprint to store with the credential.
///
/// # Arguments
///
/// * `tenant`, `principal`, `credential` - Identity the key stands for.
/// * `secret` - Fresh output of a cryptographic random generator.
pub fn issue(
    tenant: TenantId,
    principal: PrincipalId,
    credential: CredentialId,
    secret: &Secret,
) -> (Credential, Fingerprint) {
    let mut bytes = Zeroizing::new([0; KEY]);
    let ids = [tenant.0, principal.0, credential.0];
    for (slot, id) in bytes.as_chunks_mut::<ID>().0.iter_mut().zip(ids) {
        *slot = *id.as_bytes();
    }
    bytes[3 * ID..].copy_from_slice(&secret[..]);
    // Reserved in full, because growing would leave a copy of the key behind.
    let mut key = String::with_capacity(PREFIX.len() + BUFFER / 3 * 4);
    key.push_str(PREFIX);
    URL_SAFE_NO_PAD.encode_string(&bytes[..], &mut key);
    (Credential(key.into()), fingerprint(&secret[..]))
}

/// Verifies API keys through a lookup of accounts and credentials. It holds no database credential.
pub struct ApiKeys<R, C> {
    rows: R,
    clock: C,
}

impl<R, C> ApiKeys<R, C> {
    /// Check keys against `rows`, with expiry on the supplied clock.
    pub fn new(rows: R, clock: C) -> Self {
        Self { rows, clock }
    }
}

impl<R: AccessReader, C: Clock> Authenticator for ApiKeys<R, C> {
    async fn verify(&self, credential: &Credential, d: Deadline) -> Result<Caller, AuthError> {
        let mut bytes = Zeroizing::new([0; BUFFER]);
        let length = credential
            .0
            .expose_secret()
            .strip_prefix(PREFIX)
            .and_then(|key| URL_SAFE_NO_PAD.decode_slice(key, &mut bytes[..]).ok());
        if length != Some(KEY) {
            return Err(AuthError::Invalid);
        }
        let id = |index: usize| {
            Uuid::from_slice(&bytes[index * ID..][..ID]).map_err(|_| AuthError::Invalid)
        };
        let (tenant, principal) = (TenantId(id(0)?), PrincipalId(id(1)?));
        let key = CredentialId(id(2)?);
        let presented = fingerprint(&bytes[3 * ID..KEY]);

        let access = self.rows.access(tenant, principal, key, d).await?;
        let Access {
            account,
            credential,
        } = access.ok_or(AuthError::Invalid)?;
        let issued = credential.ok_or(AuthError::Invalid)?;
        // Check the secret first, so a caller without it learns nothing about the key.
        if issued.fingerprint != Some(presented) {
            return Err(AuthError::Invalid);
        }
        if account.disabled || issued.revoked {
            return Err(AuthError::Revoked);
        }
        if issued.expires <= self.clock.wall_time() {
            return Err(AuthError::Expired);
        }
        Ok(Caller {
            tenant,
            credential: key,
            principal: Principal {
                id: principal,
                kind: account.kind,
                scopes: issued.scopes,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use tuskdb_common::model::{Kinds, Permission, PrincipalKind, Scopes};

    use super::*;
    use crate::policy::{Account, IssuedCredential};

    const TENANT: TenantId = TenantId(Uuid::from_u128(1));
    const PRINCIPAL: PrincipalId = PrincipalId(Uuid::from_u128(2));
    const CREDENTIAL: CredentialId = CredentialId(Uuid::from_u128(3));
    const NOW: SystemTime = UNIX_EPOCH;

    #[derive(Clone, Copy)]
    struct Frozen(Instant);

    impl Clock for Frozen {
        fn now(&self) -> Instant {
            self.0
        }
        fn wall_time(&self) -> SystemTime {
            NOW
        }
        async fn sleep_until(&self, _: Deadline) {
            std::future::pending().await
        }
    }

    /// One stored credential, found only by its own IDs.
    struct Row(Access);

    impl AccessReader for Row {
        async fn access(
            &self,
            tenant: TenantId,
            principal: PrincipalId,
            credential: CredentialId,
            _: Deadline,
        ) -> Result<Option<Access>, AuthError> {
            let mut found = self.0.clone();
            found.credential.take_if(|_| credential != CREDENTIAL);
            Ok(((tenant, principal) == (TENANT, PRINCIPAL)).then_some(found))
        }
    }

    fn secret(byte: u8) -> Secret {
        Zeroizing::new([byte; SECRET])
    }

    fn stored() -> Access {
        let issued = IssuedCredential {
            scopes: Scopes([(Permission::Read, Kinds::Every)].into()),
            expires: NOW + Duration::from_secs(1),
            revoked: false,
            fingerprint: Some(issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(7)).1),
        };
        let account = Account {
            kind: PrincipalKind::Account,
            display_name: String::new(),
            disabled: false,
            grants: Default::default(),
        };
        Access {
            account,
            credential: Some(issued),
        }
    }

    async fn verify(access: Access, key: &Credential) -> Result<Caller, AuthError> {
        let now = Instant::now();
        let keys = ApiKeys::new(Row(access), Frozen(now));
        keys.verify(key, Deadline(now + Duration::from_secs(1)))
            .await
    }

    fn issued(access: &mut Access) -> &mut IssuedCredential {
        access.credential.as_mut().expect("credential")
    }

    #[tokio::test]
    async fn a_key_names_its_caller_and_carries_the_stored_scopes() {
        let (key, _) = issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(7));
        let caller = verify(stored(), &key).await.expect("valid key");
        assert_eq!((caller.tenant, caller.credential), (TENANT, CREDENTIAL));
        assert_eq!(caller.principal.id, PRINCIPAL);
        assert_eq!(caller.principal.scopes, issued(&mut stored()).scopes);
    }

    #[tokio::test]
    async fn a_wrong_secret_or_identity_is_invalid() {
        let other = Uuid::from_u128(9);
        for (key, _) in [
            issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(8)),
            issue(TenantId(other), PRINCIPAL, CREDENTIAL, &secret(7)),
            issue(TENANT, PrincipalId(other), CREDENTIAL, &secret(7)),
            issue(TENANT, PRINCIPAL, CredentialId(other), &secret(7)),
        ] {
            assert_eq!(verify(stored(), &key).await, Err(AuthError::Invalid));
        }
        // A credential of an external issuer has no fingerprint and matches no key.
        let mut external = stored();
        issued(&mut external).fingerprint = None;
        let (key, _) = issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(7));
        assert_eq!(verify(external, &key).await, Err(AuthError::Invalid));
    }

    #[tokio::test]
    async fn a_malformed_key_is_invalid() {
        let (key, _) = issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(7));
        let key = key.0.expose_secret();
        for text in [
            "",
            PREFIX,
            &key[PREFIX.len()..],
            &key[..key.len() - 1],
            &format!("{key}A"),
            &format!("{key}{key}"),
        ] {
            let key = Credential(text.to_owned().into());
            assert_eq!(verify(stored(), &key).await, Err(AuthError::Invalid));
        }
    }

    #[tokio::test]
    async fn revocation_and_expiry_are_told_apart_only_with_the_secret() {
        let (key, _) = issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(7));
        let (guess, _) = issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(8));
        let (mut revoked, mut disabled, mut expired) = (stored(), stored(), stored());
        issued(&mut revoked).revoked = true;
        disabled.account.disabled = true;
        issued(&mut expired).expires = NOW;
        for (access, error) in [
            (revoked, AuthError::Revoked),
            (disabled, AuthError::Revoked),
            (expired, AuthError::Expired),
        ] {
            assert_eq!(verify(access.clone(), &key).await, Err(error));
            assert_eq!(verify(access, &guess).await, Err(AuthError::Invalid));
        }
    }

    #[test]
    fn debug_output_hides_the_key() {
        let (key, _) = issue(TENANT, PRINCIPAL, CREDENTIAL, &secret(7));
        assert!(!format!("{key:?}").contains(PREFIX));
    }
}
