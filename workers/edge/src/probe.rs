//! The edge's read of the bucket readiness probe (`graftyard_git::probe`): every site's verdict on its own bucket, from
//! that site's `Registry` object `bucket_probe`, kept per isolate and read again in the background once it is
//! `PROBE_EVERY_MS` old, so no push waits on it. A cold isolate has no verdict and treats every bucket as ready, as
//! it did before the probe: the probe only takes a bucket out of placement, and the two-of-three rule still guards
//! every put.

use std::cell::RefCell;

use graftyard_git::probe::{self, Readiness};
use graftyard_types::{SiteId, SiteSet, SiteTable};
use worker::*;

/// The registry object each site probes from (`workers/site/src/lib.rs`, `BUCKET_PROBE`).
const OBJECT: &str = "bucket_probe";
/// How long one site's read may take before the refresh leaves that site's last verdict as it was.
const READ_MS: u64 = 2_000;

#[derive(Default)]
struct Held {
    fetched: u64,
    refreshing: bool,
    reports: Vec<(SiteId, Readiness)>,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::new(Held::default());
}

/// The red buckets as this isolate last read them, and whether a refresh is due, which the caller starts with
/// `ctx.wait_until(refresh(..))` so the reply never waits on it.
pub(crate) fn red(now: u64) -> (SiteSet, bool) {
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        let due = !h.refreshing && now.saturating_sub(h.fetched) >= probe::PROBE_EVERY_MS;
        if due {
            h.refreshing = true;
        }
        (probe::red(&h.reports, now), due)
    })
}

/// Reads every site's verdict. A site that does not answer keeps its last verdict, which goes stale on its own
/// (`PROBE_STALE_MS`).
pub(crate) async fn refresh(env: Env, sites: SiteTable) {
    let b = graftyard_lookup::Bindings { env: &env, sites: &sites };
    let mut got = Vec::new();
    for s in sites.0.iter().filter(|s| !s.spare) {
        let read = async {
            let mut r = b.registry(s.id, OBJECT)?.fetch_with_str("https://registry/bucket_probe").await?;
            r.json::<Readiness>().await
        };
        if let Some(Ok(r)) = graftyard_lookup::within(std::time::Duration::from_millis(READ_MS), read).await {
            got.push((s.id, r));
        }
    }
    let now = graftyard_lookup::now_ms();
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        for (s, r) in got {
            h.reports.retain(|(x, _)| *x != s);
            h.reports.push((s, r));
        }
        h.fetched = now;
        h.refreshing = false;
    });
}
