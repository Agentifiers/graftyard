//! The GitHub App manifest flow on the edge (`graftyard_identity::manifest`; `design/AGENT-LAYER.md`, journey A2 step
//! 1; `build/BUILD-PLAN.md`, AM3-WP6). Every route is served only once `FormatsEnable` enabled 0x12.21; before that
//! each answers what it did before (the web shell or 404, and `/api/v3`'s 404).
//!
//! - `POST /settings/apps/new` and `POST /organizations/{org}/settings/apps/new`, the vendor page's form post (field
//!   `manifest`, `state` in the query or the form): a page served from the edge that names the App and its owner, with
//!   a "Create GitHub App" form back to the same path. The session cookie is `SameSite=Strict`, so the vendor's
//!   cross-site post arrives without it; the edge then answers a page that posts the same fields again from this
//!   origin (`again`), which carries it. Signed out, the page links to sign-in.
//! - That form's post (`confirm=1`), only with this host's `Origin`, so no other site can create an App with the
//!   user's cookie: the App is created and the answer is 302 to `redirect_url?code=&state=`.
//! - `POST /_t/ui/settings/apps`, the web app's create for the signed-in user: 201 `{slug, code}`.
//! - `POST /api/v3/app-manifests/{code}/conversions`, no auth: 201 with GHES's `integration` and `client_id`,
//!   `client_secret`, `webhook_secret`, and `pem`, once per code within the hour; 404 otherwise.

use std::collections::BTreeMap;

use graftyard_identity::finish::Step;
use graftyard_identity::manifest::{self, Manifest};
use graftyard_identity::{
    AUTHZ_FORMAT_V21, Access, Actor, AppId, AppRecord, AuthzOp, AuthzRead as _, NameKey, NamesOp, Principal, UserId,
};
use graftyard_types::{AccountId, ChainId, CredentialShard, RequestId, Ulid};
use graftyard_wire::{FieldError, Reply};
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;
use crate::ident::{commit_owner, commit_system_as, refused};

const DOC_CONVERT: &str = "rest/apps/apps#create-a-github-app-from-a-manifest";
const DOC_FLOW: &str = "apps/sharing-github-apps/registering-a-github-app-from-a-manifest";
const TITLE: &str = "Register new GitHub App";

/// Whether the flow is served: 0x12.21 is enabled.
pub fn on(c: &Ctx<'_>) -> bool {
    c.cfg.enabled.contains(&AUTHZ_FORMAT_V21)
}

/// The org a confirm path names: `Some(None)` for `/settings/apps/new`, `Some(Some(org))` for the org route.
pub fn page_route(path: &str) -> Option<Option<&str>> {
    if path == "/settings/apps/new" {
        return Some(None);
    }
    let org = path.strip_prefix("/organizations/")?.strip_suffix("/settings/apps/new")?;
    (!org.is_empty() && !org.contains('/')).then_some(Some(org))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn hidden(name: &str, value: &str) -> String {
    format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", esc(name), esc(value))
}

/// A page of the flow, framing denied. `submit` adds the one script any page runs, which posts its form at once.
fn page(c: &Ctx<'_>, status: u16, body: &str, submit: bool) -> Result<Response> {
    let nonce = graftyard_lookup::hex(&crate::rand10());
    let script =
        if submit { format!("<script nonce=\"{nonce}\">document.forms[0].submit()</script>") } else { String::new() };
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{TITLE}</title></head>\
         <body style=\"font-family:system-ui;max-width:40rem;margin:3rem auto\"><h1>{TITLE}</h1>{body}{script}</body>\
         </html>"
    );
    let csp = format!(
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; form-action *; \
         frame-ancestors 'none'"
    );
    let h = crate::headers(c.rid)?;
    h.set("content-type", "text/html; charset=utf-8")?;
    h.set("cache-control", "private, no-store")?;
    h.set("x-frame-options", "deny")?;
    h.set("content-security-policy", &csp)?;
    Ok(Response::ok(html)?.with_status(status).with_headers(h))
}

fn say(c: &Ctx<'_>, status: u16, text: &str) -> Result<Response> {
    page(c, status, &format!("<p>{}</p>", esc(text)), false)
}

/// The form's fields, then the query's for any the form lacks (`state` may be either).
fn fields(body: &str, url: &url::Url) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> =
        url::form_urlencoded::parse(body.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    for (k, v) in url.query_pairs() {
        out.entry(k.into_owned()).or_insert_with(|| v.into_owned());
    }
    out
}

/// The manifest's `redirect_url` with `code` and `state` added; `None` when it has none or it is not http(s).
fn redirect(m: &Value, code: &str, state: Option<&str>) -> Option<String> {
    let mut u = url::Url::parse(m["redirect_url"].as_str()?).ok()?;
    if !matches!(u.scheme(), "https" | "http") {
        return None;
    }
    u.query_pairs_mut().append_pair("code", code);
    if let Some(s) = state {
        u.query_pairs_mut().append_pair("state", s);
    }
    Some(u.into())
}

/// `POST /settings/apps/new` and the org route. `org` is the route's org login.
pub async fn page_post(c: &Ctx<'_>, req: &mut Request, org: Option<&str>) -> Result<Response> {
    let path = req.path();
    let origin = req.headers().get("origin")?;
    let url = req.url()?;
    let f = fields(&req.text().await?, &url);
    let (raw, state) = (f.get("manifest").cloned().unwrap_or_default(), f.get("state").cloned());
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let m = match manifest::parse(&parsed) {
        Ok(m) => m,
        Err(field) => return say(c, 422, &format!("The manifest is not valid: {field}.")),
    };
    let keep =
        format!("{}{}", hidden("manifest", &raw), state.as_deref().map(|s| hidden("state", s)).unwrap_or_default());
    let (me, cred) = match crate::ui::cookie_session(c, req).await? {
        Some(p @ Principal { actor: Actor::User(u), .. }) => (u, p.credential_shard()),
        // The vendor's cross-site post carries no `SameSite=Strict` cookie: post it again from this origin.
        _ if !f.contains_key("again") => {
            let form = format!(
                "<form method=\"post\" action=\"{}\">{keep}{}<button>Continue</button></form>",
                esc(&path),
                hidden("again", "1")
            );
            return page(c, 200, &form, true);
        }
        _ => {
            let to: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
            let body = format!(
                "<p>Sign in to register <strong>{}</strong>.</p><p><a href=\"/login?return_to={}\">Sign in</a></p>",
                esc(&m.name),
                esc(&to)
            );
            return page(c, 401, &body, false);
        }
    };
    let owner = match owner_of(c, me, org).await {
        Ok(Some(o)) => o,
        Ok(None) => return say(c, 404, "Not Found"),
        Err(e) => return say(c, 503, &e),
    };
    let ours = origin.as_deref().and_then(|o| o.strip_prefix("https://")) == Some(c.cfg.host.as_str());
    if f.get("confirm").map(String::as_str) != Some("1") || !ours {
        let login = crate::ident::login(c, owner).await.unwrap_or_default();
        let back = parsed["redirect_url"].as_str().and_then(|u| Some(url::Url::parse(u).ok()?.host_str()?.to_owned()));
        let body = format!(
            "<p>Register <strong>{}</strong> for <strong>{}</strong>.</p>{}<form method=\"post\" action=\"{}\">{keep}\
             {}<button>Create GitHub App</button></form>",
            esc(&m.name),
            esc(&login),
            back.map(|h| format!("<p>You will return to {}.</p>", esc(&h))).unwrap_or_default(),
            esc(&path),
            hidden("confirm", "1"),
        );
        return page(c, 200, &body, false);
    }
    let code = match create(c, &m, owner, cred).await {
        Ok((_, code)) => code,
        Err(r) => return say(c, r.status, r.value()["message"].as_str().unwrap_or("The App was not created.")),
    };
    let Some(to) = redirect(&parsed, &code, state.as_deref()) else {
        return say(c, 201, &format!("Registered {}. Its one-time code is {code}.", m.name));
    };
    let h = crate::headers(c.rid)?;
    h.set("location", &to)?;
    h.set("cache-control", "private, no-store")?;
    Ok(Response::empty()?.with_status(302).with_headers(h))
}

/// The owner: the user, or the org it administers, read fresh.
async fn owner_of(c: &Ctx<'_>, me: UserId, org: Option<&str>) -> std::result::Result<Option<AccountId>, String> {
    let Some(org) = org else { return Ok(manifest::owner(me, None)) };
    let Some(a) = crate::account_of(c, org).await? else { return Ok(None) };
    let fold = crate::ident::authz_of(c, a).await?;
    Ok(fold.as_ref().and_then(|f| manifest::owner(me, Some(f))))
}

/// `POST /_t/ui/settings/apps`: the web app's create, for the signed-in user's own account.
pub async fn ui_create(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let doc = "graftyard/web";
    if !on(c) {
        return Ok(Reply::not_found());
    }
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", doc));
    };
    let Actor::User(me) = who.actor else { return Ok(Reply::error(403, "Only a user registers an App", doc)) };
    let body: Value = req.json().await.unwrap_or(Value::Null);
    let m = match manifest::parse(&body) {
        Ok(m) => m,
        Err(field) => return Ok(invalid(field, doc)),
    };
    Ok(match create(c, &m, me.0, who.credential_shard()).await {
        Ok((slug, code)) => Reply::json(201, json!({ "slug": slug, "code": code })),
        Err(r) => r,
    })
}

fn invalid(field: &'static str, doc: &str) -> Reply {
    let e = FieldError { resource: "Integration", field, code: "invalid" };
    Reply::json(422, graftyard_wire::validation_error("Validation Failed", doc, &[e]))
}

fn rand20() -> [u8; 20] {
    let mut b = [0u8; 20];
    b[..10].copy_from_slice(&crate::rand10());
    b[10..].copy_from_slice(&crate::rand10());
    b
}

/// A request id per command: two of a create's commands may land on one `Names` shard.
fn rid() -> RequestId {
    RequestId(Ulid::new(crate::now(), crate::rand10()))
}

/// The create: the slug's claim, the commit point, under the caller's credential; then `registration`'s record and
/// code and the two routes, which the `Audit` finisher completes if this request stops. Answers the slug and code.
async fn create(
    c: &Ctx<'_>,
    m: &Manifest,
    owner: AccountId,
    cred: CredentialShard,
) -> std::result::Result<(String, String), Reply> {
    let slug_chain = ChainId::Names(graftyard_identity::name_shard(&NameKey::AppSlug(m.slug.clone())));
    let claim = json!({ "cred": cred, "op": NamesOp::ClaimSlug { slug: m.slug.clone(), owner } });
    let done = commit_system_as(c, slug_chain, rid(), claim).await?;
    let forbidden = || Reply::error(403, "You cannot register Apps for this account", DOC_FLOW);
    let id: AppId = match refused(&done).as_deref() {
        None => serde_json::from_value(done.pointer("/ok/out/App").cloned().unwrap_or(Value::Null))
            .map_err(|_| crate::api::unavailable(&format!("ClaimSlug answered {done}")))?,
        Some("Taken") => {
            let e = FieldError { resource: "Integration", field: "name", code: "already_exists" };
            return Err(Reply::json(422, graftyard_wire::validation_error("Name is already in use", DOC_FLOW, &[e])));
        }
        Some("Forbidden") => return Err(forbidden()),
        Some("Unauthorized") => return Err(Reply::error(401, "Bad credentials", DOC_FLOW)),
        Some(e) => return Err(crate::api::unavailable(&format!("the App's name did not commit: {e}"))),
    };
    let code = manifest::new_code(owner, rand20());
    for step in manifest::registration(m, owner, cred, id, manifest::code_hash(&code)) {
        let done = match step {
            Step::Authz(chain, cmd) => commit_owner(c, chain, owner, json!(cmd)).await?,
            Step::Names(chain, cmd) => commit_system_as(c, chain, rid(), json!(cmd)).await?,
            _ => unreachable!("a registration is Authz and Names steps"),
        };
        match refused(&done).as_deref() {
            None => {}
            Some("Forbidden") => return Err(forbidden()),
            Some(e) => return Err(crate::api::unavailable(&format!("the App's registration did not commit: {e}"))),
        }
    }
    Ok((m.slug.as_str().to_owned(), code))
}

/// `POST /api/v3/app-manifests/{code}/conversions`.
pub async fn convert(c: &Ctx<'_>, code: &str) -> Result<Reply> {
    let not_found = || Reply::error(404, "Not Found", DOC_CONVERT);
    if !on(c) {
        return Ok(Reply::not_found());
    }
    let Some(owner) = manifest::code_owner(code) else { return Ok(not_found()) };
    let hash = manifest::code_hash(code);
    // A read first, so a spent or lapsed code draws no key; the leader decides again.
    let fold = match crate::ident::authz_of(c, owner).await {
        Ok(Some(f)) => f,
        Ok(None) => return Ok(not_found()),
        Err(e) => return Ok(crate::api::unavailable(&e)),
    };
    let row = fold.actions().more.more.more.more.more.codes.get(&hash).filter(|r| r.expires > crate::now());
    let Some((row, rec)) = row.and_then(|r| Some((r.clone(), fold.app(r.app)?.clone()))) else {
        return Ok(not_found());
    };
    let (pem, public) = match keypair().await.and_then(|der| manifest::key_pair(&der)) {
        Ok(x) => x,
        Err(e) => return Ok(crate::api::unavailable(&format!("no App key: {e}"))),
    };
    let secret = graftyard_lookup::hex(&rand20());
    let hook = graftyard_lookup::hex(&rand20());
    let wrapped = match crate::hooks::wrap(c, &hook).await {
        Ok(w) => graftyard_api::webhooks::app_secret_bytes(&w),
        Err(r) => return Ok(r),
    };
    let client_secret = graftyard_identity::appauth::secret_hash(&secret);
    let op = AuthzOp::ConvertManifest { code: hash, public, client_secret, webhook_secret: wrapped };
    let cmd = json!({ "cred": CredentialShard::NONE, "op": op });
    let done = match commit_owner(c, ChainId::Authz(owner), owner, cmd).await {
        Ok(d) => d,
        Err(x) => return Ok(x),
    };
    match refused(&done).as_deref() {
        None => {}
        Some("NoRecord") => return Ok(not_found()),
        Some(e) => return Ok(crate::api::unavailable(&format!("the conversion did not commit: {e}"))),
    }
    let login = crate::ident::login(c, owner).await.unwrap_or_default();
    let org = fold.opened == Some(graftyard_identity::AccountKind::Org);
    let mut v = integration(c, &rec, &row, crate::ident::user_json(c, owner, &login, org));
    v["client_secret"] = json!(secret);
    v["webhook_secret"] = json!(hook);
    v["pem"] = json!(pem);
    Ok(Reply::json(201, v))
}

/// GHES's `integration` for a just-converted App, with its `client_id` [inference: `created_at` and `updated_at` are
/// the conversion's time, which is its key's].
fn integration(c: &Ctx<'_>, rec: &AppRecord, row: &manifest::ManifestCode, owner: Value) -> Value {
    let at = graftyard_wire::iso(crate::now());
    let level = |a: &Access| match a {
        Access::Read => "read",
        Access::Write => "write",
        Access::Admin => "admin",
    };
    let permissions: serde_json::Map<String, Value> =
        rec.permissions.0.iter().map(|(k, a)| (k.to_string(), json!(level(a)))).collect();
    json!({
        "id": rec.id.0.0,
        "slug": rec.slug.as_str(),
        "node_id": graftyard_wire::ids::legacy("Integration", rec.id.0.0),
        "client_id": rec.client.as_str(),
        "owner": owner,
        "name": &*rec.name,
        "description": row.description.as_deref(),
        "external_url": &*row.url.0,
        "html_url": format!("https://{}/apps/{}", c.cfg.host, rec.slug.as_str()),
        "created_at": at,
        "updated_at": at,
        "permissions": permissions,
        "events": rec.events.iter().map(|e| &*e.0).collect::<Vec<_>>(),
        "installations_count": 0,
    })
}

/// A fresh RSA-2048 key from WebCrypto as PKCS#8 DER: the edge has no randomness for the `rsa` crate's keygen.
async fn keypair() -> std::result::Result<Vec<u8>, String> {
    use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
    use worker::wasm_bindgen::{JsCast as _, JsValue};
    async fn call(obj: &JsValue, method: &str, args: &[JsValue]) -> std::result::Result<JsValue, String> {
        let f: Function = Reflect::get(obj, &method.into())
            .and_then(|f| f.dyn_into())
            .map_err(|_| format!("{method} is not a function"))?;
        let out = Reflect::apply(&f, obj, &args.iter().collect::<Array>()).map_err(|e| format!("{method}: {e:?}"))?;
        worker::wasm_bindgen_futures::JsFuture::from(Promise::resolve(&out))
            .await
            .map_err(|e| format!("{method}: {e:?}"))
    }
    let crypto = Reflect::get(&js_sys::global(), &"crypto".into()).map_err(|_| "no crypto")?;
    let subtle = Reflect::get(&crypto, &"subtle".into()).map_err(|_| "no crypto.subtle")?;
    let alg = Object::new();
    for (k, v) in [
        ("name", JsValue::from("RSASSA-PKCS1-v1_5")),
        ("modulusLength", 2048.into()),
        ("publicExponent", Uint8Array::from(&[1u8, 0, 1][..]).into()),
        ("hash", "SHA-256".into()),
    ] {
        Reflect::set(&alg, &k.into(), &v).map_err(|_| "alg")?;
    }
    let usages: Array = ["sign", "verify"].iter().map(|s| JsValue::from_str(s)).collect();
    let pair = call(&subtle, "generateKey", &[alg.into(), true.into(), usages.into()]).await?;
    let private = Reflect::get(&pair, &"privateKey".into()).map_err(|_| "privateKey")?;
    let buf = call(&subtle, "exportKey", &["pkcs8".into(), private]).await?;
    Ok(Uint8Array::new(&buf).to_vec())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn only_the_two_confirm_paths_are_pages() {
        assert_eq!(super::page_route("/settings/apps/new"), Some(None));
        assert_eq!(super::page_route("/organizations/acme/settings/apps/new"), Some(Some("acme")));
        for p in ["/settings/apps", "/organizations//settings/apps/new", "/organizations/a/b/settings/apps/new", "/x"] {
            assert_eq!(super::page_route(p), None, "{p}");
        }
    }

    /// GitHub's example: the code and the state on `redirect_url`, and never a redirect off the web.
    #[test]
    fn the_redirect_carries_the_code_and_state_and_only_to_the_web() {
        let m = json!({ "redirect_url": "https://vendor.example/cb?x=1" });
        let to = super::redirect(&m, "c0de", Some("s t"));
        assert_eq!(to.as_deref(), Some("https://vendor.example/cb?x=1&code=c0de&state=s+t"));
        assert_eq!(super::redirect(&m, "c0de", None).as_deref(), Some("https://vendor.example/cb?x=1&code=c0de"));
        assert_eq!(super::redirect(&json!({ "redirect_url": "javascript:alert(1)" }), "c", None), None);
        assert_eq!(super::redirect(&json!({}), "c", None), None);
        assert_eq!(super::esc("<a href=\"x\">'&"), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;");
    }

    /// `state` comes from the form or the query, the form's first.
    #[test]
    fn state_is_read_from_the_form_or_the_query() {
        let u = url::Url::parse("https://h/settings/apps/new?state=q").unwrap();
        assert_eq!(super::fields("manifest=%7B%7D", &u)["state"], "q");
        assert_eq!(super::fields("state=f", &u)["state"], "f");
        assert_eq!(super::fields("manifest=%7B%7D", &u)["manifest"], "{}");
    }
}
