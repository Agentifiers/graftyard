# F165 rerun + restore home on graft-m6a: the order, written before the cell starts (2026-12-01)

Main a596748a (carries a826cf3a, `f165-restart-budget`). Orchestrator GO of 12-01, m6a cap $75 (working stop $74.50).

State at start: Release count 171, no intent current, drained [] (graft-ops undrained A at index 170 after the
fault lapsed), every group from the morning's `ReplaceMember{0 -> 3}` on the spare, 0 shard containers.

Deploys:
- Sites a, b, c and the spare from a596748a, with a new gitshard image built from a596748a (containers/git changed).
- The edge from a596748a too: F165's read gate runs in the edge (`workers/edge` `spread_read` ->
  `graftyard_lookup::read_spread_traced`), so the fix is not exercised without it. `FORMATS_ENABLED` kept as live.
- Not Workflows or graft-ops: no change under workers/workflows or workers/ops since bbe4a240.

Order (restore first, then the fault with the groups home, as the orchestrator allowed):
1. Save the pre-day versions; site day; edge; loop gate 15 min (orchestrator's thresholds). A non-sweep fail:
   roll back to the pre-day versions and stop.
2. Restore home: no lift or undrain is needed (the fault lapsed at 12:03:55Z, A is already Normal). Snapshot every
   chain's config before; `RestorePlacement{0}` (customer); watch the coordinator to `IntentDone`; t0 = the last
   moved group's end.
3. F168 on A: read every gitshard app's instances with started_at at t0+5, +10, +12, +15. Pass: 0 running at +15
   apart from shards this cell's pushes warmed. No hand kill before +15.
4. Home judge: every group held on the spare before the restore back on [0, 1, 2], `normal`, none on the spare,
   its home as at 11-30's `before` (`tests/m6/raw/m6a/bm6-span/configs-before.json`), 0 short; bm6-span's 36 acked
   registers read back.
5. F165: precheck authz:7663093's leader is on A (site 0). Pushes every 20 s for 12 min; fault site 0 at push +2 min
   with FAULT_MS 12 min (no SiteLost: the failure measured at fault +31 s is before any loss decision). Lift at the
   lapse. Pass: 0 pushes failing before an ack, 0 `spread: shed` lines naming authz:7663093, every acked tip an
   ancestor of main in a fresh clone; every `unanswered` line read for whether its read took the restart wait.
6. After the lift: groups still on [0, 1, 2] (config unchanged by a fault); kill only the shards the pushes warmed,
   after the lift; 0 containers; loop gate 30 min from the lift, which is the last state change ("after home").
Stops: m6a total $74.50, two fails on one cause, a loop gate fail (roll back), each reported at once.

## Can a 12-min fault with no SiteLost start a move? (checked before step 5, the orchestrator's ask)

No ReplaceMember: graft-ops' `auto_replace` (`crates/release/src/ops.rs`) signs one only for a site with a
customer-signed `SiteLost`, or one drained for `ZERO_ACKS` (`crates/release/src/group.rs`, 24 h) that both other sites
read `silent` over that window (`gate::loss`). Neither can happen in 12 minutes.

A drain can: `auto_drain` drains a site both other voter sites read `burning` (at least `DRAIN_BURN` 5% of at least
`MIN_CALLS` 300 calls missed over `DRAIN_WINDOW`, 5 min; `crates/release/src/gate.rs`). A drain-key drain moves no
group (no intent), and it undrains on its own once both sites read A calm over `UNDRAIN_AFTER` (15 min). Neither of
this morning's or 11-30's faults drew one before their `SiteLost` (10 min in both).

Chosen: keep FAULT_MS at 12 min. If graft-ops drains A, the cell waits for its undrain (calm 15 min after the lift)
and counts that time in the 30-min loop gate's start.

## As run, before the fault

- authz:7663093 had no leader after the restore (all three followers, term 10). The first push attempt elected f1 on
  site 1 (term 11), so the leader was moved to A by the member's own `/transfer` (`{"to":0}`, bench `/member`, 16:49Z):
  `#5#f0` on site 0 led at term 12 (`authz-transfer.txt`). No config changed.
- The first `f165-pushes.sh` start (16:48:54Z) failed its initial clone: the edge's POST upload-pack answered 500
  while net 131072's shard on A was catching up (1.1 s `up`). Two clones at 16:50:01 and 16:50:08Z succeeded; the
  push loop was started again at 16:50:24Z. That clone is not a push and is not counted in F165's line; it is noted
  here and in the result.
