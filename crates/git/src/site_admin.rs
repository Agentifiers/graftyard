//! A site admin's unlock of a repository, `{"siteAdmin": ..}`, repository format 32.46 (M7-WP13; `design/SHARED.md`,
//! "Identity and tokens", `SiteAdmin`; `decisions/DECISIONS.md`, "`site-admin`").
//!
//! - **Who.** A site admin: an admin of the install's own org, read on `Authz(Genesis.account)` as a dependency of the
//!   entry, under a live credential. Anyone else is refused, and nothing commits.
//! - **What.** `RepoEvent::SiteAdmin { Unlock }` with the admin, the reason and `until`, at most
//!   `UNLOCK_MAX_MS` after the entry. It writes the admin's `site_unlock` row and a `site_admin_log` row.
//! - **Then.** Until `until`, the edge reads the repository for that admin as `Actor::SiteAdmin`, and sends the
//!   admin's writes as `Actor::SiteAdmin` in format 32.46: their `decide` checks the admin and the unlock again and
//!   appends `SiteAdmin { Bypass }` to the write's own entry (`crate::issue_ops::call::IssueCall::decide`). A read
//!   writes nothing: the unlock is its audit.

use graftyard_identity::{
    CredentialRefusal, IdentityDep, Own, SITE_ADMIN_REASON_MAX, UserId, check_credential, credential_chains,
};
use graftyard_raft::{Format, Record, TierSet};
use graftyard_types::{ChainId, CredentialShard, RequestId, Timestamp};
use serde::{Deserialize, Serialize};
use smallvec::{SmallVec, smallvec};

use crate::issues::SiteAdminAction;
use crate::repo::{REPO_FORMAT_SITE_ADMIN, RepoEvent, RepoScratch};

/// The longest unlock: two hours [guess: long enough for one repair, short enough that a forgotten unlock lapses the
/// same day]. The console offers 1 to 120 minutes.
pub const UNLOCK_MAX_MS: u64 = 120 * 60_000;

/// `POST /api/graftyard/v1/admin/repos/{owner}/{repo}/unlock`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteAdminCmd {
    pub cred: CredentialShard,
    pub until: Timestamp,
    pub reason: Box<str>,
    pub request: RequestId,
}

/// Wire tags: JSON by name. Add a variant only at the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SiteAdminErr {
    Unauthorized(CredentialRefusal),
    /// The caller is not an admin of the install's own org.
    Forbidden,
    /// An empty or too long reason, or an `until` not after the entry or past `UNLOCK_MAX_MS`.
    Invalid,
    /// The repository is deleted: undelete it first.
    Gone,
}

impl Record for SiteAdminCmd {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(0x53);
        graftyard_fold::canon::write(out, self);
    }
}

/// Whether `user` is a site admin by the install's own `Authz` fold among `deps`.
pub fn is_site_admin(deps: &[(ChainId, IdentityDep)], user: UserId) -> bool {
    crate::repo::install_authz(deps).is_some_and(|f| f.is_admin(user))
}

impl SiteAdminCmd {
    pub fn format(&self) -> Format {
        REPO_FORMAT_SITE_ADMIN
    }

    pub fn tiers(&self) -> TierSet {
        TierSet::CORE
    }

    /// The caller's credential chains and the install's own `Authz`.
    pub fn deps(&self) -> SmallVec<[ChainId; 3]> {
        let mut d = credential_chains(&self.cred, None);
        d.push(ChainId::Authz(graftyard_identity::install_account()));
        d
    }

    pub fn decide(
        &self,
        s: &RepoScratch<'_>,
        deps: &[(ChainId, IdentityDep)],
    ) -> Result<(SmallVec<[RepoEvent; 4]>, ()), SiteAdminErr> {
        let admin = self.cred.account.ok_or(SiteAdminErr::Unauthorized(CredentialRefusal::NoToken))?;
        if self.cred.key.is_none() {
            return Err(SiteAdminErr::Unauthorized(CredentialRefusal::NoToken));
        }
        check_credential(&self.cred, Own::Other, deps).map_err(SiteAdminErr::Unauthorized)?;
        if !is_site_admin(deps, UserId(admin)) {
            return Err(SiteAdminErr::Forbidden);
        }
        if crate::tiers::deleted(s.core()).is_some() {
            return Err(SiteAdminErr::Gone);
        }
        let reason_ok = !self.reason.trim().is_empty() && self.reason.len() <= SITE_ADMIN_REASON_MAX;
        if !reason_ok || self.until <= s.at() || self.until.0 > s.at().0.saturating_add(UNLOCK_MAX_MS) {
            return Err(SiteAdminErr::Invalid);
        }
        let ev = RepoEvent::SiteAdmin {
            admin,
            action: SiteAdminAction::Unlock,
            reason: self.reason.clone(),
            until: Some(self.until),
        };
        Ok((smallvec![ev], ()))
    }
}
