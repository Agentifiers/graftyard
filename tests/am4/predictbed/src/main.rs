//! AM4-WP1's local bed for LM-4's rerun of L0-05 and L0-06 (`build/BUILD-PLAN.md`, AM4-WP1): the product's predictor
//! on M0-WP16's linux replay, at A1's 4.17 pushes/s, with no Cloudflare resource.
//!
//!   cargo run --release --manifest-path tests/am4/predictbed/Cargo.toml -- \
//!       <events.json> <truth.json> <out.json> <shard url>...
//!
//! `events.json` is `tests/m0/wp16/replay.py`'s, `truth.json` `tests/am4/predictbed/truth.py`'s oracle, and each shard
//! url a `containers/git/server` process whose network 1 holds the replay's objects (`run.sh`). For each push, in
//! order and at its place in the replay, the bed keeps the live `PathSet` rows as the fold does, takes the overlapping
//! rows with `graftyard_git::predict::overlaps` and the pairs to run with `plan`, and sends them to the shard the head
//! picks by rendezvous, as the site's `/predict` forwards over a network's k. At 80% of the replay the predictor's
//! site leads for 60 s: those jobs are planned `paused` and reach no shard. Every verdict is scored against the oracle,
//! which computes overlaps and queue truth on its own.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use graftyard_git::agent::PathSet;
use graftyard_git::predict::{self, Class, PredictAnswer, PredictRequest, Verdict};
use graftyard_git::refs::{ObjectId, RefName};
use serde_json::{Value, json};

/// A1's push rate. `PREDICTBED_RATE` overrides it: on a machine with fewer vCPUs than the site's k shards, one shard at
/// A1's rate over k carries the load each of k shards carries at A1's rate.
const A1_RATE: f64 = 4.17;
const LEAD_AT: f64 = 0.8;
const LEAD_FOR_S: f64 = 60.0;

fn oid(v: &Value) -> ObjectId {
    ObjectId::parse_hex(v.as_str().expect("an oid").as_bytes()).expect("a hex oid")
}

fn refname(r: &str) -> RefName {
    RefName::parse(format!("refs/heads/{r}").as_bytes()).expect("a ref")
}

/// A replay push's `PathSet`: a truncated row's directories are written `dir/`, as `changed_of` writes them.
fn path_set(e: &Value) -> PathSet {
    let truncated = e["truncated"].as_bool().unwrap_or(false);
    let paths = e["paths"]
        .as_array()
        .expect("paths")
        .iter()
        .map(|p| {
            let p = p.as_str().expect("a path");
            if truncated { format!("{p}/").into() } else { p.into() }
        })
        .collect();
    PathSet {
        refname: refname(e["ref"].as_str().expect("ref")),
        pr: None,
        head: oid(&e["head"]),
        merge_base: None,
        paths,
        planned: Vec::new(),
        truncated,
    }
}

/// The predictor `merge-tree`s running now under each shard server: `git merge-tree ... -z` children of its pid
/// (the container's `/predict` runs with `-z`; the oracle does not).
fn running(pids: &[u32]) -> Vec<u32> {
    let mut n = vec![0; pids.len()];
    let Ok(dir) = std::fs::read_dir("/proc") else { return n };
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let Some(ppid) = stat.rsplit(')').next().and_then(|r| r.split_whitespace().nth(1)?.parse::<u32>().ok()) else {
            continue;
        };
        let Some(i) = pids.iter().position(|p| *p == ppid) else { continue };
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let args: Vec<&[u8]> = cmd.split(|b| *b == 0).collect();
        if args.contains(&&b"merge-tree"[..]) && args.contains(&&b"-z"[..]) {
            n[i] += 1;
        }
    }
    n
}

struct Done {
    i: usize,
    at: f64,
    took_ms: f64,
    cpu_ms: f64,
    /// Pairs the container answered `stale` because they waited past `PREDICT_WAIT_MS` for a slot.
    late: u32,
    verdicts: Vec<(String, Verdict)>,
    error: Option<String>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, events, truth, out, shards @ ..] = &args[..] else {
        panic!("usage: predictbed <events.json> <truth.json> <out.json> <shard url>...");
    };
    assert!(!shards.is_empty(), "at least one shard");
    let events: Value = serde_json::from_slice(&std::fs::read(events).expect("events")).expect("json");
    let events = events["events"].as_array().expect("events").clone();
    let truth: Value = serde_json::from_slice(&std::fs::read(truth).expect("truth")).expect("json");
    let truth = truth["jobs"].as_array().expect("jobs").clone();
    assert_eq!(truth.len(), events.len(), "the oracle covers every push");

    let rate: f64 = std::env::var("PREDICTBED_RATE").ok().and_then(|r| r.parse().ok()).unwrap_or(A1_RATE);
    // Each shard's vCPU: the machine's, split between the shards running on it.
    let shard_vcpu: f64 = std::env::var("PREDICTBED_SHARD_VCPU").ok().and_then(|r| r.parse().ok()).unwrap_or(4.0);
    let n = events.len();
    let lead_from = (n as f64 * LEAD_AT) as usize;
    let lead_to = lead_from + (LEAD_FOR_S * rate) as usize;
    let done: Arc<Mutex<Vec<Done>>> = Arc::default();
    let mut rows: BTreeMap<String, (PathSet, u64, u64)> = BTreeMap::new();
    // Per push: each overlapping ref with the verdict it has without a run, and whether the site led.
    type Planned = (Vec<(String, Option<Verdict>)>, bool);
    let mut planned: Vec<Planned> = Vec::with_capacity(n);
    let mut overlap_mismatch = Vec::new();
    // Every 100 ms, the predictor merge-trees running under each shard server (`PREDICTBED_PIDS`, comma-separated, in
    // shard order): the slot cap is what holds PREDICT_CPU, since each merge-tree is one single-threaded process.
    let pids: Vec<u32> =
        std::env::var("PREDICTBED_PIDS").unwrap_or_default().split(',').filter_map(|p| p.parse().ok()).collect();
    // Hosted shards (`tests/am4/hosted/predict`): each url is `<script>/s/<k>`, every call carries
    // `PREDICTBED_TOKEN`, and the sampler reads `<url>/procs` once a second instead of `/proc`.
    let token = std::env::var("PREDICTBED_TOKEN").ok();
    let auth = token.as_ref().map(|t| format!("Bearer {t}")).unwrap_or_default();
    // A named user agent: workers.dev answers a default client 403 (Cloudflare error 1010) on the hosted row.
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(300))
        .max_idle_connections(64)
        .user_agent("graftyard-predictbed/1 (curl-compatible)")
        .build();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler = {
        let (pids, stop, urls, agent, auth) =
            (pids.clone(), stop.clone(), shards.to_vec(), agent.clone(), auth.clone());
        let remote = token.is_some();
        std::thread::spawn(move || {
            let mut samples: Vec<Vec<u32>> = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) && (remote || !pids.is_empty()) {
                if remote {
                    let n = urls
                        .iter()
                        .map(|u| {
                            agent
                                .get(&format!("{u}/procs"))
                                .set("authorization", &auth)
                                .call()
                                .ok()
                                .and_then(|r| r.into_json::<Value>().ok())
                                .and_then(|v| v["n"].as_u64())
                                .unwrap_or(0) as u32
                        })
                        .collect();
                    samples.push(n);
                    std::thread::sleep(Duration::from_millis(1000));
                } else {
                    samples.push(running(&pids));
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            samples
        })
    };
    let t0 = Instant::now();
    let mut next_report = Duration::from_secs(60);
    let mut handles = Vec::new();
    for (i, e) in events.iter().enumerate() {
        let t = e["t"].as_u64().expect("t");
        rows.retain(|_, (_, _, merged)| *merged > t);
        let job = path_set(e);
        let ov = predict::overlaps(
            &job,
            rows.values().map(|(p, _, _)| p),
            |_| Class::Other,
            |p| rows.get(p.refname.display().trim_start_matches("refs/heads/")).map_or(0, |r| r.1),
        );
        // The oracle's overlapping refs are the bed's, ref for ref.
        let mut mine: Vec<String> = ov.iter().map(|o| o.refname.display()).collect();
        let mut theirs: Vec<String> = truth[i]["others"]
            .as_array()
            .expect("others")
            .iter()
            .map(|o| refname(o["ref"].as_str().expect("ref")).display())
            .collect();
        mine.sort();
        theirs.sort();
        if mine != theirs {
            overlap_mismatch.push(json!({ "i": i, "bed": mine, "oracle": theirs }));
        }
        let leading = (lead_from..lead_to).contains(&i);
        let plan = predict::plan(ov, leading);
        planned.push((plan.with.iter().map(|(r, _, v)| (r.display(), v.clone())).collect(), leading));
        rows.insert(
            e["ref"].as_str().expect("ref").to_owned(),
            (job.clone(), i as u64, e["merged"].as_u64().expect("merged")),
        );
        if plan.run.is_empty() {
            continue;
        }
        // Push i goes out at i / rate seconds. Once a minute, what has come back: the row's first gate reads it.
        let due = Duration::from_secs_f64(i as f64 / rate);
        if t0.elapsed() >= next_report {
            next_report += Duration::from_secs(60);
            let d = done.lock().expect("lock");
            let mut ms: Vec<f64> = d.iter().map(|x| x.took_ms).collect();
            ms.sort_by(f64::total_cmp);
            let p95 = ms.get(ms.len() * 95 / 100).copied().unwrap_or(0.0);
            let conflicts =
                d.iter().flat_map(|x| &x.verdicts).filter(|(_, v)| matches!(v, Verdict::Conflict { .. })).count();
            eprintln!(
                "progress t={:.0}s push {i}/{n} jobs back {} errors {} late {} conflicts {conflicts} p95 {:.0} ms",
                t0.elapsed().as_secs_f64(),
                d.len(),
                d.iter().filter(|x| x.error.is_some()).count(),
                d.iter().filter(|x| x.late > 0).count(),
                p95
            );
        }
        if let Some(wait) = due.checked_sub(t0.elapsed()) {
            std::thread::sleep(wait);
        }
        let pick = shards
            .iter()
            .enumerate()
            .max_by_key(|(s, _)| graftyard_git::shard::weight(&job.head.0, *s as u16))
            .map(|(_, u)| u.clone())
            .expect("a shard");
        let body = PredictRequest::new(oid(&e["base"]), job.head, &plan.run);
        let (agent, done, plan, auth) = (agent.clone(), done.clone(), plan.clone(), auth.clone());
        handles.push(std::thread::spawn(move || {
            let sent = Instant::now();
            let r = agent
                .post(&format!("{pick}/predict?net=1"))
                .set("authorization", &auth)
                .send_json(serde_json::to_value(&body).expect("json"));
            let took_ms = sent.elapsed().as_secs_f64() * 1e3;
            let (answer, cpu_ms, late, error) = match r {
                Ok(r) => {
                    let v: Value = r.into_json().expect("json");
                    let a: PredictAnswer = serde_json::from_value(v.clone()).expect("an answer");
                    (Some(a.verdicts()), v["cpuMs"].as_f64().unwrap_or(0.0), a.late, None)
                }
                Err(e) => (None, 0.0, 0, Some(e.to_string())),
            };
            let verdicts = plan.verdicts(answer.as_deref()).into_iter().map(|(r, _, v)| (r.display(), v)).collect();
            done.lock().expect("lock").push(Done {
                i,
                at: t0.elapsed().as_secs_f64(),
                took_ms,
                cpu_ms,
                late,
                verdicts,
                error,
            });
        }));
    }
    for h in handles {
        h.join().expect("a job thread");
    }
    let wall = t0.elapsed().as_secs_f64();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let samples = sampler.join().expect("the sampler");
    // Per shard: the most merge-trees at once, the mean, and the busiest 60 s window's mean, as shares of its vCPU.
    let busy = |i: usize| -> (u32, f64, f64) {
        let v: Vec<u32> = samples.iter().map(|s| s[i]).collect();
        let max = v.iter().copied().max().unwrap_or(0);
        let mean = v.iter().map(|x| f64::from(*x)).sum::<f64>() / v.len().max(1) as f64;
        let w = (if token.is_some() { 60 } else { 600 }).min(v.len().max(1));
        let worst = v.windows(w).map(|x| x.iter().map(|y| f64::from(*y)).sum::<f64>() / w as f64).fold(0.0, f64::max);
        (max, mean, worst)
    };
    let done = std::mem::take(&mut *done.lock().expect("lock"));
    let by_i: HashMap<usize, &Done> = done.iter().map(|d| (d.i, d)).collect();

    // Score every overlapping pair against queue truth.
    let mut truth_conflicts = 0;
    let mut found = 0;
    let mut missed = Vec::new();
    let mut false_conflicts = 0;
    let mut pairs_run = 0;
    let mut wrong = 0;
    let mut late_stale = 0;
    let mut missed_late = 0;
    let mut lead_truth_conflicts = 0;
    let mut lead_pairs_sent = 0;
    let mut stale_past_cap = 0;
    for (i, (with, leading)) in planned.iter().enumerate() {
        let tr: HashMap<String, String> = truth[i]["others"]
            .as_array()
            .expect("others")
            .iter()
            .map(|o| (refname(o["ref"].as_str().unwrap()).display(), o["truth"].as_str().unwrap().to_owned()))
            .collect();
        let got: HashMap<&str, &Verdict> =
            by_i.get(&i).map(|d| d.verdicts.iter().map(|(r, v)| (r.as_str(), v)).collect()).unwrap_or_default();
        for (r, pre) in with {
            let t = tr.get(r).map_or("none", String::as_str);
            if *leading {
                lead_truth_conflicts += usize::from(t == "Conflict");
                lead_pairs_sent += usize::from(got.contains_key(r.as_str()));
                continue;
            }
            let v = match pre {
                Some(v) => {
                    stale_past_cap += usize::from(*v == Verdict::Stale);
                    v.clone()
                }
                None => {
                    pairs_run += 1;
                    (*got.get(r.as_str()).unwrap_or(&&Verdict::Stale)).clone()
                }
            };
            let conflict = matches!(v, Verdict::Conflict { .. });
            if t == "Conflict" {
                truth_conflicts += 1;
                if conflict {
                    found += 1;
                } else {
                    missed.push(json!({ "i": i, "ref": r, "verdict": v.as_str() }));
                }
            } else if conflict {
                false_conflicts += 1;
            }
            if pre.is_none() {
                let want = match t {
                    "Conflict" => "conflict",
                    "Clean" => "clean",
                    _ => "stale",
                };
                // A `stale` the container gave a pair it shed past PREDICT_WAIT_MS is late, not wrong: the verdict
                // never ran. Every other disagreement is a wrong answer.
                let shed = v == Verdict::Stale && by_i.get(&i).is_some_and(|d| d.late > 0 || d.error.is_some());
                if v.as_str() != want {
                    if shed {
                        late_stale += 1;
                    } else {
                        wrong += 1;
                    }
                }
                if t == "Conflict" && shed {
                    missed_late += 1;
                }
            }
        }
    }
    let mut lat: Vec<f64> = done.iter().filter(|d| !(lead_from..lead_to).contains(&d.i)).map(|d| d.took_ms).collect();
    lat.sort_by(f64::total_cmp);
    let pct = |p: f64| lat.get(((lat.len() as f64 * p) as usize).min(lat.len().saturating_sub(1))).copied();
    // CPU: every job's own git CPU, by the minute it ended, against the shards' vCPU.
    let site_vcpu = shard_vcpu * shards.len() as f64;
    let mut per_min: BTreeMap<u64, f64> = BTreeMap::new();
    for d in &done {
        *per_min.entry((d.at / 60.0) as u64).or_default() += d.cpu_ms / 1e3;
    }
    let cpu_total: f64 = done.iter().map(|d| d.cpu_ms).sum::<f64>() / 1e3;
    let worst_min = per_min.values().fold(0.0f64, |a, b| a.max(*b)) / 60.0 / site_vcpu;
    let summary = json!({
        "pushes": n,
        "rate": rate,
        "jobsSent": done.len(),
        "errors": done.iter().filter(|d| d.error.is_some()).count(),
        "firstErrors": done.iter().filter_map(|d| d.error.clone()).take(3).collect::<Vec<_>>(),
        "overlapMismatch": overlap_mismatch.len(),
        "overlapMismatchFirst": overlap_mismatch.iter().take(3).collect::<Vec<_>>(),
        "truthConflicts": truth_conflicts,
        "found": found,
        "missed": missed,
        "falseConflicts": false_conflicts,
        "pairsRun": pairs_run,
        "verdictsNotTruth": wrong,
        "lateStale": late_stale,
        "missedLate": missed_late,
        "jobsLate": done.iter().filter(|d| d.late > 0).count(),
        "stalePastCap": stale_past_cap,
        "pushToVerdictMs": { "p50": pct(0.5), "p95": pct(0.95), "max": lat.last() },
        "leading": { "pushes": lead_to - lead_from, "pairsSent": lead_pairs_sent, "truthConflictsStale": lead_truth_conflicts },
        "slots": (0..samples.first().map_or(0, Vec::len)).map(|i| { let (max, mean, worst) = busy(i);
            json!({ "maxAtOnce": max, "meanShare": mean / shard_vcpu, "worst60sShare": worst / shard_vcpu }) }).collect::<Vec<_>>(),
        "samples": samples.len(),
        "cpu": { "gitCpuS": cpu_total, "wallS": wall, "siteVcpu": site_vcpu, "shareOfSite": cpu_total / wall / site_vcpu, "worstMinuteShare": worst_min },
    });
    println!("{}", serde_json::to_string_pretty(&summary).expect("json"));
    let raw: Vec<Value> = done
        .iter()
        .map(|d| {
            json!({ "i": d.i, "at": d.at, "ms": d.took_ms, "cpuMs": d.cpu_ms, "error": d.error,
            "verdicts": d.verdicts.iter().map(|(r, v)| json!([r, v.as_str()])).collect::<Vec<_>>() })
        })
        .collect();
    std::fs::write(out, serde_json::to_vec(&json!({ "summary": summary, "jobs": raw })).expect("json")).expect("write");
}
