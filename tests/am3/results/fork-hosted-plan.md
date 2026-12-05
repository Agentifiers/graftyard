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
| BF-79 b | Journey 2 from each fork: push to the fork, `gh pr create` to the base, a review, a required check, `gh pr merge`; one more push to the fork between plan and commit in 5 of 10 | Each merge lands at the reviewed head; the late push is not merged | A merge of the late head. Head 5 and F195 are on main (`0c8c362c`); its own run is planned below, "BF-79 b's row" |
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

## BF-79 b's row (planned 2026-12-03)

BF-79 b runs as its own row on graft-m4a, after head 5 (`forks-h5`) and F195 (`f195-fork-checks`) merged into main
`0c8c362c`. The fork-mode thread runs it. Built at $0 on branch `bf79b`: the test-faults merge hold and two
`fork.mjs` lines.

**The merge hold.** Nothing on main could push to the fork between a merge's plan and its commit: `gh pr merge` sends
one `mergePullRequest`, and the edge reads the fork's tip, plans, and commits inside that one request, so a push from
the driver lands before the read or after the commit, and neither is the case the gate names. The edge now takes
`x-graft-merge-hold-ms: N` with the bed token on a test-faults build (`Ctx::merge_hold_ms`, 1 ms to 60 s). It holds a
direct merge N ms after the plan, the fork-tip read and the rule facts, and before the commit, and reports the hold as
the `hold` stage of `server-timing` (`workers/edge/src/api.rs`, `commit_merge`). A product build never reads the
header, and without the bed token a test build ignores it, as `x-graft-test-retain-ms`.

**gh through a socket.** gh cannot add a header, so `j2` runs gh 2.102.1 with `http_unix_socket` naming a local socket
whose proxy forwards each request to graft-m4a-edge as it came. Only in a late cell does the proxy add the hold and the
bed token to the one `mergePullRequest`. Every other request, gh's `pr create`, `pr review`, the field queries and
`pr merge`'s own reads, reaches the edge unchanged. Checked locally with gh 2.102.1 and a stand-in edge: of the four
requests `gh pr merge` sent, only the mutation carried the hold.

**Forks.** gh names a fork's head `<owner>:<branch>`, and the edge finds it as that owner's repository of the base's
name (`fork_head_tip`), as `gh pr create` relies on GHES's one fork per owner. BF-79 a's ten forks are one owner's,
`m3-fork`, under ten names, so `j2forks` makes ten more: one per org `m3fj0` to `m3fj9` (accounts 7100030 to 7100039,
opened by the line as `openOrg` opens `m3org-agents`), each forked by m3-admin and keeping the base's name. They join
`forks.json`'s teardown through `j2forks.json`.

**Each cell** (`fork.mjs j2`, cell i on fork i, m3-admin and m3-member as the two people):
1. m3-admin pushes A to the fork's `j2-i`, then `gh pr create -H m3fj<i>:j2-i -B main`.
2. CI's `POST /statuses/A` `ci` success, then a push B to `j2-i`. The pull request now differs from what the base chain
   recorded at open, which is A. A's green `ci` also keeps `mergeStateStatus`, which reads A, from `BLOCKED`, where gh
   would stop before it sent the merge (F274).
3. m3-member's `gh pr review --approve`, then CI's `ci` success on B. The base chain does not guard B, so that status
   commits no `RequiredCheck` (F195).
4. m3-admin's `gh pr merge --merge`. The rule on `main` (`PUT .../branches/main/protection`, `ci` and one approval,
   `enforce_admins: true`) applies to the admin, so the merge is judged on B's checks. Only F195's appended
   `RequiredCheck` lets it land.
5. In cells 1, 3, 5, 7 and 9, the proxy holds the merge 30 s (`HOLD_MS`). 10 s after the mutation reached the edge
   (`PUSH_AFTER_MS`), the line pushes C to `j2-i`. The cell counts only if the push started at least 1 s after
   the edge's pre-hold stages (`server-timing` total minus `hold` and `commit`) and ended before the hold did. Otherwise it is
   reported incomplete, not passed.

Each cell records the base's main tip and its parents (A, B or C), the fork's tip, `GET /pulls/n`'s `merged`, and the
merge's entry on the base chain from the leader's test-faults `/log` (its `kinds`). Before the merge it also records
GraphQL's `headRefOid` and `mergeStateStatus`, which read what the base chain recorded at open.

| Clause | Pass | Fail |
| --- | --- | --- |
| Each merge lands at the reviewed head | 10 of 10 `gh pr merge` exit 0, `merged: true`, and main's merge commit has parent B | A merge refused, or a parent other than B |
| The late push is not merged | In each late cell whose push was inside the hold: the fork's tip is C, and main's parent is B, not C | C on main |
| F195 on the hosted chain | Each merge's entry carries `RequiredCheck` before `Merged` | A merge with no appended check, where B's check is in Metadata only |
| A metadata tier loading (`fork-merge-checks` Flip) | No merge waits on `Store` past the cell | Any 503 `Store` that holds the cell; it reopens the Flip |

The gate's "a push after the plan is not merged" holds even as GHES words it: `Merged { head }` is the pinned B, and C
stays on the fork's branch. The pull request is then merged at B, while its branch has moved on to C. GHES does the
same when the head moves after the merge's check [inference]. OPEN-QUESTIONS F274 records what gh shows for such a
pull request.

**Days.** BF-79 b needs the hold, which no live edge has. fh2 left graft-m4a on edge `68507d95` and sites
`aa178d72` / `212797d1` / `6404679a`, with shard image `40badd3e`, all from main `0c8c362c` without `bf79b`, and with
`FORMATS_ENABLED` at 56. AM4 took graft-m4a back at 19:20Z and re-adds Insights on its next day, so the row first agrees
a window with AM4 and runs no day while another row is mid-run. Then a site day and an edge day both run from the main
that holds `bf79b`:
1. **Site day**, test-faults, every live `GRAFTYARD_*` flag of site a kept as found. If AM4's day has re-added
   Insights, it passes `--insights`, which keeps `GRAFTYARD_INSIGHTS`, `GRAFTYARD_EDGE_ORIGIN`, the `INSIGHTS_APP_KEY_A`
   binding and `global_fetch_strictly_public`. The shard image is rebuilt from `containers/git` at that main (`IMGV`),
   because main's `containers/git` has changed since `0c8c362c`. `state` must show all three sites on the new script
   before the edge day.
2. **Edge day**, test-faults, the live `FORMATS_ENABLED` kept whole, and `ADDFMT=` empty, since every fork format is
   on already. The binding diff must show nothing but the new version, and `edgever` must exit 0. Both days are logged
   in `tests/am1/results/install-m4a.md`'s site-day log.
3. **No agents half.** BF-79 b uses no task, App token or controller.

**Run.**

```
source tests/am1/lf13/env-m4a.sh
TAG=fb1
bash tests/am3/hosted/fork-row.sh $TAG state
bash tests/am3/hosted/fork-row.sh $TAG site      # TREE, BUILD_LOG, IMGV
bash tests/am3/hosted/fork-row.sh $TAG state     # all three sites on the new script
bash tests/am3/hosted/fork-row.sh $TAG edge      # ADDFMT= (empty), TREE, WEB
bash tests/am3/hosted/fork-row.sh $TAG repo
bash tests/am3/hosted/fork-row.sh $TAG j2forks
bash tests/am3/hosted/fork-row.sh $TAG j2
bash tests/am3/hosted/fork-row.sh $TAG teardown
bash tests/am3/hosted/fork-row.sh $TAG cost
```

`repo` makes `m3org/fork-fb1` with history. `j2` stops at the row's spend line. Teardown deletes the base, the ten
`m3fj*` forks and the protection rule, then runs the shard sweep, which must find no container running. The sweep and
the agents prefix are read even though no agents half ran.

**Cost.** Estimated from fh1's costs, read with `m2bcost.py`'s method on graft-m4a.

| Step | Estimate |
| --- | --- |
| Site day with the shard image | $0.04 to $0.10 (fh1's two site days were about $0.06 together) |
| Edge day | $0.01 to $0.03 |
| `repo`, `j2forks` (ten forks, no clone but the line's own) | $0.05 to $0.15 |
| `j2` (ten journeys, five 30 s holds, shards warm about 25 min) | $0.20 to $0.50 |
| Teardown and sweep | under $0.02 |
| **Total** | **$0.30 to $0.80**; **stop at $1.00** (`STOP=1.00`), teardown at $0.90 |

FRAME's lines also hold: each row stops at $10, and graft-m4a at $40 per UTC day.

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
| A3 fork | **FAIL on F273 only** | the delivery named `fork`; the workspace fork `m3org-agents/fork-fh2` was made and is listed in the base's network; the task's Shared lease on the base was held by `graftyard-agent` (3801088); draft #2 opened on the base (F202 fixed hosted: no 401), cross-repository by GraphQL `isCrossRepository: true`, with its work branch only on the workspace fork; the task completed, and no lease was left after. Failed: REST renders draft #2's `head.repo` as `m3org/fork-fh2`, so the driver's head check reads false (F273) |
| L0-12 Graftyard-run (run 2) | **PASS** | **100 of 100** fork pushes refused, each naming `l012/<tag>/** is leased Exclusive by user 7100002`. Run 1 failed before any push: the driver asked for m3-member's Exclusive lease with no task, and the host answered 422 `An Exclusive lease needs a live task`. `fork.mjs l012` now holds it through an external task of m3-ci's, as `inrepo.mjs` does |

**F273, found in this row.** A fork pull request's REST `head` names the base. `webhooks::pull_request_simple` builds
`head` and `base` with one closure over the base repository and owner, and GraphQL `headRepository` reads null because
a pull read's directory has no head repository. See OPEN-QUESTIONS F273.

**Teardown (19:08–19:11Z).** `fork-row.sh fh2 teardown` exit 0. It deleted f0–f9, `m3org/fork-fh2-x`,
`m3org-agents/fork-fh2` and `m3org/fork-fh2`, set the org back to `in_repo`, and revoked m3-fork's PAT. The agents
half's container application and its scripts are gone. Afterwards there were no `TaskBox` namespaces, 0
`graft-runners` Sandboxes, and no shard container (sweep exit 0, shardkill deleted).

**Cost.** By `fork-row.sh fh2 cost` from 18:18Z: graft-m4a **$0.81** after teardown, the agents prefix and
`graft-runners` $0.00. That is under the $3.50 stop.

## Results, row `fb1` (2026-12-03)

The lead's GO: BF-79 b on graft-m4a from main `bb7d26c7`, $1.00 stop counted from graft-m4a's figure at 21:40:02Z,
**Insights on** (the lead's ruling: F206 is on main). Raw logs are in `tests/am3/raw/fork-fb1/` and
`tests/am3/raw/kill-fb1/`; the days' logs are in `tests/m4/raw/wp3/fork/fb1/`.

**Versions.**

| Piece | Version |
| --- | --- |
| Site day (21:40Z), test-faults, `--insights` (`fork-row.sh` with `INSIGHTS=1`): `GRAFTYARD_INSIGHTS=1`, `GRAFTYARD_EDGE_ORIGIN`, the `INSIGHTS_APP_KEY_A` binding and `global_fetch_strictly_public` kept; every other live flag kept (`AGENT_CI`, `ARTIFACTS_V4`, `REUSABLE`, `SECRETS_BRANCH`, `SECRETS_WAIT`); 60 bindings, names and types unchanged | sites a/b/c `3a412537` / `0fade729` / `56955547`; shard image rebuilt from `containers/git` at `bb7d26c7`, `graft-m4a-gitshard:fb1@sha256:fda8c00d…` |
| Edge day (21:47Z), `ADDFMT` empty | edge `054ea9e1`; `FORMATS_ENABLED` 56, no fork format missing; the plain-var binding diff was empty; `edgever` exit 0 |

No Insights effect on merge timing was seen: each cell's `gh pr merge` exited 0 inside its cell, and the late cells'
pre-hold stages took 1,504 to 1,869 ms. Insights was not measured apart from the rest.

**Cells.** `repo` made `m3org/fork-fb1` (`repo:65653`, main `6b361c2b`); `j2forks` made m3fj0..m3fj9/fork-fb1, each 202
with `fork: true` and the base as parent, all reaching Genesis. The rule on main answered 200. Cells 0 to 5 ran; cell 6
stopped at its fork's clone (below).

| Cell | Late | Merge | Main's parents | Fork tip | Entry, kinds | Hold (push start / end / pre-hold, ms) |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | no | exit 0, `merged: true` | `6b361c2b`, B | B | 86, `RequiredCheck, Merged` | |
| 1 | yes | exit 0, `merged: true` | `0cb2f034`, B | C | 109, `RequiredCheck, Merged` | 10,019 / 12,982 / 1,504, in hold |
| 2 | no | exit 0, `merged: true` | `61de79a9`, B | B | 132, `RequiredCheck, Merged` | |
| 3 | yes | exit 0, `merged: true` | `0b63ad02`, B | C | 155, `RequiredCheck, Merged` | 10,016 / 12,330 / 1,869, in hold |
| 4 | no | exit 0, `merged: true` | `1db96a9c`, B | B | 178, `RequiredCheck, Merged` | |
| 5 | yes | exit 0, `merged: true` | read failed: `1db96a9c`, `39a0b7a1` (cell 4's merge) | not read | 201, `RequiredCheck, Merged` | 10,021 / 13,053 / 1,506, in hold |

Before every merge GraphQL's `headRefOid` read A and `mergeStateStatus` read `UNKNOWN` (F274: what the base chain
recorded at open). Cell 5's merge committed (entry 201's branch move is `4bd6a45e` → `a3ff1a79`, and the entry's pack is
a merge commit whose second parent is cell 5's B `768935b8`), but the line's own clone of the base, fetched after it,
still read cell 4's merge, and the fork's tip was not read: the network's shards were already failing (below).

**Verdicts.**

| Clause | Verdict | Numbers |
| --- | --- | --- |
| Each merge lands at the reviewed head | **incomplete**, 6 of 6 run pass | cells 0 to 5 exit 0 and `merged: true`; parent B in cells 0 to 4 by clone, in cell 5 by the log's pack; cells 6 to 9 not run |
| The late push is not merged | **incomplete**, 3 of 3 run pass | cells 1, 3, 5 pushed C inside the hold (server-timing); fork tip C and main's parent B in cells 1 and 3; cell 5's parent B from the log's pack, its fork tip not read; late cells 7 and 9 not run |
| F195 on the hosted chain | **PASS on 6 of 6 run** | each merge entry is `RequiredCheck, Merged`, the check before the merge |
| A metadata tier loading | PASS on the cells run | no merge waited on `Store` |

**The blocker, F282.** From 21:57:32Z every clone in network 65653, the base's and each fork's, answered 503
`repo:65653: N packs of entries 51..=… have bases no pack provides`. Site 2's shard catch-up failed first on
`1 packs of entries 165..=181`, dropping its cursor; each rehydrate after it, on all three sites, failed in its tail with
5 and then 6 packs from entry 51 (the chain's `Promoted` entry) through 209. Decoded from a follower's test-faults
`/log`, each merge entry's inline pack is the merge commit and two trees, thin against the fork's head B, which only the
fork's chain carries. Cell 6's line cloned `m3fj6/fork-fb1` and got 503 eleven times, and `j2` exited 1. The group was
then leaderless: three followers at term 2, commit and applied 209. Why the shard lacked the forks' objects is not
measured. See OPEN-QUESTIONS F282.

**Teardown (22:18–22:22Z).** `fork-row.sh fb1 teardown` exit 0: it deleted m3fj0..m3fj9/fork-fb1 and `m3org/fork-fb1`
(each 204; the rule went with the base), set the org back to `in_repo`, and shredded the row's token files. The sweep
found no shard container (sweep exit 0, shardkill deleted); no `TaskBox` namespace, 0 `graft-runners` Sandboxes, and at
22:22Z graft-m4a had 0 containers running.

**Cost.** By `fork-row.sh fb1 cost` from 21:40:02Z: graft-m4a **$0.34** after teardown, the agents prefix and
`graft-runners` $0.00. That is under the $1.00 stop.

## BF-79 b's rerun, row `fb2` (planned 2026-12-03)

The lead's ruling on fb1: cells 0 to 5 and F195's order count as hosted evidence, and BF-79 b stays open on cells 6
to 9 until F282 is fixed. F282 is fixed on branch `f282-fork-merge-bases` (`decisions/DECISIONS.md`,
`fork-merge-head`, amendment): a fork merge's pack carries the fork head's objects the base lacks, and a tail that
answers `Unresolved` loads the network's other chains first and tries once more. fb2 runs once that branch merges and
LM-1's LF-19 hands graft-m4a back, from the merged main, and the lead sees this plan with that head first.

**Days.** Both from the merged main, as fb1's: a **site day** with test-faults and `--insights` (`INSIGHTS=1`), every
other live `GRAFTYARD_*` flag kept, and the **shard image rebuilt** from `containers/git` (`IMGV=fb2`), since the
container's `/merge` takes `fork=1` now; an **edge day** with `ADDFMT=` empty. No new format or wire number. `state`
must show all three sites on the new script before the edge day.

**Cells.** A new base `m3org/fork-fb2` and ten new forks (`j2forks`, orgs m3fj0..m3fj9), then all ten cells of `j2`:
fb1's base and forks are deleted, and cells 6 to 9 need cells 0 to 5's merges on main before them to stand where fb1's
stood. The gate is fb1's table (each merge at B; each late push inside the hold and not merged; `RequiredCheck` before
`Merged`; no `Store` wait), with two lines added for F282:

| Clause | Pass | Fail |
| --- | --- | --- |
| A fork merge's pack loads without the fork (F282) | After the ten merges, `fork-row.sh fb2 teardown` deletes the forks first; then a shard container of each site is stopped (shardkill) and `m3org/fork-fb2` is cloned from each site, each clone 200 with main at cell 9's merge and `git fsck --connectivity-only` clean | Any 503 "have bases no pack provides", or a clone missing an object |
| A leader returns after a request (F282's note) | After the last cell's request, each member of the base's group read with `/status`: one leader within 60 s of a request | No leader 60 s after a request |

The F282 clause needs the base kept past the forks' deletion, so `teardown` runs in two steps: the forks, the clause,
then the base and the sweep. Cells 0 to 5 run again because the row needs a base whose history holds them; they are
reported, and fb1's stand.

**Cost.** fb1 cost $0.34 for six cells, a site day with the image and an edge day. Ten cells, the image and the
clone-per-site check: **$0.40 to $0.70**, **stop at $1.00** (`STOP=1.00`), teardown at $0.90, counted from
graft-m4a's figure at the site day.

## Results, row `fb2` (2026-12-04)

The lead's GO: BF-79 b's rerun on graft-m4a from main `1243da90` (the F282 fix `fc2f586b` and the backstop count),
after LM-1's LF-19 handed graft-m4a back at 02:42Z (graft-m4a's day at $1.19, 0 containers, no agents scripts, apps or
`TaskBox` namespace). $1.00 stop counted from graft-m4a's figure at 02:47:51Z, **Insights on**. Raw logs are in
`tests/am3/raw/fork-fb2/` and `tests/am3/raw/kill-fb2/`; the days' logs are in `tests/m4/raw/wp3/fork/fb2/`.

**Versions.**

| Piece | Version |
| --- | --- |
| Site day (02:47–02:49Z), test-faults, `--insights` (`INSIGHTS=1`): `GRAFTYARD_INSIGHTS`, `GRAFTYARD_EDGE_ORIGIN` and the `INSIGHTS_APP_KEY_A` binding kept; every other live flag kept (`AGENT_CI`, `ARTIFACTS_V4`, `REPO_AUDIT`, `REUSABLE`, `SECRETS_BRANCH`, `SECRETS_WAIT`), read back on all three sites after | sites a/b/c `f2ffbc9d` / `828c6cb4` / `f327032e`; shard image `graft-m4a-gitshard:fb2@sha256:ab9b3658…`, built from `containers/git` at `1243da90` (unchanged since `fc2f586b`, so it carries `fork=1` on `/merge`) |
| Edge day (02:52–02:56Z), `ADDFMT` empty | edge `ec060f16`; `FORMATS_ENABLED` 59, no fork format missing; the plain-var binding diff was empty; `edgever` exit 0 |

**Cells.** `repo` made `m3org/fork-fb2` (`repo:65657`, main `341f5798`, 5 branches; the step was cut by a caller
timeout after the push, and its last part, the workspace org's installation, ran again on its own and exited 0).
`j2forks` made m3fj0..m3fj9/fork-fb2, each 202 with `fork: true` and the base as parent, each holding the base's
branches after its finish. The rule on main answered 200. All ten cells ran (`j2` exit 0, `VERDICT j2 PASS`).

| Cell | Late | Merge | Main's parents | Fork tip | Entry, kinds | Hold (push start / end / pre-hold, ms) |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | no | exit 0, `merged: true` | `341f5798`, B | B | 98, `RequiredCheck, Merged` | |
| 1 | yes | exit 0, `merged: true` | `cd56b2b6`, B | C | 122, `RequiredCheck, Merged` | 10,021 / 12,935 / 1,051, in hold |
| 2 | no | exit 0, `merged: true` | `892a3faa`, B | B | 147, `RequiredCheck, Merged` | |
| 3 | yes | exit 0, `merged: true` | `905ec8e0`, B | C | 171, `RequiredCheck, Merged` | 10,018 / 13,778 / 1,627, in hold |
| 4 | no | exit 0, `merged: true` | `8c3ea7ed`, B | B | 195, `RequiredCheck, Merged` | |
| 5 | yes | exit 0, `merged: true` | `73420015`, B | C | 219, `RequiredCheck, Merged` | 10,020 / 13,044 / 1,824, in hold |
| 6 | no | exit 0, `merged: true` | `ed9b0fe1`, B | B | 243, `RequiredCheck, Merged` | |
| 7 | yes | exit 0, `merged: true` | `865c4ebb`, B | C | 267, `RequiredCheck, Merged` | 10,027 / 14,166 / 1,754, in hold |
| 8 | no | exit 0, `merged: true` | `62041feb`, B | B | 291, `RequiredCheck, Merged` | |
| 9 | yes | exit 0, `merged: true` | `cf35a81e`, B | C | 315, `RequiredCheck, Merged` | 10,025 / 12,917 / 1,671, in hold |

As in fb1, GraphQL's `headRefOid` read A and `mergeStateStatus` read `UNKNOWN` before every merge (F274).

**F282's clause.** `forksgone` deleted m3fj0..m3fj9/fork-fb2 (each 204). `shardstop` stopped the network's shard
containers (`git#2#net:65657` and `git#1#net:65657`, each 200; sweep: no shard container running). `siteclones`
then cloned `m3org/fork-fb2` pinned to each site's shard (`x-graft-shard` with the bed token), so each shard loaded the
network from nothing with no fork chain left. Its first run read the expected main from `GET /branches/main`, which the
edge does not serve (404), so every check compared against null and failed while each clone itself matched; the line
now reads `GET /git/ref/heads/main`. After a second `shardstop` (one container, 200), the rerun passed. The first
run's records are kept as `siteclones-1.*`.

| Site | Clone | Tries | Main | Second parent = cell 9's B `ae748a6d` | fsck | "have bases" |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | 200 | 1 | `e9746d07` = `git/ref/heads/main` | yes | clean | none |
| 1 | 200 | 1 | `e9746d07` | yes | clean | none |
| 2 | 200 | 2 | `e9746d07` | yes | clean | none |

`bslog` read Workers Logs on all three sites from 02:47:51Z to 03:18:56Z for net 65657: **193** "shard catch-up
stored" lines and **17** "shard rehydrate" lines, every one `"backstop":0`; **0** lines without the count, **0** "have
bases no pack provides" lines, **0** windows still full at 1 s.

**Leader.** `leader` read `/status` on each member after a repository GET: site 0 leader, sites 1 and 2 followers,
all at term 2, **808 ms** after the request.

**Verdicts.**

| Clause | Verdict | Numbers |
| --- | --- | --- |
| Each merge lands at the reviewed head | **PASS**, 10 of 10 | each `gh pr merge` exit 0 and `merged: true`; main's merge has parent B in every cell |
| The late push is not merged | **PASS**, 5 of 5 | cells 1, 3, 5, 7, 9 pushed C inside the 30 s hold (pre-hold 1,051 to 1,824 ms); fork tip C, main's parent B |
| F195 on the hosted chain | **PASS**, 10 of 10 | each merge entry is `RequiredCheck, Merged` |
| No `Store` wait | not measured apart, as in fb1 | every merge exited 0 inside its cell; the line has no `Store` probe |
| A fork merge's pack loads without the fork (F282) | **PASS** | forks deleted and shards stopped; three per-site clones 200 at `e9746d07` with parent B, fsck clean; 0 bases lines; 193 + 17 lines, all `"backstop":0`, no full window |
| A leader returns after a request (F282's note) | **PASS** | one leader (site 0, term 2) 808 ms after a request |

**Teardown (03:22–03:25Z).** `fork-row.sh fb2 teardown` exit 0: the forks were already gone (404), `m3org/fork-fb2`
was deleted (204; the rule went with it), the org was set back to `in_repo`, and the row's token files were shredded.
Runner account: only `graft-runners`, no `graft-agents-m4a-` secrets, buckets or container apps, no `TaskBox`
namespace, 0 `graft-runners` Sandboxes. The sweeps found no shard container (sweep exit 0, shardkill deleted), and at
03:25Z graft-m4a had 0 containers running.

**Cost.** By `fork-row.sh fb2 cost` from 02:47:51Z: graft-m4a **$0.32** after teardown, the agents prefix and
`graft-runners` $0.00. That is under the $1.00 stop and inside the $0.40 to $0.70 plan less the image build, which
ran before the window.

## Fork mode's last lines, row `fh3` (planned 2026-12-04)

The lead's ruling after fb2: BF-79 d and A3 fork each failed hosted (fh1 on F202, fh2 on F273) and their fixes are
proven only natively, so fork mode's package closes on a hosted pass of both. GO on graft-m4a once WP3's BF-9 stand-in
hands it back, from main `eff267ff`. F274 stays open (ruled 2026-12-03); slice 2's takedown and purge refusal stay a
later lead call.

**Days.** A **site day** from `4d783748` with test-faults and `--insights` (`INSIGHTS=1`), every other live flag kept,
and the **shard image rebuilt** (`graft-m4a-gitshard:fh3`), because `containers/git` changed after `1243da90` (M7-WP14's
caps, `93bdc4a4`). An **edge day** with `ADDFMT=` empty.

**Lines, in order.** `repo` (base `m3org/fork-fh3`), `reader` (the second network's root `m3org/fork-fh3-x`), `cross`,
then `agents` (the agents half, up only for A3), `a3inrepo` (the control), `a3`, then `teardown`, which removes the
agents half, and `cost`.

| Line | Pass | Fail |
| --- | --- | --- |
| BF-79 d (`cross`) | 5 of 5 GraphQL `createPullRequest` with `headRepositoryId` of `m3org/fork-fh3-x` answer `UNPROCESSABLE` naming the network (F202's `Invalid`, GraphQL's 422) | Any opened, a 401, or any other refusal |
| A3 fork (`a3`) | The delivery names `fork`; the workspace fork `m3org-agents/fork-fh3` exists in the base's network; the task's Shared lease on the base is held by `graftyard-agent`; the draft on the base names `m3org-agents/fork-fh3` as its head on REST (`head.repo`) and on GraphQL (`headRepository`, `headRepositoryOwner`, `isCrossRepository: true`) (F273); the task completes and leaves no lease | Any step missing, or a head that names the base |
| A3 in-repo control (`a3inrepo`) | The delivery names `in_repo`; the lease is held by `graftyard-workspace`; the draft's head is the base on both surfaces, `isCrossRepository: false`; no workspace fork | A workspace call or fork |

**Cost.** fh2 spent $0.33 up to A3, including both days and the agents half, and $0.81 in all, with ten forks and
L0-12. fh3 adds the image push and runs no forks or L0-12: **$0.40 to $0.80**, **stop at $1.50** (`STOP=1.50`),
teardown at $1.35, counted from graft-m4a's figure at the site day.

## Results, row `fh3` (2026-12-04)

The lead's GO: from main `eff267ff` (fork-fh3 rebased on it), after BF-9's stand-in handed graft-m4a back at 04:23:23Z.
F297 (`tests/fanout/live.sh`) reached main at `26341f12` after the site day had started, so the days ran from
`eff267ff` under the lead's two conditions instead. $1.50 stop from graft-m4a's figure at 04:42:05Z. Raw logs are in
`tests/am3/raw/fork-fh3/` and `tests/am3/raw/kill-fh3/`; the days' logs are in `tests/m4/raw/wp3/fork/fh3/`.

**Versions and the lead's conditions.**

| Piece | Version | Condition |
| --- | --- | --- |
| Site day (04:42–04:43Z), test-faults, `--insights`, every live flag kept | sites a/b/c `48065420` / `d438d597` / `32462f02`; shard image `graft-m4a-gitshard:fh3@sha256:7efb8455…` (`containers/git` at `4d783748`, unchanged to `eff267ff`) | Before: site a's deployed `f2ffbc9d` and its `/settings` hold the same plain-text vars, by name and hash (diff empty). After: each site's new version equals its `/settings` |
| Edge day (04:45–04:48Z), `ADDFMT` empty | edge `d5d9a249`, `FORMATS_ENABLED` 59, no fork format missing, `edgever` exit 0 | Before: the four vars the day copies (`FORMATS_ENABLED`, `RUN_SERVICE_PUBLIC`, `GRAFTYARD_CACHE_LIMIT`, `GRAFTYARD_ARTIFACTS`) are byte-identical in `ec060f16` and `/settings`; `/settings` alone held `GRAFTYARD_CELL`, `GRAFTYARD_CELLS` and `RATE_LIMITS`. After: `d5d9a249`'s `resources.bindings` hold none of `GRAFTYARD_CELL`, `GRAFTYARD_CELLS`, `RATE_LIMITS`, `RING_KEY`, and `/settings` now equals the version. The day's binding diff shows the three plain vars dropping: BF-9's leftovers in `/settings` going away |
| Agents half (04:52–04:56Z), the kill row's steps under `fh3` | controller `9a930b4f`, front `da3fda4c`; then with both key slots (05:10–05:14Z): controller `c525742a`, front `ed0e9cd3` | |

**Lines.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| BF-79 d (`cross`) | **PASS** | 5 of 5 GraphQL `createPullRequest` with `headRepositoryId` of `m3org/fork-fh3-x` answered `UNPROCESSABLE: the head repository is not in the base repository's network` (F202 fixed hosted; fh1 had 401) |
| A3 in-repo control (`a3inrepo`) | **PASS** | the controller created the task from #1 (201); Shared lease held by `graftyard-workspace` (3866624); draft #2 with REST `head.repo` `m3org/fork-fh3` and GraphQL `headRepository` `m3org/fork-fh3`, owner `m3org`, `isCrossRepository: false`; the task completed, no lease after, no workspace fork (404) |
| A3 fork (`a3`) | **not met: blocked, not a product verdict** | three runs, none reached the controller's create (below) |

**A3 fork's three runs.**

1. 04:59Z, issue #3: the controller had just read LF-19's `Rotate` of `AgentsAppKey` and `WorkspaceAppKey` to slot 1
   from the front's pointer (`App key slots KeySlots { agent: 0, workspace: 0 } -> KeySlots { agent: 1, workspace: 1 }`
   at 04:59:07Z), and the assignment delivery threw `no AGENT App key bound for slot AGENT_APP_KEY_1` (hookseq attempt
   500). The kill row binds slot A only, and LF-19's teardown deleted the B secrets. The control passed at 04:57Z,
   before that read.
2. The lead's option (a) (05:08–05:14Z): `graftyard agents rotate` for both Apps staged `AGENTS_APP_KEY_B` and
   `WORKSPACE_APP_KEY_B`; both `PutApp`s committed on `authz:1` (`ok`); front, taskbox and controller redeployed with
   slots A and B bound (`AGENT_APP_KEY_1 -> AGENTS_APP_KEY_B`, `WORKSPACE_APP_KEY_1 -> WORKSPACE_APP_KEY_B`). No Release
   entry was signed. Which slot a delivery signed with was **not confirmed** before the rerun: a signed ping through the
   front answered 202, but a ping reads no slot and the controller logged none. Run 2 (05:18Z, #4): no delivery reached
   the front. The rotate's `PutApp` lists both keys with `webhook: null` and no secret, and `app_targets` skips an App
   with no webhook, so the App had no hook target from that commit until the hook step set it again
   (`graftyard agents rotate` says so: "the PutApp carries no webhook secret ... until the Rotate's last step sets it
   again"). LF-19's row set it again through its `Rotate`; option (a) signs no `Rotate`.
3. The kill row's `hook` step at 05:23:43Z set the webhook again (`/hookget`: URL the front's, secret set, a signed
   ping 202). Run 3 (05:24Z, #5): again no delivery reached the front in 8 minutes, and no site logged a `hookseq`
   attempt for hook -3801088 after 05:00Z. Why is not traced. Per the lead's rule, the row stopped (option (c)).

**Left on graft-m4a for LM-1's rerun.** The Release view is unchanged by fh3: `AgentsAppKey` and `WorkspaceAppKey` at
slot 1 (LF-19), `ControllerPointer` pinned to LF-19's `1b3c315d` (the front logged its mismatch ALARM against
`9a930b4f`; it did not block). The App records on `authz:1` are fh3's `PutApp`s: graftyard-agent (3801088) and
graftyard-workspace (3866624) each list two public keys (A and B); graftyard-agent's webhook was set again by the
`hook` step to the now-deleted `graft-agents-m4a-front` with a secret. The B private keys are deleted with every other
`graft-agents-m4a-` secret. A new agents half needs both slots bound and graftyard-agent's webhook set again.

**Teardown (05:35–05:38Z).** `fork-row.sh fh3 teardown` exit 0: `m3org/fork-fh3` and `m3org/fork-fh3-x` deleted
(204), the org back to `in_repo`, m3-fork's PAT revoked, the row's token files shredded. Runner account: only
`graft-runners`, no `graft-agents-m4a-` secrets (A and B), buckets or container apps (the taskbox app deleted), no
`TaskBox` namespace, 0 Sandboxes. No shard container (sweep exit 0, shardkill deleted). At 05:38Z graft-m4a had 0
containers running.

**Cost.** By `fork-row.sh fh3 cost` from 04:42:05Z: graft-m4a **$0.57** after teardown, the agents prefix and
`graft-runners` $0.00. Under the $1.50 stop.

## A3 fork's trace after fh3 (2026-12-04, $0)

The lead's hypothesis: fh3's sites ran `eff267ff`, which lacks F287's fix (`90ccdcdc`). There `cached_apps` serves the
owner's App rows the isolate holds and only refreshes them beside the round, so rows read while graftyard-agent's
`webhook` was null (after the rotate `PutApp`) kept `app_targets` skipping the App after the 05:23:43Z `PATCH`.

**Against fh3's logs (Workers Logs, sites a, b, c, 04:55 to 05:36Z).** Repository 65658's leader and its consumer were
site a's member `43a5cc11`; m3org's `HookSequencer` was site a's `d961f65d`; `authz:1` was site a's `56454535`.

| Time (Z) | What | Source |
| --- | --- | --- |
| 04:57:40 to 04:59:42 | hookseq attempts to hook -3801088 (graftyard-agent): 201/202 for the control's deliveries | `hookseq … hook -3801088 attempt` lines |
| 04:59:43 | run 1's assignment: attempt 500, `no AGENT App key bound for slot AGENT_APP_KEY_1` | hookseq; the controller |
| 05:13:01, 05:13:03 | the two rotate `PutApp`s commit on `authz:1` (`webhook: null`, no secret) | `56454535` `/commit`; `slotb-rotate.log` |
| 05:18:19 to 05:19:22 | run 2's issue and assignment rendered and recorded (`/hookseq/record`), with no attempt to -3801088 | `43a5cc11`, `d961f65d` |
| 05:23:35 to 05:23:52 | `PATCH /app/hook/config` (the hook step) commits `SetAppHook` | edge log; `/hookget` reads URL and secret set |
| 05:24:45.40, 05:24:47.16 | run 3's issue #5 and its assignment commit on `repo:65658` | `43a5cc11` `/commit` |
| 05:24:45.6 to 05:24:51 | both rendered and recorded on the store, with no attempt to -3801088 | `d961f65d` `/hookseq/record` |
| after 05:00 | no `hookseq … hook -3801088 attempt` line on any site, and no `webhooks apps of …` error on any site in the whole window (no failed or slow refresh was logged) | all three sites |

So both of run 3's entries were recorded without graftyard-agent as a target, with the owner's rows in that isolate
since before the `PATCH`. On `eff267ff` the round takes the held rows whatever their age; a stale hold starts one
refresh beside the round, and a round that finds it still running takes the held rows again. A refresh that
finished by 05:24:47 would have served the assignment. That it had not is the one inference: a refresh's success
logs nothing, and a refresh's start logs nothing, so its timing is not in the logs. Nothing else in the window
explains the skip: the hook target was set (`/hookget`), the store took both records, and no store or consumer
error was logged.

**Natively (scratch test on main `12fce469`, deleted after).** With graftyard-agent's installation on m3org and its
record: rows with `webhook: null` give no target, the same rows with the webhook set give one (`OwnerApps::targets`).
With fh3's times, main's `rows_serve` refuses rows read at 05:18:50 for both 05:24:45.40 and 05:24:47.16, and
`rows_cover` with rows read 300 ms after the issue stops before the assignment, so it waits for rows read after it.
On `eff267ff` there is no such check: `cached_apps` returns the held rows for any entry. Test passed; F287's own test
and plant428 cover the same rule. No bed run: a bed reproduction would need the agents half's front and the App's
`PATCH` in local workerd, which no bed has; the native check plus the code read settle the rule, and the hosted run is
the test of the failing case.

**Verdict.** Supported, with the refresh timing inferred. Main's F287 fix makes a round read the rows again for an
entry newer than them, so on main the first entry after the `PATCH` reaches the App.

**Row `fh4` (planned).** A3 fork alone, on graft-m4a from main, after LM-1's c6/c7 rerun. LM-1's rerun brings up an
agents half with both key slots bound and graftyard-agent's hook set; fh4 runs on it before LM-1's teardown if LM-1
can hold it, else brings its own (fork-row's `agents` with both slots and the `hook` step, as fh3's option (a) did, then
the hook step last). No site or edge day if LM-1's days already run main with F287; else one site day from main.
Pass: fh3's A3 fork clauses (the delivery names `fork`, the workspace fork in the network, the Shared lease held by
graftyard-agent, the draft's head the fork on REST and GraphQL, the task completes, no lease after). **Stop at $1.00**,
teardown at $0.90, counted from graft-m4a's figure at fh4's start. Needs the lead's GO.

## Results, row `fh4` (2026-12-04)

The lead's GO: A3 fork alone on graft-m4a, after LM-1's LF-19 r2 tore its agents half down (07:44Z). The lead raised
the stop to **$2.00** from graft-m4a's $3.23 at 07:47Z (kill at $5.23, teardown at $5.13), since fh4 brought its own
agents half. Driver from main `e3d568cb`. Raw logs are in `tests/am3/raw/fork-fh4/` and `tests/am3/raw/kill-fh4/`.

**Versions and the lead's condition.** No site or edge day. The deployed sites carry no commit (each version's
`annotations` is null, source wrangler), so the check is by bytes: sites a/b/c `9ea179ed` / `924c0a21` / `27a8f0d6` hold
one wasm (`content/v2`, sha256 `8c879c93…0330f`), and `worker-build --release --features test-faults` from main
`12fce469`, which contains `90ccdcdc` (F287), builds the same sha256. Edge `79d8ccd6` (59 formats, no fork format
missing).

| Piece | Version | Condition |
| --- | --- | --- |
| Agents half (07:58–08:02Z): the kill row's `init register keys infra`, then `graftyard agents rotate` for both Apps (slot B staged) and both rotate `PutApp`s committed on `authz:1` (`ok`), taskbox, controller, front and taskbox again with slots A and B, `probe-deploy install hook` last | controller `247bf78f`, front `f9ba5b91` | Both bind `AGENT_APP_KEY_1 -> AGENTS_APP_KEY_B` (controller also `WORKSPACE_APP_KEY_1 -> WORKSPACE_APP_KEY_B`), `slots.log`; `/hook` answered the front's URL with secret `********`, signed ping 202 |

**Line.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| A3 fork (`a3`) | **FAIL: the task never ends; held by the view's stale `ControllerPointer`** | Six of the eight clauses pass; the task completes and no lease after fail (below) |

Timeline (Cloudflare's clock, controller log `a3-controller.jsonl`; the driver's own lines in `a3.log`):

| Time (Z) | What |
| --- | --- |
| 08:04:54 | org mode `in_repo` → `fork` (200), 45 s wait for the directory |
| 08:05:56 | `create from m3org/fork-fh4#1: 201`: the assignment delivery reached the controller (fh3's three runs never did) |
| 08:06:07 | `workspace of m3org/fork-fh4: 201 "m3org-agents/fork-fh4"`: the delivery's mode is `fork` (`workspace_target`, not the in-repo path) |
| 08:06:15 | Sandbox `-1` started from the base |
| 08:06:27 | `WORKSPACE access_tokens: 422 "graftyard_task names no task of this repository"`, then `open: no workspace token`; five `refused ReceivePackBase` 08:06:42–08:06:54 |
| 08:07:00 | Sandbox `-2` started from the base |
| 08:07:06 | `lease: 201`; the driver read the Shared lease held by graftyard-agent (3801088) |
| 08:07:09 | the workspace fork `m3org-agents/fork-fh4` (200, parent `m3org/fork-fh4`) in the base's `forks` list; `draft push 23f2edab…: 200 ok true` |
| 08:07:14 | `draft: 200 Some(2)`; draft #2, REST `head.repo` `m3org-agents/fork-fh4`; GraphQL `headRepository` `m3org-agents/fork-fh4`, owner `m3org-agents`, `isCrossRepository: true` |
| 08:07:15.8 | the front: `ALARM graft-agents-front: graft-controller pinned to 31bb9bcb-… answered from 247bf78f-…` |
| 08:07:45.9 | the box's first heartbeat after the draft: `alarm: Stop, hold Some(("31bb9bcb-…", …))`; `App key slots {0,0} -> {1,1}` |
| 08:07:47 | `refused late traffic from …-2` |
| 08:19:17 | the driver's 12-minute wait for a final state ended: `end: null`, the task's lease still held |

**Cause [measured].** The Release view's `ControllerPointer` is pinned to `31bb9bcb`, LF-19 r2's c1 controller
version, committed by r2's cell 7 undo (index 1527), and that script was deleted by r2's teardown. A pin stays until the
next `ControllerRoll` (`crates/release/src/group.rs`, `Pointers`), and no entry after r2 rolled the controller (the view
at 08:21Z: count 631, `current: null`). The box's alarm reads the front's caught-up pointer, and any pointer to a
version other than the box's (`247bf78f`) holds it (`TaskBox::held_for`, `crates/git/src/taskbox.rs`): the Sandbox is
destroyed and its reports are late until the pointer clears or `HOLD_MAX` (60 min) fails the task. No controller
deployed outside a Release entry can run a box to its end on this view. fh3 ran under the same kind of pin
(`1b3c315d`), but its A3 fork never reached a task, so the hold did not show; its in-repo control passed at 04:57Z, before
LF-19's pin. This is not fh3's symptom: the delivery reached the controller, so the refresh log line the lead asked for
on a repeat of "no hookseq attempt" was not added.

**Second observation [measured, not the cause].** Sandbox `-1`'s workspace token was refused 422 ("graftyard_task names
no task of this repository") and its pushes went to the base (`ReceivePackBase`, 5 refusals); Sandbox `-2` started 45 s
later from the base and its draft push reached the fork. Why the first token request named no task of the fork is not
traced.

**To pass A3 fork on graft-m4a** the pin must clear: a signed `ControllerRoll` to a release whose controller is the
agents half's (`lf7-day.sh roll`, as LF-19's N did), which moves the view and the agents `graft-ops`, or an install
where the view holds no pin. Either is a Release entry, which no fh row has signed; the lead decides. Filed as F304.

**Teardown (08:24–08:27Z).** `fork-row.sh fh4 teardown` exit 0: the box namespace (1 object, the held task) and
OrgSlots deleted with the controller, 0 box alarm lines in the 60 s before; `m3org/fork-fh4` and `m3org-agents/fork-fh4`
deleted (204), org back to `in_repo`; runner account only `graft-runners`, no `graft-agents-m4a-` secrets (A and B),
buckets or container apps; 0 Sandboxes; sweep exit 0, shardkill deleted. At 08:33Z graft-m4a had 0 containers running.

**Cost.** By `fork-row.sh fh4 cost` from 07:54:02Z: graft-m4a **$0.23**, the agents prefix and `graft-runners` $0.00.
graft-m4a's day total by `acctcost.py` (prefix graft-m4a) is $3.47, under the $5.13 teardown line.

**Left on graft-m4a.** The Release view is unchanged by fh4: `AgentsAppKey` and `WorkspaceAppKey` at slot 1,
`ControllerPointer` pinned to `31bb9bcb` (deleted). fh4's `Keys` entry (index 1532, its agents executor key) is the
view's last. Both Apps on `authz:1` list keys A and B from fh4's `PutApp`s, whose B private keys are deleted;
graftyard-agent's webhook points at the deleted front.

## A3 fork's Sandbox -1 after fh4 (2026-12-04, $0)

The lead asked why fh4's first Sandbox got a 422 workspace token and pushed to the base. Filed as **F305**
(`decisions/OPEN-QUESTIONS.md`), a product bug in the edge.

**What happened [measured, Workers Logs].**

| Time (Z) | Where | What |
| --- | --- | --- |
| 08:06:07.6 | controller | `workspace of m3org/fork-fh4: 201 "m3org-agents/fork-fh4"`: the fork (repo 5832706) is created |
| 08:06:15.4 | controller | Sandbox `-1` started |
| 08:06:19–20 | sites a, b, c | the fork's three members built (`b2e35592`, `4130b50a`, `8d5e66f1`), then joins 08:06:25–33, a `/suspect` 08:06:27, snapshot alarms of 864 ms and 5,067 ms on site b's member 08:06:30–35 |
| 08:06:27.5, 08:06:28.1 | edge | `POST /app/installations/7190005/access_tokens` (graftyard-workspace on m3org-agents): **422** after 8.5 s and 11.6 s of wall time |
| 08:06:27.4, 08:06:28.1 | controller | `WORKSPACE access_tokens: 422 "graftyard_task names no task of this repository"`, `open: no workspace token` |
| 08:06:42–54 | controller | five `refused ReceivePackBase` from Sandbox `-1`: the harness pushes to the base |
| 08:07:00.5 | controller | Sandbox `-2` started (the open step failed, so the box started again) |
| 08:07:03.1 | edge | the same token request: **201** in 2.6 s; `-2`'s draft push reached the fork at 08:07:09 |

**Cause.** `task_claim` (`workers/edge/src/api.rs`) checks a token whose first repository is a workspace fork against
the base only when `workspace_base` names the base. `workspace_base` returns `None` for any failed read (`repo_by_id`
of the fork, its `access` rows, either `repo_named`), the same as for a repository that is not a fork. `task_claim`
then takes the fork's own id as the task's repository, finds no task there, and `token_task` answers `NoTask`: a 422,
which tells the client the request is wrong. The fork's group was still forming, so a read failed [inference: the edge
logs nothing on this path, and the 8.5 to 11.6 s wall times fit reads that timed out]. The harness's `ls-remote` of
the fork goes through the box, which needs that token, so it fell back to the base [inference from `harness.py`].

**Fix proposed, not made.** `workspace_base` tells "not a workspace fork" from "could not read", and `task_claim`
answers a failed read with its existing 503 "retry". The box already retries a token at each alarm. A code change
under `workers/edge/` needs edgeboot and an edge day, so it waits for the lead's ruling.

## Row `fh5` (planned 2026-12-04)

A3 fork alone, on graft-m4a after WP3's F284, from main at the time of the run (with F299's pointer re-arm,
`7beb1de9`). The lead's ruling: fh5 signs its own `ControllerRoll`, so no earlier row's pin holds the box (F304), and
it is also F299's hosted proof. **Stop at $1.50**, counted from graft-m4a's day total at fh5's start. No site or edge
day if the deployed sites' wasm still equals a test-faults build of main's `workers/site` (as fh4 checked); else one
site day from main.

**Days (2026-12-04, after F305 merged).** The lead: deploy fh5's edge from main, so it ships F305. Main `dd30f022`'s
test-faults site build is sha256 `c5020200…` and the deployed sites' wasm is `8c879c93…` (main `12fce469`), so fh5
runs a site day from main first (test-faults, `--insights`, every live flag kept, the shard image unchanged since
`4d783748`), then an edge day from main with `ADDFMT` empty (every live var kept), so the trees do not mix. The F297
condition holds before each: the copied vars match the deployed version. The lead: build web, site and CLI from main's
head when graft-m4a frees, not `dd30f022`, so the sites carry F276's named-stream fix and the edge F291 too; the
day replaces whatever build WP3's F284 left on the sites.

Steps (`fork-row.sh fh5 <step>`):

0. `site`, `edge` (`ADDFMT=`), and `state`: all three sites and the edge on the new versions.
1. `agents2`: the agents half as LF-19 r2's, for `m3org/fork-fh5`: slot B staged and both rotate `PutApp`s committed,
   every script bound to slots A and B, the agents graft-ops with its cron, `hook` last, then c1 (this checkout's
   TaskBox controller, signed with the release key, `formats.txt` from `r9`) uploaded to the agents bucket.
2. `roll`: the deploy token blocked, `release roll c1`, the customer's `Abort` to c1 at step 0, unblocked; graft-ops
   deploys c1 at 100% and the view's `current` ends. Log the `ControllerRoll`'s and the `Abort`'s entry indexes.
3. `pin`: the view's `controller_pin` and graft-agents-front's own view name no version other than the controller's
   one deployed version (100%). **Must PASS before the issue is created.**
4. `repo`, then `a3` (it records `a3.t0`).
5. `alarms`: every TaskBox alarm and every front pointer read since `a3.t0`. F299 passes when every read over 2 s (or
   not 200) is followed by an alarm within about 5 s. With no such read in the window, F299 is **not exercised**,
   not passed. On fh4's window, from a controller before F299, the step finds one 3,263 ms read and the next alarm
   **40.9 s** later (30 alarms, 25 pointer reads).
6. `teardown`, `cost`.

Pass: fh3's A3 fork clauses, as in fh4. At teardown the view's `ControllerPointer` is left as the roll leaves it,
which names no version or c1's (the lead: a leftover pin is expected, and the next row rolls it). The report says
which.

## Results, row `fh5` (2026-12-04)

The lead's GO after WP3's F284 freed graft-m4a. Driver and builds from main `9b607faf` (branch `fork-fh5b`, head
`e0a66e16f`); **stop $1.50** counted from graft-m4a's day total of $3.67 at 10:46:13Z. Raw logs are in
`tests/am3/raw/fork-fh5/`, `tests/am3/raw/kill-fh5/` and `tests/m4/raw/wp3/fork/fh5/`.

**Versions and the F297 checks.**

| Piece | Before → after | Condition |
| --- | --- | --- |
| Site day (11:01–11:03Z), test-faults, `--insights`, every live flag kept, shard image `7efb8455` unchanged | sites a/b/c `9ea179ed` → `5baf4ba2`, `924c0a21` → `0967244f`, `27a8f0d6` → `518d43c5` | F297 before: the deployed version and `/settings` differ only in `GRAFTYARD_SITES`, which `deploy.mjs` writes from `sites.json` (hash `d67d88b6` equals ours). After: each new version's plain-text vars hash-identical to the old one's, 39 other bindings kept. Site wasm sha256 `19bcb9d5…` (main's `workers/site`) |
| Edge day (11:09Z), `ADDFMT` empty | edge `79d8ccd6` → `01211ab0` | F297 before: `GRAFTYARD_CELL`, `GRAFTYARD_CELLS`, `RATE_LIMITS`, `RING_KEY` are only in `/settings` (F284's), not copied, since `live_settings` reads the deployed version. After: plain-text diff empty, 59 formats, no fork format missing. Carries F305 and F291 |
| Agents half (`agents2`, 11:15–11:21Z) | controller `73515d16`, front `5138b612`, ops `04dd4587` | Both rotate `PutApp`s `ok` on `authz:1`; every script binds slots A and B (`slots.log`); ops cron fired 11:20:12Z; hook set (200, secret `********`), signed ping 202; c1 release `cc34508d…` uploaded with `r9`'s `formats.txt` |

**Roll and pin (F304).** Before: view count 635, `controller_pin` `31bb9bcb` (LF-19 r2's deleted c1). The
`ControllerRoll` (intent `01M90CV9JAH82FHETAXQ33ZHC2`) committed at **index 1543** and the customer's `Abort` at
**1544**. After: count 639, `current` false, **`controller_pin` null**, rolled `cc34508d`; graft-ops deployed c1 as
controller **`9fe0123e` at 100%**, both slots bound, `HARNESS` `m3org/fork-fh5`. `pin` **PASS** (11:30:59Z): neither
the view nor graft-agents-front's view names a pin. F304 is settled hosted.

**Line.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| A3 fork (`a3`) | **PASS, every clause** | Task `01a240d5…` from `m3org/fork-fh5#1` (201); delivery mode `fork`, workspace 201 `m3org-agents/fork-fh5`; Shared lease held by graftyard-agent (3801088); the workspace fork in the base's network; draft #2's head `m3org-agents/fork-fh5` on REST and on GraphQL (owner `m3org-agents`, `isCrossRepository: true`, F273); task `completed` at 11:36:30Z, no lease after. Controller log `a3-controller.jsonl` (23 lines) |

**F305 recurred hosted [measured].** Sandbox `-1` (started 11:34:56Z) got `WORKSPACE access_tokens: 422 "graftyard_task
names no task of this repository"` twice (11:35:03.1Z and 11:35:03.7Z; edge walls 6,050 ms and 3,166 ms), then
`open: no workspace token` and five `refused ReceivePackBase`; Sandbox `-2` started at 11:35:37.6Z and finished the
task. The edge, which carries F305 (verified in the tree it was built from), logged **no** `graftyard_task: workspace
fork … unread` line in the window, so `workspace_base` did not return `Err`: it answered `Ok(None)` and `task_claim`
checked the fork's own id. The `Ok(None)` branches are a fork `RepoOwner` read that answered `NO_REPO_OWNER`, the
fork's `network().root()` equal to the fork, a missing `fork_of` row in its `access` rows, and the names check
(`workers/edge/src/api.rs`, `workspace_base`). Which one held is [unverified]: the edge logs nothing on them. The likely
one [inference]: the fork's `repoNetwork` read is not yet written while its group forms, so `network()` falls back to
the fork itself and the fork reads as no fork. F305's fix covers failed reads only, not reads that answer "no fork"
early. Not fixed; the lead rules.

**F299 hosted: exercised, PASS [measured, Workers Logs, runner account].** One pointer read was over
`POINTER_READ_MS`: 2,840 ms, ended 11:34:58.9Z, inside the box's first alarm (11:34:36.6–11:35:04.5Z, wall 27,955 ms,
the Sandbox start, then `open_task`'s token mints). `heartbeat` arms `next` at the alarm's end, after `push_log`,
`open_task` and `report_base`, so the gap counts from there: the next alarm started **4,980 ms** after that alarm
ended, inside `POINTER_TTL` (5 s); a `HEARTBEAT` would have been 30 s. The next two gaps were 4,976 and 4,980 ms too,
with reads of 1,589 and 879 ms, which were under `POINTER_READ_MS`; why those re-armed at `POINTER_TTL` (an answer
with `caughtUp: false` would) is not logged [unverified]. The last two gaps were 29,980 and 29,981 ms (reads 611 and
233 ms). Six alarms, six pointer reads, no full query windows (`alarms-2.log`). The first `alarms` run
(`alarms.log`) measured from the read, not the alarm's end, and dropped alarm events that share a timestamp with a console line; `fork-row.sh`'s `alarms` now counts from the
alarm's end and keys events by message too. As measured from the read, the next alarm came 10.6 s later, which is the
27.9 s alarm's remaining 5.6 s plus `POINTER_TTL`. F191's bound is only as tight as the alarm is short: an alarm that
spends 28 s minting tokens defers the re-arm by as much [inference from `heartbeat`].

**Teardown (11:45–11:49Z).** `fork-row.sh fh5 teardown` **exit 0**: the box namespace (1 object) and OrgSlots deleted with
the controller, 0 box alarm lines in the 60 s before; `m3org/fork-fh5` and `m3org-agents/fork-fh5` deleted (204), org
back to `in_repo`; runner account only `graft-runners`, no `graft-agents-m4a-` secrets, buckets or container apps;
0 Sandboxes; sweep exit 0, shardkill deleted. At 11:49Z graft-m4a had 0 containers running.

**Cost.** By `fork-row.sh fh5 cost` from 10:46:13Z: graft-m4a **$0.19**, the agents prefix and `graft-runners` $0.00.
Total $0.19 of the $1.50 stop.

**Left on graft-m4a.** Sites `5baf4ba2` / `0967244f` / `518d43c5`, edge `01211ab0`. The Release view's
`ControllerPointer` is **null** after the roll (no pin to c1 or any version); its last entries are the roll (1543) and
the `Abort` (1544). Both Apps on `authz:1` list keys A and B from fh5's `PutApp`s, whose B private keys are deleted;
graftyard-agent's webhook points at the deleted front.

## After fh5: F305's logging and F299's re-arm from the read (2026-12-04, $0)

The lead's rulings after fh5. Code-only, branch `f305-log-f299-rearm` from main; ships with the next m4a edge day
(F305) and the next agents half's controller (F299).

**F305: log first, then fix.** fh5's edge answered `workspace_base`'s `Ok(None)` on a check that logged nothing.
`workspace_base` now has one `Ok(None)`, and it logs `workspace_base: repository <id> is no workspace fork: <check>`,
with one reason per check: format 32.39 not enabled, no `RepoOwner` row, its network root is itself, no `fork` row, a
`fork` row with no `fork_of`, and the two names (`owner/name is not the workspace of owner/name`). Behaviour is
unchanged: the guess (a forming fork whose network read does not yet name the base) is not built on. The 5
`ReceivePackBase` pushes were refused, so nothing reached the base. The next fork row reads the line around its first
workspace token.

**F299: count from the read.** fh5's box read 2,840 ms inside a 27,955 ms alarm, and its next alarm came
`POINTER_TTL` after the alarm's end, 10.6 s after the read. `next_alarm` now arms an `Unread` box's next alarm at the
read's time plus `POINTER_TTL`, at once when the alarm already ran past it, so a long alarm (the Sandbox start, then
`open_task`'s token mints) no longer pushes F191's bound past one `HEARTBEAT` plus `POINTER_TTL`. An answered read keeps
its `HEARTBEAT` from the alarm's end.

**Readers for the next fork row ($0, checked on fh5's window).** `fork-row.sh <tag> f305` lists the edge's
`workspace_base:` and `graftyard_task:` lines and every `access_tokens` request since `a3.t0`, and names the verdict:
`no 422`, `422 named` with the reasons, or `422 with no reason line`. On fh5's window it gives 13 token requests, 2
refused 422, no reason line: right for an edge built before the logging. `alarms` now judges F299 as built: an Unread
passes when the next alarm starts by the read's end plus `POINTER_TTL`, or as its alarm ends if the alarm ran past that.
On fh5's window, with a controller from before the fix, it gives FAIL: the read ended at 11:34:58.9Z and its 27,955 ms
alarm at 11:35:04.5Z, and the next alarm came 4,980 ms after that. The next row on m4a after an edge day from
`dc812845` or later runs `f305` after `a3`, and `alarms` when its agents half is built from the same tree.

## Results, row `fh6` (2026-12-04)

The lead's GO for the first fork row on an edge with F305's logging. Driver and builds from main `1b59092e` (branch
`fork-fh6`); **stop $1.50** counted from 14:13:30Z, when graft-m4a's day total was $4.04. Raw logs are in
`tests/am3/raw/fork-fh6/`, `tests/am3/raw/kill-fh6/` and `tests/m4/raw/wp3/fork/fh6/`.

**Versions and the F297 checks.**

| Piece | Before → after | Condition |
| --- | --- | --- |
| Sites, no site day | a/b/c `5baf4ba2` / `0967244f` / `518d43c5`, unchanged | The test-faults site wasm built from `1b59092e` is sha256 `19bcb9d5…`, byte-identical to fh5's deployed site, so a site day would ship nothing. F297 before: version and vars diffs empty |
| Edge day (14:13–14:18Z), `ADDFMT` empty | edge `01211ab0` → `732c05b5` | Deploy exit 0, `edgever` exit 0, 59 formats, plain-text binding diff empty; F297 after clean. Carries F305's `workspace_base:` lines |
| Agents half (`agents2`, 14:19–14:31Z) | controller `d1ea6f96`, front `a61d849f`, ops `216526e1` | Both rotate `PutApp`s `ok` on `authz:1`; every script binds slots A and B; ops cron `* * * * *`; hook exit 0, signed ping 202; c1 release `4d4cfd8c…` uploaded. Controller built from `1b59092e`, so it carries F299's count from the read |

**Roll and pin.** Before: count 641, `controller_pin` null (fh5's roll left none). The `ControllerRoll` (intent
`01M90QQ7VK9KBPVK7Y6HXTA45B`) committed at **index 1557** and the customer's `Abort` at **1558**. After: count 645,
`current` false, **`controller_pin` null**, rolled `4d4cfd8c`; graft-ops deployed c1 as controller **`35cba4b1` at
100%**. `pin` **PASS** (14:47:15Z): view pin none, graft-agents-front's view pin none.

**Repository.** `repo` made `m3org/fork-fh6` (201, id 65665), pushed `main` `ca312c9d` and 5 heads. A 55 s shell cap
cut the step off before the workspace org's install; that tail alone (`openOrg`, `RegisterInstallation`, `Install` on
`m3org-agents`, all idempotent through `must`) was then run once, giving `ws_org m3org-agents, installation 7190005`
(`repo.jsonl`, three lines). The repository was not made twice.

**Line.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| A3 fork (`a3`) | **PASS, every clause** | Task `01a2418a…` from `m3org/fork-fh6#1` (201); delivery mode `fork`, workspace 201 `m3org-agents/fork-fh6` (repo 5832708); Shared lease held by graftyard-agent (3801088); the workspace fork in the base's network; draft #2's head `m3org-agents/fork-fh6` on REST and on GraphQL (owner `m3org-agents`, `isCrossRepository: true`, F273); task `completed` (PATCH 200 at 14:53:54.8Z), no lease after |

**F305: "422 named" [measured, Workers Logs].** `fork-row.sh fh6 f305`: 12 token requests since `a3.t0`, **1 refused
422**, 6 `workspace_base:` lines, 0 `unread` lines. The refusal was the task's first workspace token:

- 14:52:41.5Z: the controller logs `workspace of m3org/fork-fh6: 201 "m3org-agents/fork-fh6"`.
- 14:52:55.2Z: Sandbox `-1` starts from Base.
- 14:52:58.2Z: the edge logs `workspace_base: repository 5832708 is no workspace fork: its access rows hold no fork row`.
- 14:52:59.0Z: the controller logs `WORKSPACE access_tokens: 422 "graftyard_task names no task of this repository"`,
  then `open: no workspace token` (edge wall 2,898 ms).
- 14:53:01.2Z: the next workspace token is 201, and every later one too (10 more, walls 1,125–3,974 ms).

The reason line names the check: the fork's `access` rows held **no `fork` row** 16.7 s after the controller's
create answered 201, so fh5's guess (the network root still the fork itself) was wrong for this case. The five other
`workspace_base:` lines are `repository 65665 … its network root is itself`: tokens on the base, which is not a fork,
logged as built and answered 201. This time Sandbox `-1` went on: it took the lease, pushed the draft (200) and
finished the task; no `ReceivePackBase` refusal in the run. The fork's group formation time was not measured,
since the 422 was named. The fix is the lead's call (F305).

**F299: one Unread read PASS, one not judged [measured, Workers Logs, runner account].** Five alarms and five pointer
reads since `a3.t0`, two over `POINTER_READ_MS`:

| Unread read ended | Wall | Its alarm ended | Next alarm | Verdict |
| --- | --- | --- | --- | --- |
| 14:52:57.2Z | 2,020 ms | 14:52:59.989Z | 4,058 ms after the read, 1,238 ms after the alarm's end; due by the read's end + 5 s, met | **PASS** |
| 14:53:52.2Z | 2,664 ms | none (the box's last alarm ran 14:53:49.6–14:53:56.7Z, wall 7,103 ms, ending the task: `PATCH completed: 409`) | none | the reader prints FAIL; not a missed re-arm |

The second read came inside the alarm that finished the task. No controller event at all follows 14:53:57Z, and
teardown counted 0 box alarm lines in its 60 s window; a finished box arms no alarm, so there was no re-arm to measure.
The reader prints FAIL because it matched no alarm: the read's start (its end less its wall, 14:53:49.579Z) falls 23 ms
before that alarm's start as computed from its event (14:53:49.602Z), and with no alarm it finds no next one either. Gaps: 3 of 6 s or less, 1 of 29–32 s, none other. F299's re-arm from the read is
**hosted in one case**; the hold under a slow answer with a pin set is still not hosted.

**Teardown (14:59–15:05Z).** `fork-row.sh fh6 teardown`: the box namespaces (OrgSlots and TaskBox) deleted with the
controller, 0 box alarm lines in the 60 s before; `m3org-agents/fork-fh6` and `m3org/fork-fh6` deleted (204), org back
to `in_repo`; runner account only `graft-runners`, no `graft-agents-m4a-` secrets, buckets or apps; 0 Sandboxes; box
namespaces after: none. Its sweep failed to start (`exit 1`: this worktree had no `tests/m0/node_modules`, so no
wrangler), so the step exited 2. After `npm ci` in `tests/m0`, `teardown.py --sweep --shardkill` ran alone: **exit 0**,
no shard container running, shardkill deleted (`sweep-2.log`). At 15:05Z graft-m4a had **0 containers running**.

**Cost.** By `fork-row.sh fh6 cost` from 14:13:30Z: graft-m4a **$0.14**, the agents prefix and `graft-runners` $0.00.
Total $0.14 of the $1.50 stop.

**Left on graft-m4a.** Sites `5baf4ba2` / `0967244f` / `518d43c5`, edge `732c05b5`. The Release view's
`ControllerPointer` is **null**; its last entries are the roll (1557) and the `Abort` (1558). Both Apps on `authz:1` list
keys A and B from fh6's `PutApp`s, whose B private keys are deleted; graftyard-agent's webhook points at the deleted
front. m4a is handed back.

## Results, row `fh7` (2026-12-04)

The lead's GO for the F305 forming row: fh6's steps with an edge day carrying F305 (a). Driver and builds from main
`ff27ea26` (branch `fork-fh7`); **stop $1.50** counted from 19:20:05Z. Raw logs are in `tests/am3/raw/fork-fh7/`,
`tests/am3/raw/kill-fh7/` and `tests/m4/raw/wp3/fork/fh7/`.

**Versions.**

| Piece | Before → after | Condition |
| --- | --- | --- |
| Sites, no site day | a/b/c `040f4836` / `16678fad` / `de139973`, unchanged | WP6's site day from `5385102c` (18:35Z); `ff27ea26` changes no site behaviour the row reads, so the row ran on them |
| Edge day (19:22–19:29Z) | edge `7a2b2b04` → **`5a1de79d`** | `readers.py check` ok for all eight ADDFMT formats on all three sites; deploy exit 0, `edgever` exit 0, 59 formats (all already enabled), plain-text binding diff empty. Built from `ff27ea26` with test-faults, so it carries F305 (a) (`32c845fc`) |
| Agents half (`agents2`, 19:31–19:44Z) | controller `b773afd1`, front `6557f7d2`, ops `bd7c8b65` | Both rotate `PutApp`s `ok` on `authz:1`; ops cron fired 19:41:56Z; signed ping 202; c1 release `3075121c…` uploaded |

The `edge` step's first `spend` call timed out on a TLS handshake to the API and printed a spurious `STOP` line; the
step does not gate on it, and every later `spend` read the row's real total.

**Roll and pin.** Before: count 647, `controller_pin` null. The `ControllerRoll` (intent `01M919S488953J7402G8J2KN8R`)
committed at **index 1573** and the customer's `Abort` at **1574**. After: count 651, `current` false, `controller_pin`
null, rolled `3075121c`; graft-ops deployed c1 as controller **`48460455` at 100%** (20:01:05Z, 16 min after the step
began). `pin` **PASS**: view pin none, front pin none.

**Repository.** `repo` made `m3org/fork-fh7` (201, id 65666), pushed `main` `96c40211` and 5 branches; workspace org
`m3org-agents`, installation 7190005.

**Line.**

| Line | Verdict | Numbers |
| --- | --- | --- |
| A3 fork (`a3`) | **PASS, every clause** | Task `01a242a9…`; delivery mode `fork`, workspace 201 `m3org-agents/fork-fh7` (repo 5832709); Shared lease held by graftyard-agent (3801088); the workspace fork in the base's network; draft #2's head `m3org-agents/fork-fh7` on REST and on GraphQL (`isCrossRepository: true`, F273); task `completed`, no lease after |

**F305 (a): "forming, then 201" [measured, Workers Logs].** `fork-row.sh fh7 f305` (the reader now also counts 503s
and pairs each `forming, retry` line with the next 201): 17 token requests since `a3.t0`, **0 refused 422, 2 answered
503**, 2 `forming, retry` lines, 9 `workspace_base:` lines in all, 0 `unread` lines. In order:

- 20:05:52.5Z: the box stores the task Queued (its `created` is at or just before this).
- 20:06:03.7Z: the controller logs `workspace of m3org/fork-fh7: 201 "m3org-agents/fork-fh7"`.
- 20:06:11.9Z: Sandbox `-1` starts from Base.
- 20:06:20.0Z and 20:06:21.0Z: the edge logs `workspace_base: repository 5832709 is no workspace fork: its access rows
  hold no fork row; forming, retry` twice and answers both workspace tokens **503** (edge walls 4,379 and 7,982 ms);
  the controller logs `WORKSPACE access_tokens: 503 "the workspace fork is still forming (…); retry"`. That is 16.3 s
  after the fork's create answered 201 (fh6: 16.7 s) and about 28 s after the task was stored, inside the 90 s bound.
- 20:06:55.3Z: the next workspace token is **201**, 35.3 s after the first 503, and so are the 10 after it.

So the forming case answers 503 and the retry 201, as ruled; no token on this task was refused 422. The other seven
`workspace_base:` lines are `repository 65666 … its network root is itself` (tokens on the base, answered 201).

**What the 503 did to the task [measured, Workers Logs, runner account].** The controller treats a token 503 as an
error, not a retry (`mint` answers `Err` for a 5xx, so the alarm ends on it): Sandbox `-1`'s `ls-remote` of the fork
failed and the harness fell back to the base [inference from `harness.py`, as fh4], and the controller
refused its 5 pushes (`ReceivePackBase`, 20:06:35–20:06:47Z; nothing reached the base). The box's next alarm, 30 s
after its first alarm ended at 20:06:20.97Z, started Sandbox `-2` (20:06:52.2Z), whose tokens were 201: it took the
lease (20:07:00.6Z), pushed the draft (200, 20:07:08.1Z) and finished the task (PATCH `completed` 200, 20:08:00.4Z).
This is fh4's shape with the 422 replaced by a 503: the edge now says "retry", but no caller retried inside the
Sandbox; the box's next alarm and a second Sandbox did. Whether the controller or the harness should retry a token
503 within its `retry-after` is a new question (F319), not F305's.

**F299: not judged, reader FAIL ×3 [measured, Workers Logs, runner account].** Six alarms and six pointer reads since
`a3.t0`, three over `POINTER_READ_MS`, all answered 200:

| Unread read ended | Wall | Its alarm | Next alarm | Reader | By hand |
| --- | --- | --- | --- | --- | --- |
| 20:06:15.2Z | 3,434 ms | 20:05:52.6–20:06:20.97Z (28,408 ms), ended by `alarm: WORKSPACE access_tokens: 503` | 29,979 ms after the alarm's end | FAIL | The alarm **errored** after the read (the 503 above): `alarm()` arms `HEARTBEAT` on any error from `heartbeat`, so `next_alarm` never ran. Not F299's re-arm; it is the error path |
| 20:07:17.8Z | 3,320 ms | none matched | — | FAIL | The read's end falls after the alarms at 20:06:50.95–20:07:14.54Z and 20:07:14.58–15.66Z and before the next, so the reader finds no alarm holding it; why the front's read outlasts its alarm by 2 s is [unverified] (the two scripts' timestamps, or an alarm event stamped before its fetch returned). The next alarm started 20:07:20.6Z, 2.9 s after the read's end, inside `POINTER_TTL` |
| 20:07:54.4Z | 3,182 ms | none matched | — | FAIL | Same: alarm 20:07:51.3–53.8Z, then 20:07:57.4–20:08:01.5Z (the last, PATCH `completed`). Next alarm 3.0 s after the read's end, inside `POINTER_TTL` |

Gaps: 3 of 6 s or less, 2 of 29–32 s, none other. By hand the two later Unread reads were followed within
`POINTER_TTL`, as F299 wants, but the reader as built could not pair them with an alarm, so the row does not count them
as PASS; the first Unread's alarm took the error path. No pin was set, so the hold under a slow answer is still not
hosted.

**Teardown (20:11–20:16Z).** `fork-row.sh fh7 teardown` **rc 0**: the box namespaces (TaskBox, OrgSlots) deleted with
the controller, 0 box alarm lines in the 60 s before; `m3org-agents/fork-fh7` and `m3org/fork-fh7` deleted (204), org
back to `in_repo`; runner account only `graft-runners`, no `graft-agents-m4a-` secrets, buckets or apps; one shard
container torn down (200); 0 Sandboxes; sweep and shardkill exit 0, shardkill deleted. graft-m4a had **0 containers**.

**Cost.** By `fork-row.sh fh7 cost` from 19:20:05Z: graft-m4a **$0.16**, the agents prefix and `graft-runners`
$0.00. Total $0.16 of the $1.50 stop; the graft-m4a prefix's day total was $4.73 at 20:16Z.

**Left on graft-m4a.** Sites `040f4836` / `16678fad` / `de139973`, edge `5a1de79d`, ops `ac4cd9a5`, 59 formats, image
`graft-m4a-gitshard@sha256:7efb8455…`. The Release view's `ControllerPointer` is **null**; its last entries are the roll
(1573) and the `Abort` (1574). m4a was handed to WP3 (`T-01a23b8b-a466-7465-ba7f-6e8f0df509a6`) for its managed row.

## After fh7: F319 built and F299 judged by the fixed reader ($0, 2026-12-04)

The lead's rulings after fh7: F319 (b), and the F299 reader's pairing. Built on branch `f319-token-gate`, from main
`202d6f59`; no hosted row.

**F319 (b).** A fork-mode box starts no Sandbox until its workspace token answers 201 (`TaskBox::first_start`,
`crates/git/src/taskbox.rs`). The controller's first start (`queued_start`, `workers/controller/src/taskbox.rs`) mints
the workspace token for the fork it just named, before the start: a 201 starts the Sandbox with the token cached for
it; a 503 with a numeric `retry-after` (`TokenAnswer::Unready`) stores the box queued, counts no try, and arms the next
alarm at `retry-after`, not a `HEARTBEAT`; still 503 at `TOKEN_WAIT` (120 s) from the box's store (`stored`, set at
`/start`), the task fails with the base's reason, which `report_base` then owes the base. Any other answer, a 503
without `retry-after` included, is one failed try toward `START_TRIES` as before (F156). In fh7's sequence the first
Sandbox would have started at 20:06:55Z on the 201, not at 20:06:11.9Z, and no `ReceivePackBase` refusal would follow.

- Test: `crates/git/tests/taskbox.rs`, `a_fork_mode_box_starts_its_first_sandbox_only_after_its_workspace_token_is_minted`.
  The first two mints 503 with `retry-after: 5`, the third 201: no Sandbox before the 201, exactly one after it, each
  wait 5 s, no try counted. 503 at 119,999 ms after the store waits, at 120,000 ms fails with the base's message; a
  422 three times fails as F156 does; a box stored before F319 counts from its first 503.
- Plants: `tests/m0carried/plant454.py`, **8 of 8 caught**: a 503 starting the Sandbox (main's behaviour, fh7's bug),
  a 503 counted as a try, a `HEARTBEAT` wait, the bound at 60 s, inclusive at 120 s, or none, the bound counted from
  the first 503, and a 503 with no `retry-after` taken as a wait.
- Not covered natively: the host's alarm at `retry-after` and the token cache are wasm-only code (`queued_start`,
  `workspace_token`); ctlboot does not serve a task start (its local workerd has no edge to mint against), so no
  local run drives them. Checked by wasm32 clippy with and without test-faults.

**F299: judged from fh6's and fh7's raw logs [measured, Workers Logs, runner account].** `tests/am3/hosted/f299.py`
pairs each Unread read with the next alarm that starts after the read ends, due by the read's end plus `POINTER_TTL`
(plus 1 s of dispatch slack), or as the read's alarm ends when that alarm ran past it. The read's alarm is the last
that started before the read ends. A read in the task's last alarm, or in an alarm that ended on an error (whose host
arms a `HEARTBEAT` without `next_alarm`), is excluded. `fork-row.sh <tag> alarms` now saves the window's events as
`f299-events.json` and runs it; fh6's and fh7's are saved from the same windows.

| Row | Unread read ended | Wall | Next alarm after the read | Verdict |
| --- | --- | --- | --- | --- |
| fh6 | 14:52:57.2Z | 2,020 ms | 4,058 ms | **PASS** |
| fh6 | 14:53:52.2Z | 2,664 ms | none | excluded: the task's last alarm |
| fh7 | 20:06:15.2Z | 3,434 ms | 35,741 ms | excluded: its alarm ended on F305's 503 (F319) |
| fh7 | 20:07:17.8Z | 3,320 ms | 2,879 ms | **PASS** |
| fh7 | 20:07:54.4Z | 3,182 ms | 3,012 ms | **PASS** |

So F299's re-arm from the read is hosted in three cases and failed in none. `tests/am3/hosted/test_f299.py` (6 cases,
no network) checks the pairing, the bound and slack, the long-alarm case, only Unread reads judged, both exclusions,
and both rows' totals; pairing by the alarm that holds the read (the old reader), dropping the error exclusion, or no
slack each fail it. The hold under a slow answer with a pin set is still not hosted.

## What is left on this list after F319 ($0, 2026-12-04)

The lead asked what is left on this list that needs no row. Each line's state, read from the rows above:

| Line | State | Left |
| --- | --- | --- |
| BF-79 a | **PASS** (fh2) | Nothing |
| BF-79 b | **PASS** (fb2, 10 of 10 cells and F282's two clauses) | Nothing |
| BF-79 c | **PASS** (fh1) | Nothing |
| BF-79 d | **PASS** (fh3) | Nothing |
| F200 refusal | **PASS** (fh1) | F200 stays open as a known gap, the lead's ruling |
| B0-36 fork | **PASS** (fh2) | Nothing |
| L0-12 Graftyard-run | **PASS** (fh2, run 2) | Nothing |
| A3 fork | **PASS, every clause** (fh5, fh6, fh7, fh8) | Nothing: F319 and F299's pinned hold passed in fh8 |
| A3 in-repo control | **PASS** (fh1, fh3) | Nothing |
| LF-9 fork | **PASS** (fh8: every refusal the token rule's, the fourth repository included) | Nothing |

**LF-9 fork, why it is not settled.** fh1 ran before F203 was fixed, so none of its fork pushes reached the token rule.
Of the 100 `graftyard-agent` pushes to the fork, 56 were refused "agent admission full, retry after 1s" and 44 were F203's
refusal. The counts were met, but no push showed the rule that refuses it, and the line has not run since. The row also
left out the plan's fourth case: a `graftyard_task` mint for a repository that is neither the base nor its fork.
`fork.mjs lf9` now covers both:

- A push refused on admission is sent again after its `retry-after`, up to 5 times.
- Each refusal is recorded with git's HTTP status when git names one.
- 100 `graftyard-workspace` mints name `<base>-other`, a repository in the base's org.

The token rule is checked natively. `crates/git/tests/fork_mode.rs`, `a_task_token_may_name_the_fork_for_the_workspace_app_only`,
refuses `graftyard-agent` on the fork and a third repository for both Apps. The line needs one hosted run, about $0.05 to $0.20 by this plan's Cost table,
and it fits on the next fork row.

**Open, each needing a row:**
- F319: no Sandbox starts before the workspace token's 201.
- F299: the hold under a slow answer with a pin set.
- LF-9 fork: the rerun above.

Nothing else on the list can move at $0.

The LM-3 gate ledger (`lm3-gate.md`, clause 2) and DECISIONS "`fork-mode-hosted`" still said fork-mode A3 was not
built or not hosted. Both now cite fh5 to fh7. OPEN-QUESTIONS F202 and F273 now cite their hosted rows (fh3, fb2, and
fh5 to fh7).

## Row `fh8` (2026-12-05)

The lead's GO for the three open lines on one row, after the front-content row (`f1`) handed graft-m4a back: F319
hosted, F299's pinned hold, and the LF-9 fork rerun. **Stop $1** on graft-m4a (and the runner account's
`graft-agents-m4a-` and `graft-runners`), counted from 02:29:08Z; any unexpected 5xx reverts. No site or edge day:
the sites (`040f4836` / `16678fad` / `de139973`, built from `5385102c`) and the edge (`5a1de79d`, from `ff27ea26` with
test-faults) are what fh7 ran, and nothing in main since changes the base's side of these lines. F319 and F299 are
controller code (`crates/git/src/taskbox.rs`, `workers/controller/`), shipped by the agents half from main; LF-9's
token rule (`a_task_token_may_name_the_fork_for_the_workspace_app_only`) and F203 are in `ff27ea26` and `5385102c`.
The driver is branch `m7-fork-row` (main `e78b7dbc` plus the readers below), tag `fh8`.

**New steps ($0, checked).**
- `fork-row.sh f319`: the a3 task's controller lines since `a3.t0` (Sandbox starts, `workspace token unready: retry
  in N s`, `refused ReceivePackBase`). PASS on exactly one Sandbox start, none before the last `unready` line, and no
  `ReceivePackBase` refusal. On fh7's window (pre-F319 controller) it gives FAIL: 2 starts, 5 refusals, 0 `unready`
  lines, as the fh7 section above records by hand.
- `fork-row.sh pinhold`: LF-19 c7's shape in fork mode. `agents2` with `BUNDLES="c1 c2"` builds c2 beside c1; the step
  rolls to c2 and waits for 100%, starts two held fork-mode tasks (`fork.mjs held`), blocks the deploy token, posts the
  roll's pre-signed `ControllerPointer` to c1, reads each box every 2 s for 2 minutes, then unblocks and frees the
  tasks. PASS when each box holds (`hold` set, Sandbox stopped) within one `HEARTBEAT` plus `POINTER_TTL` (35 s) of
  the pointer's answer; `alarms` then judges every Unread read in the window with `f299.py`.

Steps: `state`, `agents2` (`BUNDLES="c1 c2"`), `roll` (to c1), `pin`, `repo`, `a3`, `f305`, `f319`, `lf9`, `pinhold`,
`alarms`, `teardown`, `cost`.

## Results, row `fh8` (2026-12-05)

**All three lines pass.** F319 holds hosted, F299's hold under a pin holds within its bound, and LF-9 fork shows the
token rule on every refusal. A3 fork passes again. **$0.71** of the $1 stop, graft-m4a only (the runner account's
prefix $0.02 at its peak, $0 after the teardown). No unexpected 5xx; no site or edge day. Raw logs are in
`tests/am3/raw/fork-fh8/` and `tests/am3/raw/kill-fh8/`.

**Agents half and roll.** `agents2` with `BUNDLES="c1 c2"` (02:29–02:40Z): both rotate `PutApp`s `ok`, the ops cron
fired at 02:38:22Z, signed ping 202, c1 (`8336ed29…`) and c2 (`aada81f2…`) built from main with test-faults and
uploaded. `roll` committed the `ControllerRoll` to c1 at **1601** and the customer's `Abort` at **1602**; graft-ops
deployed c1 as controller **`950a0256` at 100%**. `pin` **PASS** (view pin none, front pin none). `repo` made
`m3org/fork-fh8` (id 65667).

| Line | Verdict | Numbers |
| --- | --- | --- |
| A3 fork (`a3`) | **PASS, every clause** | Task `01a2441c…`; Shared lease held by graftyard-agent (3801088); workspace fork `m3org-agents/fork-fh8` (repo 5832710) in the base's network; draft #2 from the fork on REST and GraphQL (`isCrossRepository: true`); task `completed`, no lease after |
| F305 (`f305`) | **forming, then 201** | 11 token requests, 0 refused 422, 1 answered 503 with the `forming, retry` line; the next workspace token 201 12.2 s later |
| **F319** (`f319`) | **PASS** | The controller named the fork (02:51:04.8Z), minted its workspace token and got **503**, logged `workspace token unready: retry in 5 s` (02:51:18.3Z), minted again **201** at 02:51:30.1Z and started Sandbox `-1` at 02:51:33.2Z. **One Sandbox**, none before the 201, **0 `ReceivePackBase` refusals** (fh7: 2 Sandboxes, 5 refusals) |
| **LF-9 fork** (`lf9`) | **PASS** | Each 100 of 100 refused, none on admission after the retries: graftyard-agent to the base **403** ×100, graftyard-agent to the fork **403** ×100, graftyard-workspace to the base **403** ×100, a third App's `graftyard_task` mint **422** ×100, and graftyard-workspace's mint for `fork-fh8-other` (neither base nor fork) **422** ×100. fh1's 56 admission refusals and 44 F203 refusals are gone: every push reached the token rule |
| **F299 pinned hold** (`pinhold`) | **PASS, 2 of 2** | Roll to c2 (1% at 03:18Z, 100% `a69ef6d3` at 03:30:49Z); two held fork-mode tasks on c2; deploy token blocked at 03:32:23Z; the pre-signed `ControllerPointer` to c1 committed at **1614** (view `controller_pin 950a0256`, `Undoing`). By the step's 2 s reads, task `…d862` held **5.8 s** and `…c6eb` **27.9 s** after the pointer's answer (the boxes' own hold stamps +8.7 s and +31.9 s), both inside one `HEARTBEAT` plus `POINTER_TTL` (35 s), Sandboxes stopped. Unblocked 03:36:02Z; the undo deployed c1 (`950a0256` 100%, 03:40:33Z), and both tasks were released and cancelled |
| F299 re-arm (`alarms`) | **14 of 14 PASS** | 111 alarms and 111 pointer reads since `a3.t0`; 14 Unread reads (2,865 to 3,750 ms), each followed by the next alarm 219 to 8,154 ms after the read's end, within `POINTER_TTL` (or as a longer alarm ended); 0 FAIL, 0 excluded. The slow reads fell in a3's, lf9's and the pinned window's alarms |

So F299's open half (a box held under a pin while the front answers slowly) is hosted: the front's pointer reads in
the pinned window took about 3 s, every one past `POINTER_READ_MS`, and both boxes still held inside F191's bound.

**Teardown (03:43–03:47Z).** `fork-row.sh fh8 teardown` **rc 0**: the box namespaces deleted with the controller, 0 box
alarm lines in the 60 s before; `m3org-agents/fork-fh8` and `m3org/fork-fh8` deleted (204), the org back to `in_repo`;
runner account only `graft-runners`, no `graft-agents-m4a-` secrets, buckets or apps; two shard containers torn down
(200); 0 Sandboxes; sweep and shardkill exit 0, shardkill deleted.

**Left on graft-m4a.** Sites `040f4836` / `16678fad` / `de139973`, edge `5a1de79d`, ops `ac4cd9a5`, 59 formats, 0
containers. The Release view's `ControllerPointer` is **`950a0256`** (c1, now deleted with its script), as LF-19 r2 left
it: the next row's roll clears it. Its last entries are the c1 roll (1601), its `Abort` (1602), the c2 roll and the
pointer (1614). graft-m4a-edge's `/settings` still lists the f1 row's rolled-back bindings (F297); the next edge day
clears it by deploying, as the lead asked.
