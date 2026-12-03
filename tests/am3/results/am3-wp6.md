# AM3-WP6: agent-layer items left without a package

The package is `build/BUILD-PLAN.md`, AM3-WP6, added by the operator (`FRAME.md`, "Operator decision, 2026-12-03, the
plan's gaps get homes"). Its gate is LF-19. This file records the $0 build on branch `am3-wp6` and LF-19's hosted plan.
Nothing here ran hosted.

## What was built

| Item | Where | Native proof |
| --- | --- | --- |
| GraphQL `suggestedActors(CAN_BE_ASSIGNED)`, `Issue.assignedActors`, a `Bot` object, `replaceActorsForAssignable`, and `agentAssignment` on it and on `addAssigneesToAssignable` | `crates/api/src/gql.rs`, `graphql.rs`; `crates/git/src/task.rs` `assignable_bot`, which `decide` and the list share; the edge's `agent_reads` | `crates/api/tests/surfaces.rs`, two tests; plant319, 6 of 6 |
| `Rotate` of `AgentsAppKey` and `WorkspaceAppKey`: probe (an App JWT with the new slot's key against the install's `GET /api/v3/app/hook/config`), then switch; every holder reads the active slot; `graftyard agents rotate` stages slot B | `crates/release` (`rotate_steps`, `agents::key_bindings`, `AppKeyCache`); `workers/ops`, `workers/agents-front`, `workers/controller`; `cli/src/agents.rs` | release, ops, agents-front, controller and cli tests; plant320, 6 of 6 |
| The four audit fields: repository format 32.55 marks a push, `decide` writes `RepoEvent::Audit` (tag 56), and the repository `Audit` consumer streams `git.push` and `pull_request.create` rows to `AUDIT_STREAM` under `GRAFTYARD_REPO_AUDIT=1` | `crates/git/src/audit.rs`, `repo.rs`; `workers/site/src/repo_audit.rs`; the edge's mark | `crates/git` tests, `wire_tags`, `fold_corpus`; plant322, 6 of 6 |
| The test gate: `.github/agents/graftyard.yml`'s `test:` line, `GRAFTYARD_TEST` in the Sandbox, a `tested` report, and the router's refusal of untested tips | `crates/git/src/testgate.rs`, `taskbox.rs`; `workers/controller/src/taskbox.rs`; `tests/am3/hosted/kill/harness.py` | `crates/git/tests/taskbox.rs`; plant321, 7 of 7 |
| Per-org caps: the `OrgSlots` class, `ORG_CONCURRENCY` | `crates/git/src/orgslots.rs`; `workers/controller/src/orgslots.rs`, `deploy.mjs` (migration `v2`) | as above |
| `graftyard_agent` on a pull request and `graftyard_provenance` on `GET /commits/{sha}` under `application/vnd.graftyard.agent+json` | `crates/api/src/trust.rs`, `narrow.rs`; `workers/edge/src/api.rs` | `crates/api/tests/coordination.rs`; plant323, 6 of 6 |
| The agent ruleset template: `graftyard agents template` | `cli/src/ruleset.rs` | its unit test |
| The App manifest flow (journey A2 step 1): `POST /settings/apps/new` and the org route, `POST /_t/ui/settings/apps`, `POST /api/v3/app-manifests/{code}/conversions`, in Authz format 0x12.21 | `crates/identity` (`PutManifestApp`, `ConvertManifest`, `ManifestCode`); `workers/edge` | `crates/identity/tests/manifest.rs`; plant393, 6 of 6 |
| `ControllerPointer` on N+1 | built before (`graftyard_git::taskbox`, plant248) | hosted only |

Design text: `design/AGENT-LAYER.md` (A3 step 7, "GHES compatibility" audit row, "Failure modes" and "Deployment
modes" for `OrgSlots`, "Enable agents" step 7, "Open questions"), `design/DESIGN.md` (the rotation table, the event
pipeline's audit stream), `decisions/DECISIONS.md` "`am3-wp6-items`", and OPEN-QUESTIONS F190 to F194.

## Findings for the lead

- **F190, `gh` on an enterprise host.** Stock `gh` v2.102.1 never sends `suggestedActors` or
  `replaceActorsForAssignable` to GHES and resolves assignees through `assignableUsers`, which lists Users only. LF-19's
  "`gh` ... find and assign the agent" can run only as `gh api graphql`, or the clause changes.
- **F191, the N+1 bound.** A `TaskBox` reads `ControllerPointer` once a `HEARTBEAT` (30 s), so "within `POINTER_TTL`"
  (5 s) cannot hold as built; about 35 s can.
- **F192, the template.** `require_last_push_approval` refuses every merge until M7-WP11 records the last pusher. The
  CLI warns; LF-19 does not exercise it.
- **F194, rotation and the webhook.** Staging slot B is a `PutApp` on the install's chain that the operator commits,
  and it clears `graftyard-agent`'s webhook secret until `PATCH /app/hook/config` runs again.
- **L0-02 and L0-03 fold-in.** `tests/am3/results/lm3-gate.md` rows 5 and 6 record both as **met** on graft-m4a
  (row A r1, 2026-11-27). The BUILD-PLAN ledger line "Pending a row with no owner: L0-02 and L0-03's other in-repo
  cells" is stale, so LF-19 has nothing to fold in.

**The lead's rulings (2026-12-03, on main `bb7d26c7`).** F190: the `gh` half runs as `gh api graphql`, the documented
`gh` path for assigning a Bot on GHES. F191: the bound is `HEARTBEAT` plus skew, about 35 s; AGENT-LAYER's controller
bad-deploy row and LF-19's pass now say so. F192: accepted as is, open until M7-WP11's last-pusher field lands. F194:
the rotation sets the webhook secret itself as its last step, built at $0 on branch `am3-wp6-f194` (below). The
L0-02/L0-03 ledger line now reads met. LF-19: GO once F194 is merged, on graft-m4a after fork mode's BF-79 b (fb1)
hands it back.

**F194's fix (branch `am3-wp6-f194`, $0).** `rotate_steps(AgentsAppKey)` is `[Probe, Switch, Hook]`; `WorkspaceAppKey`
has no webhook and keeps `[Probe, Switch]`. `Hook` runs after `Switch`, because the steps up to a switch are a stored
format. The agents `graft-ops` sends `PATCH /api/v3/app/hook/config` with `{"secret": <WEBHOOK_SECRET>}` under an App
JWT of the new slot's key and passes only on a 200 whose body shows `"secret"` (`workers/ops/src/lib.rs`,
`app_hook_set`); anything else pages and the intent stays current, so it never reaches `IntentDone` with the secret
cleared. The agents `graft-ops` deploy file gains `"webhook_secret": <prefix>AGENTS_WEBHOOK_SECRET_A`, bound as
`WEBHOOK_SECRET`. Between the operator's `PutApp` and the hook step deliveries go unsigned, so the operator commits the
`PutApp` just before signing the `Rotate`; cell 2 measures that window.

## LF-19 hosted plan (graft-m4a; GO once F194's fix merges, after fork mode's fb1 hands m4a back)

**Base.** `am3-wp6` merged with main at the time of the GO. Every format it adds is new: repository 32.55 and Authz
0x12.21, numbered by the lead on 2026-12-03 after the packages ahead of it (32.47 M7-WP11, 32.48 AM4-WP2, 32.49
M7-WP12, 32.50 M7-WP6; Authz 0x12.19 M7-WP10, 0x12.20 M7-WP6). The audit event's tag is main's last plus one when it
merges. Formats follow merge order, so a package that lands first moves them again ("`format-order`").

**Days, in the two-release order.**
1. One site day on graft-m4a's three sites from the base, with `--insights` kept (the lead), `GRAFTYARD_REPO_AUDIT=1`
   beside the existing `GRAFTYARD_AUDIT=1`, and the `AUDIT_STREAM` binding (`graft_m4a_audit`, bound since day 23). Then
   `FormatsEnable` of 32.55 and 0x12.21.
2. One edge day from the base.
3. The agents half on the runner account (prefix `graft-m4a-agents-`, as `lm3-gate.md`): `graft-agents-front`,
   `graft-controller` (`OrgSlots` migration `v2`, `ORG_CONCURRENCY` `{"m3org": 2}`, both key slots bound), the agents
   `graft-ops` with `"webhook_secret"` bound (F194), all from the base. These are agents-account versions, not site
   days.

**Cells.** Each is one numbered step of a driver `tests/am3/hosted/lf19.sh <tag> <step>` built on `gate-row.sh`.
1. **Assignment, both ways.** A GraphQL client (`fetch` with a stock query) lists `suggestedActors(capabilities:
   [CAN_BE_ASSIGNED])` on `m3org/lf19-<tag>` and gets `graftyard-agent`, then `replaceActorsForAssignable` with
   `actorLogins: ["graftyard-agent[bot]"]` and an empty `agentAssignment`. `gh api graphql` runs the same two, the
   documented `gh` path for assigning a Bot on GHES (F190, the lead's ruling).
   Then REST `POST .../issues/{n}/assignees`. Pass: each assignment commits and starts a task.
2. **Rotation under a running task.** Hold one task with the scripted harness in hold mode. `graftyard agents rotate`
   for each App, the operator's `PutApp`, then the signed `Rotate` to slot 1 for each key, with no manual `PATCH`
   (F194). Pass: both intents reach `IntentDone` with the scripts' version ids unchanged, `GET /app/hook/config` shows
   `graftyard-agent`'s secret set once its intent ends and a signed delivery reaches `graft-controller` after it, and
   the held task's next push is acked after each switch. The time from the `PutApp`'s commit to the hook step is
   recorded.
3. **Audit.** After cell 2's acked push, read the R2 sink `graft-m4a-audit` for the push's `git.push` row. Pass: the
   row carries `actor_is_agent: true`, `actor_is_bot: true`, `agent_session_id` equal to the task's session, and
   `programmatic_access_type: "GitHub App server-to-server token"`.
4. **Failing tests.** `.github/agents/graftyard.yml` on the base with `test: exit 1`, then a task. Pass: the harness's
   push is refused with "tests have not passed" and no ref under the task's prefix moves; a control repository with
   `test: true` pushes.
5. **Caps.** Three tasks on m3org, capped at 2, in hold mode. Pass: two run and the third stays `queued` until one is
   released, then starts; at no read do three run.
6. **Vendor A2.** The L0-07 driver (`tests/m0/wp15/l007-vendor.ts`, Claude's manifest) pointed at graft-m4a's host
   instead of the prototype: the manifest through `/settings/apps/new` as m3-admin, the conversion, install, mark it
   `AgentApp` with `confine: refs/heads/claude/**`, mint, push, open a PR, write and read a check run, then
   `DELETE /installation/token`. Pass: every step answers as GHES does, with octokit and git only. `graftyard/overlap`
   is not served until AM4-WP2's insights consumer, so that read is recorded, not counted.
7. **N+1.** With two tasks held, submit the pre-signed `ControllerPointer` to N+1. Pass as F191 reads: each box stops
   its Sandbox within one `HEARTBEAT` plus `POINTER_TTL`, and no push lands on N+1.
8. **Teardown and sweep.** Delete the row's repositories, uninstall the Apps, delete every `graft-m4a-agents-` script
   and container application, list every running shard container and Sandbox on graft-m4a and the runner account, kill
   each, and fail loudly while any remains.

**Cost.** Prices from `research/prices.json`; history from `lm3-gate.md` row A ($1.85 with no days) and
`lm3-inrepo.md` ($0.79 to $2.91 with a site day and an edge day).

| Item | Estimate |
| --- | --- |
| One site day and one edge day on graft-m4a | $0.30 to $0.60 |
| Agents half: three deploys, two rotations, teardown | $0.20 to $0.40 |
| Sandboxes: about 8 tasks, held up to 30 minutes each, `standard-2` | $0.40 to $0.80 |
| Requests and pushes for the seven cells, and a shard warm about 90 minutes | $0.40 to $1.00 |
| Audit stream and sink reads | under $0.05 |
| **Total** | **$1.30 to $2.85**, stop **$4.00** over a baseline read at the start |
