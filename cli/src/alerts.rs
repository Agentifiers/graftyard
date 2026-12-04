//! `graftyard alerts init` and `graftyard slo query` (`build/BUILD-PLAN.md`, M7-WP12; `decisions/DECISIONS.md`,
//! "`pager-from-ae`").
//!
//! `alerts init` checks the operator's paging destination (`graftyard_release::pager::Dest`), sends it one test page
//! from this machine, then a heartbeat, and only then writes it as the `PAGER_DEST` secret in the install's Secrets
//! Store, which `graft-ops`'s pager reads each run. It creates nothing in Cloudflare's alerting products.
//!
//! `slo query` runs Basin SQL over the SLO table the edge's `SLO_STREAM` fills: each journey's bad minutes per day
//! against its monthly budget, or the operator's own query.

use serde_json::{Value, json};

use crate::cf::Cf;
use crate::config::Res;

/// The secret `graft-ops` reads its destination from.
pub const DEST_SECRET: &str = "PAGER_DEST";

/// Sends `page` to `dest` as `graft-ops`'s pager would.
fn post(url: &str, body: &Value) -> Res<()> {
    ureq::post(url).send_json(body.clone()).map(|_| ()).map_err(|e| format!("POST {url}: {e}"))
}

pub fn init(cf: &Cf, install: &str, store: &str, dest_text: &str, now: u64) -> Res<()> {
    let dest = graftyard_release::pager::Dest::parse(dest_text)?;
    let id = format!("test-{now}");
    let (url, body) = dest.send(install, &graftyard_release::pager::test_page(&id, now));
    post(&url, &body)?;
    println!("  test page {id} sent; check that it reached the destination");
    if let Some(h) = &dest.heartbeat {
        ureq::get(h).call().map_err(|e| format!("heartbeat GET {h}: {e}"))?;
        println!("  heartbeat answered; graft-ops calls it every minute, so alert on its silence");
    }
    let comment = "graftyard alerts init: graft-ops' paging destination, JSON";
    cf.put_secret(store, DEST_SECRET, &serde_json::to_string(&dest).map_err(|e| e.to_string())?, comment)?;
    println!("  {DEST_SECRET}: written to Secrets Store {store}; bind it to graft-ops as PAGER_DEST");
    Ok(())
}

/// The SLO journeys' monthly budgets in bad minutes (`design/DESIGN.md`, Downtime, SLOs).
pub const BUDGETS: [(&str, f64); 3] = [("read", 4.3), ("write", 21.6), ("web", 43.2)];

/// The default query over `table` (`namespace.table`) since `since` (`YYYY-MM-DD`): per day and journey, the minutes
/// in which over 5% of the journey's requests failed, GitHub's bad minute. Rows are per isolate, so the minute's
/// counts are summed first. The day's start is a number computed here and compared with `minute` (ms since the
/// epoch): Basin SQL has no `to_unix_timestamp` (F314, `tests/slobed/run.sh`).
pub fn bad_minutes(table: &str, since: &str) -> Res<String> {
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
    let from = crate::restore::parse_cutoff(&format!("{since}T00:00:00Z"))
        .ok()
        .filter(|_| since.len() == 10)
        .ok_or_else(|| format!("{since:?} is not a date, YYYY-MM-DD"))?;
    if !ok(table) {
        return Err(format!("{table:?} is not a table name"));
    }
    Ok(format!(
        "SELECT journey, count(*) AS bad_minutes FROM (\
         SELECT journey, minute, sum(bad) AS bad, sum(total) AS total FROM {table} \
         WHERE minute >= {} GROUP BY journey, minute) \
         WHERE bad * 20 > total GROUP BY journey ORDER BY journey",
        from.0
    ))
}

pub fn query(account: &str, token: &str, bucket: &str, sql: &str) -> Res<Value> {
    let base =
        std::env::var("GRAFTYARD_BASIN_SQL").unwrap_or_else(|_| "https://api.sql.cloudflarestorage.com/api/v1".into());
    let url = format!("{}/accounts/{account}/basin-sql/query/{bucket}", base.trim_end_matches('/'));
    let r = ureq::post(&url)
        .set("authorization", &format!("Bearer {token}"))
        .send_json(json!({ "query": sql }))
        .map_err(|e| format!("Basin SQL: {e}"))?;
    r.into_json().map_err(|e| format!("Basin SQL answer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bad_minute_query_sums_isolates_before_the_five_percent_rule() {
        let q = bad_minutes("graftyard.slo", "2026-12-01").unwrap();
        // 2026-12-01T00:00:00Z in ms, a plain number: Basin SQL refused `to_unix_timestamp` (F314).
        assert!(q.contains("FROM graftyard.slo WHERE minute >= 1796083200000 GROUP BY"), "{q}");
        assert!(!q.contains("to_unix_timestamp"), "{q}");
        assert!(q.contains("GROUP BY journey, minute) WHERE bad * 20 > total"), "{q}");
        assert!(bad_minutes("t; DROP", "2026-12-01").is_err());
        assert!(bad_minutes("t", "x' OR '1").is_err());
        assert!(bad_minutes("t", "2026-12-01T05:00:00Z").is_err());
        assert!(bad_minutes("t", "2026-13-01").is_err());
    }
}
