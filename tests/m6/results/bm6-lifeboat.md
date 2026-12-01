# BM-6's lifeboat line on graft-m6a

BM-6 (`build/BUILD-PLAN.md`, M6-WP4) passes only if, among other things, "enrolled `gh pr list` works against the
lifeboat with the edge blocked". This file holds that line. M6-WP1 owns the drill and its other lines. The plan is
section 6 of the combined drill plan (M6-WP1's thread artifact "BM-6 journey 5 drill on graft-m6a: combined plan"). The
driver is `tests/m6/hosted/bm6-lifeboat.sh`, one step per call; line 3's member reads are M6-WP1's
`tests/m6/hosted/bm6-leaders.sh`, run in M6-WP1's orb, because graft-m6a's customer key and bench token stay there.
Raws: `tests/m6/raw/bm6-lifeboat/`.

- **Bundle:** built from `70aa964b`, R2's head, so that it runs the release the sites run. Its decoder reports R2's
  `release.json` SHA-256, `fd2dc2f99b2fdb57b283b4178270c55f8fb03a06bc56c8066c1efb2408f5410e`, in its `LifeboatDecoder`.
  The day-2 driver ran from main `a8631a1e`; the lead ruled that the bundle stays on R2 and the driver may be newer.
- **Lifeboat:** `lifeboat.bm6.test`, `LifeboatAdd` at `Release` index 1316 (11-27), after `FormatsEnable 17.5`.
- **Feed token:** `graft-m6a-bm6-lifeboat-read`, Object Read on `graft-m6a-export` only, made 11-27 with the harness's
  account token. It stays until day 3's teardown.
- **Repository:** `r66-bm6-1879/bm6`, `repo:131072`, PR #1 open from `f`.

## Verdict

| Line | Result |
| --- | --- |
| 1. Gate | **Pass, 5 of 5 rounds** (11-30 08:08, 08:35, 09:05, 09:35 and 10:05Z), the edge blocked in this orb from 08:08:32Z. Each round: enrolled `gh pr list -R r66-bm6-1879/bm6` listed PR #1 ("bm6 lifeboat pr", OPEN), `gh api repos/r66-bm6-1879/bm6/pulls/1` read it, and `X-Graftyard-Lifeboat-Lag` was shown. |
| 2. Token | **Pass** (day 1). The main edge answered the lifeboat token 401. |
| 3. Follower pulls | **Pass.** Between M6-WP1's reads at fault −5 min (06:33Z) and the gate's start (08:06Z), `/log_rows` rose 0 on leaders and 2 on followers (`ids#1#f1`, `release#2#f1`), on the new membership after the `ReplaceMember`. The in-span pushes reached the copy: bm6 went from 209 to 232 by the gate's start. |
| 4. Clone | **Pass,** day 1 and on each day-2 round. With the edge blocked, a fresh enrolled clone matched the refs read through the edge just before the block (main `6a994948`, `f` `942c6be8`), and `git fsck --strict` passed. |
| 5. Fetch | **Pass** (day 1, with the feed stopped; again on each day-2 round). A fetch in the 05:07Z clone matched the same refs. |
| 6. Rebuild | **Pass** (day 1). `kill -9` gave 503 with `Retry-After`, never a short pack, then a rebuilt clone matched. |
| 7. `AT_ONCE` 64 | **Pass,** judged from the fault (06:36:41Z) to the edge block (08:08:32Z), as the lead ruled: worst lag 56 s over 1,077 samples, against 270 s. The step: `LAG_FROM=2026-11-30T06:36:41Z LAG_TO=2026-11-30T08:08:32Z bash tests/m6/hosted/bm6-lifeboat.sh lag` (`lag-2.log`). |
| 8. R68 | **Recorded** (day 1). Peak git-dir bytes ÷ repository bytes 15.8 MB / 263.6 MB = 0.06, where the denominator holds 246 MB of the copy's SQLite state; about 1.0 against the packs alone. |
| Every acknowledged push on the lifeboat | **Pass.** All 15 acknowledged tips (n=1 `3ea740a3` to n=26 `6a994948`) are ancestors of `6a994948` in the lifeboat clone `c4`, cloned with the edge blocked. `d59606c6..6a994948` holds 16 commits: the 16th, `fa50b450`, is n=23's commit, whose push failed (F165) and whose reset did not run; n=24's acknowledged push carried it (`469afc5a^` is `fa50b450`). |

## Day 2, the span (2026-11-30)

The span slipped from 11-28 with the operator's pause. The pause cleared `/tmp`, so the builds were rebuilt from
`70aa964b`. `~/.graft-m6a-lb`, the line's state, survived. The bundle came up at 05:05:47Z and caught up three days of
feed in about 30 s: 3,159 chains, nothing owed, no halts, bm6 at main `d59606c6`.

- **Chain count.** graft-m6a has 3,160 chains; the copy held 3,159. The one missing is `repo:0`, which never formed: it
  holds three placement tries at commit 0 with no config (`tests/m6/results/m6-wp1.md`, "The unmoved chains after
  restore2"). No committed entry means no event and no export object, and the puller learns chains only from the feed
  (`lifeboat/src/puller.rs`).
- **Timeline.** Fault on A at 06:36:41Z; pushes to bm6 from 06:34 to 06:46Z (15 acknowledged); `SiteLost` and the
  `ReplaceMember{0→3}`, whose `IntentDone` committed at 08:04:19Z (`Release` index 159). The gate window ran from there
  to 10:04Z. The edge was blocked at 08:08:32Z and unblocked at 10:06:03Z. The bundle stopped at 10:10:01Z.
- **The edge's 503 at 08:07:59Z** (`refs-2.log`): the first `ls-remote` before the block answered "repo:131072: every
  member asked shed the read: overloaded", and the retry 19 s later served it. It is a real overload, shed by design
  under F165's rule (A's faulted members were still in the spread until it learned the new config), not a miss.

### Observation: the lag while the edge was blocked

With the edge blocked and no new export object, the copy cannot prove itself current: under `lifeboat-turns` a stale
copy is current only once a whole cycle of edge pulls answered, and every probe failed at the block. The lag it
publishes therefore climbs and its 5-minute alarm fires. That is the honest answer, and it is not a line 7 fail.

| Read | `current_at` | Lag header | Alarm |
| --- | --- | --- | --- |
| 08:35Z | 08:17:59Z | 1,060 s | on |
| 09:05Z | 08:17:59Z | 2,839 s | on |
| 09:35Z | 08:17:59Z | 4,663 s | on |
| 10:05Z | 08:17:59Z | 6,482 s | on |

- **The freeze.** `current_at` froze at 08:17:59Z, just after the last export object (08:17:01Z, `repo:131072` to
  236). No export object was written from 08:17:01Z to 10:07:59Z.
- **Nothing was missed.** The feed's `export-state`, written at 08:17:01Z, held cursors equal to the copy's held index on
  all 3,082 chains the copy holds (release 1338, ids 29, names:618 1001, repo:131072 236). M6-WP1 read every voter's
  `/status` at 08:55:32 to 08:55:46Z (M6-WP1's `commits-feedcheck.jsonl`, raws of the span): each
  matched its cursor, and every voter was an idle follower with no leader. Site A's feed rounds kept running (63
  invocations a quarter-hour, all successes) and planned nothing.
- **Recovery** (`recovery.log`). Unblocked at 10:06:03Z; the lag went from 6,626 s to 7 s at 10:08:34Z, **2 min 31 s**
  later, and the alarm cleared with it. This measures **feed recovery, not a full edge cycle**: what made the copy
  current was a new export object at 10:07:59Z (install activity), not a stale cycle of edge pulls that completed.
  Before the block, stale edge cycles ran with the lag at 11 to 38 s (`passes.jsonl.xz`).

### Note: the register chains are not copied

The copy holds none of the drills' register chains: `repo:8001` to `8214` (BM-6's 36), and the m6aL rows' 6xxx and 7xxx
ranges, 113 in all. The feed carried them (cursors 15 to 32). They are bench-made test groups (`/create`) with no
`RepoOwner` row, so the edge's export `record()` answers 404 and the puller marks them gone (`export-retired`). BM-6
judges its register puts on the install after `home`, not on the lifeboat. A product repository cannot reach the feed
before its `RepoOwner` row commits: its members refuse to join until the row exists (`check_source`, `noRepoOwner`).
Two narrower routes where not knowing reads as gone are F169 (`decisions/OPEN-QUESTIONS.md`).

### Driver fix

The pause left NUL padding in `status.jsonl`, and the `lag` step crashed on it. It now skips lines that do not parse,
and takes `LAG_TO` so that line 7's window ends at the edge block.

## Day 1 (2026-11-27)

Accepted by the lead. The first copy took about 5 min for 3,159 chains. Lines 2, 4, 5, 6 and 8 ran as recorded in the
verdict. Line 5's push was `d59606c6`, a stored pack, taken by edge pulls with the feed stopped. Spend $0.16. Day 1's
raw logs were in the orb's `/tmp` and were lost in the pause; its numbers here are from the thread's records.

## Cost

graft-m6a's account cost from 05:05Z to 10:10Z on 11-30 was $3.11 (`spend.log`), containers $1.75. That is the whole
install, BM-6's span included; the lifeboat's share (its edge probes and export reads) is not separable on the account
reads.

## Day 3, teardown (2026-12-01)

BM-6's `home` passed at 08:58Z (M6-WP1). Then, with no graft-m6a version deployed (the version lists byte-identical to
`before`, M6-WP1's read):

- **Feed token deleted** at 09:02:39Z (`teardown.log`): `graft-m6a-bm6-lifeboat-read`, active before the step, answered
  `token_deleted: true`, and a read of it afterwards answered 1003 (not found). No bm6lb `/etc/hosts` line is left and
  no service of this line runs.
- **`LifeboatRemove`** at 09:03:04Z, run by M6-WP1 with the customer key: 201, `Release` index 164, signer the customer
  (`b6b987`). M6-WP1's replay of the `Release` view against the install's anchor reads `lifeboats` =
  `{"lifeboat.bm6.test": "9a07d2"}` through index 163 and `{}` at head 164.

Nothing is left of the line on graft-m6a.
