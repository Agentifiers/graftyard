//! The GitHub App manifest flow (`design/AGENT-LAYER.md`, journey A2 step 1 and "GHES compatibility"; GHES 3.22's
//! "Registering a GitHub App from a manifest"; `build/BUILD-PLAN.md`, AM3-WP6).
//!
//! - **Create.** The signed-in user confirms the manifest. The slug's `ClaimSlug` is the commit point and assigns the
//!   App's id; then `AuthzOp::PutManifestApp` on the owner's `Authz` chain writes the App's record, with no key and
//!   no client secret, and the one-time code's row in the same entry. `RegisterApp` and `RegisterClient` follow, and
//!   the `Audit` finisher completes them if the edge stops (`crate::finish::app_registration`).
//! - **The code.** `new_code` puts the owner's id before 20 random bytes, so the unauthenticated conversion finds the
//!   owner's chain with no other read. The row holds only the code's hash, the App, its expiry an hour on
//!   (`MANIFEST_CODE_TTL`), and the manifest's `url` and `description`, which `AppRecord` has no field for. Nothing
//!   secret is stored before the conversion.
//! - **Conversion.** `AuthzOp::ConvertManifest` spends the row and, in the same entry, adds the App's first key, its
//!   client secret's hash, and its wrapped webhook secret. The edge draws all three just before: GitHub draws them at
//!   creation, but the vendor sees them only in the conversion's reply, so drawing them then is observably the same
//!   and no private key or plaintext secret is ever held on a chain. A spent, expired, or unknown code is refused
//!   `AuthzErr::NoRecord`, the edge's 404.

use std::time::Duration;

use graftyard_types::{AccountId, ChainId, CredentialShard, DbId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use smallvec::SmallVec;

use crate::apps::{Access, AppId, AppRecord, ClientId, EventKind, PermissionSet, RsaPublic, Slug, Url};
use crate::authz::{AccountKind, AuthzCmd, AuthzOp, AuthzRead};
use crate::credential::UserId;
use crate::finish::Step;
use crate::names::{NameKey, NamesCmd, NamesOp, name_shard};

/// "You must complete all three steps in the GitHub App Manifest flow within one hour" [doc: GHES 3.22].
pub const MANIFEST_CODE_TTL: Duration = Duration::from_secs(3600);

/// One unspent code's row on the owner's `Authz` chain, keyed by `code_hash`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestCode {
    pub app: AppId,
    pub expires: Timestamp,
    /// The manifest's `url`, the reply's `external_url`.
    pub url: Url,
    pub description: Option<Box<str>>,
}

/// The owner's unspent codes: a trailing part of `TwoFactorRows`, so a fold that never held one keeps its bytes. Then
/// M7-WP6's `legacy_id` rows (format 0x12.20) as a trailing part of their own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManifestRows {
    pub codes: std::collections::BTreeMap<[u8; 32], ManifestCode>,
    pub more: crate::legacy::LegacyRows,
}

crate::compat::tail_serde!(ManifestRows {
    codes: std::collections::BTreeMap<[u8; 32], ManifestCode>,
} more: crate::legacy::LegacyRows);

/// A code's row key: SHA-256 of its text under its own tag, never the code.
pub fn code_hash(code: &str) -> [u8; 32] {
    Sha256::new().chain_update(b"graftyard/manifest/").chain_update(code.as_bytes()).finalize().into()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A code for `owner`: its id as 16 hex digits, then 20 random bytes as 40 [inference: GitHub's codes are 40 hex
/// digits, and every client treats one as an opaque path segment].
pub fn new_code(owner: AccountId, random: [u8; 20]) -> String {
    format!("{:016x}{}", owner.0.0, hex(&random))
}

/// The owner a code names, or `None` for text `new_code` never makes.
pub fn code_owner(code: &str) -> Option<AccountId> {
    let ok = code.len() == 56 && code.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
    let id = i64::from_str_radix(code.get(..16)?, 16).ok().filter(|_| ok)?;
    (id > 0).then_some(AccountId(DbId(id)))
}

/// What a manifest registers. `parse` takes GitHub's field names (`url`, `default_permissions`, `default_events`)
/// and the web form's (`homepage_url`, `permissions`, `events`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: Box<str>,
    pub slug: Slug,
    pub url: Url,
    pub description: Option<Box<str>>,
    /// `hook_attributes.url` while `active` (the default); an inactive hook delivers nothing, so none is kept.
    pub webhook: Option<Url>,
    pub callbacks: SmallVec<[Url; 2]>,
    pub permissions: PermissionSet,
    pub events: SmallVec<[EventKind; 8]>,
    pub public: bool,
}

/// GitHub's App name limit [unverified for GHES 3.22], which `Slug` shares.
pub const NAME_MAX: usize = 34;
/// "You can provide up to 10 callback URLs" [doc: GHES 3.22].
pub const CALLBACKS_MAX: usize = 10;

/// The slug GitHub makes of a name: lower case, each run of other characters one hyphen, none at the ends.
pub fn slug_of(name: &str) -> Option<Slug> {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    Slug::parse(s.trim_end_matches('-')).ok()
}

fn web_url(v: &Value) -> Option<Url> {
    let s = v.as_str()?.trim();
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"))?;
    let ok = !rest.is_empty() && !rest.starts_with('/') && !s.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then(|| Url(s.into()))
}

/// The manifest, or the field a 422 names.
pub fn parse(m: &Value) -> Result<Manifest, &'static str> {
    let field = |a: &str, b: &str| m.get(a).filter(|v| !v.is_null()).or_else(|| m.get(b).filter(|v| !v.is_null()));
    let name = m["name"].as_str().map(str::trim).filter(|n| !n.is_empty() && n.len() <= NAME_MAX).ok_or("name")?;
    let slug = slug_of(name).ok_or("name")?;
    let url = field("url", "homepage_url").and_then(web_url).ok_or("url")?;
    let description = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).map(Box::from);
    let hook = &m["hook_attributes"];
    // The flow draws the webhook secret itself, as GitHub does; a form that set one would never see it used.
    if hook["secret"].as_str().is_some_and(|s| !s.is_empty()) {
        return Err("hook_attributes.secret");
    }
    let webhook = match (&hook["url"], hook["active"].as_bool().unwrap_or(true)) {
        (Value::Null, _) => None,
        (Value::String(s), _) if s.trim().is_empty() => None,
        (u, active) => {
            let u = web_url(u).ok_or("hook_attributes.url")?;
            active.then_some(u)
        }
    };
    let mut callbacks = SmallVec::new();
    for u in m["callback_urls"].as_array().into_iter().flatten() {
        callbacks.push(web_url(u).ok_or("callback_urls")?);
    }
    if callbacks.len() > CALLBACKS_MAX {
        return Err("callback_urls");
    }
    // Every App reads metadata [doc: GHES 3.22, "Choosing permissions for a GitHub App"].
    let mut permissions = PermissionSet::default();
    permissions.0.insert("metadata".into(), Access::Read);
    for (k, v) in field("default_permissions", "permissions").and_then(Value::as_object).into_iter().flatten() {
        let a = match v.as_str() {
            Some("read") => Access::Read,
            Some("write") => Access::Write,
            Some("admin") => Access::Admin,
            _ => return Err("default_permissions"),
        };
        permissions.0.insert(k.as_str().into(), a);
    }
    let mut events: SmallVec<[EventKind; 8]> = SmallVec::new();
    for e in field("default_events", "events").and_then(Value::as_array).into_iter().flatten() {
        let e = e.as_str().filter(|e| !e.is_empty()).ok_or("default_events")?;
        if !events.iter().any(|k| &*k.0 == e) {
            events.push(EventKind(e.into()));
        }
    }
    let public = m["public"].as_bool().unwrap_or(false);
    Ok(Manifest { name: name.into(), slug, url, description, webhook, callbacks, permissions, events, public })
}

/// The App's owner for a create by `me`: `me` on `/settings/apps/new`, or on the org route the org, read fresh, when
/// `me` administers it. `None` is the edge's 404, as GHES answers a non-admin's org settings page. Each leader checks
/// the admin again (`NamesOp::ClaimSlug`, `AuthzOp::PutManifestApp`).
pub fn owner(me: UserId, org: Option<&dyn AuthzRead>) -> Option<AccountId> {
    match org {
        None => Some(me.0),
        Some(a) if a.opened() == Some(AccountKind::Org) && a.is_admin(me) => a.owner(),
        Some(_) => None,
    }
}

/// The App's record as the create writes it: no key, no client secret, and no webhook secret until the conversion.
pub fn record(m: &Manifest, id: AppId) -> AppRecord {
    AppRecord {
        id,
        slug: m.slug.clone(),
        name: m.name.clone(),
        client: ClientId::for_app(id),
        keys: SmallVec::new(),
        permissions: m.permissions.clone(),
        events: m.events.clone(),
        webhook: m.webhook.clone(),
        webhook_secret: None,
        client_secrets: SmallVec::new(),
        callbacks: m.callbacks.clone(),
        public: m.public,
    }
}

/// Every command after the slug's claim answered `id`, in order: the record and the code under the caller's
/// credential `cred`, whose leader checks that the caller administers `owner`, then the two routes, which follow a
/// committed record and are sent with no account, as the finisher sends them.
pub fn registration(m: &Manifest, owner: AccountId, cred: CredentialShard, id: AppId, code: [u8; 32]) -> Vec<Step> {
    let put = AuthzOp::PutManifestApp {
        record: Box::new(record(m, id)),
        code,
        url: m.url.clone(),
        description: m.description.clone(),
    };
    let names = |key: NameKey, op: NamesOp| {
        Step::Names(ChainId::Names(name_shard(&key)), NamesCmd { cred: CredentialShard::NONE, op })
    };
    let client = ClientId::for_app(id);
    vec![
        Step::Authz(ChainId::Authz(owner), Box::new(AuthzCmd { cred, op: put })),
        names(NameKey::App(id), NamesOp::RegisterApp { app: id, owner }),
        names(NameKey::Client(client), NamesOp::RegisterClient { client, owner, app: Some(id) }),
    ]
}

/// A private key from WebCrypto's PKCS#8 export as GitHub hands one out, PKCS#1 PEM (`-----BEGIN RSA PRIVATE
/// KEY-----`), and its public half as the record stores it, DER `SubjectPublicKeyInfo`.
pub fn key_pair(pkcs8_der: &[u8]) -> Result<(String, RsaPublic), String> {
    use base64::Engine as _;
    use rsa::pkcs1::EncodeRsaPrivateKey as _;
    use rsa::pkcs8::{DecodePrivateKey as _, EncodePublicKey as _};
    let key = rsa::RsaPrivateKey::from_pkcs8_der(pkcs8_der).map_err(|e| format!("not a PKCS#8 RSA key: {e}"))?;
    let pkcs1 = key.to_pkcs1_der().map_err(|e| format!("PKCS#1: {e}"))?;
    let b = base64::engine::general_purpose::STANDARD.encode(pkcs1.as_bytes());
    let lines: Vec<&str> = b.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).expect("base64")).collect();
    let pem = format!("-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n", lines.join("\n"));
    let public = key.to_public_key().to_public_key_der().map_err(|e| format!("SPKI: {e}"))?;
    Ok((pem, RsaPublic(public.as_bytes().into())))
}
