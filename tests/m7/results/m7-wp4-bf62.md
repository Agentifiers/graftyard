# M7-WP4: BF-62 scaled split on graft-m7w4 (2026-12-03): blocked before the split

This row was to run BF-62, BF-9's split half and LF-17's hosted line as a scaled split on a fresh install, with the
lead's GO (T-01a17bda, option (b)). The install was `graft-m7w4`: three sites (`graft-m7w4-site-{a,b,c}` in enam, weur
and apac), built from main `518e8a0b`. Every resource used the `graft-m7w4` prefix. The stop was $10 above the
install's spend at start ($0), and the load would have stopped at $9.

**Result: not run. The row stopped before the split, at $1.50.** Once `m7w/bf62` was seeded to about 422 MB per member
(below `CHILD_GROUP_AT`, as the scaled row planned), every REST write the load needed and the activity feed answered
503 "the repository is too large for this edge's tier read". The REST reads also answered 503. The failure is in the
edge's whole-tier read, not in the split: no `MetaSplit` was recorded, so no split ran. BF-62's "no metadata write
gets 503" would fail on the unsplit group before the split began, so a loaded split under these routes cannot pass at
this scale or at `CHILD_GROUP_AT`. Everything was then torn down, and the meter read idle.

## Steps

All times are UTC.

| Step | Time | Result |
| --- | --- | --- |
| Builds from `518e8a0b` | before 19:20 | The CLI; the site with `test-faults`; the git image `graft-m7w4-gitshard`, pushed and pinned by digest |
| `init`, `sites add` a, b, c | 19:20 to 19:42 | Site c's first two tries were refused at the latency check's `join` with a workers.dev 404 and rolled back cleanly; see "Fix" below |
| `apps init` (`--secret-prefix graft-m7w4-`) | 19:43 | The two Apps' keys, the MCP client secret and the sealing key, in the account's store under the prefix |
| Site day | 19:44 to 19:47 | `--test-faults --insights <store>/graft-m7w4-INSIGHTS_APP_KEY_A --edge-origin <edge> --var GRAFTYARD_SPLIT_KEEP=1 --var GRAFTYARD_LAST_PUSH=1` |
| Genesis, edge, `BED_TOKEN`, `install --genesis` | 19:47 to 19:53 | Edge with `--test-faults` and the 69-format list of graft-m7r plus 32.48 and 32.54 (70 formats; F124: formats through the edge's var). The `Release` group committed the genesis at index 3. The install's `Tokens` precreate loop was stopped, as on graft-m7r: shards are created on first use |
| Apps claims and registration | 19:54 | `graftyard-mcp` App 65536 and `graftyard-insights` App 131072, all seven commands `ok` through `/_bed/identity` |
| Tools edge, hook sink | 19:55 to 19:57 | `graft-m7w4-tools-edge` (raw member calls) and `graft-m7w4-hooksink` (`tests/m7/wp4/hooksink`) |
| Seed (`tests/m7/wp4/seed.mjs`) | 19:58 to 20:03 | User `m7w` (7400001) with a PAT. `m7w/bf62` (`repo:196608`). Agent refs `graftyard/a1/work`, `a2/work` (both `src/core/engine.rs`) and `a3/work` (`docs/guide.md`), with PRs #1 to #3. A hook on issues, issue_comment and pull_request. `graftyard-insights` installed on the repository (installation 7490001). Issues #4 to #200 |
| `graft-m7w4-ops`, mint key kid 1, edge with `--ops` | 20:05 to 20:07 | Installation tokens need `graft-ops` behind the edge's `OPS` binding; without it the insights consumer's `access_tokens` answered 503 "Binding `OPS` is undefined" |
| Insights, before the seed | 20:08 | PRs #1 and #2 carried `overlap:1`, #3 none. The new heads of a1 had `graftyard/overlap` ("1 overlapping ref(s), worst conflict") and `graftyard/provenance` check runs |
| Comment seed (`tests/m7/wp4/seedrows.mjs`) | 20:09 to 20:11 | 140,000 comment rows of 1,800 bytes by `/bench_seed`, on each member's current voter (site 1's had been replaced, `#5#f1`): 422,010,880, 421,965,824 and 421,965,824 bytes, metadata digests equal |
| `before` line (`tests/m7/wp4/row.mjs before`) | 20:13 | 100 of 100 bodies read by key through the leader. The feed answered 503, and labels and `/overlaps` read empty |
| Probes | 20:14 to 20:38 | Below |
| Teardown | 20:38 to 20:41 | Below |

## The blocker

From 20:13, after the seed, these answered 503 through the edge on every try (the last set at 20:37 to 20:38):

| Request | Status | Message |
| --- | --- | --- |
| `POST /repos/m7w/bf62/issues/5/comments` | 503 | the repository is too large for this edge's tier read |
| `POST /repos/m7w/bf62/issues` | 503 | the repository is too large for this edge's tier read |
| `POST /repos/m7w/bf62/releases` | 503 | the repository is too large for this edge's tier read |
| `POST /repos/m7w/bf62/git/refs` | 503 | the repository is too large for this edge's tier read |
| `GET /api/graftyard/v1/repos/m7w/bf62/activity` | 503 | the repository is too large for this edge's tier read |
| `GET /repos/m7w/bf62/issues/5`, `issues/1/labels`, `commits/{sha}/check-runs`, `/overlaps` | 503 | the repository's tier rows did not answer; retry (`#1#f2: not leader`, `every member asked shed the read: overloaded`, or `the leader answered no member's read index: overloaded`) |

A git push still landed (`graftyard/a3/work` at 20:21). The members were healthy by their own reading: applied
indexes within 2 of each other, `sqliteFull` 0 on all three, and no split state.

**Cause [code read, main `518e8a0b`].**
- **The writes and the feed.** These read the whole tiers (`Rows::All` in `workers/edge/src/api.rs`, `read_repo`; the
  feed through `api::read`). `TierRows::dump` stops at `ROWS_MAX` (50,000 rows) or `ROWS_BYTES_MAX` (8 MiB), and the
  edge answers an incomplete read 503 at `if !rows.complete` (`api.rs`, "the repository is too large for this edge's
  tier read"). 140,000 comments of 1,800 bytes are over both limits.
  - `command-rows` narrowed only lease, task, check-run, status and label-create commands
    (`decisions/DECISIONS.md`, "`command-rows`").
  - The other REST writes, a release and a merge read the whole tiers or a merge's rows, as F107 records
    (`decisions/OPEN-QUESTIONS.md`).
  - A comment, an issue, a release and a ref create are each one of those writes.
- **The narrow reads.** These went through the spread read and met overloaded members. The site scripts logged
  `memory access out of bounds` 120 times from 20:13:36Z to 20:37:26Z, on `/read`, `/raft` and `/entries` and on
  alarms, mostly site a's member. They also logged "Cannot invoke closure from previous WASM instance". No invocation
  ended `exceededMemory`.
  - The groups stayed leaderless: every `/status` read `role: follower` with `leader: null`.
  - The reason is not measured; F65's member memory bound is a candidate, not shown by any trace (F276).

Recorded as F275 (the whole-tier 503s, fixed by F107) and F276 (the traps and the leaderless group) in
`decisions/OPEN-QUESTIONS.md`. The lead's ruling (2026-12-03): BF-62 waits for F107, owned by this package's thread, and
reruns on a fresh graft-m7w4 with the same $10 stop; no partial that skips the comment-delivery line.

**What it means for BF-62.**
- **The pass line can't hold on these routes.** "No metadata write gets 503" can't hold on any repository whose
  metadata tier is over `ROWS_BYTES_MAX`, about 4,700 comments of 1,800 bytes. That covers every repository near
  `CHILD_GROUP_AT`, split or not, because:
  - the split keeps every row on the parent (only text moves to the child);
  - the slim shrinks the text but not the row count;
  - so the `ROWS_MAX` row bound still refuses a parent over 50,000 rows.
- **The narrowing comes first.** BF-62's load (comments, PR opens, merges, releases with tags) needs F107's narrowing
  (the plan's rows recorded on the member) before any hosted run can pass.
- **The earlier splits saw none of this.** B0-30's smokes and runs (`tests/am1/results/b030-split.md`) drove pushes
  and `/bench_seed` records, never these API writes, so they never met it.

## What did work

- A fresh product-style install of three sites, the insights consumer with its own `graft-ops`, and clusters and check
  runs on pre-seed agent refs, from main `518e8a0b`.
- `/bench_seed` to 422 MB on all three members, with equal digests, in under two minutes.

## Fix made for this row

`graftyard sites add`'s latency probe now waits for five of the probe Worker's own 401s in a row, up to 180 s
(`cli/src/sites.rs`, `Probe::start`). On site c, the probe answered its first 401 and then the platform's workers.dev
404 for a few seconds. The `join` landed on the 404, and `sites add` rolled the site back, twice. A standalone probe
Worker reproduced the flap: `404 404 401 404 401 401 ...`. With the fix, site c's third try joined (rtt 2 -> 0 243 ms,
2 -> 1 172 ms, 0 -> 1 85 ms, 0 -> 2 204 ms).

## Teardown

1. `tests/fanout/teardown.py --sweep`: no shard container left running.
2. The three `PrSync` queue consumers were deleted.
3. The scripts were deleted with `?force=true`: `graft-m7w4-edge`, `-tools-edge`, `-hooksink`, `-ops` and
   `-site-{a,b,c}`.
4. The three `gitshard` container applications were deleted.
5. The pack buckets were emptied (11, 9 and 4 objects) and deleted.
6. The three queues were deleted.
7. The five Secrets Store secrets were deleted: `graft-m7w4-MCP_APP_KEY_A`, `-MCP_CLIENT_SECRET_A`,
   `-INSIGHTS_APP_KEY_A`, `-MCP_SEAL_KEY_A` and `-mint-wrap-key`.

The read-back at 20:41:00Z found no script, container application, bucket (listed with `per_page=1000`), queue,
secret or Durable Object namespace with the `graft-m7w4` prefix.

## Spend

`PREFIX=graft-m7w4 tests/fanout/acctcost.py` from 19:20:15Z:

| Read | `graft-m7w4` |
| --- | --- |
| 19:20:15Z, start | $0 |
| 20:08:56Z, seeded, before the comment rows | $0.11 |
| 20:32:08Z | $1.47 |
| 20:39:31Z, before teardown | $1.50 |
| 20:41:10Z, after teardown | $0 (the meter prices by live script and namespace) |
| 20:41:10Z to 20:56:24Z, idle meter | $0; no container usage rows for the three deleted applications and no `graft-m7w4` Worker invocations in the window (GraphQL `containersUsageAdaptiveGroups`, `workersInvocationsAdaptive`); no `graft-m7w4` container application listed |

The meter prices only namespaces and applications that still exist, so after teardown it reads $0. The figure to
count for the row is the last reading before teardown, $1.50.

## Drivers

Under `tests/m7/wp4/`, all self-contained: no other install's files, and no token written to a log (`lib.mjs`, `scan`).

- `bed.mjs`: request files through `/_bed/identity`.
- `seed.mjs`: the user, the repository, the agent refs and PRs, the hook, the insights install and the issues.
- `push.mjs`: a new head on an agent ref.
- `seedrows.mjs`: the comment seed on each member's current voter.
- `row.mjs`: the `before`, `split` and `after` lines. Only `before` ran in the first run; all three ran in the rerun.
- `f275.mjs`: F275's routes, each tried in a row with its status and time (rerun).
- `f276.mjs`: each voter's role, applied index and memory every 5 s (rerun).
- `lib.mjs`: shared helpers.
- `hooksink/`: a hook receiver that records each delivery in arrival order.

# Rerun after F107 (2026-12-04): fails, $1.75, torn down

The lead's GO (T-01a17bda, 2026-12-04): the same row on a fresh graft-m7w4 from main `73ed50e5` (F107 merged as
`8452aaad`), the same $10 stop, the prefix `graft-m7w4-` read every 30 minutes; record which of F275's routes answer
and how fast; if F276's traps show, capture one trapping member's reads and memory, stop that clause, and carry on.

**Result: BF-62 fails.** F107 works: on the seeded ~422 MB tier the four writes F275 named answered 201, and no write
answered "too large for this edge's tier read". But site a's member of `repo:196608` went into a trap loop 12 s after
the seed ended and stayed in it for the rest of the row, so the group lost its leader every few seconds. Under the split's
load every metadata write answered 503: 2,980 of 2,980 in 11 minutes, by "not leader", "every member asked shed the
read: overloaded" or "the leader answered no member's read index". The split recorded `MetaSplit` and `MetaSeed` and
created the child, but never reached `MetaDropped`. The load was stopped at 03:30:14Z, and the install was torn down.

## Steps (rerun)

| Step | Time (UTC) | Result |
| --- | --- | --- |
| Builds from `73ed50e5` | 02:10 to 02:22 | CLI; site with `test-faults`; image `graft-m7w4-gitshard:73ed50e5`, pinned by digest |
| Row start | 02:12:10 | $0 on `graft-m7w4-` |
| `init`, `sites add` a, b, c | 02:16 to 02:25 | All three on the first try (the probe fix held); rtt 0 -> 1 100 ms, 0 -> 2 192 ms |
| `apps init`, site day, genesis, edge, `install --genesis` | 02:25 to 02:33 | Same flags and 70-format list as the first run; genesis `e457e9c8…` at `Release` index 3; precreate loop stopped |
| Apps claims and registration, tools edge, hook sink | 02:33 to 02:34 | App 65536 and 131072, seven commands `ok` |
| Mint key kid 1, `graft-m7w4-ops`, edge with `--ops` | 02:34 to 02:36 | Before the seed this time, so the insights consumer has tokens when the agent refs land |
| Seed, agent heads `pre1` | 02:36 to 02:41 | Same as the first run; PRs #1 and #2 `overlap:1`, #3 none |
| F275 probe `small` | 02:41 | Every route 200 or 201 (table below) |
| Comment seed | 02:41:20 to 02:42:43 | 140,000 rows; 422,055,936, 422,002,688 and 422,002,688 bytes; digests equal |
| F275 probes `seeded`, `seeded2` | 02:43 to 02:50 | Below |
| F276 trace | 02:50 to 03:00 | Below; the clause stopped there |
| `before` | 03:18:31 | 100 of 100 bodies; feed 200 with a cursor; clusters empty (labels and `/overlaps` answered 503); `sqliteFull` 0 on all three |
| `split` | 03:18:49 to 03:30:14 | `splitAt` 421,801,408 on each member, `force` on the leader; `MetaSplit` and `MetaSeed` at 03:19:39; load stopped by hand at 03:30:14 |
| F275 probe `quiet` | 03:31 to 03:39 | Writes and narrow reads still 503 with no load |
| `after` | 03:40 | Stopped at LF-17's clone: 503 "the repository's access rows did not answer" |
| Teardown | 03:42 to 03:49 | Below |

## F275's routes on the ~422 MB tier

Each route tried in a row through the edge as m7w (`tests/m7/wp4/f275.mjs`); times are wall times from the orb.

| Route | Small repository (02:41) | Seeded, group led (02:43 to 02:46) | Seeded, member trapping (02:46 to 02:50, and 03:31 to 03:39) |
| --- | --- | --- | --- |
| `POST issues/{n}/comments` | 3 of 3 201, median 1.3 s | **5 of 5 201**, median 5.4 s, max 13.8 s | 0 of 10: 503 not leader / overloaded |
| `POST issues` | 3 of 3 201, 1.1 s | **5 of 5 201**, 6.7 s, max 13.4 s | 0 of 10: 503 |
| `POST releases` | 3 of 3 201, 1.1 s | **5 of 5 201**, 3.0 s, max 7.0 s | 0 of 10: 503 |
| `POST git/refs` | 3 of 3 201, 1.2 s | not measured (the driver sent no sha: 4 x 422, then 503) | 0 of 10: 503 not leader |
| `GET git/ref/{ref}` | not probed | not probed | 0 of 10: **503 "too large for this edge's tier read"** |
| `GET .../activity` | 3 of 3 200, 1.2 s | 4 of 5 200, 1.7 s | 10 of 10 200, 2.1 to 2.3 s |
| `GET issues/{n}`, `issues/{n}/labels`, `check-runs`, `/overlaps` | 200, 0.3 s | 3 of 5 each, 0.35 to 1.1 s | 0: 503 leader / overload |

No write answered "too large": F107 removed F275's cause on every route it names. One whole-tier route is left: `GET
git/ref/{ref}` (and so any client that reads a ref through REST) still reads `Rows::All` and answers 503 at this size; it is
a read, not one of BF-62's writes, and `row.mjs` now reads `main`'s sha through `git ls-remote`.

## F276: the trapping member

Site a's member `repo:196608#1#f0` (the group's home and usual leader) [measured, Workers Logs and `/stats`]:

- **The first error** is at 02:42:55.502Z, 12 s after the seed's last `/bench_seed` and before any probe: "Cannot invoke
  closure from previous WASM instance" on `/status`. 70 ms earlier the member logged "names no release seq", which a
  member logs once per Wasm instance (`host::this_release`), so a new instance had just started. At 02:42:56 the first
  `memory access out of bounds` follows on `/entries`. In the 80 s before it the member's events all ended `ok` (no
  exception, `exceededMemory` or `exceededCpu`), and no panic was logged in the whole row.
- **The traps** are in callbacks, not in a request's own code: `worker::delay::Delay`'s poll closure (a timer) and
  `js_sys::futures::queue::Queue`'s closure (a promise's continuation), each reached through
  `wasm_bindgen::convert::closures::invoke`.
- **The loop.** Each trap marks a critical error, and the next call logs "Reinitializing Wasm application"
  (workers-rs's reinit). Closures left over from the replaced instance then fire into the new one and trap again.
  "Reinitializing" counts on site a: 13 from 02:47, 56 from 02:50, 19 from 03:10, 266 from 03:20 (under the split's load),
  89 from 03:30. `memory access out of bounds`: 100 from 02:43:45 to 02:50:24 (the query's cap), 38 from 03:18 to 03:26,
  15 from 03:30 to 03:36. Sites b and c logged 1 to 9 in the same windows.
- **Memory is not the cause.** Through 48 samples from 02:51 to 02:56 the trapping member read `wasmMemMb` 2.8 and
  `heapPeak` 0.47 to 0.75 MB (wasm memory only grows, so no instance grew past 2.8 MB), and `heapPeak` fell between
  samples 26 times, each a new instance. Its
  followers read `wasmMemMb` 113 MB (site b) and 179 MB (site c), with 32 MB of dump cache (`memSplit.fold.caches.dumps`)
  and no restart from memory. F65's member memory bound does not explain the trapping member.
- **What it does to the group.** The member leads for a few seconds after each reinit, then loses it: `/status` flips
  leader and follower between 5 s samples, and the edge's reads find "not leader" or no read index.

Why a new instance started at 02:42:55, and why closures of the old one were still pending, is not in the logs. A
candidate is the workers-rs reinit itself: it replaces the instance while timers and promise continuations of the old
one are still queued in the same isolate, and each of those traps or throws on its next call, which marks the new
instance critical in turn [inference]; nothing yet shows what started the first one. The trace is in
`tests/m7/raw/bf62/f276.jsonl`, the route probes in `f275.jsonl` and the row's lines in `bf62.jsonl`.

## Split line (rerun)

`MetaSplit` and `MetaSeed` committed at 03:19:39Z: the child `repo-meta:196608` was created, seeded from snapshot
`…/00000000000000000000-00000000000000000004-c6c2e53e…`. The parent members also started 69 multipart uploads of a
metadata snapshot through index 2804 (43 in site a's bucket, 26 in site b's), from 03:19:24 to 03:22:23, and none
completed. In 11 minutes the split never reached `childLoaded` or `MetaDropped`, and the slim never began. `sqliteFull`
read 0 throughout.

Load: `RATE` 300, `IN_FLIGHT` 64. Counts at 03:29:55Z: comments 1,620, issues 100, refs 357, commits 340, PRs 333,
releases 230: **every one 503** (2,980 of 2,980). Spend reads at 03:24:43 and 03:29:55: $1.61 and $1.66.

`after`: not reached beyond its first step. The bodies and feed reads were not recorded, because the line stopped at
LF-17's clone (503 "the repository's access rows did not answer").

## Teardown (rerun)

1. `tests/fanout/teardown.py --sweep`: two shard containers torn down, none left running.
2. Three queue consumers, seven scripts (`edge`, `tools-edge`, `hooksink`, `ops`, `site-{a,b,c}`, deleted with `?force=true`),
   three container applications, three queues and five Secrets Store secrets were deleted.
3. Buckets: site c's emptied (4) and deleted. Sites a and b answered 10008 "not empty" with no object listed: the split's
   69 open multipart uploads. Each was aborted over R2's S3 API (43 and 26, all `ok`), and both buckets were then deleted.
   The buckets' default lifecycle rule would have aborted them only after 7 days.
4. Both image tags were deleted from the registry (`73ed50e5`, and the first run's `518e8a0b`, which that teardown left).

Read-back at 03:48:35Z: no script, container application, bucket, queue, secret or Durable Object namespace with the
`graft-m7w4-` prefix, and no `graft-m7w4` image.

## Spend (rerun)

`PREFIX=graft-m7w4- tests/fanout/acctcost.py` from 02:12:10Z:

| Read | `graft-m7w4-` |
| --- | --- |
| 02:12:10Z, start | $0 |
| 02:38:02Z, seeded | $0.01 |
| 02:58:26Z, after the comment seed | $1.50 |
| 03:15:31Z | $1.55 |
| 03:38:28Z, load stopped | $1.72 |
| 03:42:49Z, before teardown | **$1.75** |
| 03:48:37Z, after teardown | $0 (the meter prices live scripts and namespaces only) |
| 03:48:35Z to 04:03:40Z, idle meter | No `graft-m7w4-` Worker or Durable Object invocation and no container usage row for an application not listed (GraphQL `workersInvocationsAdaptive`, `durableObjectsInvocationsAdaptiveGroups`, `containersUsageAdaptiveGroups`; `tests/m7/raw/bf62/idle.json`); no `graft-m7w4` container application listed; the prefix read $0 over the window |

The row's figure is $1.75. Both runs together: $3.25 of the two $10 stops.

## What it means for BF-62

- F107 did what F275 asked: at ~422 MB the writes no longer read the whole tiers, and they answer while the group is led.
- BF-62 cannot pass until F276 is fixed. A member at this size goes into a reinit loop after the seed, with no load and
  no split, and the loop takes the group's leader with it. This is the second run in a row to show it, on a fresh
  install from a newer main.
- `GET git/ref/{ref}` is a whole-tier read F107 does not cover (F275).

# Third run, after F276's reset fix (2026-12-04): stopped before the split, $1.48; F276's trigger traced

The lead's GO (T-01a17bda, 2026-12-04): a fresh graft-m7w4 from main `7a35071d`, which carries F276's reset fix
(`decisions/DECISIONS.md`, "`abort-at-entry`"), with the same $10 stop. It measures three things: F276 (no reinit
loop), F275 (`git/ref` answers 200, not "too large"), and F302 (the first write after the seed).

**Result: stopped before the split, $1.42, and then traced at the lead's GO, +$0.06.** The reset fix holds: no member
trapped. But site a's member kept being terminated, each termination failed every request it had in flight, and the
group's writes answered 503. A hosted trace on the same build named the trigger: whole-table SQL scans run each
terminated instance out of Wasm memory (below, "F276's trigger"). The split was not run, because it would fail on that.
The install was handed to M7-WP6 at 09:36:30Z for its edge rows, under the lead's bounds.

## Steps (third run)

| Step | Time (UTC) | Result |
| --- | --- | --- |
| Builds from `7a35071d` | 08:29 to 08:41 | CLI; site with `test-faults`; image `graft-m7w4-gitshard:7a35071d`, pinned by digest |
| Row start | 08:29:11 | $0 on `graft-m7w4-` |
| `init`, `sites add` a, b, c | 08:41 to 08:44 | All three on the first try; rtt 0 -> 1 88 ms, 0 -> 2 208 ms |
| `apps init`, site day, genesis, edge, `install --genesis` | 08:44 to 08:52 | Same flags and 70-format list as the rerun; genesis `9a02f1ed…` at `Release` index 3; precreate loop stopped |
| Apps, tools edge, hook sink, mint key, `graft-m7w4-ops`, edge with `--ops` | 08:52 to 08:54 | App 65536 and 131072; `PutVerifyingKey` ok |
| Seed, agent heads `pre1` | 08:54 to 08:56 | Same as the rerun |
| F275 probe `small` | 08:56 | Every route 200 or 201, `GET git/ref` included (0.3 s) |
| Comment seed | 08:57:03 to 08:58:05 | 140,000 rows; 422,031,360, 421,978,112 and 421,978,112 bytes; digests equal |
| F276 poll (`f276.mjs`, every 5 s) | 08:56:58 to 09:24 | `tests/m7/raw/bf62r3/f276-poll.jsonl` |
| Three writes, twice; F275 probe `seeded` (stopped at its `ls-remote`) | 09:03, 09:13, 09:19 | Below |
| Report to the lead; GO for one trace | 09:24 to 09:28 | |
| Site day with the trace glue | 09:31:37 | The same bundle, rewritten by `tests/f276bed/glue.mjs` (no `INJECT`, no `FIX`), checked first in the local bed |
| Trace: the same probe as before (three writes and the 5 s poll) | 09:32 to 09:35 | 111 terminations logged, then stopped |
| Handover to M7-WP6 | 09:36:30 | $1.48 |

## F276 under the reset fix

Workers Logs for the three site scripts, 08:45 to 09:24Z, before the trace:

| | Site a | Site b | Site c |
| --- | --- | --- | --- |
| Our handler's line ("instance terminated") | 187 | 7 | 8 |
| "Reinitializing" (a new instance at the next entry) | 187 | 7 | 8 |
| "Module terminated" (an export call between the two) | 358 | 6 | 4 |
| `memory access out of bounds`, `null function`, `unreachable` | 0 | 0 | 0 |
| "previous WASM instance" (old closures refused in JS) | 1,918 | 11 | 22 |
| "Promise will never complete" (requests in flight at a termination) | 145 | 35 | 11 |

The fix does what `abort-at-entry` says: there is no trap and no old pointer runs against new memory, which is what the
rerun's loop was. But the terminations it handles keep coming. Every one on site a is the leader of `repo:196608`,
and they came only while something read the group:
- the first at 08:57:35, during the seed;
- 105 from 09:00 to 09:05, after three writes and the 5 s poll;
- none from 09:05 to 09:14, when the group was idle;
- again with the F275 probe and three more writes.

Each termination fails every request then in flight on that member, so the group answers 503 while they repeat. The
group stayed in term 2 throughout; the leader is lost and found again. Writes:

| When | Writes | Statuses |
| --- | --- | --- |
| 09:03 | 3 comments | 201 in 15.0 s, 4.5 s and 2.0 s |
| 09:19 | 3 comments | 503 ("every member asked shed the read" / "not leader") |
| 09:32 (trace) | 3 comments | 503, about 25 s each |

## F276's trigger

The trace rewrote the site's glue (`tests/f276bed/glue.mjs`, the lead's ask). At each error that terminates an
instance it logs the stack, the Wasm memory size and the object entries in flight with their ages. It ran on the same
build, on all three sites, under the same probe [measured: `tests/m7/raw/bf62r3/trace.jsonl`, 111 lines, 09:32:13 to
09:35:35Z]:

- **All 111 are `Error: Critical error`, inside one SQL cursor read.** wasm-bindgen's `__wbindgen_rethrow_critical`
  is reached from `js_sys::Uint8Array::copy_to`, in `worker::sql::SqlCursorRawIterator::next`, under
  `TierSql::stored_prefix`. That is a `prefix(table, &[])` scan: a whole-table read with an empty prefix.
- **There are two callers, both of which read every `NAMING` table**:
  - `hookseq::directory` (94): `graftyard_api::hosted::accounts`, run for each event's hook delivery;
  - `family::named_accounts` (17): `TierSql::named`, building the `NamedIndex` again, for a narrow `/read`.

  Both reach `comment`, which holds 140,000 rows of 1,800 bytes, about 252 MB.
- **Wasm memory was 129.1 to 129.3 MiB at every one of them.** It is the same size each time, because each new
  instance starts again and grows to the same point. Workers allow 128 MB per isolate [doc: `research/cloudflare.md`].
  So the failing step is the copy of one more row into Wasm memory that cannot grow [inference: the error is the JS
  exception wasm-bindgen rethrows as critical; the runtime's own message is not in the log].
- **In flight:** from 1 to 92 entries at a time, almost all `fetch /read` (5,348 counted over the 111), plus `/raft`
  (165). Old reads pile up across terminations because each new instance starts the same scan again.
- 109 of the 111 were on site a, then the leader. Sites b and c each had one, at 09:32:36 and 09:32:38: two reads
  routed to them while the leader was failing.

So: a read that needs the accounts a repository names (a narrow `/read` after the cached `NamedIndex` went stale with
the instance, and each hook delivery's directory) scans the whole `comment` table into Wasm memory. At ~422 MB a member,
that alone passes 128 MB. The terminated instance takes the leader and every request in flight with it. The next
instance has an empty `NamedIndex` and memo, so the next such read scans again: the loop F276 named, minus the traps.

The first rerun's trap loop had the same shape: the member never grew past 2.8 MB between samples, because each
instance died young [inference: those samples came from instances already reset, not from the scan].

## Proposed fix (not built)

Neither scan has to hold the table:

1. **Stream the scans that only count.** `NamedIndex::build` and `hosted::accounts` need one `AccountId` per row, not
   the rows. They should read each `NAMING` table through a cursor that decodes and drops one row at a time, or read
   pages of a fixed number of rows by key. Then Wasm memory holds a page, not the table. For `comment`, the author could also
   come from SQL: a stored `author` column, or `named` kept in a table that `apply` writes, which `TierSql::named`
   reads without rebuilding.
2. **Make `hookseq::directory` use the tier's `NamedIndex` (`TierSql::named`, as `family::named_accounts` does)**
   instead of `hosted::accounts`, so a hook delivery never scans.
3. **Keep the `NamedIndex` across instances.** Store it in the member's SQLite at each `applied`, with its index. A new instance then
   reads it once instead of scanning. This also covers F276's own trigger: a reset no longer costs a whole-tier rebuild.

Option 1 alone stops the termination. Options 2 and 3 take the scan off the hot paths. A native test: a `TierSql`-style
store whose `prefix` panics past N rows must still answer `named` and `directory` for a fold with more than N comment
rows. The bed check: `tests/f276bed` at 451 MB with the trace glue, where a narrow `/read` after a reset logs no
termination.

`hosted::accounts` is also called by the edge (`workers/edge/src/api.rs`) over a whole-tier read the member already
sent, and by tests. Those are outside this bug.

## F302: explained

Site a's leader was terminated at 08:57:35, during `seedrows.mjs`'s release. The new instance came up as a follower
with no leader (`leader: null`, term 2) and stayed so until 09:03. Sites b and c still named site 0 leader and had
heard no `/campaign`, so none started an election [measured: `f276-poll.jsonl`, 08:57:32 to 09:03:35]. The first write
then took 15.0 s and the next two 4.5 s and 2.0 s. The bed's idle followers are the same thing: an instance reset that
drops the leader's in-memory role while the followers' timers see no lapse. The trigger is F276's scan [inference: the
reset at 08:57:35 logged no trace line, because the glue was not yet on]. Fixing the scan removes this instance of
F302. A leader reset for any other reason would leave the group the same way until a request arrives.

## F275 on the third run

0 "too large" answers on any site or the edge, 08:45 to 09:35Z. `GET git/ref/{ref}` answered 200 in 0.3 s on the small
repository. On the seeded tier it answered 503 while the leader was being terminated ("not leader", "shed"), never
"too large", so F275's narrow read holds there.

## Spend (third run)

`PREFIX=graft-m7w4- tests/fanout/acctcost.py 2026-12-04T08:29:11Z` (`tests/m7/raw/bf62r3/spend.jsonl`):

| Read | `graft-m7w4-` |
| --- | --- |
| 08:29:11Z, start | $0 |
| 08:57:11Z, seeded | $0 |
| 09:13:52Z | $1.40 |
| 09:21:04Z, before the trace | $1.42 |
| 09:36:30Z, handover to M7-WP6 | **$1.48** |

The row's figure is $1.48: $1.42 for the row, $0.06 for the trace. M7-WP6 counts its own $1 stop from $1.48.
Teardown: below, once M7-WP6 hands the install back.

## Teardown (third run)

M7-WP6 handed the install back at 09:51:36Z. Its rows moved the meter from $1.49 to $1.57: two edge days, its `m7x`
accounts and repositories, and migration objects in the buckets.

| Step | Result |
| --- | --- |
| 09:51:53Z, before teardown | `prefix_usd` **$1.58**: $1.48 for this row and its trace, about $0.10 for M7-WP6 |
| `teardown.py --sweep` | 7 torn down, no shard container left, exit 0 |
| Deleted | 3 queue consumers; 7 scripts with `force=true` (edge, tools-edge, hooksink, ops, site-a, site-b, site-c); 3 container applications; 3 buckets after emptying them (37, 48 and 58 objects, no multipart upload open); 3 queues; 5 secrets; image `graft-m7w4-gitshard:7a35071d` |
| 09:54:20Z, read-back | No script, container application, bucket, queue, secret or Durable Object namespace with the prefix; the image list holds none for `m7w4` |
| 09:54:20Z to 10:09:20Z, idle meter | No `graft-m7w4-` Worker or Durable Object invocation and no container usage row for an application not listed (GraphQL `workersInvocationsAdaptive`, `durableObjectsInvocationsAdaptiveGroups`, `containersUsageAdaptiveGroups`; `tests/m7/raw/bf62r3/idle.json`); no `graft-m7w4` container application listed; the prefix read $0 over the window |

The third run's figure stays $1.48. The three runs together: $4.73 of three $10 stops.

## Fourth run (2026-12-04, main `c329dfa6`): F276 fixed hosted; BF-62 fails on F310

**Result: FAIL on BF-62's "no metadata write gets 503", from a new cause, F310.** F276's scan fix holds hosted, and
the split ran to its slim end under load for the first time. Under the split's load, 28,910 of 43,258 answers
(66.8%) were 503, almost all "the repository's tier rows did not answer; retry (repo:196608: every member asked shed
the read: overloaded)": the followers shed narrow reads on `ANSWER_BYTES_MAX` while whole-tier dumps of about 32 MB
held it. The lead's ruling: a FAIL on that line, not a 90% pass. $2.67 at handover to M7-WP6.

### Steps (fourth run)

| Step | Time (UTC) | Result |
| --- | --- | --- |
| Builds from `c329dfa6` | 10:46 to 10:58 | CLI; site with `test-faults`; image `graft-m7w4-gitshard:c329dfa6`, the same digest as the third run's |
| Row start | 10:46:16 | $0 on `graft-m7w4-` |
| `init`, `sites add` a, b, c | 10:58 to 11:03 | Site c's first try was refused at the latency probe's `join` with workers.dev's 1104 "Script not found" and rolled back cleanly; the retry passed. rtt 0 -> 1 93 ms, 0 -> 2 274 ms |
| `apps init`, site day, genesis, edge, `install --genesis` | 11:03 to 11:10 | Same flags and 70-format list as the third run; genesis `11d13b97…` at `Release` index 3; precreate loop stopped |
| Apps, tools edge, hook sink, mint key, `graft-m7w4-ops`, edge with `--ops` | 11:07 to 11:11 | App 65536 and 131072; `PutVerifyingKey` ok |
| Seed, agent heads `pre1`, F275 probe `small` | 11:11 to 11:16 | Every route 200 or 201 |
| Comment seed, F276 poll (`f276.mjs`, 5 s) | 11:16:12 to 11:17:21 | 140,000 rows; 422,010,880, 421,957,632 and 421,957,632 bytes; digests equal (`tests/m7/raw/bf62r4/seedrows.json`) |
| Three writes; F275 probe `seeded` | 11:18 | Comments 201 (3.8, 0.9, 0.8 s); every route of `seeded` 200 or 201 on the ~422 MB tier |
| `before` | 11:19:21 | 100 of 100 bodies; feed 200 with a cursor; clusters PRs #1 and #2 `overlap:1`, #3 none, `/overlaps` both; `sqliteFull` 0 on all three |
| `split` | 11:19:28 to 11:47:16 | `splitAt` 421,281,216 on each member, `force` on the leader; seed and `MetaSplit` at 11:19:30; slim from 11:20:37, done at 11:47:06 (27.6 min) |
| `after` | 11:50 to 11:53 | Below |
| F307 (`f307.mjs`) and F310's route map (`f310.mjs`) | 11:56 to 12:06 | Below |
| Handover to M7-WP6 | 12:12:49 | $2.67 |

The supervised service that ran `row.mjs split` restarted it after it exited at its slim end, so nine more
`split` lines (each a `splitAt` and `force` on a split already done, 64 comments, no new split) ran from 11:47:19 to
11:49:44 before it was stopped. `tests/m7/raw/bf62r4/bf62.jsonl` keeps the row's lines and drops those nine.

### F276 on the fourth run

Site a led term 2 from the seed to the handover, through the seed, `before`, the split and `after`: no leader change
and no reset of its instance (`heapPeak` never fell in 245 polls), at most 66.8 MiB of Wasm memory
(`tests/m7/raw/bf62r4/poll.jsonl`). The third run's leader was terminated 187 times under three writes. The
followers did reset, under the split's load; that is F310, below.

### Split line (fourth run)

`row.mjs split` sent 30,581 commands in 27.8 min (18.3 a second against the 300 asked: `IN_FLIGHT` 64 at 3 to 8 s an
answer); the load ran to the slim end, under the $9 stop (`tests/m7/raw/bf62r4/bf62.jsonl`, the `summary` line):

| Kind | 2xx | 503 | Other |
| --- | --- | --- | --- |
| comment | 7,591 | 13,890 | 9 no answer |
| ref | 2,527 | 3,483 | 1 no answer |
| commit (tree, commit, ref update) | 0 | 6,006 | 5 no answer |
| pr | 796 | 3,793 | 1,422 422 (head branch not created: its commit 503'd) |
| release | 1,342 | 1,708 | |
| issue | 70 | 30 | |
| merge | 187 | | 391 409 (base moved); 7 no answer |

By message: 28,431 "every member asked shed the read: overloaded", 245 "too large for this edge's tier read", 197 "a
member's tier rows did not parse: overloaded", 34 "the leader answered no member's read index", 3 others.

### `after` (fourth run)

| Line | Result |
| --- | --- |
| 100 seeded bodies by key | 100 of 100 equal |
| Feed cursor from `before` | **410** "The cursor is older than the activity feed keeps", with `oldest_cursor` at index 7,329; the `before` cursor was at index 885. Not `FEED_RING`: the group held about 7,400 entries in all, under its 10,000. The ring is kept in memory and starts empty at boot (`workers/site/src/feed.rs`), and the member that answered had last booted at about index 7,329, one of the followers F310's dumps reset 47 and 48 times; a fresh poll answered 200 with a cursor. So the 410 is a symptom of F310 [inference: which member served the poll is not logged; only a member that booted near 7,329 answers that oldest cursor] |
| Hook deliveries | **Pass.** `pairs.json` held 0 pairs: `row.mjs` keeps a pair only when the issue's open and its first comment both answered. From the sink's own log: 70 issues opened under the split, 52 with a comment delivered, every one of them after the open, 0 out of order; 9,477 deliveries, 9,477 distinct GUIDs, no sequence gap. The other 18 have no comment to deliver: `GET issues/{n}` answered `comments: 0` for each of the 18 and the comment count matched the deliveries for each of the 52, so their comment writes were among the 503s (`tests/m7/raw/bf62r4/hooks.json`) |
| Clusters | Unchanged: PRs #1 and #2 `overlap:1`, #3 none; `/overlaps` the same two refs |
| LF-17 | The `after-slim` head on `graftyard/a1/work` (`c19cbb24…`, pushed 11:50:37) became PR #1's head; `/overlaps` for a1 answered a2 `conflict` at its `pre1` head. No `graftyard/overlap` check run on the new head within 180 s, nor at 12:20 (`check-runs` 200, empty); the `pre1` heads of PRs #2 and #3 have both check runs (11:15:56, 11:15:57). F312: the insights consumer did run on that install; its verdict commits were refused. From 11:59:56 site a's leader logged "insights 196608: insights POST: 503 ... the repository is too large for this edge's tier read" 300 times to 12:19:57 (Workers Logs), because `POST /api/graftyard/v1/repos/{o}/{r}/insights` reads both whole tiers (`agents::insights`, `api::read`). None of the 1,000-odd PRs the load opened under the split got a check run either |
| `sqliteFull` | 0, 0, 0 |
| Split state | Slim done on all three members (table 5, `last` empty); 433.8, 431.7 and 431.7 MB |

### F310: whole-tier reads crowd narrow reads out of a follower's answer budget

The 503s are follower sheds on `ANSWER_BYTES_MAX` (16 MB of distinct answer bytes streaming at once,
`workers/site/src/member.rs`). At 11:31 (`/stats`): site b's follower had shed 3,200 reads on `answerBytes` and site
c's 1,474, both 0 on every other gate, while their `readsBy` showed `rows:index:f` (a packed whole-tier dump, by
read-index) 627 and 236 times beside `rows.access:index:f` 3,395 and 1,295. Each follower's cached dump of the 433 MB
repository is 32,286,673 bytes (`memSplit.fold.caches.dumps`): a dump is not cut at `ROWS_BYTES_MAX` on the member,
only on the edge (`TierRows::dump`'s `Budget::READ` stops at 8 MiB of row bytes, and its packing makes 32 MB of it).
So one dump streaming to one edge puts a follower at twice `ANSWER_BYTES_MAX`, and every other read is shed until it
finishes; the edge then answers 503 "too large" or "did not parse" for the dump itself (245 and 197 answers).

The same dumps reset the followers: 48 and 47 new instances on sites b and c in the 22 minutes of load (a fall in
`heapPeak`), at 146 to 215 MiB of Wasm memory with 32.2 MB of answers in flight ("mem high" lines), and 11 and 6 of
those were "graftyard member storage write failed" aborts in Workers Logs; Durable Object invocations on b and c show
224 and 149 `internalError` (`durableObjectsInvocationsAdaptiveGroups`, 11:19 to 11:48). Site a, which serves no
read-index dump as leader (`tier-off-leader`), never reset.

**Which routes read whole tiers** (`tests/m7/wp4/f310.mjs`, after the load, one request at a time, 3 each; `whole` is
how many of the 3 moved a voter's `rows` count; `tests/m7/raw/bf62r4/f310.jsonl`):

| Route | Answers | Whole-tier reads |
| --- | --- | --- |
| `POST git/trees` | 503, 503, 503 | 3 of 3 (2 to 3 dumps each) |
| `POST git/commits` | 503, 503, 503 | 3 of 3 (4 to 5 each: its tree, then itself) |
| `PATCH git/refs/{ref}` | 200, 200, 200 | 3 of 3 |
| `POST pulls` | 201, 201, 201 | 2 of 3 |
| `POST releases` | 201, 201, 201 | 2 of 3 |
| `POST issues/{n}/comments`, `POST issues`, `POST git/refs`, `GET issues/{n}` | 200 or 201 | 1 of 3 each |
| `GET git/ref/{ref}` | 200, 200, 200 | 0 of 3 |

The git data API's writes (`POST git/blobs|trees|commits|tags`, format 32.44) are not in `narrow::rest_write_serves`,
so `rest_repo` reads them with `Rows::All`; their reply renders from the git cache's answer and the repository view
(`git_objects::written`), and the commit goes through `commit_objects` as a `Push`. `PATCH git/refs/{ref}` is in
`rest_write_serves` but `agents::write_ref` reads again through `validate` and the agent rows. The single dumps on
comments, issues and releases are the edge's other reads of the request (an `issues/{n}` read through the leader is
`rows.api`; a 1-in-3 dump on a route the member answers narrowly comes from a second reader in the same request,
`read_logins` or the agent's push context) [inference: the map counts reads per member, not per caller]. In the
split's mix, about 20% of commands were the git data API's tree, commit and ref update and 10% PR creates
(`row.mjs`), so most dumps came from those [inference from the mix and the map].

### F307 on the fourth run

`f307.mjs`, three rounds of `/abort` on the leader (site a), 2 s, then three comments (`tests/m7/raw/bf62r4/f307.jsonl`):

| Round | Leader after 2 s | Comments (status, ms) |
| --- | --- | --- |
| 0, 12:03:26 | none in 30 s | 201 2,391; 503 7,911; 201 2,352 |
| 1, 12:04:45 | none in 30 s | 201 4,827; 201 3,068; 201 2,203 |
| 2, 12:05:59 | none in 30 s | 201 4,405; 201 961; 201 901 |

Every round left the group leaderless until the first write arrived (F302: the reset leader comes back a follower and
no voter campaigns), so each first comment's time includes that election as well as the new instance's index build.
Against the warm comment before the reset (0.8 to 0.9 s), a first write after a reset cost 2.4 to 4.8 s and the
second 1.0 to 7.9 s. The election and the cold build are not split in this measurement [unverified]: F307's hosted
number is at most 2.4 to 4.8 s for the first write, against 4.9 s in the bed.

### Spend (fourth run)

`PREFIX=graft-m7w4- tests/fanout/acctcost.py 2026-12-04T10:46:16Z` (`tests/m7/raw/bf62r4/spend.jsonl`):

| Read | `graft-m7w4-` |
| --- | --- |
| 10:46:16Z, start | $0 |
| 11:16:11Z, before the seed | $0.05 |
| 11:24:33Z, split | $1.50 |
| 11:47:16Z, slim end | about $2.40 |
| 12:12:48Z, handover to M7-WP6 | **$2.67** |

M7-WP6 counts its $2 stop from $2.67. Teardown: below, once M7-WP6 hands the install back.

## Teardown (fourth run)

M7-WP6 handed the install back at 12:44:31Z, with its sites and edge back on this run's `c329dfa6` lines and its one
Secrets Store entry (`graft-m7w4-run-service-key`) already deleted at 12:39Z. It reported `prefix_usd` $2.91 at
12:44:45Z, about $0.24 for its row (BF-65, 22 of 22). Its `m7y` accounts and `m7yo/tool` (repo:524288) went with the
install's members and buckets.

| Step | Result |
| --- | --- |
| 12:45:41Z, before teardown | `prefix_usd` **$2.91**: $2.67 for this row, about $0.24 for M7-WP6 |
| `teardown.py --sweep` | 4 torn down, no shard container left, exit 0 |
| Deleted | 3 queue consumers; 7 scripts with `force=true` (edge, tools-edge, hooksink, ops, site-a, site-b, site-c); 3 container applications; 3 buckets after emptying them (29, 21 and 14 objects); 3 queues; 5 secrets (no `graft-m7w4-run-service-key` was left to delete; `graft-m4a-run-service-key` untouched); image `graft-m7w4-gitshard:c329dfa6` |
| 12:48:18Z, read-back | No script, container application, bucket, queue, secret or Durable Object namespace with the prefix; the image list holds none for `m7w4` |
| 12:48:18Z to 13:03:18Z, idle meter | No `graft-m7w4-` Worker or Durable Object invocation (`tests/m7/raw/bf62r4/idle.json`). **One container still ran:** site-b's gitshard application `5fc2f80b…`, deleted at 12:47, kept logging 0.63 CPU-s and 6 GiB allocated a minute through at least 13:08, 8.3 CPU-s in the window, about $0.055 an hour at `acctcost.py`'s rates. The containers API and `wrangler containers` answer `APPLICATION_NOT_FOUND` for it, so nothing on the account can stop it; sites a and c's containers stopped with their applications |

The fourth run's figure is $2.67; the four runs together, $7.40 of four $10 stops. The orphaned container is not
under the prefix meter once its application is gone (`acctcost.py` names usage by listed application), so the idle
meter does not count it. Reported to the lead at 13:12Z: it needs Cloudflare support or its own stop (a container's
`sleepAfter` does not run once its Durable Object namespace is gone) [inference: why it outlived its application is not
known; run 3's teardown, in the same order, left no such container].

### The orphaned site-b container, read every 30 minutes

The lead's ruling (2026-12-04): read its usage at $0 about every 30 minutes, count it toward graft-m7w4 by hand since
`acctcost.py` misses it, and ask for a Cloudflare ticket if it still runs at 16:00Z. Ticket details: application
`5fc2f80b-6267-4c1e-bd6d-77d5ef701e94`, instance `ecf7f59fd84a490ef46acac6a0d95412acc904893ffe431aed4d97edd498c10d`,
placement `fbdebe6c-1942-42c1-953b-a9452c1954be` at lhr19 (WEUR). The instance's previous placement (`4eae0cef…`, the
same instance and location) ran from 11:15Z and stopped at 12:45Z, and `fbdebe6c` started in the minute of the
teardown, so the deletion looks to have moved the instance, not stopped it [inference from the per-minute
`containersUsageAdaptiveGroups` rows]. The scripts were deleted at 12:46:43 to 12:46:46Z (audit log); the application's
delete answered `success: true` just after, with no audit-log line.

| Read at | Last 15-minute bucket with usage | Rate | Since 12:46Z |
| --- | --- | --- | --- |
| 13:16Z | 13:15Z, `fbdebe6c` | 0.63 CPU-s and 6 GiB a minute | about $0.03 |
| 14:07Z | 14:00Z, `fbdebe6c` | 0.64 CPU-s and 6 GiB a minute | $0.077 |

## F310's bed (2026-12-04, branch `f310-fix`, $0)

`tests/f276bed/f310.mjs` on the F276 bed's state (three members of repo:65536 at about 450 MB, local workerd, test
builds): each route of the mix sent three times alone with its reads counted by kind (the route map), then 60 s of 32
requests in flight (comment, issue create, `GET issues/1`, `GET git/ref`, `POST git/trees`, `POST git/blobs`, `PATCH
git/refs`) beside four loops sending whole-tier dumps by read-index straight to the two followers, as a route that still
reads whole tiers would. The bed has no git cache shard, so a git data API write ends at the shard (503 "this object has
no container") and a `PATCH` at validate (422): only the reads in front of them count. Raw: `tests/m7/raw/f310bed/`.

| | Before (the F276 bed's build of 2026-12-04 04:35Z) | `f310-fix` |
| --- | --- | --- |
| A follower's dump on the wire | 32,142,628 bytes | 8,386,612 bytes (`ROWS_BYTES_MAX` 8,388,608) |
| Route map: dumps per 3 requests | `POST git/trees` 3, `POST git/blobs` 3; every other route 0 | 0 on every route |
| Narrow reads shed under the load (comment, issue, `GET issues/1`, `git/ref`) | **211** (comment 58 of 59, issue 54 of 54) | **0** (comment 61 of 61 201, issue 61 of 61 201) |
| Followers' `answerBytes` sheds | 1,042 and 1,042 | 0 and 0 |
| Dumps sent to followers: served, declined `notLeader` | 4, 0 | 2, 34 |
| Followers' peak wasm memory (`memHigh`), answers in flight at it | 163.6 and 163.7 MiB, 32.1 MB | **52.8 and 53.2 MiB**, 8.4 MB |

The before build is not main less this fix (it predates c329dfa6, and its edge did not enable 32.44, so its git data API
writes read their dump and then answered 503), but it reads the same state with the same dump path. The fix passes the
lead's bed line: 0 narrow reads shed and no follower over about 70 MiB. With one dump allowed, a dump the follower
already streams declines the next; local workerd held each dump about 0.4 s, so most dump loops met one in flight.

## Fifth run (2026-12-04, main `320e568b`): F310 and F312 hold hosted; BF-62 fails on two new causes

**Result: FAIL on two BF-62 lines, each from a new cause; F310 and F312 pass hosted.** Under the split's load, 18,987
of 19,132 answers were the write's own answer (2xx, or the 409 and 422 a moved base and a branch not created give), and
0 were the follower sheds of the fourth run (28,910 there). 145 merges answered 503 from the git cache container
(F315, below). The pre-split feed cursor got 410 because its serving follower became the leader (F316, below).
LF-17's check run appeared on the `after-slim` head. $3.72 on the prefix meter at 15:56Z, plus about $0.09 for the
orphaned container in the same window.

### Steps (fifth run)

| Step | Time (UTC) | Result |
| --- | --- | --- |
| Builds from `320e568b` | 14:24 to 14:36 | CLI; site with `test-faults`; image `graft-m7w4-gitshard:320e568b` |
| Row start | 14:24:15 | $0 on `graft-m7w4-` |
| `init`, `sites add` a, b, c | 14:36 to 14:41 | The first `init`'s site a failed three times (a settings 404 just after its deploy, then the bucket's 409 on retry) after b and c had been recorded; b's and c's scripts, container applications and buckets were deleted and `init` ran again. Then a, b, c added as ids 0, 1, 2 (rtt 2 -> 0 186 ms, 2 -> 1 171 ms) |
| `apps init`, site day, genesis, edge, `install --genesis` | 14:42 to 14:47 | Same flags and 70-format list as the fourth run; genesis `e0fc6b0a…` at `Release` index 3; precreate loop stopped |
| Apps, tools edge, hook sink, mint key, `graft-m7w4-ops`, edge with `--ops` | 14:50 to 14:55 | App 65536 and 131072, all seven commands `ok`; `PutVerifyingKey` ok |
| Seed, agent heads `pre1`, F275 probe `small` | 14:55 to 15:01 | Every route 200 or 201 |
| Comment seed, F276 poll (`f276.mjs`, 1,500 s) | 15:02:13 to 15:03:11 | 140,000 rows; 422,051,840, 421,998,592 and 421,998,592 bytes; digests equal (`tests/m7/raw/bf62r5/seedrows.json`) |
| F275 probe `seeded` | 15:03:40, 15:04:18 | The first try's `ls-remote` answered 503 "the leader answered no member's read index: overloaded (unanswered)" during an election (below; `f275-seeded-try1.log`); the second, every route 200 or 201 |
| `before` | 15:05:03 | 100 of 100 bodies; feed 200 with a cursor at index 973; clusters PRs #1 and #2 `overlap:1`, #3 none |
| `split` | 15:05:10 to 15:35:51 | `splitAt` 421,305,792 on each member, `force` on the leader (site b); slim from 15:06:27, done at 15:35:35 (30.4 min). The service was stopped at the summary line, so no restart ran |
| `after` | 15:37:11 | Below |
| F310's route map (`f310.mjs 3`) | 15:45 to 15:47 | Below |

### Leaders (fifth run)

From the F276 poll (`tests/m7/raw/bf62r5/poll.jsonl`, every 5 s to 15:27): site a led term 2 through the seed; at
15:03:43 the group had no leader, and site b led term 3 from 15:03:56; at 15:08:52, under the split's load, site a led
term 4 to the end. No member's instance reset (`heapPeak` never fell, 262 polls each), at most 66.9, 97.8 and
80.7 MiB of Wasm memory on sites a, b and c, and 0 shed reads on every member.

**The two moves, traced at $0** (the lead, 2026-12-04; Workers Logs of the three site scripts, 15:02:40 to 15:04:10 and
15:08:20 to 15:09:05, with the F276 poll):

1. **15:03:10 to 15:03:56, site a to site b.** At 15:03:10, as `seedrows.mjs` released each member's snapshot hold,
   site a's member of repo:196608 came back a follower with `leader: null` in term 2, and so did b and c; its
   `/stats` `inbound` counts started again from zero (`raft` 271 to none, `bench_seed` 16 to 1), so its object
   restarted; what restarted it is not in the logs (no exception, abort or trap line from 15:02:40) [unverified]. No voter campaigned for 33
   s, F302's case (`decisions/OPEN-QUESTIONS.md`), until the F275 probe's `ls-remote` at 15:03:40 reached the group
   (its first try 503'd for that reason). Site a led again at 15:03:49; each site script logged its once-per-isolate
   release line for several member objects from 15:03:48 to 15:03:51, so new isolates served them [inference]. Its first
   AppendEntries to sites b and c met members loading their 422 MB folds: `/raft` calls on b and c took 2,993 to
   3,046 ms (15:03:52 to 15:03:54), past `CALL_DEADLINE` (1 s). At 15:03:55.055 site a logged `StepDown { why:
   CommitErrors { calls: [(SiteId(1), 6, 3), (SiteId(2), 6, 3)] }, to: Some(SiteId(1)) }` and `TransferStarted { to:
   SiteId(1), why: StepDown }`: 3 of 6 calls to each failed in the 10 s window, and a leader that had committed two
   entries is not busy (`HOLD_ENTRIES` 5, `step-busy`), so it moved. Site b led term 3 from 15:03:56.
2. **15:08:52, site b to site a.** Site b logged `TransferStarted { to: SiteId(0), why: Home }` (15:08:55.578 on its
   clock): site a is the group's `home`, recovered and caught up, and the transfer back waits for a quiet leader
   (`home-quiet`, at most `HOME_DEFER_MAX` 600 s). This is the designed move, and the one that made the cursor's
   follower the leader (F316).

So move 1 is F302 (a restarted leader object, then nobody campaigns) followed by a STEP_DOWN on cold followers'
first calls, and move 2 is `home` by design. Neither is F315 or F316's cause; move 2 is F316's trigger.

### Split line (fifth run)

`row.mjs split` sent 19,132 commands in 30.7 min (10.4 a second), to the slim end, under the $9 stop
(`tests/m7/raw/bf62r5/bf62.jsonl`, the `summary` line):

| Kind | 2xx | 503 | Other |
| --- | --- | --- | --- |
| comment | 13,500 | 0 | 2 no answer (client) |
| ref | 3,720 | 0 | |
| commit (tree, commit, ref update) | 3,720 | 0 | |
| pr | 2,984 | 0 | 736 422 (a head branch whose load write had not landed) |
| release | 1,910 | 0 | |
| issue | 100 | 0 | |
| merge | 319 | **145** | 1,772 409 (base moved) |

Every 503 is a merge's, and every one is the git cache's answer to `merge_plan` (`workers/edge/src/api.rs`): 31 "the
git cache: 503 {"warming":true}" (14 from 15:19 to 15:20, the rest from 15:30), and 114 "the git cache: 422 Error:
There are more than 4096 concurrent connections inbound to the container, surpassing the limit", all from 15:30 to
15:35. Site a's Workers Logs for 15:31 to 15:33 show its `GitShard` object's `POST https://shard/validate` calls, 152
canceled and 72 errors in two minutes. The container behind the leader's site took the load's pushes' validates, its
catch-ups and the merges' plans at once [inference: the load opens about 1.6 PR branches a second, each with a
commit, and the 4096-connection count is the container runtime's, not ours].

### `after` (fifth run)

| Line | Result |
| --- | --- |
| 100 seeded bodies by key | 100 of 100 equal |
| Feed cursor from `before` | **410**, `oldest_cursor` at index 8,836; the `before` cursor was at index 973. `feed.gone` (each voter's `/status`): site a, now the leader, boot `2762049…`, ring floor 973 through 8,836; sites b and c, followers, floors 8,836 through 8,836. So the cursor is still in the ring of the member that issued it (site a, a follower at `before`), and that member leads now, so it serves no poll (`feed_role`); the other two rings started at their first poll, this one (`Ring::start`, LM-1 round 7), so each answers 410, and the edge returns 410 when every member it tried does (`graftyard_git::feed::route`). No member restarted. Two more polls at 15:44 gave 410 and 503 (the 503: a read index during the same answer) |
| Hook deliveries | **Pass.** 100 pairs (issue opened, then its first comment), 100 in order, 0 bad |
| Clusters | Unchanged: PRs #1 and #2 `overlap:1`, #3 none; `/overlaps` the same two refs |
| LF-17 | **Pass.** The `after-slim` head `50428762…` on `graftyard/a1/work` (pushed 15:36:56) got its `graftyard/overlap` check run, `neutral`, "1 overlapping ref(s), worst conflict"; `/overlaps` for a1 answered a2 `conflict` at its `pre1` head (F312 holds). The load's own PRs are on `load/` branches with no `path_set` row, so they get no insights job (`insights::jobs`) |
| `sqliteFull` | 0, 0, 0 |
| Split state | Slim done on all three members (table 5, `last` empty); 458.8, 456.9 and 455.9 MB |

### F310's route map (fifth run)

`f310.mjs 3` after the load (`tests/m7/raw/bf62r5/f310.jsonl`): every route answered 200 or 201 three times, and none
moved a voter's whole-tier `rows` count: `POST issues/{n}/comments`, `POST issues`, `POST releases`, `POST git/refs`,
`POST git/trees`, `POST git/commits`, `PATCH git/refs/{ref}`, `POST pulls`, `GET issues/{n}` and `GET git/ref/{ref}`,
each 0 of 3. In the fourth run `POST git/trees` and `POST git/commits` read 2 to 5 dumps each and answered 503 every time.

### BF-62 by line (fifth run)

| Line | Result |
| --- | --- |
| Zero `SQLITE_FULL` | Pass (0, 0, 0) |
| No metadata write gets 503 | **Fail**: 145 merges of 2,236 (6.5% of merges, 0.76% of the load) answered 503 from the git cache container (F315). Every other write kind had 0 |
| `MetaHalf` within 60 s, none lost or doubled | Not measured by `row.mjs`, as in the earlier runs |
| Comment never delivered before its issue, 100 of 100 | Pass (100 of 100) |
| Pre-split feed cursors continue with no 410 | **Fail**: 410 after the cursor's follower became the leader (F316) |

**F315, the merge 503s.** `merge_plan` asks the leader's site's git cache shard; under the load that container
passed its runtime's 4,096 inbound connections and answered `warming` while catching up. A merge's command is not sent,
so nothing is half-written; the client gets 503 with `Retry-After`. Not F310: no read was shed.

**F316, the feed 410.** A follower's ring starts at its first poll, so a cursor lives only on the follower that
served it, and a leader change that makes that follower the leader leaves no member able to continue it. The design's
ring rule (`design/AGENT-LAYER.md`, "Activity feed": "An install or a first poll ... restarts the ring") allows the 410,
but BF-62's line does not. The fourth run's 410 had a different cause (resets from F310's dumps).

### F315's trace and bed (after the fifth run, $0)

Site a's Workers Logs for 15:31 to 15:33 (`GitShard` fetch events, 403 of them on the network's first shard):

| Route | Outcome | Count | Wall p50 | Wall max |
| --- | --- | --- | --- | --- |
| `/validate` | ok | 141 | 176 ms | 896 ms |
| `/validate` | canceled | 156 | 8,671 ms | 17,033 ms |
| `/merge` | ok | 55 | 1,847 ms | 4,294 ms |
| `/catchup` | ok | 17 | 1,037 ms | 5,830 ms |

At most 13 `/merge` calls were in flight on one object at once (from wall times). The 4,096-connection error also
failed 13 shard catch-ups, 6 compose steps and 3 warms. So the connections were not merges: the canceled validates
(callers the edge's hedge or a pool forward gave up) each held their container call while the container queued them,
because nothing ended it.

`tests/connbed/run.sh` (local workerd 1.20261023, the site's own test-faults build, a stand-in container port that
holds every call and counts the open ones): 20 calls to one shard object, each given up at 1,500 ms, all 20 reaching
the container first (peak 20).

| Build | The edge aborts its call | Open at the container 2 s later |
| --- | --- | --- |
| main (`7c669e91`), no flag | no | 20 of 20 |
| main (`7c669e91`), no flag | yes | 20 of 20 |
| `f315-f316`, no flag | yes | 20 of 20 |
| `f315-f316`, `enable_request_signal` | no | 0 of 20 |
| `f315-f316`, `enable_request_signal` | yes | 0 of 20 |

In smaller beds of the same shape: a dropped stub fetch alone never fired the shard's signal, nor did a client
leaving an edge that awaited the shard (0 of 10); the request's own signal set on the fetch fired 10 of 10 times and
left all 10 connections open, while `AbortSignal.any` of it closed them; unread 70 KB 409 bodies held 40 of 40
connections until the isolate collected them, about 5 s, and cancelled held none. With the flag, workerd logs each
given-up call as "Uncaught Error: AbortError: The client has disconnected", the abort ending the call.

### Spend (fifth run)

`PREFIX=graft-m7w4- tests/fanout/acctcost.py 2026-12-04T14:24:15Z` (`tests/m7/raw/bf62r5/spend.jsonl`):

| Read | `graft-m7w4-` |
| --- | --- |
| 14:24:15Z, start | $0 |
| 15:01:39Z, before the comment seed | $0.07 |
| 15:10:21Z, split (the row's own read) | $1.70 |
| 15:35:35Z, slim end | about $3.10 |
| 15:56:53Z, after `after` and the route map | **$3.72** |

The orphaned site-b container from the fourth run is not under the prefix meter; it cost about $0.09 from 14:24Z to
15:56Z and $0.17 since 12:46Z (`tests/m7/raw/bf62r5/orphan.txt`). Five runs: $7.40 + $3.72 = $11.12 on the prefix,
plus the orphan.

### The orphaned site-b container (readings to 15:50Z)

| Read at | Last 15-minute bucket with usage | Rate | Since 12:46Z |
| --- | --- | --- | --- |
| 14:17Z | 14:15Z, `fbdebe6c` | 0.64 CPU-s and 6 GiB a minute | $0.087 |
| 15:02Z | 14:45Z, `fbdebe6c` | 0.65 CPU-s and 6 GiB a minute | $0.129 |
| 15:20Z | 15:15Z, `fbdebe6c` | the same | $0.147 |
| 15:50Z | 15:45Z, `fbdebe6c` | the same | $0.174 |

## Sixth run (2026-12-04, main `4e52e2b0`): F315 and F316 hold hosted; every measured BF-62 line passes

**Result: PASS on the four BF-62 lines `row.mjs` measures; the `MetaHalf` line is still not measured.** Under the
split's load, 18,826 commands in 23.9 min, 0 answered 503 (145 merges did in the fifth run), and `merge_plan`'s git cache
logged no 4,096-connection error. The pre-split feed cursor continued (200, cursor returned, no 410). Every voter's
`/status` counted `missPolls` 0 during the row. $3.41 on the prefix meter at 21:33:36Z, torn down by 21:42:33Z.

### Steps (sixth run)

| Step | Time (UTC) | Result |
| --- | --- | --- |
| Builds from `4e52e2b0` | 20:23 to 20:35 | CLI; site with `test-faults`; image `graft-m7w4-gitshard:4e52e2b0` (new digest: `containers/git/server/compose.go` changed since the fifth run) |
| Row start | 20:23:13 | $0 on `graft-m7w4-` |
| `init`, `sites add` a, then b and c | 20:31 to 20:39 | Site a added alone first, so a, b, c are ids 0, 1, 2 with no retry (the fifth run's id-order unwind avoided); rtt 0 -> 1 103 ms, 0 -> 2 153 ms |
| `apps init`, site day, genesis, edge, `install --genesis` | 20:39 to 20:46 | The site day's scripts carry `enable_request_signal` (F315), compat date 2026-10-01; genesis `18f605ee…` at `Release` index 3; precreate loop stopped |
| Apps, tools edge, hook sink, mint key, `graft-m7w4-ops`, edge with `--ops` | 20:46 to 20:48 | App 65536 and 131072, all seven commands `ok`; `PutVerifyingKey` ok |
| Seed, agent heads `pre1`, F275 probe `small` | 20:48 to 20:52 | Every route 200 or 201 |
| Comment seed, F276 poll (`f276.mjs`, 1,500 s) | 20:53:00 to 20:53:55 | 140,000 rows; 422,047,744, 421,994,496 and 421,994,496 bytes; digests equal (`tests/m7/raw/bf62r6/seedrows.json`). Site a led throughout the poll |
| F275 probe `seeded` | 20:55, 20:56 | Every route 200 or 201 five times (the first try was cut by a local 35 s timeout, not by the install) |
| `before` | 20:56:47 | 100 of 100 bodies; feed 200 with a cursor at index 959; clusters PRs #1 and #2 `overlap:1`, #3 none |
| `split` | 20:56:57 to 21:20:54 | `splitAt` 421,338,560 on each member, `force` on the leader (site a); slim from 20:58:14, done at 21:20:34 (22.3 min); the service stopped at the summary line |
| `after` | 21:21:53 | Below |
| F310's route map (`f310.mjs 3`) | 21:30 to 21:32 | Below |
| Teardown | 21:33 to 21:42 | Below |

### Split line (sixth run)

`row.mjs split` sent 18,826 commands in 23.9 min (13.1 a second), to the slim end, under the $9 stop
(`tests/m7/raw/bf62r6/bf62.jsonl`, the `summary` line):

| Kind | 2xx | 503 | Other |
| --- | --- | --- | --- |
| comment | 13,277 | 0 | 9 no answer (client) |
| ref | 3,660 | 0 | |
| commit (tree, commit, ref update) | 3,658 | 0 | 2 no answer (client) |
| pr | 2,831 | 0 | 829 422 (a head branch whose load write had not landed, as in the fifth run) |
| release | 1,880 | 0 | |
| issue | 100 | 0 | |
| merge | 345 | **0** | 1,787 409 (base moved), 1 no answer (client) |

**F315 hosted.** Site a's `GitShard` fetch events for 21:16 to 21:18, the load's busiest minutes on the leader's site
(Workers Logs, 35,003 events): `/validate` 607 ok (p50 184 ms) and 677 canceled (p50 2.9 s), `/merge` 339 ok and 3
canceled, `/objects` 232 ok, `/catchup` 44 ok, and no event naming the container's concurrent-connection limit or
`warming`. The canceled calls are the given-up calls F315 ends with their caller; in the fifth run the same kind
stayed open and the container reached 4,096 connections at about minute 25.

### `after` (sixth run)

| Line | Result |
| --- | --- |
| 100 seeded bodies by key | 100 of 100 equal |
| Feed cursor from `before` | **200**, cursor returned, no 410. `feed.rings`: site a (leader) `polls` 0; site b (follower) `polls` 15, ring floor 839 through 8,920, which holds the cursor's index 959; site c `polls` 0. `missPolls` 0 on every voter, so no poll needed the leader fallback (`feed-ring-miss`) |
| Hook deliveries | **Pass.** 100 pairs, 100 in order, 0 bad |
| Clusters | Unchanged: PRs #1 and #2 `overlap:1`, #3 none |
| LF-17 | **Pass.** The `after-slim` head `227033bd…` on `graftyard/a1/work` got its `graftyard/overlap` check run, `neutral`, "1 overlapping ref(s), worst conflict"; `/overlaps` for a1 answered a2 `conflict` at its `pre1` head |
| `sqliteFull` | 0, 0, 0 |
| Split state | Slim done on all three members (table 5, `last` empty); 467.1, 463.7 and 463.6 MB |

The feed answered 0 events past index 959 because the load's commands make no `ActivityEvent` (no lease, task,
agent push, verdict or agent PR between `before` and `after`); the `after-slim` push came after the read.

### After the row: the group idles and every member restarts

From 21:22:58 every voter's ring read floor = through = 8,929 (`tests/m7/raw/bf62r6/feed-idle.txt`), and the same
`before` cursor got 410 from 21:23. Each `/status` read 50 s or more apart from 21:28 showed a new `boot` on all three
members, with `leader: null` in term 2 until the next write (the F302 state: no member campaigns while idle). Site b's
Workers Logs for 21:21 to 21:26 hold no error or exceeded-limit event, only three `canceled` invocations [inference:
idle object restarts, since the boot changes only when the object restarts; why each restart drops the leader role is
F302, not fixed by the lead's ruling]. Each member's ring is keyed by object and boot (`feed-per-member`), so a restart
clears it, and a cursor from before the restart gets 410 by the ring rule in `design/AGENT-LAYER.md`, "Activity feed".
F310's route map then ran first on the idle group: its first `POST issues/{n}/comments` answered 503 after 4.9 s ("the
repository's tier rows did not answer; retry (repo:196608: every member asked shed the read: overloaded)"), while the
group had no leader; its next two and every other route answered 200 or 201. Neither falls inside the row's window,
and BF-62's lines pass as measured, but a client polling the feed across an idle minute loses its cursor.

### F310's route map (sixth run)

`f310.mjs 3` after the load (`tests/m7/raw/bf62r6/f310.jsonl`): every route answered 200 or 201 three times except the
first comment above, and none moved a voter's whole-tier `rows` count (0 of 3 each).

### BF-62 by line (sixth run)

| Line | Result |
| --- | --- |
| Zero `SQLITE_FULL` | Pass (0, 0, 0) |
| No metadata write gets 503 | **Pass** (0 of 18,826) |
| `MetaHalf` within 60 s, none lost or doubled | Not measured by `row.mjs`, as in every run |
| Comment never delivered before its issue, 100 of 100 | Pass (100 of 100) |
| Pre-split feed cursors continue with no 410 | **Pass** (200 at `after`, from the cursor's own follower's ring) |

### Spend (sixth run)

`PREFIX=graft-m7w4- tests/fanout/acctcost.py 2026-12-04T20:23:13Z` (`tests/m7/raw/bf62r6/spend.jsonl`):

| Read | `graft-m7w4-` |
| --- | --- |
| 20:23:13Z, start | $0 |
| 20:52:50Z, before the comment seed | $0.06 |
| 21:02:05Z, split (the row's own read) | $1.76 |
| 21:17:26Z, split (the row's own read) | $2.97 |
| 21:29:32Z, after `after` | $3.38 |
| 21:33:36Z, before teardown | **$3.41** |

The prefix meter names usage by listed application and script, so it reads $0 once they are deleted (21:43:34Z). Six
runs: $11.12 + $3.41 = $14.53 on the prefix, plus the fourth run's orphan ($0.354).

## Teardown (sixth run)

| Step | Result |
| --- | --- |
| 21:33:36Z, before teardown | `prefix_usd` **$3.41** |
| `teardown.py --sweep` | 15 torn down, all 200, no shard container running, exit 0 |
| Workers Logs saved first | `~/.cache/m7w4c/logs/`: the idle window on each site, site a's load minutes, the route map's edge minute |
| Deleted (21:36:40Z) | 3 queue consumers; 7 scripts with `force=true` (edge, hooksink, ops, site-a, site-b, site-c, tools-edge); 3 container applications |
| Buckets | Emptied (28, 27 and 5 objects); no open multipart upload on any of the three; deleted |
| Queues, secrets | One queue DELETE hung over 4 minutes with no answer; the script was stopped, and the queue it was on was gone at the read-back. The other two queues and the 5 secrets (`MCP_APP_KEY_A`, `MCP_CLIENT_SECRET_A`, `INSIGHTS_APP_KEY_A`, `MCP_SEAL_KEY_A`, `mint-wrap-key`) were deleted one by one, all `success` |
| Durable Object namespaces, image | Namespaces gone with their scripts; image `graft-m7w4-gitshard:4e52e2b0` deleted |
| 21:42:33Z, read-back | No script, container application, bucket, queue, secret or Durable Object namespace with the prefix; the image list holds none for `m7w4` |
| 22:06:43Z, container usage by application | Sites a, b and c's gitshard applications (`dda1385b`, `d5203fb7`, `78df766f`, deleted 21:36:40Z) have usage through the 21:30Z bucket (113.0, 109.1 and 23.0 GiB-min) and none in the 21:45Z or 22:00Z buckets: no container of this run outlived its application, unlike the fourth run's site b. Usage in those buckets belongs only to applications outside the prefix |

## The idle restarts after the sixth run, traced ($0)

The lead's ruling of 2026-12-04: find what a restart is, what wakes the members, and why the first read after an idle
spell sheds, before any fix. Read from the three site scripts' saved Workers Logs (every event, 21:21 to 21:26 and
21:30:20 to 21:31:10) and the edge's 503 line, then reproduced in local workerd (`tests/idlebed`). Nothing hosted ran.

### What a restart is: an idle eviction, woken by the reads that saw it

No event in the window ends `exceededMemory`, `exceededCpu`, in an exception or with a deploy; every outcome is `ok`,
except three `canceled` alarms of other objects on site b [measured]. Sites b and c's repository members (`72d4be14…`,
`4e0a464e…`) took their last request at 21:24:06 and then nothing for 374 s; site a's (`84ee3c9d…`) took alarms about
every 2 s until 21:25:04 and then nothing for 316 s. The next event on all three was one of the four `/status` reads my
probes sent at 21:30:21 [measured]. A restore draws a new `boot`, and `boots` stayed `[0, 0]`, because a boot more than
`BOOT_IDLE` (5 s) after `saved_at` is an idle eviction and is not counted (`design/DESIGN.md`, Shape, `boots`). So the
"restart about once a minute" was the cadence of my own `/status` reads, each waking an evicted object. No self-armed
alarm and no reconnect woke the members in the silent spans, and site a's 2 s alarms stopped on their own.

### Why the feed cursor got 410

A member's feed ring lives in memory, keyed by object and boot (`workers/site/src/feed.rs`, `of`; `feed-per-member`),
and a new boot starts it at the first poll (`Ring::start`). Site b's ring held the cursor at 21:21:53 (floor 839) and
read floor = through = 8,929 at 21:22:58, the first poll after its restart at 21:22:55 (the isolate's first-log line)
[measured]. Any eviction of the member that holds a cursor loses it, and a follower of an idle group is evicted within
seconds of its last request. BF-62's line passed only because `after` polled within 80 s of the load. The ring rule
(`design/AGENT-LAYER.md`, "Activity feed": "An install or a first poll ... restarts the ring") allows this 410, so
it is a design gap, not a code bug.

### Why the first write after the idle spell got 503

The edge's line for `POST issues/4/comments` at 21:31:00: `spread: "shed"`, members `repo:196608#1#f1` and `#f2`, each
`ms: 2000`, `shed: false`: neither follower answered its read-index `/read` inside `FOLLOWER_CALL` (2 s), so the write's
tier read failed "every member asked shed the read" (`graftyard_lookup::spread_verdict`) [measured]. On the members,
site b's `/read` ran 4,421 ms wall with 2,614 ms CPU and site c's 1,999 ms wall with 1,611 ms CPU; after the load, no
other `/read` on them took over 500 ms of CPU except site c's first one after the load (1,473 ms at 21:21:34)
[measured]. Site a had resumed its term by 21:31:04 (`/commit`), so the leader was not the cause.

The cost is the account index's rebuild. The write's read is a narrow write answer
(`graftyard_api::narrow::write_answer`), which calls `named_accounts` for its login picks; that reads each tier's kept
`NamedIndex` (`workers/site/src/tier.rs`, `TierSql::named`), held in memory only, so a new boot finds it empty and
`NamedIndex::build` scans every `NAMING` table, `comment`'s 140,000 rows among them. F276 put this index in so the scan
would not run per hook delivery; it still runs once per boot, and an idle group's members boot on every wake.

The bed (`tests/idlebed`, F276's bed at about 422 MB, the site's own build of `cfc6dfb3`, with a log line around
`NamedIndex::build` added for the run and removed after):

| Read on each follower | Site 1 | Site 2 |
| --- | --- | --- |
| First narrow write read of a boot (three boots each) | 2,009 to 2,245 ms | 1,952 to 2,302 ms |
| The same read again, same boot | 97 to 571 ms | 113 to 457 ms |
| Access rows alone, first of a boot (no account index) | 202 ms | 118 ms |
| `NamedIndex::build` of the metadata tier, logged | 1,523 and 1,529 ms | 1,538 and 1,456 ms |
| `NamedIndex::build` of the core tier, logged | 0 ms | 0 ms |

So on a woken follower the first write read spends about 1.5 s scanning the metadata tier, and with the read itself
it passes 2 s, as hosted [measured, local workerd; hosted CPU was 1.6 to 2.6 s]. Every repository write and every
narrow API read that needs logins (`narrow::answer`, `command_rows`) and every hook directory
(`hookseq::directory`) pays it once per boot. The scan grows with the tier: this is 140,000 comments.

Site a's first `/entries` after its own restore (2,586 ms CPU, 21:30:48) is a log read, not this index, and did not
shed anything; it is noted, not traced.

### What a fix would change (not built)

The 503 and the 410 have one trigger, a woken member, and separate causes:

1. **The account index.** Persist `NamedIndex` with the tier (a table of account and count, written in the same
   transaction as the rows that change it), so a boot reads it instead of scanning; or build it on the alarm after a
   restore, off the read path, and let a read before then answer `whole: true` for its picks. The first moves the
   cost to every apply that touches a `NAMING` row; the second leaves the first read slower but never past 2 s.
2. **The feed ring.** A ring that dies with the boot cannot keep a cursor across an idle eviction on any member. The
   edge's ring-miss fallback (`feed-ring-miss`) ends at the leader, whose ring is also in memory. Either the ring
   restarts from the member's applied log back to its floor on the first poll after a boot (the events are a fold
   of the log the member still holds), or the design's 410 rule names an idle eviction and BF-62's line is read
   against it. Which one is the lead's call; the first changes `Ring::start` and costs a log scan of up to
   `FEED_RING` entries per boot of a polled member.

### Fix (a): the account index stored with the tier ($0, 2026-12-05)

The lead's GO for (a). Each tier keeps its `NamedIndex` in `<t>__named` beside its rows (`workers/site/src/tier.rs`,
`NamedKeep`; `decisions/DECISIONS.md`, "`named-stored`"): one row per named account with its count, written by `seal`
in the same transaction as the rows that moved it, and a mark row naming the tier's `applied` when they were stored.
A boot whose tier stands at the mark reads the copy; any write the copy did not follow deletes the mark in its own
transaction, and a tier past the mark (a release that kept no copy wrote it) builds from the rows as before.

The bed: F276's bed, seeded fresh to 451 MB a member (150,000 comment rows), the site's own build of this branch
(`test-faults`) against the same bed on the build without the fix (`cfc6dfb3`'s, kept from the trace). Each trial
resets both followers, waits until each new boot names the leader (git advertisements only, which build no index),
then times each follower's first `write: true` narrow write read of the boot (`/read` with `index: true`, the read the
edge sends for `POST issues/{n}/comments`). The harness waits for the leader because a reset follower knows no leader
until a request wakes the group (F302's leaderless state), and a read before that answers `notLeader` without
building anything; those are not counted.

| First narrow write read of a boot | Site 1 | Site 2 |
| --- | --- | --- |
| Without the fix, 4 boots each | 1,729 to 1,818 ms | 1,616 to 1,890 ms |
| With the fix, 21 boots each | 77 to 128 ms | 73 to 190 ms |
| The same read warm, same boot (either build) | 63 to 292 ms | 60 to 152 ms |
| First read after a whole reload, no copy stored yet (builds and stores) | 1,728 and 1,733 ms | 2,306 and 1,785 ms |

So with the copy a woken follower's first write read is at the warm figure, about 1.9 s under `FOLLOWER_CALL`; the
scan runs once, on the first read after the copy is missing, and stores it [measured, local workerd]. A whole reload
of the scripts resets every member and the copy is then read, as the 21 boots after it show; the first-read rows
above are the build that first stored it.

Not measured in the bed: a write that lands between storing the copy and the next boot through the edge. The bed's
REST writes answered 503 "too large for this edge's tier read" on both builds, because the edge's narrow write read
met followers that knew no leader (`notLeader`) and fell back to a whole-tier read; that is F302's leaderless state,
not this change. 200 rows written through `/bench_seed` between storing and a boot (`graftyard_fold::seed`, which tells
the store of each row as `apply` does, so the copy followed them) left the next boot's read at 106 and 175 ms with
`write: true`; those rows name no author, so they moved no count, and the bed does not show a count moving between
boots. The native test does: `a_boot_reads_the_stored_named_accounts_only_while_they_follow_the_rows` in
`workers/site/src/tier.rs` moves counts across boots, lands a write while the index is not kept and a row restored
without `apply`, and checks each next boot against a scan of its rows.

### (c), the feed ring rebuilt after a boot: measured, not built ($0, 2026-12-05)

The lead's GO for (c), then its narrowing: measure a cold rebuild natively at 1,000, 9,000 and 30,000 log entries with
0 and 500 leases, and rebuild from a fold of current leases plus the log since the floor; stop above 5 s of CPU.

**Cost.** A scratch benchmark (not kept) built a repository fold over in-memory tiers with N live leases, encoded a log
of comment entries (1,800-byte bodies, about BF-62's) as a member stores them, then rebuilt a ring the way (c) would:
decode the last `FEED_RING.0` entries, `Ring::skip` at the window's floor with the current core tier, then
`Ring::feed` each entry with the current tiers. Native is x86-64 release; V8 is the same code built for
`wasm32-wasip1` and run in Node's V8, the engine workerd runs.

| Leases | Log entries | Window fed | Native decode + feed | V8 (wasm) decode + feed |
| --- | --- | --- | --- | --- |
| 0 | 1,000 | 1,000 | 2 ms | 6 ms |
| 0 | 9,000 | 9,000 | 35 ms | 129 ms |
| 0 | 30,000 | 10,000 | 41 ms | 147 ms |
| 500 | 1,000 | 1,000 | 357 ms | 444 ms |
| 500 | 9,000 | 9,000 | 3,245 ms | 3,837 ms |
| 500 | 30,000 | 10,000 | 3,579 ms | 4,249 ms |
| 4,000 (`LEASES_PER_REPO`) | 9,000 | 9,000 | 28,663 ms | not run |

Decoding is cheap (17 ms for 10,000 entries, 22 ms for all 30,000 in V8). The feed is the cost: `Ring::feed` rebuilds
the live-lease set (`LeaseView::live`, every lease row and its `holds` check) once per entry, so a rebuild costs about
0.4 ms per entry at 500 leases and scales with window times leases [measured]. These are in-memory tiers: a member
reads the lease rows through SQLite (`TierSql`, with the read memo in front), which this does not count, and LM-1's
hosted first poll took 15 to 46 s for about 1,070 entries at 500 leases before round 7's scan fix and the memo
(`decisions/DECISIONS.md`, "LM-1 round 7: a member's ring starts at its first poll"). Under 5 s at 500 leases, then,
but in one synchronous turn of about 4 s in V8, which is what put LM-1's isolate-mates into "Requests queued for too
long", and 28.7 s at the per-repository cap.

**Correctness.** A scratch test (not kept) on `lease_gates.rs`'s real members fed one ring live and rebuilt others
from the same log, and compared their events:

| Case | Live ring | Rebuilt with current leases | Rebuilt with the leases at the floor |
| --- | --- | --- | --- |
| Lease acquired before the floor, released in the window | `Released` | missing | `Released` |
| Lease acquired in the window, renewed, released after its first `expires` passed | `Released` at the release | `Expired` one entry early | `Expired` one entry early |
| Acquire, release, renew and expiry all inside the window | all four | the same | the same |

So a fold of current leases does not recover the named gap: a released lease's row is gone from the current tier, and
a `LeaseRelease` names only ids, so the rebuild cannot say what was released, nor its paths, which a poll's filter
reads. The floor's lease set recovers it, but no member holds the core tier as it stood at the floor. A rebuild also
reads each entry's live set from the current tier, so a renewal inside the window is not seen at the entries before
the end, and a lease looks expired at its first `expires`. And a lease acquired before the floor that expires inside
the window leaves no event and no row, so no rebuild from the log can report its `Expired` [read from the code:
`lease::prune` deletes it in `on_entry` with no event].

A rebuilt ring would serve such a cursor with a hold that silently skips those lease events, which the design's ring
rule exists to prevent (it answers 410 rather than skip). Not built; the lead's call is in "Next".
