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

use graftyard_git::orgslots::{OrgSlots as Ledger, Slot};
use serde_json::{Value, json};
use worker::*;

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
