# BF-79 and the fork-mode lines on graft-m4a: the hosted plan

The lead's GO came on 2026-12-03, without BF-79 b, which runs after head 5 lands at a $0.70 stop. The row's stop is $3.50 on the graft-m4a prefix. The row runs on graft-m4a from the main commit the lead names,
which must contain AM3-WP2a's forks (slice 1), AM3-WP3's fork mode (`am3-fork`, 32.39) and `am3-fork-hosted`
(`decisions/DECISIONS.md`, "`fork-mode-hosted`"). BF-79's merge cells, including the push between plan and commit, also
need B0-02's head 5 (the fork merge's fresh fork head, branch `forks-h5`); until it merges those cells are skipped and
reported as waiting, not failed. Only graft-m4a and the runner account's `graft-agents-m4a-` scripts are used.
`graft-m1-*` and `graft-m3c-*` are not touched.

Drivers: `tests/am3/hosted/inrepo-row.sh` copied as `tests/am3/hosted/fork-row.sh`, with its lines in `fork.mjs`. It
reuses the in-repo row's day, agents-half, teardown and cost steps (`tests/am3/results/lm3-inrepo.md`). Journey 2 reuses
`tests/m2/wp6/journeys.py`; the LF-9, B0-36 and L0-12 lines reuse `tests/am1/hosted/rows.mjs` (`b036`, `l012`). The env
file sets `CF_SECRETS_STORE_ID`, and the driver stops at its first line when it is unset. Logs go to
`tests/am3/raw/fork-<tag>/`, days to `tests/m4/raw/wp3/fork/<tag>/`.

## Days

1. **Site day** from the named main, test-faults, every live `GRAFTYARD_*` flag of site a kept, nothing added. It ships
   the lease rule (`LeaseView::task_app`) to every member, and the `graftyard_task` payload's `workspace`, which the
   site renders. The lease rule has no format, so the edge day must wait until `state` shows all three sites on the new
   script: a member on the old script would refuse the agent token's Shared acquire.
2. **Edge day** from the same main. Read the live `FORMATS_ENABLED` first (graft-m4a had 47 at F160 r3) and keep all of
   it. Add whichever of these are missing, together: Authz 0x12.16 (`CreateRepoWith`'s `fork_of`), Names 0x10.4
   (`NAMES_FORMAT_V4`), network 0x21.1 (`NETWORK_FORMAT`), repository 32.34 (`REPO_FORMAT_FORKS`) and 32.39
   (`REPO_FORMAT_FORK_MODE`). The same day adds AM4-WP3's Authz 0x12.17 (`code_mode`), Identity 0x14.4 and Tokens
   0x11.4 for LF-18 (lead, 2026-12-03: one edge day serves both rows; LF-18 runs after this row). Both days build from
   the main that holds am4-codemode `7af64f75`, and each is logged in `tests/am1/results/install-m4a.md`'s site-day log. 32.39 needs the network family and the forks formats first,
   and they ship in one day only because the site day before it reads all of them. The binding diff must show only
   `FORMATS_ENABLED`, and `edgever` must exit 0.
3. **Agents half**: redeploy `graft-controller` from the same main, so the `TaskBox` reads the delivery's mode, takes
   the lease with the agent token in fork mode, and opens the draft from the fork. Set the test org's `agents_workspace`
   to `fork` and install `graftyard-workspace` on `<org>-agents`.

## Lines

| Line | What runs | Pass | Fail |
| --- | --- | --- | --- |
| BF-79 a | `gh repo fork` of a base with history into another owner, 10 times | 201, `fork: true`, `parent` the base, `forks_count` +1 each; no pack copied (the fork's pack list is the network's); a fork clone matches the base | Any copy, or a count off |
| BF-79 b | Journey 2 from each fork: push to the fork, `gh pr create` to the base, a review, a required check, `gh pr merge`; one more push to the fork between plan and commit in 5 of 10 | Each merge lands at the reviewed head; the late push is not merged | A merge of the late head. **Waits for head 5** and F195's fix (branch `f195-fork-checks`, DECISIONS "`fork-merge-checks`"): the required check runs on the fork's tip after the pull request opened, which on main refuses `CheckExpected` |
| BF-79 c | A fork create whose edge is stopped after the name commits (test-faults kill `after_fork`) | `Genesis` through the finisher within `CREATE_ABORT_AFTER` | A create left without `Genesis` |
| BF-79 d | A pull request from a repository of another network | 422 | Accepted |
| LF-9 fork | `graftyard-agent` token pushes to the base and the fork; `graftyard-workspace` token pushes to the base; a third App's `graftyard_task`; a fourth repository | 100 of 100 refused each | Any accepted |
| B0-36 fork | The fork push after the task is cancelled | 100 of 100 refused | Any accepted |
| A3 fork | One issue assigned to `graftyard-agent[bot]`, end to end in fork mode: the delivery names `fork`, the fork is made, the Shared lease is on the base held by the agent token, the draft PR opens on the base from the fork, the cancel releases the lease | Each step observed; `GET .../leases` shows the lease while live and none after cancel | Any step missing |
| A3 in-repo control | The same with `agents_workspace: in_repo` | The delivery names `in_repo`; no `POST .../workspace` in the controller's log | A workspace call |
| L0-12 Graftyard-run | The lease refusal for the Graftyard-run kind (lm3-inrepo's dropped run 2), now in fork mode | As L0-12's gate | As L0-12's gate |
| F200 refusal | A base with 1,001 branches, forked by m3-fork (`fork.mjs big`) | The create commits (202) and the fork never reads 200: the finisher's `LifecycleOp::Fork` is refused past `FORK_REFS_MAX` | The fork reaches `Genesis` |

## Cost

Estimates from earlier graft-m4a rows (`tests/am3/results/lm3-inrepo.md`, `f160-row.md`, `lm3.md`), read with
`m2bcost.py`'s method on graft-m4a and the agents prefix.

| Step | Estimate |
| --- | --- |
| Site day | $0.02 to $0.08 |
| Edge day | $0.01 to $0.03 |
| Agents half | $0.30 to $0.40 |
| BF-79 a, c, d (10 forks, clones, one stopped create) | $0.10 to $0.30, shards warm about 20 min |
| BF-79 b (10 journeys, needs head 5) | $0.20 to $0.60 |
| LF-9 and B0-36 fork lines (about 500 calls) | $0.05 to $0.20 |
| A3 fork and control | $0.10 to $0.40 |
| L0-12 Graftyard-run | $0.30 to $1.00 (it stood at about $0.9 in lm3-inrepo's run 1) |
| F200 refusal (one base, 1,001 refs, no copy) | under $0.05 |
| **Total** | **$1.1 to $3.0**; **stop at $3.50**, teardown at $3.35 |

FRAME's lines also hold: each row stops at $10, and graft-m4a at $40 per UTC day. If head 5 is not merged by the GO,
run everything but BF-79 b now (about $0.9 to $2.4) and BF-79 b later with its own edge day (about $0.25 to $0.70).

## A60: the lead's ruling

- **Ruleset**: not needed for agents. `decide`'s `refuse_update` refuses an `Agent`'s update outside its task prefix
  and any tag on the fork, and only `graftyard-workspace` is installed on `<org>-agents`. A human with write on
  `<org>-agents` is unrestricted on the fork, which is the org's own choice of members.
- **`default_branch_only`**: not built. The first touch copies the base's branches and tags; above `FORK_REFS_MAX`
  (1,000) `LifecycleOp::Fork` is refused, so a base with more refs gets no workspace fork [inference, not run].
  **The lead chose (b), 2026-12-03**: the 1,000-ref refusal is the known gap OPEN-QUESTIONS F200, shown by the
  hosted line above; `default_branch_only` is built only when a customer base over 1,000 refs wants fork mode, under a
  new format the lead approves.

## Results, row `fh1` (2026-12-03)

Run on graft-m4a from main `7770fa32`, without BF-79 b (the lead's GO). Raw logs are in `tests/am3/raw/fork-fh1/`, and
the days' logs are in `tests/m4/raw/wp3/fork/fh1/`.

**Versions.**

| Piece | Version |
| --- | --- |
| Site day 1 (11:17Z), test-faults, every flag kept | sites a/b/c `1d7db36c` / `4b6433f8` / `0784e743` |
| Edge day (11:28Z), from TREE `dc80cd0c3` (`7770fa32` plus the site-day log row) | edge `319b8833`; `FORMATS_ENABLED` 47 → 55 (+18.16, 16.4, 33.1, 32.34, 32.39, 18.17, 20.4, 17.4); the binding diff showed only `FORMATS_ENABLED`; `edgever` exit 0 |
| Site day 2 (11:59Z): shard image rebuilt from `containers/git` at `7770fa32` | `graft-m4a-gitshard@sha256:6f644c54…`; sites `a294a246` / `2cf1a27e` / `a9eaf331` |
| Agents half | controller `894dc61f`; `graftyard-workspace` installed on `m3org-agents` |

Site day 2 was needed because the old shard image (`e55ab2ad`) refused a namespaced `head=`, so every fork clone
answered 503. Fork clones worked after it.

**Lines.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| Second network's root (`reader`) | PASS | `m3org/fork-fh1-x` 201 |
| BF-79 a (`forks`, set g0–g9) | **FAIL on F201 only** | 10 of 10 creates 202 with `fork: true` and parent `m3org/fork-fh1`; each fork holds the base's branches after its finish; `GET .../forks` lists all 10; no pack under any fork's network prefix; 10 of 10 clones match the base's `main` and pass fsck (after the driver's fsck-flag fix). Failed: `forks_count` 0 → 0, and a fork's `GET` reads `fork: false` with no `parent` (F201) |
| BF-79 b | not run | waits for head 5 (the lead's GO) |
| BF-79 c (`stopped`) | PASS | the create's name committed 202; `Genesis` through the finisher at 265 s |
| BF-79 d (`cross`) | **FAIL (F202)** | 5 of 5 GraphQL `createPullRequest` from another network answered 401 "Bad credentials", not 422; the edge logged `Unauthorized(NotRead(Names(NameShard(992))))`. A head in the same network (g0) gets the same 401 |
| F200 refusal (`big`, run `big2`) | PASS | base with 1,002 branches; the create committed 202; the fork read 200 with no branch for 625 s, then 404 after the finisher aborted at 642 s |
| LF-9 fork (`lf9`, run 2) | PASS on its counts; the fork count holds for F203's reason | agent → base 100/100 refused (97 rejected, 3 "agent admission full"); agent → fork 100/100 (44 rejected, 56 admission full); workspace → base 100/100 (99, 1); third-App mints 100/100 refused (93 × 422, 7 × 503). The workspace fork `m3org-agents/fork-fh1` (id 5832704) was made by the controller (201), and the task's Shared lease on the base was held by `graftyard-agent` (3801088) |
| B0-36 fork | **blocked (F203)** | not run: its first step, the workspace token's push to the fork while the task is live, is refused 401 by F203, so the after-cancel refusals would prove nothing |
| A3 fork | **blocked (F202, F203)** | not run as its own line. In lf9's task the controller made the fork and took the lease, then its draft push to the fork answered 401 (F203) and the draft failed (F202) |
| A3 in-repo control (`a3inrepo`) | PASS on the gate; one driver check false for a leftover | the delivery made no workspace call (the controller's log for task `01a23c0d…` shows no `workspace of`, against lf9's `workspace of m3org/fork-fh1: 201`); Shared lease held by `graftyard-workspace` (3866624); draft #4 on the base from `m3org/fork-fh1`; task completed; no lease after. The driver's "no workspace fork" check read 200 because lf9's fork `m3org-agents/fork-fh1` was still there |
| L0-12 Graftyard-run | **blocked (F203)** | not run: every fork push is 401 before the lease rule runs |

**F203, found in this row.** The base's leader panics answering every dependency read. `base_rows` reads
`agent_task_meta`, a metadata table, through the core tier, and `TierSql::prefix` panics in `Inner::arity`. Site a's
Workers Logs show the stack `fold_bytes` → `base_rows` → `TierSql::prefix` → `Inner::arity` on each read of
`repo:65644`. The fork leader's `/stats` read `depFails: {"repo": 39}`, and its `/deps_log` lists `repo:65644` unread on
every entry. So `Push::base` refuses `NotRead`, and the edge answers 401. See OPEN-QUESTIONS F203.

**Teardown (13:20–13:25Z).** `fork-row.sh fh1 teardown` exit 0. It deleted every fork and root of the row
(f0–f9, g0–g9, `stopped`, `m3org-agents/fork-fh1`, `m3org/fork-fh1-x`, `m3org/fork-fh1`; the `big` forks and bases
were gone already), set the org back to `in_repo`, uninstalled `graftyard-workspace` from `m3org-agents`, and revoked
m3-fork's PAT. It also deleted the agents half's container application. Afterwards there were no `TaskBox`
namespaces, 0 `graft-runners` Sandboxes, and the shard sweep found no container running (sweep exit 0).

**Cost.** By `fork-row.sh fh1 cost` from 11:17Z: graft-m4a **$2.59** after teardown. The agents prefix read $0.05 before
teardown and $0.00 after its scripts were deleted. Total about **$2.64**, under the $3.50 stop.

## Results, row `fh2` (2026-12-03)

The lead's GO: rerun on graft-m4a from main `0c8c362c`, which has F201, F202 (B0-02's `f195-fork-checks`) and F203.
BF-79 b waits for B0-02's handover and was not run. Raw logs are in `tests/am3/raw/fork-fh2/` and
`tests/am3/raw/kill-fh2/`; the days' logs are in `tests/m4/raw/wp3/fork/fh2/`.

**Insights was off for this row.** The lead chose option (a): main lacked AM4's F206 fix, and the Insights/Notify
cursor loop would skew A3 and L0-12. So the site day ran without `--insights`. It dropped `GRAFTYARD_INSIGHTS`,
`GRAFTYARD_EDGE_ORIGIN` and the `INSIGHTS_APP_KEY_A` binding, and kept the store secret
`graft-m4a-INSIGHTS_APP_KEY_A`. `deploy.mjs` sets the `global_fetch_strictly_public` flag only with `--insights`, so
the sites lost it too. The next AM4 day re-adds both; AM4 took graft-m4a back at 19:20Z.

**Versions.**

| Piece | Version |
| --- | --- |
| Site day (18:18Z), test-faults, every other live flag kept (`AGENT_CI`, `ARTIFACTS_V4`, `REUSABLE`, `SECRETS_BRANCH`, `SECRETS_WAIT`) | sites a/b/c `aa178d72` / `212797d1` / `6404679a`; shard image rebuilt from `containers/git` at `0c8c362c`, `graft-m4a-gitshard@sha256:40badd3e…` |
| Edge day (18:21Z), `ADDFMT` empty | edge `68507d95`; `FORMATS_ENABLED` 56, unchanged; the plain-var binding diff was empty; `edgever` exit 0 |
| Agents half | controller `992bbc7a`; Apps 3801088 / 3866624 as before; Release Keys entry 1452 (`agents_executor`); sandbox image `kill-fh2` |

**Lines.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| Second network's root (`reader`) | PASS | `m3org/fork-fh2-x` 201 |
| BF-79 a (`forks`, f0–f9) | **PASS** | 10 of 10 creates 202 with `fork: true` and parent `m3org/fork-fh2`; every fork holds the base's branches after its finish; `GET .../forks` lists all 10; **`forks_count` 0 → 10, and a fork's `GET` reads `fork: true` and its parent (F201 fixed hosted)**; no pack under any fork's network prefix (base network 29 packs); 10 of 10 clones match the base's `main` |
| BF-79 b | not run | waits for B0-02's handover |
| B0-36 fork | **PASS** | the workspace token's push to the fork while the task is live: accepted (F203 fixed hosted); after cancel, **100 of 100** fork pushes refused, each `push needs a live task; the token names no task` |
| A3 fork | **FAIL on F268 only** | the delivery named `fork`; the workspace fork `m3org-agents/fork-fh2` was made and is listed in the base's network; the task's Shared lease on the base was held by `graftyard-agent` (3801088); draft #2 opened on the base (F202 fixed hosted: no 401), cross-repository by GraphQL `isCrossRepository: true`, with its work branch only on the workspace fork; the task completed, and no lease was left after. Failed: REST renders draft #2's `head.repo` as `m3org/fork-fh2`, so the driver's head check reads false (F268) |
| L0-12 Graftyard-run (run 2) | **PASS** | **100 of 100** fork pushes refused, each naming `l012/<tag>/** is leased Exclusive by user 7100002`. Run 1 failed before any push: the driver asked for m3-member's Exclusive lease with no task, and the host answered 422 `An Exclusive lease needs a live task`. `fork.mjs l012` now holds it through an external task of m3-ci's, as `inrepo.mjs` does |

**F268, found in this row.** A fork pull request's REST `head` names the base. `webhooks::pull_request_simple` builds
`head` and `base` with one closure over the base repository and owner, and GraphQL `headRepository` reads null because
a pull read's directory has no head repository. See OPEN-QUESTIONS F268.

**Teardown (19:08–19:11Z).** `fork-row.sh fh2 teardown` exit 0. It deleted f0–f9, `m3org/fork-fh2-x`,
`m3org-agents/fork-fh2` and `m3org/fork-fh2`, set the org back to `in_repo`, and revoked m3-fork's PAT. The agents
half's container application and its scripts are gone. Afterwards there were no `TaskBox` namespaces, 0
`graft-runners` Sandboxes, and no shard container (sweep exit 0, shardkill deleted).

**Cost.** By `fork-row.sh fh2 cost` from 18:18Z: graft-m4a **$0.81** after teardown, the agents prefix and
`graft-runners` $0.00. That is under the $3.50 stop.
