# M7-WP5: BF-64 on graft-m7ev

BF-64 (`build/BUILD-PLAN.md`, M7-WP5): `LeaveEvaluation` on a Cloudflare `Solo` install under write load, and
separately a vendor-signed `LeaveEvaluation`. It also carries BM-7's "A `Solo` group moves to `Tri` under load with no
failed write". The lead's GO (T-01a17bda, 2026-12-03) set the terms below. The driver is `tests/m7/hosted/bf64.sh`,
with `bf64-seed.mjs` and `bf64-writer.mjs`; its raw logs are under `tests/m7/raw/bf64/`.

## Terms, recorded before the run

- **Install.** A fresh evaluation install, `graft-m7ev`, made with `graftyard init --evaluation`. Its genesis names a
  vendor key and places every system chain `Solo` on site 0 (enam). It is built from origin/main as it stands after
  2026-12-04T00:00Z (`LEAVE_RULES_FROM`), and it starts after that time. No existing install is touched; graft-m4a is
  not involved.
- **Stops.** $10 on the `graft-m7ev` prefix (`tests/fanout/acctcost.py`), counted from $0 at the row's start. If the
  spend reaches $9 before `IntentDone`, the writer and the move stop (graft-ops' cron off) and the row records a
  partial.
- **The counted no-failed-write window** runs from the commit of the customer's `LeaveEvaluation` intent (its entry's
  time in the `Release` group) to the commit of its `IntentDone`. Every write the writer sent in that window must be
  acknowledged, and every acknowledged write, in or out of the window, must read back. A failed write in the window
  fails the row's BM-7 clause.
- **Step 3's restart is not counted.** The site day that binds the new sites to site a (step 3) restarts the `Solo`
  group's only member. A `Solo` site day always restarts its only member, and an evaluation install carries no SLO.
  The writes that fail between the start of `grow` and its end are counted separately and reported. They are not a
  fail.
- **Step 4 runs before step 5.** The vendor-signed `LeaveEvaluation` must answer 422 `WrongSigner`. After it, the view
  must still show the flag set and every system chain `Solo`, with nothing current.
- **Pass.** Every system chain's record and every owner's record end `Tri` on sites 0 to 2 with `moving_from` clear.
  Every group's registry row names sites 0 to 2. No acknowledged write is lost. `Placement::solo` is refused
  afterwards (`placement set <owner> solo`). The vendor-signed `LeaveEvaluation` is refused.
- **Teardown.** In M7-WP1's order (`deploy/install/README.md`, "Teardown"): queue consumers, scripts, container
  applications, buckets (emptied first), queues; then Workflows, store secrets and the image. A read-back finds nothing
  named `graft-m7ev`, and a 15-minute idle meter read on the prefix follows.

## Plan

| Phase | What |
| --- | --- |
| `start`, `keys`, `image` | Pre-checks, keys (customer, release, vendor, executor, drain), the git shard image |
| `init`, `genesis` | `init --evaluation`, `sites add` site a (enam), its site day; genesis with the vendor key, `sign`, the test-faults edge with graft-m4a's 56 formats, `install` (every `Tokens` and `Names` shard created on `Solo`) |
| `ops`, `seed`, `writer start` | The bench, a customer `Keys` naming this row's executor and drain keys; orgs `bf64a`, `bf64b` and user `bf64u` on `Solo`, a repository and issue #1 each; the writer: 1.5 issue comments per second on each of the three repositories and a push to `bf64u/r3` every 10 s |
| `grow` | `sites add` site b (weur) and site c (apac); the site day for all three sites; the edge, bench, Workflows and graft-ops with three sites |
| `vendor` | The same intent signed by the vendor key, posted: want 422 `WrongSigner`, and no change in the view |
| `leave`, `watch` | `graftyard leave-evaluation` with the customer key, posted; the view each minute until `IntentDone` |
| `check` | The writer stopped and every acknowledged write read back; the records, registry rows and configs; `Placement::solo` refused |
| `teardown`, `spend` | As above |

## The driver at $0, before the run

On 2026-12-03, before the GO's start time, the seed and the writer ran against a local bed: three site scripts and the
test-faults edge from main `a7b2675a` in one `wrangler dev`, with every system record `Solo` on site 0. The bed has no
git shard container, so it seeded with `BF64_INIT=0` (no README commit), and every push and clone answered 503. Groups
a genesis creates (`ids`, the repositories' `Names` shards) were made first through `/_bed/identity`.

- The seed made the orgs `bf64a` and `bf64b` and the user `bf64u` on `Solo`, then `bf64a/r1`, `bf64b/r2` and
  `bf64u/r3` through the REST routes, each with issue #1.
- The writer's 30 s at 2 comments per second per repository: 93 comments, all 201. Three clones answered 503 and were
  logged as failed writes, and the comment loops kept going.
- `verify`: 93 acknowledged, 93 found. With a forged acknowledged comment added, `verify` named it lost and exited 1.

## Result

Run on 2026-12-04 from 00:16:57Z (`start.iso`) on m7-solo rebased onto origin/main `147f930f`, with the site, edge,
CLI and image built from `c512b7a9`. The moves, the writes, the vendor row and the refusals pass. Registry rows still
name only site 0 after the move, so that pass clause fails (see "Registry rows keep `sites: [0]`" below). Spend was
$2.49, teardown left nothing, and the idle read was $0.

### Timeline (UTC)

| Time | What |
| --- | --- |
| 00:18:59 | `init --evaluation` (install `01M8Z6MSH53T7ZK1WE8EVENB7E`, `evaluation = true`), site a (enam) deployed |
| 00:23:10 to 00:28:54 | `install`: genesis `e4783ccb…` committed at index 3, every system chain `Solo` on [0]; all 3072 `Tokens` shards; 4 of 64 `Names` ranges did not start (`names:105`: no answer within 240 s), and a rerun created all 1024 |
| after 00:29 | `ops`: the bench, the customer `Keys` (keys-1), the executor, drain and deploy-token store secrets; `seed`: `bf64a/r1` (65536), `bf64b/r2` (196608), `bf64u/r3` (327680), issue #1 each; the writer started |
| 00:34:58 to 00:41:18 | `grow` (step 3, not counted), below |
| before 00:41:52 | `vendor`: 422 `WrongSigner`, the view unchanged (flag set, every chain `Solo`, nothing current) |
| 00:41:52 | the customer's `LeaveEvaluation` (intent `01M8Z804FZRMEF8XZQ6XE2DRWZ`) committed at index 2 |
| 00:50:34 | step 0 (`Release`) |
| 00:55:31 | step 1 (`Ids`) |
| 01:05:31 | step 2 (`Names`, 1024 groups) |
| 01:25:35 | step 3 (`Tokens`, 3072 groups) |
| 01:30:32 | step 4 (owners: 4 owners, 8 groups) |
| 01:30:34 | `IntentDone` at index 8 |

graft-ops' executor runs every 5 minutes, so each step takes at least 5 minutes. 4,098 group instances moved through
the move Workflows, and none errored.

### Step 3, not counted

`sites add` for site b succeeded. The first `sites add` for site c failed twice. First, site c's probe answered a
Cloudflare 1101 HTML page and `wrangler queues create graft-m7ev-prsync-c` failed with code 10013. On the second try,
the join on site 0 answered HTTP 500. The site day for all three sites was retried by hand from 00:39:31 to 00:40:44
and passed. A third `sites add c` then measured every pair: 0–1 74 ms, 0–2 214/160 ms, 1–2 247 ms. The edge, bench,
Workflows and graft-ops were then deployed with three sites. 1,070 writes fell in the window, and none failed: site a's
restarts did not fail a write the writer sent.

### Writes

| | Writes | Acked | Failed |
| --- | --- | --- | --- |
| Whole run | 8061 (7717 comments, 344 pushes) | 8061 | 0 |
| Counted window, 00:41:52 to 01:30:34 | 6635 (6343 comments, 292 pushes) | 6635 | 0 |
| Step 3, 00:34:58 to 00:41:18 | 1070 | 1070 | 0 |

`verify` read back all 8061 acknowledged writes and found none lost (`check.log`).

### Records, configs and refusals

- The view after `IntentDone`: `evaluation` false, nothing current, sites [0, 1, 2], and `Release`, `Ids`, `Names`
  and `Tokens` each `Tri` on [0, 1, 2], generation 2, home 0, `moving_from` null.
- The owner records for 1, 7640001, 7640002 and 7640003 are each `Tri` on [0, 1, 2], generation 2, `moving_from` null.
- Each of the nine seeded chains (`release`, `ids`, `authz:1`, the three owners' `authz`, the three repositories) has a
  normal config with voters `#1#f0` on site 0, `#2#f1` on site 1 and `#3#f2` on site 2, home 0
  (`configs-after.json`).
- `placement set 7640001 solo` was refused: "a Solo placement needs the install's signed evaluation flag".
- A second customer-signed `LeaveEvaluation` answered 422 `Rejected`: "LeaveEvaluation needs the evaluation flag".

### Registry rows keep `sites: [0]`

The registry snapshot after the move holds 12320 rows for 4107 chains. The newest row of 4106 of those chains says
`sites: [0]`, and only one says [0, 1, 2]. For example, `release#2#f1` on site 1 and `release#3#f2` on site 2 both
say [0]. Each row's site, member name and generation are right; only `sites` is stale.

The cause is in the code: `Routes::join` (`workers/site/src/member.rs`) writes its row with `join.record.sites`, and
the `MoveStep::Grow` arm of `/move` passes the chain's old record (`Solo` on [0]) as the join's record, not the target
`to`. `MemberRegistry`'s doc (`crates/types/src/registry.rs`) says a member "rewrites it on each config change", but
nothing does, and the `Swap` arm also joins with the old record. So this gap is older than M7-WP5: a `Tri` move to
other sites leaves the same stale `sites`. `Grow` makes it plain because one site becomes three.

Effect: `RegistryRow::record()` reads a one-site row as `Solo` on that site, so a caller with no record of its own
(`registry_record` for a cold isolate's `Release`, `export_feed`'s swept rows, `fold_audit`'s homed rows) sees the
moved chain as `Solo` on site 0. A lookup still finds the real `Tri` config from the members the row names. This fails
the planned pass clause "every group's registry row names sites 0 to 2". The fix needs a decision: join with the
target's sites in the `Grow` and `Swap` arms, or rewrite each voter's row when its config changes, as the doc says.

### Spend and teardown

- Spend on the `graft-m7ev` prefix: $2.49 at 01:33:38, under the $9 partial line and the $10 stop.
- Teardown, 01:36:23 to 01:38:22 (`teardown.log`), in M7-WP1's order: 3 queue consumers, 7 scripts, 3 container
  applications, 3 buckets (61, 0 and 17 objects emptied first), 3 queues, 3 Workflows, 3 store secrets, and the image
  `graft-m7ev-gitshard:c512b7a9`. Read-back: `scripts [] containers [] buckets [] queues [] workflows [] secrets []
  images 0`.
- Idle meter read, 01:38:22 to 01:53:22: $0 on the prefix (`spend.log`). The account's $0.52 in that window is other
  installs' (graft-m7e, graft-m4a). After teardown, `acctcost.py` cannot name a deleted namespace or container
  application, so a read after teardown prices the prefix at $0 even for the run's own hours: the whole day reads $0 on
  the prefix. The row's spend is the last read before teardown, $2.49; teardown's two minutes add almost nothing.

### Driver fixes after the run

`check` read the step-3 window up to the first `grow end` line, but a retried site day writes a second one. It now
reads to the last one. It also asked the bench for configs with each chain's first `sites` entry as its site. That was
site 0 for every row, given the stale rows above, so every config came back null. It now passes each row's own `site`.
The figures above come from the corrected queries.
