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

/// One isolate's open minute of SLO counts: `add` counts a request and hands back the rows of the minute before once
/// a request of a later minute arrives, which the edge streams after its reply.
#[derive(Default, Debug)]
pub struct SloMinute {
    minute: u64,
    rows: Vec<SloRow>,
}

impl SloMinute {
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
