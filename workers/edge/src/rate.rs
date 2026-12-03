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

use std::cell::RefCell;
use std::time::Duration;

use graftyard_identity::{Actor, Credential, Principal};
use graftyard_types::SiteTable;
use graftyard_wire::rate::{Admit, Flush, Isolate, RateKey, Resource, Total};
use graftyard_wire::{RateLimits, Reply, Window};
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;

/// How long a request waits for its key's counter before it counts alone [guess].
const CALL: Duration = Duration::from_millis(1_500);

thread_local! {
    static ISOLATE: RefCell<Isolate> = RefCell::new(Isolate::new(isolate_id()));
}

/// Test installs: this isolate's id, sent back as `x-graft-rate-isolate`, so a hosted BF-66 run counts the isolates
/// that served a key (its bound is `RATE_FLUSH` per isolate).
#[cfg(feature = "test-faults")]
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
    let Some(key) = key(who, req) else { return Ok(()) };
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
    for _ in 0..3 {
        let now = crate::now().0;
        match ISOLATE.with(|i| i.borrow_mut().admit(key, r, now)) {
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
    let Some(key) = key(who, req) else { return RateLimits::Off };
    let now = crate::now().0;
    let f = ISOLATE.with(|i| i.borrow_mut().flush(&key, &Resource::ALL, now));
    let since = js_sys::Date::now();
    ask(c.env, c.sites, &key, f).await;
    // The same one counter round trip a key's first request waits on, without spending the window.
    c.timing.add("rate", since);
    let now = crate::now().0;
    RateLimits::On(ISOLATE.with(|i| i.borrow_mut().windows(&key, now)))
}
