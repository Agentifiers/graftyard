//! The one way a Worker pages (`graftyard_release::pager`): the `PAGE ...` line in Workers Logs, which stays the
//! record, and one point to the script's `PAGES` Analytics Engine binding, which `graft-ops`'s pager cron reads and
//! sends to the operator. A script without the binding, or whose write fails, still writes the line. No Cloudflare
//! API call: a point write is a binding call.

use graftyard_release::pager::{PAGES_BINDING, point};
use worker::*;

/// Writes `line`, which starts `PAGE `, as `source`'s page.
pub fn page(env: &Env, source: &str, line: &str) {
    console_error!("{line}");
    let Ok(ds) = env.analytics_engine(PAGES_BINDING) else { return };
    let mut id = [0u8; 8];
    for b in &mut id {
        *b = (js_sys::Math::random() * 256.0) as u8;
    }
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let (i, b, d) = point(source, &id, line, crate::now_ms());
    let p = AnalyticsEngineDataPointBuilder::new().indexes([i[0].as_str()]).blobs(b).doubles(d).build();
    if let Err(e) = ds.write_data_point(&p) {
        console_error!("page point not written ({source}): {e}");
    }
}
