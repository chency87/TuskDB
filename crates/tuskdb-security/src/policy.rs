//! The one place that decides permissions, for every operation. The rules are pure. A provider
//! evaluates them on the access row of its own transaction, so a revocation cannot fall
//! between the check and the operation, and applies a read result inside its queries.

use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use tuskdb_common::model::{
    Caller, CredentialId, GrantId, Kinds, Name, Permission, PrincipalKind, Scopes,
};

/// What one grant covers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Every kind and every label.
    Tenant,
    /// Entries of one kind.
    Kind(Name),
    /// Entries with one current label.
    Label(Name),
}

/// One permission on one target.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// Granted permission.
    pub permission: Permission,
    /// Where it applies.
    pub target: Target,
}

/// SHA-256 of an API key's random secret. The key cannot be recovered from it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint(pub [u8; 32]);

/// A credential the tenant issued or barred. The authenticator checks expiry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IssuedCredential {
    /// Limits applied in addition to the principal's grants.
    pub scopes: Scopes,
    /// Exclusive expiry.
    pub expires: SystemTime,
    /// A revoked credential is kept, because commits name it.
    pub revoked: bool,
    /// Identifies the API key. Absent for a credential of an external issuer.
    pub fingerprint: Option<Fingerprint>,
}

/// Current access of one principal. Only the latest value matters, even for old commits.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Access {
    /// Account or internal process.
    pub kind: PrincipalKind,
    /// Name shown to administrators.
    pub display_name: String,
    /// A disabled principal can do nothing.
    pub disabled: bool,
    /// Current grants by ID.
    pub grants: BTreeMap<GrantId, Grant>,
    /// Credentials issued by the tenant. An external authenticator's are absent unless
    /// they were revoked here.
    pub credentials: BTreeMap<CredentialId, IssuedCredential>,
}

/// The caller is not permitted to perform the operation.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("access denied")]
pub struct Denied;

/// Entries that a permission covers. An entry needs both an allowed kind and an allowed
/// current label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allowed<'a> {
    /// Allowed kinds within the credential's scope, or None for every kind.
    pub kinds: Option<BTreeSet<&'a Name>>,
    /// Allowed labels, or None for every label.
    pub labels: Option<BTreeSet<&'a Name>>,
}

impl Allowed<'_> {
    /// Return whether an entry of this kind and current label is covered.
    pub fn covers(&self, kind: &Name, label: &Name) -> bool {
        let within =
            |names: &Option<BTreeSet<_>>, name| names.as_ref().is_none_or(|n| n.contains(name));
        within(&self.kinds, kind) && within(&self.labels, label)
    }

    /// Return whether no entry can be covered, because no kind or no label is.
    pub fn is_empty(&self) -> bool {
        let none = |names: &Option<BTreeSet<_>>| names.as_ref().is_some_and(BTreeSet::is_empty);
        none(&self.kinds) || none(&self.labels)
    }
}

/// Return the kinds on which a credential may use a permission, before any grant is read.
///
/// # Errors
///
/// Returns Denied if the credential does not list the permission.
pub fn listed(caller: &Caller, permission: Permission) -> Result<&Kinds, Denied> {
    let scopes = &caller.principal.scopes.0;
    scopes.get(&permission).ok_or(Denied)
}

/// Work out the entries on which a caller holds a permission. A principal with no access
/// row or no matching grant is covered for nothing.
///
/// # Arguments
///
/// * `caller` - Authenticated identity with its credential scopes.
/// * `access` - The principal's current access, if any.
/// * `permission` - The permission to evaluate. None implies another.
///
/// # Errors
///
/// Returns Denied for a disabled principal, a revoked credential or a credential whose
/// scope lacks the permission.
///
/// # Examples
///
/// ```
/// use tuskdb_common::model::{Caller, Name, Permission};
/// use tuskdb_security::policy::{Access, Denied, allowed};
///
/// fn may_edit(caller: &Caller, access: &Access, kind: &Name, label: &Name)
/// -> Result<bool, Denied> {
///     Ok(allowed(caller, Some(access), Permission::Write)?.covers(kind, label))
/// }
/// ```
pub fn allowed<'a>(
    caller: &'a Caller,
    access: Option<&'a Access>,
    permission: Permission,
) -> Result<Allowed<'a>, Denied> {
    let scope = listed(caller, permission)?;
    let barred = access.is_some_and(|access| {
        access.disabled
            || access
                .credentials
                .get(&caller.credential)
                .is_some_and(|credential| credential.revoked)
    });
    if barred {
        return Err(Denied);
    }
    let mut kinds = Some(BTreeSet::new());
    let mut labels = Some(BTreeSet::new());
    let grants = access.iter().flat_map(|access| access.grants.values());
    for grant in grants.filter(|grant| grant.permission == permission) {
        match &grant.target {
            Target::Tenant => {
                kinds = match scope {
                    Kinds::Every => None,
                    Kinds::Only(scoped) => Some(scoped.iter().collect()),
                };
                labels = None;
            }
            Target::Kind(kind) => {
                let scoped = match scope {
                    Kinds::Every => true,
                    Kinds::Only(scoped) => scoped.contains(kind),
                };
                if let Some(kinds) = &mut kinds
                    && scoped
                {
                    kinds.insert(kind);
                }
            }
            Target::Label(label) => {
                if let Some(labels) = &mut labels {
                    labels.insert(label);
                }
            }
        }
    }
    Ok(Allowed { kinds, labels })
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use uuid::Uuid;

    use super::*;
    use tuskdb_common::model::{Principal, PrincipalId, TenantId};

    const CREDENTIAL: CredentialId = CredentialId(Uuid::from_u128(3));

    fn name(value: &str) -> Name {
        Name::new(value).expect("valid name")
    }

    fn only(kinds: &[&str]) -> Kinds {
        Kinds::Only(kinds.iter().map(|kind| name(kind)).collect())
    }

    fn caller(scopes: impl IntoIterator<Item = (Permission, Kinds)>) -> Caller {
        Caller {
            tenant: TenantId(Uuid::from_u128(1)),
            credential: CREDENTIAL,
            principal: Principal {
                id: PrincipalId(Uuid::from_u128(2)),
                kind: PrincipalKind::Account,
                scopes: Scopes(scopes.into_iter().collect()),
            },
        }
    }

    fn access(grants: &[(Permission, Target)]) -> Access {
        let grants = grants.iter().zip(1..).map(|((permission, target), id)| {
            let grant = Grant {
                permission: *permission,
                target: target.clone(),
            };
            (GrantId(Uuid::from_u128(id)), grant)
        });
        Access {
            kind: PrincipalKind::Account,
            display_name: String::new(),
            disabled: false,
            grants: grants.collect(),
            credentials: BTreeMap::new(),
        }
    }

    #[test]
    fn an_entry_needs_a_granted_kind_in_scope_and_a_granted_label() {
        use Permission::Read;
        let caller = caller([(Read, only(&["Page", "Secret"]))]);
        let access = access(&[
            (Read, Target::Kind(name("Page"))),
            (Read, Target::Kind(name("Summary"))),
            (Read, Target::Label(name("public"))),
        ]);
        let allowed = allowed(&caller, Some(&access), Read).expect("reader");
        assert!(allowed.covers(&name("Page"), &name("public")));
        assert!(!allowed.covers(&name("Page"), &name("restricted")));
        // Granted, but outside the credential's scope.
        assert!(!allowed.covers(&name("Summary"), &name("public")));
        // In scope, but not granted.
        assert!(!allowed.covers(&name("Secret"), &name("public")));
    }

    #[test]
    fn a_tenant_grant_covers_every_label_and_every_kind_in_scope() {
        use Permission::Read;
        let caller = caller([(Read, only(&["Page", "Secret"]))]);
        for targets in [
            [Target::Tenant, Target::Label(name("public"))],
            [Target::Label(name("public")), Target::Tenant],
        ] {
            let access = access(&targets.map(|target| (Read, target)));
            let allowed = allowed(&caller, Some(&access), Read).expect("reader");
            assert!(allowed.covers(&name("Secret"), &name("any")));
            assert!(!allowed.covers(&name("Summary"), &name("any")));
        }
    }

    #[test]
    fn a_credential_limits_each_permission_separately() {
        use Permission::{Read, Write};
        // An ingest agent writes summaries and sources and reads everything.
        let ingest = caller([(Write, only(&["Summary", "Source"])), (Read, Kinds::Every)]);
        let access = access(&[(Read, Target::Tenant), (Write, Target::Tenant)]);
        let label = name("internal");
        let writes = allowed(&ingest, Some(&access), Write).expect("writer");
        assert!(writes.covers(&name("Summary"), &label));
        assert!(!writes.covers(&name("Page"), &label));
        let reads = allowed(&ingest, Some(&access), Read).expect("reader");
        assert!(reads.covers(&name("Page"), &label));
    }

    #[test]
    fn a_credential_never_exceeds_its_principals_grants() {
        use Permission::{Read, Write};
        let wide = caller([(Read, Kinds::Every), (Write, Kinds::Every)]);
        let access = access(&[
            (Read, Target::Kind(name("Page"))),
            (Read, Target::Label(name("public"))),
        ]);
        let reads = allowed(&wide, Some(&access), Read).expect("reader");
        assert!(reads.covers(&name("Page"), &name("public")));
        assert!(!reads.covers(&name("Secret"), &name("public")));
        // Reading does not imply writing.
        let writes = allowed(&wide, Some(&access), Write).expect("scoped for writes");
        assert!(!writes.covers(&name("Page"), &name("public")));
    }

    #[test]
    fn an_unlisted_permission_is_denied() {
        use Permission::{Embed, Read, Represent, Write};
        let extractor = caller([(Read, only(&["Source"])), (Represent, only(&["Source"]))]);
        let access = access(&[(Read, Target::Tenant), (Write, Target::Tenant)]);
        for permission in [Write, Embed] {
            assert_eq!(allowed(&extractor, Some(&access), permission), Err(Denied));
        }
    }

    #[test]
    fn an_unknown_principal_is_covered_for_nothing() {
        let caller = caller([(Permission::Read, Kinds::Every)]);
        let nothing = allowed(&caller, None, Permission::Read).expect("no grants");
        assert!(!nothing.covers(&name("Page"), &name("public")));
        assert!(nothing.is_empty());
        // A kind without a label covers nothing either.
        let kind = access(&[(Permission::Read, Target::Kind(name("Page")))]);
        let kind = allowed(&caller, Some(&kind), Permission::Read).expect("one grant");
        assert!(kind.is_empty());
        let tenant = access(&[(Permission::Read, Target::Tenant)]);
        let tenant = allowed(&caller, Some(&tenant), Permission::Read).expect("reader");
        assert!(!tenant.is_empty());
    }

    #[test]
    fn a_disabled_principal_or_revoked_credential_is_denied() {
        let caller = caller([(Permission::Read, Kinds::Every)]);
        let mut disabled = access(&[(Permission::Read, Target::Tenant)]);
        let mut revoked = disabled.clone();
        disabled.disabled = true;
        let credential = IssuedCredential {
            scopes: caller.principal.scopes.clone(),
            expires: UNIX_EPOCH,
            revoked: true,
            fingerprint: None,
        };
        revoked.credentials.insert(CREDENTIAL, credential);
        for access in [disabled, revoked] {
            assert_eq!(
                allowed(&caller, Some(&access), Permission::Read),
                Err(Denied)
            );
        }
    }
}
