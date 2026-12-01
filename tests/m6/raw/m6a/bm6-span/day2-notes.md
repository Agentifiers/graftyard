# BM-6 span row (days 2 and 3), graft-m6a, from 2026-11-28

Run by schedule 78a63cd0 from origin/main, which carries the day-1 raws (bm6-day1 ef9b0db8, merged as 7e2ba8dd).
Register chains at BASE=8000; bm6 (repository 131072) was seeded on day 1 (`tests/m6/raw/m6a/bm6/`).

## Rules written before the span (orchestrator ruling, 2026-11-27)

1. No teardown during the span, and no graft-m6a script deployed during it, a scratch or kill Worker included:
   BM-6 passes only if no script version is created, and a scratch Worker on the install would put that pass line at
   risk however it is counted.
2. An hour after the ReplaceMember's IntentDone, read the containers and record what they show. If R67's move-warms
   have not lapsed by then, that is a finding against R67, not a BM-6 fail. They are torn down with
   `bf50-teardown.sh` only after the span's verdict is written.

## Start

(The span's first run adds the start time and the main head here, before `create`.)

## Lifeboat readiness (before `before`)

The Lifeboat thread confirmed its copy current on 2026-11-30, ahead of the 06:05Z start. Its bundle was built from
70aa964b (R2, release fd2dc2f9…), its decoder reports fd2dc2f9, and it came up at 05:05:47Z and caught up from 11-27
in about 30 s. It holds 3,159 chains, owed 0, no halts, current_at lag 2 to 12 s (one 59 s sample), sampler from
05:07:57Z. bm6 (repo:131072) is at 207 with main d59606c6, f 942c6be8, refs/pull/1/head 942c6be8 and
refs/pull/1/merge 472c144c, matching the edge. An enrolled clone matched at 05:07Z and passed `fsck --strict`. The
lifeboat token answers 200 on /api/v3/user. So the span's run may go to `before` and the fault.
The lifeboat's 3,159 chains against the registry's 3,160 (04:42Z): the one it lacks is repo:0, which never committed
an entry (commit 0, no config), so the feed never named it. That is by design. Every tokens shard is held, and so are
tokens:953 and repo:6201 (Lifeboat thread, 11-30).

## Start

Started 2026-11-30T06:06Z from origin/main 6eec7be2 (branch bm6-span). Nothing under tests/m6/ or cli/ changed after
a8631a1e; the CLI is the 11-27 build from 70aa964b. Spend at the start: day 11-30 $0.28, install total $50.94.

## Operator intervention: the spare's idle shards killed (F168), 2026-11-30

- R67 did not lapse on the spare [measured]. graft-m6a-spare-wnam-gitshard had 75 containers running at 07:03:57,
  07:06:56, 07:11:33 and 07:13:43Z. All started 06:48:44 to 06:48:47Z (the move's warm asks, `spare-0704.json`), and
  their groups' moves completed 06:49:08 to 06:50:10Z, so each ran 23+ minutes past its move against PROMOTE_LAPSE's
  10. Networks 6001-6024, 7001-7024, 8001-8024, 6099, 65536 and 131072. The spare app cost $0.72 for 07:00-07:05Z,
  about $9 an hour. Hypothesis, not read: `GitShard::new()` resets the 6 h INACTIVITY on an object that restarts
  while its container runs, overwriting the 10-minute lapse (AM2 reads it).
- Orchestrator ruling: kill them now, on cost, through a scratch Worker outside the install's prefix. The scratch
  Worker `bm6-shardkill-scratch` (tests/fanout/shardkill/index.js, one binding SHARD_3 to graft-m6a-spare-wnam's
  `GitShard` by script_name, a one-time token) was deployed 07:13:43Z and deleted 07:14:38Z (55 s). It called each
  of the 75 shards' own `/teardown`: 75 of 75 answered 200 (`kill-1.jsonl`, `kill-1-meta.json`). repo:0 and
  tokens:953, still running to ASKS_MAX, have no spare shard and were not touched.
- After: 0 active on the spare at 07:15:20Z. Every graft-m6a-* script's version list was byte-identical to
  `versions-before.jsonl` at 07:15Z, so the install's "no script version is created" line is scored on the install's
  scripts and is untouched by this harness intervention. Row $5.09, day $5.39 at 07:15Z.
- Still up, not touched: git#0/1/2#net:131072 on sites a, b and c (the client pushes keep a day's warm) and
  git#1#net:6204 on site b.

## After (09:13Z), and the spend rulings

- `after`'s lines all PASS (judge.jsonl): versions_same, line2 (3,169 of 3,169 held moved, short 0, 4 controls
  untouched, 23 excluded), signers (executor only on 157 to 159), line3, campaign (3,196 complete, 3,195 elected).
- groups.jsonl repair: 16 parallel readers appending to one file interleaved tokens:953's 20 KB line with another,
  and the judge failed to parse. The 2 broken lines were dropped and the 4 groups they had cut off (tokens:713, 717,
  953, 976) read again one at a time; no other line changed. `bf50-row.sh` now writes one file per reader and merges
  them after, before `home` runs (checked offline: 400 readers' 9 KB lines, 16 at a time, all parsed).
- Orchestrator ruling (09:15Z): kill the 4 left after the lifeboat gate (10:04Z); kill every move's warms within
  about 5 min of its last move during restore2 and home (`bm6-shardkill.sh`, a scratch Worker outside the prefix);
  start restore2 only if row + estimate + $0.50 is at most $10, else ask (a $13 row stop is with the operator).
- Kill 2 (10:05:39 to 10:06:12Z, after the lifeboat gate closed at 10:04:19Z): `bm6-shardkill.sh` (the scratch Worker
  for all four sites, deleted at once) stopped git#1#net:131072, git#2#net:131072 and git#1#net:6204 (200 each).
  git#0#net:131072 on the faulted site A answered 503 six times and is left up, as ruled (`kill-2.jsonl`). At
  10:06:51Z: site-a 1, every other gitshard app 0; versions identical to `before`; row $6.62, day $6.92.
- Ruling (10:10Z): wait for the operator's $13 before restore2; read git#0#net:131072 hourly; kill it at once at the
  lift if still up; recompute the gate at the lift with the real row, and otherwise hold after the lift (groups on
  the spare, no restore, no teardown) until a ruling.
- Lifeboat gate (Lifeboat thread): 08:04:19 to 10:04:19Z. All 5 rounds (08:08, 08:35, 09:05, 09:35, 10:05Z) passed
  with the edge blocked: `gh pr list` and `gh api pulls/1`, clone and fetch matching main 6a994948 and f 942c6be8,
  fsck, 0 halts, 0 traps. Edge unblocked 10:06:03Z, bundle down 10:10:01Z. LifeboatAdd and the R2 read token stay
  until after home. The feed wrote objects at 10:07:59Z and 10:09:45Z (a commit about 10:07Z, right after kill 2's
  teardowns; which chain is not read) and the copy took both.
- 13:05:54Z: git#0#net:131072 on site A still running past the 6 h INACTIVITY mark (about 12:45Z), so the shard's
  renewal alarm keeps a client warm alive (WARM_FOR 24 h from the 06:45Z pushes) [inference from `renewal`]. Row $7.04,
  day $7.34, about $0.14 an hour. Projection at the lift (about 06:37Z 12-01): about $9.5.
- Operator approval (16:05Z 11-30): BM-6's row stop is $13 for this span only; day $20 and total $70 unchanged. Gate
  at the lift: real row + restore2-and-home estimate with the warm kills + $0.50 at most $13.
- F173 rule (01:10Z 12-01): no site day, site deploy or graft-ops redeploy on graft-m6a from main >= 1b6d4bb9; the
  span's remaining steps use the deployed (pre-F173) scripts and deploy only the scratch shardkill Worker outside the
  prefix. Member DO requests per minute are read after each step (`tests/m6/hosted/bm6-dorpm.py`): baseline site
  scripts 537 rpm (11-30 12:00-13:00Z), 743 (23:00-00:00Z), 664 (00:30-01:00Z 12-01); 16,479 during the moves
  (06:00-06:59Z 11-30), 1,171 and 1,393 after them (08:00Z, 10:00Z).
- 06:05Z 12-01: row $9.38, site-a 1 active (git#0#net:131072), site DO 801 rpm (05:00-06:00Z), view drained [0].
- Lift 06:36:50Z: /fault off answered 200 on sites 0-3. Kill `lift` (min_up_s 0) right after: scratch Worker up
  06:36:54Z, down 06:37:05Z, 1 shard, code 200; site-a active 0 at 06:38:24Z (git#0 stopped). Site DO 326 rpm
  (06:22-06:37Z). Row $9.46 at 06:38Z; gate 9.46 + restore2 1 + warms 1 + home 0.3 + 0.5 = $12.26 <= $13: go.
- graft-ops undrained A at 07:06-07:07Z (view `drained` [] at 07:07:13Z; entry 160 SiteMode{0, Normal}).
- restore2 07:07:22Z: RestorePlacement{0} committed 201 at index 1342 (Release 161, id 01M8R6VVSNAAAAAS1CZX4WH2V0).
  Coordinator: rows 07:08:19-07:12:04Z, starts, polls from 07:12:04Z. Group instances 07:10-07:12Z; tokens:2006 and
  tokens:57 completed in 7 asks each and removed their #6#f0 spare member (both return home); tokens:953 and
  repo:6201 completed in 2 asks. The polls stop at chain index 8, repo:0 (no config, never committed), which asks to
  ASKS_MAX (720 x 5 s, about 08:10Z) as in the replace; IntentDone waits on it.
- site-a gitshard had 75 active at 07:13:51Z (the restore's warms). Kill `3` (min_up_s 0): scratch Worker up
  07:18:13Z, down 07:19:02Z, 75 shards, 75 answered 200; site-a 25 at 07:19:32Z, 0 at 07:20:10Z.
- Site DO rpm (2-min buckets): 07:05 200, 07:08 336, 07:10 324,066, 07:12 85,069, 07:14 820, 07:16 2,034, 07:18 2,160,
  07:20 743. The move's burst, ending with the moves, not F173's loop shape. 07:08-07:23Z average 55,348.
- Cost: 07:10-07:20Z $2.43 (containers $1.24, DO rows $0.69, duration $0.48, requests $0.13). Row $11.90 at 07:21Z;
  projection to home's end with repo:0's hour, home and its kill about $12.5 <= $13.
- Watch during repo:0's asks (orchestrator watchdog 07:35Z, working stop $12.75): row $11.92 07:37Z, $11.95 07:53Z,
  $11.95 08:09Z, $11.96 08:25Z; site DO rpm over the prior 15 min 1,129, 1,253, 366, 668. The asks cost nothing
  visible and the rate stayed flat under 2,000.
- repo:0's group instance ended unmoved at 720 asks (08:19Z: "no live joined voter quorum without site 3"). The
  coordinator then polled 200 chains a minute and completed 08:30:55Z: groups 3,196, unmoved [repo:0]. IntentDone
  for 01M8R6VVSNAAAAAS1CZX4WH2V0 at Release index 163 (seen 08:33Z). `coordinator-restore2.json`.
- 08:33Z: containers all 0; row $11.97; site DO 1,072 rpm (08:18-08:33Z). Home gate 11.97 + home ~0.3 + 0.25 =
  $12.52 <= $12.75 working stop: go.
- home 08:33:57-08:58:22Z: rows 12,782, chains 3,196, unread 1 (repo:0). versions_same true. Judge: home pass
  (3,173 judged, 3,169 held on A and all 3,169 back on [0,1,2] normal, 0 short, 23 excluded: the 18 idle tokens,
  repo:0 and the 4 unjoined); signers pass (155-163: SiteLost customer, SiteMode drain, replace path 157-159
  executor, SiteMode Normal drain, RestorePlacement customer, 162-163 executor); writes pass (36 acked chains, 36
  present, 0 missing).
- Excluded chains: tokens:2006 and tokens:57 are home, normal on [0,1,2] with a new member #7#f0 on A (the restore
  removed the spare's #6#f0; #5#f0 never answered). tokens:953 and repo:6201 kept their before config (gen 1, never
  moved). repo:0 has no config, unmoved in both moves (720 asks each).
- Push tips: fresh bare clone through the edge at 08:59Z (13.5 s): main 6a994948, f 942c6be8; all 15 acked tips in
  `bm6/pushes.jsonl` are ancestors of main, 0 missing; fsck --strict clean.
- Kill `4` (min_up_s 0): scratch Worker up 08:59:21Z, down 08:59:31Z, 1 shard (git#0#net:131072, the clone's warm),
  200; every gitshard app 0 instances at 09:00:54Z. Version lists byte-identical to `versions-before.jsonl` at 09:00Z.
- Spend at 09:01Z: row $11.98 (acctcost, prefix graft-m6a, from the row start); day 12-01 $3.43; install since 11-01
  $62.94. The `spend` phase's own reading: $8.05 (containers $5.16). Site DO 1,692 rpm (08:44-08:59Z, home's reads).
- Lifeboat teardown: the Lifeboat thread deleted the R2 token `graft-m6a-bm6-lifeboat-read` (re-read 1003), removed
  its hosts lines and stopped its services (09:02:39Z). `graftyard lifeboat remove --host lifeboat.bm6.test`
  (customer key) at 09:03:04Z committed 201 at member index 1354: Release index 164, `LifeboatRemove`, signer
  b6b987 (customer). Release view (relview, which now prints the fold's `lifeboats`): through index 163
  `{"lifeboat.bm6.test": "9a07d2"}`; at count 165 `{}`. Version lists still byte-identical to `before` at 09:05Z.
