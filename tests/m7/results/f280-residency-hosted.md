# M7-WP14: F280's residency cases hosted on graft-m2b (2026-12-04)

The lead's GO (T-01a17bda, 2026-12-04): graft-m2b from main at or after F317's merge (`ff27ea26`), a $1 stop on the
prefix and 90 minutes, following `tests/m7/results/f280-residency-hosted-plan.md`. Harness: `tests/m7/f280/row.sh`,
`seed.mjs`, `cases.mjs`; raw rows in `tests/m7/raw/f280-r1/` (`cases.jsonl` holds every check of every run).

**Verdict: the residency rules hold; the bucket line fails.** Cases 1 to 4 and controls c1 and c3 pass. c2's
check failed only on its first read: the fork read `fork: false` 12 s after its Genesis and `fork: true` 13 s later.
The bucket line failed on the last run. A `Tri` user's fork that joined the `Eu2w` network wrote a pack under that
network's prefix into enam's bucket, the Witness site's (F319). Separately, three fork creates stalled with no group
config until the harness used a new owner (F320). This is a group-create bug, not a residency one.

## Days and spend

| Step | When (UTC) | Result |
| --- | --- | --- |
| state | 19:22 | edge `ce30b589` (WP12's teardown), sites `217dc7a2`, `debf3e79`, `a86e1aee`, 0 shard containers, m2b $4.59 today |
| site | 19:23 | site day from `ff27ea26`, `test-faults`, `GRAFTYARD_AUDIT=1` and `SHARD_INSTANCE=standard-4` carried, image `gcon2`: a `851f4470`, b `594d4bfc`, c `8624dee6`; recorded for `readers.py` |
| edge | 19:35 | `96d91d1a` from `ff27ea26`: `readers.py` ok for all nine formats on all three sites; plain-text diff is `FORMATS_ENABLED` plus `32.10,18.4,18.16,16.4,33.1,32.34,32.52,18.22,32.58` only. `SLO_STREAM` left out: WP12's teardown deleted its stream and wrangler refuses the binding (10166); a first deploy attempt failed on it, $0 |
| seed | 19:35 | `f280tri` 7928001, `f280tri2` 7928002 (`Tri`); `f280eu` 7928011, `f280eu2` 7928012 (`Eu2w` on [1, 2, 0], home 1); `f280tri/r` 17170432, `f280eu/home` 17235968 (each with 1.5 MiB), `f280eu/a` 17235969; later `f280tri3` 7928003 |
| run 1 | 19:37 | cases 1, 2, c1; case 3 stalled (F320) |
| run 2 | 20:13 | case 3 into `f280eu2`, c2, case 4, c3, bucket line |
| run 3, 4 | 20:26, 20:28 | c2 and c3 with `f280tri3`; bucket line again |
| revert | 20:32 | `wrangler rollback` to `ce30b589`; bindings identical to the start |
| sweep | 20:33 | 6 shard containers torn down, none running after; PATs revoked, `GET /user` 401 for all three |

**Spend: $0.53** (`PREFIX=graft-m2b tests/fanout/acctcost.py`, $4.59 to $5.12), 71 minutes from `state` to `sweep`.

## Cases

| # | Result | Evidence |
| --- | --- | --- |
| 1 | PASS | `POST /repos/f280tri/r/transfer` to `f280eu`: 422 "This transfer would move the repository's data out of its data residency region…"; `f280tri/r` still 17170432; `f280eu/r` 404 |
| 2 | PASS | `f280eu/home` to `f280tri`: the same 422; `f280eu/home` unchanged (17235968, owner `f280eu`); `f280tri/home` 404 |
| c1 | PASS | `f280eu/a` to `f280eu2`: 202; `f280eu2/a` is 17235969 after 7.4 s; `f280eu/a` answers 200 with the same id |
| 3 | PASS (second org) | Into `f280eu2` (run 2): 202, then `fork: true`, `parent` `f280tri/r` after 23 s (id 17301504). Not in `f280tri/r`'s forks, `forks_count` 0 before and after. Refs equal (`main` and `v1` at `94c5adfe`, `dev` at `c68e521e`). The copied pack is under `pack/17301504/` in weur (2 objects) and apac (2). A push to the parent (`7447dff3`) did not reach the fork. Into `f280eu` (run 1): 202, then the fork's group never got a config (F320) |
| 4 | PASS | REST `head: f280eu2:main` gives 422 "The head repository is a fork kept in its owner's data residency region…". GraphQL `createPullRequest` with the fork's `headRepositoryId` gives `UNPROCESSABLE` with the same message. Pull requests on `f280tri/r`: 0 before, 0 after |
| c2 | PASS on state, check failed on first read | `f280tri3` forks `f280eu/home`: 202, listed in `f280eu/home`'s forks; `fork: false` on the read right after Genesis, `fork: true` with `parent` `f280eu/home` at 20:27:37. The `f280tri2` try stalled (F320) |
| c3 | PASS | `f280tri3` forks `f280tri/r`: 202, ready in 15 s; a push to `f280tri3:c3` and a pull request: 201, #1. The `f280tri2` try stalled (F320) |

## The bucket line: FAIL (F319)

Run 2 passed: after case 3 and a push to `f280eu/home`, enam's bucket held no object under any listed prefix of
the `f280eu` networks and chains, and `f280eu/home`'s packs were in weur (4) and apac (4). F317's fix holds for the
writes it covers.

Run 4 failed. Enam's bucket held `pack/17235968/01M91BV7ZNZBQ23AWDD7MZ3FA9.pack` (32 B), its `.idx` (1,072 B) and
its `committed/` marker (174 B), all written at 20:27:39 to 41, and the same three objects were in weur's and apac's
buckets. Network 17235968 is `f280eu/home`'s, so the network is resident. The writer was the archive promotion of
`repo:17432576`, which is c2's fork `f280tri3/home`, under the fork owner's `Tri` record. Site a's log shows
`POST /promote?…&repo=17432576&net=17235968&record={"name":"Tri",…}` and
`promotion Some((1, 7)): 0 packs, 32 B in 7997 ms`.

Cause: `archive::promote` places into `to_record.content_sites()`, the content sites of the record of the chain being
archived. For a fork that joined another owner's network, that is the fork owner's record, not the network's. The
push tee (`commit_objects`, `PackStore` over `repo.record.content_sites()`) and the sweeper's fills (the network
root's record, from `owner_record`) use the same record-per-writer rule. So a `Tri` user's pushes to a fork of a
resident network would also tee to enam [inference from the code; only the promotion was observed]. SHARED says "A
fork of a resident network by anyone joins that network", so the network's bytes stay where the network's root owner
keeps them. F317 picked the right site list (`content_sites`) but the wrong record for a fork outside its network's
root owner's placement. The design does not say which record places a network's objects when a fork's owner has a
different placement: `design/DESIGN.md`, Shape, `PlacementRecord`, covers "the owner's" chains only. That is a design
change for the lead (OPEN-QUESTIONS F319).

The promotion also placed a pack with 0 objects. Placing nothing would cost nothing [inference]; this is noted under F319.

## Group creates that never finish (F320)

These stalled until a new owner was used: `repo:17235970` (`f280eu/r`, case 3's first try), `repo:17367040`
(`f280tri2/home`) and `repo:17367041` (`f280tri2/r`). Each answered 503 "repo:…#1#…: no config" or "every member
declined a read…" for as long as they were watched (17235970 for 34 minutes). Telemetry for 17235970:

- The finisher's `create` ran at 19:38:27. Its joins to `#f0` (site b) and `#f1` (site c) answered 409 at 19:38:29.3
  and 19:38:29.0, and only `#w2` (site a) joined, at 19:38:31.2.
- The repository's `Names` shard, `names:925`, was being created at that moment: its first claim and campaign were at
  19:38:27, and the log has "placement of names:925" at 19:38:32. graft-m2b predates the precreate of every `Names`
  shard (F306), so shards are made on first use there.
- The two refused joins match `check_source`'s `RepoOwner` read failing while `names:925` had no leader [inference:
  the 409 bodies are not logged].
- After that, every finisher pass logs `audit authz:7928011 10..15: repo:17235970: repo:17235970#1#w2: no config`
  every 22 s. `read_repo` sends the lookup's error out through `?`. A member with a registry row and no config is
  neither "no group" (`RepoLife::NoGroup`, which runs `create` again) nor a group, so `create` never runs a second time.
- `repo:17367041` waited behind `repo:17367040` on the same owner's finisher. Its joins were refused with "names:987:
  no group", because the step that writes its `RepoOwner` row comes after 17367040's in that owner's plan.

This is a group-create bug outside residency, and the plan's 120 s detach read caught it. A minority join should
either be undone, or be answered as no group so that `create` runs again. On an install with every `Names` shard
precreated, the trigger is any transient `check_source` refusal [inference].

## G36

The derived caches (`clone/`, `compose/`, `archive-cache/` of the three `f280eu` networks) held 0, 11 and 9 objects
in enam, weur and apac. The Witness took none, as F317 intends.

## What the next run needs

- F319 decided and fixed: which record's content sites take a network's objects when the writing chain's owner has
  another placement. Then the bucket line runs again with c2's fork pushing, not only promoting.
- F320 fixed, or a fresh install with every `Names` shard precreated, so case 3's first try is not left to chance.
- The harness reuses no branch name on a second bucket push. Run 3's bucket push was refused non-fast-forward, and
  run 4 used `bucket-<ms>`.
