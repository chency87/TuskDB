//! The one place that decides permissions, for every operation. The rules are pure. A provider
//! evaluates them on the access row of its own transaction, so a revocation cannot fall
//! between the check and the operation, and applies a read result inside its queries.

use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use tuskdb_common::model::{Caller, GrantId, Kinds, Name, Permission, PrincipalKind, Scopes};

/// What one grant covers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Every kind and every label.
    Tenant,
    /// Entries of one kind, or of every kind, with one current label.
    Entries {
        /// The kind, or None for every kind.
        kind: Option<Name>,
        /// The label.
        label: Name,
    },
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
pub struct Fingerprint(#[serde(with = "tuskdb_common::base64")] pub [u8; 32]);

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

/// One principal with its current grants. Only the latest value matters, even for old
/// commits. Its credentials are stored apart, so their number does not matter here.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Account or internal process.
    pub kind: PrincipalKind,
    /// Name shown to administrators.
    pub display_name: String,
    /// A disabled principal can do nothing.
    pub disabled: bool,
    /// Current grants by ID.
    pub grants: BTreeMap<GrantId, Grant>,
}

/// What a caller's rights are decided from: its account and the credential it presented.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Access {
    /// The account.
    pub account: Account,
    /// The account's credential that was asked for. An external authenticator's is absent
    /// unless it was revoked here.
    pub credential: Option<IssuedCredential>,
}

impl Access {
    /// Whether the account is closed or the credential was revoked, so that nothing is
    /// allowed.
    pub fn is_barred(&self) -> bool {
        self.account.disabled
            || self
                .credential
                .as_ref()
                .is_some_and(|issued| issued.revoked)
    }
}

/// The caller is not permitted to perform the operation.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("access denied")]
pub struct Denied;

/// Entries that a permission covers, by current kind and label. The kinds are those within
/// the credential's scope, or None for every kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allowed<'a> {
    /// These kinds with any label.
    EveryLabel(Option<BTreeSet<&'a Name>>),
    /// The kinds that go with each label. No set of kinds is empty.
    Labels(BTreeMap<&'a Name, Option<BTreeSet<&'a Name>>>),
}

impl Allowed<'_> {
    /// Return whether an entry of this kind and current label is covered.
    pub fn covers(&self, kind: &Name, label: &Name) -> bool {
        let kinds = match self {
            Self::EveryLabel(kinds) => Some(kinds),
            Self::Labels(labels) => labels.get(label),
        };
        kinds.is_some_and(|kinds| kinds.as_ref().is_none_or(|kinds| kinds.contains(kind)))
    }

    /// Return whether no entry can be covered.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::EveryLabel(kinds) => kinds.as_ref().is_some_and(BTreeSet::is_empty),
            Self::Labels(labels) => labels.is_empty(),
        }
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
/// * `access` - The current access of the caller's principal and credential, if any.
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
    if access.is_some_and(Access::is_barred) {
        return Err(Denied);
    }
    let scoped = || match scope {
        Kinds::Every => None,
        Kinds::Only(kinds) => Some(kinds.iter().collect::<BTreeSet<_>>()),
    };
    let mut labels = BTreeMap::new();
    let grants = access
        .iter()
        .flat_map(|access| access.account.grants.values());
    for grant in grants.filter(|grant| grant.permission == permission) {
        let (kind, label) = match &grant.target {
            Target::Tenant => return Ok(Allowed::EveryLabel(scoped())),
            Target::Entries { kind, label } => (kind, label),
        };
        let kinds = match (kind, scope) {
            (None, _) => scoped(),
            (Some(kind), Kinds::Only(kinds)) if !kinds.contains(kind) => continue,
            (Some(kind), _) => Some([kind].into()),
        };
        let known = labels.entry(label).or_insert_with(|| Some(BTreeSet::new()));
        match (known, kinds) {
            (Some(known), Some(kinds)) => known.extend(kinds),
            (known, _) => *known = None,
        }
    }
    labels.retain(|_, kinds| kinds.as_ref().is_none_or(|kinds| !kinds.is_empty()));
    Ok(Allowed::Labels(labels))
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use uuid::Uuid;

    use super::*;
    use tuskdb_common::model::{CredentialId, Principal, PrincipalId, TenantId};

    const CREDENTIAL: CredentialId = CredentialId(Uuid::from_u128(3));

    fn name(value: &str) -> Name {
        Name::new(value).expect("valid name")
    }

    fn on(kind: Option<&str>, label: &str) -> Target {
        Target::Entries {
            kind: kind.map(name),
            label: name(label),
        }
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
        let account = Account {
            kind: PrincipalKind::Account,
            display_name: String::new(),
            disabled: false,
            grants: grants.collect(),
        };
        Access {
            account,
            credential: None,
        }
    }

    #[test]
    fn grants_do_not_combine() {
        use Permission::Read;
        let every = caller([(Read, Kinds::Every)]);
        let some = caller([(Read, only(&["Summary", "Note"]))]);
        let access = access(&[
            (Read, on(Some("Page"), "public")),
            (Read, on(Some("Summary"), "public")),
            (Read, on(Some("Page"), "secret")),
            (Read, on(None, "team")),
            (Read, on(Some("Page"), "team")),
        ]);
        for (caller, expected) in [
            (&every, [true, true, true, false, true, true]),
            (&some, [false, true, false, false, false, true]),
        ] {
            let allowed = allowed(caller, Some(&access), Read).expect("reader");
            let covered = [
                ("Page", "public"),
                ("Summary", "public"),
                ("Page", "secret"),
                // One grant has the kind and another the label.
                ("Summary", "secret"),
                ("Page", "team"),
                ("Note", "team"),
            ];
            let covered = covered.map(|(kind, label)| allowed.covers(&name(kind), &name(label)));
            assert_eq!(covered, expected);
        }
    }

    #[test]
    fn an_entry_needs_a_granted_kind_in_scope_and_a_granted_label() {
        use Permission::Read;
        let caller = caller([(Read, only(&["Page", "Secret"]))]);
        let access = access(&[
            (Read, on(Some("Page"), "public")),
            (Read, on(Some("Summary"), "public")),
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
            [Target::Tenant, on(None, "public")],
            [on(None, "public"), Target::Tenant],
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
        let access = access(&[(Read, on(Some("Page"), "public"))]);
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
        // A grant outside the credential's scope covers nothing either.
        let narrow = self::caller([(Permission::Read, only(&["Note"]))]);
        let page = access(&[(Permission::Read, on(Some("Page"), "public"))]);
        let page = allowed(&narrow, Some(&page), Permission::Read).expect("one grant");
        assert!(page.is_empty());
        let tenant = access(&[(Permission::Read, Target::Tenant)]);
        let tenant = allowed(&caller, Some(&tenant), Permission::Read).expect("reader");
        assert!(!tenant.is_empty());
    }

    #[test]
    fn a_disabled_principal_or_revoked_credential_is_denied() {
        let caller = caller([(Permission::Read, Kinds::Every)]);
        let mut disabled = access(&[(Permission::Read, Target::Tenant)]);
        let mut revoked = disabled.clone();
        disabled.account.disabled = true;
        revoked.credential = Some(IssuedCredential {
            scopes: caller.principal.scopes.clone(),
            expires: UNIX_EPOCH,
            revoked: true,
            fingerprint: None,
        });
        for access in [disabled, revoked] {
            assert_eq!(
                allowed(&caller, Some(&access), Permission::Read),
                Err(Denied)
            );
        }
    }
}
