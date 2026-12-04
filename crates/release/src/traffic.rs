//! Traffic counters and SLO points (`build/BUILD-PLAN.md`, M7-WP12; `design/DESIGN.md`, Stack, Workers Analytics
//! Engine): the edge writes one point per client request to its `TRAFFIC` Analytics Engine dataset (`point`), and
//! `graft-ops`'s daily cron reads each group's peak read rate per region from it (`learners_query`, `loads`) to run
//! `place_learners`. The same points are the SLO data: each names its journey (`journey`) and whether it failed. Pure:
//! the hosts write and read.

use graftyard_types::{ChainId, GroupLoad, Region};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The edge's binding for the counters and SLO points.
pub const TRAFFIC_BINDING: &str = "TRAFFIC";
/// `index1` of a request that named no repository.
pub const NO_CHAIN: &str = "-";
/// How far back the learner cron reads: the day's peak (`GroupLoad`).
pub const LEARNER_LOOKBACK_S: u64 = 24 * 3_600;
/// Rows the learner query returns at most, busiest first [guess].
pub const LEARNER_ROWS: usize = 5_000;

/// The SLO journeys (`design/DESIGN.md`, Downtime, SLOs): `read` is git fetch, REST and GraphQL reads; `write` is
/// push, merge and other writes; `web` is web pages. `other` counts in no SLO.
pub const JOURNEYS: [&str; 4] = ["read", "write", "web", "other"];

/// The client's region, from the `cf` object's `continent` and `longitude` (OPEN-QUESTIONS R74) [guess]: North
/// America splits at 100° W into `wnam` and `enam`, Europe at 20° E into `weur` and `eeur`; South America reads as
/// `enam`, Africa as `weur`, Asia as `apac`, Oceania as `oc`. `None` for anything else (Tor, Antarctica, a binding
/// with no `cf`), which counts under no region.
pub fn region_of(continent: &str, longitude: Option<f64>) -> Option<Region> {
    let lon = longitude.unwrap_or(0.0);
    Some(match continent {
        "NA" if lon < -100.0 => Region::Wnam,
        "NA" | "SA" => Region::Enam,
        "EU" if lon >= 20.0 => Region::Eeur,
        "EU" | "AF" => Region::Weur,
        "AS" => Region::Apac,
        "OC" => Region::Oc,
        _ => return None,
    })
}

/// A request's SLO journey from the edge's route class (`route_kind` in `workers/edge`) and whether it was a `GET`
/// [inference: the design names the journeys, not the routes in each]. A GraphQL request counts as a read: a mutation
/// is rare beside the queries.
pub fn journey(kind: &str, get: bool) -> &'static str {
    match kind {
        "upload-pack" | "info-refs" | "rest-repo-read" | "graphql" => "read",
        "receive-pack" | "rest-repo-write" | "merge" | "renew" | "lease" | "task" => "write",
        "agents" if get => "read",
        "agents" => "write",
        "other" if get => "web",
        _ => "other",
    }
}

/// Whether a reply counts against its journey's SLO: a 5xx, or no reply (`design/DESIGN.md`, Downtime, SLOs: "a
/// minute is bad when over 5% of a journey's requests fail"). A 4xx is the client's.
pub fn bad(status: u16) -> bool {
    status >= 500
}

/// One request's point: (`indexes`, `blobs`, `doubles`). `index1` is the chain read, so Analytics Engine samples per
/// chain; `blob1` the client's region hint or ""; `blob2` the journey; `double1` 1, `double2` 1 when bad, `double3` the
/// status, so a refusal (422), a shed (429 or 503) and a 5xx are counted in full whatever Workers Logs samples
/// (`logs-sample`).
pub fn point(
    chain: Option<ChainId>,
    region: Option<Region>,
    journey: &str,
    status: u16,
) -> ([String; 1], [String; 2], [f64; 3]) {
    let chain = chain.map_or_else(|| NO_CHAIN.to_owned(), |c| c.to_string());
    let region = region.map_or("", Region::hint);
    ([chain], [region.into(), journey.into()], [1.0, if bad(status) { 1.0 } else { 0.0 }, f64::from(status)])
}

/// The learner cron's query over `dataset` since `now_s - LEARNER_LOOKBACK_S`: per chain and region, the read rate
/// (req/s) of its busiest minute, weighted by each row's sample interval.
pub fn learners_query(dataset: &str, now_s: u64) -> Result<String, String> {
    if !crate::pager::dataset_ok(dataset) {
        return Err(format!("{dataset:?} is not a dataset name"));
    }
    let since = now_s.saturating_sub(LEARNER_LOOKBACK_S);
    Ok(format!(
        "SELECT chain, region, max(n) / 60 AS rate FROM (\
         SELECT index1 AS chain, blob1 AS region, toStartOfMinute(timestamp) AS m, sum(_sample_interval) AS n \
         FROM {dataset} WHERE blob2 = 'read' AND index1 != '{NO_CHAIN}' AND blob1 != '' \
         AND timestamp >= toDateTime({since}) GROUP BY chain, region, m) \
         GROUP BY chain, region HAVING rate >= 1 ORDER BY rate DESC LIMIT {LEARNER_ROWS} FORMAT JSON"
    ))
}

/// Each chain's `GroupLoad` from `learners_query`'s answer, in chain order. A row naming no known chain or region is
/// dropped.
pub fn loads(v: &Value) -> Vec<(ChainId, GroupLoad)> {
    let mut by: std::collections::BTreeMap<String, GroupLoad> = Default::default();
    for r in v["data"].as_array().into_iter().flatten() {
        let rate = r["rate"].as_f64().or_else(|| r["rate"].as_str().and_then(|s| s.parse().ok()));
        let (Some(chain), Some(region), Some(rate)) = (r["chain"].as_str(), r["region"].as_str(), rate) else {
            continue;
        };
        let Ok(region) = serde_json::from_value::<Region>(Value::String(region.into())) else { continue };
        if chain.parse::<ChainId>().is_err() {
            continue;
        }
        by.entry(chain.into()).or_default().reads.push((region, rate.round().min(u32::MAX as f64) as u32));
    }
    by.into_iter().filter_map(|(c, l)| Some((c.parse().ok()?, l))).collect()
}

/// One isolate's SLO counts for one minute and journey, the row the edge streams to the `SLO_STREAM` Basin Pipelines
/// stream (`docs`: `design/DESIGN.md`, Stack, Basin Pipelines).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SloRow {
    /// The minute's start, in ms since the epoch.
    pub minute: u64,
    pub journey: String,
    pub region: String,
    pub total: u64,
    pub bad: u64,
}

/// How long after a request the edge sends its isolate's unsent counts (F291). Under the 30 s `waitUntil` allows after
/// the reply (`research/cloudflare.md`, Workers limits, Duration), so an isolate that gets no later request still sends
/// its last minute.
pub const SLO_FLUSH_MS: u64 = 20_000;

/// One isolate's unsent SLO counts: `add` counts a request and hands back the rows of the minute before once a request
/// of a later minute arrives, and `flush` hands back every unsent row. The edge streams both after its reply, and calls
/// `flush` `SLO_FLUSH_MS` after each request `arm` answers true. A minute can reach the table in several rows per
/// isolate; the SLO query sums them (`cli/src/alerts.rs`, `bad_minutes`).
#[derive(Default, Debug)]
pub struct SloMinute {
    minute: u64,
    rows: Vec<SloRow>,
    next_arm: u64,
}

impl SloMinute {
    /// Whether the request counted at `now_ms` schedules a flush: at most one per `SLO_FLUSH_MS`, which covers every
    /// count before it runs. A flush that never ran (its `waitUntil` cut) is replaced by the next request's.
    pub fn arm(&mut self, now_ms: u64) -> bool {
        let due = now_ms >= self.next_arm;
        if due {
            self.next_arm = now_ms + SLO_FLUSH_MS;
        }
        due
    }

    /// Every unsent row; each count is handed out once.
    pub fn flush(&mut self) -> Vec<SloRow> {
        std::mem::take(&mut self.rows)
    }

    pub fn add(&mut self, now_ms: u64, journey: &str, region: Option<Region>, bad: bool) -> Vec<SloRow> {
        let minute = now_ms - now_ms % 60_000;
        let done = if minute > self.minute {
            self.minute = minute;
            std::mem::take(&mut self.rows)
        } else {
            Vec::new()
        };
        let region = region.map_or("", Region::hint);
        // A request whose clock reads a minute already passed counts in the open one.
        match self.rows.iter_mut().find(|r| r.journey == journey && r.region == region) {
            Some(r) => {
                r.total += 1;
                r.bad += u64::from(bad);
            }
            None => self.rows.push(SloRow {
                minute: self.minute,
                journey: journey.into(),
                region: region.into(),
                total: 1,
                bad: u64::from(bad),
            }),
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_client_maps_to_the_region_on_its_side_of_each_split() {
        assert_eq!(region_of("NA", Some(-122.4)), Some(Region::Wnam));
        assert_eq!(region_of("NA", Some(-74.0)), Some(Region::Enam));
        assert_eq!(region_of("EU", Some(2.3)), Some(Region::Weur));
        assert_eq!(region_of("EU", Some(21.0)), Some(Region::Eeur));
        assert_eq!(region_of("AS", None), Some(Region::Apac));
        assert_eq!(region_of("OC", Some(151.2)), Some(Region::Oc));
        assert_eq!(region_of("T1", None), None);
        assert_eq!(region_of("", None), None);
    }

    #[test]
    fn each_route_class_counts_in_its_journey() {
        assert_eq!(journey("upload-pack", false), "read");
        assert_eq!(journey("graphql", false), "read");
        assert_eq!(journey("receive-pack", false), "write");
        assert_eq!(journey("agents", true), "read");
        assert_eq!(journey("agents", false), "write");
        assert_eq!(journey("other", true), "web");
        assert_eq!(journey("other", false), "other");
        assert!(bad(503) && bad(500) && !bad(429) && !bad(404));
        let (i, b, d) = point(Some("repo:7".parse().unwrap()), Some(Region::Weur), "write", 503);
        assert_eq!((i[0].as_str(), b[0].as_str(), b[1].as_str()), ("repo:7", "weur", "write"));
        assert_eq!(d, [1.0, 1.0, 503.0]);
        assert_eq!(point(None, None, "web", 422).1[0], "", "no region is an empty blob, which the learner query skips");
    }

    #[test]
    fn the_learner_query_yields_each_chains_load_and_place_learners_adds_past_learner_at() {
        let q = learners_query("graft_traffic", 100_000).unwrap();
        assert!(q.contains("FROM graft_traffic WHERE blob2 = 'read'"), "{q}");
        assert!(q.contains("toDateTime(13600)"), "{q}");
        assert!(learners_query("x;y", 1).is_err());
        let v = json!({ "data": [
            { "chain": "repo:7", "region": "enam", "rate": 1_400.0 },
            { "chain": "repo:7", "region": "weur", "rate": "300" },
            { "chain": "authz:9", "region": "apac", "rate": 20 },
            { "chain": "nope", "region": "enam", "rate": 900 },
            { "chain": "repo:8", "region": "mars", "rate": 900 },
        ]});
        let got = loads(&v);
        assert_eq!(got.len(), 2, "{got:?}");
        let (c, l) = got.iter().find(|(c, _)| c.to_string() == "repo:7").unwrap();
        assert_eq!(c.to_string(), "repo:7");
        assert_eq!(l.reads.as_slice(), &[(Region::Enam, 1_400), (Region::Weur, 300)]);
        // 1,700 req/s: two learners for enam's 1,400 and one for weur's 300.
        let tri = [Region::Enam, Region::Weur, Region::Apac];
        let placed = graftyard_types::place_learners(l, &tri).unwrap();
        assert_eq!(placed.as_slice(), &[Region::Enam, Region::Weur, Region::Enam]);
        let (_, small) = got.iter().find(|(c, _)| c.to_string() == "authz:9").unwrap();
        assert!(graftyard_types::place_learners(small, &tri).unwrap().is_empty(), "under LEARNER_AT adds none");
    }

    /// F291, written first against main: an isolate that serves a burst and then gets no request sends every count, once,
    /// when it runs `add` and the flushes `arm` schedules as the edge does. BF-84's SLO table held 11,732 of about 43k
    /// reads in the 03:10 minute; on main this sent 0 of the 200.
    #[test]
    fn an_idle_isolate_sends_its_last_minute() {
        fn run(times: impl Iterator<Item = u64>) -> (u64, u64) {
            let mut m = SloMinute::default();
            let (mut counted, mut sent, mut due) = (0, 0, Vec::new());
            let total = |rows: Vec<SloRow>| rows.iter().map(|r| r.total).sum::<u64>();
            for t in times {
                // Flushes whose timer fired before this request run first.
                while due.first().is_some_and(|&at| at <= t) {
                    due.remove(0);
                    sent += total(m.flush());
                }
                counted += 1;
                sent += total(m.add(t, "read", Some(Region::Wnam), t % 7 == 0));
                if m.arm(t) {
                    due.push(t + SLO_FLUSH_MS);
                }
            }
            // No further request: the pending timers fire, then nothing is left to send.
            for _ in due {
                sent += total(m.flush());
            }
            assert!(m.flush().is_empty());
            (counted, sent)
        }
        let (counted, sent) = run((60_000..62_000).step_by(10));
        assert_eq!(sent, counted, "{sent} of {counted} counted reads sent");
        // A long run across minute ends and flush timers sends each count exactly once.
        let (counted, sent) = run((59_000..185_000).step_by(37));
        assert_eq!(sent, counted, "{sent} of {counted} counted reads sent");
    }

    #[test]
    fn a_minute_streams_once_the_next_begins() {
        let mut m = SloMinute::default();
        assert!(m.add(60_000, "read", Some(Region::Enam), false).is_empty());
        assert!(m.add(61_000, "read", Some(Region::Enam), true).is_empty());
        assert!(m.add(62_000, "write", None, false).is_empty());
        let done = m.add(120_500, "read", Some(Region::Enam), false);
        assert_eq!(
            done,
            vec![
                SloRow { minute: 60_000, journey: "read".into(), region: "enam".into(), total: 2, bad: 1 },
                SloRow { minute: 60_000, journey: "write".into(), region: "".into(), total: 1, bad: 0 },
            ]
        );
        // A late clock counts in the open minute, not a past one.
        assert!(m.add(119_000, "read", Some(Region::Enam), false).is_empty());
        assert_eq!(m.add(180_000, "web", None, false)[0].total, 2);
    }
}
