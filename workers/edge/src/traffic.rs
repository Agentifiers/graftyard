//! The edge's traffic counters and SLO data (`graftyard_release::traffic`; `design/DESIGN.md`, Stack, Workers Analytics
//! Engine and Basin Pipelines). Each client request writes one point to the `TRAFFIC` binding: the repository chain it
//! resolved, the client's region, its journey, and whether it failed, which `graft-ops`'s daily `place_learners` and
//! the operator's SLO queries read. Each isolate also sums its requests per minute, journey and region, and sends the
//! finished minute to the `SLO_STREAM` Basin Pipelines stream after the reply that opened the next one, and whatever is
//! still unsent from a `waitUntil` timer `SLO_FLUSH_MS` after a request (F291), so an idle isolate's last minute lands
//! too. SLO history lands in an Iceberg table that Basin SQL queries (`graftyard slo query`). A script without either binding writes
//! nothing; a failed write is logged and never fails the request. No Cloudflare API call: both are binding calls.

use std::cell::RefCell;

use graftyard_release::traffic::{self, SloMinute, SloRow, TRAFFIC_BINDING};
use graftyard_types::{ChainId, Region};
use worker::*;

const SLO_BINDING: &str = "SLO_STREAM";

thread_local! {
    static MINUTE: RefCell<SloMinute> = RefCell::new(SloMinute::default());
}

/// The client's region from the request's `cf` object (`continent`, `longitude`), or `None` without one (a service
/// binding's request, a test bed).
pub(crate) fn client_region(req: &Request) -> Option<Region> {
    let cf = js_sys::Reflect::get(req.inner().as_ref(), &"cf".into()).ok().filter(|v| v.is_object())?;
    let continent = js_sys::Reflect::get(&cf, &"continent".into()).ok()?.as_string()?;
    let lon = js_sys::Reflect::get(&cf, &"longitude".into())
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.parse().ok()).or_else(|| v.as_f64()));
    traffic::region_of(&continent, lon)
}

/// Counts one request that `route_kind` classed `kind` and answered `status`.
pub(crate) fn count(
    env: &Env,
    ctx: &Context,
    chain: Option<ChainId>,
    region: Option<Region>,
    kind: &str,
    get: bool,
    status: u16,
) {
    let journey = traffic::journey(kind, get);
    let bad = traffic::bad(status);
    if let Ok(ds) = env.analytics_engine(TRAFFIC_BINDING) {
        let (i, b, d) = traffic::point(chain, region, journey, status);
        let p = AnalyticsEngineDataPointBuilder::new().indexes([i[0].as_str()]).blobs(b).doubles(d).build();
        if let Err(e) = ds.write_data_point(&p) {
            console_error!("traffic point not written: {e}");
        }
    }
    if !has_stream(env) {
        return;
    }
    let now = graftyard_lookup::now_ms();
    let (done, arm) = MINUTE.with(|m| {
        let mut m = m.borrow_mut();
        (m.add(now, journey, region, bad), m.arm(now))
    });
    if !done.is_empty() {
        let env = env.clone();
        ctx.wait_until(async move { stream(&env, done).await });
    }
    // F291: an isolate that gets no later request still sends its last counts, `SLO_FLUSH_MS` after this one.
    if arm {
        let env = env.clone();
        ctx.wait_until(async move {
            Delay::from(std::time::Duration::from_millis(traffic::SLO_FLUSH_MS)).await;
            let rows = MINUTE.with(|m| m.borrow_mut().flush());
            stream(&env, rows).await;
        });
    }
}

async fn stream(env: &Env, rows: Vec<SloRow>) {
    if rows.is_empty() {
        return;
    }
    if let Err(e) = send(env, &rows).await {
        console_error!("slo stream: {} rows not sent: {e}", rows.len());
    }
}

fn has_stream(env: &Env) -> bool {
    js_sys::Reflect::get(env.as_ref(), &SLO_BINDING.into()).is_ok_and(|b| !b.is_undefined())
}

/// `send(rows)` on the stream binding, as the site's audit stream sends (`workers/site/src/audit.rs`, `stream_send`):
/// through `Reflect.apply`, its `RpcPromise` adopted by `Promise.resolve`.
async fn send(env: &Env, rows: &[SloRow]) -> std::result::Result<(), String> {
    use wasm_bindgen::JsCast;
    let b = js_sys::Reflect::get(env.as_ref(), &SLO_BINDING.into()).map_err(|_| "no SLO stream binding")?;
    let send = js_sys::Reflect::get(&b, &"send".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or("the SLO stream binding has no send")?;
    let json = serde_json::to_string(rows).map_err(|e| e.to_string())?;
    let records = js_sys::JSON::parse(&json).map_err(|e| format!("{e:?}"))?;
    let p = js_sys::Reflect::apply(&send, &b, &js_sys::Array::of1(&records)).map_err(|e| format!("{e:?}"))?;
    wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&p)).await.map_err(|e| format!("{e:?}"))?;
    Ok(())
}
