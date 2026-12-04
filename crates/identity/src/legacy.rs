//! M7-WP6's `legacy_id` rows on an importing owner's `Authz` chain (`design/SHARED.md`, `rest:migrations`;
//! `decisions/DECISIONS.md`, "`import-accounts`"): an account, team, or repository of a `ghe-migrator` archive, by the
//! URL the archive names it by, mapped to its id on this install. `ghe-migrator` names these records by URL, not by
//! number (`source_url` in its `conflicts.csv` and `audit` lists [doc: GHES 3.17, "Migrating data to GitHub Enterprise
//! Server"]), so the URL is the legacy key; a repository's issue, comment, review and release rows key by number on
//! its own metadata tier (`graftyard_git::import::legacy_id`).
//!
//! Format 0x12.20: `AuthzOp::Legacy`, the operator's, writes one `AuthzEvent::Legacy` per row. The rows are a trailing
//! part of `ManifestRows`, so a fold that holds none keeps its bytes.

use std::collections::BTreeMap;

use graftyard_types::DbId;
use serde::{Deserialize, Serialize};

/// Rows one `Legacy` command carries, and a URL's length [guess: an archive of a few thousand accounts takes some tens
/// of commands, each well under `COMMAND_MAX`].
pub const LEGACY_ROWS_MAX: usize = 256;
pub const LEGACY_URL_MAX: usize = 512;

/// What a row maps. Wire tags: postcard by position, JSON by name (`crates/git/tests/wire_tags.golden`); add a variant
/// only at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LegacyKind {
    /// A user or an org, by `https://<host>/<login>`; the id is an `AccountId`'s.
    Account,
    /// A team, by `https://<host>/orgs/<org>/teams/<slug>`; the id is a `TeamId`'s on this chain.
    Team,
    /// A repository, by `https://<host>/<owner>/<name>`; the id is a `RepoId`'s this chain names.
    Repo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyRow {
    pub kind: LegacyKind,
    pub url: Box<str>,
    pub id: DbId,
}

/// The owner's `legacy_id` rows, by kind and archive URL, then M7-WP3's tenant App keys (format 0x12.23,
/// `crate::tenant`) as a trailing part, so a fold that never held one keeps M7-WP6's bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyRows {
    pub ids: BTreeMap<(LegacyKind, Box<str>), DbId>,
    pub more: crate::tenant::TenantKeys,
}

crate::compat::tail_serde!(LegacyRows {
    ids: BTreeMap<(LegacyKind, Box<str>), DbId>,
} more: crate::tenant::TenantKeys);

impl LegacyRows {
    pub fn get(&self, kind: LegacyKind, url: &str) -> Option<DbId> {
        self.ids.get(&(kind, Box::from(url))).copied()
    }
}
