//! The agent settings endpoints (AM1-WP2; `design/AGENT-LAYER.md`, "API reference"): the install's `AgentApp` rows,
//! an org's agent settings, and a repository's `AgentPolicy`, under `/api/graftyard/v1`. Each write commits one
//! command on its chain under the caller's credential, and the leader's `decide` checks who may write it. Served only
//! once `FormatsEnable` enabled the command's format (Authz 0x12.3, Repo 32.8); until then 503. The task API
//! (AM1-WP3) is routed here too, and served by `crate::api::tasks` once 32.12 is enabled. The lease API and the activity
//! feed (AM1-WP4) are served here (`leases`) once 32.14 is enabled.

use graftyard_api::agents::{self, Route};
use graftyard_identity::{AuthzCmd, AuthzFold, AuthzOp, AuthzRead, Principal};
use graftyard_types::ChainId;
use graftyard_wire::{Body, Reply};
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;

pub(crate) fn respond(c: &Ctx<'_>, r: Reply) -> Result<Response> {
    let h = crate::headers(c.rid)?;
    for (k, v) in &r.headers {
        // Set-Cookie is the one header a reply repeats (a session and a device cookie).
        if *k == "set-cookie" { h.append(k, v)? } else { h.set(k, v)? }
    }
    let resp = match r.body {
        Body::Json(v) => Response::from_bytes(serde_json::to_vec(&v)?)?,
        Body::Bytes(b) => Response::from_bytes(b)?,
        Body::Empty => Response::empty()?,
    };
    Ok(resp.with_status(r.status).with_headers(h))
}

fn unavailable(why: &str) -> Reply {
    Reply::error(503, why, "graftyard/agents").with("retry-after", "5")
}

fn off(f: graftyard_raft::Format) -> Reply {
    unavailable(&format!(
        "agent settings need record format {}.{}, which FormatsEnable has not enabled",
        f.family, f.version
    ))
}

pub async fn serve(c: &Ctx<'_>, req: &mut Request, rest: &str) -> Result<Response> {
    let Some(route) = agents::route(rest) else { return respond(c, Reply::not_found()) };
    let method = req.method();
    if let Route::Overlaps { owner, repo } | Route::Provenance { owner, repo } = route {
        let overlaps = matches!(route, Route::Overlaps { .. });
        return respond(c, coordination(c, req, method, owner, repo, overlaps).await?);
    }
    // A task, lease, or policy write commits one issue command whose `decide` reads the caller's credential shard and
    // renders its refusal 401 (`tasks::refused`, `leases::refused`, `release::refused`), so its token row may come from
    // `rcache` (`Ctx::decided`, `write-identity`). The `Authz` routes read fresh: their refusal renders as
    // `agents::refused` gives it, and they read the owner's rows back after the commit.
    c.decided.set(
        writes(&method)
            && matches!(route, Route::Policy { .. } | Route::Tasks(_) | Route::Leases(_) | Route::Insights { .. }),
    );
    // `graft-mcp` reads an org's `code_mode` with the `Graftyard MCP` client credentials ("API reference").
    if let (Route::Org(login), Method::Get) = (&route, &method) {
        let auth = req.headers().get("authorization")?;
        if graftyard_api::mcp::basic(auth.as_deref()).is_some() {
            return respond(c, org_for_mcp(c, login, auth.as_deref()).await?);
        }
    }
    let who = crate::authenticate(c, req).await?;
    c.write.set(writes(&method));
    let body = match method {
        Method::Put | Method::Patch | Method::Post => {
            serde_json::from_slice::<Value>(&req.bytes().await?).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    };
    let r = match route {
        Route::Policy { owner, repo } => crate::api::agent_policy(c, req, owner, repo, who, method, &body).await?,
        Route::Workspace { owner, repo } if method == Method::Post => {
            crate::forks::workspace(c, who.as_ref(), owner, repo).await?
        }
        Route::Workspace { .. } => Reply::error(405, "Method Not Allowed", "graftyard/agents"),
        Route::Insights { owner, repo } if method == Method::Post => insights(c, who, owner, repo, &body).await?,
        Route::Insights { .. } => Reply::error(405, "Method Not Allowed", "graftyard/agents"),
        Route::Tasks(t) => {
            let query = req.url()?.query().unwrap_or("").to_owned();
            crate::api::tasks(c, t, who, method, &body, &query).await?
        }
        Route::Leases(l) => {
            let query = req.url()?.query().unwrap_or("").to_owned();
            let session = req.headers().get("x-graftyard-agent-session")?;
            let ip = req.headers().get("cf-connecting-ip")?.unwrap_or_default();
            leases(c, l, who, method, &body, &query, session.as_deref(), &ip).await?
        }
        _ => {
            let Some(who) = who else { return respond(c, Reply::error(401, "Requires authentication", "rest")) };
            authz_route(c, route, &who, method, &body).await?
        }
    };
    respond(c, r)
}

/// Whether a request to these routes is a write (`Ctx::write`): any method but `GET`, as `api::rest_repo` decides, so a
/// task, lease, or policy write whose tier read every member asked shed asks again, backing off, within
/// SHED_RETRY_FOR before it answers 503 (`spread_read`). Never set before, these writes failed at once (L0-12 m3fr9: the stall's first task
/// create and the refusals' policy `PUT`, `tests/am1/results/lm1-rows-m3f.md`).
fn writes(method: &Method) -> bool {
    *method != Method::Get
}

/// `POST /api/graftyard/v1/repos/{o}/{r}/insights` (AM4-WP2): one ref's `InsightVerdict`, committed as
/// `IssueOp::PutInsight` under the caller's token. `decide` takes it only from the install's `graftyard-insights`
/// installation with `checks: write`, refuses a head that is not the ref's tip (409), and writes nothing for an
/// unchanged row (200). Served once `FormatsEnable` enabled `REPO_FORMAT_INSIGHTS`; `commit_issue` answers 503 before.
async fn insights(c: &Ctx<'_>, who: Option<Principal>, owner: &str, repo: &str, body: &Value) -> Result<Reply> {
    let Some(who) = who else { return Ok(Reply::error(401, "Requires authentication", "rest")) };
    if !matches!(who.actor, graftyard_identity::Actor::App { .. }) {
        return Ok(agents::insight_refused(&graftyard_git::issue_ops::IssueErr::Forbidden));
    }
    let put = match agents::parse_insight(body) {
        Ok(p) => p,
        Err(r) => return Ok(r),
    };
    // The verdict's reply renders from the put alone and `decide` checks the head on the leader's fold, so it reads the
    // read gate's rows (`command-rows`), not the whole tiers: read whole at 433 MB, 300 of these answered 503 and no
    // check run landed (F312). It names no account, so, as a lease command, it is served while the metadata tier loads.
    let spec = graftyard_api::hosted::CommandSpec::default();
    let rd = match crate::api::read_command(c, owner, repo, Some(&who), spec).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let what = graftyard_api::hosted::What::Insight { put: Box::new(put.clone()) };
    crate::api::commit_issue(c, &rd, &who, graftyard_git::issue_ops::IssueOp::PutInsight(Box::new(put)), what).await
}

/// `/agents/apps[/{id}]` on the install's chain, and `/orgs/{org}/agents` on the org's.
async fn authz_route(c: &Ctx<'_>, route: Route<'_>, who: &Principal, method: Method, body: &Value) -> Result<Reply> {
    if !c.cfg.enabled.contains(&graftyard_identity::AUTHZ_FORMAT_V3) {
        return Ok(off(graftyard_identity::AUTHZ_FORMAT_V3));
    }
    let install = graftyard_identity::install_account();
    let (owner, org) = match route {
        Route::Org(login) => match crate::account_of(c, login).await {
            Ok(Some(a)) => (a, Some(login)),
            Ok(None) => return Ok(Reply::not_found()),
            Err(e) => return Ok(unavailable(&e)),
        },
        _ => (install, None),
    };
    let Some(record) = crate::placement(c, owner).await.map_err(Error::RustError)? else {
        return Ok(Reply::not_found());
    };
    let chain = ChainId::Authz(owner);
    let read = |f: Option<AuthzFold>| f.ok_or_else(|| unavailable("the owner's Authz chain did not answer; retry"));
    let fold = || async { crate::authz_fold(c, owner, &record).await };
    // Reads need the same right as writes: a site admin for the install's rows, an org admin for the org's.
    let admin = |f: &AuthzFold| match who.actor {
        graftyard_identity::Actor::User(u) => f.is_admin(u),
        _ => false,
    };
    let op = match (&route, method) {
        (Route::Apps, Method::Get) | (Route::Org(_), Method::Get) => {
            let f = match read(fold().await) {
                Ok(f) => f,
                Err(r) => return Ok(r),
            };
            if !admin(&f) {
                return Ok(agents::refused(403, ""));
            }
            return Ok(match org {
                Some(o) if f.opened() == Some(graftyard_identity::AccountKind::Org) => {
                    Reply::json(200, agents::org_json(o, &f.policy()))
                }
                Some(_) => Reply::not_found(),
                None => Reply::json(200, agents::apps_json(&f)),
            });
        }
        (Route::App(app), Method::Put) => match agents::parse_app(*app, body) {
            Ok(a) => AuthzOp::PutAgentApp(a),
            Err(r) => return Ok(r),
        },
        (Route::App(app), Method::Delete) => AuthzOp::DeleteAgentApp { app: *app },
        (Route::Org(login), Method::Patch) => match agents::parse_org(body) {
            Ok(p) => return org_patch(c, login, who, owner, &record, p).await,
            Err(r) => return Ok(r),
        },
        _ => return Ok(Reply::error(405, "Method Not Allowed", "graftyard/agents")),
    };
    let put = match &op {
        AuthzOp::PutAgentApp(a) => Some(a.clone()),
        _ => None,
    };
    if let Some(r) = commit(c, who, chain, &record, op).await? {
        return Ok(r);
    }
    // The reply is what the acknowledged command wrote, read back from the leader after its entry applied.
    let f = match read(fold().await) {
        Ok(f) => f,
        Err(r) => return Ok(r),
    };
    Ok(match (route, put) {
        (Route::App(_), Some(a)) => Reply::json(200, agents::app_json(&f, &a)),
        (Route::App(_), None) => Reply::empty(204),
        _ => Reply::empty(204),
    })
}

/// Commits one command on `chain` under the caller's credential: `None` once it is acknowledged, else the reply.
async fn commit(
    c: &Ctx<'_>,
    who: &Principal,
    chain: ChainId,
    record: &graftyard_types::PlacementRecord,
    op: AuthzOp,
) -> Result<Option<Reply>> {
    let cmd = AuthzCmd { cred: who.credential_shard(), op };
    let body = json!({ "rid": c.rid.to_string(), "cmd": cmd }).to_string();
    let r = graftyard_lookup::commit_hedged(
        &c.bindings(),
        chain,
        record,
        body.as_bytes(),
        c.colo,
        60_000,
        graftyard_lookup::Hooks::default(),
    )
    .await;
    let done = match r {
        Ok(d) => d,
        Err(Ok(e)) => return Ok(Some(unavailable(&format!("the owner's members refused the call: {e}")))),
        Err(Err(e)) => return Ok(Some(unavailable(&e))),
    };
    if let Some(r) = done.get("refused") {
        let status = r["status"].as_u64().and_then(|s| u16::try_from(s).ok()).unwrap_or(422);
        return Ok(Some(agents::refused(status, r["err"].as_str().unwrap_or(""))));
    }
    if done.get("ok").is_none() {
        return Ok(Some(unavailable(&format!("no outcome: {done}"))));
    }
    Ok(None)
}

/// `PATCH /orgs/{org}/agents`: `agents_enabled` and `workspace` as one `SetOrgAgents` (format 0x12.3), then
/// `code_mode` as `SetCodeMode` (0x12.17, 503 until `FormatsEnable` enabled it). Each command's `decide` refuses a
/// caller who does not administer the org, so a non-admin's `PATCH` commits nothing. The reply is read back after.
async fn org_patch(
    c: &Ctx<'_>,
    login: &str,
    who: &Principal,
    owner: graftyard_types::AccountId,
    record: &graftyard_types::PlacementRecord,
    p: agents::OrgPatch,
) -> Result<Reply> {
    if p.code_mode.is_some() && !c.cfg.enabled.contains(&graftyard_identity::AUTHZ_FORMAT_V17) {
        return Ok(off(graftyard_identity::AUTHZ_FORMAT_V17));
    }
    let chain = ChainId::Authz(owner);
    if p.enabled.is_some() || p.workspace.is_some() || p.code_mode.is_none() {
        let op = AuthzOp::SetOrgAgents { enabled: p.enabled, workspace: p.workspace };
        if let Some(r) = commit(c, who, chain, record, op).await? {
            return Ok(r);
        }
    }
    if let Some(on) = p.code_mode
        && let Some(r) = commit(c, who, chain, record, AuthzOp::SetCodeMode { on }).await?
    {
        return Ok(r);
    }
    Ok(match crate::authz_fold(c, owner, record).await {
        Some(f) => Reply::json(200, agents::org_json(login, &f.policy())),
        None => unavailable("the owner's Authz chain did not answer; retry"),
    })
}

/// `GET /orgs/{org}/agents` with the install's `Graftyard MCP` client id and secret as Basic credentials, which
/// `graft-mcp` reads `code_mode` with before it serves `/codemode`. Read fresh, never through `rcache`, so turning
/// Code Mode off reaches `graft-mcp` on its next read. A user account answers 404, as for an admin.
async fn org_for_mcp(c: &Ctx<'_>, login: &str, auth: Option<&str>) -> Result<Reply> {
    let install = graftyard_identity::install_account();
    let mcp = match crate::ident::authz_of(c, install).await {
        Ok(Some(f)) => f
            .more
            .more
            .agent_apps
            .values()
            .filter(|a| a.kind == graftyard_identity::AgentKind::Mcp)
            .filter_map(|a| f.app(a.app))
            .find(|r| r.slug.as_str() == graftyard_api::mcp::MCP_SLUG)
            .cloned(),
        Ok(None) => None,
        Err(e) => return Ok(unavailable(&e)),
    };
    if let Err(r) = graftyard_api::mcp::client_auth(mcp.as_ref(), auth) {
        return Ok(r);
    }
    let owner = match crate::account_of(c, login).await {
        Ok(Some(a)) => a,
        Ok(None) => return Ok(Reply::not_found()),
        Err(e) => return Ok(unavailable(&e)),
    };
    let Some(record) = crate::placement(c, owner).await.map_err(Error::RustError)? else {
        return Ok(Reply::not_found());
    };
    match crate::authz_read_as(c, owner, &record, false).await {
        Ok(Some(f)) if f.opened() == Some(graftyard_identity::AccountKind::Org) => {
            Ok(Reply::json(200, agents::org_json(login, &f.policy())))
        }
        Ok(Some(_)) => Ok(Reply::not_found()),
        Ok(None) => Ok(unavailable("the owner's Authz chain did not answer; retry")),
        Err(e) => Ok(unavailable(&e)),
    }
}

/// `GET /overlaps` and `GET /provenance` (AM2-WP2b, `graftyard_api::overlaps`), which `graft-mcp`'s
/// `coordination.overlaps` and `provenance.why` call: narrow reads only, since whole tiers leave out `path_set` and
/// `provenance`, so a member that does not serve the read answers 503, never an empty list. Read-class, as a REST
/// `GET`: the token and the name resolve start together, and the token, login, `Placement`, and owner `Authz` may come
/// from `rcache` (B0-34's ask). `/overlaps` needs format 32.14, `/provenance` format 8, and both `contents: read`.
async fn coordination(
    c: &Ctx<'_>,
    req: &Request,
    method: Method,
    owner: &str,
    repo: &str,
    overlaps: bool,
) -> Result<Reply> {
    use graftyard_api::narrow::Route as N;
    use graftyard_api::overlaps as o;
    if method != Method::Get {
        return Ok(Reply::error(405, "Method Not Allowed", "graftyard/agents"));
    }
    c.read_class.set(true);
    c.write.set(false);
    let (format, what) = if overlaps {
        (graftyard_git::repo::REPO_FORMAT_LEASES, "overlaps need record format 32.14")
    } else {
        (graftyard_git::repo::REPO_FORMAT_AGENT, "provenance needs record format 32.8")
    };
    if !c.cfg.enabled.contains(&format) {
        return Ok(unavailable(&format!("{what}, which FormatsEnable has not enabled")));
    }
    let query = req.url()?.query().unwrap_or("").to_owned();
    let parsed = if overlaps {
        o::parse_overlaps(&query).map(|q| (Some(q), None))
    } else {
        o::parse_provenance(&query).map(|q| (None, Some(q)))
    };
    let (oq, pq) = match parsed {
        Ok(q) => q,
        Err(r) => return Ok(r),
    };
    let (who, found) = futures_util::future::join(
        crate::api::timed(c, "auth", crate::authenticate(c, req)),
        crate::api::timed(c, "resolve", crate::resolve(c, owner, repo)),
    )
    .await;
    let Some(who) = who? else { return Ok(Reply::error(401, "Requires authentication", "rest")) };
    let Ok(host) = graftyard_wire::Host::new(&c.cfg.host, false) else {
        return Ok(unavailable("the install's host is not valid"));
    };
    // The first read: the overlaps themselves, or the rows `rest::resolve` reads for the ref blame runs at.
    let first = match (&oq, &pq) {
        (Some(q), _) => N::Overlaps(q.clone()),
        (_, Some(q)) => N::Rest {
            tail: vec!["commits".into(), q.refname.clone()],
            query: String::new(),
            path: format!("/repos/{owner}/{repo}/commits/{}", q.refname),
            agent: false,
        },
        _ => unreachable!("one query parsed"),
    };
    let rd = match crate::api::read_found(c, found?, owner, repo, Some(&who), crate::api::Rows::Api(first)).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
    if let Some(r) = crate::usertok::reaches(c, &access) {
        return Ok(r);
    }
    let Some(authz) = rd.dir.authz.clone() else {
        return Ok(unavailable("the owner's Authz chain did not answer; retry"));
    };
    let reader = graftyard_api::tasks::Reader::of(Some(&who), &authz, &access);
    let missed = || unavailable("the repository's members do not serve this read yet (site release)");
    if let Some(q) = &oq {
        let reply = o::overlaps(&rd.view(&host), &authz, crate::now(), q, reader.contents);
        return Ok(if rd.dir.picks.missed() { missed() } else { reply });
    }
    let q = pq.expect("one query parsed");
    if !reader.contents {
        return Ok(Reply::not_found());
    }
    let Some(sha) = graftyard_api::rest::resolve(&rd.view(&host), &q.refname) else {
        return Ok(graftyard_api::rest::commit_not_found(&q.refname));
    };
    let blame = match crate::ui::shard_json(c, &rd, "blame", &[("commit", sha.hex()), ("path", q.path.clone())]).await {
        Ok(v) => v,
        Err(r) => return Ok(r),
    };
    let (commit, start, end) = match o::blamed(&blame, q.line) {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    let spec = crate::api::Rows::Api(N::Provenance { commit: commit.hex() });
    let rd = match crate::api::read_repo(
        c,
        rd.repo.clone(),
        owner,
        repo,
        Some(&who),
        Some(authz),
        spec,
        crate::api::Gate::Readers,
    )
    .await?
    {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let body = o::provenance_json(&rd.view(&host), commit, Some((start, end)));
    Ok(if rd.dir.picks.missed() { missed() } else { Reply::json(200, body) })
}

/// FEED_POLLS' keys: the token's credential shard and the client IP, each hashed so neither reaches a member.
fn poll_keys(c: &Ctx<'_>, who: &Principal, ip: &str) -> (String, String) {
    use sha2::Digest as _;
    let h = |s: &str| {
        let d = sha2::Sha256::digest(format!("{}:{s}", c.cfg.host).as_bytes());
        d.iter().take(12).map(|b| format!("{b:02x}")).collect::<String>()
    };
    (h(&format!("{:?}", who.credential_shard())), h(ip))
}

/// The lease API and the activity feed under `/api/graftyard/v1/repos/{o}/{r}` (AM1-WP4, `graftyard_api::leases`),
/// served only once `FormatsEnable` enabled 32.14; until then 503. Lease reads render the repository's core tier and
/// the owner's `Authz` from one read, so an expired or released lease, and one whose holder lost access, is absent
/// with no sweep; writes commit an `IssueCall` whose leader renders the reply from the `&Acked`. The feed's query is
/// checked here (422 for a bad `wait` or glob or over 32 `paths`), and a poll then goes to the group's learners and
/// followers (`activity`), never its leader.
#[allow(clippy::too_many_arguments)]
async fn leases(
    c: &Ctx<'_>,
    route: graftyard_api::leases::Route<'_>,
    who: Option<Principal>,
    method: Method,
    body: &Value,
    query: &str,
    session: Option<&str>,
    ip: &str,
) -> Result<Reply> {
    use graftyard_api::leases::{self as l, Route as R};
    use graftyard_git::issue_ops::IssueOp;
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_LEASES) {
        return Ok(unavailable(
            "leases and the activity feed need record format 32.14, which FormatsEnable has not enabled",
        ));
    }
    let Some(who) = who else { return Ok(Reply::error(401, "Requires authentication", "rest")) };
    let (R::Leases { owner, repo }
    | R::Lease { owner, repo, .. }
    | R::Renew { owner, repo, .. }
    | R::Activity { owner, repo }) = route;
    if let R::Activity { .. } = route {
        if method != Method::Get {
            return Ok(Reply::error(405, "Method Not Allowed", "graftyard/activity"));
        }
        let q = match l::parse_feed(query) {
            Ok(q) => q,
            Err(r) => return Ok(r),
        };
        // The poll renders each event from the event itself and the owner's `Authz`: it reads the read gate's rows
        // alone (`Rows::Command`), not the whole tiers, which answered 503 on a large repository (F275).
        let spec = graftyard_api::hosted::CommandSpec::default();
        let rd = match crate::api::read_command(c, owner, repo, Some(&who), spec).await? {
            Ok(r) => r,
            Err(r) => return Ok(r),
        };
        let Some(authz) = rd.dir.authz.clone() else {
            return Ok(unavailable("the owner's Authz chain did not answer; retry"));
        };
        let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
        let reader = graftyard_api::tasks::Reader::of(Some(&who), &authz, &access);
        if !reader.metadata {
            return Ok(Reply::not_found());
        }
        let Ok(host) = graftyard_wire::Host::new(&c.cfg.host, false) else {
            return Ok(unavailable("the install's host is not valid"));
        };
        let view = rd.view(&host);
        let (token, ip) = poll_keys(c, &who, ip);
        return activity(c, &rd, &view, &q, reader.contents, &token, &ip).await;
    }
    // The list reads the core tier alone (L0-16), served while the metadata tier loads; a lease command reads only the
    // read gate's rows (`command-rows`), as served, and its reply renders on the leader.
    let rd = if method == Method::Get {
        crate::api::read_core(c, owner, repo, Some(&who)).await?
    } else {
        crate::api::read_command(c, owner, repo, Some(&who), graftyard_api::hosted::CommandSpec::default()).await?
    };
    let rd = match rd {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let Some(authz) = rd.dir.authz.clone() else {
        return Ok(unavailable("the owner's Authz chain did not answer; retry"));
    };
    let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
    let reader = graftyard_api::tasks::Reader::of(Some(&who), &authz, &access);
    let Ok(host) = graftyard_wire::Host::new(&c.cfg.host, false) else {
        return Ok(unavailable("the install's host is not valid"));
    };
    let view = rd.view(&host);
    let (op, created) = match (route, method) {
        (R::Leases { .. }, Method::Get) => {
            let path = format!("/repos/{owner}/{repo}/leases");
            return Ok(l::list(&view, &authz, crate::now(), query, reader.contents, &path));
        }
        (R::Leases { .. }, Method::Post) => match l::parse_acquire(body, session) {
            Ok(n) => (IssueOp::AcquireLease(n), true),
            Err(r) => return Ok(r),
        },
        (R::Renew { id, .. }, Method::Post) => match l::parse_renew(id, body) {
            Ok(op) => (op, false),
            Err(r) => return Ok(r),
        },
        (R::Lease { id, .. }, Method::Delete) => match graftyard_git::lease::LeaseId::parse(id) {
            Some(id) => (IssueOp::ReleaseLease { id }, false),
            None => return Ok(Reply::not_found()),
        },
        _ => return Ok(Reply::error(405, "Method Not Allowed", "graftyard/leases")),
    };
    crate::api::commit_issue(c, &rd, &who, op, graftyard_api::hosted::What::Lease { created }).await
}

// ---- agent pushes and REST ref writes (AM1's hosted half) ----

/// Whether a push or REST ref write by `who` may be an agent's, so the edge asks the git cache for `validate`'s detail
/// (`design/DESIGN.md`, Shape, `ProtectedHits`: "for each ref update by an `Agent` or under an agent prefix"): an
/// installation token whose App has an `AgentApp` row, or any App token once 32.8 is enabled (a classing trailer makes
/// it Agent for admission), or an update under a `confine` prefix or `refs/heads/graftyard/`. A user token's push
/// outside every agent prefix is never asked, so a default push's `validate` call and bytes are unchanged.
pub(crate) fn agentish(
    c: &Ctx<'_>,
    who: &Principal,
    install: Option<&AuthzFold>,
    updates: &[graftyard_git::refs::RefUpdate],
) -> bool {
    agentish_with(c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_AGENT), who, install, updates)
}

/// `agentish` once the edge knows whether 32.8 is enabled.
fn agentish_with(
    agent_format: bool,
    who: &Principal,
    install: Option<&AuthzFold>,
    updates: &[graftyard_git::refs::RefUpdate],
) -> bool {
    if !agent_format {
        return false;
    }
    if matches!(who.actor, graftyard_identity::Actor::App { .. }) {
        return true;
    }
    let prefixes: Vec<&graftyard_identity::glob::RefPattern> = install
        .map(|a| a.more.more.agent_apps.values().filter_map(|r| r.confine.as_ref()).collect())
        .unwrap_or_default();
    updates.iter().any(|u| {
        u.name.starts_with(graftyard_git::task::RUN_PREFIX) || prefixes.iter().any(|p| p.matches(u.name.as_bytes()))
    })
}

/// The `validate` outputs of an agent push or REST ref write, linked: `graftyard_git::agent::validated_of` over the
/// git cache's detail with the repository's `AgentPolicy.extra_paths`, then `agent::link` against the pusher's App's
/// sessions on this repository and its token's claim, under `https://<host>/<owner>/<repo>`. `decide` keeps a
/// `Session` only when its own fresh read finds that task (`agent::unlinked`), so this read only saves a round.
pub(crate) fn linked(
    who: &Principal,
    core: &dyn graftyard_fold::Read,
    detail: &[graftyard_git::agent::RefDetail],
    origin: &str,
) -> graftyard_git::agent::Validated {
    let policy = graftyard_git::tiers::agent_policy(core);
    let mut v = graftyard_git::agent::validated_of(detail, &policy.extra_paths);
    let pusher = match who.actor {
        graftyard_identity::Actor::App { app, .. } => Some(app),
        _ => None,
    };
    let mut own = pusher.map(|a| graftyard_git::task::app_sessions(core, a)).unwrap_or_default();
    own.extend(graftyard_git::task::claim(who).cloned());
    v.provenance = graftyard_git::agent::link(&v.provenance, pusher, &own, Some(origin));
    v
}

/// What an agent push needs read before its commit: the install's `AgentApp` rows and only the repository's core rows
/// it reads (its `AgentPolicy` and tasks). `None` for a push `agentish` rules out, which reads nothing more.
pub(crate) struct AgentPush {
    install: Option<AuthzFold>,
    core: std::rc::Rc<graftyard_fold::MemStore>,
    /// The rows came from the read gate's isolate entry, read up to `READ_CACHE` before this push
    /// (`agent-rows-cache`), not by this request.
    cached: bool,
    /// A workspace fork's base, for a push under a token with a `task` claim once 32.39 is enabled (`fork-mode`):
    /// `core` then holds the base's access and agent rows, and the push names the base's owner (`Push::base_owner`).
    base: Option<crate::Repo>,
}

impl AgentPush {
    /// The ref whose tip a fork push's `validate` takes merge bases with: the base's default branch on the network's
    /// disk, namespaced when the base is itself a fork (`fork-mode`). `None` for any other push, which uses HEAD.
    pub(crate) fn basehead(&self) -> Option<String> {
        let base = self.base.as_ref()?;
        let branch = graftyard_git::tiers::default_branch(&*self.core);
        let branch = String::from_utf8_lossy(branch.as_bytes()).into_owned();
        Some(match graftyard_git::refns(base.id, base.network()) {
            Some(f) => format!("refs/namespaces/{}/{branch}", f.0.0),
            None => branch,
        })
    }
}

pub(crate) async fn push_context(
    c: &Ctx<'_>,
    repo: &crate::Repo,
    push: &graftyard_git::repo::Push,
) -> Option<AgentPush> {
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_AGENT) {
        return None;
    }
    let install = crate::install_authz(c).await;
    if !agentish(c, &push.actor, install.as_ref(), &push.updates) {
        return None;
    }
    // The read gate's decision carries the agent rows its own fill read, fresh or from its isolate entry
    // (`agent-rows-cache`). Only a data-center copy, an entry past `gate::ROWS_BYTES_MAX`, or a member that answered
    // the access rows alone leaves none, and the push reads them here (`ctx_read` in `server-timing`).
    let held = c.push_rows.borrow().clone();
    let (core, cached) = match held {
        Some(held) => held,
        None => (agent_rows(c, repo).await, false),
    };
    // A task-claimed push to a fork judges its task on the base (`fork-mode`). The fork's `fork` row rides with the
    // gate's access rows; rows read here alone hold none, so a repository outside its network's root reads it. A base
    // that does not resolve leaves the push on the fork's own rows, where its claim binds nothing.
    let fork_mode = c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_FORK_MODE)
        && graftyard_git::task::claim(&push.actor).is_some()
        && repo.network().root() != repo.id;
    let fork_of = match graftyard_git::tiers::fork(&*core) {
        _ if !fork_mode => None,
        Some(f) => f.fork_of,
        None => match crate::api::core_rows(c, repo, "access").await {
            Ok(Ok(rows)) => graftyard_git::tiers::fork(&rows).and_then(|f| f.fork_of),
            _ => None,
        },
    };
    if let Some((base, _)) = fork_of
        && let Ok(base) = crate::repo_by_id(c, base).await
    {
        // The base's access rows too: its `settings` names the default branch the merge base is taken with.
        c.timing.put("ctx_read", 1.0);
        let core = match crate::api::push_rows(c, &base).await {
            Ok(Ok((rows, _))) => rows,
            _ => graftyard_fold::MemStore::default(),
        };
        return Some(AgentPush { install, core: std::rc::Rc::new(core), cached: false, base: Some(base) });
    }
    Some(AgentPush { install, core, cached, base: None })
}

/// The push's own agent-rows read (`ctx_read` in `server-timing`), empty when it fails, as before.
async fn agent_rows(c: &Ctx<'_>, repo: &crate::Repo) -> std::rc::Rc<graftyard_fold::MemStore> {
    c.timing.put("ctx_read", 1.0);
    std::rc::Rc::new(match crate::api::core_rows(c, repo, "agent").await {
        Ok(Ok(store)) => store,
        _ => graftyard_fold::MemStore::default(),
    })
}

/// Whether rows the gate's entry held lack a task this push names: a `Graftyard-Session` trailer for a session the
/// pusher's App could own that neither the rows nor the token's claim list, so `linked` would leave it `Claimed`. A
/// task created after the entry's fill is the case (`agent-rows-cache`); another App's session never links, and rows
/// read by this request are never read again.
pub(crate) fn unlinked_by_cache(
    a: &AgentPush,
    push: &graftyard_git::repo::Push,
    detail: &[graftyard_git::agent::RefDetail],
    origin: &str,
) -> bool {
    let graftyard_identity::Actor::App { app, .. } = push.actor.actor else { return false };
    if !a.cached {
        return false;
    }
    let mut own = graftyard_git::task::app_sessions(&*a.core, app);
    own.extend(graftyard_git::task::claim(&push.actor).cloned());
    // Only a session this App could own: an External one of another App never links, whatever the rows say.
    let mine = |id: &graftyard_identity::SessionId| match id {
        graftyard_identity::SessionId::External { app: of, .. } => *of == app,
        graftyard_identity::SessionId::Run(_) => true,
    };
    let v = graftyard_git::agent::validated_of(detail, &[]);
    v.provenance.iter().flat_map(|p| p.sources.iter()).any(|s| match s {
        graftyard_git::agent::Source::Claimed { key: graftyard_git::agent::TrailerKey::GraftyardSession, value } => {
            graftyard_git::agent::session_from_url(value, origin, app).is_some_and(|id| mine(&id) && !own.contains(&id))
        }
        _ => false,
    })
}

/// `unlinked_by_cache`'s re-read: the push reads its agent rows itself (`ctx_read` 1, `ctx_stale` 1).
pub(crate) async fn fresh_if_unlinked(
    c: &Ctx<'_>,
    repo: &crate::Repo,
    a: &mut AgentPush,
    push: &graftyard_git::repo::Push,
    detail: &[graftyard_git::agent::RefDetail],
    path: &str,
) {
    if unlinked_by_cache(a, push, detail, &format!("https://{}/{path}", c.cfg.host)) {
        c.timing.put("ctx_stale", 1.0);
        a.core = match &a.base {
            None => agent_rows(c, repo).await,
            Some(b) => std::rc::Rc::new(match crate::api::push_rows(c, b).await {
                Ok(Ok((rows, _))) => rows,
                _ => graftyard_fold::MemStore::default(),
            }),
        };
        a.cached = false;
    }
}

/// Fills `push` with `validate`'s linked outputs (`linked`). `changed` and `protected` are kept only for an update by
/// an `ActorKind::Agent` or under an agent prefix (the design's "for each ref update by an `Agent` or under an agent
/// prefix"); a plain App's push keeps only its provenance, so one with no recognized trailer keeps its format and
/// bytes. `leases` is set once 32.14 is enabled, so a push with `changed` may write `PathSet` and be refused `Leased`.
pub(crate) fn fill_push(
    c: &Ctx<'_>,
    a: &AgentPush,
    push: &mut graftyard_git::repo::Push,
    detail: &[graftyard_git::agent::RefDetail],
    path: &str,
) {
    let origin = format!("https://{}/{path}", c.cfg.host);
    fill(a, push, detail, &origin, c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_LEASES));
}

/// `fill_push` once the edge knows its origin and whether 32.14 is enabled.
fn fill(
    a: &AgentPush,
    push: &mut graftyard_git::repo::Push,
    detail: &[graftyard_git::agent::RefDetail],
    origin: &str,
    leases: bool,
) {
    let v = linked(&push.actor, &*a.core, detail, origin);
    let install = a.install.as_ref().map(|f| f as &dyn AuthzRead);
    let agent =
        matches!(graftyard_git::agent::actor_kind(&push.actor, install), graftyard_git::agent::ActorKind::Agent(_));
    let prefixes: Vec<&graftyard_identity::glob::RefPattern> = a
        .install
        .as_ref()
        .map(|f| f.more.more.agent_apps.values().filter_map(|r| r.confine.as_ref()).collect())
        .unwrap_or_default();
    let under = |r: &graftyard_git::refs::RefName| {
        agent || r.starts_with(graftyard_git::task::RUN_PREFIX) || prefixes.iter().any(|p| p.matches(r.as_bytes()))
    };
    push.provenance = v.provenance;
    push.changed = v.changed.into_iter().filter(|x| under(&x.refname)).collect();
    push.protected = v.protected.into_iter().filter(|x| under(&x.refname)).collect();
    push.leases = leases;
    push.base_owner = a.base.as_ref().map(|b| b.owner);
}

/// `POST /git/refs` and `PATCH /git/refs/{ref}` as a one-update `Push` (`design/DESIGN.md`, Shape, `ChangedPaths`:
/// "REST ref writes ... by an `Agent` or under an agent prefix run `validate` on an empty staged pack, so they get all
/// three outputs"). Every write asks the git cache, on an empty pack, that the new tip exists and, without `force`,
/// that a `PATCH` is a fast-forward; an agent's also carries the linked outputs. Replies are GHES's `git-ref`.
pub(crate) async fn write_ref(
    c: &Ctx<'_>,
    rd: &crate::api::Read,
    r: &graftyard_api::view::Repo<'_>,
    who: &Principal,
    u: graftyard_git::refs::RefUpdate,
    force: bool,
) -> Result<Reply> {
    use graftyard_git::group::{CommitReq, PushOutcome};
    let doc = "rest/git/refs";
    let mut push = graftyard_git::repo::Push {
        updates: vec![u.clone()],
        atomicity: graftyard_git::refs::Atomicity::PerRef,
        pack: None,
        actor: who.clone(),
        options: Vec::new(),
        request: c.rid,
        agent: None,
        provenance: Vec::new(),
        protected: Vec::new(),
        changed: Vec::new(),
        leases: false,
        test_format: false,
        base_owner: None,
        audit: None,
        walked: None,
    };
    let mut agent = push_context(c, &rd.repo, &push).await;
    let lines = graftyard_git::agent::detail_lines(&push.updates, true);
    let base = agent.as_ref().and_then(AgentPush::basehead);
    let detail = match crate::validate(c, &rd.repo, &[], &[], &lines, false, base.as_deref()).await {
        Ok((_, d)) => d,
        Err(_) => return Ok(Reply::error(422, "Object does not exist", doc)),
    };
    if !may_write(&u, force, &detail) {
        return Ok(Reply::error(422, "Update is not a fast forward", doc));
    }
    if let Some(a) = agent.as_mut() {
        let path = format!("{}/{}", r.at.owner, r.at.name);
        fresh_if_unlinked(c, &rd.repo, a, &push, &detail, &path).await;
        fill_push(c, a, &mut push, &detail, &path);
    }
    let f = graftyard_raft::Command::format(&push);
    if !c.cfg.enabled.contains(&f) && f != graftyard_git::repo::REPO_FORMAT_V1 {
        return Ok(unavailable(&format!(
            "this write needs record format {}.{}, which FormatsEnable has not enabled",
            f.family, f.version
        )));
    }
    // Its new tip is an object the git cache found on its disk: GC's push guard holds it to that disk's cursor.
    push.walked = crate::gc_walked(c);
    push.audit = crate::audit_mark(c);
    let admit = crate::admission(c, who, &push.provenance, true, 0).await;
    let mut body = serde_json::to_value(CommitReq { rid: c.rid.to_string(), cmd: push })?;
    if let Some(a) = admit {
        body["admit"] = serde_json::to_value(a)?;
    }
    let created = u.expect.is_none();
    let new = u.new.expect("a write names a new tip");
    Ok(match crate::commit(c, &rd.repo, &body, None, None, None).await? {
        Ok(PushOutcome::Ok(ok)) => match ok.out.refs.first() {
            Some(graftyard_git::repo::RefOutcome::Ok) => {
                Reply::json(if created { 201 } else { 200 }, graftyard_api::rest::ref_json(r, &u.name, &new))
            }
            Some(graftyard_git::repo::RefOutcome::Rejected(graftyard_git::repo::RejectReason::Agent(w))) => {
                Reply::error(422, &w.text, doc)
            }
            _ => Reply::error(422, "Reference cannot be updated", doc),
        },
        Ok(PushOutcome::Refused(x)) if x.status == 403 => {
            Reply::error(403, "Resource not accessible by integration", doc)
        }
        Ok(PushOutcome::Refused(x)) => ref_refused(x.status, &x.err, doc),
        Ok(PushOutcome::Full(f)) => Reply::secondary_rate_limit(f.retry_after_s),
        Ok(PushOutcome::NotLeader(_)) | Err(_) => unavailable("the repository's group has no leader; retry"),
    })
}

/// A REST ref write's `Push` that `decide` refused, other than 403: a credential refusal (401) is GitHub's "Bad
/// credentials", as the edge answers a token it refuses at the front, GC's push guard (503) is retryable, and any other
/// is 422 with the leader's reason.
pub(crate) fn ref_refused(status: u16, err: &str, doc: &str) -> Reply {
    match status {
        401 => Reply::error(401, "Bad credentials", "rest"),
        503 => unavailable(err),
        _ => Reply::error(422, err, doc),
    }
}

/// A REST ref write goes ahead when it creates the ref, when `force` is set, or when the git cache found the new tip
/// a fast-forward of the old (GHES: "Update is not a fast forward" otherwise).
fn may_write(u: &graftyard_git::refs::RefUpdate, force: bool, detail: &[graftyard_git::agent::RefDetail]) -> bool {
    u.expect.is_none() || force || detail.first().is_some_and(|d| d.ff)
}

// ---- the activity feed's routing (AM1's hosted half) ----

/// One member a poll may go to: (site, object, learner).
type FeedMember = (graftyard_types::SiteId, String, bool);
/// A group's feed members as an edge isolate caches them: when read, each one a poll may go to, and the voter whose
/// status said it leads, which a poll reaches only on the ring-miss fallback (`feed-ring-miss`).
type FeedMembers = (u64, Vec<FeedMember>, Option<FeedMember>);

thread_local! {
    /// Per isolate: each group's members (learners first, then voters), from its committed config.
    static FEED_MEMBERS: std::cell::RefCell<std::collections::BTreeMap<i64, FeedMembers>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// The group's members a poll may go to: learners first, then the voters but the one the status names as leader (the
/// member route also refuses a witness, and a leader but on the ring-miss fallback), and that leader. Read from a
/// voter's committed config at most once a minute per isolate.
async fn feed_members(c: &Ctx<'_>, repo: &crate::Repo) -> (Vec<FeedMember>, Option<FeedMember>) {
    let now = crate::now().0;
    if let Some((at, m, l)) = FEED_MEMBERS.with(|f| f.borrow().get(&repo.id.0.0).cloned())
        && at + 60_000 > now
    {
        return (m, l);
    }
    let chain = ChainId::Repo(repo.id);
    // Every voter's `/status` at once: the committed config (every member carries it) names the learners, and a
    // voter whose status says it leads is left out, so the leader sees no feed request (L0-15). A leader elected
    // since answers `notServing`, which drops this cache (`activity`).
    let status = |site: graftyard_types::SiteId, name: String| async move {
        let stub = c.bindings().member(site, &name).ok()?;
        let mut r = stub.fetch_with_str("https://member/status").await.ok()?;
        r.json::<Value>().await.ok()
    };
    let voters = repo.record.bootstrap_members(chain);
    let seen = futures_util::future::join_all(voters.iter().map(|m| status(m.site, m.do_name.to_string()))).await;
    let leading: Vec<graftyard_types::SiteId> = voters
        .iter()
        .zip(&seen)
        .filter(|(_, v)| v.as_ref().is_some_and(|v| v["role"] == "leader"))
        .map(|(m, _)| m.site)
        .collect();
    let mut out = Vec::new();
    let mut leader = None;
    if let Some(cfg) = seen.iter().flatten().find_map(|v| v.pointer("/config/config").cloned())
        && let Ok(cfg) = serde_json::from_value::<graftyard_raft::GroupConfig>(cfg)
    {
        let p = match &cfg {
            graftyard_raft::GroupConfig::Normal(p) | graftyard_raft::GroupConfig::Degraded { placement: p, .. } => p,
            graftyard_raft::GroupConfig::Joint { new, .. } => new,
        };
        out.extend(p.learners().iter().map(|l| (l.site, l.do_name.to_string(), true)));
        // A `Solo` group's one voter leads and serves the feed (evaluation installs; the member route agrees).
        let alone =
            p.voters().len() == 1 && p.learners().is_empty() && matches!(cfg, graftyard_raft::GroupConfig::Normal(_));
        out.extend(
            p.voters()
                .iter()
                .filter(|l| alone || !leading.contains(&l.site))
                .map(|l| (l.site, l.do_name.to_string(), false)),
        );
        if !alone {
            leader =
                p.voters().iter().find(|l| leading.contains(&l.site)).map(|l| (l.site, l.do_name.to_string(), false));
        }
    }
    FEED_MEMBERS.with(|f| f.borrow_mut().insert(repo.id.0.0, (now, out.clone(), leader.clone())));
    (out, leader)
}

/// `GET /activity` (`design/AGENT-LAYER.md`, "Activity feed"): sent to the group's learners first, then followers
/// with `learner_answers` set when a learner answered; a member that refuses as lagging or answers `gone` sends the poll
/// on, up to three tried. If every one tried that did not answer `gone` refused as lagging and the least lagged is a
/// learner, that learner holds it; if every one tried answered `gone`, the first one's 410; otherwise, or at once from a
/// full member, 429 with `Retry-After` of FEED_BATCH_ALL (`graftyard_git::feed::route`). A ring miss (`gone` with
/// `miss`: a cursor below that member's ring floor) is not one of the three, so every member is asked; when every one
/// missed, the leader is asked with `ring_miss`, the one poll a leader serves, and the 410 is the poll's only when it
/// misses too (`decisions/DECISIONS.md`, `feed-ring-miss`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn activity(
    c: &Ctx<'_>,
    rd: &crate::api::Read,
    view: &graftyard_api::view::Repo<'_>,
    q: &graftyard_git::feed::FeedQuery,
    contents: bool,
    token: &str,
    ip: &str,
) -> Result<Reply> {
    use graftyard_git::feed::{Admit, Answer, FeedCursor, FeedRole};
    if !contents {
        return Ok(Reply::not_found());
    }
    let (members, mut leader) = feed_members(c, &rd.repo).await;
    let body = |learner_answers: bool, wait: u64| {
        json!({ "cursor": q.cursor, "wait_s": wait, "paths": q.paths, "learner_answers": learner_answers,
                "token": token, "ip": ip })
        .to_string()
    };
    let deadline = std::time::Duration::from_secs(q.wait.as_secs() + 5);
    // Each answer the routing weighs, with the member it came from; a `gone` keeps its `oldest`.
    let mut answers: Vec<(Answer, usize, Option<FeedCursor>)> = Vec::new();
    let mut learner_answered = false;
    for (i, (site, name, learner)) in members.iter().enumerate() {
        if answers.iter().filter(|a| a.0 != Answer::Miss).count() >= 3 {
            break;
        }
        let b = body(learner_answered && !learner, q.wait.as_secs());
        let Some((200, v)) =
            graftyard_lookup::post_within(&c.bindings(), *site, name, "/feed", b.as_bytes(), deadline).await
        else {
            continue;
        };
        let role = if *learner { FeedRole::Learner } else { FeedRole::Follower };
        match v["admit"].as_str() {
            Some("hold") => return Ok(render_feed(view, &v)),
            // One member's 410 is not the poll's: a learner that has not heard its leader commit a cursor another
            // learner served answers it `gone` (L0-12 m3fr9), so the poll goes on to the next member.
            Some("gone") => {
                let Some(o) = v["oldest"].as_str().and_then(FeedCursor::decode) else { continue };
                answers.push((if v["miss"] == true { Answer::Miss } else { Answer::Gone }, i, Some(o)));
            }
            Some("tooMany") => return Ok(graftyard_api::leases::too_many()),
            Some("full") => answers.push((Answer::Admit(Admit::Full, role, std::time::Duration::ZERO), i, None)),
            Some("lagging") => {
                // A lagging learner does not answer for the feed: followers may still serve.
                let lag = std::time::Duration::from_millis(v["lagMs"].as_u64().unwrap_or(u64::MAX / 2));
                answers.push((Answer::Admit(Admit::Lagging, role, lag), i, None));
            }
            Some("notServing") if *learner => learner_answered = true,
            // A voter that leads now: the cached members are stale, and it is the leader a ring miss goes to.
            Some("notServing") => {
                FEED_MEMBERS.with(|f| f.borrow_mut().remove(&rd.repo.id.0.0));
                leader = Some((*site, name.clone(), false));
            }
            _ => {}
        }
    }
    let all: Vec<Answer> = answers.iter().map(|(a, _, _)| *a).collect();
    if graftyard_git::feed::ask_leader(&all)
        && let Some((site, name, _)) = &leader
    {
        // Every member missed the cursor below its ring floor: the leader's ring may hold it (the follower that served
        // it may lead now). It holds the poll, or misses too, and then the 410 is the poll's.
        let b = json!({ "cursor": q.cursor, "wait_s": q.wait.as_secs(), "paths": q.paths, "learner_answers": false,
                        "token": token, "ip": ip, "ring_miss": true });
        match graftyard_lookup::post_within(&c.bindings(), *site, name, "/feed", b.to_string().as_bytes(), deadline)
            .await
        {
            Some((200, v)) if v["admit"] == "hold" => return Ok(render_feed(view, &v)),
            Some((200, v)) if v["admit"] == "tooMany" => return Ok(graftyard_api::leases::too_many()),
            Some((200, v)) if v["admit"] == "gone" => {}
            // A leader that no longer leads, or did not answer: the cached members are stale, and the poll retries.
            _ => {
                FEED_MEMBERS.with(|f| f.borrow_mut().remove(&rd.repo.id.0.0));
                return Ok(graftyard_api::leases::too_many());
            }
        }
    }
    match graftyard_git::feed::route(&all) {
        graftyard_git::feed::Route::Gone(k) => match answers[k].2 {
            Some(o) => Ok(graftyard_api::leases::gone(o)),
            None => Ok(graftyard_api::leases::too_many()),
        },
        graftyard_git::feed::Route::Held(k) => {
            // Every tried member lagged and the least lagged is a learner: it holds the poll under FEED_HELD_MAX.
            let (site, name, _) = &members[answers[k].1];
            let b = json!({ "cursor": q.cursor, "wait_s": q.wait.as_secs(), "paths": q.paths, "learner_answers": false,
                            "token": token, "ip": ip, "lagging_ok": true });
            match graftyard_lookup::post_within(&c.bindings(), *site, name, "/feed", b.to_string().as_bytes(), deadline)
                .await
            {
                Some((200, v)) if v["admit"] == "hold" => Ok(render_feed(view, &v)),
                _ => Ok(graftyard_api::leases::too_many()),
            }
        }
        graftyard_git::feed::Route::TooMany { .. } => Ok(graftyard_api::leases::too_many()),
    }
}

fn render_feed(view: &graftyard_api::view::Repo<'_>, v: &Value) -> Reply {
    let events: Vec<Value> = v["events"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let at = graftyard_types::Timestamp(e[1].as_u64()?);
                    let ev = graftyard_git::feed::ActivityEvent::from_json(&e[2])?;
                    Some(graftyard_api::leases::event_json(view, &ev, at, true))
                })
                .collect()
        })
        .unwrap_or_default();
    Reply::json(200, json!({ "cursor": v["cursor"], "events": events }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use graftyard_git::agent::{RawCommit, RefDetail, Source};
    use graftyard_git::refs::{RefName, RefUpdate};
    use graftyard_identity::glob::RefPattern;
    use graftyard_identity::stateless::InstallationClaims;
    use graftyard_identity::{
        Access, Actor, AgentApp, AgentKind, AppId, AuthzEvent, Credential, InstallationId, Jti, Kid, PermissionSet,
        RepoScope, ScopeSet, UserId,
    };
    use graftyard_raft::Fold as _;
    use graftyard_types::{AccountId, DbId, RepoId, Timestamp, Ulid};

    /// L0-12 m3fr9: a task create and a policy `PUT` failed 503 at once on a tier read every member shed, because these
    /// routes never set `Ctx::write`. Every write they serve (task, lease and policy writes, a lease's release and
    /// renew, an App's flag) is now a write, so `spread_read` asks again within SHED_RETRY_FOR; a `GET`, the activity feed's
    /// long poll included, still answers 503 at once.
    #[test]
    fn the_agent_routes_writes_retry_a_shed_read_and_their_gets_do_not() {
        let r = "/repos/o/r";
        let cases = [
            (Method::Put, format!("{r}/agents/policy"), true),
            (Method::Post, format!("{r}/tasks"), true),
            (Method::Patch, format!("{r}/tasks/01HV0000000000000000000000"), true),
            (Method::Post, format!("{r}/leases"), true),
            (Method::Delete, format!("{r}/leases/01HV0000000000000000000000"), true),
            (Method::Post, format!("{r}/leases/01HV0000000000000000000000/renew"), true),
            (Method::Put, "/agents/apps/1114112".to_owned(), true),
            (Method::Delete, "/agents/apps/1114112".to_owned(), true),
            (Method::Get, format!("{r}/agents/policy"), false),
            (Method::Get, format!("{r}/tasks"), false),
            (Method::Get, format!("{r}/activity"), false),
        ];
        for (m, path, write) in cases {
            assert!(agents::route(&path).is_some(), "{path} is an agent route");
            assert_eq!(writes(&m), write, "{m:?} {path}");
        }
    }

    /// L0-16: a lease command's read is served while the metadata tier loads, with no metadata rows; every other
    /// read waits for the tier.
    #[test]
    fn a_core_only_read_is_served_while_the_metadata_tier_loads() {
        let empty = Vec::new();
        let row = || ("lease".to_owned(), Vec::new(), Vec::new());
        let loading =
            graftyard_api::hosted::TierRows { index: 1, core: vec![row()], meta: None, complete: true, picks: None };
        assert_eq!(crate::api::served_meta(&loading, true, &empty).map(Vec::len), Some(0));
        assert!(crate::api::served_meta(&loading, false, &empty).is_none());
        let loaded = graftyard_api::hosted::TierRows { meta: Some(vec![row(), row()]), ..loading };
        assert_eq!(crate::api::served_meta(&loaded, true, &empty).map(Vec::len), Some(2));
        assert_eq!(crate::api::served_meta(&loaded, false, &empty).map(Vec::len), Some(2));
    }

    const APP: AppId = AppId(DbId(1_114_112));
    const ORIGIN: &str = "https://h/o/r";

    fn app_token(task: Option<&str>) -> Principal {
        let c = InstallationClaims {
            app: APP,
            installation: InstallationId(DbId(7_190_001)),
            repos: RepoScope::Selected(smallvec::smallvec![RepoId(DbId(5))]),
            permissions: PermissionSet([(Box::from("contents"), Access::Write)].into_iter().collect()),
            jti: Jti(Ulid(1)),
            iat: Timestamp(0),
            exp: Timestamp(u64::MAX / 2),
            kid: Kid(1),
            task: task.and_then(|t| graftyard_identity::SessionId::parse(t, Some(APP))),
        };
        Principal::installation(&c)
    }

    fn user_token() -> Principal {
        Principal {
            actor: Actor::User(UserId(AccountId(DbId(7)))),
            scopes: ScopeSet(1),
            credential: Credential::Stored([7; 32]),
            sso_orgs: smallvec::SmallVec::new(),
        }
    }

    fn install(confine: &str) -> AuthzFold {
        let mut f = AuthzFold::new(graftyard_identity::install_account());
        let row =
            AgentApp { app: APP, kind: AgentKind::ThirdParty, confine: Some(RefPattern::parse(confine).unwrap()) };
        f.apply(&AuthzEvent::AgentApp { app: APP, row: Some(row) });
        f
    }

    fn update(name: &str) -> RefUpdate {
        RefUpdate { name: RefName::parse(name.as_bytes()).unwrap(), expect: None, new: None }
    }

    fn detail(refname: &str, trailer: &str, paths: &[&str]) -> RefDetail {
        let raw = format!(
            "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@x> 1 +0000\ncommitter A <a@x> 1 +0000\n\nFix\n\n{trailer}\n"
        );
        RefDetail {
            refname: refname.into(),
            commits: vec![RawCommit { oid: "7".repeat(40), raw: raw.into_bytes() }],
            paths: paths.iter().map(|p| p.to_string()).collect(),
            ..Default::default()
        }
    }

    fn empty_push(who: Principal, refname: &str) -> graftyard_git::repo::Push {
        graftyard_git::repo::Push {
            updates: vec![update(refname)],
            atomicity: graftyard_git::refs::Atomicity::PerRef,
            pack: None,
            actor: who,
            options: Vec::new(),
            request: graftyard_raft::RequestId(Ulid(9)),
            agent: None,
            provenance: Vec::new(),
            protected: Vec::new(),
            changed: Vec::new(),
            leases: false,
            test_format: false,
            base_owner: None,
            audit: None,
            walked: None,
        }
    }

    /// A REST `PATCH` that is not a fast-forward is refused unless forced; a create needs no ancestry.
    #[test]
    fn a_rest_ref_write_needs_a_fast_forward_unless_forced_or_created() {
        let mut u = update("refs/heads/claude/a");
        u.new = Some(graftyard_git::refs::ObjectId([1; 20]));
        let ff = |b| [RefDetail { refname: "refs/heads/claude/a".into(), ff: b, ..Default::default() }];
        assert!(may_write(&u, false, &ff(false)), "a create");
        u.expect = Some(graftyard_git::refs::ObjectId([2; 20]));
        assert!(!may_write(&u, false, &ff(false)));
        assert!(!may_write(&u, false, &[]));
        assert!(may_write(&u, true, &ff(false)));
        assert!(may_write(&u, false, &ff(true)));
    }

    /// Which pushes ask the git cache for detail: none before 32.8; any App token; a user token only under a
    /// `confine` prefix or `refs/heads/graftyard/`. A default push asks nothing, so its bytes are unchanged.
    #[test]
    fn only_agentish_pushes_ask_for_detail() {
        let i = install("refs/heads/claude/**");
        let main = [update("refs/heads/main")];
        assert!(!agentish_with(false, &app_token(None), Some(&i), &main));
        assert!(agentish_with(true, &app_token(None), Some(&i), &main));
        assert!(!agentish_with(true, &user_token(), Some(&i), &main));
        assert!(agentish_with(true, &user_token(), Some(&i), &[update("refs/heads/claude/x")]));
        assert!(agentish_with(true, &user_token(), None, &[update("refs/heads/graftyard/u/w/x")]));
        assert!(!agentish_with(true, &user_token(), None, &[update("refs/heads/claude/x")]));
    }

    /// A claimed token's trailer links to its task; a forged one stays claimed; `changed` and `protected` are kept
    /// for an agent's update and dropped for a user's push outside every agent prefix; `leases` follows 32.14.
    #[test]
    fn fill_links_the_claim_and_keeps_paths_only_for_agent_updates() {
        let a = AgentPush {
            install: Some(install("refs/heads/claude/**")),
            core: Default::default(),
            cached: false,
            base: None,
        };
        let mut p = empty_push(app_token(Some("1114112.t1")), "refs/heads/claude/a");
        let d = [detail(
            "refs/heads/claude/a",
            &format!("Graftyard-Session: {ORIGIN}/_graftyard/sessions/1114112.t1"),
            &["src/x.rs", ".github/workflows/ci.yml"],
        )];
        fill(&a, &mut p, &d, ORIGIN, true);
        assert!(p.provenance[0].sources.iter().any(|s| matches!(s, Source::Session(_))));
        assert_eq!(p.changed[0].paths.len(), 2);
        assert_eq!(p.protected[0].paths.as_slice(), [Box::from(".github/workflows/ci.yml")]);
        assert!(p.leases);

        let mut forged = empty_push(app_token(Some("1114112.t1")), "refs/heads/claude/b");
        let d = [detail(
            "refs/heads/claude/b",
            &format!("Graftyard-Session: {ORIGIN}/_graftyard/sessions/1114112.other"),
            &["a"],
        )];
        fill(&a, &mut forged, &d, ORIGIN, false);
        assert!(forged.provenance[0].sources.iter().all(|s| !matches!(s, Source::Session(_))));
        assert!(!forged.leases);

        let mut human = empty_push(user_token(), "refs/heads/main");
        let d = [detail("refs/heads/main", "Signed-off-by: A <a@x>", &[".github/workflows/ci.yml"])];
        fill(&a, &mut human, &d, ORIGIN, true);
        assert!(human.changed.is_empty() && human.protected.is_empty());
    }

    /// A core store holding the App's task `t`, as the gate's agent rows hold it.
    fn rows_with_task(t: &str) -> graftyard_fold::MemStore {
        let mut s = graftyard_fold::MemStore::default();
        let id = graftyard_identity::SessionId::parse(t, Some(APP)).unwrap();
        let core = graftyard_git::task::TaskCore {
            kind: graftyard_git::task::TaskKind::External,
            state: graftyard_git::task::TaskApiState::InProgress,
            prefix: None,
            requester: None,
            app: APP,
            installation: InstallationId(DbId(7_190_001)),
            created: Timestamp(1),
            updated: Timestamp(1),
        };
        let row = graftyard_fold::Stored {
            written: Default::default(),
            cols: vec![graftyard_fold::Val::Blob(postcard::to_allocvec(&core).unwrap().into())],
        };
        graftyard_fold::Store::put(&mut s, "agent_task", graftyard_git::task::task_key(&id), row);
        s
    }

    /// `agent-rows-cache`: rows the gate's entry held, from a fill before the push's task was created, would leave its
    /// `Graftyard-Session` trailer `Claimed`; the push then reads its rows itself. Rows read by this request, rows that
    /// list the task, a trailer naming another App's or a forged session, and a user's push are never read again.
    #[test]
    fn cached_rows_missing_the_pushs_own_task_are_read_again() {
        let push = empty_push(app_token(None), "refs/heads/claude/a");
        let d = [detail(
            "refs/heads/claude/a",
            &format!("Graftyard-Session: {ORIGIN}/_graftyard/sessions/1114112.t2"),
            &["src/x.rs"],
        )];
        let with =
            |core, cached| AgentPush { install: Some(install("refs/heads/claude/**")), core, cached, base: None };
        let empty = std::rc::Rc::new(graftyard_fold::MemStore::default());
        assert!(unlinked_by_cache(&with(empty.clone(), true), &push, &d, ORIGIN), "a cached fill without the task");
        assert!(!unlinked_by_cache(&with(empty.clone(), false), &push, &d, ORIGIN), "this request's own read");
        let listed = std::rc::Rc::new(rows_with_task("1114112.t2"));
        assert!(!unlinked_by_cache(&with(listed.clone(), true), &push, &d, ORIGIN), "the cached fill lists it");
        let mut linked = empty_push(app_token(None), "refs/heads/claude/a");
        fill(&with(listed, true), &mut linked, &d, ORIGIN, false);
        assert!(linked.provenance[0].sources.iter().any(|s| matches!(s, Source::Session(_))), "and links it");
        let other = [detail(
            "refs/heads/claude/a",
            &format!("Graftyard-Session: {ORIGIN}/_graftyard/sessions/9.t2"),
            &["src/x.rs"],
        )];
        assert!(!unlinked_by_cache(&with(empty.clone(), true), &push, &other, ORIGIN), "another App's session");
        let elsewhere =
            [detail("refs/heads/claude/a", "Graftyard-Session: https://h/o/other/_graftyard/sessions/1114112.t2", &[])];
        assert!(!unlinked_by_cache(&with(empty.clone(), true), &push, &elsewhere, ORIGIN), "another repository's URL");
        let claimed = empty_push(app_token(Some("1114112.t2")), "refs/heads/claude/a");
        assert!(!unlinked_by_cache(&with(empty.clone(), true), &claimed, &d, ORIGIN), "the token's own claim links it");
        let human = empty_push(user_token(), "refs/heads/claude/a");
        assert!(!unlinked_by_cache(&with(empty, true), &human, &d, ORIGIN), "a user's push links no session");
    }
}
