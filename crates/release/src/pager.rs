//! Paging (`build/BUILD-PLAN.md`, M7-WP12; `decisions/DECISIONS.md`, "`pager-from-ae`"): every `PAGE` writer keeps its
//! `PAGE ...` line in Workers Logs and also writes one Analytics Engine point to the install's `pages` dataset
//! (`point`). `graft-ops`'s pager cron reads that dataset every minute through the Analytics Engine SQL API with the
//! read token (`query`, `parse`), sends each page it has not sent to the operator's destination (`Dest`, `send`), and
//! writes a `sent` marker point for it, so a later run skips it (`due`). A failed send writes no marker and is sent
//! again on the next run. Each run also calls the destination's heartbeat, so the operator's own tool alerts when
//! `graft-ops` stops running. Pure: the Workers hosts make the calls.
//!
//! No request path calls the Cloudflare API: the edge and the other writers only write points through their
//! `PAGES` binding, and only the cron reads them.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The binding every `PAGE` writer writes its point through. A script without it writes the log line alone.
pub const PAGES_BINDING: &str = "PAGES";
/// `index1` of a `sent` marker; a page's `index1` is its writer's name (`graft-ops`, `edge`, ...).
pub const SENT: &str = "sent";
/// How far back each pager run reads [guess: Analytics Engine points are queryable within seconds, and a run that
/// failed for this long has paged its own failure]. A page older than this that was never sent is not sent.
pub const LOOKBACK_S: u64 = 15 * 60;
/// Pages one run sends at most; the rest wait for the next run [guess].
pub const SEND_MAX: usize = 20;
/// A page line's characters kept in its point [guess: a blob holds far more, and the full line stays in Workers Logs].
pub const LINE_MAX: usize = 1_000;

/// One page as its point carries it: `index1` the writer, `blob1` the page's id, `blob2` the line, `double1` the
/// writer's clock in ms. A `sent` marker is the same shape with `index1` = `SENT` and its page's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub id: String,
    pub source: String,
    pub line: String,
    pub at: u64,
}

/// The point a writer sends for `line`: (`indexes`, `blobs`, `doubles`). `id` is the writer's random id for this page
/// (16 hex characters), which the destination's dedup key also carries.
pub fn point(source: &str, id: &str, line: &str, at: u64) -> ([String; 1], [String; 2], [f64; 1]) {
    let cut = line.char_indices().nth(LINE_MAX).map_or(line.len(), |(i, _)| i);
    ([source.into()], [id.into(), line[..cut].into()], [at as f64])
}

/// A dataset name the query may name: letters, digits and `_`, as Analytics Engine dataset names are, so no variable
/// can put SQL into the query.
pub fn dataset_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The pager's query over `dataset` from `now_s - LOOKBACK_S`: each page id with its writer, line and time, and
/// whether a `sent` marker for it exists. Grouped by id, so a page and its marker meet in one row.
pub fn query(dataset: &str, now_s: u64) -> Result<String, String> {
    if !dataset_ok(dataset) {
        return Err(format!("{dataset:?} is not a dataset name"));
    }
    let since = now_s.saturating_sub(LOOKBACK_S);
    Ok(format!(
        "SELECT blob1 AS id, argMax(index1, double1) AS source, argMax(blob2, double1) AS line, \
         min(double1) AS at, countIf(index1 = '{SENT}') AS sent \
         FROM {dataset} WHERE timestamp >= toDateTime({since}) GROUP BY id \
         HAVING countIf(index1 != '{SENT}') > 0 ORDER BY at LIMIT 200 FORMAT JSON"
    ))
}

/// The rows of `query`'s answer (`{"data": [...]}`): every page, with whether it was sent. A row whose id or time is
/// missing is dropped.
pub fn parse(v: &Value) -> Vec<(Page, bool)> {
    let num = |x: &Value| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok()));
    v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let id = r["id"].as_str().filter(|s| !s.is_empty())?.to_owned();
            let at = num(&r["at"])? as u64;
            let sent = num(&r["sent"]).unwrap_or(0.0) > 0.0;
            let source = r["source"].as_str().unwrap_or("").to_owned();
            let line = r["line"].as_str().unwrap_or("").to_owned();
            Some((Page { id, source, line, at }, sent))
        })
        .collect()
}

/// The pages a run sends, oldest first, at most `SEND_MAX`: neither marked sent nor sent by this isolate already
/// (`recent`, the ids it sent whose markers may not be queryable yet).
pub fn due(rows: Vec<(Page, bool)>, recent: &[String]) -> Vec<Page> {
    let mut out: Vec<Page> =
        rows.into_iter().filter(|(p, sent)| !sent && !recent.contains(&p.id)).map(|(p, _)| p).collect();
    out.sort_by_key(|p| p.at);
    out.truncate(SEND_MAX);
    out
}

/// The operator's paging destination, the JSON text `graftyard alerts init` stores in the `PAGER_DEST` secret.
/// `heartbeat`, when set, is called with a `GET` each run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dest {
    #[serde(flatten)]
    pub to: To,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum To {
    /// PagerDuty's Events API v2, with the page id as `dedup_key`, so a page sent twice opens one incident.
    Pagerduty { routing_key: String },
    /// A Slack incoming webhook.
    Slack { url: String },
    /// Any HTTPS endpoint, sent the page as JSON.
    Webhook { url: String },
}

pub const PAGERDUTY_EVENTS: &str = "https://events.pagerduty.com/v2/enqueue";

impl Dest {
    /// Parses and checks a destination: every URL is `https://`.
    pub fn parse(text: &str) -> Result<Dest, String> {
        let d: Dest = serde_json::from_str(text).map_err(|e| format!("not a pager destination: {e}"))?;
        let https = |u: &str| u.starts_with("https://") && u.len() > "https://".len();
        match &d.to {
            To::Pagerduty { routing_key } if routing_key.is_empty() => return Err("an empty routing_key".into()),
            To::Slack { url } | To::Webhook { url } if !https(url) => return Err(format!("{url:?} is not https")),
            _ => {}
        }
        if let Some(h) = &d.heartbeat
            && !https(h)
        {
            return Err(format!("heartbeat {h:?} is not https"));
        }
        Ok(d)
    }

    /// The `POST` that sends `page` for `install`: its URL and JSON body.
    pub fn send(&self, install: &str, page: &Page) -> (String, Value) {
        let summary = format!("graftyard {install}: {}", page.line);
        match &self.to {
            To::Pagerduty { routing_key } => (
                PAGERDUTY_EVENTS.into(),
                json!({
                    "routing_key": routing_key,
                    "event_action": "trigger",
                    "dedup_key": format!("graftyard-{install}-{}", page.id),
                    "payload": {
                        "summary": summary.chars().take(1_024).collect::<String>(),
                        "source": page.source,
                        "severity": "critical",
                        "custom_details": { "line": page.line, "at_ms": page.at, "id": page.id },
                    },
                }),
            ),
            To::Slack { url } => (url.clone(), json!({ "text": summary })),
            To::Webhook { url } => (url.clone(), json!({ "install": install, "page": page })),
        }
    }
}

/// Distinct alarm keys one isolate remembers as paged (`Once`) [guess: far more than the alarms a healthy install
/// raises in an isolate's life]. At the cap it forgets them all, so a key may page again rather than memory grow.
pub const ONCE_MAX: usize = 1_024;

/// The alarm keys an isolate has paged (`decisions/DECISIONS.md`, "`alarm-pages`"): a design alarm that fires on
/// every run or every refused append, such as a fold audit mismatch or a follower in `cannot_follow`, pages once per
/// isolate per key, and its line still goes to Workers Logs each time.
#[derive(Debug, Default)]
pub struct Once(std::collections::BTreeSet<String>);

impl Once {
    /// Pages each `(key, line)` whose key this isolate has not paged yet, through `page`, and returns how many it paged.
    pub fn send(&mut self, alarms: impl IntoIterator<Item = (String, String)>, mut page: impl FnMut(&str)) -> usize {
        let mut sent = 0;
        for (key, line) in alarms {
            if self.0.contains(&key) {
                continue;
            }
            if self.0.len() >= ONCE_MAX {
                self.0.clear();
            }
            self.0.insert(key);
            page(&line);
            sent += 1;
        }
        sent
    }
}

/// The test page `graftyard alerts init` sends, which says where it came from.
pub fn test_page(id: &str, at: u64) -> Page {
    Page {
        id: id.into(),
        source: "graftyard alerts init".into(),
        line: "PAGE test: graftyard alerts init reached this destination; no action needed".into(),
        at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: &str, at: u64) -> Page {
        Page { id: id.into(), source: "graft-ops".into(), line: format!("PAGE graft-ops: {id}"), at }
    }

    #[test]
    fn a_page_is_due_until_its_marker_or_this_isolate_says_it_went() {
        let rows = vec![(page("c", 30), false), (page("a", 10), true), (page("b", 20), false), (page("d", 40), false)];
        let got: Vec<String> = due(rows, &["d".into()]).into_iter().map(|p| p.id).collect();
        assert_eq!(got, ["b", "c"], "a marked page and one this isolate sent are skipped, oldest first");
        let many: Vec<(Page, bool)> =
            (0..SEND_MAX as u64 + 5).rev().map(|i| (page(&format!("p{i}"), i), false)).collect();
        let sent = due(many, &[]);
        assert_eq!(sent.len(), SEND_MAX);
        assert_eq!(sent[0].at, 0, "the oldest go first when a run is capped");
    }

    #[test]
    fn the_query_names_only_a_dataset_and_reads_a_page_with_its_marker() {
        let q = query("graft_pages", 10_000).unwrap();
        assert!(q.contains("FROM graft_pages WHERE timestamp >= toDateTime(9100)"), "{q}");
        assert!(q.contains("HAVING countIf(index1 != 'sent') > 0"), "a marker alone is no page: {q}");
        for bad in ["", "pages; DROP", "a b", "x'"] {
            assert!(query(bad, 1).is_err(), "{bad:?}");
        }
        // The SQL API's JSON answer carries numbers as numbers or strings.
        let v = json!({ "data": [
            { "id": "a1", "source": "edge", "line": "PAGE release X", "at": 5.0, "sent": "1" },
            { "id": "b2", "source": "graft-ops", "line": "PAGE graft-ops: y", "at": "7", "sent": 0 },
            { "id": "", "at": 1 },
        ]});
        let rows = parse(&v);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].1 && !rows[1].1);
        assert_eq!(
            rows[1].0,
            Page { id: "b2".into(), source: "graft-ops".into(), line: "PAGE graft-ops: y".into(), at: 7 }
        );
    }

    #[test]
    fn an_isolate_pages_each_alarm_key_once_and_forgets_all_at_the_cap() {
        let mut once = Once::default();
        let mut paged = Vec::new();
        let a = |k: &str| (k.to_string(), format!("PAGE x: {k}"));
        assert_eq!(once.send([a("k1"), a("k2"), a("k1")], |l| paged.push(l.to_string())), 2);
        assert_eq!(once.send([a("k2")], |l| paged.push(l.to_string())), 0, "a key paged before stays quiet");
        assert_eq!(paged, ["PAGE x: k1", "PAGE x: k2"]);
        for i in 0..ONCE_MAX {
            once.send([a(&format!("f{i}"))], |_| {});
        }
        assert_eq!(once.send([a("k1")], |_| {}), 1, "past the cap every key was forgotten");
    }

    #[test]
    fn a_point_cuts_its_line_on_a_char_boundary() {
        let long = "é".repeat(LINE_MAX + 10);
        let (i, b, d) = point("edge", "00ff", &long, 9);
        assert_eq!((i[0].as_str(), b[0].as_str(), d[0]), ("edge", "00ff", 9.0));
        assert_eq!(b[1].chars().count(), LINE_MAX);
    }

    #[test]
    fn each_destination_sends_the_page_its_own_way_and_only_https() {
        let p = page("ab12", 3);
        let pd = Dest::parse(r#"{"kind":"pagerduty","routing_key":"rk","heartbeat":"https://hb.example/x"}"#).unwrap();
        let (url, body) = pd.send("i1", &p);
        assert_eq!(url, PAGERDUTY_EVENTS);
        assert_eq!(body["dedup_key"], "graftyard-i1-ab12", "the same page twice is one incident");
        assert_eq!(body["routing_key"], "rk");
        assert_eq!(body["payload"]["severity"], "critical");
        assert_eq!(pd.heartbeat.as_deref(), Some("https://hb.example/x"));
        let slack = Dest::parse(r#"{"kind":"slack","url":"https://hooks.example/s"}"#).unwrap();
        assert_eq!(slack.send("i1", &p).1, json!({ "text": "graftyard i1: PAGE graft-ops: ab12" }));
        let hook = Dest::parse(r#"{"kind":"webhook","url":"https://ops.example/in"}"#).unwrap();
        assert_eq!(hook.send("i1", &p).1["page"]["id"], "ab12");
        for bad in [
            r#"{"kind":"slack","url":"http://hooks.example/s"}"#,
            r#"{"kind":"webhook","url":"https://"}"#,
            r#"{"kind":"pagerduty","routing_key":""}"#,
            r#"{"kind":"pagerduty","routing_key":"k","heartbeat":"http://x"}"#,
            r#"{"kind":"email","to":"a@b"}"#,
        ] {
            assert!(Dest::parse(bad).is_err(), "{bad}");
        }
    }
}
