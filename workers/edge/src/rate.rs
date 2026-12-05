//! Rate limits at the edge (`design/SHARED.md`, "Public service concerns" and `rest:rate-limit`; `design/DESIGN.md`,
//! Shape, Identity, `RateCounter`; `build/BUILD-PLAN.md`, M7-WP3). Off unless the script's `RATE_LIMITS` variable is
//! `on`: managed turns it on, and a BYOC or self-hosted install only when it turns GHES rate limits on. Off, no
//! response carries `x-ratelimit-*` and `/rate_limit` answers 404, as GHES does by default.
//!
//! On, each REST and GraphQL request is keyed (`key`): the user, the App installation, the job's repository for a
//! `GITHUB_TOKEN`, or the source address for an anonymous caller. The isolate's `graftyard_wire::Isolate` admits it
//! against its view of the key's window. When it says `Ask`, on a key's first request in a window and before it
//! would hold `RATE_FLUSH` unanswered requests, the request awaits the key's `RateCounter` object on `graft-site-a`'s
//! `RATE_<site>` binding, created with no location hint so it starts near its first caller. Past that, the isolate
//! flushes beside a request (`flush_due`). A counter that does not answer within `CALL` leaves the isolate counting
//! alone against the full limit. A spent window answers 403 with `x-ratelimit-remaining: 0` before the handler runs.
//! `/rate_limit` reads the same windows and does not count against them, and a `304` gives its count back.
//!
//! M7-WP14 (`decisions/DECISIONS.md`, "`push-caps`"):
//! - **Per-token keys.** An installation token of an App the install flags `AgentApp` keys its minted token (`jti`),
//!   not its installation (`design/AGENT-LAYER.md`, A1.12).
//! - **Content limits.** An issue-family write counts against `content_minute` (80) and `content_hour` (500), and a
//!   spent window answers GitHub's secondary rate limit. `graftyard-insights` writes and agent-gate approvals are
//!   exempt from them only; `core` still counts.
//!   On a managed front the same `content` runs in `api::front_count`, for the writes `graftyard_wire::rate`'s route
//!   table names, before the request goes to its cell, whose edge counts nothing (`decisions/DECISIONS.md`,
//!   "`front-content`").
//! - **Push caps.** With the edge's `PUSH_CAPS` set, a push asks its repository owner's and its network's
//!   `RateCounter` once each before any byte is read (`POST /push`, F298): the counter checks the `push_bytes` minute,
//!   takes the push lease, and reserves the push's `Content-Length`, or the rest of the minute's budget when git sent
//!   none, in one call. Once the body ended, `/push_done` sets the push's bytes to what was read and gives the lease
//!   back. No isolate admits on its own view of the window, so a window admits at most its cap plus one push. A spent
//!   window or a full lease answers a refusal that names the cap. Unset, the edge counts nothing and answers as before.

use std::cell::RefCell;
use std::time::Duration;

use graftyard_identity::{Actor, Credential, Principal};
use graftyard_types::SiteTable;
use graftyard_wire::rate::{Admit, CapHit, Flush, Isolate, PushAnswer, PushAsk, PushCaps, RateKey, Resource, Total};
use graftyard_wire::{RateLimits, Reply, Window};
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;

/// How long a request waits for its key's counter before it counts alone [guess].
const CALL: Duration = Duration::from_millis(1_500);

thread_local! {
    static ISOLATE: RefCell<Isolate> = RefCell::new(Isolate::new(isolate_id()));
}

/// This isolate's id. Test installs send it back as `x-graft-rate-isolate` on REST answers and on capped pushes, so a
/// hosted BF-66 or BF-86 run counts the isolates that served a key; a capped push names it to its counter (`PushAsk`).
pub(crate) fn isolate() -> String {
    ISOLATE.with(|i| i.borrow().id().to_owned())
}

fn isolate_id() -> String {
    crate::rand10().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether this install counts rate limits.
pub(crate) fn on(env: &Env) -> bool {
    env.var("RATE_LIMITS").is_ok_and(|v| v.to_string() == "on")
}

/// Whether this install runs managed mode's public-service rules (`design/SHARED.md`, "Public service concerns";
/// `decisions/DECISIONS.md`, "`managed-rules`"): the edge's `MANAGED` is `on`. Unset, none of them counts, reads, or
/// answers anything, so a BYOC or self-hosted install answers byte for byte as before.
pub(crate) fn managed(env: &Env) -> bool {
    env.var("MANAGED").is_ok_and(|v| v.to_string() == "on")
}

/// How long an anonymous fetch waits on its network's home shard, in its catch-up and in line for a stock
/// upload-pack slot, before the shard answers 503 `warming` and the edge sheds it with `Retry-After` [guess]. An
/// authenticated fetch waits `VALIDATE_WAIT_HOME_S` there and then tries the other shards, so under load anonymous
/// fetches are shed first.
pub(crate) const ANON_SHARD_WAIT_S: u32 = 2;

/// One request of a managed key in its hour window: the seconds until the window resets when it is spent.
async fn managed_spent(c: &Ctx<'_>, key: &RateKey) -> Option<u64> {
    match admit(c, key, Resource::Core).await {
        Admit::No(w) => Some(w.reset.saturating_sub(crate::now().0 / 1_000).max(1)),
        _ => None,
    }
}

/// The source address's key, `None` without one.
fn ip_of(req: &Request) -> Option<graftyard_wire::IpPrefix> {
    graftyard_wire::IpPrefix::parse(&req.headers().get("cf-connecting-ip").ok().flatten()?)
}

/// An anonymous negotiation's lease on its address's `RateCounter`, given back when its answer ends (`git_end`).
pub(crate) struct GitLease {
    key: RateKey,
    id: String,
}

/// Managed: anonymous git from one address. Every upload-pack request, the advertisement and each POST (a v2 clone
/// spends three), counts against the address's git window (`ANON_GIT_HOUR`), so a client that skips the advertisement
/// is counted too; a POST, which streams the pack, also holds one of the address's `ANON_GIT_CONCURRENT` leases until
/// its answer ends, or `PUSH_LEASE_MS` at most. Past either, 429 with `Retry-After` before any git byte. A counter
/// that does not answer lets the request through without a lease, as a push cap's does.
pub(crate) async fn anon_git(
    c: &Ctx<'_>,
    req: &Request,
    post: bool,
) -> Result<std::result::Result<Option<GitLease>, Response>> {
    let Some(ip) = ip_of(req) else { return Ok(Ok(None)) };
    let key = RateKey::Git(ip);
    if let Some(retry) = managed_spent(c, &key).await {
        let r = crate::text(c.rid, 429, "Too many anonymous git requests from this address; retry later\n")?;
        r.headers().set("retry-after", &retry.to_string())?;
        return Ok(Err(r));
    }
    if !post {
        return Ok(Ok(None));
    }
    let id = c.rid.0.to_string();
    let body = json!({ "id": id, "max": graftyard_wire::rate::ANON_GIT_CONCURRENT });
    match lease_send(c.env, c.sites, &key, "/hold", &body).await {
        Some(200) => Ok(Ok(Some(GitLease { key, id }))),
        Some(429) => {
            let r = crate::text(c.rid, 429, "Too many concurrent anonymous git requests from this address; retry\n")?;
            r.headers().set("retry-after", "5")?;
            Ok(Err(r))
        }
        _ => Ok(Ok(None)),
    }
}

/// `r` with its body passed through unread, and `lease` given back once the body ended or the client went away.
pub(crate) fn git_end(c: &Ctx<'_>, lease: GitLease, r: Response) -> Result<Response> {
    let (tx, rx) = futures_channel::oneshot::channel::<()>();
    let (env, sites) = (c.env.clone(), c.sites.clone());
    c.ctx.wait_until(async move {
        let _ = rx.await;
        lease_send(&env, &sites, &lease.key, "/release", &json!({ "id": lease.id })).await;
    });
    let worker::ResponseBody::Stream(body) = r.body().clone() else { return Ok(r) };
    // The sender lives in the stream, so the stream's end or its drop (a client that went away) wakes the release.
    let chunks = wasm_streams::ReadableStream::from_raw(body).into_stream();
    let chunks = futures_util::StreamExt::map(chunks, move |c| {
        let _held = &tx;
        c
    });
    let raw = wasm_streams::ReadableStream::from_stream(chunks).into_raw();
    let (status, headers) = (r.status_code(), r.headers().clone());
    Ok(Response::from_body(worker::ResponseBody::Stream(raw))?.with_status(status).with_headers(headers))
}

/// Managed: one signup from the request's address and autonomous system (`cf.asn`), against `SIGNUP_IP_HOUR` and
/// `SIGNUP_ASN_HOUR`: the seconds until the spent window resets.
pub(crate) async fn signup_spent(c: &Ctx<'_>, req: &Request) -> Option<u64> {
    if !managed(c.env) {
        return None;
    }
    if let Some(ip) = ip_of(req)
        && let Some(retry) = managed_spent(c, &RateKey::Signup(ip)).await
    {
        return Some(retry);
    }
    let cf = js_sys::Reflect::get(req.inner().as_ref(), &"cf".into()).ok().filter(|v| v.is_object())?;
    let asn = js_sys::Reflect::get(&cf, &"asn".into()).ok()?.as_f64()?;
    managed_spent(c, &RateKey::SignupAsn(asn as u32)).await
}

/// Managed: one repository created or forked into `owner`, against `CREATES_HOUR`; past it GitHub's secondary rate
/// limit, before the owner's `Authz` chain is written.
pub(crate) async fn creates_spent(c: &Ctx<'_>, owner: graftyard_types::AccountId) -> Option<Reply> {
    if !managed(c.env) {
        return None;
    }
    let retry = managed_spent(c, &RateKey::Creates(owner)).await?;
    Some(Reply::secondary_rate_limit(u32::try_from(retry).unwrap_or(u32::MAX)))
}

thread_local! {
    /// Each account's creation time as its `Identity` fold records it, `None` for an account created before the
    /// fold recorded one. It never changes, so an isolate keeps it.
    static CREATED: RefCell<std::collections::HashMap<graftyard_types::AccountId, Option<u64>>> =
        RefCell::new(Default::default());
}

/// `a`'s creation time in ms, from its `Identity` fold; `None` when unrecorded or unread, so a read that fails leaves
/// GitHub's limits.
async fn account_created(c: &Ctx<'_>, a: graftyard_types::AccountId) -> Option<u64> {
    if let Some(t) = CREATED.with(|m| m.borrow().get(&a).copied()) {
        return t;
    }
    let record = crate::placement(c, a).await.ok()??;
    let body = json!({ "q": {} }).to_string();
    let chain = graftyard_types::ChainId::Identity(a);
    let (v, _, _) =
        graftyard_lookup::call_opt(&c.bindings(), chain, &record, "/read", body.as_bytes()).await.ok()??;
    let t = v["value"]["created"]["created"].as_u64();
    CREATED.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= graftyard_wire::rate::MAX_KEYS {
            m.clear();
        }
        m.insert(a, t);
    });
    t
}

async fn lease_send(env: &Env, sites: &SiteTable, key: &RateKey, path: &str, body: &Value) -> Option<u16> {
    let stub = stub(env, sites, key).ok()?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(body.to_string().into()));
    let req = Request::new_with_init(&format!("https://rate{path}"), &init).ok()?;
    let r = graftyard_lookup::within(CALL, stub.fetch_with_request(req)).await?.ok()?;
    Some(r.status_code())
}

/// A minted token's key: the SHA-256 of its `jti`, so the object's name never carries the token's id.
fn token_key(jti: &graftyard_identity::Jti) -> RateKey {
    use sha2::Digest as _;
    RateKey::Token(
        sha2::Sha256::new().chain_update(b"graftyard/rate/jti/").chain_update(jti.0.to_string()).finalize().into(),
    )
}

/// `key`, with an `AgentApp`'s installation token keyed by its minted token (`design/AGENT-LAYER.md`, A1.12): only
/// that case reads the install's `Authz` (`install_authz`, cached per request).
async fn key_of(c: &Ctx<'_>, who: Option<&Principal>, req: &Request) -> Option<RateKey> {
    let k = key(who, req)?;
    let app = match (&k, who) {
        (RateKey::Installation(_), Some(Principal { actor: Actor::App { app, .. }, .. })) => *app,
        _ => return Some(k),
    };
    let flagged =
        crate::install_authz(c).await.is_some_and(|f| graftyard_identity::AuthzRead::agent_app(&f, app).is_some());
    Some(agent_key(k, who, flagged))
}

/// `k` for an `AgentApp`'s installation token (`flagged`): its minted token's key; any other key is `k`.
fn agent_key(k: RateKey, who: Option<&Principal>, flagged: bool) -> RateKey {
    match (&k, who.map(|w| &w.credential)) {
        (RateKey::Installation(_), Some(Credential::Stateless(claims))) if flagged => token_key(&claims.jti),
        _ => k,
    }
}

/// Whether an issue-family write is exempt from the content limits (`design/AGENT-LAYER.md`, A1.12):
/// `graftyard-insights`' verdicts, and an approval of a pull request with `AgentMeta`, which writes `AgentGate`.
pub(crate) fn content_exempt<B>(op: &graftyard_git::issue_ops::IssueOp<B>, agent_meta: bool) -> bool {
    use graftyard_git::issue_ops::IssueOp;
    match op {
        IssueOp::PutInsight(_) => true,
        IssueOp::Review { state, .. } => *state == graftyard_git::issues::ReviewState::Approved && agent_meta,
        _ => false,
    }
}

/// The caller's key. An installation token keys its installation (a job's `GITHUB_TOKEN` its repository, whose
/// installation id is negative), a user's token its account, and no credential the source address.
pub(crate) fn key(who: Option<&Principal>, req: &Request) -> Option<RateKey> {
    match who.map(|w| (&w.actor, &w.credential)) {
        Some((Actor::App { installation, .. }, Credential::Stateless(claims))) => {
            Some(match (graftyard_identity::stateless::is_actions_installation(*installation), &claims.repos) {
                (true, graftyard_identity::RepoScope::Selected(r)) if r.len() == 1 => RateKey::JobToken(r[0]),
                _ => RateKey::Installation(installation.0),
            })
        }
        Some((Actor::App { installation, .. }, _)) => Some(RateKey::Installation(installation.0)),
        Some((Actor::User(u) | Actor::SiteAdmin(u), _)) => Some(RateKey::User(u.0)),
        Some((Actor::Anonymous, _)) | None => {
            let ip = req.headers().get("cf-connecting-ip").ok().flatten()?;
            graftyard_wire::IpPrefix::parse(&ip).map(RateKey::Ip)
        }
    }
}

/// The `RateCounter` object of `key`, on the first site's `RATE_<n>` binding, with no hint.
fn stub(env: &Env, sites: &SiteTable, key: &RateKey) -> Result<Stub> {
    let site = sites.0.iter().find(|s| !s.spare).ok_or_else(|| Error::RustError("no site".into()))?;
    env.durable_object(&format!("RATE_{}", site.id.0))?.get_by_name(&key.name())
}

async fn send(env: &Env, sites: &SiteTable, key: &RateKey, f: &Flush) -> Option<Vec<Total>> {
    let stub = stub(env, sites, key).ok()?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(serde_json::to_string(f).ok()?.into()));
    let req = Request::new_with_init("https://rate/flush", &init).ok()?;
    let mut r = graftyard_lookup::within(CALL, stub.fetch_with_request(req)).await?.ok()?;
    if r.status_code() != 200 {
        return None;
    }
    let v: Value = r.json().await.ok()?;
    serde_json::from_value(v["totals"].clone()).ok()
}

/// Sends `f` and applies the answer, or counts alone on none.
async fn ask(env: &Env, sites: &SiteTable, key: &RateKey, f: Flush) {
    let got = send(env, sites, key, &f).await;
    let now = crate::now().0;
    ISOLATE.with(|i| match got {
        Some(t) => i.borrow_mut().answered(key, &f, &t),
        None => i.borrow_mut().failed(key, &f, now),
    });
}

/// One request's rate state (`Ctx::rate`): the resource it spends, set by `api::serve` on REST and GraphQL when
/// limits are on, and what counting it found.
#[derive(Default)]
pub(crate) struct Slot {
    pub(crate) resource: Option<Resource>,
    pub(crate) key: Option<RateKey>,
    pub(crate) window: Option<(Resource, Window)>,
    pub(crate) refused: bool,
    counted: bool,
}

impl Slot {
    /// The headers' windows for `Meta`, `Off` when nothing was counted.
    pub(crate) fn limits(&self) -> RateLimits {
        match self.window {
            Some((r, w)) => RateLimits::On(vec![(r.name(), w)]),
            None => RateLimits::Off,
        }
    }

    /// The reply a spent window answers in place of the handler's.
    pub(crate) fn refusal(&self) -> Option<Reply> {
        let (r, w) = self.window.filter(|_| self.refused)?;
        let _ = r;
        let retry = w.reset.saturating_sub(crate::now().0 / 1_000).max(1);
        Some(
            Reply::json(
                403,
                json!({
                    "message": "API rate limit exceeded. Check out the documentation for more details.",
                    "documentation_url": "https://docs.github.com/enterprise-server@3.22/rest/using-the-rest-api/rate-limits-for-the-rest-api",
                    "status": "403",
                }),
            )
            .with("retry-after", retry.to_string()),
        )
    }
}

/// Counts this request once, when `api::serve` named a resource: called by `authenticate` with the caller it found,
/// and by `api::serve` for a route that never authenticated. A spent window sets `refused` and fails, so the handler
/// stops at its `authenticate` and `api::serve` answers the 403.
pub(crate) async fn count(c: &Ctx<'_>, who: Option<&Principal>, req: &Request) -> Result<()> {
    let Some(r) = ({
        let s = c.rate.borrow();
        s.resource.filter(|_| !s.counted)
    }) else {
        return Ok(());
    };
    c.rate.borrow_mut().counted = true;
    let Some(key) = key_of(c, who, req).await else { return Ok(()) };
    let got = admit(c, &key, r).await;
    let mut s = c.rate.borrow_mut();
    s.key = Some(key);
    match got {
        Admit::Yes(w) => s.window = Some((r, w)),
        Admit::No(w) => {
            s.window = Some((r, w));
            s.refused = true;
            return Err(Error::RustError("API rate limit exceeded".into()));
        }
        _ => {}
    }
    Ok(())
}

/// Admits one request of `key` in `r`, asking the counter when the isolate's state says to.
async fn admit(c: &Ctx<'_>, key: &RateKey, r: Resource) -> Admit {
    match key.limit(r) {
        Some(limit) => admit_n(c, key, r, limit, 1).await,
        None => Admit::Uncounted,
    }
}

/// `admit` against `limit` with weight `n` (`Isolate::admit_n`).
async fn admit_n(c: &Ctx<'_>, key: &RateKey, r: Resource, limit: u64, n: u64) -> Admit {
    for _ in 0..3 {
        let now = crate::now().0;
        match ISOLATE.with(|i| i.borrow_mut().admit_n(key, r, limit, n, now)) {
            Admit::Yes(w) => {
                let due = ISOLATE.with(|i| i.borrow_mut().flush_due(key, now));
                if let Some(f) = due {
                    let (env, sites, key) = (c.env.clone(), c.sites.clone(), key.clone());
                    c.ctx.wait_until(async move { ask(&env, &sites, &key, f).await });
                }
                return Admit::Yes(w);
            }
            Admit::Ask => {
                let f = ISOLATE.with(|i| i.borrow_mut().flush(key, &[r], now));
                let since = js_sys::Date::now();
                ask(c.env, c.sites, key, f).await;
                // The wait a key's first request (or a full `RATE_FLUSH`) adds, as stage `rate` (`rate-counter`'s Flip).
                c.timing.add("rate", since);
            }
            other => return other,
        }
    }
    Admit::Uncounted
}

/// A `304`'s count goes back (`counts_against_limit`).
pub(crate) fn release(c: &Ctx<'_>) {
    let s = c.rate.borrow();
    if let (Some(key), Some((r, _))) = (&s.key, s.window) {
        let now = crate::now().0;
        ISOLATE.with(|i| i.borrow_mut().release(key, r, now));
    }
}

/// `/rate_limit`'s windows for the caller, after one ask so a cold isolate reports the counter's totals. It does not
/// count against them.
pub(crate) async fn windows(c: &Ctx<'_>, who: Option<&Principal>, req: &Request) -> RateLimits {
    let Some(key) = key_of(c, who, req).await else { return RateLimits::Off };
    let now = crate::now().0;
    let f = ISOLATE.with(|i| i.borrow_mut().flush(&key, &Resource::ALL, now));
    let since = js_sys::Date::now();
    ask(c.env, c.sites, &key, f).await;
    // The same one counter round trip a key's first request waits on, without spending the window.
    c.timing.add("rate", since);
    let now = crate::now().0;
    RateLimits::On(ISOLATE.with(|i| i.borrow_mut().windows(&key, now)))
}

/// The content limits on one issue-family write (`design/SHARED.md`, "Public service concerns": 80 content-creating
/// requests a minute, 500 an hour), against the key `count` found. `None` lets it through: limits off, nothing
/// counted, or `exempt` (`graftyard-insights` and agent-gate writes, `design/AGENT-LAYER.md`, A1.12). A spent window
/// answers GitHub's secondary rate limit.
pub(crate) async fn content(c: &Ctx<'_>, exempt: bool) -> Option<Reply> {
    let key = c.rate.borrow().key.clone()?;
    if exempt || !on(c.env) {
        return None;
    }
    // Managed: a user's first 24 hours take the reduced limits (`graftyard_wire::rate::content_limits`).
    let (minute, hour) = match &key {
        RateKey::User(a) if managed(c.env) => {
            graftyard_wire::rate::content_limits(account_created(c, *a).await, crate::now().0)
        }
        _ => (key.limit(Resource::ContentMinute)?, key.limit(Resource::ContentHour)?),
    };
    for (r, limit) in [(Resource::ContentMinute, minute), (Resource::ContentHour, hour)] {
        if let Admit::No(w) = admit_n(c, &key, r, limit, 1).await {
            if r == Resource::ContentHour {
                let now = crate::now().0;
                ISOLATE.with(|i| i.borrow_mut().release(&key, Resource::ContentMinute, now));
            }
            let retry = w.reset.saturating_sub(crate::now().0 / 1_000).max(1);
            return Some(Reply::secondary_rate_limit(u32::try_from(retry).unwrap_or(u32::MAX)));
        }
    }
    None
}

/// The edge's `PUSH_CAPS` (`decisions/DECISIONS.md`, "`push-caps`"), `None` when unset or empty: then no push counts.
pub(crate) fn push_caps(env: &Env) -> Option<PushCaps> {
    let v = env.var("PUSH_CAPS").ok()?.to_string();
    if v.trim().is_empty() {
        return None;
    }
    match PushCaps::parse(&v) {
        Ok(c) => Some(c),
        Err(e) => {
            console_error!("{e}: push caps off");
            None
        }
    }
}

/// One push's caps: the owner's and the network's keys, each with its byte cap and lease cap, and the keys whose
/// counters admitted it.
pub(crate) struct PushCapped {
    pub(crate) scopes: Vec<(RateKey, String, graftyard_wire::Cap)>,
    lease: String,
    held: std::cell::RefCell<Vec<RateKey>>,
}

impl PushCapped {
    /// The caps of a push to `owner_login`'s repository on `net`, or `None` when neither has one.
    pub(crate) fn new(
        caps: &PushCaps,
        owner: graftyard_types::AccountId,
        owner_login: &str,
        net: graftyard_types::NetworkId,
        rid: graftyard_types::RequestId,
    ) -> Option<PushCapped> {
        let scopes: Vec<_> = [
            (RateKey::Account(owner), format!("account {owner_login}"), caps.account(owner_login)),
            (RateKey::Network(net), format!("network {}", net.0.0), caps.network(net)),
        ]
        .into_iter()
        .filter(|(_, _, cap)| cap.bytes.is_some() || cap.pushes.is_some())
        .collect();
        (!scopes.is_empty()).then(|| PushCapped { scopes, lease: rid.0.to_string(), held: Default::default() })
    }
}

/// The byte windows of `p` as their counters hold them, reservations included: the first spent one's refusal. Takes
/// nothing; the receive-pack advertisement asks it so git sends no pack into a spent window.
pub(crate) async fn push_bytes_spent(c: &Ctx<'_>, p: &PushCapped) -> Option<CapHit> {
    for (key, scope, cap) in &p.scopes {
        let Some(limit) = cap.bytes else { continue };
        let ask =
            PushAsk { id: p.lease.clone(), isolate: isolate(), bytes: Some(limit), check: true, ..PushAsk::default() };
        if let Some(PushAnswer::Bytes { used, reset }) = push_call(c, key, "/push", &ask).await {
            return Some(bytes_hit(scope, limit, used, reset));
        }
    }
    None
}

/// Admits `p` on each capped scope's counter, which checks the byte window, takes the lease and reserves `want` bytes
/// (the body's `Content-Length`; `None`, the rest of the window) in one call (F298). A scope that refuses gives back
/// what the scopes before it took. A counter that does not answer lets the push through on that scope, as the lease
/// did: the cap bounds one tenant, it is not a lock.
pub(crate) async fn push_admit(c: &Ctx<'_>, p: &PushCapped, want: Option<u64>) -> Option<CapHit> {
    let since = js_sys::Date::now();
    for (key, scope, cap) in &p.scopes {
        let ask = PushAsk {
            id: p.lease.clone(),
            isolate: isolate(),
            bytes: cap.bytes,
            want,
            pushes: cap.pushes,
            check: false,
        };
        let hit = match push_call(c, key, "/push", &ask).await {
            Some(PushAnswer::Admitted { .. }) => {
                p.held.borrow_mut().push(key.clone());
                None
            }
            Some(PushAnswer::Bytes { used, reset }) => Some(bytes_hit(scope, cap.bytes.unwrap_or(0), used, reset)),
            Some(PushAnswer::Pushes { .. }) => {
                Some(CapHit::Pushes { scope: scope.clone(), cap: cap.pushes.unwrap_or(0) })
            }
            None => {
                console_error!("push cap {}: no answer, admitted without it", key.name());
                None
            }
        };
        if hit.is_some() {
            push_done(c, p, 0);
            c.timing.add("capask", since);
            return hit;
        }
    }
    // The counter round trips a capped push waits on before its body is read (F298's cost line).
    c.timing.add("capask", since);
    None
}

/// `p` ended having read `bytes`: each admitting counter sets its reservation to them and gives the lease back,
/// beside the reply.
pub(crate) fn push_done(c: &Ctx<'_>, p: &PushCapped, bytes: u64) {
    for key in p.held.borrow_mut().drain(..) {
        let (env, sites, id) = (c.env.clone(), c.sites.clone(), p.lease.clone());
        c.ctx.wait_until(async move {
            let body = json!({ "id": id, "bytes": bytes });
            push_send(&env, &sites, &key, "/push_done", &body).await;
        });
    }
}

fn bytes_hit(scope: &str, cap: u64, used: u64, reset: u64) -> CapHit {
    let retry_s = reset.saturating_sub(crate::now().0 / 1_000);
    CapHit::Bytes { scope: scope.to_owned(), cap, used, retry_s }
}

async fn push_call(c: &Ctx<'_>, key: &RateKey, path: &str, ask: &PushAsk) -> Option<PushAnswer> {
    let v = push_send(c.env, c.sites, key, path, &serde_json::to_value(ask).ok()?).await?;
    serde_json::from_value(v).ok()
}

async fn push_send(env: &Env, sites: &SiteTable, key: &RateKey, path: &str, body: &Value) -> Option<Value> {
    let stub = stub(env, sites, key).ok()?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(body.to_string().into()));
    let req = Request::new_with_init(&format!("https://rate{path}"), &init).ok()?;
    let mut r = graftyard_lookup::within(CALL, stub.fetch_with_request(req)).await?.ok()?;
    if r.status_code() != 200 {
        return None;
    }
    r.json().await.ok()
}

/// Test installs: the byte windows of `key`'s counter, with each edge isolate's bytes (`/_bed/push_state`).
#[cfg(feature = "test-faults")]
pub(crate) async fn push_state(c: &Ctx<'_>, key: &RateKey) -> Result<Response> {
    stub(c.env, c.sites, key)?.fetch_with_str("https://rate/push_state").await
}

/// Test installs: `key`'s total in `resource`'s `window` (the current one when `None`; the counter answers the one
/// before it too), from an empty flush under an isolate id no edge uses.
#[cfg(feature = "test-faults")]
pub(crate) async fn total(c: &Ctx<'_>, key: &RateKey, resource: &str, window: Option<u64>) -> Result<Response> {
    let Some(r) = Resource::parse(resource) else { return Response::error("unknown resource", 400) };
    let window = window.unwrap_or_else(|| key.window_start(r, crate::now().0 / 1_000));
    let f = Flush {
        isolate: "bed-total".into(),
        counts: vec![graftyard_wire::rate::Count { resource: r.name().into(), window, own: 0 }],
    };
    match send(c.env, c.sites, key, &f).await {
        Some(t) => Response::from_json(&json!({ "key": key.name(), "window": window, "totals": t })),
        None => Response::error("the counter did not answer", 503),
    }
}

#[cfg(test)]
mod tests {
    use graftyard_git::issue_ops::IssueOp;
    use graftyard_git::issues::{IssueNumber, ReviewState};
    use graftyard_git::refs::ObjectId;
    use graftyard_identity::stateless::InstallationClaims;
    use graftyard_identity::{
        Actor, AppId, Credential, InstallationId, Jti, Kid, PermissionSet, Principal, RepoScope, ScopeSet,
    };
    use graftyard_types::{DbId, Timestamp, Ulid};
    use graftyard_wire::RateKey;

    fn app_token(jti: u128) -> Principal {
        Principal {
            actor: Actor::App { app: AppId(DbId(5)), installation: InstallationId(DbId(9)) },
            scopes: ScopeSet(0),
            credential: Credential::Stateless(Box::new(InstallationClaims {
                app: AppId(DbId(5)),
                installation: InstallationId(DbId(9)),
                repos: RepoScope::All,
                permissions: PermissionSet::default(),
                jti: Jti(Ulid(jti)),
                iat: Timestamp(5),
                exp: Timestamp(3605),
                kid: Kid(0),
                task: None,
            })),
            sso_orgs: Default::default(),
        }
    }

    /// A1.12: an `AgentApp`'s installation tokens each get their own window; another App's share the installation's.
    #[test]
    fn an_agent_apps_tokens_each_key_their_own_window_and_another_apps_share_the_installation() {
        let inst = || RateKey::Installation(DbId(9));
        let (a, b) = (app_token(1), app_token(2));
        let ka = super::agent_key(inst(), Some(&a), true);
        assert!(matches!(ka, RateKey::Token(_)), "{ka:?}");
        assert_ne!(ka, super::agent_key(inst(), Some(&b), true), "two minted tokens, two windows");
        assert_eq!(ka, super::agent_key(inst(), Some(&a), true), "one token, one window");
        assert_eq!(super::agent_key(inst(), Some(&a), false), inst(), "not an AgentApp: the installation's");
        let user = RateKey::User(graftyard_types::AccountId(DbId(3)));
        assert_eq!(super::agent_key(user.clone(), Some(&a), true), user, "only an installation key moves");
    }

    /// A1.12's exemption covers an approval of an agent's pull request (it writes `AgentGate`) and insights, and no
    /// other write: not a comment, not an approval of a human's pull request, not a request for changes.
    #[test]
    fn only_insights_and_an_agent_gate_approval_are_exempt_from_content_limits() {
        let review =
            |state| IssueOp::<()>::Review { n: IssueNumber(1), state, commit: ObjectId([1; 20]), body: "".into() };
        assert!(super::content_exempt(&review(ReviewState::Approved), true));
        assert!(!super::content_exempt(&review(ReviewState::Approved), false));
        assert!(!super::content_exempt(&review(ReviewState::ChangesRequested), true));
        let comment = IssueOp::<()>::Comment {
            on: graftyard_git::issues::CommentTarget::Issue(IssueNumber(1)),
            body: "x".into(),
            reply_to: None,
        };
        assert!(!super::content_exempt(&comment, true));
    }
}
