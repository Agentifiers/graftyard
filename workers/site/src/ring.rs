//! The site Worker's ring route (`design/DESIGN.md`, Shape, "Account-separated sites (option)"): a member call from a
//! script in another account, signed with a ring key (`graftyard_release::ring`), checked here and forwarded to this
//! site's own binding. The caller's side is `graftyard_lookup::ring`.
//!
//! A key is accepted when the `Release` view's latest `Keys.ring` lists it, so a new key works from the commit of the
//! `Keys` that adds it, before its site switches to it (`decisions/DECISIONS.md`, "`ring-key-switch`"). While this
//! isolate's view holds no `Keys` (a cold isolate, or an install whose `Release` group has not elected yet, whose first
//! election runs over these calls), the keys are the `Https` sites' keys in this script's own `GRAFTYARD_SITES`, which
//! the key-before-switch rule keeps inside `Keys.ring`. The handler never waits on the view: it starts a refresh beside
//! the call and reads what the isolate holds.

use graftyard_lookup::Link;
use graftyard_release::KeyId;
use graftyard_release::ring::{self, Target};
use graftyard_types::Timestamp;
use worker::*;

use crate::SiteEnv;

/// Whether `path` is a ring call, for the fetch handler.
pub fn is_ring(path: &str) -> bool {
    path.starts_with(ring::RING_PATH) && path[ring::RING_PATH.len()..].starts_with('/')
}

/// Whether this site's own link is `Https`, so its Worker has a public route.
pub fn public(env: &Env) -> bool {
    SiteEnv::read(env)
        .is_ok_and(|s| s.sites.get(s.id).is_some_and(|me| matches!(me.link, graftyard_types::SiteLink::Https { .. })))
}

/// Every ring key this site accepts now: the view's `Keys.ring`, or the table's `Https` keys while it holds none.
fn listed(env: &Env, site: &SiteEnv, ctx: &Context) -> Vec<KeyId> {
    if let Some(anchor) = crate::release::anchor(env) {
        graftyard_lookup::view::refresh_beside(env, &site.sites, &anchor, Some(ctx), true);
        let held =
            graftyard_lookup::view::with(|r| r.fold.keys.as_ref().map(|k| k.ring.iter().map(|(_, k)| *k).collect()));
        if let Some(keys) = held {
            return keys;
        }
    }
    site.sites
        .0
        .iter()
        .filter_map(|s| match &s.link {
            graftyard_types::SiteLink::Https { key, .. } => Some(KeyId(*key)),
            graftyard_types::SiteLink::Binding { .. } => None,
        })
        .collect()
}

/// `{RING_PATH}/...`: 401 for a call whose signature, key, or time does not verify, 404 for a target this site does
/// not bind, else the object's own answer.
pub async fn handled(mut req: Request, env: Env, ctx: &Context) -> Result<Response> {
    let url = req.url()?;
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let host = match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    };
    let Some(target) = Target::parse(&path) else { return Response::error("not a ring target", 404) };
    let site = SiteEnv::read(&env)?;
    let keys = listed(&env, &site, ctx);
    let method = req.method();
    let body = match method {
        Method::Get | Method::Head => Vec::new(),
        _ => req.bytes().await?,
    };
    let h = |n: &str| req.headers().get(n).ok().flatten();
    let checked = ring::verify(
        h(ring::KEY_HEADER).as_deref(),
        h(ring::AT_HEADER).as_deref(),
        h(ring::SIG_HEADER).as_deref(),
        &host,
        method.as_ref(),
        &path,
        &body,
        Timestamp(crate::now_ms()),
        |k| keys.contains(k),
    );
    if let Err(e) = checked {
        return Response::error(format!("ring: {e}"), 401);
    }
    let b = graftyard_lookup::Bindings { env: &env, sites: &site.sites };
    // Only this site's own binding: a target this script does not bind is never relayed on.
    let Ok(Link::Stub(stub)) = b.object(&target.class, site.id, &target.name, target.jurisdiction.as_deref()) else {
        return Response::error(format!("ring: this site binds no {} object", target.class), 404);
    };
    let headers = Headers::new();
    for (k, v) in req.headers().entries() {
        if ![ring::KEY_HEADER, ring::AT_HEADER, ring::SIG_HEADER, "content-length", "host"].contains(&k.as_str()) {
            headers.set(&k, &v)?;
        }
    }
    let mut init = RequestInit::new();
    init.with_method(method).with_headers(headers);
    if !body.is_empty() {
        init.with_body(Some(js_sys::Uint8Array::from(body.as_slice()).into()));
    }
    stub.fetch_with_request(Request::new_with_init(
        &format!("https://{}{}", target.class.to_lowercase(), target.path),
        &init,
    )?)
    .await
}
