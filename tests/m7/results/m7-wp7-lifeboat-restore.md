# M7-WP7: BM-7's lifeboat-export restore into a new install, graft-m7b (2026-12-04)

This row ran `tests/m7/results/m7-wp7-lifeboat-restore-plan.md` once, with the lead's GO (T-01a17bda), and with the
lead's rulings: (b), a restore to a named cutoff between set A and set B plus a $0 plan at the lifeboat's cursor for the
RPO line; the prefix `graft-m7b` on the same install account; $2.5 on the prefix until the precreate ended, then $8 for
the whole row; stop if the lifeboat had not caught up 30 minutes after `up`; stop on two failures of the same cause.
Both installs were three sites (`graft-m7b-{src,dst}-site-{a,b,c}` in enam, weur and apac), built from main
`202d6f59`, site and edge with `--test-faults` and no SSH front (`--ssh-off`, F309). The lifeboat ran in this orb
from the product site, edge and lifeboat builds of the same commit, as BM-6's lifeboat line ran it. The driver is
`tests/m7/wp7/m7b.sh`, one step per call, every log line timestamped.

**Result: every BM-7 line passed on the lifeboat-export restore.** The source fed a lifeboat until it held all 4,108
of its chains, set A was written, a cutoff named, set B written, and the source was then cut off from this orb and
torn down, so the lifeboat held the only copy. `graftyard lifeboat export` wrote it as a vault bucket on disk in 11 s
(4,108 chains, 10,792 rows, 4 packs, 14 MB), and a new install restored from it to the cutoff with `restore apply
--dir`: **T0 to T6 = 37 min 36 s** for 4,106 chains on the first run, no chain failed. `check.mjs` passed every line,
the revoked-PAT and removed-SSH-key lines included, and `compare.py --entries` found 2,111 of 2,111 chains byte-equal to the export. **The RPO at
the lifeboat's cursor:** every set-B row the source could export was on the lifeboat when the source was lost (the
cursor 21:56:50, the loss 21:56:50); a restore to the cursor would carry 28 more rows than the cutoff's, set B
among them. **Spend about $4.1 for the row**, under the $8 stop. Everything is torn down.

## Timeline

All times are UTC, from `$L/marks.log` and the timestamped logs.

| Step | Time | Result |
| --- | --- | --- |
| Builds | to 21:07 | Release CLI and graft-blob; the source's site bundle with `test-faults`; the lifeboat's site, edge and lifeboat builds (product); the gitshard image, byte-identical to graft-m7t's (same digest) |
| Image push | 21:08:12 | Spend clock start |
| Source: `init`, `sites add` ×3, edge, site day, `BED_TOKEN` | 21:08 to 21:13 | Every step on its first try |
| Source: `install --genesis` and precreate | 21:13:59 to 21:32:14 | "created all 3072 Tokens shard groups"; then 1 of 64 `Names` ranges answered 503 (`names:421`: 1 of 3 voters joined, "claim unanswered", "run install again") |
| Precreate, `install` again | 21:32:28 to 21:34:59 | "created all 1024 Names shard groups". The $2.5 gate read $1.73 at its last read before the rerun |
| `boat`: R2 read token, `lifeboat init`, local CA, `lifeboat bundle` | 21:35 | `LifeboatAdd` committed at index 6 |
| `up` (graft-blob and the bundle as orb services) | 21:35:13 | The 30-minute catch-up clock starts |
| **Lifeboat caught up** | **21:43:04** | 7 min 51 s after `up`: 4,099 chains held, nothing owed, from 23 feed objects |
| Set A | 21:43:58 to 21:45:58 | As graft-m7t's (`m7ra`, `m7rb`, PATs `keep` and `late`, `m7rorg`, `own`, `orgrepo`, `big` with 6 inline pushes, SSH keys `keep` and `late`) |
| Cutoff | 21:47:00 | |
| Set B | 21:47:01 to 21:47:19 | `m7ra`'s `late` PAT revoked, `late` SSH key removed, `own` pushed `b1.txt`, `m7ra/after` created |
| **Set B on the lifeboat** | **21:56:38** | Each of set B's 14 chains held at least at its exportable index (below) |
| **Loss** | 21:56:50 | The source's edge and R2's S3 host to loopback for this orb; `/status` saved as the cursor; the source's last spend read; then the source torn down (21:56 to 22:00:25), read-back empty |
| **E0 to E1** `lifeboat export` | **22:00:39 to 22:00:50** | 11 s: 4,108 chains, 10,792 rows, 4 packs, 14,065,358 bytes |
| Plans | 22:00:50 | To the cutoff: 4,106 chains, 10,556 rows, 3 packs, none stuck. At the cursor: 4,107 chains, 10,584 rows, 4 packs, none stuck |
| **T0** destination `init` | **22:01:11** | |
| **T1** sites, edge, site day, `BED_TOKEN` | **22:04:18** | 3 min 7 s |
| **T2** restore genesis (`--restore-from lifeboat:lifeboat.m7b.test`) and `restore plan --dir` | **22:04:18** | The plan matches the export step's |
| **T3** `install` | **22:04:24** | "a restore genesis: run `graftyard restore apply`" |
| **T4** packs copied | **22:04:49** | 3 packs, 0 chains held |
| **T5** every chain at its index, writes closed | **22:31:30** | Run 1, all 4,106 chains 200 at the plan's index; no failure, no transport error |
| **T6** open pass ends | **22:38:47** | "restored 4106 chains"; every chain `opened true` |
| **T7** shard create after the rows | **22:41:14** | "created all" for both families |
| **T8** checks | 22:41:30 to 23:03:57 | Below |

**By step:** T0→T1 3 min 7 s, T1→T3 6 s, T3→T4 25 s, T4→T5 26 min 41 s (rows, one run), T5→T6 7 min 17 s (open pass),
T6→T7 2 min 27 s. graft-m7t's vault restore took 49 min 34 s, about 43 minutes without its two transient failures;
this one took 37 min 36 s with none. Rows went at about the same rate (`Names` 22:05:02 to 22:11:32, `Tokens`,
`Authz` and `Ids` 22:11:44 to 22:31:11, `Identity` and the repositories 22:31:24 to 22:31:30); the difference is the
plan, read from local disk in a second instead of the vault over S3, and no rerun.

## The lifeboat

- **Catch-up.** The copy held 1,800 chains after its first pass (9 feed objects), 3,200 after its third and 4,099 at
  21:43, nothing owed, 7 min 51 s after `up`, well inside the 30-minute stop. The open-file limit the bundle's
  `start.sh` raises held at 4,108 chains, the largest copy yet (BM-6's held 3,159).
- **The decoder** refused the row's stand-in release ("has no ReleaseUploaded"), as the plan expected: this row reads
  no decoder line.
- **Set B's wait** first stopped short. The driver read each set-B chain's entry count from the source's export
  endpoint and waited for the lifeboat to hold that many. `tokens:1885` and `tokens:344` (`m7rb`'s PAT shards,
  touched by set A only) stayed at 9 held against 11 served: their rows 10 and 11 are term-start noops, appended when
  each group elected again after its last write (21:45:57 and 21:45:58), which the feed never exports by design
  (`graftyard_git::export::exportable`, "`report-guard`"). The source's export bucket confirmed it: both chains' last
  feed object carried rows 5 to 9. The driver now counts each chain to its last row that is not a noop, and the wait
  then passed at once (21:56:38). A harness fault, not a lifeboat one; one failure, not two.
- **The cursor** (`$L/cursor-status.json`): `current_at` 21:56:49.992, 4,108 chains held, nothing owed, none halted
  or gone, 4 packs.

## The RPO line

The plan at the cursor (no apply) holds 4,107 chains and 10,584 rows against the cutoff plan's 4,106 and 10,556: 28
rows more, on the 6 chains set B wrote (`authz:7310001`, `identity:7310001`, `repo:65536`, `tokens:1636`,
`tokens:2239`, `names:884`), and `repo:65538` (`after`) itself; the cursor plan also holds the
4th pack (`b1.txt`'s push). Its newest row is 21:48:25.964. Every one of set B's exportable rows was held before the
loss, so a restore to the cursor would have lost no write the source acknowledged before 21:56:38, the last time
the wait read the source. The lifeboat's published lag (`x-graftyard-lifeboat-lag`, its pass lines' `lag_s`) was 1
to 6 s while feed objects arrived and rose to 37 s at most before the loss, on passes that found no new object with the
source idle after set B. After the loss every pass logged `feed list: 404` (the export bucket was deleted). That is the
stated RPO for this row: the feed's round plus the puller's pass, tens of seconds at most.

## Checks

**After the restore** (`tests/m7/wp7/check.mjs`, 22:41:32 to 22:42:15): **every check passed.**

| Check | Result |
| --- | --- |
| `m7ra` keep PAT, `m7rb` keep PAT | 200, 7310001; 200, 7310002 |
| `m7ra` late PAT, revoked after the cutoff | **401** |
| `m7rb` late PAT, never revoked | 200 |
| `GET /orgs/m7rorg`; `m7ra`'s membership | 200, 7310010; 200, `admin` |
| `m7ra`'s SSH keys, `GET /user/keys` | **`keep` listed, `late` not** |
| `m7ra/own`, `m7rorg/orgrepo`, `m7ra/big` | 200, ids 65536, 131072, 65537; `main` at set A's heads over HTTPS |
| Clone `m7ra/big` | `fsck --strict` clean, 6 big files |
| `m7ra/after`, created after the cutoff | 404 |
| Clone `m7ra/own` | `fsck --strict` clean, `README.md`, `a1.txt`, `a2.txt` |
| Push to `m7ra/own` after the restore | Acknowledged and served back |

**Rows byte for byte** (`compare.py --entries`, 22:42:20 to 23:03:57): every chain with writes past its creation row,
2,111 of them (every non-sharded chain and every `Tokens` and `Names` shard past index 1), read through the
destination's export endpoint under an install-scoped export token and compared with the export's `entries/` pages.
**2,111 of 2,111 byte-equal through the plan index**, no mismatch (`$L/check.log`).

## Spend

`tests/fanout/acctcost.py` from 21:08:12Z, the prefix `graft-m7b` on the install account.

| Read | `graft-m7b` |
| --- | --- |
| 21:16, precreate under way | $0 (the meter lags a few minutes) |
| 21:20 | $0.39 |
| 21:24 | $0.86 |
| 21:28 | $1.30 |
| 21:32, the gate's last read (precreate's first pass ends) | $1.73 |
| 21:56:50, source's last read before teardown | $2.09 |
| 23:04, destination's last read before teardown | $2.03 (the source's deleted scripts have left the sum) |

**The precreate cost $1.73 to its first pass's end**, as graft-m7t's whole precreate did (F306); the $2.5 gate never
came close, and the `install` rerun that started the last `Names` range is in the $2.09. **Total: about $4.1**,
against the $8 stop: the source $2.09 and the destination $2.03, each its last read. The lifeboat cost nothing on
Cloudflare beyond R2 reads of the export bucket (inside the source's figure). The plan's estimate was about $4.5 to
$5.

## Teardown

`tests/m7/wp7/teardown.sh` and `m7b.sh down`.

- **Source, 21:56:50 to 22:00:25, inside `loss`.** 12 shard containers torn down through the test edge, 4 scripts, 3
  container applications, 4 buckets (the export bucket's 92 objects, then 58, 30 and 38) and 3 queues deleted. Read-back:
  `scripts [] containers [] buckets [] queues []`.
- **Destination, 23:04 to 23:06.** 3 shard containers, 4 scripts, 3 container applications, 3 buckets (19, 9 and 14 objects), 3 queues.
  Read-back: `scripts [] containers [] buckets [] queues []`.
- **Lifeboat.** The `m7b-boat` and `m7b-blob` orb services stopped; the lifeboat's R2 read token (`btok`) and the
  site-write token (`stok`) deleted; no `# m7b` line left in `/etc/hosts`.
- **Image.** `graft-m7b-gitshard:202d6f59` deleted; the registry lists no `graft-m7b` image.
- **Read-back, 23:06.** `containers left: []`, `scripts left: []`, `buckets left: []`, `queues left: []`,
  `tokens left: []` under `graft-m7b`.

## What this settles and what is left

- **BM-7's lifeboat-export restore** passed every line hosted: no entry lost up to the cutoff, both PATs, the revoked
  PAT 401, the SSH key list, the user-owned repository and the org. With graft-m7t's vault restore, both of BM-7's
  restores have now passed hosted. BM-7's other parts (the self-hosted install, the SSH clone line, F309) are not
  this row's.
- **Restore time from a lifeboat export:** 37 min 36 s from `init` to open for 4,106 chains, plus 11 s of export.
- **The RPO at the cursor:** seconds; every set-B row held at the loss.
- **Found:** the precreate's one `Names` range 503 (a voter not answering its claim; `install` again converged, as
  graft-m7t's sites add did), and the driver's set-B wait counting noops (fixed in `m7b.sh`).
- **Left:** F309 and BM-7's self-hosted install (M7-WP1).
