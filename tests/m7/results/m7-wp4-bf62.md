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
- `row.mjs`: the `before`, `split` and `after` lines. Only `before` ran.
- `lib.mjs`: shared helpers.
- `hooksink/`: a hook receiver that records each delivery in arrival order.
