//! The Workers host of the controller's per-org concurrency caps (`graftyard_git::orgslots`; `design/AGENT-LAYER.md`,
//! "Failure modes", controller noisy-tenant; `build/BUILD-PLAN.md`, AM3-WP6): one `OrgSlots` Durable Object per org,
//! named by the base owner's login in lower case, binding `ORGSLOTS`. It keeps the org's ledger in storage under
//! `slots` and answers the org's `TaskBox`es only (`taskbox.rs`, `org_slot`), never the Internet:
//!
//! - `POST /ask` `{"task", "cap"}`: `{"slot": "Granted"}`, or `{"slot": {"Wait": {"ahead": n}}}` with the task in line.
//! - `POST /renew` `{"task"}`: the running task's lease, renewed, or taken back if the ledger lost it.
//! - `POST /release` `{"task"}`: the task's lease or place in line, given up.
//! - `GET /status`: the ledger.
//!
//! Each request reads, changes, and writes the ledger with no other I/O in between, so no two asks interleave. Leases
//! and waiters expire `LEASE_TTL` after their last ask or renewal, at the next ask. No request path calls the
//! Cloudflare API, and nothing here is logged but the counts.
//!
//! M7-WP3's tenant keys (`decisions/DECISIONS.md`, "`tenant-app-keys`"), used only under the controller's
//! `TENANT_KEYS=on`: the org's own RSA-2048 key per App (`AGENT`, `WORKSPACE`), drawn here from Web Crypto's
//! `getRandomValues` and kept as PKCS#8 DER in this object's storage under `tenant:<app>`, so no private half leaves
//! the object and none takes a Secrets Store slot. The org's `<org>-agents` workspace org signs with the org's key
//! (`taskbox::tenant_of`), so one object holds a tenant's keys.
//!
//! - `POST /tenant/keys`: each App's public half as DER `SubjectPublicKeyInfo` in hex, drawing a key the first time,
//!   for `graftyard agents tenant` to write the operator's `SetTenantAppKey` requests. A drawn key is never replaced.
//! - `POST /tenant/jwt` `{"app", "id"}`: an App JWT of App `id` signed with the org's key for `app`, 404 before
//!   `/tenant/keys` drew it. Lost storage loses the keys: `/tenant/keys` draws new ones, and the operator commits
//!   them again (OPEN-QUESTIONS F245).
//! - `POST /tenant/wipe` (test-faults only): the object's whole storage deleted, as a lost object's would be, so a row
//!   times F245's recovery.

use graftyard_git::orgslots::{OrgSlots as Ledger, Slot};
use graftyard_identity::AppId;
use graftyard_identity::appauth::sign_app_jwt;
use graftyard_types::{DbId, Timestamp};
use rsa::pkcs8::{DecodePrivateKey as _, EncodePrivateKey as _, EncodePublicKey as _};
use serde_json::{Value, json};
use worker::*;

/// The Apps a tenant has a key for.
const TENANT_APPS: [&str; 2] = ["AGENT", "WORKSPACE"];

/// Web Crypto's `getRandomValues`, the CSPRNG a Worker has.
struct WebRng;

impl rsa::rand_core::RngCore for WebRng {
    fn next_u32(&mut self) -> u32 {
        let mut b = [0u8; 4];
        self.fill_bytes(&mut b);
        u32::from_le_bytes(b)
    }
    fn next_u64(&mut self) -> u64 {
        let mut b = [0u8; 8];
        self.fill_bytes(&mut b);
        u64::from_le_bytes(b)
    }
    fn fill_bytes(&mut self, d: &mut [u8]) {
        let crypto: web_sys::Crypto = js_sys::Reflect::get(&js_sys::global(), &"crypto".into()).expect("crypto").into();
        // `getRandomValues` takes at most 65,536 bytes a call.
        for c in d.chunks_mut(65_536) {
            crypto.get_random_values_with_u8_array(c).expect("getRandomValues");
        }
    }
    fn try_fill_bytes(&mut self, d: &mut [u8]) -> std::result::Result<(), rsa::rand_core::Error> {
        self.fill_bytes(d);
        Ok(())
    }
}

impl rsa::rand_core::CryptoRng for WebRng {}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[durable_object]
pub struct OrgSlots {
    state: State,
}

fn reply(status: u16, body: Value) -> Result<Response> {
    Ok(Response::from_json(&body)?.with_status(status))
}

fn now_ms() -> u64 {
    Date::now().as_millis()
}

impl DurableObject for OrgSlots {
    fn new(state: State, _env: Env) -> Self {
        OrgSlots { state }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let storage = self.state.storage();
        if req.method() == Method::Post && req.path().starts_with("/tenant/") {
            return self.tenant(&mut req).await;
        }
        let mut l: Ledger = storage.get("slots").await?.unwrap_or_default();
        if req.method() == Method::Get && req.path() == "/status" {
            return reply(200, json!({ "slots": l }));
        }
        if req.method() != Method::Post {
            return reply(405, json!({ "message": "Method Not Allowed" }));
        }
        let body: Value = req.json().await.unwrap_or(Value::Null);
        let Some(task) = body["task"].as_str() else { return reply(422, json!({ "message": "no task" })) };
        let now = now_ms();
        let answer = match req.path().as_str() {
            "/ask" => {
                let cap = body["cap"].as_u64().and_then(|c| u32::try_from(c).ok());
                let slot = l.ask(task, cap, now);
                if let Slot::Wait { ahead } = slot {
                    console_log!("graft-controller: org slots: {} held of {cap:?}, {ahead} ahead", l.held.len());
                }
                json!({ "slot": slot })
            }
            "/renew" => {
                l.renew(task, now);
                json!({ "slot": Slot::Granted })
            }
            "/release" => {
                l.release(task);
                json!({ "released": true })
            }
            _ => return reply(404, json!({ "message": "Not Found" })),
        };
        storage.put("slots", &l).await?;
        reply(200, answer)
    }
}

impl OrgSlots {
    /// The org's key for `app`, read from storage.
    async fn tenant_key(&self, app: &str) -> Result<Option<rsa::RsaPrivateKey>> {
        let der: Option<Vec<u8>> = self.state.storage().get(&format!("tenant:{app}")).await?;
        der.map(|d| rsa::RsaPrivateKey::from_pkcs8_der(&d).map_err(|e| Error::RustError(e.to_string()))).transpose()
    }

    async fn tenant(&self, req: &mut Request) -> Result<Response> {
        let body: Value = req.json().await.unwrap_or(Value::Null);
        match req.path().as_str() {
            "/tenant/keys" => {
                let mut out = serde_json::Map::new();
                for app in TENANT_APPS {
                    let k = match self.tenant_key(app).await? {
                        Some(k) => k,
                        None => {
                            let k = rsa::RsaPrivateKey::new(&mut WebRng, 2048)
                                .map_err(|e| Error::RustError(e.to_string()))?;
                            let der = k.to_pkcs8_der().map_err(|e| Error::RustError(e.to_string()))?;
                            self.state.storage().put(&format!("tenant:{app}"), der.as_bytes().to_vec()).await?;
                            console_log!("graft-controller: org slots: drew the tenant's {app} key");
                            k
                        }
                    };
                    let public = k.to_public_key().to_public_key_der().map_err(|e| Error::RustError(e.to_string()))?;
                    out.insert(app.to_lowercase(), json!(hex(public.as_bytes())));
                }
                reply(200, Value::Object(out))
            }
            "/tenant/jwt" => {
                let (Some(app), Some(id)) = (body["app"].as_str(), body["id"].as_i64()) else {
                    return reply(422, json!({ "message": "app and id" }));
                };
                let Some(k) = self.tenant_key(app).await? else {
                    return reply(404, json!({ "message": "no tenant key; run graftyard agents tenant" }));
                };
                reply(200, json!({ "jwt": sign_app_jwt(&k, AppId(DbId(id)), Timestamp(now_ms())) }))
            }
            // F245's row, test installs only: the object's storage lost, as an instance fault would lose it.
            #[cfg(feature = "test-faults")]
            "/tenant/wipe" => {
                self.state.storage().delete_all().await?;
                console_log!("graft-controller: org slots: storage wiped (test-faults)");
                reply(200, json!({ "wiped": true }))
            }
            _ => reply(404, json!({ "message": "Not Found" })),
        }
    }
}
