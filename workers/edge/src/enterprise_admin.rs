//! GHES 3.22's `rest:enterprise-admin` user and org administration (`build/BUILD-PLAN.md`, M7-WP13; replies from
//! `graftyard_api::enterprise_admin`). Every route maps onto an op that already exists:
//!
//! - `PUT` and `DELETE /users/{u}/suspended`: `NamesOp::PutAccount` on the account's home shard
//!   (`graftyard_identity::finish::put_account`), which `authenticate` reads with every token.
//! - `POST /admin/users`: a signup's steps without an address or password (`crate::mail::open_account`).
//! - `PATCH /admin/users/{u}` and `PATCH /admin/organizations/{org}`: `graftyard_identity::edge::rename`, as the
//!   operator, with the account's own kind.
//! - `DELETE /admin/users/{u}`: the console's `AuthzOp::DeleteAccount`, kept `RETAIN_DELETED_MS` and undeletable
//!   (`crate::admin`), then the row suspended in band.
//! - `POST /admin/organizations`: `open_account` as an org, then `AuthzOp::SetMember` with `admin` as its admin.
//! - `POST` and `DELETE /admin/users/{u}/authorizations`: a real `gho_` for the user (`TokensOp::StoreWith`, its
//!   `fields.client` `IMPERSONATION_CLIENT`), listed as `impersonation by <admin> (<id>)`; the `DELETE` revokes each
//!   one the admin listed (`TokensOp::Revoke`) and unlists it. The reply's `scopes` and `X-OAuth-Scopes` are what the
//!   token stores: the scopes asked once Tokens 0x11.6 is enabled (M7-WP16), `repo` before that (F265).
//!
//! **Who.** A site admin only, by the install's `Authz` fold read fresh, as `crate::admin` checks; anyone else gets 404,
//! so the routes show no account. **Audit first.** Each write commits `IdentityOp::AdminAudit` (format 0x14.9) under the
//! admin's own credential before its op: on the target user's `Identity` chain, or the admin's own for an org or a user
//! not yet created. A refused audit refuses the request and sends no op (`decisions/DECISIONS.md`, "`admin-audit`").
//! Until `FormatsEnable` enabled 0x14.9 every route answers 404 for everyone, as before, so no client that has not opted
//! in sees a reply change.

use graftyard_api::enterprise_admin::{
    IMPERSONATION_CLIENT, authorization, impersonated_by, impersonation_title, organization_simple, rename_queued,
};
use graftyard_identity::{AccountKind, Actor, AuthzRead, Login, Principal, TokenKind, UserId};
use graftyard_types::{AccountId, ChainId, Timestamp};
use graftyard_wire::{Host, Reply};
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;
use crate::ident::{commit_owner, commit_system, refused};

const DOC: &str = "rest/enterprise-admin";

/// The `rest:enterprise-admin` routes this module answers, by method and path segments.
pub fn ours(m: &Method, segs: &[&str]) -> bool {
    matches!(
        (m, segs),
        (Method::Put | Method::Delete, ["users", _, "suspended"])
            | (Method::Post, ["admin", "users"])
            | (Method::Patch | Method::Delete, ["admin", "users", _])
            | (Method::Post | Method::Delete, ["admin", "users", _, "authorizations"])
            | (Method::Post, ["admin", "organizations"])
            | (Method::Patch, ["admin", "organizations", _])
    )
}

/// One `ours` route, once 0x14.9 is enabled: 401 with no token, 404 for anyone but a site admin.
pub async fn route(c: &Ctx<'_>, req: &mut Request, segs: &[&str]) -> Result<Reply> {
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", DOC));
    };
    let Actor::User(admin) = who.actor else { return Ok(Reply::not_found()) };
    match crate::admin::site_fold(c).await {
        Ok(f) if admits(&f, who.actor) => {}
        Ok(_) => return Ok(Reply::not_found()),
        Err(r) => return Ok(r),
    }
    let Some(admin_login) = crate::ident::login(c, admin.0).await else {
        return Ok(crate::api::unavailable("the admin's login did not answer; retry"));
    };
    let Ok(host) = Host::new(&c.cfg.host, false) else { return Ok(crate::api::unavailable("host")) };
    let body: Value = serde_json::from_slice(&req.bytes().await.unwrap_or_default()).unwrap_or(Value::Null);
    let a = Admin { c, who: &who, id: admin.0, login: &admin_login, host: &host };
    let r = match (req.method(), segs) {
        (m @ (Method::Put | Method::Delete), ["users", u, "suspended"]) => a.suspend(u, m == Method::Put, &body).await,
        (Method::Post, ["admin", "users"]) => a.create_user(&body).await,
        (Method::Patch, ["admin", "users", u]) => a.rename(u, false, &body).await,
        (Method::Delete, ["admin", "users", u]) => a.delete_user(u).await,
        (Method::Post, ["admin", "users", u, "authorizations"]) => a.impersonate(u, &body).await,
        (Method::Delete, ["admin", "users", u, "authorizations"]) => a.end_impersonation(u).await,
        (Method::Post, ["admin", "organizations"]) => a.create_org(&body).await,
        (Method::Patch, ["admin", "organizations", o]) => a.rename(o, true, &body).await,
        _ => Ok(Reply::not_found()),
    };
    Ok(r.unwrap_or_else(|x| x))
}

/// Whether `actor` may use these routes by the install's `Authz` fold: a user who is a site admin. An App, a user who
/// is only a member of the install's org, and an admin of any other org are not.
fn admits(install: &graftyard_identity::AuthzFold, actor: Actor) -> bool {
    matches!(actor, Actor::User(u) if graftyard_identity::site_admin(&[install], u))
}

type Answer = std::result::Result<Reply, Reply>;

/// A site admin's request: the admin, with its login for audit lines, and this install's host for replies.
struct Admin<'a, 'c> {
    c: &'a Ctx<'c>,
    who: &'a Principal,
    id: AccountId,
    login: &'a str,
    host: &'a Host,
}

fn invalid(resource: &'static str, field: &'static str, code: &'static str, message: &str) -> Reply {
    let e = graftyard_wire::FieldError { resource, field, code };
    Reply::json(422, graftyard_wire::validation_error(message, DOC, &[e]))
}

/// The body's `reason`, cut to `ADMIN_AUDIT_MAX` bytes on a character boundary, or GHES's default line naming the
/// admin.
fn reason(b: &Value, default: &str) -> String {
    let r = b["reason"].as_str().map(str::trim).filter(|r| !r.is_empty()).unwrap_or(default);
    let mut end = r.len().min(graftyard_identity::ADMIN_AUDIT_MAX);
    while !r.is_char_boundary(end) {
        end -= 1;
    }
    r[..end].to_owned()
}

/// A login the body names under `field`, or GHES's 422.
fn login_field(b: &Value, field: &'static str, resource: &'static str) -> std::result::Result<Login, Reply> {
    match b[field].as_str().map(|s| Login::parse(s.trim())) {
        Some(Ok(l)) if !l.key().is_reserved() => Ok(l),
        Some(_) => {
            Err(invalid(resource, field, "invalid", "Login may only contain letters, digits, and single hyphens"))
        }
        None => Err(invalid(resource, field, "missing_field", &format!("{field} is required"))),
    }
}

impl Admin<'_, '_> {
    /// `AdminAudit` on `on`'s `Identity` chain, under the admin's own credential; `Err` refuses the request.
    async fn audit(&self, on: AccountId, action: &str, reason: &str) -> std::result::Result<(), Reply> {
        let op = json!({ "AdminAudit": { "admin": self.id, "admin_login": self.login, "action": action,
            "reason": reason } });
        let cmd = json!({ "cred": self.who.credential_shard(), "op": op });
        let done = commit_owner(self.c, ChainId::Identity(on), on, cmd).await?;
        match refused(&done) {
            None if done.get("ok").is_some() => Ok(()),
            e => Err(crate::api::unavailable(&format!(
                "the audit line did not commit, so nothing was done: {}",
                e.unwrap_or_else(|| done.to_string())
            ))),
        }
    }

    /// An account by login, with its kind; 404 for none.
    async fn account(&self, login: &str) -> std::result::Result<(AccountId, AccountKind), Reply> {
        match crate::ident::account_of(self.c, login).await {
            Ok(Some(a)) => Ok(a),
            Ok(None) => Err(Reply::error(404, "Not Found", DOC)),
            Err(e) => Err(crate::api::unavailable(&e)),
        }
    }

    /// A user by login: 404 for none or for an org.
    async fn user(&self, login: &str) -> std::result::Result<AccountId, Reply> {
        match self.account(login).await? {
            (a, AccountKind::User) => Ok(a),
            _ => Err(Reply::error(404, "Not Found", DOC)),
        }
    }

    /// `PUT` and `DELETE /users/{u}/suspended`: the row's `suspended`, set in band; never the admin's own account.
    async fn suspend(&self, login: &str, on: bool, b: &Value) -> Answer {
        let u = self.user(login).await?;
        if u == self.id {
            return Err(Reply::error(403, "You cannot suspend yourself.", DOC));
        }
        let (action, verb) = if on { ("suspend", "Suspended") } else { ("unsuspend", "Unsuspended") };
        let why = reason(b, &format!("{verb} via API by {}", self.login));
        let row = crate::account_row(self.c, u).await.map_err(|e| crate::api::unavailable(&e))?;
        self.audit(u, action, &why).await?;
        if let Some(graftyard_identity::finish::Step::Names(chain, cmd)) =
            graftyard_identity::finish::put_account(u, row, on)
        {
            let cmd = serde_json::to_value(&cmd).map_err(|e| crate::api::unavailable(&e.to_string()))?;
            let done = commit_system(self.c, chain, cmd).await?;
            if let Some(e) = refused(&done) {
                return Err(crate::api::unavailable(&format!("the account row was refused: {e}")));
            }
        }
        Ok(Reply::empty(204))
    }

    /// `POST /admin/users`: an account under `login`, which signs in once its owner sets a password (`suspended`
    /// creates it suspended). The account has no chain before it exists, so the audit goes on the admin's own first.
    async fn create_user(&self, b: &Value) -> Answer {
        let login = login_field(b, "login", "User")?;
        let suspended = b["suspended"].as_bool().unwrap_or(false);
        let why = format!("{}{}", login.as_str(), if suspended { ", suspended" } else { "" });
        self.audit(self.id, "create_user", &why).await?;
        let Some(u) = crate::mail::open_account(self.c, &login, AccountKind::User).await? else {
            return Err(invalid("User", "login", "already_exists", "login is already taken"));
        };
        if suspended {
            let row = crate::account_row(self.c, u).await.map_err(|e| crate::api::unavailable(&e))?;
            if let Some(graftyard_identity::finish::Step::Names(chain, cmd)) =
                graftyard_identity::finish::put_account(u, row, true)
            {
                let cmd = serde_json::to_value(&cmd).map_err(|e| crate::api::unavailable(&e.to_string()))?;
                commit_system(self.c, chain, cmd).await?;
            }
        }
        let v = graftyard_api::wire::account_json(self.host, u, login.as_str(), false, false);
        Ok(Reply::json(201, v))
    }

    /// `PATCH /admin/users/{u}` and `PATCH /admin/organizations/{org}`: the rename's steps as the operator.
    async fn rename(&self, login: &str, org: bool, b: &Value) -> Answer {
        let (a, kind) = self.account(login).await?;
        if (kind == AccountKind::Org) != org {
            return Err(Reply::error(404, "Not Found", DOC));
        }
        let resource = if org { "Organization" } else { "User" };
        let new = login_field(b, "login", resource)?;
        let old = Login::parse(login).map_err(|_| Reply::error(404, "Not Found", DOC))?;
        let on = if org { self.id } else { a };
        self.audit(on, if org { "rename_org" } else { "rename_user" }, &format!("{login} to {}", new.as_str())).await?;
        for (i, step) in graftyard_identity::edge::rename(a, kind, graftyard_types::CredentialShard::NONE, &old, &new)
            .into_iter()
            .enumerate()
        {
            let graftyard_identity::finish::Step::Names(chain, cmd) = step else { continue };
            let cmd = serde_json::to_value(&cmd).map_err(|e| crate::api::unavailable(&e.to_string()))?;
            let done = commit_system(self.c, chain, cmd).await?;
            match refused(&done).as_deref() {
                None => {}
                Some("Taken") if i == 0 => {
                    return Err(invalid(resource, "login", "already_exists", "login is already taken"));
                }
                Some(e) => return Err(crate::api::unavailable(&format!("the rename's {chain} step was refused: {e}"))),
            }
        }
        Ok(Reply::json(202, rename_queued(self.host, org, a)))
    }

    /// `DELETE /admin/users/{u}`: the console's delete, so the account stays undeletable for `RETAIN_DELETED_MS`.
    async fn delete_user(&self, login: &str) -> Answer {
        let u = self.user(login).await?;
        if u == self.id {
            return Err(Reply::error(403, "You cannot delete yourself.", DOC));
        }
        let why = format!("deleted via API by {}", self.login);
        self.audit(u, "delete_user", &why).await?;
        let row = crate::account_row(self.c, u).await.map_err(|e| crate::api::unavailable(&e))?;
        let was = row.as_ref().is_some_and(|r| r.suspended);
        let retain_until = Timestamp(crate::now().0 + crate::retain_ms(self.c));
        let op = graftyard_identity::AuthzOp::DeleteAccount { retain_until, suspended: was, reason: why.into() };
        crate::admin::commit_authz(self.c, self.who, u, op).await.map_err(|e| crate::api::unavailable(&e))??;
        crate::admin::put_suspended(self.c, login, u, row, true).await;
        Ok(Reply::empty(204))
    }

    /// `POST /admin/users/{u}/authorizations`: a new `gho_` for the user, listed under the admin's name.
    async fn impersonate(&self, login: &str, b: &Value) -> Answer {
        let u = self.user(login).await?;
        let asked: Vec<&str> = b["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let title = impersonation_title(self.login, self.id);
        // M7-WP16: the token stores the scopes asked once Tokens 0x11.6 is enabled, and `repo` before that (F265).
        let scopes = if self.c.cfg.enabled.contains(&graftyard_identity::TOKENS_FORMAT_V6) {
            graftyard_identity::ScopeSet::parse(asked.iter().copied())
        } else {
            graftyard_identity::ScopeSet(1)
        };
        let why = format!("{title}; asked for scopes [{}], given {}", asked.join(","), scopes.names().join(","));
        self.audit(u, "impersonate", &why).await?;
        let fam = graftyard_identity::Family::Na;
        let (secret, _) = graftyard_identity::draw_secret(crate::ident::rand_u64, fam)
            .map_err(|e| crate::api::unavailable(&e.to_string()))?;
        let kind = TokenKind::OAuth;
        let tok =
            graftyard_identity::OpaqueToken::new(kind, secret).ok_or_else(|| crate::api::unavailable("token kind"))?;
        let client = graftyard_identity::ClientId::parse(IMPERSONATION_CLIENT).expect("a client id");
        let fields = graftyard_identity::TokenFields { client: Some(client), ..Default::default() };
        let cmd = json!({ "cred": { "account": null, "key": null }, "op": { "StoreWith": {
            "hash": tok.hash(), "kind": kind, "account": u, "scopes": scopes.0, "expires": null, "fields": fields } } });
        let done = commit_system(self.c, ChainId::Tokens(tok.shard()), cmd).await?;
        if done.get("ok").is_none() {
            return Err(crate::api::unavailable(&format!("the token did not commit: {done}")));
        }
        let cred = graftyard_identity::CredentialRef::Token { hash: tok.hash(), kind };
        crate::ident::list_credential(self.c, u, cred, &title).await;
        let user = graftyard_api::wire::account_json(self.host, u, login, false, false);
        let v = authorization(self.host, &tok.text(), &tok.hash(), &title, scopes, user, crate::now());
        Ok(Reply::json(201, v).with("x-oauth-scopes", scopes.header()))
    }

    /// `DELETE /admin/users/{u}/authorizations`: every impersonation token this admin listed on the user, revoked.
    async fn end_impersonation(&self, login: &str) -> Answer {
        let u = self.user(login).await?;
        let mine: Vec<[u8; 32]> = crate::keys::credentials(self.c, u)
            .await
            .map_err(|e| crate::api::unavailable(&e.to_string()))?
            .into_iter()
            .filter(|(_, kind, title)| *kind == TokenKind::OAuth && impersonated_by(title, self.id))
            .map(|(hash, _, _)| hash)
            .collect();
        if mine.is_empty() {
            return Ok(Reply::empty(204));
        }
        self.audit(u, "end_impersonation", &format!("{} token(s) revoked", mine.len())).await?;
        for hash in mine {
            let tokens = ChainId::Tokens(graftyard_identity::shard_of_hash(&hash));
            let revoke = json!({ "cred": { "account": null, "key": null }, "op": { "Revoke": { "hash": hash } } });
            let done = commit_system(self.c, tokens, revoke).await?;
            if let Some(e) = refused(&done).filter(|e| e != "AlreadyRevoked" && e != "NoToken") {
                return Err(crate::api::unavailable(&format!("the revocation was refused: {e}")));
            }
            let cred = json!({ "Token": { "hash": hash, "kind": TokenKind::OAuth } });
            let unlist = json!({ "cred": { "account": null, "key": null }, "op": { "RemoveCredential": { "credential": cred } } });
            // The token is revoked, so it authenticates nothing; the `Audit` finisher unlists it if this fails.
            let _ = commit_owner(self.c, ChainId::Identity(u), u, unlist).await;
        }
        Ok(Reply::empty(204))
    }

    /// `POST /admin/organizations`: an org under `login`, with `admin` as its admin. The audit goes on the site
    /// admin's own chain first.
    async fn create_org(&self, b: &Value) -> Answer {
        let login = login_field(b, "login", "Organization")?;
        let owner = login_field(b, "admin", "Organization")?;
        let owner = match self.account(owner.as_str()).await {
            Ok((a, AccountKind::User)) => a,
            _ => return Err(invalid("Organization", "admin", "invalid", "admin is not a user")),
        };
        self.audit(self.id, "create_org", &format!("{} with admin {owner}", login.as_str(), owner = owner.0.0)).await?;
        let Some(o) = crate::mail::open_account(self.c, &login, AccountKind::Org).await? else {
            return Err(invalid("Organization", "login", "already_exists", "login is already taken"));
        };
        let op = json!({ "SetMember": { "user": UserId(owner), "role": "Admin" } });
        let done =
            commit_owner(self.c, ChainId::Authz(o), o, json!({ "cred": crate::mail::OPERATOR, "op": op })).await?;
        if let Some(e) = refused(&done) {
            return Err(crate::api::unavailable(&format!("the org's admin was refused: {e}")));
        }
        Ok(Reply::json(201, organization_simple(self.host, o, login.as_str())))
    }
}

/// The site admins in the install's `Authz` fold (`graftyard_identity::site_admin`), for `HostedDir::site_admins`.
pub(crate) fn site_admins(install: Option<&graftyard_identity::AuthzFold>) -> std::collections::BTreeSet<i64> {
    let Some(f) = install.filter(|f| f.owner() == Some(graftyard_identity::install_account())) else {
        return Default::default();
    };
    f.members.keys().filter(|u| f.is_admin(**u)).map(|u| u.0.0.0).collect()
}

/// Whether `id` is a site admin by the install fold this request read (`crate::install_authz`), for `site_admin` on
/// the edge's own user renders (`crate::ident::user_json`). False when the request read none.
pub(crate) fn site_admin(c: &Ctx<'_>, id: AccountId) -> bool {
    let install = c.install.borrow();
    let f = install.as_ref().and_then(Option::as_ref);
    f.is_some_and(|f| graftyard_identity::site_admin(&[f], UserId(id)))
}

#[cfg(test)]
mod tests {
    use graftyard_identity::{AuthzEvent, AuthzFold, OrgRole};
    use graftyard_raft::Fold;
    use graftyard_types::DbId;

    use super::*;

    fn org(owner: AccountId, members: &[(i64, OrgRole)]) -> AuthzFold {
        let mut f = AuthzFold::new(owner);
        f.apply(&AuthzEvent::Opened { kind: AccountKind::Org, enterprise: None });
        for (u, role) in members {
            f.apply(&AuthzEvent::Member { user: UserId(AccountId(DbId(*u))), role: Some(*role) });
        }
        f
    }

    fn user(id: i64) -> Actor {
        Actor::User(UserId(AccountId(DbId(id))))
    }

    /// Only a site admin passes; everyone else gets the same 404 as a path that does not exist.
    #[test]
    fn only_a_site_admin_is_admitted() {
        let install = org(graftyard_identity::install_account(), &[(7, OrgRole::Admin), (8, OrgRole::Member)]);
        assert!(admits(&install, user(7)));
        assert!(!admits(&install, user(8)), "a member of the install's org");
        assert!(!admits(&install, user(9)), "a stranger");
        let app = Actor::App {
            app: graftyard_identity::AppId(DbId(7)),
            installation: graftyard_identity::InstallationId(DbId(1)),
        };
        assert!(!admits(&install, app), "an App");
        // An admin of another org is no site admin, even when that fold is what was read.
        let other = org(AccountId(DbId(900)), &[(9, OrgRole::Admin)]);
        assert!(!admits(&other, user(9)));
        assert_eq!(site_admins(Some(&install)), [7].into());
        assert!(site_admins(Some(&other)).is_empty());
        assert!(site_admins(None).is_empty());
    }

    #[test]
    fn the_routes_are_ghes_enterprise_admin_paths_only() {
        for (m, p) in [
            (Method::Put, "users/mona/suspended"),
            (Method::Delete, "users/mona/suspended"),
            (Method::Post, "admin/users"),
            (Method::Patch, "admin/users/mona"),
            (Method::Delete, "admin/users/mona"),
            (Method::Post, "admin/users/mona/authorizations"),
            (Method::Delete, "admin/users/mona/authorizations"),
            (Method::Post, "admin/organizations"),
            (Method::Patch, "admin/organizations/octo"),
        ] {
            assert!(ours(&m, &p.split('/').collect::<Vec<_>>()), "{m:?} {p}");
        }
        // `GET /users/{u}` and `PUT /users/{u}/site_admin` stay where they were (out of scope: 404 as before).
        for (m, p) in
            [(Method::Get, "users/mona"), (Method::Put, "users/mona/site_admin"), (Method::Get, "admin/users")]
        {
            assert!(!ours(&m, &p.split('/').collect::<Vec<_>>()), "{m:?} {p}");
        }
    }
}
