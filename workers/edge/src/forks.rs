//! `POST` and `GET /repos/{owner}/{repo}/forks` (`design/SHARED.md`, the `rest:repos` row, "forks in their network";
//! "Multi-chain operations", Fork; `build/BUILD-PLAN.md`, AM3-WP2a).
//!
//! A fork's commit point is `CreateFork` on the fork owner's `Authz` chain, under the caller's credential (Authz
//! 0x12.16): the leader refuses a caller who does not administer that owner and a taken name, and records the parent
//! and the network with the name's `Live` (`AuthzEvent::ForkCreate`). The parent was read here through the read gate,
//! so a caller who cannot read it is answered 404, and its network is the one this request fixed (`Repo::network`).
//! The edge then asks the fork owner's `Authz` leader to finish the fork in band (`/finish`, the site's `Audit` batch
//! for that one item, as a transfer does): `RepoOwner` with the network (Names 0x10.4), `ForkAdded` on the network
//! chain (0x21.1), and the fork chain's first touch (repository 32.34), which writes `Genesis`, the first settings
//! and `Created`, and the parent's branches and tags with no pack, since the packs are the network's. It answers 202
//! with the fork, as GHES does, before those finish: GitHub creates a fork asynchronously too. An edge that dies after
//! the commit point leaves the rest to the `Audit` consumer's cursor on that chain.
//!
//! Sent only once `FormatsEnable` enabled every format the finish writes.
//!
//! M7-WP14 residency (`decisions/DECISIONS.md`, "`residency`"): when the fork's owner is resident and the parent's
//! network is not in that residency, the commit point is `CreateDetachedFork` (Authz 0x12.22) instead, the fork's
//! network is its own id, and the finish copies the parent's objects into the fork's buckets (`RepoStep::Detach`,
//! repository 32.58). An install that has not enabled both answers that fork 503; every other fork is as before.

use graftyard_api::repos::{DOC_CREATE, defaults, taken};
use graftyard_identity::{AccountKind, Actor, RepoName};
use graftyard_raft::Format;
use graftyard_types::{AccountId, ChainId, NetworkId, RepoId};
use graftyard_wire::Reply;
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;
use crate::api::Read;

const DOC_FORK: &str = "rest/repos/forks#create-a-fork";

/// Every format a fork's commit point and its finish write.
const NEEDS: [Format; 4] = [
    graftyard_identity::AUTHZ_FORMAT_V16,
    graftyard_identity::NAMES_FORMAT_V4,
    graftyard_git::network::NETWORK_FORMAT,
    graftyard_git::issue_ops::call::REPO_FORMAT_FORKS,
];

/// The formats a detached fork's commit point and first touch write, beside `NEEDS`.
const DETACH_NEEDS: [Format; 2] = [graftyard_identity::AUTHZ_FORMAT_V22, graftyard_git::lifecycle::REPO_FORMAT_DETACH];

/// Whether a fork owned by `owner` of `rd` is detached: the owner's placement is resident and the parent's network's
/// root owner's is not the same (`PlacementName::residency`).
async fn detaches(c: &Ctx<'_>, rd: &Read, owner: AccountId) -> std::result::Result<bool, String> {
    let mine = crate::placement(c, owner).await?.ok_or_else(|| format!("{owner:?} has no placement record"))?;
    let Some(r) = mine.name.residency() else { return Ok(false) };
    let root = rd.repo.network().root();
    let net = if root == rd.repo.id { rd.repo.record.clone() } else { crate::repo_by_id(c, root).await?.record };
    Ok(net.name.residency() != Some(r))
}

/// The first format of `NEEDS` that `FormatsEnable` has not enabled on this install.
fn missing(c: &Ctx<'_>) -> Option<Format> {
    NEEDS.iter().find(|f| !c.cfg.enabled.contains(f)).copied()
}

/// Whether forks are enabled on this install: every format of `NEEDS`. Until then no network chain has a fork, so
/// `GET /repos/{o}/{r}` reads nothing more.
pub(crate) fn on(c: &Ctx<'_>) -> bool {
    missing(c).is_none()
}

fn enabled(c: &Ctx<'_>) -> std::result::Result<(), Reply> {
    match missing(c) {
        None => Ok(()),
        Some(f) => Err(crate::api::unavailable(&format!(
            "a fork needs record format {}.{}, which FormatsEnable has not enabled on this install",
            f.family, f.version
        ))),
    }
}

/// `POST` or `GET .../forks` on a repository the read gate let the caller read; `None` for any other path.
pub async fn repo_route(
    c: &Ctx<'_>,
    req: &mut Request,
    rd: &Read,
    who: Option<&graftyard_identity::Principal>,
    tail: &[&str],
) -> Result<Option<Reply>> {
    if tail != ["forks"] {
        return Ok(None);
    }
    if let Err(r) = enabled(c) {
        return Ok(Some(r));
    }
    Ok(Some(match req.method() {
        Method::Post => {
            let body: Value = req.json().await.unwrap_or(Value::Null);
            create(c, rd, who, &body).await?
        }
        Method::Get => list(c, rd).await?,
        _ => Reply::not_found(),
    }))
}

/// The fork's owner and name from the body: `organization` or the caller, and `name` or the parent's.
async fn target(
    c: &Ctx<'_>,
    rd: &Read,
    me: AccountId,
    body: &Value,
) -> Result<std::result::Result<(AccountId, String, RepoName, bool), Reply>> {
    let (owner, login, org) = match body.get("organization").and_then(Value::as_str) {
        Some(o) => match crate::ident::account_of(c, o).await.map_err(Error::RustError)? {
            Some((a, AccountKind::Org)) => (a, o.to_owned(), true),
            _ => return Ok(Err(Reply::error(422, "Invalid organization", DOC_FORK))),
        },
        None => (me, crate::ident::login(c, me).await.unwrap_or_default(), false),
    };
    let name = body.get("name").and_then(Value::as_str).unwrap_or(&rd.at.name);
    let Ok(name) = RepoName::parse(name) else {
        let e = graftyard_wire::FieldError { resource: "Repository", field: "name", code: "invalid" };
        return Ok(Err(Reply::json(422, graftyard_wire::validation_error("Validation Failed", DOC_FORK, &[e]))));
    };
    Ok(Ok((owner, login, name, org)))
}

async fn create(c: &Ctx<'_>, rd: &Read, who: Option<&graftyard_identity::Principal>, body: &Value) -> Result<Reply> {
    let Some(who) = who else { return Ok(Reply::error(401, "Requires authentication", DOC_FORK)) };
    let Actor::User(me) = who.actor else {
        return Ok(Reply::error(403, "Resource not accessible by integration", DOC_FORK));
    };
    let (owner, login, name, org) = match target(c, rd, me.0, body).await? {
        Ok(t) => t,
        Err(r) => return Ok(r),
    };
    // Managed: forks count with repository creations into the owner (`crate::rate::creates_spent`).
    if let Some(r) = crate::rate::creates_spent(c, owner).await {
        return Ok(r);
    }
    let id = match commit(c, rd, who.credential_shard(), owner, &name).await? {
        Ok(id) => id,
        Err(r) => return Ok(r),
    };
    Ok(Reply::json(202, fork_json(c, rd, id.0.0, owner, &login, name.as_str(), org).await))
}

/// `CreateFork` of `rd` as `owner/name` under `cred`, then its in-band finish: the fork's id, or the refusal's reply.
async fn commit(
    c: &Ctx<'_>,
    rd: &Read,
    cred: graftyard_types::CredentialShard,
    owner: AccountId,
    name: &RepoName,
) -> Result<std::result::Result<RepoId, Reply>> {
    // A fork keeps the parent's settings but its own owner and no enterprise of the parent's; the finisher sets the
    // owner and enterprise its owner's `Authz` names (`lifecycle::init_settings`).
    let mut settings: graftyard_git::issues::RepoSettings =
        graftyard_git::tiers::get_rec(&rd.core, "settings", &[]).unwrap_or_else(|| defaults(owner, None));
    settings.owner = owner;
    settings.enterprise = None;
    let network = rd.repo.network();
    let init = serde_json::to_string(&settings)?;
    let detached = match detaches(c, rd, owner).await {
        Ok(d) => d,
        Err(e) => return Ok(Err(crate::api::unavailable(&format!("the fork's residency could not be read: {e}")))),
    };
    if let Some(f) = DETACH_NEEDS.iter().find(|f| detached && !c.cfg.enabled.contains(f)) {
        return Ok(Err(crate::api::unavailable(&format!(
            "a fork outside its owner's residency needs record format {}.{}, which FormatsEnable has not enabled on \
             this install",
            f.family, f.version
        ))));
    }
    let cmd = json!({ "cred": cred, "op": create_op(name, &init, rd.repo.id, network, detached) });
    let done = match crate::ident::commit_owner(c, ChainId::Authz(owner), owner, cmd).await {
        Ok(d) => d,
        Err(x) => return Ok(Err(x)),
    };
    match crate::ident::refused(&done).as_deref() {
        None => {}
        Some("Taken") => return Ok(Err(taken(DOC_CREATE))),
        Some("Forbidden") => {
            return Ok(Err(Reply::error(
                403,
                "You do not have permission to create repositories on this account",
                DOC_FORK,
            )));
        }
        Some("Unauthorized") => return Ok(Err(Reply::error(401, "Bad credentials", "rest"))),
        Some(e) => return Ok(Err(crate::api::unavailable(&format!("the fork did not commit: {e}")))),
    }
    let Some(id) = done.pointer("/ok/out/Repo/repo").and_then(Value::as_i64) else {
        return Ok(Err(crate::api::unavailable(&format!("CreateFork answered {done}"))));
    };
    let repo = RepoId(graftyard_types::DbId(id));
    // A detached fork roots its own network, as its `ForkCreate` names it.
    let network = if detached { NetworkId::of_root(repo) } else { network };
    // Test installs: the edge dies right after the commit point, so only the `Audit` consumer can finish it.
    #[cfg(feature = "test-faults")]
    let killed = c.kill.as_deref() == Some("after_fork");
    #[cfg(not(feature = "test-faults"))]
    let killed = false;
    if !killed {
        let owed = owed(owner, name, repo, &init, rd.repo.id, network, crate::now());
        if let Err(e) = crate::transfer::finish(c, owner, &owed).await {
            console_error!("fork {id}: in-band finish not started: {e}");
        }
    }
    Ok(Ok(repo))
}

const DOC_WORKSPACE: &str = "graftyard/agents";
/// The workspace endpoint's 422 for an org in in-repo mode, which the controller reads as that mode
/// (`workers/controller/src/taskbox.rs`, `workspace_target`).
const IN_REPO: &str = "this organization's agents_workspace is in_repo";

/// `POST /api/graftyard/v1/repos/{owner}/{repo}/workspace` (`design/AGENT-LAYER.md`, "API reference";
/// `decisions/DECISIONS.md`, "`fork-mode`"): the base's workspace fork `<owner>-agents/<repo>`, created by the host.
/// Only an installation token of the install's `graftyard-workspace` whose installation is on `<owner>-agents` may
/// ask; `CreateFork` needs an admin or the operator, so the edge commits it under the operator credential once that
/// check passed, as `app_hook_config` commits `SetAppHook`. 422 when the org's agents are off or `in_repo`, or the
/// fork's name is taken outside the base's network; 200 with `created: false` when the fork exists.
pub async fn workspace(
    c: &Ctx<'_>,
    who: Option<&graftyard_identity::Principal>,
    owner: &str,
    name: &str,
) -> Result<Reply> {
    use graftyard_identity::AuthzRead;
    let Some(who) = who else { return Ok(Reply::error(401, "Requires authentication", "rest")) };
    if let Err(r) = enabled(c) {
        return Ok(r);
    }
    let f = graftyard_git::repo::REPO_FORMAT_FORK_MODE;
    if !c.cfg.enabled.contains(&f) {
        return Ok(crate::api::unavailable(&format!(
            "a workspace fork needs record format {}.{}, which FormatsEnable has not enabled on this install",
            f.family, f.version
        )));
    }
    let refuse = || Reply::error(403, "Only graftyard-workspace on the workspace org may create it", DOC_WORKSPACE);
    let Actor::App { app, installation } = who.actor else { return Ok(refuse()) };
    let install = crate::install_authz(c).await;
    if !graftyard_git::task::is_workspace(install.as_ref().map(|a| a as &dyn AuthzRead), app) {
        return Ok(refuse());
    }
    // The base is read as the host: the token's installation is on the workspace org, not on the base.
    let rd = match crate::api::read_as_host(c, owner, name).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let base_authz = match crate::ident::authz_of(c, rd.repo.owner).await {
        Ok(Some(a)) => a,
        Ok(None) => return Ok(Reply::not_found()),
        Err(e) => return Ok(crate::api::unavailable(&e)),
    };
    let policy = base_authz.policy();
    if !policy.agents_enabled {
        return Ok(Reply::error(422, "agents_enabled is off for this organization", DOC_WORKSPACE));
    }
    if policy.agents_workspace != graftyard_identity::WorkspaceMode::Fork {
        return Ok(Reply::error(422, IN_REPO, DOC_WORKSPACE));
    }
    let base = graftyard_identity::Login::parse(&rd.at.owner)
        .ok()
        .zip(RepoName::parse(&rd.at.name).ok())
        .map(|(owner, name)| graftyard_git::controller::RepoRef { owner, name });
    let Some(graftyard_git::controller::Workspace::Fork(ws)) =
        base.and_then(|b| graftyard_git::controller::workspace(graftyard_identity::WorkspaceMode::Fork, &b).ok())
    else {
        return Ok(Reply::error(422, "workspace org missing", DOC_WORKSPACE));
    };
    let ws_owner = match crate::ident::account_of(c, ws.owner.as_str()).await.map_err(Error::RustError)? {
        Some((a, AccountKind::Org)) => a,
        _ => return Ok(Reply::error(422, "workspace org missing", DOC_WORKSPACE)),
    };
    let ws_authz = match crate::ident::authz_of(c, ws_owner).await {
        Ok(Some(a)) => a,
        Ok(None) => return Ok(Reply::error(422, "workspace org missing", DOC_WORKSPACE)),
        Err(e) => return Ok(crate::api::unavailable(&e)),
    };
    if !ws_authz.installation(installation).and_then(|s| s.row.as_ref()).is_some_and(|r| r.app == app) {
        return Ok(refuse());
    }
    let full_name = format!("{}/{}", ws.owner.as_str(), ws.name.as_str());
    if let Some((id, _)) = ws_authz.resolve(&ws.name.key()) {
        return Ok(match crate::repo_by_id(c, id).await {
            Ok(r) if r.network() == rd.repo.network() => {
                Reply::json(200, json!({ "full_name": full_name, "created": false }))
            }
            Ok(_) => taken(DOC_CREATE),
            Err(e) => crate::api::unavailable(&e),
        });
    }
    Ok(match commit(c, &rd, graftyard_types::CredentialShard::NONE, ws_owner, &ws.name).await? {
        Ok(_) => Reply::json(201, json!({ "full_name": full_name, "created": true })),
        Err(r) => r,
    })
}

/// `CreateFork`'s op as the edge sends it to the owner's `Authz` leader, or `CreateDetachedFork`'s, which names no
/// network, for a detached fork.
fn create_op(name: &RepoName, init: &str, parent: RepoId, network: NetworkId, detached: bool) -> Value {
    if detached {
        return json!({ "CreateDetachedFork": { "name": name.as_str(), "init": init, "parent": parent } });
    }
    json!({ "CreateFork": { "name": name.as_str(), "init": init, "parent": parent, "network": network } })
}

/// The in-band finish's item (`graftyard_identity::audit::Owed::Fork`), as the commit point's `ForkCreate` names it.
fn owed(
    owner: AccountId,
    name: &RepoName,
    repo: RepoId,
    init: &str,
    parent: RepoId,
    network: NetworkId,
    at: graftyard_types::Timestamp,
) -> Value {
    json!({ "owed": { "Fork": { "owner": owner, "key": name.key(), "name": name.as_str(), "repo": repo,
        "init": init, "parent": parent, "network": network, "at": at } } })
}

/// The fork as GHES's 202 renders it: `fork: true`, `parent` the repository forked and `source` its network's root.
/// `gh repo fork` reads `full_name`, `clone_url` and `parent`.
async fn fork_json(c: &Ctx<'_>, rd: &Read, id: i64, owner: AccountId, login: &str, name: &str, org: bool) -> Value {
    let mut v = crate::transfer::minimal_repository(c, id, owner, login, name, org);
    let parent = parent_json(c, rd);
    let source = source_json(c, rd, &parent).await;
    let m = v.as_object_mut().expect("object");
    m.insert("fork".into(), json!(true));
    m.insert("source".into(), source);
    m.insert("parent".into(), parent);
    v
}

fn parent_json(c: &Ctx<'_>, rd: &Read) -> Value {
    let org = rd.dir.authz.as_ref().and_then(graftyard_identity::AuthzRead::opened) == Some(AccountKind::Org);
    let mut p = crate::transfer::minimal_repository(c, rd.repo.id.0.0, rd.repo.owner, &rd.at.owner, &rd.at.name, org);
    p["fork"] = json!(rd.repo.network().root() != rd.repo.id);
    p
}

/// The network's root: the parent itself, or, for a fork of a fork, the root's own `minimal-repository`, read by id.
async fn source_json(c: &Ctx<'_>, rd: &Read, parent: &Value) -> Value {
    let root = rd.repo.network().root();
    if root == rd.repo.id {
        return parent.clone();
    }
    member_json(c, crate::repo_by_id(c, root).await.ok(), root, false).await
}

/// A network member's `minimal-repository` with `fork` set, named from its owner's login and `Authz`; only `{"id",
/// "fork"}` when the member, its owner's login or its name does not answer.
async fn member_json(c: &Ctx<'_>, repo: Option<crate::Repo>, id: RepoId, fork: bool) -> Value {
    match repo {
        Some(r) => named_json(c, r, fork).await,
        None => None,
    }
    .unwrap_or_else(|| json!({ "id": id.0.0, "fork": fork }))
}

/// `r`'s `minimal-repository` with `fork` set, or `None` when its owner's login or its name does not answer.
async fn named_json(c: &Ctx<'_>, r: crate::Repo, fork: bool) -> Option<Value> {
    let id = r.id;
    let (login, name, r, a) = crate::api::repo_named(c, r).await?;
    let org = graftyard_identity::AuthzRead::opened(&a) == Some(AccountKind::Org);
    let mut v = crate::transfer::minimal_repository(c, id.0.0, r.owner, &login, &name, org);
    v["fork"] = json!(fork);
    Some(v)
}

/// `GET .../forks`: the repository's direct forks from the network chain, each as `minimal-repository` with
/// `fork: true`, in id order (GHES's default sort is `newest`; ids grow with creation [inference]).
async fn list(c: &Ctx<'_>, rd: &Read) -> Result<Reply> {
    let network = rd.repo.network();
    let forks = match network_forks(c, network, rd.repo.id).await {
        Ok(f) => f,
        Err(e) => return Ok(crate::api::unavailable(&e)),
    };
    let mut out = Vec::new();
    for f in forks.into_iter().rev() {
        let Ok(r) = crate::repo_by_id(c, f).await else { continue };
        let Some(v) = named_json(c, r, true).await else { continue };
        out.push(v);
    }
    Ok(Reply::json(200, Value::Array(out)))
}

/// The network chain's answer to `/read` query `q` under the root's placement `record`; `None` when the chain has no
/// group yet, as for a network with no fork.
async fn network_read(
    c: &Ctx<'_>,
    network: NetworkId,
    record: &graftyard_types::PlacementRecord,
    q: Value,
) -> std::result::Result<Option<Value>, String> {
    let b = c.bindings();
    let q = json!({ "q": q }).to_string();
    let got = graftyard_lookup::call_opt(&b, ChainId::Network(network), record, "/read", q.as_bytes()).await?;
    Ok(got.map(|(v, _, _)| v.get("value").cloned().unwrap_or(Value::Null)))
}

/// The direct forks of `parent` that the network chain lists; none when the chain has no group yet.
pub(crate) async fn network_forks(
    c: &Ctx<'_>,
    network: NetworkId,
    parent: RepoId,
) -> std::result::Result<Vec<RepoId>, String> {
    let root = crate::repo_by_id(c, network.root()).await?;
    let Some(v) = network_read(c, network, &root.record, json!({ "forks": parent.0.0 })).await? else {
        return Ok(Vec::new());
    };
    let ids: Vec<i64> = serde_json::from_value(v.get("forks").cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("{network:?} forks: {e}"))?;
    Ok(ids.into_iter().map(|i| RepoId(graftyard_types::DbId(i))).collect())
}

/// Whether `network` has a fork, from one network chain read under the root's placement `record`: the default
/// answer's `forks`, the count main's members give too. No group is no fork.
pub(crate) async fn network_forked(
    c: &Ctx<'_>,
    network: NetworkId,
    record: &graftyard_types::PlacementRecord,
) -> std::result::Result<bool, String> {
    let Some(v) = network_read(c, network, record, json!({})).await? else { return Ok(false) };
    let n = v.get("forks").and_then(Value::as_u64).ok_or_else(|| format!("{network:?}: no fork count in {v}"))?;
    Ok(n > 0)
}

/// The fork fields of `GET /repos/{o}/{r}` (`design/SHARED.md`, the `rest:repos` row; `build/BUILD-PLAN.md`,
/// AM3-WP2a): the repository's direct forks, every fork of its network, and whether it is a fork itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ForkFields {
    pub(crate) direct: u64,
    pub(crate) total: u64,
    pub(crate) fork: bool,
}

impl ForkFields {
    /// From the network chain's answer to `{"forks": <repo>}` (`None`: no group, or a read that failed, which reads
    /// as no forks) and whether the repository's chain holds a `fork` row. A member of the release before `total`
    /// answers only `forks`, which reads as the network's total.
    pub(crate) fn of(answer: Option<&Value>, fork: bool) -> ForkFields {
        let direct = answer.and_then(|v| v.get("forks")).and_then(Value::as_array).map_or(0, |f| f.len() as u64);
        let total = answer.and_then(|v| v.get("total")).and_then(Value::as_u64).unwrap_or(direct);
        ForkFields { direct, total, fork }
    }

    /// Whether the reply differs from a repository with no forks, whose bytes and ETag stay main's.
    pub(crate) fn moves(self) -> bool {
        self != ForkFields::default()
    }

    /// The ETag's resource: main's `repos/{id}`, or with the counts once they move, so a conditional GET held from
    /// before a fork is not answered 304 with a stale count.
    pub(crate) fn resource(self, id: RepoId) -> String {
        if self.moves() {
            format!("repos/{}/forks/{}/{}", id.0.0, self.direct, self.total)
        } else {
            format!("repos/{}", id.0.0)
        }
    }

    /// Sets `forks`, `forks_count`, `network_count` and `fork` on a `full-repository` body. `network_count` counts the
    /// forks of the whole network, as GitHub's does [inference].
    pub(crate) fn render(self, body: &mut Value) {
        body["forks"] = json!(self.direct);
        body["forks_count"] = json!(self.direct);
        body["network_count"] = json!(self.total);
        body["fork"] = json!(self.fork);
    }
}

/// `GET /repos/{o}/{r}`'s reply `r` with the fork fields, once forks are enabled (`on`). One network chain read gives
/// the counts; a fork also renders `parent` and `source` (the network's root) as `minimal-repository`. A repository
/// with no forks that is no fork keeps `r` as it is, body and ETag. A read that fails renders the counts as 0, and
/// the fork's `parent` and `source` as only what its row names.
pub(crate) async fn with_fork_fields(c: &Ctx<'_>, rd: &Read, mut r: Reply, index: u64) -> Reply {
    let row = graftyard_git::tiers::fork(&rd.core);
    let network = graftyard_git::tiers::network(&rd.core, rd.repo.id);
    let root_id = network.root();
    let root = if root_id == rd.repo.id { Ok(rd.repo.clone()) } else { crate::repo_by_id(c, root_id).await };
    let answer = match &root {
        Ok(root) => network_read(c, network, &root.record, json!({ "forks": rd.repo.id.0.0 })).await,
        Err(e) => Err(e.clone()),
    };
    let answer = answer.unwrap_or_else(|e| {
        console_error!("{network:?}: the fork counts of {:?} did not answer: {e}", rd.repo.id);
        None
    });
    // A detached fork (M7-WP14 residency) is a fork with its own network: `parent` from its `detached` row, and
    // `source` its parent's network's root.
    let detached = graftyard_git::tiers::detached(&rd.core);
    let f = ForkFields::of(answer.as_ref(), row.is_some() || detached.is_some());
    if !f.moves() {
        return r;
    }
    let graftyard_wire::Body::Json(body) = &mut r.body else { return r };
    f.render(body);
    if let Some(row) = row {
        let source = member_json(c, root.ok(), root_id, false).await;
        if let Some((parent, _)) = row.fork_of {
            body["parent"] = if parent == root_id {
                source.clone()
            } else {
                member_json(c, crate::repo_by_id(c, parent).await.ok(), parent, true).await
            };
        }
        body["source"] = source;
    } else if let Some((parent, _)) = detached {
        let p = crate::repo_by_id(c, parent).await.ok();
        let root_id = p.as_ref().map_or(parent, |p| p.network().root());
        let parent_fork = root_id != parent;
        let root = if parent_fork { crate::repo_by_id(c, root_id).await.ok() } else { None };
        body["parent"] = member_json(c, p, parent, parent_fork).await;
        body["source"] = if parent_fork { member_json(c, root, root_id, false).await } else { body["parent"].clone() };
    }
    let tag = graftyard_wire::etag(&f.resource(rd.repo.id), graftyard_types::Index(index));
    r.with("etag", tag)
}

#[cfg(test)]
mod tests {
    use graftyard_identity::audit::Owed;
    use graftyard_identity::{AuthzCmd, AuthzOp, RepoName};
    use graftyard_types::{AccountId, DbId, NetworkId, RepoId, Timestamp};
    use serde_json::json;

    /// The edge's two bodies decode as the site reads them: a `CreateFork` naming the parent and its network, which a
    /// fork of a fork takes from its parent (not the parent's own id), and the in-band finish's `Owed::Fork`.
    #[test]
    fn a_forks_commit_and_finish_bodies_decode_as_the_site_reads_them() {
        let (parent, network) = (RepoId(DbId(41)), NetworkId(DbId(40)));
        let name = RepoName::parse("tool").unwrap();
        let decode = |detached| {
            let op = super::create_op(&name, "{}", parent, network, detached);
            serde_json::from_value::<AuthzCmd>(json!({ "cred": { "account": 7, "key": null }, "op": op })).unwrap().op
        };
        assert_eq!(decode(false), AuthzOp::CreateFork { name: name.clone(), init: "{}".into(), parent, network });
        // M7-WP14 residency: a detached fork's op (Authz 0x12.22) names no network; its own id is its network.
        let detached = decode(true);
        assert_eq!(detached, AuthzOp::CreateDetachedFork { name: name.clone(), init: "{}".into(), parent });
        assert_eq!(
            graftyard_raft::Command::format(&AuthzCmd { cred: graftyard_types::CredentialShard::NONE, op: detached }),
            graftyard_identity::AUTHZ_FORMAT_V22
        );

        let owner = AccountId(DbId(7));
        let v = super::owed(owner, &name, RepoId(DbId(42)), "{}", parent, network, Timestamp(9));
        let owed: Owed = serde_json::from_value(v["owed"].clone()).unwrap();
        let want = Owed::Fork {
            owner,
            key: name.key(),
            name,
            repo: RepoId(DbId(42)),
            init: "{}".into(),
            parent,
            network,
            at: Timestamp(9),
        };
        assert_eq!(owed, want);
    }

    /// A repository with no forks renders main's three zeros and `fork: false`, and keeps main's ETag resource; no
    /// group reads the same as a group that lists no fork of it.
    #[test]
    fn no_forks_leaves_the_repository_body_and_etag_resource_as_main() {
        let id = RepoId(DbId(40));
        let main = json!({ "forks": 0, "forks_count": 0, "network_count": 0, "fork": false });
        for answer in [None, Some(json!({ "forks": [], "total": 0 })), Some(json!({ "forks": [] }))] {
            let f = super::ForkFields::of(answer.as_ref(), false);
            assert_eq!(f, super::ForkFields::default());
            assert!(!f.moves());
            assert_eq!(f.resource(id), "repos/40");
            let mut body = main.clone();
            f.render(&mut body);
            assert_eq!(body, main);
        }
    }

    /// Root 40, its fork 41, and 41's fork 42: the root and the middle fork each have one direct fork in a network of
    /// two; the deepest is a fork with none. Each one's ETag resource names its counts, and the answers differ.
    #[test]
    fn a_fork_of_a_fork_counts_once_directly_and_twice_in_the_network() {
        let (root, mid, deep) = (RepoId(DbId(40)), RepoId(DbId(41)), RepoId(DbId(42)));
        let mut fold = graftyard_git::network::NetworkFold::new(NetworkId::of_root(root));
        fold.forks.insert(mid, root);
        fold.forks.insert(deep, mid);
        // The site's `{"forks": parent}` answer (`workers/site/src/family.rs`, `Network::read_json`).
        let answer = |p: RepoId| {
            json!({ "forks": fold.forks_of(p).map(|r| r.0.0).collect::<Vec<_>>(),
            "total": fold.forks.len() })
        };
        let fields = |r: RepoId, fork: bool| super::ForkFields::of(Some(&answer(r)), fork);

        let f = fields(root, false);
        assert_eq!(f, super::ForkFields { direct: 1, total: 2, fork: false });
        let mut body = json!({ "forks": 0, "forks_count": 0, "network_count": 0, "fork": false });
        f.render(&mut body);
        assert_eq!(body, json!({ "forks": 1, "forks_count": 1, "network_count": 2, "fork": false }));
        assert_eq!(f.resource(root), "repos/40/forks/1/2");

        let f = fields(mid, true);
        assert_eq!(f, super::ForkFields { direct: 1, total: 2, fork: true });
        let mut body = json!({ "fork": false });
        f.render(&mut body);
        assert_eq!(body, json!({ "forks": 1, "forks_count": 1, "network_count": 2, "fork": true }));

        // A fork with no forks of its own still moves: `fork: true`, and a tag of its own.
        let f = fields(deep, true);
        assert_eq!(f, super::ForkFields { direct: 0, total: 2, fork: true });
        assert!(f.moves());
        assert_eq!(f.resource(deep), "repos/42/forks/0/2");

        // A member of the release before `total` answers the direct forks alone, read as the network's total.
        assert_eq!(
            super::ForkFields::of(Some(&json!({ "forks": [41] })), false),
            super::ForkFields { direct: 1, total: 1, fork: false }
        );
        // A read that failed renders zeros; a fork still renders as one.
        assert_eq!(super::ForkFields::of(None, true), super::ForkFields { direct: 0, total: 0, fork: true });
    }
}
