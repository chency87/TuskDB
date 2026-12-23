//! The control plane: tenants, and the definitions and access inside each. Every change is
//! a commit, so it is ordered with the writes it governs and names its author.
//!
//! The operator's accounts live in a tenant of their own, [TenantId::OPERATOR]. An
//! administrator there manages the other tenants. Everywhere else the same permission
//! covers only the administrator's own tenant.

mod change;
mod service;

use std::collections::BTreeSet;

use tuskdb_common::model::{Caller, Permission, TenantId};
use tuskdb_contracts::v1::{
    ChangeCatalogRequest, ErrorKind, GetSettingRequest, ManageTenantRequest,
    change_catalog_request::Change,
};

use crate::guard::{Filter, Guard, Request};

pub(crate) use change::{SOURCE_KIND, holds_revisions};
pub use service::Service;

macro_rules! admin_request {
    ($($request:ty),+) => {$(
        impl Request for $request {
            fn needs(&self) -> BTreeSet<Permission> {
                [Permission::Admin].into()
            }
        }
    )+};
}

admin_request!(ChangeCatalogRequest, GetSettingRequest, ManageTenantRequest);

/// Build the guard of `manage_tenant`: permission, then the operator's own tenant.
pub fn operator_guard() -> Guard<ManageTenantRequest> {
    Guard::default().then(FromOperator)
}

/// Build the guard of `change_catalog`: permission, then what this tenant may define.
pub fn catalog_guard() -> Guard<ChangeCatalogRequest> {
    Guard::default().then(NoEntries)
}

struct FromOperator;

impl Filter<ManageTenantRequest> for FromOperator {
    fn check(&self, caller: &Caller, _: &ManageTenantRequest) -> Result<(), ErrorKind> {
        if caller.tenant == TenantId::OPERATOR {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied)
        }
    }
}

/// The operator's tenant has accounts, keys and grants. Without kinds it can hold no entry.
struct NoEntries;

impl Filter<ChangeCatalogRequest> for NoEntries {
    fn check(&self, caller: &Caller, request: &ChangeCatalogRequest) -> Result<(), ErrorKind> {
        let accounts = matches!(
            &request.change,
            Some(
                Change::CreatePrincipal(_)
                    | Change::DisablePrincipal(_)
                    | Change::IssueCredential(_)
                    | Change::RevokeCredential(_)
                    | Change::Grant(_)
                    | Change::RevokeGrant(_)
            )
        );
        if accounts || caller.tenant != TenantId::OPERATOR {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied)
        }
    }
}
