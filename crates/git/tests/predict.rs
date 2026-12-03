//! AM4-WP1's pure half of the conflict predictor (`graftyard_git::predict`): which overlapping refs a job runs, in
//! which order and how many, which it answers without a run, where the predictor runs and when it pauses. The
//! container half runs real git (`containers/git/server/predict_test.go`), and the replay is
//! `tests/am4/predictbed`.

use graftyard_git::agent::PathSet;
use graftyard_git::issues::IssueNumber;
use graftyard_git::predict::{Class, PREDICT_PAIRS, PredictAnswer, Verdict, overlaps, paused, plan, predictor_site};
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_types::{DbId, NetworkId, PlacementName, PlacementRecord, SiteId, Timestamp};

fn rf(s: &str) -> RefName {
    RefName::parse(format!("refs/heads/{s}").as_bytes()).unwrap()
}

fn row(r: &str, paths: &[&str], planned: &[&str], pr: Option<u32>, n: u8) -> PathSet {
    PathSet {
        refname: rf(r),
        pr: pr.map(IssueNumber),
        head: ObjectId([n; 20]),
        merge_base: None,
        paths: paths.iter().map(|p| (*p).into()).collect(),
        planned: planned.iter().map(|p| (*p).into()).collect(),
        truncated: paths.iter().any(|p| p.ends_with('/')),
    }
}

fn names(v: &[(RefName, ObjectId)]) -> Vec<String> {
    v.iter().map(|(r, _)| r.display().trim_start_matches("refs/heads/").to_owned()).collect()
}

/// Overlap is the `PathGlob` rule over pushed and planned paths, with a truncated directory covering what is under it;
/// the job's own ref is never its own overlap; and only a pushed-on-pushed overlap runs `merge-tree`.
#[test]
fn only_overlapping_refs_count_and_planned_only_ones_answer_path_overlap() {
    let job = row("me", &["pkg/auth/session.go", "docs/a.md"], &[], None, 1);
    let rows = [
        row("me", &["pkg/auth/session.go"], &[], None, 1),
        row("same-file", &["pkg/auth/session.go"], &[], Some(4), 2),
        row("dir", &["pkg/"], &[], None, 3),
        row("leased", &["web/x.ts"], &["pkg/auth/**"], None, 4),
        row("apart", &["web/y.ts"], &[], None, 5),
        row("near", &["pkg/auth/session.go.bak"], &[], None, 6),
    ];
    let ov = overlaps(&job, &rows, |_| Class::Other, |_| 0);
    let mut got: Vec<_> = ov.iter().map(|o| (o.refname.display(), o.pushed)).collect();
    got.sort();
    assert_eq!(
        got,
        [("refs/heads/dir".into(), true), ("refs/heads/leased".into(), false), ("refs/heads/same-file".into(), true)]
    );
    let p = plan(ov, false);
    assert_eq!(names(&p.run).len(), 2);
    let leased = p.with.iter().find(|(r, _, _)| r == &rf("leased")).unwrap();
    assert_eq!(leased.2, Some(Verdict::PathOverlap), "nothing pushed there for merge-tree to see");
    assert_eq!(p.with.iter().find(|(r, _, _)| r == &rf("same-file")).unwrap().1, Some(IssueNumber(4)));
}

/// The order within the cap: approved, queued, or human-requested PRs first; then most shared paths; then the most
/// recent push. Past PREDICT_PAIRS a ref is Stale, and `verdicts` puts each answer on the ref that ran it.
#[test]
fn the_cap_keeps_priority_then_shared_paths_then_recency() {
    let job = row("me", &["a", "b", "c"], &[], None, 0);
    let mut rows = vec![
        // Shares one path, but its PR is queued: first.
        row("queued", &["a"], &[], Some(9), 1),
        // Shares three paths: first of the rest.
        row("three", &["a", "b", "c"], &[], None, 2),
    ];
    // Ten refs sharing one path each, pushed at increasing indexes; the most recent of them win the last slots.
    for i in 0..10u8 {
        rows.push(row(&format!("one{i}"), &["b"], &[], None, 10 + i));
    }
    let class = |p: &PathSet| if p.pr == Some(IssueNumber(9)) { Class::Ahead } else { Class::Other };
    let at = |p: &PathSet| u64::from(p.head.0[0]);
    let p = plan(overlaps(&job, &rows, class, at), false);
    assert_eq!(p.run.len(), PREDICT_PAIRS);
    assert_eq!(names(&p.run), ["queued", "three", "one9", "one8", "one7", "one6", "one5", "one4"]);
    let stale: Vec<_> =
        p.with.iter().filter(|(_, _, v)| *v == Some(Verdict::Stale)).map(|(r, _, _)| r.display()).collect();
    assert_eq!(stale.len(), 4, "the four oldest of the ten: {stale:?}");
    assert!(stale.contains(&rf("one0").display()) && stale.contains(&rf("one3").display()));

    // Answers land on the refs that ran, in run order; one the container did not answer is Stale.
    let conflict = Verdict::Conflict { files: ["b".into()].into_iter().collect() };
    let answers = [Verdict::Clean, conflict.clone(), Verdict::Clean];
    let v = p.verdicts(Some(&answers));
    let of = |r: &str| v.iter().find(|(x, _, _)| x == &rf(r)).unwrap().2.clone();
    assert_eq!(of("queued"), Verdict::Clean);
    assert_eq!(of("three"), conflict);
    assert_eq!(of("one9"), Verdict::Clean);
    assert_eq!(of("one8"), Verdict::Stale, "past the answers");
    assert_eq!(of("one0"), Verdict::Stale, "past the cap");
    assert_eq!(Verdict::worst(v.iter().map(|(_, _, v)| v)), conflict);
}

/// While the predictor's site leads, nothing runs and every pushed overlap is Stale; a planned-only overlap still
/// answers PathOverlap, because it never needed a run.
#[test]
fn a_paused_job_runs_nothing() {
    let job = row("me", &["a"], &[], None, 0);
    let rows = [row("x", &["a"], &[], None, 1), row("y", &["z"], &["a"], None, 2)];
    let p = plan(overlaps(&job, &rows, |_| Class::Other, |_| 0), true);
    assert!(p.run.is_empty());
    let v = p.verdicts(None);
    assert_eq!(v.iter().map(|(_, _, v)| v.as_str()).collect::<Vec<_>>(), ["stale", "path_overlap"]);
}

fn record(name: PlacementName, sites: &[u8], home: u8) -> PlacementRecord {
    PlacementRecord {
        name,
        sites: sites.iter().map(|s| SiteId(*s)).collect(),
        home: SiteId(home),
        generation: 1,
        moving_from: None,
        at: Timestamp(0),
    }
}

/// The predictor runs on the network's second warm site, pauses only while that site leads, and never runs on a
/// `Solo` install.
#[test]
fn the_predictor_sits_on_the_second_warm_site_and_pauses_while_it_leads() {
    let rec = record(PlacementName::Tri, &[0, 1, 2], 0);
    for n in 1..50 {
        let net = NetworkId(DbId(n));
        let [home, second] = graftyard_git::warm_sites(net, rec.home, &rec.sites);
        let p = predictor_site(net, &rec);
        assert_eq!(p, Some(second));
        assert_ne!(p, Some(home), "never the home");
        assert!(!paused(p, home));
        assert!(paused(p, second), "its site leads");
        let third = rec.sites.iter().copied().find(|s| *s != home && *s != second).unwrap();
        assert!(!paused(p, third));
    }
    let solo = record(PlacementName::Solo, &[5], 5);
    assert_eq!(predictor_site(NetworkId(DbId(7)), &solo), None);
    assert!(paused(None, SiteId(5)));
}

/// The container's answer, as `ShardHost::predict` reads it: files capped at 8, anything unknown Stale.
#[test]
fn container_answers_map_to_verdicts() {
    let a: PredictAnswer = serde_json::from_value(serde_json::json!({
        "verdicts": [
            { "verdict": "clean" },
            { "verdict": "conflict", "files": ["a", "b", "c", "d", "e", "f", "g", "h", "i"] },
            { "verdict": "stale" },
            { "verdict": "err" }
        ],
        "cpuMs": 12.5, "pairs": 2, "late": 0, "slots": 2
    }))
    .unwrap();
    let v = a.verdicts();
    assert_eq!(v[0], Verdict::Clean);
    assert!(matches!(&v[1], Verdict::Conflict { files } if files.len() == 8 && &*files[7] == "h"));
    assert_eq!(v[2], Verdict::Stale);
    assert_eq!(v[3], Verdict::Stale);
}
