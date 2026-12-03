# BF-79 and the fork-mode lines on graft-m4a: the hosted plan

This is the plan for the lead's GO. Nothing here has run. The row runs on graft-m4a from the main commit the lead names,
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
   (`REPO_FORMAT_FORK_MODE`). 32.39 needs the network family and the forks formats first,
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
| **Total** | **$1.1 to $3.0**; **stop at $3.50**, teardown at $3.35 |

FRAME's lines also hold: each row stops at $10, and graft-m4a at $40 per UTC day. If head 5 is not merged by the GO,
run everything but BF-79 b now (about $0.9 to $2.4) and BF-79 b later with its own edge day (about $0.25 to $0.70).

## A60: the decision the lead makes

- **Ruleset**: not needed for agents. `decide`'s `refuse_update` refuses an `Agent`'s update outside its task prefix
  and any tag on the fork, and only `graftyard-workspace` is installed on `<org>-agents`. A human with write on
  `<org>-agents` is unrestricted on the fork, which is the org's own choice of members.
- **`default_branch_only`**: not built. The first touch copies the base's branches and tags; above `FORK_REFS_MAX`
  (1,000) `LifecycleOp::Fork` is refused, so a base with more refs gets no workspace fork [inference, not run].
  (a) Build it: a field on the fork's create and the finisher's fork step, under a new Authz and repository format.
  (b) Record the 1,000-ref limit as a known gap and add a hosted line that shows the refusal.
