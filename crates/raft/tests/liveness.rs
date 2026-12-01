//! Liveness under gray faults, in numbers: after a fault starts on the leader's site, how long until a leader on
//! another site commits a client write, and how many leader changes it took. Compared with Milestone 0's B0-06
//! (`tests/m0/results/m0-wp4.md`): leaders left a site failing 30% of calls in 2.9 to 4.1 s and slow storage in 2.8
//! to 4.2 s, and failing writes moved by election in 4.9 to 13.3 s.
//!
//! `cargo test -p graftyard-raft --test liveness` runs `SEEDS` seeds per fault; `RAFT_LIVE_SEEDS=n` with `--ignored`
//! runs the long version.

mod common;

use common::sim::{Edge, FaultKind, Faults, SITES, Sim, SiteFault};
use graftyard_raft::Role;
use graftyard_types::{SiteId, Timestamp};

const SEEDS: u64 = 12;
/// Clients: about 20 acked writes a second on the group, near Milestone 0's 25 per group (100 writes/s over 4).
const CLIENTS: usize = 16;
/// Long enough for a group elected away from `home` to transfer back (one STEP_DOWN window after it serves).
const WARM_MS: u64 = 30_000;
const FAULT_MS: u64 = 60_000;
/// The design's gray-region target: every group moved within 20 s.
const TARGET_MS: u64 = 20_000;

struct Run {
    /// From the fault's start to the first write acked by a leader off the faulty site.
    moved_ms: Option<u64>,
    /// From the fault's start to the first leader term off the faulty site: Milestone 0's "moved" (first sample with
    /// a leader off A).
    led_ms: Option<u64>,
    acks_per_s: f64,
    /// The sick leader's storage confirms per second, from the fault to its move: the confirm rule's input rate.
    sick_confirms_per_s: f64,
    /// Leader terms that started after the fault did.
    changes: usize,
    /// How the faulty site's leadership ended: by a `STEP_DOWN` transfer, or otherwise (election).
    by_step_down: bool,
    linearizable: bool,
}

fn run(seed: u64, kind: FaultKind) -> Run {
    let clients = std::env::var("RAFT_LIVE_CLIENTS").ok().and_then(|v| v.parse().ok()).unwrap_or(CLIENTS);
    run_with(seed, kind, clients, Edge::default())
}

/// `run` with `clients` clients, each its own colo, and the hosted edge's lookup as `edge`.
fn run_with(seed: u64, kind: FaultKind, clients: usize, edge: Edge) -> Run {
    let mut sim = Sim::new(seed, Faults::WAN, clients, 3);
    sim.edge = edge;
    sim.record_confirms = true;
    let warm = Timestamp(sim.now.0 + WARM_MS);
    while sim.now < warm {
        sim.step(true);
    }
    let sick = leader_now(&sim).unwrap_or_else(|| {
        let roles: Vec<_> = common::sim::SITES
            .iter()
            .map(|s| sim.member(*s).map(|m| (m.role(), m.term(), m.state().commit, m.log().len())))
            .collect();
        panic!(
            "seed {seed}: no leader after warm-up: {roles:?} acked {} terms {:?} alarms {:?}",
            sim.stats.acked, sim.terms, sim.alarms
        )
    });
    let start = sim.now;
    sim.site_faults.push(SiteFault { site: sick, from: start, until: Timestamp(start.0 + FAULT_MS), kind });
    let terms_before = sim.terms.len();
    let end = Timestamp(start.0 + FAULT_MS);
    while sim.now < end {
        sim.step(true);
    }
    sim.settle(4_000);
    let moved_ms = sim.acks.iter().find(|(t, s)| *t >= start && *s != sick).map(|(t, _)| t.0 - start.0);
    let led_ms = sim.terms.iter().skip(terms_before).find(|t| t.1 != sick).map(|t| t.2.0 - start.0);
    let warm_acks = sim.acks.iter().filter(|(t, _)| t.0 + WARM_MS / 2 >= start.0 && *t < start).count();
    let acks_per_s = warm_acks as f64 / (WARM_MS as f64 / 2_000.0);
    let until = Timestamp(start.0 + led_ms.unwrap_or(FAULT_MS));
    let sick_confirms = sim.confirm_log.iter().filter(|c| c.0 >= start && c.0 < until && c.1 == sick && c.3).count();
    let sick_confirms_per_s = sick_confirms as f64 * 1000.0 / (until.0 - start.0).max(1) as f64;
    let by_step_down = sim
        .alarms
        .iter()
        .any(|(t, s, a)| *t >= start && *s == sick && matches!(a, graftyard_raft::Alarm::StepDown { to: Some(_), .. }));
    let linearizable = common::history::check(&sim.history) == common::history::Verdict::Ok;
    if std::env::var("RAFT_LIVE_TRACE").is_ok() {
        let rel = |t: Timestamp| t.0 as i64 - start.0 as i64;
        let alarms: Vec<_> = sim.alarms.iter().filter(|a| a.0 >= start).map(|a| (rel(a.0), a.1, &a.2)).collect();
        let terms: Vec<_> = sim.terms.iter().skip(terms_before).map(|t| (t.0, t.1, rel(t.2))).collect();
        eprintln!("seed {seed} sick {sick:?} moved {moved_ms:?}\n  terms {terms:?}\n  alarms {alarms:?}");
    }
    Run {
        moved_ms,
        led_ms,
        acks_per_s,
        sick_confirms_per_s,
        changes: sim.terms.len() - terms_before,
        by_step_down,
        linearizable,
    }
}

fn leader_now(sim: &Sim) -> Option<SiteId> {
    sim.leader().filter(|s| sim.member(*s).is_some_and(|m| m.role() == Role::Leader))
}

fn report(name: &str, kind: FaultKind, seeds: std::ops::Range<u64>) -> Vec<Run> {
    let only: Option<u64> = std::env::var("RAFT_LIVE_ONLY").ok().and_then(|v| v.parse().ok());
    let runs: Vec<Run> = seeds.filter(|s| only.is_none_or(|o| o == *s)).map(|s| run(s, kind)).collect();
    let dist = |mut v: Vec<u64>| {
        v.sort_unstable();
        let pct = |p: usize| v.get((v.len().max(1) - 1) * p / 100).copied().unwrap_or(0) as f64 / 1000.0;
        format!("{} runs: min {:.1} p50 {:.1} p90 {:.1} max {:.1} s", v.len(), pct(0), pct(50), pct(90), pct(100))
    };
    let mut changes: Vec<usize> = runs.iter().map(|r| r.changes).collect();
    changes.sort_unstable();
    let n = runs.len().max(1) as f64;
    let load = runs.iter().map(|r| r.acks_per_s).sum::<f64>() / n;
    let confirms = runs.iter().map(|r| r.sick_confirms_per_s).sum::<f64>() / n;
    eprintln!(
        "{name} ({load:.1} acked writes/s before the fault; sick leader {confirms:.1} confirms/s):\n  \
         new leader off the site  {}\n  healthy leader commits   {}\n  \
         moved by STEP_DOWN {} of {} | leader changes per run {:?}",
        dist(runs.iter().filter_map(|r| r.led_ms).collect()),
        dist(runs.iter().filter_map(|r| r.moved_ms).collect()),
        runs.iter().filter(|r| r.by_step_down).count(),
        runs.len(),
        changes,
    );
    for r in &runs {
        assert!(r.linearizable, "{name}: history is not linearizable");
    }
    runs
}

/// Every failed condition, by seed, so a long run reports all of them.
fn check_all(name: &str, runs: &[Run], by_step_down: bool, first_seed: u64) -> Vec<String> {
    let mut out = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        let seed = first_seed + i as u64;
        match r.moved_ms {
            None => out.push(format!("{name} seed {seed}: no healthy leader committed in the fault")),
            Some(ms) if ms > TARGET_MS => out.push(format!("{name} seed {seed}: moved in {ms} ms")),
            _ => {}
        }
        if r.changes > 2 {
            out.push(format!("{name} seed {seed}: {} leader changes", r.changes));
        }
    }
    // The design moves a gray leader by STEP_DOWN or by `suspect`; STEP_DOWN should do most of it.
    let by = runs.iter().filter(|r| r.by_step_down).count();
    if by_step_down && by * 10 < runs.len() * 9 {
        out.push(format!("{name}: only {by} of {} moved by STEP_DOWN", runs.len()));
    }
    out
}

fn check(name: &str, runs: &[Run], by_step_down: bool) {
    let failed = check_all(name, runs, by_step_down, 0);
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn leaders_leave_a_site_whose_calls_fail() {
    let runs = report("calls 30%", FaultKind::Calls(300), 100..100 + SEEDS);
    check("calls", &runs, true);
}

/// `SUSPECT_GAP` in `crates/lookup` (lookup-retry: 1 s, was 500 ms).
const GAP_MS: u64 = 1_000;

/// lookup-retry: with each client damped to one report per GAP_MS, two colos still move a gray leader. Two clients
/// are two colos, so a follower whose appends are late counts a report from each inside SUSPECT's 10 s window only if
/// neither client's gap outlasts it. A leader whose calls fail 30% moves within the 20 s target. A half-hung one, whose
/// appends still arrive and renew promises, moves within the liveness bound (30 s), as
/// `a_read_only_group_elects_off_a_half_hung_leader` holds it. On seeds 100 to 111 at 500 ms and at 1 s the moves are
/// the same: calls 6.6 to 19.0 s, half-hung 12.8 to 21.3 s at 1 s; seeds 300 to 311 move calls in up to 21.2 s at both. A 5 s gap moved
/// half-hung leaders in 20.6 to 21.4 s here, but broke the long sweep's live bound (`tests/am1/results/lm1-memory.md`).
#[test]
fn a_gray_leader_moves_within_the_target_at_the_suspect_gap() {
    let edge = Edge { follower_reads: false, suspect_gap_ms: GAP_MS, ..Edge::default() };
    let only = std::env::var("RAFT_GAP_KIND").ok();
    for (name, kind, bound) in
        [("calls 30%", FaultKind::Calls(300), TARGET_MS), ("half-hung", FaultKind::HalfHung(1000), 30_000)]
    {
        if only.as_deref().is_some_and(|o| !name.starts_with(o)) {
            continue;
        }
        let runs: Vec<Run> = (100..100 + SEEDS).map(|s| run_with(s, kind, 2, edge)).collect();
        let mut moved: Vec<u64> = runs.iter().map(|r| r.moved_ms.unwrap_or(u64::MAX)).collect();
        moved.sort_unstable();
        eprintln!("{name} at a {GAP_MS} ms gap, 2 colos: moved {moved:?}");
        for (i, r) in runs.iter().enumerate() {
            assert!(r.linearizable, "{name} seed {}: history is not linearizable", 100 + i);
            assert!(r.moved_ms.is_some_and(|ms| ms <= bound), "{name} seed {}: moved {:?} ms", 100 + i, r.moved_ms);
            assert!(r.changes <= 2, "{name} seed {}: {} leader changes", 100 + i, r.changes);
        }
    }
}

#[test]
fn leaders_leave_slow_storage() {
    let runs = report("slow confirms 30% at 1 s", FaultKind::SlowConfirm(300, 1_050), 200..200 + SEEDS);
    check("slow", &runs, true);
}

#[test]
fn leaders_leave_a_site_whose_writes_fail() {
    let runs = report("writes fail 30%", FaultKind::FailWrites(300), 300..300 + SEEDS);
    check("writes", &runs, false);
}

/// B0-02's lagging leader loop (`tests/m0/results/carried-8.md`): the sick leader's clock reads whole ticks and 30% of
/// its confirms run 200 to 500 ms late, under `confirm_p99_ms`, so only LOOP_LAG moves it by STEP_DOWN.
#[test]
fn leaders_leave_a_lagging_loop() {
    let runs = report("loop lag 30%", FaultKind::LoopLag(300), 500..500 + SEEDS);
    check("lag", &runs, true);
}

#[test]
fn a_healthy_group_keeps_its_leader() {
    // No fault at all: zero leader changes and zero STEP_DOWN trips over the same minute.
    for seed in 400..400 + SEEDS {
        let mut sim = Sim::new(seed, Faults::WAN, CLIENTS, 3);
        let warm = Timestamp(sim.now.0 + WARM_MS);
        while sim.now < warm {
            sim.step(true);
        }
        let before = sim.terms.len();
        let end = Timestamp(sim.now.0 + FAULT_MS);
        while sim.now < end {
            sim.step(true);
        }
        assert_eq!(
            sim.terms.len(),
            before,
            "seed {seed}: leader changed with no fault: {:?} alarms {:?}",
            sim.terms,
            sim.alarms
        );
        assert_eq!(sim.stats.step_downs + sim.stats.holds, 0, "seed {seed}: STEP_DOWN tripped with no fault");
    }
}

/// F67: a group read only by read-index through its followers (an owner's `Authz` under API load) whose leader's site
/// goes half-hung: its AppendEntries arrive and every answer is lost. Followers shed the reads with no `suspect`
/// report, and the leader's appends keep renewing their promises. Before check quorum and the read-index failure rule
/// some seeds never elected for the whole minute (`tests/m0/results/f67.md`, paths 1 and 2). Seeds 21, 31, and 92 never
/// elected on main a7d28e5: an emptied read-index batch stayed in flight to the half-hung leader, so later reads failed
/// as queued, which forgets no leader, and no follower campaigned (F67 rule 12).
#[test]
fn a_read_only_group_elects_off_a_half_hung_leader() {
    for seed in (0..SEEDS).chain([21, 31, 92]) {
        let mut sim = Sim::new(seed, Faults::WAN, 8, 3);
        sim.edge = Edge { follower_reads: true, suspect_gap_ms: GAP_MS, ..Edge::default() };
        sim.run(1_500);
        let sick = leader_now(&sim).expect("leader after warm-up");
        sim.edge.reads_only = true;
        let start = sim.now;
        let until = Timestamp(start.0 + FAULT_MS);
        sim.site_faults.push(SiteFault { site: sick, from: start, until, kind: FaultKind::HalfHung(1000) });
        while sim.now < until {
            sim.step(true);
        }
        let others: Vec<SiteId> = SITES.iter().copied().filter(|s| *s != sick).collect();
        let led = sim.terms.iter().find(|t| t.2 >= start && t.1 != sick).map(|t| t.2.0 - start.0);
        // The property's T (`tests/sim.rs`, LIVE_BOUND_MS): check quorum takes ELECTION_AFTER, the followers'
        // promises another ELECTION_AFTER at most, then a campaign. The 20 s gray target is for faults the leader sees.
        assert!(led.is_some_and(|ms| ms <= 30_000), "seed {seed}: no leader off the half-hung site ({led:?} ms)");
        assert!(sim.serving(&others).is_some(), "seed {seed}: no member off the half-hung site serves");
    }
}

/// F173: a group read through its followers by read-index, beside writes to its leader, whose leader object restarts
/// for 2.7 s (B0-24a #11081: the leader's last read ended at 16:06:28.692Z and it booted again at 16:06:31.389Z). Every
/// follower's read-index batch to it goes unanswered, so each such read waits out FOLLOWER_WAIT. Answered `overloaded`,
/// the edge shed it; answered `leaderUnanswered`, it asks once more after LEADER_RESTART_MS, by when the leader has
/// resumed its term, and sheds none. Neither starts a new term. `reads_only`: no writes, so only the followers'
/// ReadIndex wakes the restarted leader. Returns (sheds, term rise, unanswered answers).
fn leader_restart(seed: u64, retry: bool, reads_only: bool, down_ms: u64) -> (u64, u64, u64) {
    let mut sim = Sim::new(seed, Faults::WAN, 8, 3);
    sim.edge = Edge { follower_reads: true, suspect_gap_ms: GAP_MS, reads_only, unanswered_retry: retry };
    sim.run(1_500);
    let sick = leader_now(&sim).expect("leader after warm-up");
    let term = |sim: &Sim| SITES.iter().filter_map(|s| sim.member(*s)).map(|m| m.term().0).max().unwrap_or(0);
    let (before, shed, unanswered) = (term(&sim), sim.stats.shed, sim.stats.unanswered);
    sim.crash_now(sick, down_ms);
    let until = Timestamp(sim.now.0 + 15_000);
    while sim.now < until {
        sim.step(true);
    }
    (sim.stats.shed - shed, term(&sim) - before, sim.stats.unanswered - unanswered)
}

/// On seeds 0 to 63 at 8 and 16 clients the retry shed none and raised no term; without it the same restarts shed 193
/// reads on 57 of 64 seeds.
///
/// A group read only through followers: a restarted leader resumes `led_term` on a follower's ReadIndex (F173), as on
/// a write, and a follower does not forget a leader whose append arrived within CALL_DEADLINE (F174, F67 rule 12). A
/// 1.8 s restart sheds none and raises no term. A 2.7 s restart is a race this test bounds rather than holds: a
/// follower resends its newest batch once a CALL_DEADLINE (1 s) and forgets the leader at CAMPAIGN_DEADLINE (3 s) after
/// its reads arrived, so a read that arrived as the leader went down can reach that deadline before the batch reaches
/// the restarted leader. Seeds 0 to 63 raised the term on 26 (30 terms) and shed 309 reads on 20; seeds 0 to 11 raised
/// 7 and shed 73 [measured]. The boot resume that took this to 0 was dropped: it appended on every restore, so an idle
/// group's leader object woke itself for ever (`decisions/DECISIONS.md`, "`no-boot-resume`").
#[test]
fn a_leader_restart_under_follower_reads_sheds_none_and_keeps_its_term() {
    let mut unanswered = 0;
    let (mut shed_2700, mut rose_2700) = (0, 0);
    for seed in 0..SEEDS {
        let (shed, rose, u) = leader_restart(seed, true, false, 2_700);
        assert_eq!((shed, rose), (0, 0), "seed {seed}: {shed} reads shed, term rose {rose}");
        unanswered += u;
        let (shed, rose, _) = leader_restart(seed, true, true, 1_800);
        assert_eq!((shed, rose), (0, 0), "seed {seed}, reads only: {shed} reads shed, term rose {rose}");
        let (shed, rose, _) = leader_restart(seed, true, true, 2_700);
        (shed_2700, rose_2700) = (shed_2700 + shed, rose_2700 + rose);
    }
    // Seeds 0 to 11's measured race without a boot resume: 7 terms and 73 sheds.
    assert!(rose_2700 <= 7 && shed_2700 <= 73, "reads only, 2.7 s: {rose_2700} terms, {shed_2700} sheds past 7 and 73");
    assert!(unanswered > 0, "no read waited on the restarting leader, so this test checks nothing");
    let shed: u64 = (0..SEEDS).map(|seed| leader_restart(seed, false, false, 2_700).0).sum();
    assert!(shed > 0, "without the retry the restart shed no read, so this test checks nothing");
}

#[test]
#[ignore = "long liveness: RAFT_LIVE_SEEDS"]
fn long_liveness() {
    let n: u64 = std::env::var("RAFT_LIVE_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(100);
    let only = std::env::var("RAFT_LIVE_KIND").unwrap_or_default();
    let mut failed = Vec::new();
    if only.is_empty() || only == "calls" {
        let calls = report("calls 30%", FaultKind::Calls(300), 1_000..1_000 + n);
        failed.extend(check_all("calls", &calls, true, 1_000));
    }
    if only.is_empty() || only == "slow" {
        let slow = report("slow confirms 30% at 1 s", FaultKind::SlowConfirm(300, 1_050), 2_000..2_000 + n);
        failed.extend(check_all("slow", &slow, true, 2_000));
    }
    if only.is_empty() || only == "lag" {
        let lag = report("loop lag 30%", FaultKind::LoopLag(300), 4_000..4_000 + n);
        failed.extend(check_all("lag", &lag, true, 4_000));
    }
    if only.is_empty() || only == "writes" {
        let writes = report("writes fail 30%", FaultKind::FailWrites(300), 3_000..3_000 + n);
        failed.extend(check_all("writes", &writes, false, 3_000));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Slow storage on more than the leader (LM-1's k-4 churn, B0-33): 30% of confirms at 1.05 s for a minute on every
/// member, or on both followers of the leader after warm-up. Returns the term rise and the longest time no member
/// served.
fn slow_storage(seed: u64, followers_only: bool) -> (u64, u64) {
    let mut sim = Sim::new(seed, Faults::WAN, CLIENTS, 3);
    let warm = Timestamp(sim.now.0 + WARM_MS);
    while sim.now < warm {
        sim.step(true);
    }
    let leader = leader_now(&sim);
    let term = |sim: &Sim| SITES.iter().filter_map(|s| sim.member(*s)).map(|m| m.term().0).max().unwrap_or(0);
    let before = term(&sim);
    let start = sim.now;
    let until = Timestamp(start.0 + FAULT_MS);
    for s in SITES.iter().filter(|s| !followers_only || Some(**s) != leader) {
        sim.site_faults.push(SiteFault { site: *s, from: start, until, kind: FaultKind::SlowConfirm(300, 1_050) });
    }
    let (mut gap, mut since) = (0, None);
    while sim.now < until {
        sim.step(true);
        match (sim.serving(&SITES), since) {
            (None, None) => since = Some(sim.now),
            (Some(_), Some(t)) => {
                gap = gap.max(sim.now.0 - t.0);
                since = None;
            }
            _ => {}
        }
    }
    if let Some(t) = since {
        gap = gap.max(sim.now.0 - t.0);
    }
    let rise = term(&sim) - before;
    if std::env::var("RAFT_LIVE_TRACE").is_ok() {
        let rel = |t: Timestamp| t.0 as i64 - start.0 as i64;
        let terms: Vec<_> = sim.terms.iter().filter(|t| t.2 >= start).map(|t| (t.0.0, t.1.0, rel(t.2))).collect();
        let alarms: Vec<_> = sim.alarms.iter().filter(|a| a.0 >= start).map(|a| (rel(a.0), a.1.0, &a.2)).collect();
        eprintln!("seed {seed} leader {leader:?}\n  terms {terms:?}\n  alarms {alarms:?}");
    }
    sim.settle(4_000);
    assert_eq!(common::history::check(&sim.history), common::history::Verdict::Ok, "seed {seed}: not linearizable");
    (rise, gap)
}

/// No member is healthier than the leader, so slow storage must not turn into term churn. Over the seeds, the term
/// rises by at most `mean_max` a minute on average and by at most 5 in any one seed, and no seed is without a serving member
/// for longer than the 20 s gray target. Main (a21ecdf) averaged 4.3 everywhere and 3.8 on both followers over 60
/// seeds, up to 7 in one; this rule set 1.3 and 0.3 over 200, up to 5 (`tests/m0/results/slow-storage.md`).
fn check_slow_storage(name: &str, followers_only: bool, seeds: std::ops::Range<u64>, mean_max: f64) {
    let only: Option<u64> = std::env::var("RAFT_LIVE_ONLY").ok().and_then(|v| v.parse().ok());
    let n: u64 = std::env::var("RAFT_SLOW_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(seeds.end - seeds.start);
    let runs: Vec<(u64, u64, u64)> = (seeds.start..seeds.start + n)
        .filter(|s| only.is_none_or(|o| o == *s))
        .map(|s| {
            let (rise, gap) = slow_storage(s, followers_only);
            (s, rise, gap)
        })
        .collect();
    eprintln!("{name}: (seed, term rise, longest leaderless ms) {runs:?}");
    let mean = runs.iter().map(|r| r.1).sum::<u64>() as f64 / runs.len().max(1) as f64;
    assert!(mean <= mean_max, "{name}: the term rose by {mean:.2} a minute on average, over {mean_max}");
    let failed: Vec<_> = runs.iter().filter(|(_, rise, gap)| *rise > 5 || *gap > TARGET_MS).collect();
    assert!(failed.is_empty(), "{name}: over the bound (seed, term rise, leaderless ms): {failed:?}");
}

#[test]
fn slow_storage_everywhere_keeps_one_leader() {
    check_slow_storage("slow everywhere", false, 600..624, 2.0);
}

#[test]
fn slow_storage_on_both_followers_keeps_the_leader() {
    // The leader is the healthiest member here, so it should keep leading: a confirm-tripped leader that handed off to
    // its slow followers averaged 1.2 over these seeds.
    check_slow_storage("slow followers", true, 700..724, 1.0);
}

/// A half-hung leader (its appends arrive, every answer is lost) whose followers both have slow storage. The appends
/// keep the slow followers' gate shut, so what bounds the hold is F67's check quorum: the leader stops leading once no
/// quorum answered for ELECTION_AFTER, its appends stop, and CAMPAIGN_DEADLINE later the followers may campaign. The
/// same 30 s bound as `a_read_only_group_elects_off_a_half_hung_leader`.
#[test]
fn a_half_hung_leader_with_slow_followers_is_replaced() {
    let n: u64 = std::env::var("RAFT_SLOW_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(SEEDS);
    let mut led_all = Vec::new();
    for seed in 800..800 + n {
        let mut sim = Sim::new(seed, Faults::WAN, CLIENTS, 3);
        let warm = Timestamp(sim.now.0 + WARM_MS);
        while sim.now < warm {
            sim.step(true);
        }
        let sick = leader_now(&sim).expect("leader after warm-up");
        let start = sim.now;
        let until = Timestamp(start.0 + FAULT_MS);
        sim.site_faults.push(SiteFault { site: sick, from: start, until, kind: FaultKind::HalfHung(1000) });
        for s in SITES.iter().filter(|s| **s != sick) {
            sim.site_faults.push(SiteFault { site: *s, from: start, until, kind: FaultKind::SlowConfirm(300, 1_050) });
        }
        while sim.now < until {
            sim.step(true);
        }
        let led = sim.terms.iter().find(|t| t.2 >= start && t.1 != sick).map(|t| t.2.0 - start.0);
        assert!(led.is_some_and(|ms| ms <= 30_000), "seed {seed}: no leader off the half-hung site ({led:?} ms)");
        led_all.push(led.unwrap_or(0));
    }
    led_all.sort_unstable();
    eprintln!(
        "half-hung, slow followers: led off the site (ms) p50 {} max {}",
        led_all[led_all.len() / 2],
        led_all[led_all.len() - 1]
    );
}

/// A leader whose loop lags, with slow storage on both followers: LoopLag hands off to a follower, and the group must
/// keep a leader. After each `STEP_DOWN` that names a target a member serves within 3 s (the target, or the old leader
/// when the target refuses), and no seed is without a serving member for over 8 s. On main `1f51c6f` a follower with four slow confirms in the window (under
/// `confirm_slow_min`'s six) campaigned against that fresh leader; its real vote left after its own slow confirm,
/// deposed the leader on the higher term and was refused LogBehind, and seed 910 went 12.5 s with no leader (LM-1's
/// round 15c on m26c: a fresh leader lost its term about 13 s in with no StepDown).
#[test]
fn a_looplag_leader_with_slow_followers_hands_off_and_holds() {
    let n: u64 = std::env::var("RAFT_SLOW_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(24);
    let mut failed = Vec::new();
    let (mut worst, mut handoffs) = (0, 0);
    for seed in 900..900 + n {
        let mut sim = Sim::new(seed, Faults::WAN, CLIENTS, 3);
        let warm = Timestamp(sim.now.0 + WARM_MS);
        while sim.now < warm {
            sim.step(true);
        }
        let sick = leader_now(&sim).expect("leader after warm-up");
        let start = sim.now;
        let until = Timestamp(start.0 + FAULT_MS);
        sim.site_faults.push(SiteFault { site: sick, from: start, until, kind: FaultKind::LoopLag(300) });
        for s in SITES.iter().filter(|s| **s != sick) {
            sim.site_faults.push(SiteFault { site: *s, from: start, until, kind: FaultKind::SlowConfirm(300, 1_050) });
        }
        let (mut gap, mut since) = (0, None);
        // Named hand-offs not yet followed by a serving member: (alarm index, when).
        let (mut seen, mut open) = (sim.alarms.len(), Vec::new());
        while sim.now < until {
            sim.step(true);
            for a in &sim.alarms[seen..] {
                if matches!(a.2, graftyard_raft::Alarm::StepDown { to: Some(_), .. }) {
                    handoffs += 1;
                    open.push((a.0, format!("{:?}", a.2)));
                }
            }
            seen = sim.alarms.len();
            let serving = sim.serving(&SITES).is_some();
            if serving {
                open.retain(|(at, _)| sim.now.0 == at.0);
            }
            for (at, why) in open.iter().filter(|(at, _)| sim.now.0 > at.0 + 3_000) {
                failed.push(format!("seed {seed}: nobody served within 3 s of {why} at {} ms", at.0 - start.0));
            }
            open.retain(|(at, _)| sim.now.0 <= at.0 + 3_000);
            match (serving, since) {
                (false, None) => since = Some(sim.now),
                (true, Some(t)) => {
                    gap = gap.max(sim.now.0 - t.0);
                    since = None;
                }
                _ => {}
            }
        }
        worst = worst.max(gap);
        if gap > 8_000 {
            failed.push(format!("seed {seed}: {gap} ms with no member serving"));
        }
        sim.settle(4_000);
        assert_eq!(common::history::check(&sim.history), common::history::Verdict::Ok, "seed {seed}: not linearizable");
    }
    eprintln!("loop lag, slow followers: {handoffs} named hand-offs, longest unserved {worst} ms");
    assert!(failed.is_empty(), "{failed:?}");
}

/// The d2 incident on graft-m3f (2026-12-01, `decisions/DECISIONS.md`, "`no-boot-resume`"): with F173's boot resume, a
/// leader object restored by an alarm or a `/status` resumed its `led_term` and appended two `Noop`s, whose apply
/// armed the family's fold alarm (`Host::step`, `fold_alarm_ms`), whose wake restored the evicted object again: about
/// 1,100 idle groups per site looped at about $7 an hour. A restore with no request appends nothing, so the host arms
/// nothing: here an idle group's leader restarts again and again with no client, and no member's log grows, no term
/// rises, and the restarted member does not lead until a request or a follower's ReadIndex resumes it.
#[test]
fn an_idle_leader_restored_with_no_request_appends_nothing() {
    for seed in 0..SEEDS {
        let mut sim = Sim::new(seed, Faults::NONE, 8, 3);
        sim.run(1_500);
        sim.settle(5_000);
        let l = leader_now(&sim).expect("leader after warm-up");
        let last = |sim: &Sim| SITES.map(|s| sim.member(s).map(|m| m.last_index()));
        let term = |sim: &Sim| SITES.iter().filter_map(|s| sim.member(*s)).map(|m| m.term()).max();
        let (before, term0) = (last(&sim), term(&sim));
        for _ in 0..6 {
            sim.crash_now(l, 50);
            let until = Timestamp(sim.now.0 + 500);
            while sim.now < until {
                sim.step(false);
            }
        }
        assert_eq!(last(&sim), before, "seed {seed}: an idle group's restores appended entries");
        assert_eq!(term(&sim), term0, "seed {seed}: a restore raised the term");
        assert_ne!(sim.member(l).map(|m| m.role()), Some(Role::Leader), "seed {seed}: the restore resumed its lead");
    }
}
