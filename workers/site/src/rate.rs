//! `RateCounter` hosted (`design/DESIGN.md`, Shape, Identity, `RateCounter` and `RATE_FLUSH`; `build/BUILD-PLAN.md`,
//! M7-WP3). The pure half, the counter's windows and each isolate's admission, is `graftyard_wire::rate`.
//!
//! - **The object.** One per `RateKey`, named `RateKey::name`. `graft-site-a` defines it, and the edge creates it with
//!   no location hint, so it starts near its first caller. Its SQLite holds one row per (resource, window, isolate)
//!   with that isolate's cumulative count, and the total is their sum.
//! - **`POST /flush`.** A `graftyard_wire::Flush`: each count rises to the larger of the stored and the sent value,
//!   and the answer is each window's total. A resent flush changes nothing. Windows older than the previous one are
//!   deleted on the way.
//! - **`POST /push` and `POST /push_done`** (M7-WP14, `decisions/DECISIONS.md`, "`push-caps`", revised for F298): an
//!   account's or a network's push caps, decided here and nowhere else. `/push` takes a `PushAsk`: the byte window is
//!   checked, the push lease taken, and the push's declared bytes (or the rest of the window's budget) reserved, in
//!   one call (`graftyard_wire::PushLedger`); it answers a `PushAnswer`. `/push_done {id, bytes}` sets the push's
//!   bytes to what the edge read and gives its lease back. `GET /push_state` lists the current and previous byte
//!   windows with each edge isolate's bytes and the largest single push, so a test counts the isolates that pushed
//!   and bounds a window by the cap plus one push. `/hold` and `/release`, the
//!   leases alone, stay for an edge from before F298 during its roll.
//! - **`POST /abort`.** BF-66's kill: the object resets (`ctx.abort()`), as a lost isolate does, keeping its storage.
//!   With `?wipe=1` it first deletes its rows, as a lost object would. Only an operator's binding or the test edge's
//!   bed route sends it; the edge forwards no path a client names here.
//!
//! No request path calls the Cloudflare API: every call is a Durable Object binding.

use std::cell::RefCell;

use graftyard_wire::rate::{Counter, Flush, Leases, PUSH_LEASE_MS, PushAsk, PushLedger, Reserved};
use serde::Deserialize;
use serde_json::json;
use worker::*;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS counts (resource TEXT NOT NULL, win INTEGER NOT NULL, \
                      isolate TEXT NOT NULL, own INTEGER NOT NULL, PRIMARY KEY (resource, win, isolate))";
const LEASES: &str = "CREATE TABLE IF NOT EXISTS leases (id TEXT PRIMARY KEY, until INTEGER NOT NULL)";
const PUSHES: &str = "CREATE TABLE IF NOT EXISTS pushes (id TEXT PRIMARY KEY, win INTEGER NOT NULL, bytes INTEGER NOT NULL, \
                      isolate TEXT NOT NULL, done INTEGER NOT NULL)";

#[durable_object(fetch)]
pub struct RateCounter {
    state: State,
    counter: RefCell<Option<Counter>>,
}

#[derive(Deserialize)]
struct Hold {
    id: String,
    #[serde(default)]
    max: u32,
}

#[derive(Deserialize)]
struct LeaseRow {
    id: String,
    until: i64,
}

#[derive(Deserialize)]
struct PushRow {
    id: String,
    win: i64,
    bytes: i64,
    isolate: String,
    done: i64,
}

#[derive(Deserialize)]
struct Done {
    id: String,
    bytes: u64,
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
        graftyard_lookup::abort::install();
        state.storage().sql().exec(SCHEMA, None).expect("rate schema");
        state.storage().sql().exec(LEASES, None).expect("rate leases");
        state.storage().sql().exec(PUSHES, None).expect("rate pushes");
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
            "/push" => {
                let a: PushAsk = req.json().await?;
                let now = crate::now_ms();
                let mut l = self.ledger()?;
                let got = l.admit(&name, &a, now);
                self.save(&l, Some(&a.id), now)?;
                Response::from_json(&got)
            }
            "/push_done" => {
                let d: Done = req.json().await?;
                let mut l = self.ledger()?;
                l.done(&d.id, d.bytes);
                self.save(&l, Some(&d.id), crate::now_ms())?;
                Response::from_json(&json!({ "done": true }))
            }
            "/push_state" => {
                let l = self.ledger()?;
                let mut w: std::collections::BTreeMap<u64, serde_json::Map<String, serde_json::Value>> =
                    Default::default();
                for r in l.pushes.values() {
                    let m = w.entry(r.window).or_default();
                    let v = m.get(&r.isolate).and_then(serde_json::Value::as_u64).unwrap_or(0) + r.bytes;
                    m.insert(r.isolate.clone(), v.into());
                }
                // Each window's largest single push: a window may hold the cap plus one push (F298).
                let largest = |win: u64| l.pushes.values().filter(|r| r.window == win).map(|r| r.bytes).max();
                let windows: Vec<_> = w
                    .into_iter()
                    .map(|(win, iso)| {
                        json!({ "window": win, "used": l.used(win), "largest": largest(win), "isolates": iso })
                    })
                    .collect();
                Response::from_json(&json!({ "windows": windows, "leases": l.leases.live.len() }))
            }
            "/hold" => {
                let h: Hold = req.json().await?;
                let now = crate::now_ms();
                let sql = self.state.storage().sql();
                let rows: Vec<LeaseRow> = sql.exec("SELECT id, until FROM leases", None)?.to_array()?;
                let mut l = Leases { live: rows.into_iter().map(|r| (r.id, r.until as u64)).collect() };
                let got = l.hold(&h.id, h.max, now, PUSH_LEASE_MS);
                sql.exec("DELETE FROM leases WHERE until <= ?", vec![(now as i64).into()])?;
                match got {
                    Ok(n) => {
                        let until = l.live[&h.id] as i64;
                        sql.exec(
                            "INSERT INTO leases (id, until) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET until = excluded.until",
                            vec![h.id.into(), until.into()],
                        )?;
                        Response::from_json(&json!({ "held": n }))
                    }
                    Err(n) => Ok(Response::from_json(&json!({ "held": n, "full": true }))?.with_status(429)),
                }
            }
            "/release" => {
                let h: Hold = req.json().await?;
                self.state.storage().sql().exec("DELETE FROM leases WHERE id = ?", vec![h.id.into()])?;
                Response::from_json(&json!({ "released": true }))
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
    /// The push ledger from storage: live leases and the pushes of the last two byte windows.
    fn ledger(&self) -> Result<PushLedger> {
        let sql = self.state.storage().sql();
        let leases: Vec<LeaseRow> = sql.exec("SELECT id, until FROM leases", None)?.to_array()?;
        let pushes: Vec<PushRow> = sql.exec("SELECT id, win, bytes, isolate, done FROM pushes", None)?.to_array()?;
        Ok(PushLedger {
            leases: Leases { live: leases.into_iter().map(|r| (r.id, r.until as u64)).collect() },
            pushes: pushes
                .into_iter()
                .map(|r| {
                    let v =
                        Reserved { window: r.win as u64, bytes: r.bytes as u64, isolate: r.isolate, done: r.done != 0 };
                    (r.id, v)
                })
                .collect(),
        })
    }

    /// Writes push `id`'s row and lease as `l` holds them, and drops lapsed leases and pruned windows.
    fn save(&self, l: &PushLedger, id: Option<&str>, now: u64) -> Result<()> {
        let sql = self.state.storage().sql();
        sql.exec("DELETE FROM leases WHERE until <= ?", vec![(now as i64).into()])?;
        if let Some(oldest) = l.pushes.values().map(|r| r.window).min() {
            sql.exec("DELETE FROM pushes WHERE win < ?", vec![(oldest as i64).into()])?;
        } else {
            sql.exec("DELETE FROM pushes", None)?;
        }
        let Some(id) = id else { return Ok(()) };
        match l.pushes.get(id) {
            Some(r) => sql.exec(
                "INSERT INTO pushes (id, win, bytes, isolate, done) VALUES (?, ?, ?, ?, ?) ON CONFLICT (id) DO UPDATE \
                 SET bytes = excluded.bytes, done = excluded.done",
                vec![
                    id.into(),
                    (r.window as i64).into(),
                    (r.bytes as i64).into(),
                    r.isolate.clone().into(),
                    i64::from(r.done).into(),
                ],
            )?,
            None => sql.exec("DELETE FROM pushes WHERE id = ?", vec![id.into()])?,
        };
        match l.leases.live.get(id) {
            Some(until) => sql.exec(
                "INSERT INTO leases (id, until) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET until = excluded.until",
                vec![id.into(), (*until as i64).into()],
            )?,
            None => sql.exec("DELETE FROM leases WHERE id = ?", vec![id.into()])?,
        };
        Ok(())
    }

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
