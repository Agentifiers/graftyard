//! The account-separated link (`design/DESIGN.md`, Shape, "Account-separated sites (option)"; `SiteLink::Https`):
//! a call to a class of a site this script holds no binding to goes as an Ed25519-signed request through that site's
//! Worker (`graftyard_release::ring`), which checks it against `Keys.ring` and forwards it to its own binding.
//!
//! `Link` is what `Bindings::member`, `registry`, and `object` return: the binding's `Stub` when the script binds the
//! class, else a ring call when the site's link is `Https`. Its `fetch_with_request` and `fetch_with_str` take what a
//! `Stub`'s take, so a caller does not know which it holds.

use std::cell::RefCell;

use graftyard_release::ring::{self, Target};
use graftyard_release::{Anchor, KeyId};
use graftyard_types::{SiteLink, SiteTable, Timestamp};
use worker::*;

/// The Secrets Store binding of this script's ring seed: an Ed25519 seed, 64 hex digits.
pub const RING_KEY: &str = "RING_KEY";

thread_local! {
    /// The ring seed, read once per isolate.
    static SEED: RefCell<Option<[u8; 32]>> = const { RefCell::new(None) };
}

/// A class of a site: through this script's binding, or as a signed call to the site's Worker.
pub enum Link {
    Stub(Stub),
    Ring { env: Env, host: String, target: Target },
}

impl Link {
    pub async fn fetch_with_request(&self, req: Request) -> Result<Response> {
        match self {
            Link::Stub(s) => s.fetch_with_request(req).await,
            Link::Ring { env, host, target } => ring_call(env, host, target, req).await,
        }
    }

    pub async fn fetch_with_str(&self, url: &str) -> Result<Response> {
        match self {
            Link::Stub(s) => s.fetch_with_str(url).await,
            Link::Ring { env, host, target } => ring_call(env, host, target, Request::new(url, Method::Get)?).await,
        }
    }
}

/// This script's ring seed (`RING_KEY`), read once per isolate.
pub async fn seed(env: &Env) -> Result<[u8; 32]> {
    if let Some(s) = SEED.with(|s| *s.borrow()) {
        return Ok(s);
    }
    let text = env
        .secret_store(RING_KEY)
        .map_err(|e| Error::RustError(format!("{RING_KEY} is not bound: {e}")))?
        .get()
        .await?
        .ok_or_else(|| Error::RustError(format!("{RING_KEY} is empty")))?;
    let s: [u8; 32] = crate::unhex(text.trim())
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::RustError(format!("{RING_KEY} is not a 32-byte seed in hex")))?;
    SEED.with(|c| *c.borrow_mut() = Some(s));
    Ok(s)
}

/// The URL a ring call goes to. A test install's local bed names a ring host `127.0.0.1:<port>`, served over plain
/// HTTP by local workerd; every other host is HTTPS.
pub fn origin(host: &str) -> String {
    #[cfg(feature = "test-faults")]
    if host.starts_with("127.0.0.1:") {
        return format!("http://{host}");
    }
    format!("https://{host}")
}

/// Every ring key a script that takes signed calls accepts now (`decisions/DECISIONS.md`, "`ring-key-switch`"): the
/// `Release` view's latest `Keys.ring`, or, while the view holds no `Keys` (a cold isolate, a script with no anchor, or
/// an install whose `Release` group has not elected, whose first election runs over these calls), the `Https` sites'
/// keys in its own `GRAFTYARD_SITES`, which the key-before-switch rule keeps inside `Keys.ring`. It never waits on the
/// view: it starts a refresh beside the call and reads what the isolate holds.
pub fn listed(env: &Env, sites: &SiteTable, anchor: Option<&Anchor>, ctx: Option<&Context>) -> Vec<KeyId> {
    if let Some(anchor) = anchor {
        crate::view::refresh_beside(env, sites, anchor, ctx, true);
        let held = crate::view::with(|r| r.fold.keys.as_ref().map(|k| k.ring.iter().map(|(_, k)| *k).collect()));
        if let Some(keys) = held {
            return keys;
        }
    }
    sites
        .0
        .iter()
        .filter_map(|s| match &s.link {
            SiteLink::Https { key, .. } => Some(KeyId(*key)),
            SiteLink::Binding { .. } => None,
        })
        .collect()
}

async fn ring_call(env: &Env, host: &str, target: &Target, mut req: Request) -> Result<Response> {
    let url = req.url()?;
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let route = Target { path, ..target.clone() }.route();
    let method = req.method();
    let body = match method {
        Method::Get | Method::Head => Vec::new(),
        _ => req.bytes().await?,
    };
    let signed = ring::sign(&seed(env).await?, host, Timestamp(crate::now_ms()), method.as_ref(), &route, &body);
    let headers = Headers::new();
    // The body is sent as bytes, so its length is the runtime's to set.
    for (k, v) in req.headers().entries().filter(|(k, _)| k != "content-length" && k != "host") {
        headers.set(&k, &v)?;
    }
    headers.set(ring::KEY_HEADER, &signed.key.hex())?;
    headers.set(ring::AT_HEADER, &signed.at.0.to_string())?;
    headers.set(ring::SIG_HEADER, &signed.sig)?;
    let mut init = RequestInit::new();
    init.with_method(method).with_headers(headers);
    if !body.is_empty() {
        init.with_body(Some(js_sys::Uint8Array::from(body.as_slice()).into()));
    }
    Fetch::Request(Request::new_with_init(&format!("{}{route}", origin(host)), &init)?).send().await
}
