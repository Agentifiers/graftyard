//! AM4-WP2's gate rows on real members (`build/BUILD-PLAN.md`, AM4-WP2; `design/AGENT-LAYER.md`, "Overlaps and
//! prediction"): the `Insights` consumer's jobs come only from its cursor (LF-15), `POST .../insights` commits one
//! `InsightVerdict` entry per changed result with its check runs and labels and none for a repeat or a moved head
//! (LF-14), and clusters name and label pull requests by their lowest number as they close (LF-16).

mod common;

use common::*;
use graftyard_git::insights::{
    self, CHECK_OVERLAP, CHECK_PROVENANCE, InsightCheck, InsightJob, InsightPut, InsightVerdict, REPO_FORMAT_INSIGHTS,
};
use graftyard_git::predict::Verdict;
use graftyard_raft::EntryBody;

const INSIGHTS: AppId = AppId(DbId(8));

fn world() -> World {
    let mut w = World::new();
    register_own(&mut w, INSIGHTS, insights::INSIGHTS_SLUG);
    register_own(&mut w, RUN, "graftyard-agent");
    w.flag(AgentApp { app: RUN, kind: AgentKind::GraftyardRun, confine: None });
    w.flag(claude_row());
    // `graftyard-insights` is installed on the repository with exactly its manifest's permissions.
    let mut c = claims(INSIGHTS);
    c.permissions = PermissionSet(
        [
            ("checks", Access::Write),
            ("issues", Access::Write),
            ("pull_requests", Access::Read),
            ("metadata", Access::Read),
        ]
        .iter()
        .map(|(n, a)| (Box::from(*n), *a))
        .collect(),
    );
    let row = InstallationRow { app: INSIGHTS, repos: c.repos.clone(), permissions: c.permissions.clone() };
    w.ident.owner.apply(&AuthzEvent::Installation { id: c.installation, row: Some(row), not_before: Timestamp(0) });
    w
}

fn insights_app() -> Principal {
    let mut c = claims(INSIGHTS);
    c.permissions = PermissionSet(
        [("checks", Access::Write), ("issues", Access::Write), ("pull_requests", Access::Read)]
            .iter()
            .map(|(n, a)| (Box::from(*n), *a))
            .collect(),
    );
    Principal::installation(&c)
}

/// The leader's applied fold, without a `fresh` read: what the consumer reads the committed log against.
fn leader_fold(w: &World) -> RepoFold {
    w.repo.members[w.repo.leader().0 as usize].group_fold().fold.clone()
}

/// An agent push to `branch` touching `paths`, marked 32.14 so it writes `PathSet`, across the member wire.
fn agent_push(w: &mut World, branch: &str, head: u32, paths: &[&str]) -> ObjectId {
    let old = tiers::get_rec(&*leader_fold(w).core, "ref", &[tiers::ref_key(&name(branch))]);
    let new = oid(head);
    let mut p = push(app(CLAUDE), vec![up(branch, old, Some(new))], paths);
    p.leases = true;
    let p = graftyard_git::repo::Push::from_wire(&p.to_wire()).expect("crosses the member wire");
    push_through(w, RepoCmd::Push(p));
    new
}

/// Commits `c`, re-sending it under the same request id while a leader change ends its ticket, as the edge does.
fn push_through(w: &mut World, c: RepoCmd) {
    let rid = w.rid();
    for _ in 0..5 {
        let (l, now) = (w.repo.leader(), w.now);
        let ticket = w.repo.on(l, now, |m, t| m.commit(t, rid, c.clone())).expect("admitted").ticket;
        w.settle();
        let r = w.repo.resolutions.iter().rev().find_map(|r| match r {
            Resolution::Ticket { ticket: t, result } if *t == ticket => Some(result.clone()),
            _ => None,
        });
        match r {
            Some(Ok(_)) => return,
            Some(Err(CommitError::NotLeader(_))) => continue,
            other => panic!("the push did not commit: {other:?}"),
        }
    }
    panic!("no leader kept the push");
}

fn put(w: &mut World, row: InsightVerdict, agent: Option<&str>) -> RepoOutcome {
    let op = IssueOp::PutInsight(Box::new(InsightPut { row, agent: agent.map(Into::into) }));
    let c = IssueCall::new(op, insights_app(), RequestId(Ulid(0)), serde_json::Value::Null);
    let c: IssueCall = serde_json::from_value(serde_json::to_value(&c).unwrap()).expect("crosses the member wire");
    assert_eq!(c.format(), REPO_FORMAT_INSIGHTS);
    w.commit(RepoCmd::Issue(Box::new(c)))
}

fn rf(s: &str) -> RefName {
    name(&format!("refs/heads/{s}"))
}

fn row(branch: &str, head: ObjectId, with: Vec<(RefName, Option<IssueNumber>, Verdict)>) -> InsightVerdict {
    InsightVerdict {
        refname: rf(branch),
        head,
        pr: None,
        checks: [
            InsightCheck::Overlap { with, same_issue: SmallVec::new() },
            InsightCheck::Provenance { sessions: vec![] },
        ],
        cluster: None,
    }
}

/// Every committed entry of the leader's log after `from`, with its events.
fn entries_after(w: &World, from: u64) -> Vec<(u64, Vec<RepoEvent>)> {
    let l = w.repo.leader();
    w.repo.members[l.0 as usize]
        .log()
        .iter()
        .filter(|e| e.index.0 > from)
        .filter_map(|e| match &e.body {
            EntryBody::Events(evs) => Some((e.index.0, evs.clone())),
            _ => None,
        })
        .collect()
}

fn last_index(w: &World) -> u64 {
    let l = w.repo.leader();
    w.repo.members[l.0 as usize].log().last().unwrap().index.0
}

fn labels_on(w: &mut World, n: u32) -> Vec<String> {
    let f = w.fold();
    let mut out: Vec<String> = f
        .meta
        .prefix("issue_label", &[tiers::n_key(IssueNumber(n))])
        .into_iter()
        .filter_map(|(k, _)| match k.get(1) {
            Some(graftyard_fold::Val::Int(id)) => {
                tiers::get_rec::<tiers::LabelRow>(&*f.meta, "label", &[tiers::int(*id)]).map(|r| r.name.0.to_string())
            }
            _ => None,
        })
        .collect();
    out.sort();
    out
}

fn check_runs(w: &mut World, sha: ObjectId) -> Vec<(String, u64)> {
    let f = w.fold();
    f.meta
        .prefix("check_run", &[tiers::sha_key(&sha)])
        .into_iter()
        .filter_map(|(k, _)| tiers::get_rec::<tiers::Timed<CheckRunUpdate>>(&*f.meta, "check_run", &k))
        .map(|t| (t.rec.name.to_string(), t.rec.version))
        .collect()
}

// ---- LF-14 ----

/// LF-14: A5's two agents on one file, every job's put delivered twice, then a stale put after a newer push. One
/// `InsightVerdict` entry per changed result, none for a repeat, 409 for the stale head, one check run per changed
/// check, and every feed `verdict` event at an `InsightVerdict` index.
#[test]
fn lf14_repeats_add_nothing_a_moved_head_is_refused_and_verdicts_sit_at_their_rows() {
    let mut w = world();
    let from = last_index(&w);
    let x1 = agent_push(&mut w, "refs/heads/claude/x", 100, &["pkg/auth/session.go"]);
    let y1 = agent_push(&mut w, "refs/heads/claude/y", 200, &["pkg/auth/session.go", "pkg/auth/token.go"]);
    let conflict = Verdict::Conflict { files: smallvec!["pkg/auth/session.go".into()] };

    // Y's job: a conflict with X. Delivered twice: the second commits nothing and still answers success.
    let ry = row("claude/y", y1, vec![(rf("claude/x"), None, conflict.clone())]);
    let first = put(&mut w, ry.clone(), None);
    assert!(matches!(first, Ok(RepoOut::Issue(ref c)) if c.out == IssueOut::Created), "{first:?}");
    let at_first = last_index(&w);
    let again = put(&mut w, ry.clone(), None);
    assert!(matches!(again, Ok(RepoOut::Issue(ref c)) if c.out == IssueOut::Done), "a repeat is 200: {again:?}");
    assert_eq!(check_runs(&mut w, y1).len(), 2, "one run per check on the head, none for the repeat");
    // Each run names its ref, which is how `graft-controller` finds the task a `check_run` delivery is about (F146).
    let f = w.fold();
    let ext: Vec<_> = f
        .meta
        .prefix("check_run", &[tiers::sha_key(&y1)])
        .into_iter()
        .filter_map(|(k, _)| tiers::get_rec::<tiers::Timed<CheckRunUpdate>>(&*f.meta, "check_run", &k))
        .map(|t| t.rec.external_id)
        .collect();
    assert_eq!(ext, [Some("refs/heads/claude/y".into()), Some("refs/heads/claude/y".into())]);

    // X's job, twice, then a changed provenance only: one more run, the provenance one.
    let rx = row("claude/x", x1, vec![(rf("claude/y"), None, conflict.clone())]);
    put(&mut w, rx.clone(), None).unwrap();
    put(&mut w, rx.clone(), None).unwrap();
    let mut rx2 = rx.clone();
    rx2.checks[1] = InsightCheck::Provenance {
        sessions: vec![graftyard_git::agent::Source::Claimed {
            key: graftyard_git::agent::TrailerKey::AmpThreadId,
            value: "T-1".into(),
        }],
    };
    put(&mut w, rx2.clone(), None).unwrap();
    let mut runs = check_runs(&mut w, x1);
    runs.sort();
    assert_eq!(
        runs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        [CHECK_OVERLAP, CHECK_PROVENANCE, CHECK_PROVENANCE],
        "the changed provenance writes one more run; the unchanged overlap none"
    );

    // X pushes again; the job computed for its old head arrives late: 409, and nothing is written.
    let x2 = agent_push(&mut w, "refs/heads/claude/x", 101, &["pkg/auth/session.go"]);
    let before = last_index(&w);
    let stale = put(&mut w, rx2.clone(), None);
    assert!(matches!(stale, Err(RepoErr::Issue { err: IssueErr::HeadMoved, .. })), "{stale:?}");
    let after = entries_after(&w, before);
    assert!(
        after
            .iter()
            .all(|(_, evs)| !evs.iter().any(|e| matches!(e, RepoEvent::InsightVerdict(_) | RepoEvent::CheckRun(_)))),
        "a refused put writes no row and no check run: {after:?}"
    );
    assert_eq!(insights::insight(&*w.fold().core, &rf("claude/x")).unwrap().head, x1, "the row keeps the old head");
    let rx3 = row("claude/x", x2, vec![(rf("claude/y"), None, Verdict::Clean)]);
    put(&mut w, rx3, None).unwrap();

    // One `InsightVerdict` entry per changed result: Y once, X three times (first, provenance, new head).
    let es = entries_after(&w, from);
    let rows: Vec<u64> = es
        .iter()
        .filter(|(_, evs)| evs.iter().any(|e| matches!(e, RepoEvent::InsightVerdict(_))))
        .map(|(i, _)| *i)
        .collect();
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows.contains(&at_first));
    // The feed's verdict events, through the same function a serving member runs, sit only at those indexes.
    let f = w.fold();
    let owner = w.ident.owner.clone();
    for (i, evs) in &es {
        let (core, meta): (&dyn graftyard_fold::Read, &dyn graftyard_fold::Read) = (&f.core, &f.meta);
        let out = graftyard_git::feed::events(REPO, &owner, (core, w.now), (core, meta, w.now), evs);
        let verdicts = out.iter().filter(|e| matches!(e, graftyard_git::feed::ActivityEvent::Verdict { .. })).count();
        assert_eq!(verdicts > 0, rows.contains(i), "entry {i}: a verdict event only at an InsightVerdict index");
    }

    // F208: a poll with `paths` wakes on a verdict only for a ref whose `PathSet` paths it overlaps. Z works apart, in
    // docs/. A serving member's ring, fed every entry as a member is, answers each poll.
    let z1 = agent_push(&mut w, "refs/heads/claude/z", 300, &["docs/readme.md"]);
    put(&mut w, row("claude/z", z1, vec![]), None).unwrap();
    let f = w.fold();
    let mut ring = graftyard_git::feed::Ring::default();
    let l = w.repo.leader();
    for e in w.repo.members[l.0 as usize].log().iter().filter(|e| e.index.0 > from) {
        let evs: &[RepoEvent] = match &e.body {
            EntryBody::Events(evs) => evs,
            _ => &[],
        };
        ring.feed(REPO, &owner, &f.core, &f.meta, (e.index, e.at, evs));
    }
    let verdict_refs = |filter: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = ring
            .past(graftyard_types::Index(from), filter)
            .into_iter()
            .filter_map(|(_, _, e)| match e {
                graftyard_git::feed::ActivityEvent::Verdict { refname, .. } => Some(refname.display().to_string()),
                _ => None,
            })
            .collect();
        v.dedup();
        v
    };
    let (x, y, z) = ("refs/heads/claude/x", "refs/heads/claude/y", "refs/heads/claude/z");
    assert_eq!(verdict_refs(&["pkg/auth/**"]), [y, x], "pkg/auth/** wakes on Y's and X's verdicts, not Z's");
    assert_eq!(verdict_refs(&["docs/**"]), [z], "docs/** wakes only on Z's");
    assert!(verdict_refs(&["web/**"]).is_empty(), "a filter no ref touches wakes on none");
    assert_eq!(verdict_refs(&[]), [y, x, z], "an unfiltered poll gets every verdict");
}

/// The row is only `graftyard-insights`': another App with `checks: write`, and a user, are refused.
#[test]
fn only_the_installs_insights_app_commits_a_row() {
    let mut w = world();
    let x = agent_push(&mut w, "refs/heads/claude/x", 100, &["a/b.rs"]);
    let op = |r| IssueOp::PutInsight(Box::new(InsightPut { row: r, agent: None }));
    for who in [app(PLAIN), user(OWNER)] {
        let mut c = IssueCall::new(op(row("claude/x", x, vec![])), who, RequestId(Ulid(0)), serde_json::Value::Null);
        c.agent = false;
        let got = w.commit(RepoCmd::Issue(Box::new(c)));
        assert!(matches!(got, Err(RepoErr::Issue { err: IssueErr::Forbidden, .. })), "{got:?}");
    }
    assert!(insights::insight(&*w.fold().core, &rf("claude/x")).is_none());
}

// ---- LF-15 ----

/// LF-15: 1,000 agent pushes across a leader change. Reading the committed log once from the cursor, as the
/// consumer does after any leader change, gives exactly one job per entry that writes or deletes a `PathSet` row, and
/// `apply` gives none: an entry's events never name a job, so a new leader cannot send a second.
#[test]
fn lf15_one_job_per_path_set_entry_across_a_leader_change() {
    let mut w = world();
    let from = last_index(&w);
    let mut leaders = std::collections::BTreeSet::new();
    for i in 0..1_000u32 {
        if i == 500 {
            // A leader change halfway, as L0-12's stall ends one (`lease_gates.rs`): the old leader is cut off, and once
            // the followers' promises lapse an edge's `suspect` report starts a campaign on one of them, which wins.
            // The jobs still come out once per entry, because they come from the committed log and nothing else.
            let old = w.repo.leader();
            let to = SITES.iter().copied().find(|s| *s != old).unwrap();
            w.repo.inbox.clear();
            w.now = Timestamp(w.now.0 + graftyard_raft::ELECTION_AFTER.as_millis() as u64 + 1_000);
            let now = w.now;
            w.repo.on(to, now, |m, t| m.suspect(t, graftyard_raft::Colo(1), old, m.term()));
            w.repo.deliver(now);
            assert_eq!(w.repo.leader(), to, "a follower took over");
            // `home` has recovered, so the new leader hands back to it during the pushes that follow: a second leader
            // change, which `push_through` rides by re-sending under the same request id.
            w.settle();
        }
        agent_push(&mut w, &format!("refs/heads/claude/r{}", i % 50), 10_000 + i, &[&format!("d{}/f.rs", i % 7)]);
        leaders.insert(w.repo.leader());
    }
    let f = leader_fold(&w);
    let mut jobs: Vec<(u64, InsightJob)> = Vec::new();
    let mut path_set_entries = 0;
    for (i, evs) in entries_after(&w, from) {
        path_set_entries += usize::from(evs.iter().any(|e| matches!(e, RepoEvent::PathSet(_))));
        jobs.extend(insights::jobs(REPO, &evs, &*f.core, &*f.meta).into_iter().map(|j| (i, j)));
    }
    assert!(leaders.len() >= 2, "the pushes ran under more than one leader: {leaders:?}");
    assert_eq!(path_set_entries, 1_000);
    assert_eq!(jobs.len(), 1_000, "one job per PathSet entry");
    let mut by_entry: Vec<u64> = jobs.iter().map(|(i, _)| *i).collect();
    by_entry.dedup();
    assert_eq!(by_entry.len(), 1_000, "no entry gives two jobs");
    // The jobs' heads are the pushes' in order.
    for (k, (_, j)) in jobs.iter().enumerate() {
        assert_eq!(j.head, Some(oid(10_000 + k as u32)));
    }
}

/// An entry that opens a pull request on a ref with a row gives a job; one that closes it gives a deleting job; one
/// that only touches an issue gives none. A consumer that reads the open only after the close committed gives the
/// deleting job alone, because the row the open would have written is already gone.
#[test]
fn opened_and_closed_pull_requests_give_jobs_and_other_entries_none() {
    let mut w = world();
    agent_push(&mut w, "refs/heads/claude/x", 100, &["a.rs"]);
    let start = last_index(&w);
    // Each step's entries against the tiers just after them, as a consumer that keeps up reads them.
    let mut got = Vec::new();
    let mut from = start;
    let mut step = |w: &mut World| {
        let f = leader_fold(w);
        for (_, evs) in entries_after(w, from) {
            got.extend(insights::jobs(REPO, &evs, &*f.core, &*f.meta).into_iter().map(|j| (j.refname, j.head)));
        }
        from = last_index(w);
    };
    let n = number(&open_pr(&mut w, app(CLAUDE), "refs/heads/claude/x", true));
    step(&mut w);
    w.commit(issue(user(OWNER), IssueOp::Close { n: IssueNumber(n) })).unwrap();
    step(&mut w);
    w.commit(issue(
        user(OWNER),
        IssueOp::OpenIssue { title: "t".into(), body: "".into(), labels: smallvec![], assignees: smallvec![] },
    ))
    .unwrap();
    step(&mut w);
    let x = rf("claude/x");
    assert_eq!(got, [(x.clone(), Some(oid(100))), (x.clone(), None)]);
    // A consumer behind by all three entries.
    let f = leader_fold(&w);
    let late: Vec<_> = entries_after(&w, start)
        .iter()
        .flat_map(|(_, evs)| insights::jobs(REPO, evs, &*f.core, &*f.meta))
        .map(|j| (j.refname, j.head))
        .collect();
    assert_eq!(late, [(x, None)]);
}

// ---- LF-16 ----

fn cluster_of(w: &mut World, branch: &str) -> Option<u32> {
    insights::insight(&*w.fold().core, &rf(branch)).and_then(|r| r.cluster).map(|n| n.0)
}

/// Every put one job makes after the given entry, committed in order, as the consumer does.
fn run_jobs(w: &mut World) {
    let f = w.fold();
    let rows = insights::path_sets(&*f.meta);
    let mut owns = Vec::new();
    for p in &rows {
        let job = InsightJob { repo: REPO, refname: p.refname.clone(), head: Some(p.head) };
        let j = insights::plan_job(&job, &*f.core, &*f.meta, true).unwrap();
        owns.push(insights::own_row(&j, None, &*f.core, &*f.meta));
    }
    // One job per ref, its own row first: each put sees the rows the earlier ones wrote.
    for own in owns {
        let f = w.fold();
        let slug = |a: AppId| (a == CLAUDE).then(|| "claude".to_owned());
        for p in insights::puts(REPO, Some(own.clone()), &*f.core, &*f.meta, slug) {
            put(w, p.row, p.agent.as_deref()).expect("commits");
        }
    }
    // A job for a deleted row re-posts only the rows whose cluster moved.
    let f = w.fold();
    for p in insights::puts(REPO, None, &*f.core, &*f.meta, |_| None) {
        put(w, p.row, p.agent.as_deref()).expect("commits");
    }
}

/// LF-16: pull requests 4, 7 and 9, where 4 overlaps 7, 7 overlaps 9, and 4 does not overlap 9. Close 4, then 7.
/// `overlap:4` on all three, then `overlap:7` on 7 and 9, then no `overlap:` label on 9; closed PRs keep theirs.
#[test]
fn lf16_clusters_take_the_lowest_number_and_labels_follow_as_prs_close() {
    let mut w = world();
    // Burn issue numbers so the three pull requests are 4, 7 and 9.
    let mut next = 1u32;
    let mut open = |w: &mut World, branch: &str, paths: &[&str], want: u32, head: u32| {
        while next < want {
            w.commit(issue(
                user(OWNER),
                IssueOp::OpenIssue { title: "x".into(), body: "".into(), labels: smallvec![], assignees: smallvec![] },
            ))
            .unwrap();
            next += 1;
        }
        agent_push(w, branch, head, paths);
        let n = number(&open_pr(w, app(CLAUDE), branch, true));
        assert_eq!(n, want);
        next += 1;
        // The next push carries the pull request into the row (`PathSet.pr`).
        agent_push(w, branch, head + 1, paths);
    };
    open(&mut w, "refs/heads/claude/a", &["a/x.rs", "shared/ab.rs"], 4, 400);
    open(&mut w, "refs/heads/claude/b", &["shared/ab.rs", "shared/bc.rs"], 7, 700);
    open(&mut w, "refs/heads/claude/c", &["shared/bc.rs", "c/z.rs"], 9, 900);
    run_jobs(&mut w);
    for (b, n) in [("claude/a", 4), ("claude/b", 7), ("claude/c", 9)] {
        assert_eq!(cluster_of(&mut w, b), Some(4), "{b}");
        assert!(labels_on(&mut w, n).contains(&"overlap:4".to_owned()), "#{n}: {:?}", labels_on(&mut w, n));
        assert!(labels_on(&mut w, n).contains(&"agent:claude".to_owned()), "#{n}");
    }

    w.commit(issue(user(OWNER), IssueOp::Close { n: IssueNumber(4) })).unwrap();
    run_jobs(&mut w);
    assert_eq!(labels_on(&mut w, 4).iter().filter(|l| l.starts_with("overlap:")).collect::<Vec<_>>(), ["overlap:4"]);
    for n in [7, 9] {
        let ov: Vec<String> = labels_on(&mut w, n).into_iter().filter(|l| l.starts_with("overlap:")).collect();
        assert_eq!(ov, ["overlap:7"], "#{n}");
    }

    w.commit(issue(user(OWNER), IssueOp::Close { n: IssueNumber(7) })).unwrap();
    run_jobs(&mut w);
    assert!(labels_on(&mut w, 7).contains(&"overlap:7".to_owned()), "a closed PR keeps its label");
    let nine: Vec<String> = labels_on(&mut w, 9).into_iter().filter(|l| l.starts_with("overlap:")).collect();
    assert!(nine.is_empty(), "9 is in no cluster: {nine:?}");
    assert_eq!(cluster_of(&mut w, "claude/c"), None);
    assert!(labels_on(&mut w, 9).contains(&"agent:claude".to_owned()), "agent: stays");
}

/// F207: a ref pushed before its pull request opened (A5's Y) gets `agent:<app>` from the job its pull request's open
/// gives. The consumer looks up only the Apps `agent_apps` names, as on the site; its `PathSet.pr` is still empty.
#[test]
fn a_pull_request_opened_after_its_push_gets_its_agent_label() {
    let mut w = world();
    agent_push(&mut w, "refs/heads/claude/x", 100, &["pkg/auth/session.go"]);
    let y = agent_push(&mut w, "refs/heads/claude/y", 200, &["pkg/auth/session.go"]);
    let before = last_index(&w);
    let n = number(&open_pr(&mut w, app(CLAUDE), "refs/heads/claude/y", true));
    let f = leader_fold(&w);
    let jobs: Vec<InsightJob> =
        entries_after(&w, before).iter().flat_map(|(_, evs)| insights::jobs(REPO, evs, &*f.core, &*f.meta)).collect();
    assert_eq!(jobs.iter().map(|j| (&j.refname, j.head)).collect::<Vec<_>>(), [(&rf("claude/y"), Some(y))]);
    let j = insights::plan_job(&jobs[0], &*f.core, &*f.meta, true).unwrap();
    assert_eq!(j.own.pr, None, "the row was written before the pull request opened");
    let own = insights::own_row(&j, None, &*f.core, &*f.meta);
    let looked_up = insights::agent_apps(REPO, Some(own.clone()), &*f.core, &*f.meta);
    let slug = |a: AppId| looked_up.contains(&a).then(|| "claude".to_owned());
    for p in insights::puts(REPO, Some(own), &*f.core, &*f.meta, slug) {
        put(&mut w, p.row, p.agent.as_deref()).expect("commits");
    }
    assert!(labels_on(&mut w, n).contains(&"agent:claude".to_owned()), "{:?}", labels_on(&mut w, n));
}

/// `clusters` against an independent all-pairs union-find, over random rows that mix literal and wildcard globs and
/// truncated directories: the bucketed pass must find the same components and names.
#[test]
fn bucketed_clusters_match_all_pairs() {
    let segs = ["a", "b", "c", "d"];
    let mut seed = 0x9e37_79b9u64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..300 {
        let k = 2 + rnd(9) as usize;
        let rows: Vec<graftyard_git::agent::PathSet> = (0..k)
            .map(|i| {
                let mut paths: Vec<Box<str>> = Vec::new();
                for _ in 0..1 + rnd(2) {
                    let a = segs[rnd(4) as usize];
                    let b = segs[rnd(4) as usize];
                    let p = match rnd(5) {
                        0 => format!("**/{b}.rs"),
                        1 => format!("{a}/"),
                        2 => format!("{a}/*"),
                        _ => format!("{a}/{b}.rs"),
                    };
                    paths.push(p.into());
                }
                graftyard_git::agent::PathSet {
                    refname: rf(&format!("r{i}")),
                    pr: (rnd(3) > 0).then(|| IssueNumber(1 + rnd(20) as u32)),
                    head: oid(i as u32),
                    merge_base: None,
                    truncated: paths.iter().any(|p| p.ends_with('/')),
                    paths,
                    planned: vec![],
                }
            })
            .collect();
        // The reference: every pair, then a fixed-point label propagation.
        let mut comp: Vec<usize> = (0..k).collect();
        loop {
            let mut changed = false;
            for i in 0..k {
                for j in 0..k {
                    if i != j && insights::overlap(&rows[i], &rows[j]) && comp[j] < comp[i] {
                        comp[i] = comp[j];
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let got = insights::clusters(&rows);
        for i in 0..k {
            let members: Vec<usize> = (0..k).filter(|j| comp[*j] == comp[i]).collect();
            let want = (members.len() >= 2).then(|| members.iter().filter_map(|j| rows[*j].pr).min()).flatten();
            assert_eq!(got[&rows[i].refname], want, "row {i} of {rows:?}");
        }
    }
}

/// AGENTS.md's rule for a new refusal: committed history replays through `decide` unchanged. Every follower verifies
/// the entries the leader committed, including the 409's absence and the label rows, and agrees on both tiers.
#[test]
fn followers_replay_the_committed_rows_to_the_same_folds() {
    let mut w = world();
    let x = agent_push(&mut w, "refs/heads/claude/x", 100, &["a/x.rs"]);
    let n = number(&open_pr(&mut w, app(CLAUDE), "refs/heads/claude/x", true));
    agent_push(&mut w, "refs/heads/claude/x", 101, &["a/x.rs"]);
    let _ = (x, n);
    let mut r = row("claude/x", oid(101), vec![]);
    r.cluster = Some(IssueNumber(n));
    put(&mut w, r, Some("claude")).unwrap();
    w.settle();
    let digests: Vec<_> = w
        .repo
        .members
        .iter()
        .map(|m| {
            let f = &m.group_fold().fold;
            (
                graftyard_fold::fold_digest(&*f.core, graftyard_types::Tier::Core),
                graftyard_fold::fold_digest(&*f.meta, graftyard_types::Tier::Metadata),
            )
        })
        .collect();
    assert!(digests.windows(2).all(|d| d[0] == d[1]), "every member folds the same");
}

// ---- LF-17 ----

/// The leader's records of a split, as its alarm makes them (`workers/site/src/split.rs`): `MetaSplit`, a committed
/// metadata snapshot, `MetaSeed` at it, `MetaDropped` once the child loaded, and `MetaSlim` in `slim` until the pass
/// is done. Returns the seed index.
fn split_parent(w: &mut World, slim: Format) -> graftyard_types::Index {
    use graftyard_git::key::R2Key;
    use graftyard_git::split::{ChildView, SplitEntry, SplitStep, plan};
    use graftyard_types::{Index, Tier};
    let step = |w: &mut World| {
        let f = leader_fold(w);
        plan(&*f.core, &f.meta, 8 << 30, 7 << 30, Some(&ChildView { seeded: true, loaded: true }))
    };
    let split = graftyard_git::split::REPO_FORMAT_SPLIT;
    w.record_in(split, vec![RepoEvent::Split(SplitEntry::MetaSplit { child: ChainId::RepoMeta(REPO) })]);
    let to = Index(last_index(w));
    let digest = Digest([5; 32]);
    let key = R2Key::Snapshot { chain: ChainId::Repo(REPO), tier: Tier::Metadata, from: Index(0), to, digest };
    let a = graftyard_git::pack::Archived {
        key: key.clone(),
        from: Index(0),
        to,
        from_at: Timestamp(0),
        to_at: w.now,
        digest,
    };
    w.record_in(split, vec![RepoEvent::Archived(a)]);
    assert_eq!(step(w), SplitStep::Seed { at: to, key: key.clone() }, "the seed is that snapshot");
    w.record_in(split, vec![RepoEvent::Split(SplitEntry::MetaSeed { at: to, key })]);
    w.record_in(split, vec![RepoEvent::Split(SplitEntry::MetaDropped { seed: to })]);
    let mut n = 0;
    while step(w) == SplitStep::Slim {
        w.record_in(slim, vec![RepoEvent::Split(SplitEntry::MetaSlim)]);
        n += 1;
        assert!(n < 100);
    }
    to
}

/// An agent push like `agent_push`, whose head commit claims the session `thread`, so the push writes its
/// `provenance` row.
fn claimed_push(w: &mut World, branch: &str, head: u32, paths: &[&str], thread: &str) -> ObjectId {
    let old = tiers::get_rec(&*leader_fold(w).core, "ref", &[tiers::ref_key(&name(branch))]);
    let new = oid(head);
    let mut p = push(app(CLAUDE), vec![up(branch, old, Some(new))], paths);
    p.leases = true;
    p.provenance = vec![agent::Provenance {
        commit: new,
        refname: name(branch),
        sources: smallvec![agent::Source::Claimed { key: agent::TrailerKey::AmpThreadId, value: thread.into() }],
    }];
    let p = graftyard_git::repo::Push::from_wire(&p.to_wire()).expect("crosses the member wire");
    push_through(w, RepoCmd::Push(p));
    new
}

/// What LF-17 compares across the split: every `path_set` and `provenance` row, every `InsightVerdict` row, each pull
/// request's labels, and each head's check runs.
#[derive(Debug, PartialEq)]
struct Seen {
    path_sets: Vec<graftyard_git::agent::PathSet>,
    provenance: Vec<(graftyard_fold::Key, Vec<graftyard_fold::Val>)>,
    rows: Vec<InsightVerdict>,
    labels: Vec<Vec<String>>,
    runs: Vec<Vec<(String, u64)>>,
}

fn seen(w: &mut World, prs: &[u32], heads: &[ObjectId]) -> Seen {
    let f = leader_fold(w);
    Seen {
        path_sets: insights::path_sets(&*f.meta),
        provenance: graftyard_fold::Read::prefix(&*f.meta, "provenance", &[]),
        rows: insights::insights(&*f.core),
        labels: prs.iter().map(|n| labels_on(w, *n)).collect(),
        runs: heads.iter().map(|h| check_runs(w, *h)).collect(),
    }
}

/// Three agents' pull requests in one cluster, with their verdict rows, check runs and labels, then a split of the
/// metadata tier recorded by the leader with `slim`. Returns the world, what LF-17 compares before the split, the
/// pull requests and heads, and the last index before the split.
fn clustered_then_split(slim: Format) -> (World, Seen, Vec<u32>, Vec<ObjectId>, u64) {
    let mut w = world();
    let mut prs = Vec::new();
    let mut heads = Vec::new();
    for (i, (b, paths)) in [
        ("refs/heads/claude/a", ["a/x.rs", "shared/ab.rs"]),
        ("refs/heads/claude/b", ["shared/ab.rs", "shared/bc.rs"]),
        ("refs/heads/claude/c", ["shared/bc.rs", "c/z.rs"]),
    ]
    .into_iter()
    .enumerate()
    {
        let base = 100 * (i as u32 + 1);
        claimed_push(&mut w, b, base, &paths, &format!("T-{i}"));
        prs.push(number(&open_pr(&mut w, app(CLAUDE), b, true)));
        heads.push(claimed_push(&mut w, b, base + 1, &paths, &format!("T-{i}")));
    }
    run_jobs(&mut w);
    let before = seen(&mut w, &prs, &heads);
    let low = prs[0];
    assert!(before.rows.iter().all(|r| r.cluster == Some(IssueNumber(low))), "{:?}", before.rows);
    assert!(prs.iter().all(|n| labels_on(&mut w, *n).contains(&format!("overlap:{low}"))));
    assert_eq!(before.path_sets.len(), 3);
    assert_eq!(before.provenance.len(), 6, "one row per pushed head");
    assert!(before.runs.iter().all(|r| r.len() == 2), "{:?}", before.runs);
    let last = last_index(&w);
    let seed = split_parent(&mut w, slim);
    assert!(seed.0 > last);
    (w, before, prs, heads, last)
}

/// LF-17: split the metadata tier of a repository with live `InsightVerdict` rows. On `REPO_FORMAT_SPLIT_KEEP` the
/// parent keeps every `path_set` and `provenance` row, so a job after the split plans and commits nothing new, the
/// verdict rows and their feed `Verdict` events stay where they were, the check runs and labels read the same, a new
/// agent's pull request joins the cluster, and every member folds the same. A 32.20 slim, as committed on graft-m1,
/// deletes those rows, which is what broke the consumer (F268).
#[test]
fn lf17_a_split_keeps_every_verdict_check_run_and_label() {
    let (mut w, before, prs, heads, last) = clustered_then_split(graftyard_git::split::REPO_FORMAT_SPLIT_KEEP);
    assert_eq!(seen(&mut w, &prs, &heads), before, "the split changed what insights read");
    // The pass ended on the split's own terms: every pre-seed issue body was slimmed.
    let f = leader_fold(&w);
    let slimmed = graftyard_fold::Read::prefix(&*f.meta, "issue", &[])
        .into_iter()
        .filter(|(_, c)| graftyard_git::split::slimmed("issue", c))
        .count();
    assert_eq!(slimmed, 3, "each pull request's body is the child's");

    // Every job again: each put is a repeat, so no verdict, check run or label entry commits.
    let at = last_index(&w);
    run_jobs(&mut w);
    let after = entries_after(&w, at);
    assert!(
        after
            .iter()
            .all(|(_, evs)| !evs.iter().any(|e| matches!(e, RepoEvent::InsightVerdict(_) | RepoEvent::CheckRun(_)))),
        "{after:?}"
    );
    assert_eq!(seen(&mut w, &prs, &heads), before);

    // The feed's verdict events, rendered by a serving member from the committed log, sit at the same indexes.
    let verdicts = |w: &mut World| -> Vec<u64> {
        let f = w.fold();
        let owner = w.ident.owner.clone();
        entries_after(w, 0)
            .into_iter()
            .filter(|(i, _)| *i <= last)
            .filter(|(_, evs)| {
                let (core, meta): (&dyn graftyard_fold::Read, &dyn graftyard_fold::Read) = (&f.core, &f.meta);
                graftyard_git::feed::events(REPO, &owner, (core, w.now), (core, meta, w.now), evs)
                    .iter()
                    .any(|e| matches!(e, graftyard_git::feed::ActivityEvent::Verdict { .. }))
            })
            .map(|(i, _)| i)
            .collect()
    };
    let feed = verdicts(&mut w);
    assert_eq!(feed.len(), 3, "one verdict entry per ref: {feed:?}");

    // A fourth agent overlapping c after the split: its job reads the kept rows and joins the cluster.
    claimed_push(&mut w, "refs/heads/claude/d", 900, &["c/z.rs"], "T-9");
    let d = number(&open_pr(&mut w, app(CLAUDE), "refs/heads/claude/d", true));
    claimed_push(&mut w, "refs/heads/claude/d", 901, &["c/z.rs"], "T-9");
    run_jobs(&mut w);
    assert_eq!(cluster_of(&mut w, "claude/d"), Some(prs[0]));
    assert!(labels_on(&mut w, d).contains(&format!("overlap:{}", prs[0])), "{:?}", labels_on(&mut w, d));
    let own = insights::insight(&*leader_fold(&w).core, &rf("claude/d")).unwrap();
    assert!(
        matches!(&own.checks[1], InsightCheck::Provenance { sessions } if sessions.len() == 1),
        "the post-split head's provenance is read: {:?}",
        own.checks
    );
    assert_eq!(verdicts(&mut w), feed, "earlier verdict events do not move");

    w.settle();
    let digests: Vec<_> = w
        .repo
        .members
        .iter()
        .map(|m| {
            let f = &m.group_fold().fold;
            (
                graftyard_fold::fold_digest(&*f.core, graftyard_types::Tier::Core),
                graftyard_fold::fold_digest(&*f.meta, graftyard_types::Tier::Metadata),
            )
        })
        .collect();
    assert!(digests.windows(2).all(|d| d[0] == d[1]), "every member folds the same");
}

/// A 32.20 slim, committed before `REPO_FORMAT_SPLIT_KEEP`, still deletes the parent's `path_set` and `provenance`
/// rows as its members did, so a refold of graft-m1's committed splits gives the digests they kept.
#[test]
fn a_32_20_slim_still_deletes_path_sets_and_provenance() {
    let (mut w, before, prs, heads, _) = clustered_then_split(graftyard_git::split::REPO_FORMAT_SPLIT);
    let now = seen(&mut w, &prs, &heads);
    assert!(now.path_sets.is_empty() && now.provenance.is_empty(), "{now:?}");
    assert_eq!((now.rows, now.labels, now.runs), (before.rows, before.labels, before.runs));
}
