# M6-WP1, region loss and re-protection

This file records M6-WP1's work (`build/BUILD-PLAN.md`, M6-WP1; BF-50). Status: **the pure half is merged** (main 3bf43a16), and **the hosted glue is built** on branch `m6-wp1-glue`. BF-50 on graft-m6a is not started. The operator approved graft-m6a for after the pure half and the glue merge (3 sites plus a wnam spare from genesis, test-faults builds, $20 a UTC day and $40 in total). The total rose to $70 on 2026-11-25 (`FRAME.md`, "Operator decision, 2026-11-25, graft-m6a's total spend rises to $70"); the $20 a UTC day and each row's stops are unchanged.

## The pure half (2026-11-24)

| Part | Where | Tests |
| --- | --- | --- |
| `graft-ops` signs `ReplaceMember` (executor key) on `SiteLost`, or `ZERO_ACKS` of drain with both other sites silent | `crates/release/src/ops.rs`, `auto_replace`; `gate::loss` | `tests/group/replace.rs` |
| A `SiteLost` site nobody drained is drained first | `ops::auto_drain` | `a_site_lost_that_was_never_drained_is_drained_first` |
| The spare on the lost site's continent, with a page when none exists or it cannot read every enabled format | `SiteTable::spare_for`; `auto_replace` | `a_lost_site_with_no_spare_on_its_continent_pages`, `a_site_lost_replaces_at_once_but_never_onto_a_spare_that_cannot_read_every_enabled_format` |
| One `Move` step per intent: start the coordinator, wait, then done, or a page on failure | `ops::Step::Move`, `Exec::{move_run, start_move}`; `workers/ops/src/exec.rs` (`WORKFLOWS` binding) | `a_failed_*`, the `ZERO_ACKS` test |
| Undrain only on recovered (`RECOVER_AFTER`); `RestorePlacement` refused while drained, then moving back and clearing the loss | `ops::auto_drain`; `group.rs`, `replaced` | `a_replaced_site_undrains_only_once_recovered_*` |
| One group's replace steps | `crates/identity/src/group_move.rs`, `replace_step`, `holds` | `crates/identity/tests/group_move.rs`, on real members |
| The groups to move | `crates/types/src/registry.rs`, `replace_candidates` | `every_chain_on_a_surviving_site_is_a_candidate_once_at_its_highest_generation` |
| The spare's bucket fill | `crates/git/src/sweep.rs`, `refill` | `a_refill_copies_single_copy_packs_first_from_surviving_buckets_only` |

**On real members** (`crates/identity/tests/group_move.rs`):
- **Tri.** The leader's site 0 is blackholed, site 1 is elected, and the steps are `Swap { add: 3, drop: 0 }`, `Leave`, `Home`, `Transfer`. The spare leads at generation 2, and every acknowledged write is on 1, 2 and 3.
- **`*2w`, follower Full member lost.** The steps are `Degrade`, then `Restore`. The spare is Full in slot 1, and every write is kept on both Full members.
- **`*2w`, witness lost.** The steps are `Swap` and `Leave`, with no `Degraded`.
- **`*2w`, leader's Full site lost.** The successor cannot commit its `Noop`, so `reconfigure` answers `Busy`. That is OPEN-QUESTIONS R48, which the operator kept out of the hosted row.

**Plants.** All 11 mutants are caught:
- `tests/m0carried/plant115.py`, 3 mutants: a restore while drained, an undrain on calm, and a `ZERO_ACKS` replace without silence.
- `plant116.py`, 2 mutants: a spare that can't read a format.
- `plant117.py`, 3 mutants: the refill order and its sources.
- `plant118.py`, 3 mutants: a group left out.

Main's `gate-pool` took 114 before this branch, so these are 115 to 118.

**Deferred by ruling.** The `from_record` swap for creates during a loss (R49), and `*2w` hosted (R48).

## The hosted glue (2026-11-24)

| Part | Where | Tests |
| --- | --- | --- |
| The coordinator, group and expiry Workflows, and the `/move/<intent>` handler `graft-ops` calls | `workers/workflows/move.mjs`, `entry.mjs`, `deploy.mjs`; `workers/ops/deploy.mjs` (`"workflows"`, the `WORKFLOWS` service binding) | `workers/workflows/tests/move.test.mjs`, 9 tests |
| Every row of a registry shard, and one budgeted refill pass | `workers/site/src/registry.rs` (`/all_rows`, `/refill`); `replace.rs`; `graftyard_git::refill_run` | `refill_runs_copy_single_copy_packs_first_and_resume_from_their_cursor` |
| One group's replace or restore, asked of its leader | `workers/site/src/member.rs`, `move_step` (`{"replace": {lost, spare}, started, dead}`), the `Degrade` and `Restore` arms; `group_move::replace_plan` | `a_replace_leaves_a_group_that_never_held_the_lost_site_alone`, `a_restore_moves_a_2w_full_member_back_by_joint_without_degrading` |
| The drained-site probe | `registry.rs` (`?probe=` on the `site_health` read, and the object's alarm); `replace::probe` | `a_probe_never_calls_its_own_site` |
| 24 h per-minute `SiteHealth` rollups, and `gate::loss` on the host | `workers/site/src/gatecount.rs` (`site_health_min`); `workers/ops/src/exec.rs`, `Live::health` | `a_day_long_health_read_sums_the_minute_rollups` |
| `deleteAll()` after 35 days | `move.mjs`, `expire`; `member.rs`, `/expire` | `an expiry asks the removed member after 35 days, naming its replacement, until it wipes`; `a_removed_member_is_wiped_only_35_days_after_its_move` |

**How a replace runs.**
- `graft-ops` posts the `MoveSpec` to `/move/<intent>`, which creates the coordinator under the intent's ULID. A second post finds it there and answers 200.
- **The coordinator.**
  - For a lost site it first refills the spare's bucket, single-copy packs only. It calls `/refill` on a surviving site's registry object `refill`, one `CronBudget::SITE_CRON` pass a step, and resumes at the network the last pass stopped on.
  - It reads `/all_rows` from each of the 64 shards on each surviving voter site, one step per shard, and keeps each chain at its highest generation.
  - It starts one group instance per chain with `createBatch`, 100 at a time, under ids derived from the intent and the chain. A replayed start step gets 10405 for each id and starts nothing twice.
  - It then runs the full refill and polls the groups, at most 200 a step, from the first one not yet seen complete. One errored group errors the coordinator, which `graft-ops` pages on.
- **A group instance** asks its row's member `/move` with `{"replace": {lost, spare}, started, dead}`.
  - The leader plans by `replace_plan`. A group whose committed config holds no voter on the lost site is `Done` before any step, so the many chains that never touched it end on their first ask.
  - A `notLeader` names the leader to ask next. For a lost site, a follower naming no leader, or one on the lost site, is asked `/campaign` (`campaign`, below), then asked again. A member that answers nothing, or knows no leader, passes the ask to the next voter its last config names, never one on the lost site.
  - `Done` after a step starts the expiry instance for the removed member, naming the member that replaced it.
- **The leader's new arms.** `Degrade { lost }` commits `Degraded` once the voters it needs are caught up (`voters_ready`). `Restore { add }` joins a member on the spare in the lost member's slot and kind at the next generation, then commits `Normal` with it, the home moving to the spare if it was on the lost site. Neither reads the stored log.
- **The expiry instance** sleeps 35 days, then asks the removed member `/expire` once a day, up to 30 times, until it wipes. The member wipes only if it is removed: by its own committed config, by F113's `superseded`, or by the replacing member's committed config, which names that member and not this one. A member on a lost site never commits the config that drops it, so the last case is the one a replace meets. An unjoined member answers 409, which ends the instance.

**The drained-site probe.**
- A replaced site holds no members, so nothing calls it and `SiteHealth` never reaches `MIN_CALLS`. `gate::loss` could never read it recovered, so it would stay drained and `RestorePlacement` refused for good.
- Each `graft-ops` run already reads every voter site's `site_health` object. The `DRAIN_WINDOW` read now names the lost and replaced sites (`?probe=`), not every drained one: an automatically drained site still holds followers that are called, and healthy pings to an unjoined member would dilute their misses (and cut across R53's undrain).
- The object stores them with an end 15 minutes out, and its alarm pings the unjoined member `probe#0` on each every 2 s within `CALL_DEADLINE`, adding each answer as one member call. A stopped `graft-ops` stops the probe within 15 minutes.
- Under test-faults an unjoined member's `/ping` answers 503 while BM-1's site fault is on, so a faulted site probes silent as a lost one does.
- The cost is 43,200 pings a day per prober while a site is lost or replaced, on the prober's own registry object.

**The rollups.** `site_health` keeps its 10 s buckets for `UNDRAIN_AFTER` and adds a per-minute table kept for `ZERO_ACKS` plus an hour. A read over more than `UNDRAIN_AFTER` sums the minutes. `Live::health` reads four windows per observer (`DRAIN_WINDOW`, `UNDRAIN_AFTER`, `ZERO_ACKS`, and the recovery window) and calls `gate::loss`, so a silent `ZERO_ACKS` now replaces without a `SiteLost`, and a lost site undrains on its own once recovered.

**C3, the site-day question** (OPEN-QUESTIONS C3).
- The Workflows script is a new script. Its own config binds every site's `Member` and `Registry` classes by `script_name`, as `graft-ops` does, and Cloudflare documents a Worker binding a Durable Object class or a Workflow of another script [doc: https://developers.cloudflare.com/workflows/build/workers-api/, "Cross-script calls"]. Deploying it gives no site script a new version, provided the install's `sites.json` lists the spare from genesis, as `workers/site/deploy.mjs` already binds every listed site.
- The glue also changes the site script: `registry.rs` (routes and the probe alarm), `member.rs` (`/move`'s replace, `/expire`, the faulted probe), and `gatecount.rs`. **So it ships on a site day**, graft-m6a's install day, and an install that already exists takes it on its next one.
- `graft-ops` gains a service binding and a variable, a new version of `graft-ops` only.

**Deviation for BF-50.** `graft-ops`' recovery window is `OPS_RECOVER_MS` on a test-faults build (`"recover_ms"` in the executor file), lowered from `RECOVER_AFTER`'s 24 h for the row's recovery half, as the operator allowed. BF-50's lines don't measure the window's length. The drain's 24 h of zero acks runs at full length.

**`campaign` (2026-11-24, before BF-50).** Every system chain's home is site A, so after A is lost its followers on B and C still name A's leader once their promise lapses, and nothing else calls an idle chain to make it campaign (`Host::keep_led` acts only for leader-only work). The group instance now asks the live voter it reached to `/campaign` when its `notLeader` names no leader or the lost site, as `graftyard_lookup`'s create does for a home member. Found reading the glue against m6a's genesis, before any row; one test and one plant added.

**Plants.** `plant117.py`'s and `plant118.py`'s anchors are re-pointed for the `refill` and `replace_step` refactors, and still catch 3 of 3 each. `tests/m0carried/plant130.py`, 9 mutants, all caught:
- a group that never held the lost site moved anyway;
- a restore planned as a dead site's replace;
- a day-long health read summed from the 10 s buckets;
- `deleteAll()` a moment before 35 days;
- a site probing itself;
- the single-copy refill pass copying every pack;
- the coordinator keeping a chain's lowest generation;
- a group asking a member on the lost site;
- a group following a leader named on the lost site instead of asking for a campaign.

## Bootstrap refusals on cold isolates (2026-11-24, before BF-50)

Found building graft-m6a, on its `Tokens` precreate from main 05ea366d. **Origin: M5-WP2's 7e01f24f** ("cached Release view per isolate"), which made `graftyard_lookup::system_record` answer a cold isolate from the chain's `MemberRegistry` row before it reads the genesis.

- **Symptom.** 74 of 384 eight-shard ranges answered 200 across three passes; the rest answered 503, and retries did not converge. Each failed shard was `1 of 3 joined`, with sites 1 and 2 refusing `notTheSourcesRecord`, or `created, but no member leads`. About 2,000 `Tokens` chains were left with a registry row on some site and no working group [measured, `tests/m6/raw/m6a/precreate/`].
- **Cause.** `member.rs`'s `check_source` read a `Source::Genesis` join's record through `system_record`. On a cold isolate, once the chain's site-0 member had written its row, that returned `RegistryRow::record`, whose `at` is 0, and the check compares records for equality, so the genesis record the joiner sent was refused. Shown by hand on m6a: the same `/join` for `tokens:44` sent with `at: 0` joined on site 1, and site 0, which holds the genesis, refused it and named the real `at` [measured].
- **Why m3f and m4a never saw it.** Both were built from 20147db, before 7e01f24f.
- **Fix.** `check_source` takes the record from the genesis alone (`graftyard_lookup::source_record`: the view, else the held genesis, else a genesis read); `system_record` keeps its registry shortcut for reaching existing groups (`decisions/DECISIONS.md`, "`source-record`"). `tests/sourcebed/run.sh` reproduces the refusal on 05ea366d in local workerd and accepts with the fix; `tests/m0carried/plant131.py` plants it. `create`'s own joins on a cold isolate still send the row's record, which only matters for a half-made system group created from a cold isolate (OPEN-QUESTIONS R54).

## Idle leaders of half-made chains (2026-11-24, before BF-50)

Found on graft-m6a with no load running, after the precreate on 05ea366d (above) left half-made `Tokens` chains.

- **Symptom.** The day read $9.42 on `graft-m6a-site-a` by 12:41Z. Site a's `Member` namespace cost $1.81 in the 10Z hour, $4.10 in 11Z and $2.75 in 12Z, nearly all active time. About 586 of its objects were active in every minute from 12:36Z to 12:48Z, and over 12:13Z to 12:42Z 595 of 596 such objects took no inbound request [measured, `durableObjectsPeriodicGroups` per minute and `durableObjectsInvocationsAdaptiveGroups` by object]. Of the 909 half-made chains with a member on site a, that member led in 578 cases, at commit 2 with config index 1. A sample leader, `tokens:2318`, counted `append failed 6764` toward site b, and site a's alarm events ran about 8,300 s of wall time each [measured, `/status` and `/stats`; telemetry]. Registry, `graft-ops` and the git shard were cents.
- **Cause.** A leader's own failed or ended call counted as activity. `Host::call_failed` and `Ended`'s drop stepped the core through `input`, whose `step` runs `kick`, pushing `active_until` 3 s out. `tick_leader` sends a `behind` peer its next AppendEntries every `CALL_DEADLINE`, and a member that is not joined answers each one 409, so the 100 ms ticker never stopped (`decisions/OPEN-QUESTIONS.md`, R55; `decisions/DECISIONS.md`, "`quiet-failures`").
- **First stop.** 578 `POST /abort`s at 12:49:33Z: site a fell to 140 active objects in the 12:49 minute, then 4, 4, 4, 4 and 1 a minute to 12:54. The aborts logged 1,925,568 events in three minutes, 33,751 from one object (OPEN-QUESTIONS R56).
- **It came back.** The site day from 7e673712 at about 13:12Z and the precreate rerun (13:20Z to 13:55Z: 383 of 384 ranges at 200, then range 1488 at 200 on one retry) woke the same leaders, and the deployed build lacks the fix: 598 active objects at 13:55Z.
- **Second stop, by repair.** The registry then held 2,457 `Tokens` chains with rows on all three sites and 615 with rows on two (461 on sites 0 and 1, 154 on 0 and 2). All 615 held a committed Tri config of [0, 1, 2] and an unjoined third member. Each third member was joined with the genesis's `Tokens` record (the `notTheSourcesRecord` a member names): all 615 now read `joined: true`, 566 at commit 4 and 1 at commit 6. Site a fell from 598 active objects at 13:55Z to 256 at 14:05Z, 88 at 14:08Z and 1 at 14:11Z, with no abort.
- **Excluded from BF-50's before-snapshot: 18 chains with no leader**, each with every member joined: `tokens:133`, 169, 281, 417, 476, 518, 600, 628, 741, 745, 819, 919, 1331, 1435, 1598, 2125, 2310 and 2378. Their reason: no member leads, so no working group, and line 2 cannot count them as moved.
- **Spend meters.** The day's stop is read on `PREFIX=graft-m6a tests/fanout/acctcost.py` ($14.67 at 14:14Z), not `tests/fanout/m2bcost.py` ($12.74 at 14:10Z): acctcost also prices Durable Object rows read, at a rate near the bill's own for duration, which m2bcost does not. Neither counts Workers Logs.
- **Fix.** `quiet-failures`: a failed or ended call no longer counts as activity. `tests/quietbed/run.sh` fails on 7e673712 and passes with the fix. It ships on m6a's next site day, before m6aL.

## BF-50: PASS in BM-6's span (2026-11-30 to 12-01)

The plan was to run on graft-m6a, from merged main, after the glue, with the Workflows script deployed beside the sites (`workers/workflows/deploy.mjs`) and named in the executor file. Site A would be lost with every account API token revoked and drained 24 h with zero acks; the executor would sign `ReplaceMember`, and after recovery `RestorePlacement` would run. The recovery window is lowered under test-faults only (the deviation above). The rows below (m6aL, m6aL2) ran parts of it.

BF-50 passed in BM-6's span; the verdict is in "BM-6 journey 5 span on graft-m6a" below.
- The executor-signed `ReplaceMember{0 → 3}`, with no account API token, read B's and C's registries (64 of 64 shards each) and moved 3,169 of 3,169 held groups (line 2, 0 short). The only exceptions were the known excluded `repo:0` and tokens:953.
- `RestorePlacement` committed only after graft-ops undrained A. restore1 was refused 422 by `restore-gate`'s lost-and-not-replaced arm. The drained arm was not probed hosted; native tests and plant115 cover it.
- Site loss here was a customer-signed `SiteLost`, not `ZERO_ACKS`, by the drill's ruling.

## m6aL: loss by SiteLost (2026-11-25), FAIL on line 2

The token handling follows FRAME.md, "Operator decision, 2026-11-24, BF-50's 'every API token revoked' reads the install's own tokens". Sites were deployed from 1d180e5b, and the Workflows script from 05ea366d's glue (version f5e20fc4). The row's full verdict lines, raws and harness go in with the m6aL results; this section records the findings that changed the glue.

- **What happened.** The row created its chains at 00:24Z and loaded them. `before` then judged 3,099 chains (19 excluded). At 00:47:49Z the row put BM-1's site fault on site 0, and at 00:48:06Z a customer-signed `SiteLost{0}` was answered 201 at index 10. `RestorePlacement{0}` while the intent was current was refused 422 `IntentCurrent`, as it should be. The executor started `ReplaceMember{lost 0, spare 3}`, and the coordinator started 3,118 group instances. By 00:53Z 3,093 were complete with 0 errored.
- **The fail.** 17 judged `Tokens` chains could not move on the deployed glue. For 14 of them, the row's member on site 1 held only the bootstrap entry, while site 2's voter held 4 entries and had voted for site 0. `group()` asked only the row's member to campaign, about 50 times, each answered `started`, and site 2 refused it the vote. For 2 chains (`tokens:726`, `tokens:2977`), the highest-generation row was a placement-try member outside the gen-1 config. `tokens:953`'s site 1 member answered 409 (never joined). Line 2 counts a single chain short as a fail.
- **Fix 1, `campaign-rotate`** (f085d4ba, main 93852794). A group asks the next live voter to campaign when the one it asked still names no leader. It passes over a row member that is not a voter, and starts with every row of its chain. Deployed at 01:19Z as Workflows version f7bc3b1e; every other script's version list was unchanged. 16 of the 17 restarted instances completed within 50 s, in 7 or 8 asks each, a "started" on the row's voter followed by one on the next voter. `tokens:976` read config index 7 with voters on sites 3, 1 and 2. The excluded `tokens:133`, `2125` and `2378` had the same shape and completed too; they stay excluded. This is recovery evidence for the fix, not a pass for m6aL.
- **`tokens:953` is a precreate miss.** The precreate's repair pass chose chains by row count, the 615 with rows on only two sites. `tokens:953` had rows on all three, but its site 1 member had never joined, so the pass never looked at it. `before` now checks that every row member of every included chain answers `/status` as joined, and excludes a chain that fails with its reason.
- **Fix 2, `move-unmoved`** (OPEN-QUESTIONS R62). 6 groups could never finish: `tokens:953`, `repo:0` (no group ever formed), and the first-create leftovers `repo:6201` to `repo:6204`. One errored group errors the coordinator and leaves the `ReplaceMember` current for good, which blocks the restore. Such a group now ends unmoved and pages, and the coordinator finishes with the list (`decisions/DECISIONS.md`, "`move-unmoved`").
- **Campaign steps.** The coordinator's `/campaign` steps are counted per row in the m6aL results from `groups.jsonl` (asked and elected). On the deployed glue, about 50 steps per stuck chain were asked and none elected. After `campaign-rotate`, each of the 16 (and 3) took 1 or 2 asked steps, and one elected.

### m6aL's verdict lines (2026-11-25, judged 03:24:48Z)

The `ReplaceMember` reached `IntentDone` at about 03:07Z, at Release index 6. The coordinator restarted under `move-unmoved` and completed with `{groups: 3118, unmoved: [repo:0, tokens:953]}`. Each unmoved entry reads "no leader after 720 asks: no live joined voter quorum without site 0". `repo:6201` to `repo:6204` moved once their groups had every row of the chain: 4 asks for 6201 and 18 for each of the others.

- **Line 2: FAIL.** 3,099 chains judged (19 excluded), 3,095 held on A, 3,093 moved, 2 short. Controls: 4 of 4 untouched.
  - Both short chains are pre-row data faults, not move faults. `tokens:953` is a precreate miss: its site 1 member never joined. `repo:6201` is a first-create leftover whose member names collide: `#1#f0` is a `Tri` voter on site 0 and a `Solo` try on site 1, so the snapshot read the `Tri` config before the loss and the `Solo` one after (OPEN-QUESTIONS R65). Its `Tri` group [1, 2, 3] holds no voter on A.
  - `before`'s new check excludes both. Replayed on m6aL's before-rows, it finds `tokens:953` ("`tokens:953#1#f1` on site 1: not joined", read from `/status`) and `repo:6201` to `repo:6204` ("`#1#f0` on sites 0 and 1"). m6aL2 runs on fresh chains.
- **Signers: PASS.** Release entries from SiteLost to completion:

| Index | Entry | Signer |
| --- | --- | --- |
| 2 | `SiteLost{0}` | customer |
| 3 | `SiteMode{0: Drain}` | drain key, graft-ops' drain after SiteLost, before the replace path |
| 4 | `ReplaceMember{lost 0, spare 3}` | executor |
| 5 | `IntentStep 0` | executor |
| 6 | `IntentDone` | executor |

  The drain key and the customer key signed nothing in the replace path (indexes 4 to 6).
- **Line 3: PASS.** 451 coordinator steps, registry rows read from sites 1 and 2 (64 shards each), and the single-copy refill before the full one.
- **Campaign.** 3,733 campaign steps over 3,114 chains, and 3,112 elected. Verdicts: started 3,353, resumed 14, bootstrapping 365, busy 1. That is 1.006 of the 3,095 chains held on A: nearly every idle chain whose leader was on A needed the coordinator's ask, as DESIGN's request-driven campaigns intend (OPEN-QUESTIONS R66).
- **Versions.** Every site script, the edge and graft-ops are unchanged. `graft-m6a-workflows` went from f5e20fc4 to f7bc3b1e (`campaign-rotate`) and then ed42f9a7 (`move-unmoved`), deployed mid-row as ruled.
- **The spare's warm shards** (OPEN-QUESTIONS R67). After the replace, 25 git shard containers stayed active on the spare with no load, about $2.5 an hour.

### m6aL's recovery half (2026-11-25): PASS

- **Undrain.** The site fault lifted at 03:25:49Z. graft-ops undrained A at 03:57Z (Release index 7, drain key), after `OPS_RECOVER_MS` (30 min, lowered under test-faults as recorded above).
- **restore2.** A customer-signed `RestorePlacement{0}` committed at 03:57:56Z (index 8). Its first coordinator started 3,118 groups, and none stepped in 8 minutes: the groups the replace had moved were idle with lapsed promises, and the glue asked for a campaign only on a dead replace.
  - The fix, `restore-campaign` (main d5ecbbe7, Workflows b1a6a928), asks for a campaign on every move kind when the voters name no leader.
  - The 3,118 restore groups and the coordinator were deleted (by 04:37Z), and graft-ops restarted the coordinator at 04:37:56Z. By 04:40Z, 3,117 of 3,118 were complete with 0 errored. `repo:0`, which never formed, ends unmoved at `ASKS_MAX`.
- **The unmoved chains after restore2.** `tokens:953` elected once A was back: sites 0 and 2 were followers at term 2, with commit moving from 4 to 6 at 04:41Z, and site 1 never joined. The row wrote nothing to it. `repo:0` holds three placement tries, all at commit 0 with no config (`tests/m6/raw/m6a/m6aL/unmoved-status.jsonl`).
- **The judge, raw and fixed.** `home`'s own lines (`judge.jsonl`, 04:53Z) read writes 0 of 37 and home 72 short, with the 4 controls changed. All three are harness causes, not row faults:
  - **writes:** the read went to a follower by read-index while each group idled, so it answered `notLeader`;
  - **home:** the config read ran while groups idled (60 unread, some stale), and the judge required home = A for the 8 register chains homed on B;
  - **controls:** the controls sat on [1, 2, 3] with the spare, so the restore moved them off it, as it should.
- **The fixed harness:**
  - `bf50-edge`'s `/read` campaigns the home and reads it as leader.
  - The judge merges a reread of unread configs and compares each home with its own before-loss home.
  - Controls exclude a chain on the site the move leaves.
  - `before` excludes unjoined members and names on two sites.
  - Run once over m6aL's saved data, it gives (`judge-fixed.jsonl`):

| Check | Result |
| --- | --- |
| line2 | 3,094 judged (24 excluded), 3,090 held on A, 3,090 moved, 0 short; controls 4 of 4 untouched: PASS |
| home | 3,090 of 3,090 back on [0, 1, 2], none on the spare, each with its own home: PASS |
| signers | the replace path signed by the executor only: PASS |
| line3 | 451 steps, rows from sites 1 and 2, single-copy refill first: PASS |
| writes | 37 of 37 acked values read back from the home leaders (`read-home-leader.jsonl`): PASS |

  The fixed line 2 passes because `before`'s exclusions now name `tokens:953` and `repo:6201` to `repo:6204`. m6aL's verdict stays FAIL on line 2 as ruled: those exclusions were written after the row ran.
- **Shards stopped.** Every config was checked first: none names the spare. The spare's 25 shards were stopped at 04:55Z, and site a's 25 and site b's 3 at 05:04Z, each through its own `/teardown` from a scratch Worker that was deleted after. The container list then read 0 active on every site. Containers cost $2.69 in 30 minutes before and $0.10 in the 6 minutes after. The day ended at $16.63 on acctcost (OPEN-QUESTIONS R67). `bf50-row.sh`'s `teardown` phase does this from m6aL2 on.
- **For m6aL2** (next UTC day, fresh chains):
  - controls that the restore cannot move: not possible as Tri chains, since a Tri group needs three voter sites and the only ones besides A are 1, 2 and the spare 3, while Solo needs an evaluation genesis. So the controls stay Tri on [1, 2, 3], and the judge counts them for line 2 only and leaves them out of `home`'s count, as it now does. A 4th site was ruled not worth a site day. **What the controls show:** that the replace leaves alone a chain with no voter on A. They say nothing about the restore, which moves every chain off the spare, them included;
  - one timed read by a real client through the product edge to a repository idle through the restore, for R66 (`bf50-probe.mjs`): `seed`, before the load, makes a user, its `Placement` (Tri, home A), its opened `Authz` chain and a PAT as the operator through the bench's `/op` (R14), then the repository `r66` through the edge's own `POST /api/v3/user/repos` under that PAT. Its chains (`repo:`, `authz:`, `tokens:`, two `names:` shards) are homed on A, so the loss and the restore move them like the rest, and no register put or `home` read touches them. `probe`, after `home`, reads each one's members' `/status`, waits 15 s so nothing ticks, then times `gh api repos/<owner>/r66` and `git ls-remote` from the client, cold and then again;
  - `teardown` after `probe`.

## m6aL2 r1 (2026-11-26): stopped at `create`, no row

r1 started at 00:09Z from main fa8db187 after every pre-check passed: the day's spend was $0.00 and the install's total $31.36 on acctcost, Workflows unchanged since d5ecbbe7, the bench redeployed, nothing current or drained, DEPLOY_TOKEN revoked, the graft-ops cron on, and 0 shard containers active. `create` logged a:0, b:8, controls:4 (`tests/m6/raw/m6a/m6aL2-r1/row.log`), and the row stopped there, before `seed`, at $0.01.

- **Cause:** `bf50-row.sh` fixed the chain ids at `repo:6001`–`6024`, `6101`–`6108` and `6211`–`6214`, which are m6aL's chains, so the row could not run on fresh chains. The bench's `/create` re-joined their generation-1 members.
- **The A chains:** it asked the stale `repo:6001#1#f0` (config index 1) to campaign. That member has not been a voter since m6aL's `home` (the voters are `#3#f0`, `#1#f1` and `#1#f2`, config index 31), so it never led and its warm put failed. The voters on B and C still agreed (commit 40, term 6).
- **The B chains:** the current home voter on B led and committed one `warm=1` put into each of m6aL's 8 B-homed groups. Its key is `warm`, so m6aL's `bf50` writes, and the results judged from them, are unchanged.
- **The fix** (`bf50-row.sh`): each row takes its own `BASE` (default 6000, m6aL2 7000). `create` refuses a range in which any chain has a registry row or a joined generation-1 member, and lists the chains it made in `regs.json`. `load` and `home`'s read take their register chains from that list instead of the regex `^repo:6[0-9]{3}$`, which on m6aL's rows also matched `repo:6099` and `repo:6201` to `6204`. m6aL's chains stay in the snapshots and are judged like the precreated ones.
- Replayed on m6aL's before-rows (the dry `jq` selection): `BASE=6000` finds all 36 ids in use and, live on the bench (read-only `/joined`), 108 of 108 generation-1 members joined, so `create` refuses, and selects exactly its 36 register chains. `BASE=7000` finds 0 in use, none of its 108 generation-1 member names in m6aL's rows, and 0 of 108 joined live. Any answer but "not joined" (an error or no answer) also refuses.

## m6aL2 (2026-11-26): loss by SiteLost on fresh chains, stopped at $10 before `IntentDone`

r2 of m6aL2 ran from main ba4c4928 with `BASE=7000`. The Resume tool came from 457b9da1. The phases ran create, seed, load, before, fault, sitelost, restore1 and watch. The row stopped at its $10 stop at 02:56Z, after the move but before the `ReplaceMember`'s `IntentDone`, as ruled. Raws are under `tests/m6/raw/m6a/m6aL2/`.

- **Create and seed.** `create` made 24 A-homed, 8 B-homed and 4 control chains, `repo:7001` to `7214`, each with a warm leader. `seed` made the R66 owner, its PAT and repository `r66` (`repo:65536`). The owner was seeded through the bench's test-only `/op`, not a product route (R14), and the repository through the edge's `POST /api/v3/user/repos` (201, 36.3 s).
- **Load and before.** The load acked 356 puts across all 36 register chains, with 24 notLeader redirects. `before` read 12,587 rows over 3,157 chains, 3,151 of them with a voter on A. Its first `/joined` pass found 53 chains with a member that gave no answer. A second pass (`joined-before-again.json`) found all 201 of those members joined. That leaves the two known exclusions: `tokens:953` (site 1 member) and `repo:6201` (`#1#f0` on sites 0 and 1).
- **Fault and loss.** The fault went on at 01:10:36Z. Release entries, from index 11:
  - 11: `SiteLost{0}`, customer, at 01:13:27Z.
  - 12: `RestorePlacement{0}`, customer, at 01:14:09Z.
  - 13: `SiteMode` Drain{0}, drain key.
  - 14: `ReplaceMember{0→3}`, executor, since 01:14:54Z.

| Line | Verdict | Evidence |
| --- | --- | --- |
| RestorePlacement refused until undrained | **FAIL** (product bug) | restore1 committed at index 12 (201). It was posted 42 s after `SiteLost`, before graft-ops' `auto_drain` drained A at index 13. `decide` refuses `RestorePlacement` only while its site is in `drained` (`crates/release/src/group.rs`). In m6aL the drain landed first, and restore1 got 422 `IntentCurrent`. The `ReplaceMember` committed over the restore, which now sits Halted under it. Fix ruled: refuse while the site is lost and not replaced, and refuse `Resume` of a restore while its site is drained (plant 265). |
| Line 3 | PASS | 453 coordinator steps. Registry rows were read from sites 1 and 2, 64 shards each. The single-copy refill ran before the full one. |
| Move | groups done | The coordinator completed at 02:43:50Z with `{groups: 3157, unmoved: [repo:0, tokens:953]}`. Both unmoved chains read "no leader after 720 asks: no live joined voter quorum without site 0" and are the known pre-row faults. 9,393 group instances completed across the install's three moves, with 0 errored and 0 running. |
| Signers | not finished | The path so far is index 14 only, executor-signed. `IntentDone` did not commit. |
| Line 2, campaign | not judged | These need `after`'s config read of about 3,157 chains, which runs only after `IntentDone`. The stop came first. |

- **Why `IntentDone` did not land.** From 02:44Z every graft-ops cron run logged `view: release#4#fN: no answer` (`ops-tail.jsonl`). A cold graft-ops isolate starts from the genesis record. That record now comes from site 0's registry row for `release`, the first site it reads, which is generation 4, a leftover of m6aL's `home`. Its bootstrap names are `release#4#f0` on A, which answers 503 under the fault, and `release#4#f1` and `#4#f2`, which were never joined and answer 409. The group's real voters are `release#5#f0` on the spare, `#2#f1` and `#1#f2`. All three answer a `/view` (count 15, term 8, no leader). An idle Release group with no leader cannot help either, and its next campaign comes only from a request. [inference: from the logs and the rows; the code path is `crates/lookup/src/view.rs` `members` and `crates/lookup/src/lib.rs` `registry_record`. A fix needs its own analysis.]
- **The stop** ($10.03 on acctcost since 00:34:53Z; containers $9.17).
  - At 02:37Z every gitshard container was stopped through each shard's own `/teardown`, with `bf50-teardown.sh`'s "no config names the spare" guard overridden (orchestrator ruling, as for the drill's ruling B). 56 of 56 answered 200. The list went from 50 on the spare, 4 on b and 1 each on a and c to 0 active (`stop-teardown.log`, `teardown.jsonl`).
  - Nothing was lifted, no Resume was signed, and the Release group is left as it stands: the `ReplaceMember` current and Running at step 0, the `RestorePlacement` Halted under it, A drained, and the fault on until 2026-11-27T01:10Z.
  - Spend: the m6a day is $10.05, and the install's total since creation is $41.41.

## m6aL2 continuation (2026-11-26): stopped after the graft-ops redeploy, $0.03

The continuation started at 04:34:19Z from main 4cf538d9, carrying 265 (`restore-gate`), 266 (`warm-lapse`) and 267 (`cold-view-rows`), under a new $10 row stop. Before it, the m6a day was $10.05 and the install's total $41.41 on acctcost.

- **Deploy.** `graft-m6a-ops` went from ccda1395 (2026-11-24 10:47Z) to baee86af, built by `workers/ops/deploy.mjs` with wrangler from 4cf538d9, with the same executor file. `DEPLOY_TOKEN` stays revoked. The bindings are ccda1395's plus `VERSION`, and the site list and script map match. The deploy brings everything since ccda1395, R57 included.
- **Cold view (267): works.** The first cron run (04:37:48Z) logged `view: no member answered within 1000 ms`. From 04:38:48Z every run read the view: the spare's `release#5#f0` leads, term 8, count 15 (`ops-tail-cont1.jsonl`, `ops-tail-cont2.jsonl`).
- **Why it stopped.** Every run then logged `Stale("SiteMode")` on all 32 passes. graft-ops' replica held 12 of the 15 entries. 265's refusal of a `RestorePlacement` while its site is lost and not replaced also runs when a replica replays committed entries, and it refused m6aL2's restore at index 12. On the fold cut at 11, site 0 is lost and not drained, so `auto_drain` signs `Drain{0}` bound to index 11's digest, and the group answers 409 `StalePrev`. Replaying m6a's real pages through `Replica::extend` and `ops::next` from 4cf538d9 at $0 gives the same result (`cont-replay.txt`).
- **The stop.** graft-ops' cron was turned off at 05:04Z. Nothing was committed, lifted or signed. The Release group stands as at the row's stop: the `ReplaceMember` current at Running step 0, the restore Halted, A drained, the fault on until 2026-11-27T01:10Z. 0 shard containers. Spend: $0.03 for the continuation; the m6a day $10.09, the total $41.45.
- **Fix.** `restore-gate-from` (`decisions/DECISIONS.md`, OPEN-QUESTIONS R72): the refusal holds only from `RESTORE_GATE_FROM`, 2026-11-27T12:00Z, after the drill's prep site day. On that branch the real pages replay to 15, and graft-ops' next action is the move, with no drain.

## m6aL2 continuation, resumed (2026-11-26): every line from `after` on passes

After `restore-gate-from` merged (main aaaff100), `graft-m6a-ops` was redeployed from main 4b41325c as 82bc3adb at 06:06Z. Its cron first fired at 06:14:14Z, with no reset (`tests/am3/hosted/cron-fired.py`, R52). The ruled order then ran under the continuation's $10 row stop, with the day held ≤ $20.

- **IntentDone with A faulted.** The `ReplaceMember`'s `IntentStep` and `IntentDone` committed at Release indexes 15 and 16 (06:15:16Z and 06:15:19Z), signed by the executor, with A still faulted.
- **`after`** (06:15 to 06:32Z):

| Line | Verdict | Evidence |
| --- | --- | --- |
| Line 2 | PASS | 3,136 judged (21 excluded), 3,132 held on A, 3,132 moved, 0 short; controls 4 of 4 untouched |
| Signers | PASS | indexes 14 to 16 executor only; 11 and 12 customer; 13 the drain key |
| Line 3 | PASS | 453 coordinator steps; registry rows 64/64 from sites 1 and 2; single-copy refill before the full one |
| Campaign | groups done | 3,155 of 3,155 groups complete; 3,757 campaign steps; 3,153 chains elected |

- **Lift and undrain.** The fault lifted at 06:32:59Z. graft-ops undrained A (index 17, drain key) by 07:03:03Z, `OPS_RECOVER_MS` after the lift.
- **Resume in place of restore2.** The four ruled preconditions held, read from the Release view (`view-preresume.json`): the `ReplaceMember`'s `IntentDone` committed (16), `lift` done, A out of `drained` (17), and the halted `RestorePlacement` 01M8APNH9Q41NDG3G0JYXN5RBR current. The customer-signed `Resume{intent: 01M8APNH9Q41NDG3G0JYXN5RBR, undo: []}`, built with `graftyard release entry` from main 4b41325c, committed at index 18 at 07:03:30Z, 30 minutes after `lift`. restore2's line was met by this `Resume` of the original intent, not by a fresh `RestorePlacement`.
- **The restore.** Its coordinator started 3,157 groups at 07:04Z. 3,148 were complete by 07:42Z. `repo:0`, which never formed, sorts first, so the coordinator's poll cursor sat at 6 until its group ended unmoved at `ASKS_MAX` (08:09Z). The polls then reached the end, and the coordinator completed at about 08:22Z with `{groups: 3157, unmoved: [repo:0]}`. graft-ops committed `IntentStep` and `IntentDone` at indexes 19 and 20 (08:25Z).
- **Warm shards (R67 not yet on the sites).** The restore warmed 50 network shards on site a. 266 (`warm-lapse`) ships on the drill's prep site day, so they stayed up. The orchestrator ruled not to stop them mid-restore. They were torn down at 08:14Z, once every group was complete and the coordinator was only polling, with the day at $17.52 against the $18 trip, through each shard's own `/teardown` with the spare guard overridden (106 of 106 answered 200; 50 → 0). Containers cost $7.06 of the continuation's $7.77.
- **`home`** (08:25 to 08:49Z):

| Line | Verdict | Evidence |
| --- | --- | --- |
| Home | PASS | 3,132 of 3,132 back on [0, 1, 2], none on the spare, each on its own pre-loss home; 0 short |
| Signers | PASS | the restore path signed by the customer (Resume, 18) and the executor (19, 20) |
| Writes | PASS | 36 of 36 acked register values read back from the home leaders |

- **Probe (R66): PASS.** On `r66`, idle since `seed` and seeded through the bench's test-only `/op` (no product route until R14), timed from the client after `home`: `gh api` 4,984 ms cold (server `resolve` 2,629 ms, `tier` 1,486 ms), then 1,998 ms; `git ls-remote` 3,484 ms cold, then 857 ms.
- **Teardown.** The probe started one shard on site a. `bf50-teardown.sh`, with its guard intact (no config names the spare), stopped it at 08:51Z. Every gitshard application reads 0 active.
- **Versions.** Every site script, the edge and the Workflows script are unchanged from `before`. `graft-m6a-ops` gained baee86af and 82bc3adb, the two ruled redeploys.
- **Spend** (acctcost): the continuation $7.77 from 04:34:19Z (containers $7.06); the m6a day $17.82; the install's total since creation $49.18. graft-ops' cron stays on, as rows start with it.

## BM-6 journey 5 span on graft-m6a (2026-11-30 to 12-01): every judged line passes; R67 and F165 stay open

The drill's day 1 (2026-11-27, main 70aa964b, `tests/m6/raw/m6a/bm6/day1-notes.md`) ran a site day with the export bucket, two release rolls (R1 done 01:36:41Z, R2 done 02:38:24Z, every site on fd2dc2f9), `FormatsEnable 17.5` (index 1314), the deploy token's revocation (200 before, 401 after), the seed of `r66-bm6-1879/bm6` (repo:131072) and `LifeboatAdd` for `lifeboat.bm6.test` (index 1316). The span ran from origin/main 6eec7be2 (branch `bm6-span`, BASE=8000, schedule-driven) on the deployed 70aa964b scripts. Under the F173 rule (orchestrator, 12-01 01:10Z), no site day, site deploy or graft-ops redeploy happened during the span. Raws: `tests/m6/raw/m6a/bm6-span/` (`day2-notes.md` holds every step's time, cost and DO rate). The lifeboat's lines are in `tests/m6/results/bm6-lifeboat.md`.

| Step | When | Result |
| --- | --- | --- |
| `create`, `load` | 11-30 06:08 to 06:10Z | 24 groups on A, 8 on B, 4 controls on [1, 2, 3]; 389 writes acked, 24 `notLeader` |
| `before` | 06:26 to 06:33Z | 3,196 chains, 12,743 members; 4 with an unjoined member (tokens:953, repo:6201, tokens:2006, tokens:57), excluded beside the 18 idle tokens and repo:0 |
| Pushes | 06:34 to 06:46Z | 28 real `git push`es to bm6: 15 acked (last 6a994948), 13 failed before any ack (F165) |
| Fault | 06:36:41Z | Site 0's member and container classes fail for 24 h |
| `SiteLost`, restore1 | 06:46:46Z | `SiteLost` 201 (customer, Release 155); `RestorePlacement` while lost refused 422 |
| `ReplaceMember{0 → 3}` | 06:47 to 08:04Z | Executor-signed (157 to 159) with every account API token revoked; IntentDone 08:04:19Z; unmoved repo:0 and tokens:953 (`ASKS_MAX`, no quorum without site 0) |
| `after` | 09:06 to 09:13Z | versions_same, line 2 (3,169 of 3,169 held moved, 0 short, 4 of 4 controls untouched), signers, line 3, campaign (3,196 complete, 3,195 elected): all PASS |
| Lifeboat gate | 08:04 to 10:04Z | 5 of 5 rounds with the edge blocked (Lifeboat thread) |
| Lift | 12-01 06:36:50Z | `/fault` off, 200 on sites 0 to 3; graft-ops undrained A at 07:06 to 07:07Z (Release 160, drain key) |
| restore2 | 07:07:22Z | `RestorePlacement{0}` 201 (customer, Release 161); 3,196 groups, coordinator complete 08:30:55Z, unmoved [repo:0] only; IntentDone at Release 163 |
| `home` | 08:33 to 08:58Z | All PASS (below) |
| `LifeboatRemove` | 09:03:04Z | 201 (customer, Release 164); the view's `lifeboats` went from `{"lifeboat.bm6.test": "9a07d2"}` to `{}` |

### Verdict lines at `home` (judged 08:58:22Z)

| Line | Verdict | Evidence |
| --- | --- | --- |
| Groups return home | PASS | 3,169 of 3,169 groups held on A back on [0, 1, 2] as `normal`, none on the spare, 0 short; 23 excluded |
| Signers | PASS | 155 to 163: `SiteLost` and `RestorePlacement` customer, `SiteMode` drain key, the replace path (157 to 159) and the restore's step and done (162, 163) executor |
| Every acknowledged write present | PASS | 36 of 36 acked register chains read back from the home leaders; all 15 acked push tips are ancestors of main 6a994948 in a fresh clone through the edge at 08:59Z, `fsck --strict` clean |
| No script version created | PASS | Every graft-m6a-* script's version list byte-identical to `versions-before.jsonl` at `after`, at `home`, after the last kill (09:00Z) and after `LifeboatRemove` (09:05Z) |
| Spare reads every enabled format | PASS [measured] | The `Release` view replayed against the anchor (relview's `unread_enabled`, read 12-01): at index 156, just before the `ReplaceMember`, and at 164, the enabled formats are [17.5], every site including the spare (3) is on `SiteRelease` fd2dc2f9, and no enabled format is missing from that upload's `reads` on any site. The spare's script is that release (`tags-2.log`: graft-m6a-spare-wnam 9a4b81cb, tag 2-fd2dc2f99b2f) |
| Lifeboat `gh pr list`, edge blocked | PASS | `tests/m6/results/bm6-lifeboat.md`, line 1 |

The excluded chains: tokens:2006 and tokens:57 returned home (normal on [0, 1, 2] with a new #7#f0 on A; the restore removed the spare's #6#f0). tokens:953 and repo:6201 kept their pre-loss gen-1 config and never moved. repo:0, which never formed (commit 0, no config), ended unmoved at 720 asks in both moves. Because it sorts first, it held the restore coordinator's poll cursor at index 8 for about an hour (07:12 to 08:20Z), as it held m6aL2's restore. Its asks cost nothing visible: the row went from $11.92 to $11.96 over that hour.

### Open, not passed

- **R67's warm lapse (266, `warm-lapse`) failed again, on the restore** (OPEN-QUESTIONS F168). The sites run 70aa964b, which carries 266. The `ReplaceMember`'s 75 warms on the spare ran 23+ minutes past their moves. The restore's 75 warms on site a were still 75 at 07:13:51Z, after their groups completed between 07:10 and 07:12Z. Neither set lapsed: a manual kill stopped each one through each shard's own `/teardown` (kill 1 on 11-30 at 07:13Z, 75 of 75; kill 3 on 12-01 at 07:18Z, 75 of 75). F168's fix (main 035c2ce3) did not ship to m6a during the span, by ruling. The open cell: the spare's and the restored site's running shard count 15 minutes after a BM-6-shaped move, with 0 shards no client reads, on a release that carries it.
- **F165, pushes failing during the loss.** 13 of 28 real pushes failed before any ack while A was faulted. Each failed on the owner's `Authz` name read, "every member asked shed the read", with no member shedding: a faulted member's 503 made the spread verdict `Shed`. The fix (`miss-no-evidence`, main 53f11b61) is not on graft-m6a's sites, so the span ran without it. No acknowledged push was lost. The open cell: real pushes through a faulted site's lookup with the fix deployed, 0 failing before an ack.

### Harness interventions

- **Kills, all through `tests/m6/hosted/bm6-shardkill.sh`.** It uses a scratch Worker `bm6-shardkill-scratch`, outside the install's prefix, bound to each site's `GitShard` by script name and deleted at once, so no graft-m6a version is created.
  - kill 1: 11-30, Worker up 07:13:43Z to 07:14:38Z, the spare's 75.
  - kill 2: 10:05:39Z to 10:06:12Z, 3 after the lifeboat gate. git#0#net:131072 on faulted A answered 503 and stayed up on its 24 h client warm.
  - kill `lift`: 12-01 06:36:54Z to 06:37:05Z, that git#0.
  - kill 3: 07:18:13Z to 07:19:02Z, the restore's 75 on A.
  - kill 4: 08:59:21Z to 08:59:31Z, the verification clone's git#0.
  - Every code was 200 except kill 2's git#0. `bf50-teardown.sh` was not used, because it deploys a graft-m6a-prefixed script.
- **The `after` groups.jsonl repair.** 16 parallel readers appending to one file interleaved two lines. The 2 broken lines were dropped and the 4 groups they cut off were read again. `bf50-row.sh` now writes one file per reader and merges them, and `home` ran on that.
- **DO-rate reads after each step** (`tests/m6/hosted/bm6-dorpm.py`, site scripts' Durable Object requests per minute).
  - The hold read 537 to 943, and 326 at the lift.
  - The restore's moves peaked at 324,066 (07:10Z), then 2,034 to 2,160 while its warms ran.
  - After that it was flat at 1,072 to 1,692 through home. None of these is F173's loop shape.
- **`relview`** now prints the fold's `lifeboats`, which the `LifeboatRemove` read needed.

### Spend

acctcost, prefix graft-m6a:
- The row, from 11-30 06:08:35Z to 12-01 09:01Z: $11.98, against the operator's $13 stop for this span. The restore's move window (12-01 07:10 to 07:20Z) cost $2.43, of which containers were $1.24. The hold between the drill days cost about $0.14 an hour.
- Day 12-01: $3.43. The install since creation: $62.94.

## F165+F168 cell on graft-m6a (2026-12-01): F168 PASS; F165 1 of 27 pushes failed, on a new cause

A replace-only cell from main bbe4a240, which carries `miss-no-evidence` (53f11b61) and F168's lapse mark (035c2ce3). It was approved by the orchestrator on 12-01, with BASE=8000 and no new chains. Raws: `tests/m6/raw/m6a/f165-f168/`. The tools are new in `tests/m6/hosted/`: `m6a-loopgate.py`, `f165-pushes.sh`, `f165-edge.py`, `f168-read.sh` and `f168-gs.py`.

| Step | When | Result |
| --- | --- | --- |
| Pre-day versions | 10:25Z | `pre-day-deployments.jsonl`: every script's version at 100%, for the rollback |
| Site day | 10:27 to 10:48:55Z | Image `graft-m6a-gitshard@sha256:280e4e4d`. Sites a 8843c1c8, b 28498493, c 800bd260, spare 7f11ed3f by 10:45:23Z. Edge 1fa00a71 at 10:48:19Z, with the live `FORMATS_ENABLED` unchanged. Workflows 55a5395c at 10:48:55Z, with no move current. The day script's first Workflows step panicked in relview's usage check because the script's own `F` overwrote `bf50.sh`'s; it was rerun by hand (`day.log`) |
| Loop gate | 10:46 to 11:01Z | Holds (`loopgate-day.json`) |
| Pushes | 11:01:53 to 11:13:53Z | 27 real `git push`es to bm6's main, one every 20 s plus the push's time |
| Precheck | 11:02:30Z | authz:7663093's leader is `#3#f0` on site 0, term 6 (`authz-leader-pre.txt`) |
| Fault | 11:03:55Z | Site 0's member and container classes fail for 60 min |
| `SiteLost` | 11:14:04Z | Release 165, customer. Then `SiteMode` Drain{0} at 166 (drain key) and `ReplaceMember{0 → 3}` at 167 (executor), id 01M8RN1RE5A96G00R000000000 |
| Move | 11:16:37 to 11:19:09Z | 3,196 group instances. 3,195 complete by 11:19:09Z (t0), with 0 errored. tokens:953 is still running, as in every earlier move. The coordinator's polls reported repo:0 unmoved ("never formed") and reached 3,145 of 3,145 at 11:33:45Z |
| Shard kill | 11:40:49Z | `bm6-shardkill.sh` after t0+15: net 131072's git#1 on b answered 200; its git#0 on faulted A answered 503 |

### Loop gate

The orchestrator OKed these thresholds on 12-01. The gate reads Durable Object requests per minute, summed over the m6a site and spare scripts, from the GraphQL analytics API. It never applies during the move.
- Ceiling: 4,000/min.
- Site a's `Member` alarms: at most 20/min.
- Runs: every run of minutes over 2,000/min drops under 1,000/min within 20 min.

The ruled 300/100 rule never closes on m6a, which never drops under 100. Replayed on the baseline 11-30 18:00Z to 12-01 06:30Z (`loopgate-replay.json`, `loopgate-proposed.json`, `loopgate-baseline-dist.json`):
- requests: minimum 183, p50 247, p99 2,144, maximum 2,629;
- site a `Member` alarms: 0;
- the thresholds above trip 0 times, over 11 runs, the longest 14 min.

| Window | Result |
| --- | --- |
| After the site day, 10:46 to 11:01Z | Holds. Maximum 1,133 requests/min, 0 alarms, 0 runs |
| The fault window, 11:02 to 11:15Z (not gated) | 1,128 to 1,936 requests/min. Site a's `Member` alarms 137, 152, 145 and 87/min from 11:02 to 11:05Z, then 0: faulted members' alarms, gone once the groups elected off A |
| The move, 11:16 to 11:37Z (not gated) | 70,825, 423,219 and 258,443 requests/min at 11:16 to 11:18Z. Then 1,741 to 3,498/min while the coordinator polled and the warms ran, and 420/min from 11:38Z (`loopgate-move-window.json`) |

The site a `Member` alarms in the fault window are not a loop [measured, Workers Logs, `site-a-alarms.txt`]. All 528 alarm invocations from 11:02:03 to 11:05:57Z fell on 5 objects, 97 to 114 each, every one at a median gap of 1.8 to 2.0 s and a longest gap of 3.9 to 6.7 s, and 521 ended `ok`. One object names `repo:131072#3#f0`, bm6's repository member on A. Each started with the cell's first push (11:02:03 to 11:02:20Z) and stopped by 11:05:57Z, about 2 min after the fault. They ran at the same rate before the fault (48 to 62 each) as after it (42 to 61), so the fault did not cause them, and they ended by themselves. The shape is that of the repository's leader on A re-arming its alarm while the pushes kept the network's groups busy, and dropping it once the groups elected off A. BM-6's span on 11-30 shows the same: 25 to 164/min from 06:30 to 06:37Z under its pushes, then 0 from 06:39Z. A loop would not end by itself, and these ended within 4 min with the per-object rate flat. The baseline replay read 0 because it had no pushes in it.

### F165: 1 of 27 pushes failed before an ack, on a new cause, now fixed at $0

| Line | Verdict | Evidence |
| --- | --- | --- |
| 0 pushes fail before an ack | **FAIL**, 1 of 27 | 26 acked. Push 6 (11:04:26Z, fault +31 s) failed 503 at receive-pack `info-refs`: "authz:7663093: the leader answered no member's read index: overloaded (unanswered)". Push 7 acked at 11:05:09Z after 22.6 s. Push times p50 5.2 s, p90 7.1 s (`pushes.jsonl`) |
| 0 edge `"spread":"shed"` lines naming authz:7663093 | PASS | 0 `shed` lines on any chain from 11:01 to 11:20Z. 4 `unanswered` lines: authz:7663093 twice (11:04:26 and 11:04:29Z), repo:131072 once and authz:1 once (`edge-lines.jsonl`, `f165-edge.py`). The 11-30 cause, a 503 from A that made the verdict `Shed`, is gone with `miss-no-evidence` |
| Every acked tip an ancestor of main | PASS | All 26 acked tips are ancestors of main c68b857a in a fresh bare clone through the edge (`tips-check.txt`) |

**Push 6's cause** [measured times, cause from the code]. Push 6's line shows both live followers, f1 and f2, answered `leaderUnanswered` naming site 0 at term 6, after 1,164 and 1,127 ms, so the verdict was F173's `Unanswered`. `spread_pass` asks members one after another, so that pass took about 2.3 s. A write may wait `LEADER_RESTART` (3 s) and ask again only if the wait ends inside `RESTART_RETRY_FOR` from the pass's start. That was `LEADER_RESTART` plus one `FOLLOWER_CALL`, 5 s, and 2.3 + 3 s passed it, so the write failed at once. The window could not fit any pass in which two followers wait out `FOLLOWER_WAIT`, which is exactly the shape of a lost leader. The fix (`f165-restart-budget`, the orchestrator's GO of 12-01) makes `RESTART_RETRY_FOR` a whole pass, `PASS_MAX` (`SPREAD_TRIES` × `FOLLOWER_CALL`, 6 s), plus `LEADER_RESTART`: 9 s. A write's read that takes the restart wait now ends within 15 s (a pass, the wait, a pass), under `LOOKUP_FOR` (20 s). A bounded push is still capped by what is left of its bound, and a read-class read keeps a zero window. The hosted proof rides the next m6a fault window.

### F168: PASS

| Line | Verdict | Evidence |
| --- | --- | --- |
| 0 running by t0+15 for networks with no client request and no applied entries | PASS | The spare's 75 warms started 11:16:41 to 11:16:50Z and stopped by themselves at 11:27:12 to 11:28:41Z. Site b's 3 warms (net 6202 to 6204, started 11:17:15 to 11:17:19Z) stopped at 11:28:49 to 11:28:53Z. 0 were running from 11:28:53Z (t0+9.7 min), and 0 at the reads at 11:33:40Z and 11:37:50Z (t0+18.7) (`containers-all-during2.json`, `containers-during2.json`, `containers-plus15.json`) |
| No hand kill before t0+15 | PASS | The first kill was at 11:40:49Z |

- Exclusions: net 131072's shards, which the cell's own pushes read. Site a's git#0 started at 11:02:07Z, site b's git#1 at 11:05:02Z.
- The GitShard logs (`gs-*.jsonl`, the spare's as `.xz`, `f168-gs.py`, 11:16 to 11:36Z) back the counts:
  - The spare: 2,688 `warm=start` catch-ups and 249 alarms over 75 objects, the last event at 11:18:41Z, and no client request.
  - Site b: 108 starts, its last at 11:18:23Z.
- **Deviation: reads missed at exact t0+5, +10 and +12.** t0 (11:19:09Z) was known only once the coordinator's polls passed every group, so I made the reads at t0+2.6 and t0+14.5 (the second at 11:33:40Z), then at t0+18.7. Each instance's own `started_at`, and the `updated_at` of its stop, give the count at every minute. The orchestrator accepted this evidence on 12-01.
- **Kill after t0+15** (`bm6-shardkill.sh`, `kill-after15.jsonl`): b's git#1#net:131072 answered 200. A's git#0#net:131072 answered 503 under the fault and is killed once the fault lapses at 12:04Z.

### The post-move gate, the end state and spend

- **Post-move loop gate, 11:35 to 12:05Z, 30 min from t0+15: holds** (`loopgate-postmove.json`).
  - Maximum 2,288 requests/min, 2 site a alarms in one minute.
  - One run over 2,000, at 11:35 to 11:37Z, the tail of the warms: under 1,000 within 3 min.
  - From 11:38Z, 281 to 1,007/min.
- **End state.**
  - The coordinator completed at 12:04:57Z with `{groups: 3196, unmoved: [repo:0]}`.
  - tokens:953's group completed at 12:04:29Z after 519 asks, with `removed: tokens:953#1#f0`.
  - graft-ops committed `IntentStep` and `IntentDone`, at Release 168 and 169, executor-signed.
  - The groups end on the spare, with A drained; the fault lapsed at 12:03:55Z. No restore, by ruling.
  - 0 shard containers: a's git#0#net:131072 was killed at 12:04:38Z, 200 after the fault (`kill-after-fault.jsonl`).
- **Spend** (acctcost, prefix graft-m6a). The cell, 10:25:21 to 12:06Z: $3.10. Of that, containers $1.91, DO rows $0.83, DO duration $0.44 and DO requests $0.16. Day 12-01: $6.55. The install since 11-01: $66.06, against the orchestrator's $69.50 stop.

## F165 rerun and restore home on graft-m6a (2026-12-01): F165 PASS, home PASS, F168 on A PASS

One m6a cell, on the orchestrator's GO after the operator raised the install's cap to $75 (FRAME, main a596748a). It ran from main a596748a, which carries `f165-restart-budget` (a826cf3a). The order was written before the cell started (`tests/m6/raw/m6a/f165-rerun/order.md`): restore first, then the fault with the groups home. Raws: `tests/m6/raw/m6a/f165-rerun/`.

| Step | When | Result |
| --- | --- | --- |
| Pre-day versions | 15:18Z | `pre-day-deployments.jsonl` |
| Site day | 15:24 to 15:39:41Z | Image `graft-m6a-gitshard@sha256:b7d8fa06`, built from a596748a. Sites a e06382d5, b 05a90543, c 908df7a6 and spare cae760f3 by 15:36:51Z. Edge e8ce3571 at 15:39:41Z, with the live `FORMATS_ENABLED` unchanged; the fix is the edge's read path, so the edge had to roll. Workflows (55a5395c) and graft-ops (c8d652bd) unchanged: nothing under them changed since bbe4a240 |
| Loop gate | 15:37 to 15:52Z | Holds: maximum 623 requests/min, 0 site a alarms, 0 runs (`loopgate-day.json`) |
| `RestorePlacement{0}` | 15:53:11Z | Release 171, customer. A was already `Normal` (graft-ops undrained it at 170 after the morning's fault lapsed), so there was no lift or undrain step |
| Move | 15:55:58 to 15:58:07Z | 3,196 group instances, all complete by 15:58:07Z (t0). The coordinator completed at 16:14Z with `{groups: 3196, unmoved: [repo:0]}`, and `IntentStep` and `IntentDone` landed at 172 and 173, executor |
| `home` | 16:16 to 16:47Z | Judged below |
| F165 window | 16:50:24 to 17:02:28Z | 27 pushes, the fault on site 0 from 16:52:23Z for 12 min, no `SiteLost` |
| Lift | 17:04:51Z | `/fault` off, 200 on sites 0 to 3 |
| Shard kill | 17:07:05Z | net 131072's 3 shards, which the pushes read (200 ×3); then 0 containers on every site |

### Home: PASS

| Line | Verdict | Evidence |
| --- | --- | --- |
| Groups home | PASS | 3,169 of 3,169 groups held on A before the 11-30 loss (bm6-span's `configs-before.json`) back on [0, 1, 2] as `normal`, none on the spare, each on its pre-loss home; 0 short; 23 excluded, as in bm6-span (judge `home`) |
| Every acknowledged write present | PASS | bm6-span's 36 acked register chains read back from their home leaders (judge `writes`) |
| Signers | PASS, read by hand | 171 `RestorePlacement` customer; 172 `IntentStep` and 173 `IntentDone` executor. The judge's `signers` line says false because it only follows a `ReplaceMember` path, and this cell has none |
| Every config | — | 3,194 chains on [0, 1, 2]; repo:6201 still a one-voter config on site 1 (its known pre-row fault); repo:0 never formed |

`versions_same` is false by design: this cell's site day added versions.

### F168 on A: PASS

The restore warmed 75 shards on site a (started 15:56:17 to 15:56:20Z). Reads at t0+5 (16:03:07Z): 75 running; t0+10: 2; t0+12: 2; t0+15 (16:13:07Z): 1 (`containers-plus5.json` to `containers-plus15.json`). 74 stopped by themselves between 16:07:20 and 16:12:10Z (`containers-a-all-plus15.json`).
- The one at +15 is git#0#net:131072, bm6's repository, which clients read: this morning's pushes and verification clones (`upload-pack` 7 times from 08:59 to 11:02Z, `a-shards-clients.txt`). So it is out of F168's rule (no client request in `WARM_FOR`).
- git#0#net:65536 (r66) was the last of the 74 to stop (16:12:10Z), 15 min 52 s after its start: its warm took a keep-warm (`warm=1`) at 16:01:40Z, which keeps a lapsed shard 10 min, as R67 means.
- No hand kill before +15.

### F165: PASS

| Line | Verdict | Evidence |
| --- | --- | --- |
| 0 pushes fail before an ack | PASS | 27 of 27 acked; p50 6.2 s, p90 10.5 s, max 30.4 s (push 6, fault +18 s) (`pushes.jsonl`) |
| 0 `"spread":"shed"` lines naming authz:7663093 | PASS | 0 `shed` lines on any chain and 0 5xx on the edge, 16:50 to 17:06Z (`edge-lines.jsonl`) |
| Every acked tip an ancestor of main | PASS | All 27 are ancestors of main b509a727 in a fresh bare clone through the edge; `fsck --strict` clean (`tips-check.txt`) |

**Every `unanswered` verdict and whether it took the restart wait** (`unanswered-trace.txt`; each spread line read with its request's own invocation, by rayId):
- **authz:1, push 6's receive-pack POST** (ray a6339b357d50ccd3): the first pass at 16:53:10.463Z had both followers answer `leaderUnanswered` after 1,114 and 1,157 ms. That is this morning's failing shape. The second pass at 16:53:13.740Z read `waitedMs` 3000, so the read took the wait. The POST answered 200 and push 6 acked. Before the fix, this pass failed at once.
- **authz:7663093, push 6's receive-pack info/refs** (ray a6339ab81962ccd3): one first pass at 16:53:02.837Z, followers at 1,160 and 1,136 ms. The request answered 401, git's normal no-credentials first round, so no wait was needed; git's credentialed retry at 16:53:07Z answered 200. The invocation's 17.9 s wall time is consistent with a wait and a second pass, but no second-pass line was logged on that ray, so this result does not claim it waited.

**Setup.**
- After the restore, authz:7663093 had no leader (all three followers at term 10), and the first push attempt elected f1 on site 1.
- Leadership was moved to A with the member's own `/transfer {"to": 0}` (bench `/member`, 16:49Z). `#5#f0` on site 0 led at term 12 and still led when the fault went on (`authz-transfer.txt`, `authz-leader-pre.txt`). No config changed.
- The first push-loop start (16:48:54Z) failed its initial clone with a 500 (F178, below); the loop was restarted at 16:50:24Z.
- graft-ops did not drain A: Release stayed at 174 with `drained` [] through the window. The check before the fault is in `order.md`: with no `SiteLost`, only a 24 h `ZERO_ACKS` drain can sign a `ReplaceMember`; a burn drain moves no group.

### F178, found here

The push loop's first clone at 16:49Z answered 500 on its second POST `git-upload-pack` (16:49:15.329Z, rayId a6339549cb48015c, 9,731 ms), with `"why": "Error: get: We encountered an internal error. Please try again. (10001)"`: an R2 `get` that R2 failed. The edge propagates every R2 read error on the clone-cache path with `?`, to `serve`'s last arm, `text(rid, 500, ..)`. A shard failure would have been `shard_read_failed`'s 503 `Retry-After: 2`. Filed as `decisions/OPEN-QUESTIONS.md` F178, with the code read and a proposed fix: a failed cache read is a miss, a failed chain check is `chain_late`'s 503.

### End gate, end state and spend

- **Loop gate, 17:05 to 17:35Z, 30 min after the lift** (the cell's last state change, after home): holds. Maximum 841 requests/min, at most 4 site a alarms in a minute, 0 runs (`loopgate-end.json`).
- **End state.** Groups home on [0, 1, 2], 0 short. 0 shard containers on every site (`containers-end.json`). Release 174, nothing current, `drained` [].
- **Spend** (acctcost, prefix graft-m6a). The cell, 15:18 to 17:36Z: $3.17. Of that, containers $1.82, DO rows $0.88, DO duration $0.60, DO requests $0.16. The install since 11-01: $69.28, against the $74.50 working stop under the operator's $75 cap.
