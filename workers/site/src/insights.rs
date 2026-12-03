//! The `Insights` consumer on a repository leader (AM4-WP2; `design/AGENT-LAYER.md`, Shape, "Overlaps and
//! prediction" and "First-party Apps"). The pure half is `graftyard_git::insights`.
//!
//! - **Jobs come only from the cursor.** On the leader's alarm, from the committed `consumer_cursor(Insights)`, a batch
//!   of at most `BATCH` committed entries is read from the leader's log, and `insights::jobs` gives each entry's jobs:
//!   one per ref whose `PathSet` row the entry wrote or deleted, or whose pull request it opened. `apply` sends none,
//!   so a new leader starts again at the cursor and a job is sent once per entry it covers (LF-15).
//! - **Each job.** `plan_job` reads the ref's row against the leader's tiers. A run goes to the network's predictor
//!   site's git cache shard (`/predict`, `GitCacheShard::predict`), unless the predictor is paused because its site
//!   leads the group (`predict::paused`); a run with no answer reports its refs `Stale`. `own_row` and `puts` give the
//!   rows to commit: the job's own and every stored row whose cluster moved, each with its `agent:` slug.
//! - **Commit through the edge.** Each row is `POST /api/graftyard/v1/repos/{o}/{r}/insights` under a
//!   `graftyard-insights` installation token, as `design/AGENT-LAYER.md`, "API reference", has it: `decide` runs the
//!   App check, writes nothing for an unchanged row (200), and refuses a moved head (409), which a newer push's job
//!   covers. The token is minted at the edge (`POST /app/installations/{id}/access_tokens`) under an App JWT signed
//!   with the `INSIGHTS_APP_KEY_A` Secrets Store binding `graftyard apps init` stored in the install account (LF-11),
//!   and kept until a minute before it expires. Then `ConsumerCursorCmd { Insights }` commits on this member.
//! - **Off by default.** Runs only where the site variable `GRAFTYARD_INSIGHTS` is `1`, which a site day sets once
//!   `FormatsEnable` enabled `REPO_FORMAT_INSIGHTS`, along with `GRAFTYARD_EDGE_ORIGIN`, the edge's origin. A
//!   repository on which `graftyard-insights` is not installed moves its cursor with no call.
//!
//! No request path calls the Cloudflare API: the shard is a Durable Object binding and the edge is reached as any
//! client reaches it.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use graftyard_git as git;
use graftyard_git::insights::{self, InsightPut};
use graftyard_git::issues::Consumer;
use graftyard_git::predict::{self, PredictAnswer, Verdict};
use graftyard_git::watch::ConsumerCursorCmd;
use graftyard_identity::{AppId, AuthzFold, AuthzRead, InstallationId};
use graftyard_raft::{EntryBody, Index, Role, codec};
use graftyard_types::{AccountId, ChainId, NetworkId, PlacementRecord, RepoId, RequestId, Ulid};
use serde_json::{Value, json};
use worker::wasm_bindgen_futures::spawn_local;
use worker::*;

use crate::family::Repo;
use crate::host::Host;

/// Entries one batch reads at most [guess: `crate::activity`'s].
const BATCH: u64 = 100;
/// After a failed round, the alarm comes back in this long.
const RETRY_MS: i64 = 5_000;
/// A token is used until this long before it expires.
const TOKEN_MARGIN_MS: u64 = 60_000;
/// The App key's Secrets Store binding: `graftyard apps init`'s slot A name (`cli/src/apps.rs`, `INSIGHTS_APP_KEY`).
const APP_KEY: &str = "INSIGHTS_APP_KEY_A";
/// One shard prediction or edge call waits at most this long [guess: `predict::PREDICT_WAIT_MS`, the shard's own].
const CALL_WAIT: std::time::Duration = std::time::Duration::from_millis(predict::PREDICT_WAIT_MS + 5_000);

thread_local! {
    /// Per member object and leadership: whether a round is running.
    static BUSY: RefCell<HashMap<String, (u64, u64)>> = RefCell::default();
    /// The installation token per installation, with when it expires (ms).
    static TOKENS: RefCell<HashMap<InstallationId, (u64, String)>> = RefCell::default();
}

pub fn enabled(env: &Env) -> bool {
    env.var("GRAFTYARD_INSIGHTS").is_ok_and(|v| v.to_string() == "1")
}

pub async fn on_alarm(h: &Rc<Host<Repo>>) {
    if !enabled(&h.env) {
        return;
    }
    let found = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else { return };
        let ChainId::Repo(repo) = c.join.chain else { return };
        let fold = &c.m.group_fold().fold;
        if !fold.meta.loaded() {
            return;
        }
        let applied = c.m.state().applied;
        let cursor = git::tiers::consumer_cursor(&*fold.core, Consumer::Insights);
        if cursor >= applied {
            return;
        }
        let Some(info) = git::search::RepoInfo::of(repo, &*fold.core) else { return };
        let network = git::tiers::network(&*fold.core, repo);
        (
            c.join.me.do_name.to_string(),
            (c.m.term().0, c.m.boot()),
            info,
            network,
            cursor,
            applied,
            c.join.record.clone(),
        )
    };
    let (key, leadership, info, network, cursor, applied, record) = found;
    if BUSY.with(|b| b.borrow().get(&key) == Some(&leadership)) {
        return;
    }
    BUSY.with(|b| b.borrow_mut().insert(key.clone(), leadership));
    let w = Rc::downgrade(h);
    spawn_local(async move {
        let Some(h) = w.upgrade() else { return };
        let r = round(&h, info, network, &record, cursor, applied).await;
        BUSY.with(|b| b.borrow_mut().remove(&key));
        match r {
            Ok(true) => h.arm_in(0),
            Ok(false) => {}
            Err(e) => {
                console_error!("insights {}: {e}", info.repo.0.0);
                h.arm_in(RETRY_MS);
            }
        }
    });
}

/// One batch past `cursor`: every entry's jobs, their rows posted, then the cursor. `Ok(true)` when more is left.
async fn round(
    h: &Rc<Host<Repo>>,
    info: git::search::RepoInfo,
    network: NetworkId,
    record: &PlacementRecord,
    cursor: Index,
    applied: Index,
) -> Result<bool> {
    let chain = ChainId::Repo(info.repo);
    let through = Index(applied.0.min(cursor.0 + BATCH));
    let es = entries(h, cursor, through)?;
    if es.iter().all(own) {
        return Ok(false);
    }
    let jobs: Vec<insights::InsightJob> = {
        let core = h.core.borrow();
        let c = core.as_ref().ok_or("not joined")?;
        let f = &c.m.group_fold().fold;
        es.iter()
            .filter_map(|e| match &e.body {
                EntryBody::Events(evs) => Some(insights::jobs(info.repo, evs, &*f.core, &*f.meta)),
                _ => None,
            })
            .flatten()
            .collect()
    };
    if !jobs.is_empty() {
        let owner = owner_authz(&h.env, info.owner, record).await.map_err(Error::RustError)?;
        let install = install_authz(&h.env).await.map_err(Error::RustError)?;
        match installation(&install, &owner, info.repo) {
            // Not installed here: no check runs or labels, and the cursor moves.
            None => {}
            Some((app, inst)) => {
                let leader = h.core.borrow().as_ref().map(|c| c.join.me.site).ok_or("not joined")?;
                let predictor = predict::predictor_site(network, record);
                let paused = predict::paused(predictor, leader);
                let mut slugs: BTreeMap<AppId, Option<String>> = BTreeMap::new();
                for job in &jobs {
                    let puts = job_puts(h, job, network, record, predictor, paused, &mut slugs).await?;
                    for put in puts {
                        post(&h.env, &owner, info, app, inst, &put).await.map_err(Error::RustError)?;
                    }
                }
            }
        }
    }
    let request = rid(&format!("{chain}/i/{}", through.0));
    let cmd = ConsumerCursorCmd { consumer: Consumer::Insights, through, request };
    crate::activity::commit_here(h, request, git::repo::RepoCmd::ConsumerCursor(cmd)).await?;
    Ok(through < applied)
}

/// One job's rows: its own, predicted against the overlapping refs, and every row whose cluster moved.
async fn job_puts(
    h: &Rc<Host<Repo>>,
    job: &insights::InsightJob,
    network: NetworkId,
    record: &PlacementRecord,
    predictor: Option<graftyard_types::SiteId>,
    paused: bool,
    slugs: &mut BTreeMap<AppId, Option<String>>,
) -> Result<Vec<InsightPut>> {
    let planned = {
        let core = h.core.borrow();
        let f = &core.as_ref().ok_or("not joined")?.m.group_fold().fold;
        insights::plan_job(job, &*f.core, &*f.meta, paused)
    };
    let answers = match planned.as_ref().and_then(|j| j.ask.as_ref()) {
        Some(ask) => match predictor {
            Some(site) => predict_on(&h.env, site, job.repo, network, record, ask).await,
            None => None,
        },
        None => None,
    };
    // The agent Apps' slugs this job's rows name, read from the install's records once per round.
    let apps: Vec<AppId> = {
        let core = h.core.borrow();
        let f = &core.as_ref().ok_or("not joined")?.m.group_fold().fold;
        insights::insights(&*f.core)
            .iter()
            .filter_map(|r| r.pr)
            .chain(planned.as_ref().and_then(|j| j.own.pr))
            .filter_map(|n| git::tiers::agent_meta(&*f.core, n).map(|m| m.app))
            .collect()
    };
    for a in apps {
        if let std::collections::btree_map::Entry::Vacant(v) = slugs.entry(a) {
            v.insert(app_slug(&h.env, a).await);
        }
    }
    let core = h.core.borrow();
    let f = &core.as_ref().ok_or("not joined")?.m.group_fold().fold;
    let own = planned.as_ref().map(|j| insights::own_row(j, answers.as_deref(), &*f.core, &*f.meta));
    Ok(insights::puts(job.repo, own, &*f.core, &*f.meta, |a| slugs.get(&a).cloned().flatten()))
}

/// `/predict` on the predictor site's git cache shard of the network: the verdicts in `ask.run`'s order, or `None`
/// when it did not answer in time (the job's runs then read `Stale`).
async fn predict_on(
    env: &Env,
    site: graftyard_types::SiteId,
    repo: RepoId,
    network: NetworkId,
    record: &PlacementRecord,
    ask: &insights::Ask,
) -> Option<Vec<Verdict>> {
    let sites = crate::SiteEnv::read(env).ok()?.sites;
    let stub = crate::fanout::stub(env, &sites, site, &git::first_shard_name(network, site)).ok()?;
    let rec = js_sys::encode_uri_component(&serde_json::to_string(record).ok()?);
    let url = format!("https://shard/predict?{}&record={rec}", git::shard_query(repo, network));
    let body = json!({ "base": ask.base, "head": ask.head, "against": ask.run }).to_string();
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(body.into()));
    let req = Request::new_with_init(&url, &init).ok()?;
    let call = async {
        let mut r = stub.fetch_with_request(req).await.ok()?;
        if r.status_code() != 200 {
            return None;
        }
        let a: PredictAnswer = r.json().await.ok()?;
        Some(a.verdicts())
    };
    let v = crate::host::within(CALL_WAIT, call).await.flatten()?;
    (v.len() == ask.run.len()).then_some(v)
}

/// The install's own `graftyard-insights` App and its live installation on `owner` that reaches `repo`.
fn installation(install: &AuthzFold, owner: &AuthzFold, repo: RepoId) -> Option<(AppId, InstallationId)> {
    owner.more.installations.iter().find_map(|(id, s)| {
        let row = s.row.as_ref()?;
        let ours = install.app(row.app).is_some_and(|r| r.slug.as_str() == insights::INSIGHTS_SLUG);
        let reaches = match &row.repos {
            graftyard_identity::RepoScope::All => true,
            graftyard_identity::RepoScope::Selected(rs) => rs.contains(&repo),
        };
        (ours && reaches).then_some((row.app, *id))
    })
}

/// A repository name for the edge's path, from the owner's `Authz` and the owner's login.
async fn repo_path(env: &Env, owner: &AuthzFold, info: git::search::RepoInfo) -> std::result::Result<String, String> {
    let name = owner.id_name(info.repo).ok_or("the owner's Authz names no such repository")?.as_str().to_owned();
    let login = crate::activity::login_of(env, info.owner).await?;
    Ok(format!("{login}/{name}"))
}

/// `POST .../insights` for one row: 201 and 200 are done, 409 means a newer push has its own job.
async fn post(
    env: &Env,
    owner: &AuthzFold,
    info: git::search::RepoInfo,
    app: AppId,
    inst: InstallationId,
    put: &InsightPut,
) -> std::result::Result<(), String> {
    let origin = env.var("GRAFTYARD_EDGE_ORIGIN").map(|v| v.to_string()).map_err(|_| "GRAFTYARD_EDGE_ORIGIN unset")?;
    let path = repo_path(env, owner, info).await?;
    let token = token(env, &origin, app, inst).await?;
    let body = graftyard_api::agents::insight_body(put).to_string();
    let url = format!("{origin}/api/graftyard/v1/repos/{path}/insights");
    let (status, text) = send(&url, Some(&token), body).await?;
    match status {
        200 | 201 | 409 => Ok(()),
        401 => {
            TOKENS.with(|t| t.borrow_mut().remove(&inst));
            Err(format!("insights POST: 401 {text}"))
        }
        s => Err(format!("insights POST: {s} {}", text.chars().take(200).collect::<String>())),
    }
}

/// The installation's token, minted at the edge under the App's JWT and kept until TOKEN_MARGIN_MS before it expires.
async fn token(env: &Env, origin: &str, app: AppId, inst: InstallationId) -> std::result::Result<String, String> {
    let now = crate::now_ms();
    if let Some(t) = TOKENS.with(|t| t.borrow().get(&inst).filter(|(exp, _)| now + TOKEN_MARGIN_MS < *exp).cloned()) {
        return Ok(t.1);
    }
    let jwt = app_jwt(env, app, now).await?;
    let url = format!("{origin}/api/v3/app/installations/{}/access_tokens", inst.0.0);
    let (status, text) = send(&url, Some(&format!("Bearer {jwt}")), "{}".into()).await?;
    if status != 201 {
        return Err(format!("access_tokens: {status} {}", text.chars().take(200).collect::<String>()));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let t = v["token"].as_str().ok_or("access_tokens: no token")?.to_owned();
    let exp = v["expires_at"]
        .as_str()
        .and_then(|s| js_sys::Date::parse(s).is_finite().then(|| js_sys::Date::parse(s) as u64))
        .unwrap_or(now + 3_600_000);
    TOKENS.with(|m| m.borrow_mut().insert(inst, (exp, t.clone())));
    Ok(t)
}

/// An App JWT for `app`, signed with the `INSIGHTS_APP_KEY_A` Secrets Store binding: PEM PKCS#8, as `graftyard apps
/// init` writes it (`cli/src/apps.rs`), so the key lives in the install account and no agents account holds it.
async fn app_jwt(env: &Env, app: AppId, now: u64) -> std::result::Result<String, String> {
    let text = env
        .secret_store(APP_KEY)
        .map_err(|e| e.to_string())?
        .get()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("INSIGHTS_APP_KEY_A is not set")?;
    let key = graftyard_actions::oidc::parse_key(&text).map_err(|e| format!("INSIGHTS_APP_KEY_A: {e}"))?;
    Ok(graftyard_identity::appauth::sign_app_jwt(&key, app, graftyard_types::Timestamp(now)))
}

/// One POST within CALL_WAIT: the status and the body.
async fn send(url: &str, auth: Option<&str>, body: String) -> std::result::Result<(u16, String), String> {
    let headers = Headers::new();
    let _ = headers.set("content-type", "application/json");
    let _ = headers.set("accept", "application/vnd.github+json");
    let _ = headers.set("user-agent", "graftyard-insights");
    if let Some(a) = auth {
        let a = if a.contains(' ') { a.to_owned() } else { format!("token {a}") };
        let _ = headers.set("authorization", &a);
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_headers(headers).with_body(Some(body.into()));
    let req = Request::new_with_init(url, &init).map_err(|e| e.to_string())?;
    let call = async {
        let mut r = Fetch::Request(req).send().await?;
        let s = r.status_code();
        Ok::<_, Error>((s, r.text().await.unwrap_or_default()))
    };
    match crate::host::within(CALL_WAIT, call).await {
        Some(Ok(r)) => Ok(r),
        Some(Err(e)) => Err(e.to_string()),
        None => Err(format!("{url}: no answer in {} s", CALL_WAIT.as_secs())),
    }
}

/// An `Authz` fold through the chain leader's `fresh`.
async fn authz(env: &Env, a: AccountId, record: &PlacementRecord) -> std::result::Result<AuthzFold, String> {
    let (v, _) = crate::lookup::call(env, ChainId::Authz(a), record, "/read", &json!({ "q": { "dep": true } })).await?;
    let bytes = v.get("value").and_then(Value::as_str).and_then(crate::host::unhex).ok_or("no Authz fold")?;
    codec::from_bytes(&bytes).map_err(|e| e.to_string())
}

async fn owner_authz(env: &Env, owner: AccountId, record: &PlacementRecord) -> std::result::Result<AuthzFold, String> {
    authz(env, owner, record).await
}

async fn install_authz(env: &Env) -> std::result::Result<AuthzFold, String> {
    let install = graftyard_identity::install_account();
    authz(env, install, &crate::member::owner_record(env, install).await?).await
}

/// An App's slug from its owner's `Authz`, through the App's `Names` row; `None` when either read fails.
async fn app_slug(env: &Env, app: AppId) -> Option<String> {
    let names = ChainId::Names(graftyard_identity::name_shard(&graftyard_identity::NameKey::App(app)));
    let record = crate::release::system_record(env, names).await.ok()?;
    let (v, _) = crate::lookup::call(env, names, &record, "/read", &json!({ "q": { "app": app.0.0 } })).await.ok()?;
    let owner = AccountId(graftyard_types::DbId(v.pointer("/value/app")?.as_i64()?));
    let f = authz(env, owner, &crate::member::owner_record(env, owner).await.ok()?).await.ok()?;
    f.app(app).map(|r| r.slug.as_str().to_owned())
}

/// The committed entries `from + 1 ..= through` of this member's log, from memory or the stored log.
fn entries(
    h: &Rc<Host<Repo>>,
    from: Index,
    through: Index,
) -> Result<Vec<graftyard_raft::LogEntry<git::repo::RepoEvent>>> {
    let core = h.core.borrow();
    let c = core.as_ref().ok_or("not joined")?;
    let sql = h.state.storage().sql();
    let first = c.m.group_fold().fold.first_index();
    let mut out = Vec::new();
    for i in from.0.max(first.0.saturating_sub(1)) + 1..=through.0 {
        let e = match c.m.entry_at(Index(i)) {
            Some(e) => e.clone(),
            None => crate::host::stored_entry::<Repo>(&sql, Index(i))
                .ok_or_else(|| Error::RustError(format!("entry {i} is in neither the member nor the stored log")))?,
        };
        out.push(e);
    }
    Ok(out)
}

/// An entry holding only this consumer's own cursor events: passing it alone commits nothing, or each cursor commit
/// would owe the next one.
fn own(e: &graftyard_raft::LogEntry<git::repo::RepoEvent>) -> bool {
    match &e.body {
        EntryBody::Events(evs) => {
            evs.iter().all(|ev| matches!(ev, git::repo::RepoEvent::ConsumerCursor { consumer: Consumer::Insights, .. }))
        }
        _ => false,
    }
}

/// A request id from the chain and the batch's end, so a round run twice commits its cursor once: the tag `0x494e`
/// ("IN") in the top 16 bits, then 112 bits of SHA-256.
fn rid(parts: &str) -> RequestId {
    use sha2::Digest as _;
    let h = sha2::Sha256::new().chain_update(parts).finalize();
    let low = u128::from_be_bytes(h[..16].try_into().expect("16 bytes")) & ((1u128 << 112) - 1);
    RequestId(Ulid((0x494eu128 << 112) | low))
}
