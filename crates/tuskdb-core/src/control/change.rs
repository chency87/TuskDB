//! The rules of one catalog change, over the current definitions and the account and
//! credential it concerns.

use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use serde_json::Value;
use tuskdb_common::model::{
    CredentialId, GrantId, Kinds, Name, Permission, PrincipalId, PrincipalKind, RelationType,
    Scopes, TenantId,
};
use tuskdb_common::schema::Checker;
use tuskdb_contracts::v1::{self, CatalogChange, ErrorKind, change_catalog_request::Change};
use tuskdb_security::auth::{Credential, Secret, issue};
use tuskdb_security::policy::{Access, Account, Grant, IssuedCredential, Target};
use tuskdb_store::model::{Catalog, KindDefinition, RelationDefinition, SchemaMode, Strength};
use uuid::Uuid;

use crate::commit::DEFAULT_LABEL;
use crate::failure::Failure;
use crate::wire::{json, object};

/// The interface TuskDB itself knows. An entry of a kind that has it can hold revisions.
const SOURCE: &str = "Source";

/// Names the kind of the entries that capture creates.
pub(crate) const SOURCE_KIND: &str = "capture.source_kind";

/// What a change starts from, and where its new IDs and keys come from.
pub(super) struct Context<'a> {
    pub tenant: TenantId,
    pub catalog: &'a Catalog,
    /// The account that [subject] names, with the credential.
    pub access: Option<Access>,
    pub now: SystemTime,
    pub ids: &'a (dyn Fn() -> Uuid + Sync),
    pub secrets: &'a (dyn Fn() -> Secret + Sync),
}

/// The result of a change.
#[derive(Default)]
pub(super) struct Edit {
    /// The next version of the definitions. Absent if only access changed.
    pub catalog: Option<Catalog>,
    pub account: Option<(PrincipalId, Account)>,
    pub credential: Option<(PrincipalId, CredentialId, IssuedCredential)>,
    pub assigned: Option<Uuid>,
    /// A new key, to be shown once.
    pub key: Option<Credential>,
    /// A label that has to be unused.
    pub unused: Option<Name>,
    /// Names the version of the definitions after the change.
    pub event: CatalogChange,
}

impl Edit {
    /// An empty change that leaves the definitions as they are in `catalog`.
    fn of(catalog: &Catalog) -> Self {
        let mut edit = Self::default();
        edit.event.version = catalog.version.0;
        edit
    }
}

fn invalid(hint: impl Into<String>) -> Failure {
    Failure::from(ErrorKind::InvalidUpdate).hint(hint)
}

fn unknown(what: &str, name: &str) -> Failure {
    Failure::from(ErrorKind::NotFound).hint(format!("unknown {what} {name:?}"))
}

fn named(text: &str) -> Result<Name, Failure> {
    Name::new(text).map_err(|error| invalid(format!("a name {error}")))
}

fn id(what: &str, text: &str) -> Result<Uuid, Failure> {
    text.parse().map_err(|_| unknown(what, text))
}

/// Return the principal whose account a change needs to know, and which of its credentials.
pub(super) fn subject(
    change: &Change,
) -> Result<Option<(PrincipalId, Option<CredentialId>)>, Failure> {
    let text = match change {
        Change::DisablePrincipal(principal) => principal,
        Change::IssueCredential(issue) => &issue.principal_id,
        Change::RevokeCredential(revoke) => &revoke.principal_id,
        Change::Grant(grant) => &grant.principal_id,
        Change::RevokeGrant(revoke) => &revoke.principal_id,
        _ => return Ok(None),
    };
    let principal = PrincipalId(id("principal", text)?);
    let credential = match change {
        Change::RevokeCredential(revoke) => {
            Some(CredentialId(id("credential", &revoke.credential_id)?))
        }
        _ => None,
    };
    Ok(Some((principal, credential)))
}

/// Whether a change is to the definitions, which have versions. The others change the access
/// of one account.
pub(super) fn defines(change: &Change) -> bool {
    match change {
        Change::DefineLabel(_)
        | Change::RetireLabel(_)
        | Change::DefineKind(_)
        | Change::DefineRelation(_)
        | Change::RetireRelation(_)
        | Change::DefineSpace(_)
        | Change::RetireSpace(_)
        | Change::SetSetting(_) => true,
        Change::CreatePrincipal(_)
        | Change::DisablePrincipal(_)
        | Change::IssueCredential(_)
        | Change::RevokeCredential(_)
        | Change::Grant(_)
        | Change::RevokeGrant(_) => false,
    }
}

/// Apply one change.
pub(super) fn apply(change: Change, context: Context<'_>) -> Result<Edit, Failure> {
    if defines(&change) {
        define(change, context.catalog)
    } else {
        give_access(change, context)
    }
}

/// Change the access of one account. Writers read it under the head lock, so it takes effect
/// without a new version of the definitions.
fn give_access(change: Change, context: Context<'_>) -> Result<Edit, Failure> {
    let catalog = context.catalog;
    let mut edit = Edit::of(catalog);
    let subject = match (subject(&change)?, change) {
        (None, Change::CreatePrincipal(create)) => {
            let subject = PrincipalId((context.ids)());
            edit.assigned = Some(subject.0);
            edit.account = Some((subject, account(named(&create.display_name)?)));
            subject
        }
        (Some((subject, _)), change) => {
            let access = context.access.clone();
            let access = access.ok_or_else(|| unknown("principal", &subject.0.to_string()))?;
            let mut account = access.account;
            match change {
                Change::DisablePrincipal(_) => {
                    account.disabled = true;
                    edit.account = Some((subject, account));
                }
                Change::IssueCredential(request) => {
                    let scopes = scopes(request.permissions, catalog)?;
                    let expires = instant(request.expires_at, context.now)?;
                    add_key(&context, subject, &mut edit, scopes, expires);
                }
                Change::RevokeCredential(revoke) => {
                    let credential = CredentialId(id("credential", &revoke.credential_id)?);
                    let mut issued = access
                        .credential
                        .ok_or_else(|| unknown("credential", &revoke.credential_id))?;
                    issued.revoked = true;
                    edit.credential = Some((subject, credential, issued));
                }
                Change::Grant(request) => {
                    let grant = Grant {
                        permission: permission(&request.permission)?,
                        target: target(&request, catalog)?,
                    };
                    let id = GrantId((context.ids)());
                    account.grants.insert(id, grant);
                    edit.account = Some((subject, account));
                    edit.assigned = Some(id.0);
                }
                Change::RevokeGrant(revoke) => {
                    let grant = GrantId(id("grant", &revoke.grant_id)?);
                    let removed = account.grants.remove(&grant);
                    removed.ok_or_else(|| unknown("grant", &revoke.grant_id))?;
                    edit.account = Some((subject, account));
                }
                _ => return Err(ErrorKind::Internal.into()),
            }
            subject
        }
        (None, _) => return Err(ErrorKind::Internal.into()),
    };
    edit.event.grants.push(subject.0.to_string());
    Ok(edit)
}

/// Make the next version of the definitions.
fn define(change: Change, current: &Catalog) -> Result<Edit, Failure> {
    let mut catalog = current.clone();
    catalog.version.0 += 1;
    let mut edit = Edit::of(&catalog);
    match change {
        Change::DefineLabel(label) => {
            let label = named(&label)?;
            // Defining a retired label again brings it back.
            let known = catalog.labels.insert(label.clone(), false);
            if known == Some(false) || label.as_str() == DEFAULT_LABEL {
                return Err(ErrorKind::NameTaken.into());
            }
            edit.event.access_labels.push(label.as_str().to_owned());
        }
        Change::RetireLabel(text) => {
            let label = named(&text)?;
            let known = catalog.labels.get_mut(&label);
            *known.ok_or_else(|| unknown("access label", &text))? = true;
            edit.event.access_labels.push(text);
            edit.unused = Some(label);
        }
        Change::DefineKind(kind) => {
            edit.event.schemas.push(kind.kind.clone());
            define_kind(&mut catalog, kind)?;
        }
        Change::DefineRelation(relation) => {
            edit.event.relation_types.push(relation.name.clone());
            define_relation(&mut catalog, relation)?;
        }
        Change::RetireRelation(text) => {
            let known = catalog.relations.get_mut(&RelationType(named(&text)?));
            known
                .ok_or_else(|| unknown("relation type", &text))?
                .retired = true;
            edit.event.relation_types.push(text);
        }
        Change::SetSetting(setting) => {
            let value = json(setting.value.unwrap_or_default())?;
            let name = setting_name(&setting.name)?;
            check_setting(&catalog, &value)?;
            catalog.settings.insert(name, value);
            edit.event.settings.push(setting.name);
        }
        Change::DefineSpace(_) | Change::RetireSpace(_) => {
            return Err(ErrorKind::UnsupportedUpdate.into());
        }
        _ => return Err(ErrorKind::Internal.into()),
    }
    edit.catalog = Some(catalog);
    Ok(edit)
}

/// A new account. It can do nothing until it gets a grant and a key.
fn account(display_name: Name) -> Account {
    Account {
        kind: PrincipalKind::Account,
        display_name: display_name.as_str().to_owned(),
        disabled: false,
        grants: BTreeMap::new(),
    }
}

/// Make an account the administrator of its tenant and give it a key for just that. The
/// account is created if it is new and opened again if it was closed. It can grant itself
/// or others more.
pub(super) fn administrator(
    context: &Context<'_>,
    principal: PrincipalId,
    expires: SystemTime,
) -> Result<Edit, Failure> {
    let mut account = match &context.access {
        Some(access) => access.account.clone(),
        None => account(named("Administrator")?),
    };
    account.disabled = false;
    let whole = Grant {
        permission: Permission::Admin,
        target: Target::Tenant,
    };
    if !account.grants.values().any(|grant| *grant == whole) {
        account.grants.insert(GrantId((context.ids)()), whole);
    }
    let scopes = Scopes([(Permission::Admin, Kinds::Every)].into());
    let mut edit = Edit::of(context.catalog);
    add_key(context, principal, &mut edit, scopes, expires);
    edit.event.grants.push(principal.0.to_string());
    edit.account = Some((principal, account));
    Ok(edit)
}

fn add_key(
    context: &Context<'_>,
    principal: PrincipalId,
    edit: &mut Edit,
    scopes: Scopes,
    expires: SystemTime,
) {
    let credential = CredentialId((context.ids)());
    let secret = (context.secrets)();
    let (key, fingerprint) = issue(context.tenant, principal, credential, &secret);
    let issued = IssuedCredential {
        scopes,
        expires,
        revoked: false,
        fingerprint: Some(fingerprint),
    };
    edit.credential = Some((principal, credential, issued));
    edit.assigned = Some(credential.0);
    edit.key = Some(key);
}

/// Read an expiry that lies in the future.
pub(super) fn instant(
    time: Option<pbjson_types::Timestamp>,
    now: SystemTime,
) -> Result<SystemTime, Failure> {
    let time = time.and_then(|time| {
        let seconds = std::time::Duration::from_secs(time.seconds.try_into().ok()?);
        let nanos = std::time::Duration::from_nanos(time.nanos.try_into().ok()?);
        SystemTime::UNIX_EPOCH
            .checked_add(seconds)?
            .checked_add(nanos)
    });
    time.filter(|time| *time > now)
        .ok_or_else(|| invalid("the expiry must be in the future"))
}

fn permission(text: &str) -> Result<Permission, Failure> {
    serde_json::from_value(text.into()).map_err(|_| invalid(format!("no permission {text:?}")))
}

fn scopes(requested: Vec<v1::CredentialPermission>, catalog: &Catalog) -> Result<Scopes, Failure> {
    let mut scopes = BTreeMap::new();
    for requested in requested {
        let kinds = match requested.kinds.is_empty() {
            true => Kinds::Every,
            false => Kinds::Only(kinds(requested.kinds, catalog)?),
        };
        if scopes
            .insert(permission(&requested.permission)?, kinds)
            .is_some()
        {
            return Err(invalid("a permission is listed twice"));
        }
    }
    if scopes.is_empty() {
        return Err(invalid("a credential needs at least one permission"));
    }
    Ok(Scopes(scopes))
}

/// Names of registered kinds.
fn kinds(names: Vec<String>, catalog: &Catalog) -> Result<BTreeSet<Name>, Failure> {
    let known = |text: String| {
        let kind = named(&text)?;
        let known = catalog.kinds.contains_key(&kind);
        known.then_some(kind).ok_or_else(|| unknown("kind", &text))
    };
    names.into_iter().map(known).collect()
}

fn target(grant: &v1::Grant, catalog: &Catalog) -> Result<Target, Failure> {
    let (kind, label) = (grant.kind.as_deref(), grant.access_label.as_deref());
    match (grant.tenant, kind.is_some() || label.is_some()) {
        (true, false) => return Ok(Target::Tenant),
        (false, true) => {}
        _ => {
            let hint = "a grant is on the tenant, or on a kind, an access label or both";
            return Err(invalid(hint));
        }
    }
    let kind = kind.map(|text| {
        let kind = named(text)?;
        let known = catalog.kinds.contains_key(&kind);
        known.then_some(kind).ok_or_else(|| unknown("kind", text))
    });
    // A grant that does not mention labels never opens what is labelled.
    let text = label.unwrap_or(DEFAULT_LABEL);
    let label = named(text)?;
    if !catalog.labels.contains_key(&label) && text != DEFAULT_LABEL {
        return Err(unknown("access label", text));
    }
    Ok(Target::Entries {
        kind: kind.transpose()?,
        label,
    })
}

/// Register a kind or replace its definition. Stored entries keep the old one until they
/// are next written.
fn define_kind(catalog: &mut Catalog, kind: v1::KindSchema) -> Result<(), Failure> {
    let schema = Value::Object(object(kind.schema.unwrap_or_default())?);
    Checker::new(&schema).map_err(|error| invalid(error.to_string()))?;
    let mode = match kind.mode.as_str() {
        "off" => SchemaMode::Off,
        "warn" => SchemaMode::Warn,
        "enforce" => SchemaMode::Enforce,
        _ => return Err(invalid("mode is off, warn or enforce")),
    };
    if let Some(other) = kind.interfaces.iter().find(|name| *name != SOURCE) {
        return Err(unknown("interface", other));
    }
    let interfaces = kind.interfaces.iter().map(|text| named(text));
    let name = named(&kind.kind)?;
    let version = catalog.kinds.get(&name).map_or(0, |known| known.version);
    let definition = KindDefinition {
        version: version + 1,
        schema,
        interfaces: interfaces.collect::<Result<_, _>>()?,
        mode,
    };
    catalog.kinds.insert(name, definition);
    Ok(())
}

fn define_relation(catalog: &mut Catalog, relation: v1::RelationType) -> Result<(), Failure> {
    let ends = |names: Vec<String>| {
        if names.is_empty() {
            return Err(invalid("a relation type needs the kinds of both ends"));
        }
        kinds(names, catalog)
    };
    let (from_kinds, to_kinds) = (ends(relation.from_kinds)?, ends(relation.to_kinds)?);
    let strength = match relation.strength.as_str() {
        "strong" => Strength::Strong,
        "weak" => Strength::Weak,
        _ => return Err(invalid("strength is strong or weak")),
    };
    let name = RelationType(named(&relation.name)?);
    let known = catalog.relations.get(&name);
    // The ends of stored relations are in the order that this flag asks for.
    if known.is_some_and(|known| known.symmetric != relation.symmetric) {
        return Err(invalid(
            "a relation type cannot change whether it is symmetric",
        ));
    }
    let definition = RelationDefinition {
        version: known.map_or(0, |known| known.version) + 1,
        from_kinds,
        to_kinds,
        strength,
        symmetric: relation.symmetric,
        inverse: relation.inverse_display_name,
        retired: false,
    };
    catalog.relations.insert(name, definition);
    Ok(())
}

/// Return the name of a declared setting.
pub(super) fn setting_name(text: &str) -> Result<Name, Failure> {
    if text == SOURCE_KIND {
        named(text)
    } else {
        Err(unknown("setting", text))
    }
}

/// Whether entries of a kind can hold revisions.
pub(crate) fn holds_revisions(kind: &KindDefinition) -> bool {
    kind.interfaces.iter().any(|name| name.as_str() == SOURCE)
}

/// Captured files need a kind whose entries can hold revisions.
fn check_setting(catalog: &Catalog, value: &Value) -> Result<(), Failure> {
    let kind = value
        .as_str()
        .ok_or_else(|| invalid("the setting is the name of a kind"))?;
    let known = catalog.kinds.get(&named(kind)?);
    let known = known.ok_or_else(|| unknown("kind", kind))?;
    if holds_revisions(known) {
        Ok(())
    } else {
        Err(invalid(format!(
            "kind {kind:?} does not have the interface {SOURCE}"
        )))
    }
}
