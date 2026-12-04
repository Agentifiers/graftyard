# BF-84 rerun on graft-m2b: the learner and readability clauses (F289, F290)

This run measured again the two BF-84 clauses that failed (`tests/m7/results/bf84.md`). Their fixes are on main `b9b83ec7`, which merged `m7-ops` `701dae34`. It ran on the `graft-m2b` test install on 2026-12-04 from 08:10Z to 09:04Z, with the lead's GO (T-01a17bda) and a $3 stop. It cost $0.30, $0.13 of it containers, on the install's meter from 08:10:42Z (`tests/fanout/m2bcost.py`). The driver is `tests/m7/wp12/bf84.mjs`, with the new phases `clone` and `caches`, and the days are `tests/m7/wp12/days.sh` with `BF84_RAW=bf84r`. Raw logs are in `tests/m7/raw/bf84r/`.

**Result: both clauses PASS.**
- An unpinned clone stopped serving a force-pushed blob after the windows. The sweeper deleted the clone-cache entries that were built before the cut. `compose/65541/` holds none of the 1,003 doomed objects.
- `graft-ops`'s daily cron read Analytics Engine's `wnam` counts and placed one learner in enam. graft-m2b has no site in wnam.

## The days

| Day | At (UTC) | From | What changed |
| --- | --- | --- | --- |
| Site 1 | 08:20 | `b9b83ec7` | Site a went from `36f7c53a` to `74c7848c`, b from `70e9e0e7` to `8c735a5b`, and c from `087bd4dc` to `e2c0b139`. `GRAFTYARD_GC=1`, `GRAFTYARD_ROLLUP=1` and `GRAFTYARD_GC_CHAINS=65541` were added. Image `e0dac143` (BF-84's) (`day-site1.log`) |
| Site 2 | 08:22 | `b9b83ec7`, `--skip-build` | a `9edd56af`, b `7f4c3546`, c `1e070dfe`. `GRAFTYARD_GC_EXPIRE=1` was added. The edge already enabled 32.53 on `ce30b589`, so no edge day was needed (`day-site2.log`) |
| Ops | 08:23 | `b9b83ec7` | `graft-m2b-ops` went from `c53e4459` to `61a404bf`, with a `* * * * *` trigger, `PAGES`, `TRAFFIC`, the read token, `PAGER_DEST` (a webhook.site bin), and the daily jobs every 5 minutes. The executor ran once a day (`OPS_EXEC_EVERY_MIN=1440`), so it did not page every run (`day-ops.log`) |
| Site off | 09:03 | `7a35071d`, prebuilt test-faults | Teardown, shared with M7-WP14's BF-86 rerun at its thread's request (T-01a1ccdd): a `d6e53583`, b `9d5465e3`, c `41a78d21`. Every GC variable was dropped, and `GRAFTYARD_AUDIT` and `SHARD_INSTANCE` were kept (`day-siteoff.log`) |

The edge stayed on `ce30b589` throughout. It answered the run on repository `m2b/bf84` (`repo:65541`), where the GC window hook set every window to 10 minutes and the run cadence to 2 minutes at 08:23:38 (`run.log`).

## Rows

| Clause | Result | Measured |
| --- | --- | --- |
| Deleted objects unreadable, the clone cache included (F290) | **pass** | At 08:21 the old evidence entry in bucket a was deleted, which left no `clone/65541/` key in any bucket (`evidence-delete.log`). Then 1,000 blobs were pushed to `doomed` as stored pack `P8V1Y5T9` (index 85). Two unpinned `--depth=1` clones of `doomed` each received all 1,003 doomed objects, and a fetch of blob `fe85ab99…` by id received it. That left three entries in bucket a: 08:23:45, 08:24:16 (2,087,276 bytes) and 08:24:48. `doomed` was deleted at 08:24:46. The objects became cruft in run 96 (08:35:54) and expired in run 107 (08:46:15), whose cut is 08:56:15. Before the cut, the entries were still there and an unpinned fetch of `fe85ab99…` at 08:48:48 still received it. At 08:58:31 all three entries were still there, marked `before_cut: true`. At 09:00:46 none was left in any bucket, and the doomed pack was gone from every bucket at 09:00:37 (`caches.log`, `watch.log`). From 09:01:43 an unpinned fetch of the blob answered `not our ref`, and so did a fetch pinned to each of shards 0, 1 and 2. A clone of `main` received 7 objects and no doomed one. The pack indexes in all three buckets name none of the 1,003 objects (`run.log`, `fetch-after.log`, `objects.log`). The one entry left at 09:02 was written at 09:01:49 by the `main` clone, after the cut |
| `compose/65541/` holds no expired object (the lead's condition) | **pass** | After the cut, buckets a and b hold 7 chain files each (base, two parts, each `.pack` and `.idx`, and `head`), uploaded between 02:57 and 03:51 during BF-84, and bucket c holds none. Each `.idx` names 2 objects and none of the 1,003 doomed ones. No `head` and no file name names a doomed object or the doomed commit (`compose-after.log`). They are the same files, with the same upload times, that a read-only `caches` run listed before the run started. The chain stays on `main`'s tips, which the force-push did not touch, so this measures a chain built beside a force-push, not one built on a tip that was later force-pushed away [inference, not measured] |
| `place_learners` adds a learner from the Analytics Engine counts (F289) | **pass** | The load sent 39,487 reads at 674/s from 08:25:19 and 43,569 at 728/s from 08:31:41, of which 14 got 503 (`load.log`). Analytics Engine counted them under `repo:65541` from `wnam`: 24,185 in the 08:25 minute and 32,594 in the 08:32 minute (`traffic.log`). The 08:35 daily run logged `place_learners: repo:65541 672 req/s: ["enam"]` (`ops-cron.log`). The leader's config went from index 71 with `learners: []` to index 94, generation 3, with learner `repo:65541#3#l0` on site 0 (enam) (`learners.log`). The 672 is the day's peak minute under the cron's 24-hour lookback, which was BF-84's 03:10. This run's own 08:32 minute, at 543/s, is also over `LEARNER_AT` (500), so either load places the learner. The Analytics Engine read was exercised, not a direct post to `/learners` |

## Observed besides the rows

- **F295 again, with GC off.** Site a's scheduled run logged "Too many API requests by single Worker invocation" twice, at 08:08:28 and 08:21:15, once for `sweep failed` and once for `fold audit failed`, both in the same invocation. Both were on version `36f7c53a`, before the site day: that build ran no GC variables and deleted nothing. The 08:21:15 one ran in the minutes the deploy took over. No site logged it on the run's own versions (Workers Logs, last hour at 09:05). So GC deletes are not what exhausts site a's subrequests: the sweep and the fold audit share one invocation, and that invocation's sum runs out with no GC work at all.
- **A bed sweep call timed out.** The second `bf84.mjs sweep` call, from about 08:58:00, timed out at the driver's 180 s (`sweep.log`). The deletion happened between 08:58:31 and 09:00:46. It could have been that bed run or site a's 09:00 `*/15` cron, since both overlapped. The site logs do not show which one deleted.
- **The vCPU alarm paged every minute.** It logged `PAGE graft-ops vcpu: reading /containers/usage: HTTP 403`, because this run's read token has no containers permission (M7-WP14's alarm, F279). Pages were sent to the bin. That is not this row's concern.
- **The learner stays in `repo:65541`'s committed config**, as BF-84's state did.

## Teardown

At 09:02Z the watch service was stopped, and ops' schedules were set to `[]` (`day-untrigger.log`).

1. `graft-m2b-ops` was rolled back to `c53e4459` at 100%, with schedules `[]` (`teardown.log`).
2. The site day from `7a35071d` dropped the GC variables (above).
3. `teardown.py --sweep` tore down `git#0`, `git#1` and `git#2` for `net:65541` (200 each), and found no shard container running.
4. The token `graft-m2b-bf84-read` was revoked. The Secrets Store secrets `graft-m2b-bf84-read-token`, `-pager-dest` and `-executor-trip` were deleted, and none named `bf84` is left. The webhook.site bin was deleted (204).

At 09:04:28Z: edge `ce30b589`, sites a `d6e53583`, b `9d5465e3`, c `41a78d21`, ops `c53e4459`, and no ops schedule (`final.log`).
