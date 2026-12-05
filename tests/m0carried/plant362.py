#!/usr/bin/env python3
"""M7-WP12's object GC, step 2 (`crates/git/src/gc.rs`, `crates/git/src/log_archive.rs`; `decisions/DECISIONS.md`,
"`object-gc`"): the window hook is refused below its format and for a window over its constant, every rule reads the
shorter windows, a quiet chain is not repacked, a GC run promotes the tail before it collects, and a leader answers a
recorded entry its fold refuses rather than append it for its followers to refuse. Plants one mutant at a time, runs
the GC and archive tests, and restores the file byte for byte. Step 2b's mutants (the sweeper's deletion of replaced
packs and blobs, and a shard's rehydrate at an expiring `Collect`) run the sweeper's and catch-up's tests. Step 3's (the
push guard, `walked`, and a rehydrate that keeps no cursor past an expiring run) run `gc_guard` and catch-up's. BF-84's
fixes: F290's (the clone and archive caches built before an expiring run go with its packs) run the sweeper's test,
and F289's (`place_learners` picks only regions the install has a site in) run its placement test. F295's (the site's
sweep and fold audit each in its own Cron Trigger invocation) run the site's `crons` test, and F291's (an idle isolate's
last SLO minute is sent once) run its SLO test, and F314's (`bad_minutes` emits no `to_unix_timestamp`) the CLI's
alerts test, and F313's (the builder drops a chain built before an expiring run's cut, and the sweeper's purge
of the derived answers is recorded only once it all ran) the sweeper's and builder's tests, and F295's per-call
budget (a sweep run stops at its subrequest budget and the next resumes from its cursor) the sweeper's test. F229's
network GC (`decisions/DECISIONS.md`, "`network-gc`"): the fork guard's two terms, the confirming run's `Seen` and
read-after-`Seen` checks, the per-member move guard and the held packs run `network_gc`; the sweeper's wait for the
confirming run its test; the rescue on a catch-up's missed base the catch-up tests; and the container's rescue (a
424 on a base in neither, and its side directory deleted) the Go test. Run from the repository root:

    python3 tests/m0carried/plant362.py          # every mutant
    python3 tests/m0carried/plant362.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

G = 'crates/git/src/gc.rs'
L = 'crates/git/src/log_archive.rs'
R = 'crates/raft/src/member/leader.rs'
GC = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'gc']
ARCHIVE = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'log_archive', 'the_leader_promotes']
S = 'crates/git/src/sweep.rs'
SWEEP = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'packs_a_gc_run_replaced']
CATCHUP = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'catchup', 'a_disk_behind_an_expiring']
P = 'crates/git/src/repo.rs'
CRONS = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'crons']
C = 'crates/git/src/catchup.rs'
GUARD = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'gc_guard']
PAGES = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'catchup', 'a_rehydrate_whose_pages']
ANSWERS = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'an_expiring_run_takes_the_cached_answers']
K = 'crates/git/src/key.rs'
T = 'crates/types/src/placement.rs'
CALLS = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'a_run_stops_at_its_subrequest_budget']
BUILDER = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'shard', 'a_restarted_builder']
LEARN = ['cargo', 'test', '-q', '-p', 'graftyard-types', '--lib', 'place_learners_chooses_only']
SLOQ = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'alerts']
SLO = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'an_idle_isolate_sends_its_last_minute']
NETGC = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'network_gc']
HELD = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'a_held_network_runs_member_packs']
RESCUE = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'catchup', 'rescue']
GORESCUE = ['sh', '-c', 'cd containers/git/server && go test -count=1 -run TestRescue ./...']
GOMAIN = 'containers/git/server/main.go'
MUTANTS = [
    ("a window hook commits in an entry below its format", G,
     '            if format.is_none_or(|f| f < REPO_FORMAT_GC_GUARD) {', '            if format.is_none() {', GC),
    ("a window may be longer than its constant", G,
     '.find(|(_, v, max)| *v == 0 || v > max)', '.find(|(_, v, _)| *v == 0)', GC),
    ("ref_log prunes by the constant, not the chain's window", G,
     '    let keep = windows(w).ref_log_keep_ms;', '    let keep = REF_LOG_KEEP_MS;', GC),
    ("verify judges cruft age by the constant", G,
     '        if at.0 < row.at.0.saturating_add(win.cruft_keep_ms) {',
     '        if at.0 < row.at.0.saturating_add(CRUFT_KEEP_MS) {', GC),
    ("the plan runs on a chain's every_ms only once a day", G,
     '    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(win.every_ms)) {',
     '    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(GC_EVERY_MS)) {', GC),
    ("a quiet chain is repacked every run", G,
     '    if same && expire.is_empty() {', '    if false && same && expire.is_empty() {', ARCHIVE),
    ("a run collects before promoting the tail", L,
     '    if run.gc_chased != Some(done) && names_a_pack(h, done, v.commit)? {',
     '    if false && run.gc_chased != Some(done) && names_a_pack(h, done, v.commit)? {', ARCHIVE),
    ("a leader appends a recorded entry its fold refuses", R,
     '                if let Err(why) = self.check_record(format, &events) {',
     '                if let Err(why) = Ok::<(), Box<str>>(()) {',
     ARCHIVE),
    ("a replaced pack goes a millisecond early", G,
     '        self.replacing(id, marked).any(|r| !self.held(r.index) && now.0 >= r.at.0.saturating_add(keep_ms))',
     '        self.replacing(id, marked).any(|r| !self.held(r.index) && now.0 + 1 >= r.at.0.saturating_add(keep_ms))',
     SWEEP),
    ("a replaced pack goes while a kept pack is unmarked or missing", S,
     '            replaced = ready(g);\n            if !replaced {\n                unmarked.insert(m.chain);',
     '            replaced = true;\n            if !replaced {\n                unmarked.insert(m.chain);', SWEEP),
    ("a pack above the run's cover counts as replaced", G,
     '(r.consumed.contains(&id) || (marked <= r.covered && !r.keep.contains(&id)))',
     '(r.consumed.contains(&id) || !r.keep.contains(&id))', SWEEP),
    ("a disk behind an expiring Collect catches up", G,
     '        self.expired.is_some_and(|e| cursor < e && e <= applied)',
     '        false && self.expired.is_some_and(|e| cursor < e && e <= applied)', CATCHUP),
    ("a rehydrate loads the packs a run replaced", G,
     '        self.replacing(id, marked).next().is_some()', '        false', CATCHUP),
    ("an unmarked blob is dated and deleted", G,
     '        if referenced.contains(oid) || !marked {', '        if referenced.contains(oid) {', GC),
    ("a blob goes a millisecond early", G,
     '    !referenced && now.0 >= first_unreferenced.0.saturating_add(keep_ms)',
     '    !referenced && now.0 + 1 >= first_unreferenced.0.saturating_add(keep_ms)', GC),
    ("a push validated behind an expiring Collect commits", P,
     '            Some(expired) if names && walked < expired => Err(PushErr::GcBehind { walked, expired }),',
     '            Some(expired) if names && walked < expired && false => Err(PushErr::GcBehind { walked, expired }),',
     GUARD),
    ("a push in a form without walked is trusted", P,
     '        let walked = self.walked.unwrap_or_default();', '        let walked = self.walked.unwrap_or(Index(u64::MAX));',
     GUARD),
    ("a push of deletes alone is refused too", P,
     '        let names = self.pack.is_some() || self.updates.iter().any(|u| u.new.is_some());',
     '        let names = true;', GUARD),
    ("a rehydrate loads replaced packs while the kept ones are unmarked", C,
     '    if let Some(c) = expiring.iter().find(|c| !gc.contains_key(c)) {',
     '    if let Some(c) = expiring.iter().find(|c| false && !gc.contains_key(c)) {', CATCHUP),
    ("a rehydrate keeps a cursor its pages carried past an expiring Collect", C,
     '            && applied[i] < e\n', '            && false && applied[i] < e\n', PAGES),
    # F290 (BF-84): the cached answers built before an expiring run go with its replaced packs.
    ("cached answers go at the run, inside the window", G,
     '        Some(Timestamp(self.expired_run_at()?.0.saturating_add(self.windows.consumed_keep_ms)))',
     '        Some(Timestamp(self.expired_run_at()?.0))', ANSWERS),
    ("cached answers are kept past an expiring run", S,
     '    if let Some(cut) = due.iter().map(|d| d.2).max() {',
     '    if let Some(cut) = due.iter().map(|d| d.2).max().filter(|_| false) {', ANSWERS),
    ("an answer built after the cut goes too", S,
     '.filter(|o| o.uploaded < cut)', '.filter(|_| true)', ANSWERS),
    ("the archive cache keeps its expired answers", K,
     '        [format!("clone/{n}/"), format!("archive-cache/{n}/"), format!("compose/{n}/")]',
     '        [format!("clone/{n}/"), format!("clone/{n}/"), format!("compose/{n}/")]', ANSWERS),
    # F289 (BF-84): a learner goes only where the install has a site, and reads with none near say so.
    ("a learner is placed in a region with no site", T,
     '    if sites.contains(&reads) {\n        return Some(reads);\n    }',
     '    if sites.contains(&reads) || !sites.is_empty() {\n        return Some(reads);\n    }', LEARN),
    ("reads with no site near place nothing in silence", T,
     '    if rates.is_empty() {', '    if rates.is_empty() && false {', LEARN),
    # F295 (BF-84): the sweep and the fold audit run in separate invocations.
    ("the audit trigger runs the sweep", 'workers/site/src/lib.rs',
     '        AUDIT_CRON => CronJob::FoldAudit,', '        AUDIT_CRON => CronJob::Sweep,', CRONS),
    ("a deploy path installs only the sweep trigger", 'workers/site/deploy.mjs',
     'const SITE_CRONS = ["*/15 * * * *", "7,22,37,52 * * * *"];', 'const SITE_CRONS = ["*/15 * * * *"];', CRONS),
    # F291 (BF-84): an idle isolate's last SLO minute is sent, once.
    ("a flush leaves the open minute unsent", 'crates/release/src/traffic.rs',
     '        std::mem::take(&mut self.rows)\n    }\n\n    pub fn add',
     '        Vec::new()\n    }\n\n    pub fn add', SLO),
    ("a flush sends counts it already sent", 'crates/release/src/traffic.rs',
     '        std::mem::take(&mut self.rows)\n    }\n\n    pub fn add',
     '        self.rows.clone()\n    }\n\n    pub fn add', SLO),
    ("no flush is ever armed", 'crates/release/src/traffic.rs',
     '        let due = now_ms >= self.next_arm;', '        let due = false;', SLO),
    # F314: the bad-minutes query compares `minute` with a number, not a function Basin SQL lacks.
    ("the bad-minutes query calls to_unix_timestamp", 'cli/src/alerts.rs',
     'WHERE minute >= {} GROUP BY', "WHERE minute >= to_unix_timestamp('{}') * 1000 GROUP BY", SLOQ),
    # F313: the builder drops a chain built before the cut, and the sweeper's purge is recorded once it all ran.
    ("compose/ is kept past an expiring run", K,
     ', format!("compose/{n}/")]', ', format!("clone/{n}/")]', ANSWERS),
    ("the purge is recorded with deletes left or failed", S,
     '        && plan.actions.len() <= taken\n', '        && true\n', ANSWERS),
    ("a recorded run is purged again on every sweep", S,
     '.filter(|e| purged.get(c) < Some(e))?;', '.filter(|_| true)?;', ANSWERS),
    ("a sweep late past the old window purges nothing", G,
     '            Some(cut) => (now >= cut).then_some(cut),',
     '            Some(cut) => (now >= cut && now.0 < cut.0 + 3 * self.windows.consumed_keep_ms).then_some(cut),',
     ANSWERS),
    ("the builder installs a chain built before the cut", 'crates/git/src/compose.rs',
     '        Ok(io.uploaded(h).await?.is_none_or(|at| at < cut))',
     '        Ok(io.uploaded(h).await?.is_some_and(|at| at < cut))', BUILDER),
    # F295: the sweep charges each R2 call and leader read to the run's subrequest budget, and resumes.
    ("a lookup past the budget is still asked", S,
     '        if !self.meter.take(1) {\n            self.meter.unasked', '        if false && !self.meter.take(1) {\n            self.meter.unasked',
     CALLS),
    ("actions run past the budget", S,
     '.take_while(|a| meter.take(action_calls(a, &mut batches)))', '.take_while(|a| action_calls(a, &mut batches) < usize::MAX)', CALLS),
    ("a cut run resumes past the network it stopped in", S,
     '} else { Some(*n) };', '} else { all.get(i + 1).copied() };', CALLS),
    ("a network whose lookups outrun a run is retried at its start forever", S,
     'out.next = if first && meter.unasked.get() > unasked {', 'out.next = if false {', CALLS),
    ("listings are free", S, '        meter.charge(list_calls(l.len()));\n', '', CALLS),
    # F229: network GC's guards, the confirming run's hold, and the rescue in ingest only.
    ("a fork push after a Seen trusts its stale root dep", G,
     '    let seen = root_seen(core).map(|(r, _)| r);', '    let seen: Option<Index> = None;', NETGC),
    ("a fork push ignores the root's expiring network run", G,
     '    let expired = root.and_then(|d| d.net_expired);', '    let expired: Option<Index> = None;', NETGC),
    ("a confirming run trusts a member read before its Seen", G,
     'root >= e && m.read_at >= at);', 'root >= e);', NETGC),
    ("a network run ignores a member's ref moves", G,
     '                    if d.moves != m.moves {', '                    if false && d.moves != m.moves {', NETGC),
    ("an unconfirmed expiring run holds nothing", G,
     'self.network.iter().any(|(i, r)| *i == run && r.expired) && self.confirmed',
     'false && self.confirmed', HELD),
    ("a catch-up's missed base is never rescued", 'crates/git/src/catchup.rs',
     '    let ids = g.rescue();', '    let ids: Vec<PackId> = Vec::new();', RESCUE),
    ("a base missing after the rescue is retried as a lag", GOMAIN,
     '\t\tif unresolved(err) && rescue {\n\t\t\treturn 0, 0, 0, 0, 0, 424, err',
     '\t\tif false && rescue {\n\t\t\treturn 0, 0, 0, 0, 0, 424, err', GORESCUE),
    ("a fork chain commits the network's run", G,
     '.is_none_or(|(r, n)| n.root() != r) {', '.is_none_or(|(_, _)| false) {', NETGC),
    ("the rescue's side directory outlives its ingest", GOMAIN,
     '\tdefer os.RemoveAll(side)\n', '', GORESCUE),
]

if __name__ == '__main__':
    run(MUTANTS)
