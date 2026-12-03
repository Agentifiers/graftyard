# M7-WP5: a `Solo` group moves to `Tri` under a writer, in local workerd

Branch `m7-solo`, 2026-12-03, $0. The bed is `tests/solobed/run.sh`: three site scripts from the site's own build
(`workers/site`, `test-faults`) in one local workerd, one register group `repo:900301` bootstrapped as `Solo` on site 0,
then `/move` to a `Tri` record on sites 0, 1 and 2 while a writer posts one write every 20 ms. The design and decisions
are in `build/BUILD-PLAN.md` (M7-WP5) and `decisions/DECISIONS.md` ("`leave-evaluation`"). The hosted row is F248.

## Result: PASS

| Step | Error | ms into the move | Writes acked by then |
|---|---|---|---|
| `Grow { add: SiteId(1) }` | none | 934 | 56 |
| `Leave` | none | 161 | 62 |
| `Grow { add: SiteId(2) }` | none | 1854 | 120 |
| `Leave` | none | 55 | 124 |
| `Done` | none | 5 | 125 |

- The move took 3,898 ms. The writer posted 146 writes, 125 of them during the move: every one returned 200 and acked,
  with no refusal and no `notLeader` left unanswered.
- The final config is `normal` with voters `repo:900301#1#f0`, `#2#f1` and `#3#f2`, home site 0.
- Each of the three members holds writes 0 to 145, in order, both in its fold and on disk.
- workerd logged no wasm trap.
- A rerun after rebasing onto main `33d5cc6a` (raft and the site's member changed under the branch) passed the same way:
  steps in 4,095 ms, 141 writes with 121 during the move, all acked, each member at commit and applied 147 with 141
  values in fold and on disk, no trap.

- With F249 (branch `m7-solo`, after main `a8361460`), the bed first runs the CLI as a customer would on a new
  evaluation install: `graftyard init --evaluation`, `genesis` with a vendor key, `sign` with the customer key, the two
  new sites and their latency rows as `sites add` records them, then `leave-evaluation`. With the vendor key it
  answered "that is the vendor key: only the customer key signs a LeaveEvaluation" and wrote nothing; with the customer
  key it signed an intent to `Tri` on sites 0, 1 and 2, home 0, adding sites 1 and 2, which its own `decide` accepted.
  The group then moved to that record: steps in 4,014 ms, 141 writes with 121 during the move, all acked, each
  member at commit and applied 147 with 141 values in fold and on disk, no trap.

## What the bed changed in the driver

The first run failed with workerd's 10,000-timer cap: a back-to-back writer queued timers faster than the site retired
them. The driver now writes every 20 ms (`WRITE_EVERY_MS`), and campaigns again when a `notLeader` names no leader.
Neither change touches the site script.

## Run it

```
OUT=/tmp/solobed bash tests/solobed/run.sh
```

It builds the site once (cached under `$OUT/out`); remove `$OUT/state` and `$OUT/dev.log` before a rerun.
