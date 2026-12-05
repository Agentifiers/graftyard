//! `Credential`, `Principal`, and the leader's per-entry credential check (`design/DESIGN.md`, Shape, "The write
//! path", `CredentialShard`; `design/SHARED.md`, "Identity and tokens").
//!
//! The leader reads each distinct credential shard once per entry, after the command set is frozen, so a revocation
//! or suspension binds every command decided after it. `crates/raft`'s `Command` has no `credential()` yet, so each
//! command lists its credential chains in `deps`, which the leader reads exactly that way: once per entry, through
//! `fresh`, after the batch froze. A credential row on the deciding group's own chain is read from the scratch view
//! instead, so a revocation earlier in the same entry binds the commands after it.

use graftyard_raft::Enc;
use graftyard_types::{AccountId, ChainId, CredentialKey, CredentialShard, NameShard, TokenShard};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::apps::{AppId, InstallationId};
use crate::authz::AuthzFold;
use crate::enc;
use crate::names::{NamesFold, NamesRead, account_shard};
use crate::stateless::InstallationClaims;
use crate::tokens::{Fingerprint, Jti, ScopeSet, TokensFold, TokensRead, fingerprint_shard, jti_shard, shard_of_hash};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UserId(pub AccountId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OrgId(pub AccountId);

/// SHARED's `Credential`. `RunnerJwt` and `RuntimeToken` come with Actions (Milestone 4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Credential {
    Stored([u8; 32]),
    /// A verified `ghs_` installation token's claims: the edge checked the signature and the window.
    Stateless(Box<InstallationClaims>),
    Session(WebSessionId),
    /// An SSH key, by its fingerprint: a push over SSH (M6-WP2). The SSH front authenticated the client's signature
    /// with this key; the leader re-reads the key's row on its `fingerprint_shard` once per entry, as for a token.
    Ssh(Fingerprint),
}

/// A web sign-in session on the `Identity` chain. Its time part is when it was issued.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WebSessionId(pub graftyard_types::Ulid);

/// SHARED's `Actor`, cut to what Milestone 3 authenticates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    User(UserId),
    /// An installation token's App, acting through `installation`.
    App {
        app: AppId,
        installation: InstallationId,
    },
    Anonymous,
    /// SHARED's `SiteAdmin(UserId)`: a user acting as a site admin, which bypasses org and repository permissions
    /// (`crate::access::permission`). Only an admin of the install's own org, `Authz(Genesis.account)`, read as a
    /// dependency of the same entry, is one; otherwise the actor is the plain user. Only a repository issue command of
    /// format 32.46 carries it, and its entry carries the audit event naming the admin (M7-WP13).
    SiteAdmin(UserId),
}

impl Actor {
    /// The account behind a user or a site admin.
    pub fn user(self) -> Option<UserId> {
        match self {
            Actor::User(u) | Actor::SiteAdmin(u) => Some(u),
            Actor::App { .. } | Actor::Anonymous => None,
        }
    }
}

/// The authenticated caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub actor: Actor,
    pub scopes: ScopeSet,
    pub credential: Credential,
    pub sso_orgs: SmallVec<[OrgId; 2]>,
}

impl Credential {
    /// The stored token's hash and the web session's id, as the repository chain's JSON wire forms carry them: a
    /// session sends an all-zero hash and its id, so a stored token's form is unchanged. An installation token sends an
    /// all-zero hash too: an issue command carries its claims beside it in format 32.9
    /// (`graftyard_git::issue_ops::call`), and a merge command, which carries none, fails closed with 401.
    pub fn wire(&self) -> ([u8; 32], Option<graftyard_types::Ulid>) {
        match self {
            Credential::Stored(h) => (*h, None),
            Credential::Stateless(_) | Credential::Ssh(_) => ([0; 32], None),
            Credential::Session(s) => ([0; 32], Some(s.0)),
        }
    }

    pub fn from_wire(token: [u8; 32], session: Option<graftyard_types::Ulid>) -> Credential {
        match session {
            Some(s) => Credential::Session(WebSessionId(s)),
            None => Credential::Stored(token),
        }
    }
}

impl Principal {
    /// The principal of a verified installation token.
    pub fn installation(claims: &InstallationClaims) -> Principal {
        Principal {
            actor: Actor::App { app: claims.app, installation: claims.installation },
            scopes: ScopeSet(0),
            credential: Credential::Stateless(Box::new(claims.clone())),
            sso_orgs: SmallVec::new(),
        }
    }

    /// What the leader re-reads for this caller's commands: the actor's `Account` row and the token's shard row.
    pub fn credential_shard(&self) -> CredentialShard {
        let account = self.actor.user().map(|u| u.0);
        let key = match &self.credential {
            Credential::Stored(hash) => Some(CredentialKey::Token { shard: shard_of_hash(hash), hash: *hash }),
            Credential::Stateless(c) => Some(CredentialKey::Jti { shard: jti_shard(&c.jti), jti: c.jti.0 }),
            Credential::Session(s) => Some(CredentialKey::Session { issued: s.0.time() }),
            Credential::Ssh(f) => Some(CredentialKey::SshKey { shard: fingerprint_shard(f), fingerprint: f.0 }),
        };
        CredentialShard { account, key }
    }
}

/// A fold of another chain, read once per entry through that chain's `fresh`. The design's `deps: &[Fresh]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)] // a few per entry, read once and dropped with it; boxing would change postcard's callers
pub enum IdentityDep {
    Names(NamesFold),
    Tokens(TokensFold),
    Authz(AuthzFold),
    /// A base repository's rows that a workspace fork's `decide` checks (AM3-WP3's fork mode,
    /// `decisions/DECISIONS.md`, "`fork-mode`"): read from `ChainId::Repo(base)` through `fresh`.
    Repo(BaseRows),
    /// A network chain's member list (`ChainId::Network`), which F229's network GC run checks against the members it
    /// read (`graftyard_git::gc::GcCmd`): read through `fresh` as every dep is. Only the forks' ids.
    Network(NetworkRows),
}

/// What a network chain's dep read answers: its root and each fork with the repository it was forked from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRows {
    pub network: Option<graftyard_types::NetworkId>,
    pub forks: std::collections::BTreeMap<graftyard_types::RepoId, graftyard_types::RepoId>,
}

/// The rows of a base repository's core tier that its workspace fork's `decide` reads: `settings`, `agent_policy`,
/// the tasks, and the leases (`graftyard_git::repo::base_rows` picks them). Only these, never the whole fold, whose refs
/// and items grow without bound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseRows {
    pub repo: graftyard_types::RepoId,
    pub rows:
        std::collections::BTreeMap<String, std::collections::BTreeMap<graftyard_fold::Key, Vec<graftyard_fold::Val>>>,
}

impl graftyard_fold::Read for BaseRows {
    fn get(&self, table: &str, key: &[graftyard_fold::Val]) -> Option<Vec<graftyard_fold::Val>> {
        self.rows.get(table)?.get(key).cloned()
    }
    fn scan(
        &self,
        table: &str,
        from: &[graftyard_fold::Val],
        limit: usize,
    ) -> Vec<(graftyard_fold::Key, Vec<graftyard_fold::Val>)> {
        let Some(t) = self.rows.get(table) else { return Vec::new() };
        t.range(from.to_vec()..).take(limit).map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

/// Why the leader refused a command with 401.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CredentialRefusal {
    NoAccount(AccountId),
    Suspended(AccountId),
    /// A web session issued before the account's `sessions_not_before`: signed out everywhere.
    SignedOut,
    NoToken,
    Revoked,
    /// The token belongs to another account than the command's actor.
    WrongAccount,
    /// The token's key names a shard its hash does not map to.
    WrongShard,
    /// The host did not pass the chain's read: fail closed.
    NotRead(ChainId),
}

/// The deciding group's own credential rows, when the group is a `Names` or `Tokens` shard.
#[derive(Clone, Copy)]
pub enum Own<'a> {
    Names(NameShard, &'a dyn NamesRead),
    Tokens(TokenShard, &'a dyn TokensRead),
    Other,
}

impl Own<'_> {
    fn chain(&self) -> Option<ChainId> {
        match self {
            Own::Names(s, _) => Some(ChainId::Names(*s)),
            Own::Tokens(s, _) => Some(ChainId::Tokens(*s)),
            Own::Other => None,
        }
    }
}

fn account_chain(a: AccountId) -> ChainId {
    ChainId::Names(account_shard(a))
}

/// The chains a credential is read from, other than the deciding group's own, for `deps`.
pub fn credential_chains(cred: &CredentialShard, own: Option<ChainId>) -> SmallVec<[ChainId; 3]> {
    let mut out = SmallVec::new();
    let mut push = |c: ChainId| {
        if Some(c) != own && !out.contains(&c) {
            out.push(c);
        }
    };
    if let Some(a) = cred.account {
        push(account_chain(a));
    }
    match cred.key {
        Some(
            CredentialKey::Token { shard, .. } | CredentialKey::Jti { shard, .. } | CredentialKey::SshKey { shard, .. },
        ) => push(ChainId::Tokens(shard)),
        Some(CredentialKey::Session { .. }) | None => {}
    }
    out
}

fn dep(deps: &[(ChainId, IdentityDep)], chain: ChainId) -> Option<&IdentityDep> {
    deps.iter().find(|(c, _)| *c == chain).map(|(_, d)| d)
}

/// The `Account` row of `a`, from the own scratch view or the deps.
pub(crate) fn account_row(
    a: AccountId,
    own: Own<'_>,
    deps: &[(ChainId, IdentityDep)],
) -> Result<Option<crate::names::AccountRow>, CredentialRefusal> {
    let chain = account_chain(a);
    match own {
        Own::Names(s, r) if ChainId::Names(s) == chain => Ok(r.account(a)),
        _ => match dep(deps, chain) {
            Some(IdentityDep::Names(f)) => Ok(f.account(a)),
            _ => Err(CredentialRefusal::NotRead(chain)),
        },
    }
}

/// A read of the `Tokens` shard `shard`, from the own scratch view or the deps.
fn on_tokens<T>(
    shard: TokenShard,
    own: Own<'_>,
    deps: &[(ChainId, IdentityDep)],
    read: impl Fn(&dyn TokensRead) -> T,
) -> Result<T, CredentialRefusal> {
    let chain = ChainId::Tokens(shard);
    match own {
        Own::Tokens(s, r) if s == shard => Ok(read(r)),
        _ => match dep(deps, chain) {
            Some(IdentityDep::Tokens(f)) => Ok(read(f)),
            _ => Err(CredentialRefusal::NotRead(chain)),
        },
    }
}

/// The 401 rule: a missing, revoked, or suspended row refuses the command. A command that names neither row was
/// submitted by `graft-ops` or a consumer and passes. Expiry is not checked here: `decide` sees no clock, so the
/// edge checks `expires` and a stateless token's `exp` when it authenticates (`tests/m1/results/m1-wp7.md`). A
/// stateless token is refused while any `JtiRevoked` row for its `jti` is held: a row lapses only at the token's own
/// `exp`, after which the edge refuses the token anyway.
pub fn check_credential(
    cred: &CredentialShard,
    own: Own<'_>,
    deps: &[(ChainId, IdentityDep)],
) -> Result<(), CredentialRefusal> {
    debug_assert!(own.chain().is_none_or(|c| !deps.iter().any(|(d, _)| *d == c)), "own chain passed as a dep");
    let mut row = None;
    if let Some(a) = cred.account {
        match account_row(a, own, deps)? {
            None => return Err(CredentialRefusal::NoAccount(a)),
            Some(r) if r.suspended => return Err(CredentialRefusal::Suspended(a)),
            Some(r) => row = Some(r),
        }
    }
    match cred.key {
        Some(CredentialKey::Token { shard, hash }) => {
            if shard_of_hash(&hash) != shard {
                return Err(CredentialRefusal::WrongShard);
            }
            match on_tokens(shard, own, deps, |r| r.token(&hash))? {
                None => return Err(CredentialRefusal::NoToken),
                Some(t) if t.revoked => return Err(CredentialRefusal::Revoked),
                Some(t) if Some(t.account) != cred.account => return Err(CredentialRefusal::WrongAccount),
                Some(_) => {}
            }
        }
        Some(CredentialKey::Jti { shard, jti }) => {
            let jti = Jti(jti);
            if jti_shard(&jti) != shard {
                return Err(CredentialRefusal::WrongShard);
            }
            if on_tokens(shard, own, deps, |r| r.jti_revoked(&jti, graftyard_types::Timestamp(0)))? {
                return Err(CredentialRefusal::Revoked);
            }
        }
        // A key removed (`SshKeyRemoved`) has no row; a deploy key (`repo` set) never acts as a user.
        Some(CredentialKey::SshKey { shard, fingerprint }) => {
            let fp = Fingerprint(fingerprint);
            if fingerprint_shard(&fp) != shard {
                return Err(CredentialRefusal::WrongShard);
            }
            match on_tokens(shard, own, deps, |r| r.ssh_key(&fp))? {
                None => return Err(CredentialRefusal::NoToken),
                Some(k) if k.repo.is_some() || Some(k.account) != cred.account => {
                    return Err(CredentialRefusal::WrongAccount);
                }
                Some(_) => {}
            }
        }
        // A session names its account; without one it is nobody's.
        Some(CredentialKey::Session { issued }) => match row {
            None => return Err(CredentialRefusal::NoToken),
            Some(r) if issued < r.sessions_not_before => return Err(CredentialRefusal::SignedOut),
            Some(_) => {}
        },
        None => {}
    }
    Ok(())
}

pub(crate) fn encode_cred(e: &mut Enc, c: &CredentialShard) {
    e.option(c.account.as_ref(), |e, a| enc::account(e, *a));
    e.option(c.key.as_ref(), |e, k| match k {
        CredentialKey::Token { shard, hash } => {
            e.u8(0);
            e.u16(shard.0);
            e.0.extend_from_slice(hash);
        }
        // `SshKey` takes 2, as DESIGN orders `CredentialKey`.
        CredentialKey::Jti { shard, jti } => {
            e.u8(1);
            e.u16(shard.0);
            e.u128(jti.0);
        }
        CredentialKey::SshKey { shard, fingerprint } => {
            e.u8(2);
            e.u16(shard.0);
            e.0.extend_from_slice(fingerprint);
        }
        CredentialKey::Session { issued } => {
            e.u8(3);
            enc::at(e, *issued);
        }
    });
}
