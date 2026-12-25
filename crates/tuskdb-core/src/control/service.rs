//! Decide control changes under the head lock of the tenant they concern.

use std::sync::Arc;
use std::time::SystemTime;

use secrecy::ExposeSecret;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    Caller, CommitId, CommitRef, CredentialId, Deadline, Name, Permission, PrincipalId, Seq,
    TenantId,
};
use tuskdb_contracts::v1::{
    self, ChangeCatalogRequest, ChangeCatalogResponse, ErrorKind, Event, GetSettingRequest,
    GetSettingResponse, IssueAdminKey, ManageTenantRequest, ManageTenantResponse, event,
    manage_tenant_request::Action,
};
use tuskdb_security::auth::{AccessReader, Credential, Secret};
use tuskdb_security::policy::{Access, Allowed, allowed};
use tuskdb_store::model::{
    Catalog, CatalogVersion, CommitRecord, IdempotencyKey, ResultId, RowChange, StoredOutcome,
    Tenant, TenantState,
};
use tuskdb_store::traits::{CatalogStore, CommitTx, MetadataStore};
use uuid::Uuid;

use super::change::{self, Context, Edit};
use crate::failure::{Failure, Reply};
use crate::guard::Permit;
use crate::history::{ATTEMPTS, digest, stage};

/// The account that `operator-key` issues keys for.
const OPERATOR: PrincipalId = PrincipalId(Uuid::nil());

/// Changes tenants and catalogs. It keeps no state between calls.
pub struct Service<M, C, G, S> {
    store: Arc<M>,
    clock: C,
    ids: G,
    secrets: S,
}

/// Who a commit is by, and the request it answers.
struct Origin {
    principal: PrincipalId,
    credential: CredentialId,
    key: Name,
    hash: [u8; 32],
}

impl Origin {
    fn of(caller: &Caller, key: Name, hash: [u8; 32]) -> Self {
        Self {
            principal: caller.principal.id,
            credential: caller.credential,
            key,
            hash,
        }
    }

    fn key(&self) -> IdempotencyKey {
        IdempotencyKey {
            requester: self.principal,
            name: self.key.clone(),
        }
    }

    /// Return the earlier outcome of the same request, if there is one.
    async fn replay(&self, tx: &mut impl CommitTx) -> Result<Option<StoredOutcome>, Failure> {
        match tx.prior_outcome(&self.key()).await? {
            Some(outcome) if outcome.request_hash != self.hash => {
                Err(ErrorKind::IdempotencyMismatch.into())
            }
            outcome => Ok(outcome),
        }
    }
}

fn key(text: String) -> Result<Name, Failure> {
    let missing = "idempotency_key is required";
    Name::new(text).map_err(|_| Failure::from(ErrorKind::InvalidUpdate).hint(missing))
}

/// Administration is of a whole tenant, so a narrower grant or key does not count.
fn authorize(caller: &Caller, access: Option<&Access>) -> Result<(), Failure> {
    match allowed(caller, access, Permission::Admin)? {
        Allowed::EveryLabel(None) => Ok(()),
        _ => Err(ErrorKind::PermissionDenied.into()),
    }
}

impl<M, C, G, S> Service<M, C, G, S>
where
    M: MetadataStore + CatalogStore + AccessReader,
    C: Clock,
    G: Fn() -> Uuid + Send + Sync + 'static,
    S: Fn() -> Secret + Send + Sync + 'static,
{
    /// Build the service.
    ///
    /// # Arguments
    ///
    /// * `store` - Metadata provider.
    /// * `clock` - The clock the provider uses.
    /// * `ids` - Source of unique IDs.
    /// * `secrets` - Fresh output of a cryptographic random generator.
    pub fn new(store: Arc<M>, clock: C, ids: G, secrets: S) -> Self {
        Self {
            store,
            clock,
            ids,
            secrets,
        }
    }

    /// Change one definition, account, key or grant of the caller's tenant.
    ///
    /// # Errors
    ///
    /// Returns PermissionDenied for a caller that does not administer the whole tenant,
    /// NotFound for a name or ID that is not registered, and InvalidUpdate or NameTaken
    /// for a change that breaks a rule. Nothing was changed in any of these cases.
    pub fn change_catalog(
        &self,
        permit: Permit<ChangeCatalogRequest>,
        d: Deadline,
    ) -> impl Reply<ChangeCatalogResponse> {
        async move {
            let (caller, mut request) = permit.into_parts();
            let key = key(std::mem::take(&mut request.idempotency_key))?;
            let origin = Origin::of(&caller, key, digest("change_catalog", &request)?);
            let change = request.change.ok_or(ErrorKind::UnsupportedUpdate)?;
            let subject = change::subject(&change);
            for _ in 0..ATTEMPTS {
                let catalog = self.store.catalog(caller.tenant, d).await?;
                let mut tx = self.store.begin(caller.tenant, d).await?;
                let head = tx.lock_head().await?;
                let access = tx.access(caller.principal.id, Some(caller.credential));
                let access = access.await?;
                authorize(&caller, access.as_ref())?;
                if let Some(outcome) = origin.replay(&mut tx).await? {
                    return replayed(&mut tx, &outcome, change::defines(&change)).await;
                }
                if tx.catalog_version().await? != catalog.version {
                    continue;
                }
                let access = match subject.clone()? {
                    Some((principal, credential)) => tx.access(principal, credential).await?,
                    None => None,
                };
                let context = self.context(caller.tenant, &catalog, access);
                let edit = change::apply(change.clone(), context)?;
                if let Some(label) = &edit.unused
                    && tx.label_used(label).await?
                {
                    let failure = Failure::from(ErrorKind::InvalidUpdate);
                    return Err(failure.hint("an entry has this label"));
                }
                let response = ChangeCatalogResponse {
                    catalog_version: edit.event.version,
                    assigned_id: edit.assigned.map(|id| id.to_string()),
                    issued_credential: edit.key.as_ref().map(reveal),
                    commit: None,
                };
                let at = self
                    .publish(
                        tx,
                        caller.tenant,
                        (head, catalog.version),
                        &origin,
                        (edit, Vec::new()),
                    )
                    .await?;
                return Ok(ChangeCatalogResponse {
                    commit: Some(position(at)),
                    ..response
                });
            }
            Err(ErrorKind::Overloaded.into())
        }
    }

    /// Read a declared setting of the caller's tenant. One that was never set has no value.
    ///
    /// # Errors
    ///
    /// Returns NotFound for a name that is not declared.
    pub fn get_setting(
        &self,
        permit: Permit<GetSettingRequest>,
        d: Deadline,
    ) -> impl Reply<GetSettingResponse> {
        async move {
            let (caller, request) = permit.into_parts();
            let (principal, credential) = (caller.principal.id, caller.credential);
            let access = self.store.access(caller.tenant, principal, credential, d);
            authorize(&caller, access.await?.as_ref())?;
            let name = change::setting_name(&request.name)?;
            let catalog = self.store.catalog(caller.tenant, d).await?;
            let value = catalog.settings.get(&name).cloned();
            let value = value.map(serde_json::from_value).transpose();
            Ok(GetSettingResponse {
                setting: Some(v1::Setting {
                    name: request.name,
                    value: value.map_err(|_| ErrorKind::Internal)?,
                }),
                catalog_version: catalog.version.0,
            })
        }
    }

    /// Create, suspend, resume or delete a tenant, or open another administrator account in
    /// it, for the operator.
    ///
    /// The answer that creates a tenant is the only one with its administrator's key. If
    /// it is lost, delete the tenant, which is still empty, and create another.
    ///
    /// # Errors
    ///
    /// Returns NameTaken for a name in use, NotFound for an unknown tenant, and
    /// InvalidUpdate for the operator's own tenant or one that is being deleted.
    pub fn manage_tenant(
        &self,
        permit: Permit<ManageTenantRequest>,
        d: Deadline,
    ) -> impl Reply<ManageTenantResponse> {
        async move {
            let (caller, mut request) = permit.into_parts();
            let key = key(std::mem::take(&mut request.idempotency_key))?;
            let origin = Origin::of(&caller, key, digest("manage_tenant", &request)?);
            let action = request.action.ok_or(ErrorKind::UnsupportedUpdate)?;
            let (state, expires) = match &action {
                Action::Create(create) => {
                    let expires = create.admin_key_expires_at;
                    let expires = change::instant(expires, self.clock.wall_time())?;
                    (Some(TenantState::Active), Some(expires))
                }
                Action::IssueAdminKey(issue) => {
                    let expires = issue.admin_key_expires_at;
                    (
                        None,
                        Some(change::instant(expires, self.clock.wall_time())?),
                    )
                }
                Action::Suspend(_) => (Some(TenantState::Suspended), None),
                Action::Resume(_) => (Some(TenantState::Active), None),
                Action::Delete(_) => (Some(TenantState::Deleting), None),
            };
            let (tenant, state) = self
                .record_tenant(&caller, &origin, action, state, d)
                .await?;
            // A retry after an interruption completes what is missing.
            let key = match expires {
                Some(expires) => self.add_administrator(tenant, &origin, expires, d).await?,
                None => None,
            };
            Ok(ManageTenantResponse {
                tenant_id: tenant.0.to_string(),
                state: state.as_str().to_owned(),
                admin_key: key.as_ref().map(reveal),
            })
        }
    }

    /// Issue a key of the operator's account, creating the account on first use. Only a
    /// command on the server itself may call this. It checks no credential.
    ///
    /// # Errors
    ///
    /// Returns InvalidUpdate for an expiry that is not in the future.
    pub fn operator_key(&self, expires: SystemTime, d: Deadline) -> impl Reply<Credential> {
        async move {
            if expires <= self.clock.wall_time() {
                return Err(ErrorKind::InvalidUpdate.into());
            }
            let origin = Origin {
                principal: OPERATOR,
                credential: CredentialId(Uuid::nil()),
                key: key((self.ids)().to_string())?,
                hash: [0; 32],
            };
            for _ in 0..ATTEMPTS {
                let catalog = self.store.catalog(TenantId::OPERATOR, d).await?;
                let mut tx = self.store.begin(TenantId::OPERATOR, d).await?;
                let head = tx.lock_head().await?;
                if tx.catalog_version().await? != catalog.version {
                    continue;
                }
                let access = tx.access(OPERATOR, None).await?;
                let first = access.is_none();
                let context = self.context(TenantId::OPERATOR, &catalog, access);
                let mut edit = change::administrator(&context, OPERATOR, expires)?;
                let key = edit.key.take().ok_or(ErrorKind::Internal)?;
                let mut changes = Vec::new();
                if first {
                    let own = Tenant {
                        name: Name::new("operator").map_err(|_| ErrorKind::Internal)?,
                        state: TenantState::Active,
                    };
                    changes.push(RowChange::Tenant(TenantId::OPERATOR, own));
                }
                let position = (head, catalog.version);
                self.publish(tx, TenantId::OPERATOR, position, &origin, (edit, changes))
                    .await?;
                return Ok(key);
            }
            Err(ErrorKind::Overloaded.into())
        }
    }

    /// Commit a tenant's new state to the operator's list. Without one it stays as it is.
    /// Returns the tenant with the state that the answer names.
    async fn record_tenant(
        &self,
        caller: &Caller,
        origin: &Origin,
        action: Action,
        state: Option<TenantState>,
        d: Deadline,
    ) -> Result<(TenantId, TenantState), Failure> {
        let mut tx = self.store.begin(caller.tenant, d).await?;
        let head = tx.lock_head().await?;
        let access = tx.access(caller.principal.id, Some(caller.credential));
        let access = access.await?;
        authorize(caller, access.as_ref())?;
        if let Some(outcome) = origin.replay(&mut tx).await? {
            let result = outcome.results.first().ok_or(ErrorKind::Internal)?;
            let id = TenantId(result.id);
            let known = tx.tenant(id).await?.ok_or(ErrorKind::Internal)?;
            return Ok((id, state.unwrap_or(known.state)));
        }
        let (id, tenant) = match action {
            Action::Create(create) => {
                let name = Name::new(create.name).map_err(|error| {
                    Failure::from(ErrorKind::InvalidUpdate).hint(format!("a name {error}"))
                })?;
                if tx.tenant_named(&name).await?.is_some() {
                    return Err(ErrorKind::NameTaken.into());
                }
                let state = TenantState::Active;
                (TenantId((self.ids)()), Tenant { name, state })
            }
            Action::Suspend(id)
            | Action::Resume(id)
            | Action::Delete(id)
            | Action::IssueAdminKey(IssueAdminKey { tenant_id: id, .. }) => {
                let id = TenantId(id.parse().map_err(|_| ErrorKind::NotFound)?);
                let known = tx.tenant(id).await?.ok_or(ErrorKind::NotFound)?;
                if id == TenantId::OPERATOR || known.state == TenantState::Deleting {
                    return Err(ErrorKind::InvalidUpdate.into());
                }
                let state = state.unwrap_or(known.state);
                (id, Tenant { state, ..known })
            }
        };
        let catalog = tx.catalog_version().await?;
        let state = tenant.state;
        let changes = vec![RowChange::Tenant(id, tenant)];
        let content = (changes, Some(id.0), vec![]);
        self.write(tx, caller.tenant, (head, catalog), origin, content)
            .await?;
        Ok((id, state))
    }

    /// Open an administrator account in a tenant, in a commit of that tenant. For a new
    /// tenant it is the first one. Returns None if this request already did it. A tenant can
    /// have been deleted since the request was recorded, and then gets no account.
    async fn add_administrator(
        &self,
        tenant: TenantId,
        origin: &Origin,
        expires: SystemTime,
        d: Deadline,
    ) -> Result<Option<Credential>, Failure> {
        for _ in 0..ATTEMPTS {
            let catalog = self.store.catalog(tenant, d).await?;
            let mut tx = self.store.begin(tenant, d).await?;
            let head = tx.lock_head().await?;
            if origin.replay(&mut tx).await?.is_some() {
                return Ok(None);
            }
            let known = tx.listed().await?.ok_or(ErrorKind::Internal)?;
            if known.state == TenantState::Deleting {
                return Err(ErrorKind::InvalidUpdate.into());
            }
            if tx.catalog_version().await? != catalog.version {
                continue;
            }
            let principal = PrincipalId((self.ids)());
            let context = self.context(tenant, &catalog, None);
            let mut edit = change::administrator(&context, principal, expires)?;
            let key = edit.key.take();
            let position = (head, catalog.version);
            self.publish(tx, tenant, position, origin, (edit, Vec::new()))
                .await?;
            return Ok(key);
        }
        Err(ErrorKind::Overloaded.into())
    }

    fn context<'a>(
        &'a self,
        tenant: TenantId,
        catalog: &'a Catalog,
        access: Option<Access>,
    ) -> Context<'a> {
        Context {
            tenant,
            catalog,
            access,
            now: self.clock.wall_time(),
            ids: &self.ids,
            secrets: &self.secrets,
        }
    }

    async fn publish(
        &self,
        tx: M::Tx,
        tenant: TenantId,
        position: (Seq, CatalogVersion),
        origin: &Origin,
        (edit, mut changes): (Edit, Vec<RowChange>),
    ) -> Result<CommitRef, Failure> {
        if let Some(catalog) = edit.catalog {
            changes.push(RowChange::Catalog(Arc::new(catalog)));
        }
        if let Some((principal, account)) = edit.account {
            changes.push(RowChange::Account(principal, Arc::new(account)));
        }
        if let Some((principal, credential, issued)) = edit.credential {
            let issued = Arc::new(issued);
            changes.push(RowChange::Credential(principal, credential, issued));
        }
        let event = Event {
            kind: Some(event::Kind::CatalogChanged(edit.event)),
        };
        let content = (changes, edit.assigned, vec![event]);
        self.write(tx, tenant, position, origin, content).await
    }

    async fn write(
        &self,
        mut tx: M::Tx,
        tenant: TenantId,
        (head, catalog): (Seq, CatalogVersion),
        origin: &Origin,
        (changes, assigned, events): (Vec<RowChange>, Option<Uuid>, Vec<Event>),
    ) -> Result<CommitRef, Failure> {
        let at = CommitRef {
            seq: Seq(head.0.checked_add(1).ok_or(ErrorKind::Internal)?),
            id: CommitId((self.ids)()),
        };
        let record = CommitRecord {
            principal: origin.principal,
            credential: origin.credential,
            session: None,
            base: head,
            seen_own: Vec::new(),
            catalog,
            created: self.clock.wall_time(),
            message: None,
            outcome: StoredOutcome {
                key: origin.key(),
                request_hash: origin.hash,
                commit: Some(at),
                base: head,
                results: assigned
                    .map(|id| ResultId {
                        id,
                        reused: false,
                        revision: None,
                    })
                    .into_iter()
                    .collect(),
            },
        };
        stage(&mut tx, tenant, &record, &changes, events).await?;
        tx.commit().await?;
        Ok(at)
    }
}

/// Answer a retry. A key is shown only by the first answer.
async fn replayed(
    tx: &mut impl CommitTx,
    outcome: &StoredOutcome,
    defines: bool,
) -> Result<ChangeCatalogResponse, Failure> {
    let at = outcome.commit.ok_or(ErrorKind::Internal)?;
    let before = tx.record_of(at.seq).await?.catalog;
    Ok(ChangeCatalogResponse {
        commit: Some(position(at)),
        catalog_version: before.0 + u64::from(defines),
        assigned_id: outcome.results.first().map(|result| result.id.to_string()),
        issued_credential: None,
    })
}

fn reveal(key: &Credential) -> String {
    key.0.expose_secret().to_owned()
}

fn position(at: CommitRef) -> v1::CommitRef {
    v1::CommitRef {
        seq: at.seq.0,
        id: at.id.0.to_string(),
    }
}
