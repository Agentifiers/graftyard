//! M7-WP3's per-tenant App keys (`design/AGENT-LAYER.md`, "Deployment modes", controller row and "Failure modes",
//! controller bad-deploy; `decisions/DECISIONS.md`, "`tenant-app-keys`"). In managed mode a cell runs one
//! `graftyard-agent` and one `graftyard-workspace` App for every tenant, and each tenant's installations take JWTs
//! of that tenant's key only, so the controller holds no key that mints for another tenant.
//!
//! Format 0x12.23: `AuthzOp::SetTenantAppKey`, the operator's, on the tenant's own chain (the org, and
//! `<org>-agents`), writes `AuthzEvent::TenantAppKey`: the `AppKey` this owner's installations of `app` verify against,
//! or `None` to drop it. The rows are a trailing part of `LegacyRows`, so a fold that holds none keeps its bytes.
//!
//! `installation_keys` is the rule the edge applies when it reads an installation's owner: with a tenant key for the
//! App, that key alone; without one, the record's keys, unless the install is managed and the App is a
//! `GraftyardRun` App, where an owner with no tenant key takes no JWT at all.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::apps::{AppId, AppKey, AppRecord};

/// The owner's tenant App keys, by App.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantKeys {
    pub keys: BTreeMap<AppId, AppKey>,
}

/// The keys a JWT of `app` must verify against to reach an installation of the owner whose tenant key for it is
/// `tenant`. A tenant key replaces the record's keys; under managed mode a `GraftyardRun` App's installation on an
/// owner with no tenant key has none, so the cell's own App key reaches no tenant.
pub fn installation_keys(record: &AppRecord, tenant: Option<&AppKey>, managed_run: bool) -> AppRecord {
    let keys = match (tenant, managed_run) {
        (Some(k), _) => smallvec::smallvec![k.clone()],
        (None, true) => smallvec::SmallVec::new(),
        (None, false) => record.keys.clone(),
    };
    AppRecord { keys, ..record.clone() }
}
