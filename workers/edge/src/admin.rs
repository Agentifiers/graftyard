//! The site-admin console's API under `/api/graftyard/v1/admin/` (M7-WP13; `design/SHARED.md`, "Identity and tokens",
//! `SiteAdmin`, and "Repository repair, tombstones, and retention", Tombstones; `decisions/DECISIONS.md`,
//! "`site-admin`"). The console in `web/` (`src/areas/admin/graftyard-admin-api.ts`) calls these, behind Cloudflare
//! Access on its own hostname; the API checks the caller itself, so Access is a second door, not the only one.
//!
//! - **Who.** A site admin: an admin of the install's own org, whose `Authz` fold the edge reads fresh, as `purge`
//!   does. Anyone else gets 404, so the routes do not show which accounts or repositories exist. Every write's leader
//!   checks the admin again against the fold its entry read.
//! - **Accounts.** `GET /accounts/{login}`, and `DELETE` it (`AuthzOp::DeleteAccount`, kept `RETAIN_DELETED_MS`),
//!   and `POST /accounts/{login}/undelete` (`UndeleteAccount`), both on the account's own `Authz` chain. The `Account`
//!   row's suspension follows through the `Audit` finisher (`Owed::Account`).
//! - **Repositories.** `GET /owners/{login}/deleted` lists the owner's names held `Deleted`.
//!   `POST /repos/{o}/{r}/undelete` commits `UndeleteRepo` on the owner's chain, the commit point, then the chain's
//!   own `Lifecycle::Undelete` in band; the finisher does it if this edge dies between (`Owed::Undelete`).
//!   `POST /repos/{o}/{r}/unlock` commits a `SiteAdminCmd` on the repository chain, and `GET /repos/{o}/{r}/audit`
//!   reads its `site_admin_log`.
//! - **Each write** carries `{"reason": ..}`, which every event records with the admin. Each needs its format enabled
//!   (Authz 0x12.18, repository 32.46) and answers 503 until `FormatsEnable` enables it.

use graftyard_identity::{
    Actor, AuthzFold, AuthzRead, RETAIN_DELETED_MS, RepoEntry, RepoName, SITE_ADMIN_REASON_MAX, install_account,
};
use graftyard_types::{AccountId, ChainId, RepoId, Timestamp};
use graftyard_wire::Reply;
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;

pub const PREFIX: &str = "/api/graftyard/v1/admin/";
const DOC: &str = "graftyard";

fn iso(t: Timestamp) -> String {
    graftyard_wire::time::iso(t)
}

fn off(f: graftyard_raft::Format) -> Reply {
    crate::api::unavailable(&format!(
        "site-admin writes need record format {}.{}, which FormatsEnable has not enabled",
        f.family, f.version
    ))
}

/// The route, or `None` for another path. `instance-auth` and `repos/{id}/purge` have their own modules.
pub async fn route(c: &Ctx<'_>, req: &mut Request, path: &str) -> Result<Option<Reply>> {
    let Some(rest) = path.strip_prefix(PREFIX) else { return Ok(None) };
    let parts: Vec<&str> = rest.split('/').collect();
    let m = req.method();
    let known = matches!(
        (&m, parts.as_slice()),
        (Method::Get | Method::Delete, ["accounts", _])
            | (Method::Post, ["accounts", _, "undelete"])
            | (Method::Get, ["owners", _, "deleted"])
            | (Method::Post, ["repos", _, _, "undelete" | "unlock"])
            | (Method::Get, ["repos", _, _, "audit"])
    );
    if !known {
        return Ok(None);
    }
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Some(Reply::error(401, "Requires authentication", "rest")));
    };
    let Actor::User(admin) = who.actor else { return Ok(Some(Reply::not_found())) };
    match site_fold(c).await {
        Ok(f) if f.is_admin(admin) => {}
        Ok(_) => return Ok(Some(Reply::not_found())),
        Err(r) => return Ok(Some(r)),
    }
    let reason = || async {
        let b = req.clone()?.json::<Value>().await.unwrap_or(Value::Null);
        Ok::<_, Error>(b)
    };
    let r = match (m, parts.as_slice()) {
        (Method::Get, ["accounts", login]) => account(c, login).await,
        (Method::Delete, ["accounts", login]) => {
            let b = reason().await?;
            delete_account(c, &who, login, &b).await
        }
        (Method::Post, ["accounts", login, "undelete"]) => {
            let b = reason().await?;
            undelete_account(c, &who, login, &b).await
        }
        (Method::Get, ["owners", login, "deleted"]) => deleted_repos(c, login).await,
        (Method::Post, ["repos", o, r, "undelete"]) => {
            let b = reason().await?;
            undelete_repo(c, &who, o, r, &b).await
        }
        (Method::Post, ["repos", o, r, "unlock"]) => {
            let b = reason().await?;
            unlock(c, &who, o, r, &b).await
        }
        (Method::Get, ["repos", o, r, "audit"]) => audit(c, o, r).await,
        _ => unreachable!("matched above"),
    };
    Ok(Some(r.unwrap_or_else(|e| crate::api::unavailable(&e))))
}

/// The install's own `Authz` fold, read fresh.
pub(crate) async fn site_fold(c: &Ctx<'_>) -> std::result::Result<AuthzFold, Reply> {
    let install = install_account();
    let Some(record) = crate::placement(c, install).await.map_err(|e| crate::api::unavailable(&e))? else {
        return Err(Reply::not_found());
    };
    crate::authz_read_as(c, install, &record, false)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| crate::api::unavailable("the install's Authz chain did not answer; retry"))
}

/// The body's reason: present, not blank, at most `SITE_ADMIN_REASON_MAX` bytes; else GitHub's 422.
fn reason_of(b: &Value) -> std::result::Result<Box<str>, Reply> {
    match b["reason"].as_str().map(str::trim) {
        Some(r) if !r.is_empty() && r.len() <= SITE_ADMIN_REASON_MAX => Ok(r.into()),
        _ => Err(Reply::error(422, "A reason of 1 to 512 bytes is required", DOC)),
    }
}

/// An account by login, and its own `Authz` fold.
async fn account_fold(c: &Ctx<'_>, login: &str) -> std::result::Result<Option<(AccountId, bool, AuthzFold)>, String> {
    let Some((id, kind)) = crate::ident::account_of(c, login).await? else { return Ok(None) };
    let Some(f) = crate::ident::authz_of(c, id).await? else { return Ok(None) };
    Ok(Some((id, kind == graftyard_identity::AccountKind::Org, f)))
}

/// The account's `Account` row's `suspended`, from its home `Names` shard.
async fn suspended(c: &Ctx<'_>, id: AccountId) -> std::result::Result<bool, String> {
    Ok(crate::account_row(c, id).await?.is_some_and(|r| r.suspended))
}

fn account_json(login: &str, id: AccountId, org: bool, suspended: bool, f: &AuthzFold) -> Value {
    let deleted = f.tombstone().map(|t| {
        json!({ "retain_until": iso(t.retain_until), "deleted_at": iso(Timestamp(t.retain_until.0.saturating_sub(RETAIN_DELETED_MS))),
            "deleted_by": t.actor.0.0 })
    });
    json!({ "id": id.0.0, "login": login, "kind": if org { "organization" } else { "user" },
        "suspended": suspended, "deleted": deleted })
}

async fn account(c: &Ctx<'_>, login: &str) -> std::result::Result<Reply, String> {
    let Some((id, org, f)) = account_fold(c, login).await? else { return Ok(Reply::not_found()) };
    let s = suspended(c, id).await?;
    Ok(Reply::json(200, account_json(login, id, org, s, &f)))
}

/// A site admin's op on `owner`'s `Authz` chain; the refusal, if any, mapped to the console's 409 and 422.
pub(crate) async fn commit_authz(
    c: &Ctx<'_>,
    who: &graftyard_identity::Principal,
    owner: AccountId,
    op: graftyard_identity::AuthzOp,
) -> std::result::Result<std::result::Result<Value, Reply>, String> {
    if !c.cfg.enabled.contains(&graftyard_identity::AUTHZ_FORMAT_V18) {
        return Ok(Err(off(graftyard_identity::AUTHZ_FORMAT_V18)));
    }
    let cmd = json!({ "cred": who.credential_shard(), "op": op });
    let done = match crate::ident::commit_owner(c, ChainId::Authz(owner), owner, cmd).await {
        Ok(d) => d,
        Err(x) => return Ok(Err(x)),
    };
    Ok(match crate::ident::refused(&done).as_deref() {
        None => Ok(done),
        Some("RetentionEnded") => Err(conflict("The retention period has ended; the object can no longer be restored")),
        Some("NotDeleted") => Err(conflict("It is not deleted")),
        Some("AlreadyDeleted") => Err(conflict("It is already deleted")),
        Some("Forbidden") => {
            Err(conflict("A site admin cannot do this here (the install's own account, or an owner that is deleted)"))
        }
        Some("BadRecord") => Err(Reply::error(422, "The reason or retention is out of range", DOC)),
        Some(e) => return Err(format!("the site-admin write did not commit: {e}")),
    })
}

fn conflict(message: &str) -> Reply {
    Reply::json(409, json!({ "message": message, "documentation_url": DOC }))
}

async fn delete_account(
    c: &Ctx<'_>,
    who: &graftyard_identity::Principal,
    login: &str,
    b: &Value,
) -> std::result::Result<Reply, String> {
    let reason = match reason_of(b) {
        Ok(r) => r,
        Err(x) => return Ok(x),
    };
    let Some((id, _, _)) = account_fold(c, login).await? else { return Ok(Reply::not_found()) };
    let row = crate::account_row(c, id).await?;
    let was = row.is_some_and(|r| r.suspended);
    let retain_until = Timestamp(crate::now().0 + crate::retain_ms(c));
    let op = graftyard_identity::AuthzOp::DeleteAccount { retain_until, suspended: was, reason };
    if let Err(x) = commit_authz(c, who, id, op).await? {
        return Ok(x);
    }
    put_suspended(c, login, id, row, true).await;
    Ok(Reply::empty(204))
}

/// F237: the account row's `suspended` set in band after its delete or undelete committed, so the account's own tokens
/// stop, or start again, at once (`authenticate` reads the row with the token); the `Audit` finisher does it if this
/// fails (`Owed::Account`).
pub(crate) async fn put_suspended(
    c: &Ctx<'_>,
    login: &str,
    id: AccountId,
    row: Option<graftyard_identity::AccountRow>,
    suspended: bool,
) {
    let Some(graftyard_identity::finish::Step::Names(chain, cmd)) =
        graftyard_identity::finish::put_account(id, row, suspended)
    else {
        return;
    };
    let done = match serde_json::to_value(&cmd) {
        Ok(cmd) => crate::ident::commit_system(c, chain, cmd).await,
        Err(e) => return console_error!("account {login}: the row's suspension is left to the finisher: {e}"),
    };
    if !matches!(&done, Ok(d) if crate::ident::refused(d).is_none()) {
        console_error!("account {login}: the row's suspension is left to the finisher");
    }
}

async fn undelete_account(
    c: &Ctx<'_>,
    who: &graftyard_identity::Principal,
    login: &str,
    b: &Value,
) -> std::result::Result<Reply, String> {
    let reason = match reason_of(b) {
        Ok(r) => r,
        Err(x) => return Ok(x),
    };
    let Some((id, _, f)) = account_fold(c, login).await? else { return Ok(Reply::not_found()) };
    let op = graftyard_identity::AuthzOp::UndeleteAccount { reason };
    if let Err(x) = commit_authz(c, who, id, op).await? {
        return Ok(x);
    }
    // The row goes back to what it was before the delete, as the finisher's `Owed::Account` does.
    if let Some(t) = f.tombstone() {
        put_suspended(c, login, id, crate::account_row(c, id).await?, t.suspended).await;
    }
    account(c, login).await
}

async fn deleted_repos(c: &Ctx<'_>, login: &str) -> std::result::Result<Reply, String> {
    let Some((_, _, f)) = account_fold(c, login).await? else { return Ok(Reply::not_found()) };
    let rows: Vec<Value> = f
        .names
        .iter()
        .filter_map(|(k, e)| match e {
            RepoEntry::Deleted { repo, retain_until } => Some(json!({
                "id": repo.0.0, "name": k.as_str(), "full_name": format!("{login}/{}", k.as_str()),
                "deleted_at": iso(Timestamp(retain_until.0.saturating_sub(RETAIN_DELETED_MS))),
                "retain_until": iso(*retain_until), "deleted_by": null,
            })),
            _ => None,
        })
        .collect();
    Ok(Reply::json(200, Value::Array(rows)))
}

/// The repository chain's command, committed under this request's id through the owner's record.
async fn commit_repo(c: &Ctx<'_>, repo: RepoId, owner: AccountId, cmd: Value) -> std::result::Result<Value, String> {
    let record = crate::placement(c, owner).await?.ok_or("the owner has no placement record")?;
    let b = c.bindings();
    let rid = graftyard_types::RequestId(graftyard_types::Ulid(c.rid.0.0 ^ 0x5a));
    graftyard_lookup::commit_as(&b, ChainId::Repo(repo), &record, rid, cmd).await
}

async fn undelete_repo(
    c: &Ctx<'_>,
    who: &graftyard_identity::Principal,
    owner: &str,
    name: &str,
    b: &Value,
) -> std::result::Result<Reply, String> {
    let reason = match reason_of(b) {
        Ok(r) => r,
        Err(x) => return Ok(x),
    };
    let site = graftyard_git::repo::REPO_FORMAT_SITE_ADMIN;
    if !c.cfg.enabled.contains(&site) {
        return Ok(off(site));
    }
    let Ok(n) = RepoName::parse(name) else { return Ok(Reply::not_found()) };
    let Some((id, _, f)) = account_fold(c, owner).await? else { return Ok(Reply::not_found()) };
    let Some(RepoEntry::Deleted { repo, .. }) = f.name(&n.key()) else {
        return Ok(conflict("No deleted repository holds this name"));
    };
    let op = graftyard_identity::AuthzOp::UndeleteRepo { key: n.key(), repo, reason: reason.clone() };
    if let Err(x) = commit_authz(c, who, id, op).await? {
        return Ok(x);
    }
    // The chain's own undelete, in band; the `Audit` finisher does it if this fails (`Owed::Undelete`).
    let admin = who.actor.user().map(|u| u.0).expect("a site admin is a user");
    let cmd = graftyard_git::lifecycle::Lifecycle {
        op: graftyard_git::lifecycle::LifecycleOp::Undelete { admin, reason },
        request: c.rid,
    };
    if let Err(e) = commit_repo(c, repo, id, json!({ "lifecycle": cmd })).await {
        console_error!("undelete {owner}/{name}: the chain's undelete is left to the finisher: {e}");
    }
    Ok(Reply::json(200, json!({ "full_name": format!("{owner}/{name}"), "id": repo.0.0 })))
}

/// The repository a live name resolves to on its owner's fold, with no read gate: the caller is a site admin.
async fn live_repo(c: &Ctx<'_>, owner: &str, name: &str) -> std::result::Result<Option<(RepoId, AccountId)>, String> {
    let Ok(n) = RepoName::parse(name) else { return Ok(None) };
    let Some((id, _, f)) = account_fold(c, owner).await? else { return Ok(None) };
    Ok(match f.name(&n.key()) {
        Some(RepoEntry::Live { repo, .. } | RepoEntry::Deleted { repo, .. }) => Some((repo, id)),
        _ => None,
    })
}

async fn unlock(
    c: &Ctx<'_>,
    who: &graftyard_identity::Principal,
    owner: &str,
    name: &str,
    b: &Value,
) -> std::result::Result<Reply, String> {
    let reason = match reason_of(b) {
        Ok(r) => r,
        Err(x) => return Ok(x),
    };
    let minutes = b["minutes"].as_u64().unwrap_or(0);
    if !(1..=graftyard_git::site_admin::UNLOCK_MAX_MS / 60_000).contains(&minutes) {
        return Ok(Reply::error(422, "minutes is 1 to 120", DOC));
    }
    let site = graftyard_git::repo::REPO_FORMAT_SITE_ADMIN;
    if !c.cfg.enabled.contains(&site) {
        return Ok(off(site));
    }
    let Some((repo, id)) = live_repo(c, owner, name).await? else { return Ok(Reply::not_found()) };
    let until = Timestamp(crate::now().0 + minutes * 60_000);
    let cmd = graftyard_git::site_admin::SiteAdminCmd {
        cred: who.credential_shard(),
        until,
        reason: reason.clone(),
        request: c.rid,
    };
    let done = commit_repo(c, repo, id, json!({ "siteAdmin": cmd })).await?;
    if let Some(r) = done.get("refused") {
        let status = r["status"].as_u64().unwrap_or(409) as u16;
        return Ok(match status {
            404 => Reply::not_found(),
            422 => Reply::error(422, "The reason or duration is out of range", DOC),
            _ => conflict("The repository is deleted; undelete it first"),
        });
    }
    let admin = crate::ident::login(c, who.actor.user().expect("a user").0).await.unwrap_or_default();
    Ok(Reply::json(201, json!({ "until": iso(until), "admin": admin, "reason": &*reason })))
}

async fn audit(c: &Ctx<'_>, owner: &str, name: &str) -> std::result::Result<Reply, String> {
    let Some((repo, id)) = live_repo(c, owner, name).await? else { return Ok(Reply::not_found()) };
    let record = crate::placement(c, id).await?.ok_or("the owner has no placement record")?;
    let q = json!({ "q": { "siteAdmin": null } }).to_string();
    let Some((v, _, _)) =
        graftyard_lookup::call_opt(&c.bindings(), ChainId::Repo(repo), &record, "/read", q.as_bytes()).await?
    else {
        return Ok(Reply::not_found());
    };
    let rows: Vec<graftyard_git::tiers::SiteAdminRow> =
        serde_json::from_value(v["value"]["log"].clone()).unwrap_or_default();
    let mut out = Vec::new();
    for r in rows.iter().rev() {
        let admin = crate::ident::login(c, r.admin).await.unwrap_or_else(|| r.admin.0.0.to_string());
        let action = match r.action {
            graftyard_git::issues::SiteAdminAction::Unlock => "unlock",
            graftyard_git::issues::SiteAdminAction::Bypass => "bypass",
            graftyard_git::issues::SiteAdminAction::Undelete => "undelete",
        };
        out.push(json!({ "at": iso(r.at), "admin": admin, "action": action, "reason": &*r.reason,
            "until": r.until.map(iso) }));
    }
    Ok(Reply::json(200, Value::Array(out)))
}

/// Whether `who` holds a live unlock of `repo` and is a site admin now: the edge then reads the repository for them,
/// and sends their writes as `Actor::SiteAdmin` (32.46), whose leader checks both again and audits each write.
pub(crate) async fn unlocked(c: &Ctx<'_>, who: &graftyard_identity::Principal, repo: RepoId, owner: AccountId) -> bool {
    let Actor::User(u) = who.actor else { return false };
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_SITE_ADMIN) {
        return false;
    }
    let Ok(Some(record)) = crate::placement(c, owner).await else { return false };
    let q = json!({ "q": { "siteAdmin": u.0.0 } }).to_string();
    let Ok(Some((v, _, _))) =
        graftyard_lookup::call_opt(&c.bindings(), ChainId::Repo(repo), &record, "/read", q.as_bytes()).await
    else {
        return false;
    };
    let live = v["value"]["unlock"]["until"].as_u64().is_some_and(|t| t > crate::now().0);
    live && site_fold(c).await.is_ok_and(|f| f.is_admin(u))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_required_and_bounded() {
        assert!(reason_of(&json!({ "reason": "INC-1" })).is_ok());
        assert!(reason_of(&json!({ "reason": "  " })).is_err());
        assert!(reason_of(&json!({})).is_err());
        assert!(reason_of(&json!({ "reason": "x".repeat(SITE_ADMIN_REASON_MAX + 1) })).is_err());
    }
}
