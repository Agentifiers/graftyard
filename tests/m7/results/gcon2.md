# M7-WP12's GC-on rerun on graft-m2b: F313, F295 and F314 hosted

This row is the lead's GO of 2026-12-04 (T-01a17bda) to prove F313, F295 and F314 on one hosted run, after `m7-f295b` merged. It ran with GC on and a $2 stop, built from main `b42de4a1`, which carries all three. It ran on the `graft-m2b` test install on 2026-12-04 from 16:31Z to 17:52Z, after B0-02's BF-86 rerun released it (T-01a1ccdd).

Cost: **$0.17**, $0.11 of it containers, on the install's meter from 16:31:11Z (`tests/fanout/m2bcost.py`, `final.log`).

Scripts:
- The days are `tests/m7/wp12/days.sh` with `BF84_RAW=gcon2`. The image is new: `IMAGE_TAG=gcon2` and `IMAGE_TXT` name this row's own, built from `b42de4a1`'s `containers/git` for F313's `/compose?base=1`.
- The driver is `tests/m7/wp12/bf84.mjs`. Its `caches` phase now also reads each bucket's `answers-cut/65541/record`.
- The SLO pipeline, tokens and secrets come from `tests/m7/wp12/gcon.sh` with `SLO_TABLE=slo_gcon2`. The catalog still held the first row's `graftyard.slo_gcon`, and a sink cannot write a table that exists (`setup.log`, `setup-2.log`).
- The watch is `tests/m7/wp12/watch.sh`, run as an orb service: `watch` and `caches` every 2 minutes.
- The sweep reports come from `tests/m7/wp12/sweeplog.py`, which reads Workers Logs.

Raw logs are in `tests/m7/raw/gcon2/`. They are scrubbed of the account, the workers subdomain, home paths and the stream, sink and pipeline ids.

**Result:**
- F313 passes. After the cut the builder dropped the chain built before it and put a new base. The sweep purged every derived answer from before the cut and wrote the answers-cut record to all three buckets. The force-pushed tip and the doomed blobs then answered `not our ref`.
- F295 passes. No site logged the subrequest error. Each sweep's `calls` stayed at or under 6,000, and the run that reached 6,000 stopped and resumed from its cursor.
- F314 passes. `graftyard slo query --since` ran against Basin SQL and answered.

## The days

| Day | At (UTC) | From | What changed |
| --- | --- | --- | --- |
| Resources | 16:31 | `gcon.sh setup` | The read and catalog tokens, the three secrets, bucket `graft-m2b-slo` with Basin Catalog, stream `graft_m2b_slo`, sink into `graftyard.slo_gcon2`, pipeline (`setup.log`, `setup-2.log`) |
| Image | 16:32 | `b42de4a1` | `graft-m1-site-gitshard-git:gcon2`, digest `97b8df43` (`day-image.log`) |
| Site 1 | 16:44 | `b42de4a1` | a `5c189844`, b `67846960`, c `d5d0338b`, from `34c23895`, `fbe9a7ca`, `f4bbcb65`. `GRAFTYARD_GC=1`, `GRAFTYARD_ROLLUP=1` and `GRAFTYARD_GC_CHAINS=65541` added, image `gcon2` (`day-site1.log`) |
| Edge | 16:49 | `b42de4a1` | `graft-m2b-edge` from `ce30b589` to `d98e258b`. 32.53 was already enabled, so no plain-text variable changed. `SLO_STREAM` was bound to the new stream (`day-edge.log`) |
| Site 2 | 16:50 | `b42de4a1`, `--skip-build` | a `57af9a95`, b `7293c7c9`, c `956a1936`, with `GRAFTYARD_GC_EXPIRE=1` added (`day-site2.log`) |
| Site off | 17:47 | `b42de4a1`, `--skip-build` | Teardown: a `217dc7a2`, b `debf3e79`, c `a86e1aee`. Every GC variable was dropped; `GRAFTYARD_AUDIT` and `SHARD_INSTANCE` were kept (`day-siteoff.log`) |

There was no ops day. None of the three rows needs the pager or the daily jobs, so `graft-m2b-ops` stayed on `c53e4459` with no schedule.

The GC window hook set every window of `m2b/bf84` (`repo:65541`) to 10 minutes and the run cadence to 2 minutes at 16:51:18 (`windows.log`).

## Rows

| Check | Result | Measured |
| --- | --- | --- |
| F313: no composed-miss chain built before the cut serves after it | **pass** | **Setup:** 300 blobs were committed on `main` as `702065e2` (303 new objects) and fetched depth-1 three times (`ctip.log`). The builder stepped the chain: `part-5b210db0…-702065e2…` in buckets a and b, uploaded 16:52:14 and 16:52:15, its index naming 302 of the 303. `main` was force-pushed back to `5b210db0` at 16:53:31 (`compose-ctip.log`, `ctipback.log`). The 1,000-blob `doomed` branch, pushed at 16:51 and fetched once, was deleted at 16:53:36 (`clone.log`, `forcepush.log`). Run 259 expired them at 17:16:27, so the cut was 17:26:27 (`watch.log`). **Builder:** at 17:27:45 and 17:27:46, its first step after the cut, it put a new `base-5b210db0…` and `head` to both warm buckets and deleted the part. No `compose/` file then held a doomed or force-pushed object (`caches.log`, `compose-after.log`). **Fetches:** at 17:28:40, before any sweep, a fetch of `702065e2` by id answered `not our ref`. A doomed blob was still served from a clone-cache entry built before the cut (`fetch-at-cut.log`); the sweeper backstop's row below covers it |
| F313: the sweeper purges derived answers from before the cut and records it | **pass** | **Sweep:** site a's `*/15` sweep at 17:30 reached `net:65541` 3 to 7 minutes after the cut and did 67 deletes and 1 marker, none failed (`sweeps.log`). **Buckets:** by 17:34:40 bucket a's eight `clone/65541/` entries from before the cut were gone, and the one left was uploaded at 17:28:50, after the cut. `answers-cut/65541/record` read `{"repo:65541":259}` in all three buckets (`caches.log`). **Fetches:** from 17:32:16 every watch fetch of a doomed blob answered `not our ref` (`watch.log`). At 17:36, unpinned fetches by id of the force-pushed tip and two doomed blobs all answered `not our ref`, and a depth-1 clone of `main` received 5 objects and no doomed one (`fetch-after.log`). No pack index in any bucket names a doomed object (`objects.log`) |
| F295: no subrequest error, each sweep's `calls` at or under 6,000, and the cursor resumes | **pass** | 13 sweeps from 16:45 to 17:30 over three sites: no `Too many API requests`, `sweep failed` or `fold audit failed` line on any site (`sweeps.log`). **The 16:45 run:** site a's run started at cursor 131394, where the networks with thousands of unmarked packs are. It charged exactly 6,000 calls, stopped with `cut: true` after 13 networks and 17,885 alarms, and stored `next: 131406`. **Resume:** the 17:00 run resumed at 131406 (4,841 calls, 17 networks, `walled` at its 8-minute wall) and stored `next: 9043970`. The 17:15 run resumed there and reached the end of the list (143 calls). The 17:30 run started over and swept `net:65541` (482 calls). Sites b and c home no networks, 9 calls each. In the first GC-on row (`tests/m7/results/gcon.md`) the same 131394 start failed with the subrequest error |
| F314: `graftyard slo query --since` | **pass** | `graftyard slo query --bucket graft-m2b-slo --table graftyard.slo_gcon2 --since 2026-12-04` answered `success: true` with 15 files scanned and no bad minute (`slo-query.log`). The query is `minute >= 1796342400000` (`slo-sql.txt`). The 90-second load sent 11,199 reads, every one a 200 (`load.log`). The table summed 7,793 reads at 16:54 and 2,954 at 16:55 against the load's 7,857 and 2,188 by the client's clock (`slo-rows.log`) |

## Notes

1. **A cached answer outlives the cut until the sweep.** Between the cut (17:26:27) and site a's sweep reaching the network (17:33), an unpinned fetch of a doomed blob was served from a clone-cache entry built before the cut (`fetch-at-cut.log`). This window is as designed: the edge reads the cache without the chain's GC, so the sweep is what removes the entry. With the product's 7-day `CONSUMED_KEEP`, the window is at most one sweep cycle after the cut [inference].
2. **The fetch of the force-pushed tip by id answered `not our ref` before the sweep.** The builder's new base no longer names that tip, and a manifest entry that reads the deleted part fails its chain check and misses [inference: `crates/git/src/compose.rs`, `clone_lookup`].
3. **Site a's 16:45 sweep used its whole budget.** 6,000 calls covered 13 networks of old test repositories, whose 17,885 alarms are unmarked packs past `REQUEST_RETENTION`. They are looked up on every pass. The rule worked as built: the run stopped and the next resumed.

## Teardown

At 17:46Z the watch service was stopped. Then:

1. `graft-m2b-edge` was rolled back to `ce30b589` (`rollback.log`).
2. The site-off day: a `217dc7a2`, b `debf3e79`, c `a86e1aee`, from `b42de4a1` with the GC variables dropped (`day-siteoff.log`).
3. `teardown.py --sweep` tore down `git#0` for `net:65541` (200) and found no shard container running (`teardown.log`).
4. `gcon.sh teardown` deleted:
   - the pipeline, the sink and the stream;
   - Basin Catalog on `graft-m2b-slo`, then the bucket's 113 objects, then the bucket;
   - the three secrets;
   - both tokens;
   - the webhook bin, which answered 204 (`resources-teardown.log`).

At 17:52Z: edge `ce30b589`, sites a `217dc7a2`, b `debf3e79`, c `a86e1aee`, ops `c53e4459` with no schedule. No row token or secret, no SLO stream and no SLO bucket (`final.log`). graft-m2b was released to B0-02's residency plan at 17:52Z.

These remain:
- repository `m2b/bf84` (`repo:65541`) with its 10-minute GC windows;
- `compose/65541/` (the new base) and one `clone/65541/` entry from after the cut, in bucket a;
- `answers-cut/65541/record` in all three buckets.
