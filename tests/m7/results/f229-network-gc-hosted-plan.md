# M7-WP12: F229's network GC hosted (plan, 2026-12-05)

F229 is merged (main `b9392f70`; `decisions/DECISIONS.md`, "`network-gc`"). Its guards are native, Go and plant tests
only: no network `Collect`, `Seen`, confirming run or rescue has run on a real install. This plan runs them once on
`graft-m2b`, sharing a site day with another row. Nothing here has run. It waits on the lead's GO, the slot and the
stop.

## What the row proves

The pass line is all of these, each read back from state, not from a reply alone:

| # | Line | Pass |
| --- | --- | --- |
| 1 | The network run | The root `m2b/f229` commits a `GcEvent::Network` naming fork `f229f/f229` in `members`, with a non-empty `expire` (the `gc_network` and `gc_net_expired` rows, read through `/_bed/identity` `ranges`) |
| 2 | The three-step race, hosted | Fork branch `x` held blob X (in a stored fork pack `F`); `x` is deleted; the root's expiring run reads the fork after the delete; push P (a commit on X, thin against it) validates on a shard that still holds X and commits on the fork after the run. P commits (it validated against a disk that held X, and its `walked` is at or past the run, or it is refused 503 and retried after the rehydrate: either is a pass; a commit with X missing from every disk is the fail) |
| 3 | No object lost | After the row, a fresh clone of `f229f/f229` pinned to each of shards 0, 1 and 2, and unpinned, has P's tip and X (`git cat-file -e`), and `git fsck --connectivity-only` passes on each |
| 4 | The confirming run | The fork gets a `Seen` at or past the expiring run (its `gc_root_seen` row), then the root commits a second network run with `confirms` naming the first (`gc_confirmed`), and that run's live pack holds X (its `.idx` names X's id) |
| 5 | The sweeper waits | Pack `F` (and the root's packs the expiring run consumed) is in every content bucket at every sweep between the expiring run's `consumed_keep_ms` and the confirming run, and leaves only after the confirming run plus the window (`sweeplog.py`, bucket listings each watch tick) |
| 6 | The rescue, if it fires | Any shard catch-up that logs a rescue (`ShardIo::rescue`, `rescue` in the catch-up line) ends with P ingested and no `rescue missed`; the pager's webhook bin receives no `PAGE shard network` line |
| 7 | The fork guard | A fork push with `walked` forced below the expiring run (the bed's `x-graft-walked` override, below) is refused `GcBehind` 503; the same push with no override commits |

Fail lines: a `PAGE ... rescue missed`; X or P missing from any pinned shard or the unpinned clone after the row; `F`
deleted before the confirming run committed; a network run on the fork chain (`NotRoot` is the guard); a committed
fork push walked below the expiring run.

Line 2 is the hard one to stage, because the race needs P's validate before the run and its commit after. The bed
holds P's commit with the member's existing `hold_deps_ms` (test-faults, `workers/site/src/member.rs`): the push's
`decide` waits for its `Repo(root)` dep read while the root's run commits. If the hold cannot be aimed at one push
through git, the fallback is `/_bed/rows/queue`'s path with a pack (one new bed phase, `$0` to build): it sends P to
the fork leader's `/commit_many` with `hold_deps_ms`. Either way the row records which interleaving it got, from the
fork's `deps_log` and the root's entry indexes.

## How the windows shrink (test-faults only)

No product constant changes. The test-faults site build already has the window hook: `{"gcWindows": ..}` on
`/bench_seed`, recorded as `GcEvent::Windows` (`REPO_FORMAT_GC_GUARD`), each window above 0 and at most its constant
(`gc::Windows::check`). The row sets, on **both** chains (root and fork; the fork's `ref_log_keep_ms` gates `TooYoung`):

| Window | Product | Row |
| --- | --- | --- |
| `ref_log_keep_ms` (`RESTORE_WINDOW`, 35 days) | 35 d | 10 min |
| `cruft_keep_ms` (14 days) | 14 d | 10 min |
| `consumed_keep_ms` (`CONSUMED_KEEP`, 7 days) | 7 d | 10 min |
| `every_ms` (daily) | 1 d | 2 min |

This is the same hook and the same values BF-84 and both GC-on rows used (`tests/m7/results/gcon.md`). The windows
read from the chain's own fold, so the root's govern the run's expiry and keep, and the fork's govern only
`TooYoung`. `GRAFTYARD_GC_CHAINS=<root id>,<fork id>` limits GC to the row's two chains, as before.

Timeline from the site day, about 70 minutes of GC and 30 of setup and teardown:
- t0: `Start` on both chains (the first GC step after `GRAFTYARD_GC=1`); windows set.
- t0 + 2 min: run 1 writes cruft holding nothing yet.
- Branch `x` with X pushed (a stored pack: 1,000 random 2 KiB blobs, as BF-84's `doomed`, so `F` is over
  `INLINE_MAX`), then `x` deleted.
- Next run: X is in the new cruft generation.
- t0 + 12 min (cruft 10 min old, both `ref_log` windows passed): the expiring network run. P is staged around it.
- `Seen` and the confirming run follow within one or two `every_ms` (2 to 4 min).
- t0 + 25 to 40 min: the sweeper deletes the expiring run's packs (window passed and confirmed). The watch keeps
  listing buckets every 2 minutes from t0 to the end.

## Install and days

**Install: graft-m2b**, sharing the lead's next site day there. The row needs:
- **A site day** from main at or after `b9392f70` plus this branch's `NotRoot` guard, test-faults build, adding
  `GRAFTYARD_GC=1`, `GRAFTYARD_GC_EXPIRE=1`, `GRAFTYARD_GC_EXPIRE_NETWORK=1` and `GRAFTYARD_GC_CHAINS`. Because the site
  day itself ships the root-cursor shard to every site, the switch's precondition holds once that day reaches 100%
  on all three sites; the row checks each site script's live deployment (`days.sh check`) before its first push.
  Setting the switch in the same day is safe here only because the row's two chains are new: no fork push on them
  predates the day. On a product install the switch waits for a later day (`design/DESIGN.md`, Site day).
- **No edge day.** 32.60 is written only by site members (the root's GC step and the fork's `Seen`), never sent by
  the edge, so `FORMATS_ENABLED` does not change. The edge already sends `walked` (32.53 is enabled on m2b).
- **The image** must carry the container's `/spool&rescue=1`, `/ingest&rescue=1` and `/rescue-drop`: a new image from
  main's `containers/git`, prepared before the site day (`IMAGE_TAG=f229`), as gcon2 did.
- **A teardown site day** dropping the GC variables, as both GC-on rows ended.

Pager: `gcon.sh setup`'s webhook bin and the ops pager, for line 6. No SLO pipeline is needed; if the shared row
needs one it brings its own.

Harness, all $0 to build before the GO: `tests/m7/wp12/f229.mjs` (phases `setup` for the org, root, fork and
tokens, `windows` on both chains, `seed`, `doomed` for `x`, `race` for P, `guard`, `verify` for clones and fsck,
`state` reading `gc_*` rows through the bed), reusing `bf84.mjs`'s helpers, plus `watch.sh` and `sweeplog.py`
unchanged. Line 7 needs a bed override for `walked`: the edge's test-faults build gains
`x-graft-test-walked: N` with the bed token, replacing the shard's answer on that push only (as
`x-graft-merge-hold-ms` does). That is an edge change, so if the shared day has no edge day, line 7 runs natively
only (`network_gc.rs` covers it) and the row records it as not hosted.

## Cost

From the two GC-on rows on the same install with the same windows and a similar run length:

| Item | gcon (111 min) | gcon2 (81 min) | This row (about 100 min) |
| --- | --- | --- | --- |
| Containers | $0.18 | $0.11 | about $0.15 |
| Everything else (DO requests, R2, Workers) | $0.13 | $0.06 | about $0.10 |
| **Total** | **$0.31** | **$0.17** | **about $0.25** |

Two shards hold the network (root and fork share it), so container time is about gcon2's. A shared site day costs
nothing extra for the day itself. **Stop: $1**, read from `tests/fanout/m2bcost.py` each watch tick; at the stop the
row tears down at once. Every row stops at $10; this one is far under.

## Risks

- The interleaving in line 2 may come out in the order where P commits before the run: then the run reads P and
  keeps X, which is correct but proves less. The row retries the race up to three times on new branches and
  reports each order it got.
- A shared site day means the other row's variables ride along; `GRAFTYARD_GC_CHAINS` keeps GC off every other chain.
- `answers_cut`'s window with 10-minute windows (gcon's finding 1) can miss a late sweep; it does not touch any
  line here, which reads packs, not caches.

## What the lead decides

1. GO and the $1 stop.
2. Which site day it shares, and whether that day has an edge day (line 7 hosted or native only).
3. Whether `NotRoot` (below) merges first; the row needs it.

`NotRoot` (branch `m7-f229-root`, $0): writing this plan found that a fork chain's leader with
`GRAFTYARD_GC_EXPIRE_NETWORK` set would run the network step too, since the fork is a member of a network that lists
forks, and could commit a network `Collect` on the fork. `decide` now refuses a network run on any chain but its
network's root (`GcErr::NotRoot`), and the site host's `network_step` returns `None` off the root.
`crates/git/tests/network_gc.rs` gains the refusal; plant362 mutant 49 catches its removal.
