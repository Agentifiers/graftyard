# M7-WP14, deployments with required reviewers (BF-86's deployment clause): the design before code

This file sets out the shapes before any code is written (`AGENTS.md`, "How to change the design"), for the lead's review. BF-86's clause is "a deployment to an environment with a required reviewer": pass when "the job waits for approval", fail on "an unapproved deployment job" (`build/BUILD-PLAN.md`, M7-WP14). SHARED's `rest:deployments` row (T1) asks for "Environments and deployments rows, approvals gate job queueing", with "a workflow with `environment:` protection and `gh api` deployment listing" as its oracle.

Nobody else holds this item. On 2026-12-05 I checked every open child thread of the lead:
- WP11 is on idle-restart fixes, WP1 on L0-10, WP12 on F229 network GC, and WP3 on the front-content row.
- The carried-rows thread is on the residency rerun, with the SAML design next.
- None of them mentions environments, required reviewers or deployments, and no `origin/` branch carries any of it.

## What exists today

- **Rows.** An environment exists only as the scope of a secret or variable (`env:<name>` on the core `actions_secret` and `actions_variable` rows, repository format 32.23; `crates/git/src/secrets.rs`). M4-WP3's design leaves protection rules unbuilt: "a job with `environment:` reads that environment's rows" with no approval (`tests/m4/results/m4-wp3-design.md`, Secrets and variables).
- **What the trigger sees.** `JobSpec.environment` holds the name when it is a literal. `crate::specs` drops a name that contains `${{`, so such a job reads no environment rows at all (`crates/actions/src/specs.rs`).
- **Two gates the shard already has.** Both hold jobs in the Actions shard, so the broker and `RunOwner` need no change:
  - `agent-ci` (0x15.13): `JobState::Held`, released by `ApproveRun`, an admin op the edge sends after its own write check.
  - `secrets-wait` (0x15.14): `JobState::SecretsWait`, released by `GateHeld`, expired by the leader's alarm through `QueueExpired`, and secrets read only once released.
- **What GHES 3.22 serves for this** (`ghes-3.22.json`):
  - `GET`, `PUT` and `DELETE /repos/{o}/{r}/environments/{name}`, plus the list.
  - `GET` and `POST /actions/runs/{id}/pending_deployments`.
  - `GET /actions/runs/{id}/approvals`.
  - The 4 deployment and 3 deployment-status routes.
  - 5 branch-policy routes and 5 custom-protection-rule routes.
  - Of those, none of the environment, deployment or review routes is served today; only the environment secrets and variables sub-routes are.
- **GitHub's documented rules:**
  - At most six reviewers, users or teams, and one approval from any of them releases the job.
  - `prevent_self_review` stops whoever triggered the run from approving it.
  - The wait timer is 1 to 43,200 minutes.
  - Admins may bypass unless the environment forbids it.
  - "All deployment protection rules must pass before a job referencing the environment is sent to a runner", and the job "cannot access environment secrets until one of the required reviewers approves it".
  - A rejected job fails the workflow, and a job not approved within 30 days fails.
  - [doc: GHES 3.22 "Deployments and environments", "Reviewing deployments", workflow syntax `jobs.<job_id>.environment`; docs.github.com "Deploying with GitHub Actions", "Using required reviews in workflows"]

## Shape

### The environment record (repository chain, core tier)

```rust
/// `PUT /repos/{o}/{r}/environments/{name}`: GHES's environment with its protection rules.
pub struct EnvironmentRecord {
    pub id: DbId,                          // the core tier's next id, as a hook's
    pub reviewers: SmallVec<[EnvReviewer; 6]>,
    pub prevent_self_review: bool,
    pub wait_timer: u16,                   // minutes, 0..=43_200
    pub can_admins_bypass: bool,           // GHES default true
    pub branch_policy: Option<BranchPolicy>, // None: every branch (see "Left out")
    pub created: Timestamp,
    pub updated: Timestamp,
}
pub enum EnvReviewer { User(AccountId), Team(TeamId) }
```

- **Commands and storage.** `IssueOp::PutEnvironment { name: EnvName, record }` and `DeleteEnvironment { name }` are admin only, as the secret ops are. They write the core `environment` row keyed by name through a new `RepoEvent::Environment { name, record: Option<..> }`.
- **Validation in `decide`.** At most six reviewers, `wait_timer` at most 43,200, and the GHES name limits that `issue_ops`' environment check already applies.
- **Deleting.** Deleting an environment deletes its `env:` secrets and variables in the same entry. After that entry commits, the edge sends `ActionsOp::EnvDeleted { repo, env }` to each of the repository's Actions shards, which fails every job waiting on that environment [doc: GHES 3.22 "Managing environments for deployment": "Deleting an environment will delete all secrets and protection rules associated with the environment. Any jobs currently waiting because of protection rules from the deleted environment will automatically fail."].
- **Created by a run.** "Running a workflow that references an environment that does not exist will create an environment with the referenced name" (same page). The trigger therefore appends an `environment` row with no rules for a literal name that has neither a row nor an `env:` scope. It is a bot command on the repository chain, as the check suite is, through `RunOwner`.
- **Listing.** The list route shows every `environment` row plus each `env:` scope that has a secret or variable and no row, the latter with no protection rules. A `gh secret set --env` environment therefore still appears, as it does now.

### The gate (Actions shard)

- **The snapshot at run creation.** `ActionsTrigger` already reads the repository on its leader when it creates a run. For each job whose environment has an `environment` row with reviewers or a timer, it records a snapshot of that row in the create's entry:

  ```rust
  ActionsOp::CreateRunGated { create: Box<ActionsOp>, gates: Vec<(JobId, EnvGate)> }
  ActionsEvent::EnvGates { run: RunId, gates: Vec<(JobId, EnvGate)> }
  pub struct EnvGate { env: EnvName, env_id: DbId, reviewers: SmallVec<[EnvReviewer; 6]>,
                       prevent_self_review: bool, ready_at: Timestamp /* entry time + wait_timer */,
                       admins_bypass: bool }
  ```

  The shard's `decide` then stays pure: it never reads the repository chain, and an edit to the rules after creation does not move a run already waiting. GitHub's behaviour on an edit mid-run is undocumented [inference]. A delete is documented, and `EnvDeleted` covers it.
- **The waiting state.** `JobState::EnvWait { needs, since, env: EnvName }` is appended. A gated job enters it where it would have become `Queued`: at creation when it has no needs, or at `NeedsMet`. The fold applies this from the `gates` map; the pure `transition` table gets the edges below. No runner matches a waiting job, so no runner holds the job's token or environment secrets until the gate passes.
- **Edges added to `transition`:**
  - `EnvWait` + `EnvApproved` → `Queued` once `ready_at` has passed. Otherwise the job stays in `EnvWait`, marked approved, and the leader's alarm commits `TimerDone` at `ready_at`.
  - `EnvWait` + `EnvRejected` → `Completed(Failure)`. Its dependents get `NeedsFailed`, so the run fails as GitHub's does.
  - `EnvWait` + `QueueExpired` → `Completed(Failure)` after `GATE_LIMIT`, 30 days [doc], not the 24 h `QUEUE_LIMIT`.
  - `EnvWait` + `EnvDeleted` → `Completed(Failure)`.
- **The review op.**

  ```rust
  ActionsOp::ReviewDeployments { run: RunId, envs: SmallVec<[DbId; 4]>, approve: bool,
                                 via: Option<EnvReviewer> /* None: admin bypass */, comment: Box<str> }
  ```

  The edge sends it as `ActionsActor::Admin(user)`, as it sends `ApproveRun`. `decide` refuses each of these:
  - an env id with no job of the run in `EnvWait`;
  - a `via` that is not in that job's snapshot;
  - `via = User(u)` with `u` not the actor;
  - `prevent_self_review` with the actor being the run's triggering actor (`ActionsFold::run_actor`, already recorded);
  - `via: None` when the snapshot says `admins_bypass: false`.

  The edge, not `decide`, checks team membership (from the owner's `Authz` fold) and admin status, as `ApproveRun` trusts the edge's write check. Each accepted review commits `ActionsEvent::DeploymentReviewed { run, envs, approve, user, comment, at }`, which `/approvals` lists, and an `EnvApproved` or `EnvRejected` for every waiting job of those environments.
- **Secrets.** `job_config` reads `env:` rows only for a job the gate released, or one that never had a gate. Release is the fold's record, as `released` is for `SecretsWait`. An approved job therefore gets its environment's secrets, and one that is waiting or rejected never does.

### Expression environment names (F257, proposed)

Today a job with `environment: ${{ ... }}` reads no environment rows, so with a gate it would run ungated. It skips the protection its environment asks for, which is BF-86's fail cell.
- The trigger evaluates the name at creation over the contexts it already has: `github`, `inputs`, `vars`, `strategy` and `matrix`.
- A name that needs `needs` cannot be known at creation. Such a job is created `EnvWait` against a placeholder gate that only an admin bypass releases, and it fails with an annotation naming the cause after `GATE_LIMIT` [inference: the safe side].
- The lead may prefer to fail such a job at once. I'd ask before taking F257.

### REST (the edge, GHES 3.22's bodies)

| Route | Behaviour |
| --- | --- |
| `GET /environments`, `GET/PUT/DELETE /environments/{name}` | Admin for writes, read access for reads. Rendered as `environment` with `protection_rules` (`required_reviewers`, `wait_timer`, `branch_policy`), `can_admins_bypass`, and `deployment_branch_policy` null |
| `GET /actions/runs/{id}/pending_deployments` | One `pending-deployment` per environment with a job of the run in `EnvWait`: `wait_timer`, `wait_timer_started_at`, `current_user_can_approve` (the same check the POST makes), and `reviewers` |
| `POST /actions/runs/{id}/pending_deployments` | `{environment_ids, state, comment}` → `ReviewDeployments`. 200 with the deployments it released. 422 when no job of those environments is waiting or the caller may not approve, as GitHub answers |
| `GET /actions/runs/{id}/approvals` | Each `DeploymentReviewed` of the run as `environment-approvals` |
| Run and job status | A waiting job is `waiting`, as `job_status` already renders `SecretsWait`. A run with a job in `EnvWait` and none running is `waiting` (in GHES's run `status` enum) |

The routes stay off until the edge's `FORMATS_ENABLED` holds both new formats, so no GHES response changes before that.

### Deployments (piece 2)

SHARED's oracle lists `gh api` deployments, and GitHub creates one deployment object per job that references an environment.
- **Rows.** Metadata-tier `deployment` and `deployment_status` rows on the repository chain, with `IssueOp::CreateDeployment` and `CreateDeploymentStatus`, serving the 4 plus 3 REST routes.
- **Who writes them.** `RunOwner`, which already appends check runs for each job, appends the deployment when a gated or environment job is created. It appends statuses as the job moves: `waiting`, `queued`, `in_progress`, then `success`, `failure` or `error`, with `environment_url` from the job's `url` once known.
- **Webhooks.** The `deployment`, `deployment_status` and `deployment_review` webhooks follow from those entries through `Webhooks`. They are already in `hooks.rs`' event list, but nothing sends them yet.
- **Timing.** This is a separate piece because BF-86's pass needs only the gate. I'd build it right after piece 1.

### Left out, each recorded with a reason

- **Branch policies** (5 routes; `deployment_branch_policy` non-null). `PUT` accepts only `null` here and answers 422 otherwise, with the routes 404 until built.
- **Custom deployment protection rules** (5 routes, the `deployment_protection_rule` webhook, `POST .../deployment_protection_rule`). They need GitHub App rule integrations and are in public preview on github.com [doc]. I'd ask before adding them.
- **`environment.deployment: false`.** This is newer than 3.22's syntax docs. A job always gets a deployment once piece 2 lands.

## Formats and ids I need from the lead

- One repository format for the `environment` row and its ops, at or above the newest on main. Main's newest is 32.59, F229 holds 32.60, and WP3's and others' reservations are yours to place.
- `RepoEvent` tag(s) at main's last position + 1 when it merges, and `IssueOp` tags.
- One Actions format, 0x15.16 if free: `CreateRunGated`, `ReviewDeployments`, `EnvDeleted`, `EnvGates`, `DeploymentReviewed`, `JobState::EnvWait`, and the `EnvApproved`, `EnvRejected` and `TimerDone` events.
- For piece 2: one more repository format, or the same one if both land together.
- F257 (above) is in my range. Plants: my 383–387 are used, so the new ones need numbers from you.

## Tests and proof, at $0 first

- **Native tests** (`crates/actions/tests/gates.rs`, beside the `agent-ci` and `secrets-wait` cases):
  - A gated job takes no runner and reads no environment secret while waiting.
  - A listed reviewer's approval queues it; a non-listed user, a non-member of a listed team, and a self-review under `prevent_self_review` are refused.
  - An admin bypass works, and is refused when `can_admins_bypass` is false.
  - A rejection fails the job, skips its dependents and fails the run.
  - The wait timer holds an approved job until `ready_at`, and the alarm releases it.
  - The 30-day expiry fails it.
  - Deleting the environment fails the jobs waiting on it.
  - A run naming a missing environment creates it with no rules.
  - A rule changed after creation does not move a waiting run.
  - Committed 0x15.15 history replays unchanged through the new `decide` (`AGENTS.md`, a new refusal runs on committed history).
- **REST bodies.** Each route's reply is validated against `ghes-3.22.json` with `crates/api/gh/validate.py`.
- **The runner.** An unmodified `actions/runner` 2.338.2 through `tests/m4/wp3/run-host.sh`: the gated job is not offered until approval, then runs and reads its environment secret.
- **A local bed on the real builds.** The edge and sites in local workerd with a runner. It sets up an environment with a required reviewer through `PUT /environments`, pushes a workflow, and checks:
  - the job reads `waiting`, and `pending_deployments` lists it;
  - the non-reviewer's `POST` gets 422;
  - the reviewer's `POST` releases it, and the run succeeds;
  - a second run is rejected and fails.
- **Before merge.** `edgeboot` (both modes) and the plants.
- **Hosted, only with your GO.** BF-86's deployment cell as one row on an existing test install with a runner, which I'd cost as a plan before running anything.

## Decision needed

1. The shape above: a snapshot at creation, the edge checking teams and admin, and the gate in the shard.
2. F257's handling of a name that needs `needs`: wait for an admin bypass, or fail at once.
3. The format numbers, tags and plant numbers.
4. Branch policies and custom rules out of this piece, as recorded.
