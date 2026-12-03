//! `RateCounter` hosted (`design/DESIGN.md`, Shape, Identity, `RateCounter` and `RATE_FLUSH`; `build/BUILD-PLAN.md`,
//! M7-WP3). The pure half, the counter's windows and each isolate's admission, is `graftyard_wire::rate`.
//!
//! - **The object.** One per `RateKey`, named `RateKey::name`. `graft-site-a` defines it, and the edge creates it with
//!   no location hint, so it starts near its first caller. Its SQLite holds one row per (resource, window, isolate)
//!   with that isolate's cumulative count, and the total is their sum.
//! - **`POST /flush`.** A `graftyard_wire::Flush`: each count rises to the larger of the stored and the sent value,
//!   and the answer is each window's total. A resent flush changes nothing. Windows older than the previous one are
//!   deleted on the way.
//! - **`POST /abort`.** BF-66's kill: the object resets (`ctx.abort()`), as a lost isolate does, keeping its storage.
//!   With `?wipe=1` it first deletes its rows, as a lost object would. Only an operator's binding or the test edge's
//!   bed route sends it; the edge forwards no path a client names here.
//!
//! No request path calls the Cloudflare API: every call is a Durable Object binding.

use std::cell::RefCell;

use graftyard_wire::rate::{Counter, Flush};
use serde::Deserialize;
use serde_json::json;
use worker::*;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS counts (resource TEXT NOT NULL, win INTEGER NOT NULL, \
                      isolate TEXT NOT NULL, own INTEGER NOT NULL, PRIMARY KEY (resource, win, isolate))";

#[durable_object(fetch)]
pub struct RateCounter {
    state: State,
    counter: RefCell<Option<Counter>>,
}

#[derive(Deserialize)]
struct Row {
    resource: String,
    win: i64,
    isolate: String,
    own: i64,
}

impl DurableObject for RateCounter {
    fn new(state: State, _env: Env) -> Self {
        state.storage().sql().exec(SCHEMA, None).expect("rate schema");
        RateCounter { state, counter: RefCell::default() }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let name = self.state.id().name().unwrap_or_default();
        let now_s = crate::now_ms() / 1_000;
        match req.path().as_str() {
            "/flush" => {
                let f: Flush = req.json().await?;
                self.load()?;
                let sql = self.state.storage().sql();
                let (totals, changed) = {
                    let mut c = self.counter.borrow_mut();
                    let c = c.as_mut().expect("loaded");
                    let kept: Vec<_> = c.windows.keys().cloned().collect();
                    let out = c.apply(&name, &f, now_s);
                    for (res, win) in kept.iter().filter(|k| !c.windows.contains_key(*k)) {
                        sql.exec(
                            "DELETE FROM counts WHERE resource = ? AND win = ?",
                            vec![res.clone().into(), (*win as i64).into()],
                        )?;
                    }
                    out
                };
                for (res, win, iso, own) in changed {
                    sql.exec(
                        "INSERT INTO counts (resource, win, isolate, own) VALUES (?, ?, ?, ?) \
                         ON CONFLICT (resource, win, isolate) DO UPDATE SET own = max(own, excluded.own)",
                        vec![res.into(), (win as i64).into(), iso.into(), (own as i64).into()],
                    )?;
                }
                Response::from_json(&json!({ "totals": totals }))
            }
            "/abort" => {
                if req.url()?.query_pairs().any(|(k, v)| k == "wipe" && v == "1") {
                    self.state.storage().sql().exec("DELETE FROM counts", None)?;
                }
                crate::host::abort(&self.state, "graftyard rate counter abort");
                Response::from_json(&json!({ "aborted": true }))
            }
            _ => Response::error("not found", 404),
        }
    }
}

impl RateCounter {
    fn load(&self) -> Result<()> {
        if self.counter.borrow().is_some() {
            return Ok(());
        }
        let rows: Vec<Row> =
            self.state.storage().sql().exec("SELECT resource, win, isolate, own FROM counts", None)?.to_array()?;
        let mut c = Counter::default();
        for r in rows {
            c.windows.entry((r.resource, r.win as u64)).or_default().insert(r.isolate, r.own as u64);
        }
        *self.counter.borrow_mut() = Some(c);
        Ok(())
    }
}
