# M7-WP14: F280's residency row again on graft-m2b, after F320 and F321 (2026-12-05)

The lead's GO (T-01a17bda, 2026-12-05): graft-m2b from main `48afe63b` (F320 and F321 merged), a $1 stop, a site day
and an edge day, the pass line unchanged: every rule line, plus the bucket line after c2 and c3 with no object of a
resident network in a bucket outside its sites; all three buckets read for c2's fork's network prefix; F321's group
creates counted, each finishing without precreate; graft-m2b reverted to its saved bindings after. Harness: the first
row's (`tests/m7/f280/row.sh`, `seed.mjs`, `cases.mjs`) with fresh logins (`P=f281`, ids from 7929000) and state
(`STATE=~/.graft-f281`); `cases.mjs` now pushes a stored pack from c2's `Tri` fork and lists the network's prefixes in
each bucket; `recheck.mjs` rereads the forks and lists every key; `creates.py` counts the creates from Workers Logs.
Raw rows: `tests/m7/raw/f280-r2/`.

**Verdict: PASS on state; two first reads lag.** Every residency rule holds, the bucket line passes after c2 and c3,
enam holds no object of either resident network, and all seven repository groups the row created finished with no
`no config` line. Two checks failed only on their first read: case 3's and c2's forks answered `fork: false` right
after they turned ready and `fork: true` with the right `parent` on the reread (F324).

## Days and spend

| Step | When (UTC) | Result |
| --- | --- | --- |
| state | 01:12 | edge `ce30b589` (the first row's revert), sites `851f4470`, `594d4bfc`, `8624dee6` (the first row's site day), 0 shard containers; 47 edge bindings saved |
| site | 01:26 | site day from `48afe63b`, `test-faults`, `GRAFTYARD_AUDIT=1` and `SHARD_INSTANCE=standard-4` carried, image `gcon2`: a `c3efbd36`, b `a100dcce`, c `c3b8c7f1`; still migration tag v7; recorded for `readers.py`. A first try stopped at `live_guard` on a transient empty deployments read, $0 |
| edge | 01:35 | `e7da3914` from `48afe63b`: `readers.py` ok for the nine formats on all three sites; plain-text diff is `FORMATS_ENABLED` plus the nine only. `SLO_STREAM` left out as in the first row (its stream is gone; F297 warning) |
| seed | 01:36 | `f281tri` 7929001, `f281tri2` 7929002, `f281tri3` 7929003 (`Tri`); `f281eu` 7929011, `f281eu2` 7929012 (`Eu2w` on [1, 2, 0], home 1, enam the Witness); `f281tri/r` 17563648, `f281eu/home` 17629184 (each with 1.5 MiB), `f281eu/a` 17629185 |
| run | 01:39 | one pass, the default forkers (`f281tri2`, `f281eu`): no second org or user needed |
| recheck | 01:44, 01:49 | forks reread; every key under each network's prefixes in all three buckets |
| revert | 01:49 | `wrangler rollback` to `ce30b589`; bindings identical to the start |
| sweep | 01:50 | 5 shard containers torn down, none running after; PATs revoked, `GET /user` 401 for all three |

**Spend: $0.17** (`PREFIX=graft-m2b tests/fanout/acctcost.py`, $0.05 to $0.22), 38 minutes from `state` to `sweep`.
The sites stay on `48afe63b`.

## Cases

| # | Result | Evidence |
| --- | --- | --- |
| 1 | PASS | `f281tri/r` to `f281eu`: 422 naming residency; still 17563648; `f281eu/r` 404 before the fork |
| 2 | PASS | `f281eu/home` to `f281tri`: 422 naming residency; unchanged; `f281tri/home` 404 |
| c1 | PASS | `f281eu/a` to `f281eu2`: 202; `f281eu2/a` is 17629185 after 7.9 s; the old name answers with the same id |
| 3 | PASS on state, first read lagged | Into `f281eu` on the first try (the first row needed a second org, F321): 202, ready in 17.5 s as 17629186, unlisted in the parent's forks (0 before and after), refs equal, the copied pack under `pack/17629186/` in weur (2) and apac (2), a push to the parent not in the fork. The first read said `fork: false`; the reread at 01:44 says `fork: true`, `parent` `f281tri/r` |
| 4 | PASS | REST `head: f281eu:main` 422 and GraphQL `createPullRequest` `UNPROCESSABLE`, both naming residency; 0 pull requests before and after |
| c2 | PASS on state, first read lagged | `f281tri2` forks `f281eu/home`: 202, listed in its forks, ready in 20.0 s as 17694720, first read `fork: false`, reread `fork: true`, `parent` `f281eu/home`. Then `f281tri2` pushed a 1.5 MiB commit to it (`3b5ad7cb`), so the edge's push tee placed a stored pack of the network. The fork's group (`Tri`, home enam) promoted its log from its leader on site a, enam, which called site b's shard (`POST /promote ... net=17629184` on b at 01:42:04; `promotion Some((1, 6)): 1 packs, 1573651 B` on a at 01:42:07), and its warm sites were 1 and 2 (`shard warm 17694720 site 1`, site 2 skipped as stopped): a leader outside the network's sites, the case F320 was about |
| c3 | PASS | `f281tri2` forks `f281tri/r`: 202, ready in 16.3 s (17694721); a push to `c3` and a pull request: 201, #1 |

## The bucket line: PASS

Read 20 s after a 1.5 MiB push to `f281eu/home` (the case run), and again by key at 01:49:

| Network | enam (site 0, Witness) | weur (site 1) | apac (site 2) |
| --- | --- | --- | --- |
| 17629184, `f281eu/home` and c2's fork | 0 | 12: 5 packs, their idx and 5 markers | 12, the same keys |
| 17629186, case 3's detached fork | 0 | 6 | 6 |
| 17629185, `f281eu/a` | 0 | 3 | 3 |

The five packs of 17629184 in weur and apac are the seed push (01:38:20), the root's promotion (01:39:09), the
root's bucket push (01:41:16), **c2's fork push (01:41:59, 1,573,655 B)** and **c2's fork promotion (01:42:05)**: the
two writers F320 moved now place the network's objects on the root owner's content sites. In the first row the fork's
promotion put a pack, its idx and its marker into enam. No `upload/` object of the network remained in any bucket.
The `Eu2w` owners' snapshot, archive and blob prefixes (the first row's list) held nothing in enam either.

Reported, not gate lines:
- c2's fork's own chain (`repo:17694720`, owner `Tri`) keeps its chain-keyed objects on its owner's sites, as
  `net-root` says: an `archive/` object in enam and weur, two `snapshot/` objects in weur and apac.
- G36: the derived caches of the three `f281eu` networks held 0, 10 and 9 objects in enam, weur and apac.
- The `Tri` parent `f281tri/r` (17563648) has packs in all three buckets, as a `Tri` network should.

## F321: every group create finished

`tests/m7/f280/creates.py --since 01:36:05` over the seven repository groups the row made (17563648, 17629184,
17629185, 17629186, 17694720, 17694721): each logged its leader's `placement of repo:...` within the row (01:37:48 to
01:42:46), and none logged `no config`. Across the three sites and the edge, the row's logs hold no `no config`,
`noRepoOwner`, `notJoined` or "of 3 joined" line. graft-m2b still has no precreate (F306): ten `Names` shards were
created on first use during the seed, the condition that stalled `repo:17235970` in the first row. No join was refused
in this row, so it shows the creates finishing, not F321's retry path; that path is `tests/f321bed/run.sh`.

## F324: a fork's first read lags its fork row

Both forks the row waited on answered `fork: false` on the read that found them ready (200 and at least one branch),
13 to 20 s after the 202, and `fork: true` with the right `parent` minutes later; the first row saw the same on c2. A
first read can be answered with the repository's rows before its `fork` or `detached` row is visible
[inference: `GET /repos` and the branches read are separate reads that may reach different members]. GitHub says a fork
"happens asynchronously" and may take a short time [doc, https://docs.github.com/en/enterprise-server@3.22/rest/repos/forks#create-a-fork],
but `fork` and `parent` are the first fields a client reads. Not a residency rule; filed for the lead's call.
