# M7-WP12's GC-on row on graft-m2b: F295, F291 and F290's force-pushed tip

This row is the lead's follow-up to BF-84 (T-01a17bda, 2026-12-04). It ran with GC on and a $2 stop, built from main `c329dfa6`, which carries F295 and F291. It ran on the `graft-m2b` test install on 2026-12-04 from 10:55Z to 12:46Z. M7-WP14's BF-86 thread (T-01a1ccdd) agreed to the timing.

Cost: **$0.31**, $0.18 of it containers, on the install's meter from 10:55:09Z (`tests/fanout/m2bcost.py`).

Scripts:
- The days are `tests/m7/wp12/days.sh` with `BF84_RAW=gcon`. It now reads every live variable from the deployed version, as `tests/fanout/live.sh` does, because of F297.
- The driver is `tests/m7/wp12/bf84.mjs`. Its new phases `ctip` and `ctipback` build the force-pushed tip.
- The row's tokens, secrets, webhook bin and SLO pipeline come from `tests/m7/wp12/gcon.sh` and are deleted by it.

Raw logs are in `tests/m7/raw/gcon/`. They are scrubbed of the account, the workers subdomain, the store, the stream id, the customer key and home paths.

**Result:**
- F291 passes.
- The containers permission works.
- F290's force-pushed-tip case fails: after the cut, `compose/` still holds the expired tip's objects. Separately, the clone-cache entries built before the cut were kept, because the sweep reached the network after `answers_cut`'s window. A new F row is proposed for both; its id waits on the lead.
- F295 fails once: one sweep invocation on site a hit the subrequest limit, with the sweep alone in its invocation.
- GC itself deleted every doomed pack, and the pinned shards answer `not our ref`. But an unpinned fetch of a doomed blob by id still received it after teardown.
- Finding 3 below, `bad_minutes` fails in Basin SQL, is a CLI bug.

## The days

| Day | At (UTC) | From | What changed |
| --- | --- | --- | --- |
| Resources | 10:59 | `gcon.sh setup` | Two tokens: `graft-m2b-bf84-read` (R2 Storage Read, Account Analytics Read, Workers Scripts Read and **Workers Containers Read**) and `-catalog`. Three Secrets Store secrets: `-read-token`, `-pager-dest` (a webhook.site bin) and `-executor-trip`. Bucket `graft-m2b-slo` with Basin Catalog. Stream `graft_m2b_slo`, sink `graft_m2b_slo_sink` into table `graftyard.slo_gcon`, and pipeline `graft_m2b_slo_pipe`. A sink cannot write a table that already exists, and BF-84 left `graftyard.slo` in the catalog (`setup.log`, `setup-2.log`) |
| Site 1 | 11:12 | `c329dfa6` | Site a went from `d6e53583` to `c3e218ae`, b from `9d5465e3` to `01e94951`, and c from `41a78d21` to `f4f42d64`. `GRAFTYARD_GC=1`, `GRAFTYARD_ROLLUP=1` and `GRAFTYARD_GC_CHAINS=65541` were added, with image `e0dac143`. Each site now has the two Cron Triggers `*/15 * * * *` and `7,22,37,52 * * * *` (F295) (`day-site1.log`) |
| Edge | 11:16 | `c329dfa6` | `graft-m2b-edge` went from `ce30b589` to `f4fa453b` at 100%, and `edgever` exited 0. No plain-text variable changed. `SLO_STREAM` was bound to the new stream, beside `PAGES` and `TRAFFIC` (`day-edge.log`) |
| Site 2 | 11:17 | `c329dfa6`, `--skip-build` | a `3dcd102a`, b `e4f3fd41`, c `7b7e4749`. `GRAFTYARD_GC_EXPIRE=1` was added (`day-site2.log`) |
| Ops | 11:18 | `c329dfa6` | `graft-m2b-ops` went from `c53e4459` to `886dfaa2`, with a `* * * * *` trigger, the pager, and the daily jobs every 5 minutes (`day-ops.log`) |
| Site off | 12:41 | `c329dfa6`, `--skip-build` | Teardown: a `34c23895`, b `fbe9a7ca`, c `f4bbcb65`. Every GC variable was dropped, and `GRAFTYARD_AUDIT` and `SHARD_INSTANCE` were kept (`day-siteoff.log`) |

The GC window hook set every window of `m2b/bf84` (`repo:65541`) to 10 minutes and the run cadence to 2 minutes at 11:18:26 (`windows.log`).

## Rows

| Check | Result | Measured |
| --- | --- | --- |
| F291: a load minute's SLO total matches Analytics Engine's | **pass** | 150 s of reads at 40 in flight, 27,941 in all, every one a 200 (`load.log`). The read journey in Basin SQL against Analytics Engine's `_sample_interval` sum (the load counts by the client's clock): 11:21 has 11,015 against 10,952 (load 11,044); 11:22 has 11,114 against 10,967 (load 11,195); 11:23 has 5,798 against 5,987 (`slo-final.log`, `traffic.log`). Each minute arrived as 19 to 60 rows, one or more per isolate. BF-84's worst minute held 11,732 of about 43k. After the load the table kept getting the watch loop's few reads per minute, 3 each, so idle isolates' last minutes arrive |
| Containers permission for F279's vCPU alarm | **pass** | `graft-ops` logged `graft-ops vcpu: 7.25 of 15000` and `8.25 of 15000` each minute, with no `/containers/usage: HTTP 403` page. The pager sent nothing: the webhook bin received 0 requests (`pager.log`), and the executor ran once a day, so it never ran its trip key |
| F295: the sweep and the fold audit in separate invocations, no subrequest error | **fail once** | Every site ran `sweep` on `*/15` and `fold audit` on `7,22,37,52`, each in its own invocation. Sites b and c ran 6 of each with no error. Site a's 11:30 `*/15` invocation on `3dcd102a` logged `sweep failed: Error: Too many API requests by single Worker invocation` at 11:35:46. That request id logged nothing else, so the sweep alone exhausted the invocation (`f295-logs.log`, Workers Logs). Site a's next run, at 11:45, swept with 20,000 `alarms` across four networks (131394, 131396, 131406, 131408), hit its wall (`walled: true`), and finished at 11:53:29 (`sweeps-a.log`). So the sweep alone can exhaust an invocation when its networks plan many alarms. Site a also logged `fold audit failed` with the same error at 10:54:56, on `d6e53583`, before the site day |
| GC deletes the doomed objects after their windows | **pass** | 1,000 blobs were pushed to `doomed`, a stored pack at index 126 (11:18:45), and `doomed` was deleted at 11:20:43. The objects expired in run 157 at 11:43:05; the cut was 11:53:05. Site a's sweep reached `net:65541` only at 12:34:55, because it walks 20 networks per run in id order from a stored cursor (it ended the list at 12:15:39), and there it did 61 deletes and 1 marker (`sweeps-a.log`). Afterwards every bucket's pack indexes name 0 of the 1,003 doomed objects (`objects.log`), and a fetch of a doomed blob or of the force-pushed commit, pinned to each of shards 0, 1 and 2, answered `not our ref` (`fetch-pinned.log`) |
| F290's case: `compose/` built on a tip later force-pushed away | **fail** | 300 blobs were committed on `main` as `e62a3b5c` (303 new objects) and pushed, then fetched depth-1 three times. The builder stepped the chain to that tip: `part-5b210db0…-e62a3b5c….pack` in buckets a and b, its index naming 302 of the 303. `main` was then force-pushed back to `5b210db0` at 11:20:38 (`ctip.log`, `compose-ctip.log`, `ctipback.log`). After the cut and the 12:34 sweep, at 12:35:49, that part and the `head` naming it were still in both buckets (`compose-after.log`). An unpinned fetch of `e62a3b5c` by id received all 309 objects at 12:34:59 and again at 12:47:13, after teardown (`fetch-after.log`, `fetch-after-teardown.log`). Pinned shards refused it, and clone entry `2740c2d2…` is a manifest for want `e62a3b5c` that reads its packs from `compose/`, so the cache entry served it through the chain's files |
| F290: cached answers built before the cut go with the run | **fail** | `answers_cut` lists the clone and archive caches only while `now` is between the cut and `RUNS_KEPT - 1` keeps after it: 11:53:05 to 12:23:05 here. Site a's sweep did not reach `net:65541` inside that window, so the five `clone/65541/` entries uploaded before the cut were still there at 12:35:49 (`compose-after.log`). Two of them are manifest entries. One, `88bb09f1…`, holds the `doomed` want `3e355a60` with a 1,003-object tail, and the other names the force-pushed tip's part. An unpinned fetch of doomed blob `e616a2be` by id still received it at 12:34:58 and at 12:47:12, after teardown (`fetch-after.log`, `fetch-after-teardown.log`). Entry `bf1cfe5f…` (2,142 bytes, uploaded 11:20:52, the watch loop's first fetch of that 2 KiB blob) is the likely answer [inference]. This is the same failure F290 fixed, seen when the sweep comes late: BF-84's rerun swept within minutes of its cut |
| `graftyard slo query --since` | **fail** | Basin SQL answers `invalid query: Invalid function 'to_unix_timestamp'`, which `bad_minutes` (`cli/src/alerts.rs`) emits. BF-84 used `--sql`, so the default query never ran hosted. The row queried with a numeric minute |

## Findings

1. **The answer-cache cut misses when the sweep comes late.** `GcRead::answers_cut` returns a cut only inside `[cut, cut + (RUNS_KEPT - 1) × consumed_keep_ms)`. With 10-minute windows that is 30 minutes. Site a's sweep took four `*/15` runs to cycle its 59 networks, so `net:65541` came round after the window, and the old clone-cache entries stayed. With product windows (7-day `CONSUMED_KEEP`, so 21 days) a sweep cycle cannot miss the window, so this may be an artifact of the row's short windows [inference]. A sweep that fails for 21 days on a network would still miss it.
2. **`compose/` keeps a chain built on a tip that was force-pushed away.** The follow-up the F290 row recorded is now measured: the part holding the expired tip's 302 objects stays in every warm bucket after the cut. Both fetches that received them went through clone entries kept by finding 1, one a manifest that reads the chain's part. Whether a fresh composed answer would serve them once the clone cache is clean is not separated here. A fetch by id is not composable, and a depth-1 clone of `main` wants `5b210db0`, whose chain packs the part does not join [unverified]. Fixing it would take one of two changes: the sweeper deletes a chain file uploaded before the cut, as F290 does for the answer caches, or the builder starts a new base after a force-push off its tip.
3. **`bad_minutes` does not run in Basin SQL.** A one-line fix: compare `minute` to a number the CLI computes from `--since`. It needs a new F id from the lead.
4. **F295 is not fully closed.** The split removed the fold audit's share, but site a's sweep alone hit the subrequest limit once. It had planned about 20,000 alarms across its networks, which is the per-R2-call charge the F295 row asked for first. That run was also `walled` [measured].
5. **The watch's fetch hung once.** A depth-1 fetch of a doomed blob at 12:03:09 hung for about 7 minutes and timed out (`watch.log`). It is not traced.

## Teardown

At 12:38Z the watch service was stopped. Then:

1. `graft-m2b-ops`'s schedules were set to `[]`, and it was rolled back to `c53e4459` (`day-untrigger.log`, `rollback.log`).
2. `graft-m2b-edge` was rolled back to `ce30b589`, which binds `SLO_STREAM` to BF-84's deleted stream as before (`rollback.log`).
3. The site-off day: a `34c23895`, b `fbe9a7ca`, c `f4bbcb65`, from `c329dfa6` with the GC variables dropped. These are not the versions the row started from (`d6e53583`, `9d5465e3`, `41a78d21`, from `7a35071d`). A rollback would have reset the sites' members as a site day does, and main's build is what the next row would deploy.
4. `teardown.py --sweep` tore down `git#0`, `git#1` and `git#2` for `net:65541` (200 each) and found no shard container running (`teardown.log`).
5. `gcon.sh teardown` deleted:
   - the pipeline, the sink and the stream;
   - Basin Catalog on `graft-m2b-slo`, then the bucket's 157 objects, then the bucket;
   - the three secrets;
   - both tokens;
   - the webhook bin, which answered 204 (`resources-teardown.log`).

At 12:46Z: edge `ce30b589`, sites a `34c23895`, b `fbe9a7ca`, c `f4bbcb65`, ops `c53e4459`, and no ops schedule. No `graft-m2b-bf84*` token or secret, no `graft_m2b_slo` stream, and no SLO bucket (`final.log`).

These remain:
- repository `m2b/bf84` (`repo:65541`) with its 10-minute GC windows;
- the five `clone/65541/` entries and `compose/65541/` in buckets a and b (the evidence for findings 1 and 2);
- table `graftyard.slo` in the deleted bucket's catalog, gone with the bucket.
