# M7-WP3: the first hosted managed row, and what is left of the gate (plan only, 2026-12-04)

The lead asked for what is left of M7-WP3's gate at $0, and for a plan for the first hosted managed row: a cell's edge
with `MANAGED=on`, its controller with `TENANT_KEYS=on`, and managedbed's and tenantbed's checks run against the
hosted cell. The lead approved the plan (2026-12-04, "What the lead ruled" below). The three $0 items are built and
pass ("The $0 items, run"). The hosted row ran on 2026-12-04 and passed: `tests/m7/results/m7-wp3-managed-row.md`.

## What is left of M7-WP3

| Item | State | What closes it |
| --- | --- | --- |
| BF-66 | Passed hosted (`tests/m7/results/m7-wp3-bf66.md`) | Done |
| BF-9's managed-cell half | Passed hosted, 27 of 27 (`tests/m7/results/m7-wp3-f284.md`) | Done |
| Cell pointers (piece 1) | Built, cellbed 32 of 32, plant376 | Done |
| Managed public-service rules (piece 5, `managed-rules`) | Built, managedbed 15 of 15, plaindiff 0 differences | The hosted row below |
| Per-tenant App keys (piece 2, `tenant-app-keys`) | Built, tenantbed passes, plant447 5 of 5; merged as 5385102c | The hosted row below |
| Takedowns and public content behind a CDN (pieces 3 and 4) | Not built. The lead gave them repository format 32.60, `RepoEvent` tag 59 and network 33.2 (none is on main yet) | Build at $0, then BF-89's local bed row; hosted later on the lead's call. F301 (country 451) |
| Data Localization Suite for EU cells (piece 6) | A runbook only (F300). DLS is an Enterprise zone product | The operator decides on the spend |
| F243 (the one 404 through the front) | The 503-retry half is built | Closes when a hosted run names the read. The row below repeats F284's writes and keeps `x-graft-trace` |
| F244 (managed limits are guesses) | Open | The row below records each rule's 429s and their keys |
| F245 (`OrgSlots` storage loss or rename) | Open | The row below, once the wipe route below exists |

## The row

**Install.** Same as F284: graft-m4a is the front, and the cell `graft-cell` is in the vault account (sites 3 to 5,
cell bits 1). Every `graft-cell-` resource is created and deleted inside the row. No new Cloudflare account. The
vault account stands in as both the cell's account and its agents account. In the design each cell has its own
agents account (`design/AGENT-LAYER.md`, "Deployment modes", managed), but the operator's no-new-accounts ruling
rules that out for test rows. The runner account is not used: its `graft-agents-m4a-*` scripts and `OrgSlots`
namespace are gone (read-only API read, 2026-12-04), and its one Secrets Store is `graft-runners`'.

**What runs where.**

| Script | Account | Config |
| --- | --- | --- |
| graft-m4a's three sites | install | F284's front site day: the cell's sites as `Https` in `GRAFTYARD_SITES`, `--ring-public`, `--keys` |
| graft-m4a-edge | install | F284's front edge day: `GRAFTYARD_CELL=0`, `GRAFTYARD_CELLS` naming cell 1, `RATE_LIMITS=on`, `RING_KEY`. `MANAGED` stays unset on the front (see "Out of this row") |
| `graft-cell-site-{3,4,5}` | vault | F284's, from main (test-faults). Their `RateCounter` class (migration v7) holds the cell's managed counters |
| `graft-cell-edge` | vault | F284's, plus `MANAGED=on`, `OPS` bound to `graft-cell-ops`, and `--test-faults`. `RATE_LIMITS` stays off, per the lead's ruling that content limits do not run in cells |
| `graft-cell-controller` | vault | `workers/controller`'s test-faults build with `TENANT_KEYS=on`, the `TaskBox` and `OrgSlots` classes, and a `STATUS_TOKEN` secret, as tenantbed configures it. No container application: the row starts no task, so no `TaskBox` starts a Sandbox. `workers.dev` is on so the CLI can reach `/_controller/tenant/{org}`. Every route but `/_controller/status` refuses a caller without `STATUS_TOKEN`, and the webhook route answers 503 without a `WEBHOOK_SECRET`, which this row never binds |
| `graft-cell-ops` | vault | tenantbed's `graft-ops` stand-in: `/mint` answers a fake token for the grant it received. The row checks who may mint, not the token. A real cell `graft-ops` needs a new `MintWrapKey` and a `PutVerifyingKey` on the front's `Tokens` shard 0, which is permanent state on graft-m4a. That waits for a row that uses the token |
| `graft-cell-ratebed` | vault | A scratch Worker bound to `graft-cell-site-3`'s `RateCounter` (`/flush`, `/hold`, `/release`, `/push_state`, behind a token), as BF-66's `graft-m4a-ratekill` was. It brings a key's count to one below its limit, so each check costs two requests, not hundreds |

**Steps.** These are F284's `tests/m7/f284/row.sh` steps, copied to `tests/m7/managed/row.sh`, with these changes:

1. `state`, `init`, `store` and `keys` as in F284. The cell's install is new, with a new customer key and new ring seeds.
2. `cellsite` as in F284.
3. `celledge` as in F284, plus `--var MANAGED=on --ops graft-cell-ops`. Then `ops`, `ratebed` and `controller` deploy
   their scripts. The `controller` step sets `STATUS_TOKEN` from a 0600 file and never echoes it.
4. `frontsite` and `frontedge` as in F284. These are graft-m4a's site day (every member resets once) and edge day.
5. `seed`. On the front, through m4a's `/_bed/identity`: two row Apps (`graft-mrow-<tag>-agent` and
   `-workspace`) on graft-m4a's install `Authz`, each with a `GraftyardRun` `AgentApp` row, plus a third App that is
   not an agent App. Also on the front: the logins, `Placement` rows naming sites 3 to 5, PATs, and the installation
   rows of orgs `ta`, `tb` and `tc` and users `mold` and `mnew`. In the cell, through the cell edge's
   `/_bed/identity`: their `Authz` chains, `mold`'s two-day-old `Identity` and `mnew`'s new one, and `mold/pub`
   (public) and `mnew/r`. Then `graftyard agents tenant` against `graft-cell-controller` for `ta` and `tb`, and each
   `SetTenantAppKey` it writes, committed as the operator.
6. `run`: `tests/m7/managed/driver.mjs` (below).
7. `undo`: a customer-signed `Keys` that restores the start's ring, as in F284. Also `DeleteAgentApp` for both row
   Apps on graft-m4a's install `Authz`, so its `GraftyardRun` set reads back as it was at `state`.
8. `revert`: `wrangler rollback` of graft-m4a's edge and sites, read back, with `workers.dev` off again (F284's second
   site day).
9. `teardown`: everything `graft-cell-` in the vault account, now including the controller, ops and ratebed scripts
   and the controller's `TaskBox` and `OrgSlots` namespaces. The step then reads the vault account back as it found
   it, and does the same for m4a's `graft-f284-`-style secrets (renamed `graft-mrow-`).
10. `cost`.

**Checks** (`driver.mjs`). Every request goes to the front, so the cell sees each one as a verified front call with
the orb's real address. The checks change only where managedbed faked an address.

- *Anonymous git* (cell, `RateKey::Git`). With `rate:git:<orb IPv4>` filled to 598, three upload-pack
  advertisements for `mold/pub` answer 200, 200, then 429 with `Retry-After` and no git byte. The controls answer
  200: the same request over the orb's IPv6 address (another key, its /64), an authenticated one, and a front owner's
  public repository from the IPv4 address (graft-m4a's edge has no `MANAGED`).
- *Concurrency.* With 8 leases held on the IPv6 key, a `POST git-upload-pack` answers 429 `concurrent`. With one
  lease released it goes through, and its lease comes back (7 held).
- *Creations and forks* (`RateKey::Creates`). With `mold`'s count at 49, `POST /user/repos` answers 201, then 429,
  and a fork into `mold` answers 429.
- *A new account's content limits.* Expected to answer 201 past 20 a minute, because the cell's edge runs without
  `RATE_LIMITS` and the front does not count issue-family writes. This measures F244's "With cells" gap and is not
  expected to pass. The row reports it so the lead can decide where the content limits count (below).
- *Tenant keys* (cell, `MANAGED=on`): tenantbed's checks 1 to 4 through the front. Each tenant's JWT, from
  `/_controller/tenant-jwt/{org}`, mints for its own installation and answers 401 on the other tenant's. The row App's
  own key answers 401 on `ta`, `tb` and `tc`. `GET /orgs/{org}/installation` takes only the tenant's own key. The
  non-agent App mints with its record's key. The controller checks also run: a second `agents tenant` returns the same
  keys, a request without the token gets no key, and `tc`'s JWT answers 404.
- *F245.* Wipe `tb`'s `OrgSlots` storage (a new test-faults route, below), then time three things: the moment `tb`'s
  JWT answers 404, the rerun of `agents tenant`, and the operator's commit until the next 201 mint. The old key must
  answer 401 once the new one is committed.
- *F243.* F284's five label writes and three pages through the front, with `x-graft-trace` and `server-timing` kept on
  any answer of 400 or more.
- No 5xx outside the checks that expect one. A 5xx that the $0 rehearsal (below) does not reproduce is the row's
  stop, and the row reverts at once.

**Before the GO, at $0.** These are built and run first. Plant ids come from 450 and up and F ids from 319 if needed
(the lead's id shifts of 2026-12-04).

1. **A cell rehearsal in local workerd.** cellbed's cell 1 with `MANAGED=on`, the controller and the ops stand-in, and
   the driver's checks run through cellbed's front. Every check above runs, with `x-bed-ip` in place of the orb's two
   addresses. This proves three things no bed has run yet:
   - the managed checks behind a front;
   - an installation that routes through the front's `Names` to the cell;
   - the cell edge's read of the install's `AgentApp` rows. That read goes over ring calls to the front's install
     `Authz`: `install_authz` reads account 1's `Placement` on the front's `Names` [inference from
     `workers/edge/src/lib.rs`, `install_authz`; not yet run].
2. **The F245 wipe route.** A test-faults `/_controller/tenant-wipe/{org}`, behind `STATUS_TOKEN`, that deletes the
   org's `OrgSlots` storage. It is checked in tenantbed.
3. **`tests/m7/managed/row.sh` and `driver.mjs`,** with `bash -n` and a dry `state` step (read-only API calls).

**Cost.** F284 cost $0.13 on graft-m4a (two site days and an edge day) and $0.02 on the vault account. This row adds:

- three small Workers;
- two Durable Object namespaces with a few dozen objects;
- a few hundred more requests;
- possibly one git shard container in the vault account for a few minutes, if an advertisement wakes `mold/pub`'s
  shard. It uses F284's image, pushed again by `cellsite`.

By the B0 prices in `research/prices.json`, that is under $0.10 more. **Estimate: under $1 in total. The stops are
$3 on graft-m4a and $1 on the vault account's `graft-cell` prefix**, counted from each day total at `state`, as in
F284. Both sit under the row's $10 and each install's $40 a day. The row also stops on any graft-m4a member that has
not re-elected 10 minutes after the site day.

## The $0 items, run (2026-12-04)

**1. The rehearsal, `tests/m7/managed/bed.sh`: every check passes, 0 wasm traps.** It is cellbed (`tests/cellbed/run.sh`,
read as text and edited, as managedbed edits coldwrite's bed) with cell 1 run as the hosted cell will be: `MANAGED=on`
without `RATE_LIMITS`, `OPS` bound to `tests/m7/managed/ops.mjs`, its sites' `RateCounter` bound to the edge and to
`tests/m7/managed/ratebed.mjs`, and the controller's test-faults build with `TENANT_KEYS=on` in its own process. The
front's zone sets `cf-connecting-ip` from `x-bed-ip`. `driver.mjs` is the same file the hosted row runs, with
`mode: "bed"`:

| Check | Result |
| --- | --- |
| The cell's repositories (created through the front by `POST /user/repos`) carry cell bits 1 | yes |
| Anonymous advertisements at 598 of 600 | 200, 200, 429; the 429 has `Retry-After` and a plain-text body, no git byte |
| The other address; an authenticated fetch from the spent one; the front's `/meta` from it | 200, 200, 200 |
| With 8 leases held, an anonymous POST; then with one free | 429 `retry-after: 5`; 200, and 7 leases held after (its own given back) |
| Creations into one owner at 49 of 50; a fork into it | 201, 429 (`Retry-After` 158); 429 |
| A new account's 22 labels in a minute behind the front (measured) | all 201: the content limits do not run behind a front, as ruled (option (c)) |
| A second `agents tenant` for ta | the same keys |
| Each tenant's JWT on its own installation; on the other's | 201; 401 (both tenants) |
| The row App's own key on ta, tb and tc | 401 each |
| `GET /orgs/{org}/installation` | the tenant's own key 200 with its id; the other's and the App's 401 |
| The non-agent App with its record's key | 201 |
| The tenant route without the token; tc's JWT (never drawn) | 503, no key; 404 |
| F245: tb's `OrgSlots` wiped | its JWT 404 at once; a JWT signed before the wipe still minted (201) until the new key committed, then 401 |
| F245 timing (local, so the floor) | wipe to `agents tenant` 4.7 s, the commit 1.6 s, to the next 201 mint 3.6 s: 10.0 s in all |
| F243: five label writes through the front; pages at `per_page=2` | 201 each; 3 pages, each 200, by id after the first, the five labels once each |
| Undo: `DeleteAgentApp` for both row Apps; the workspace App's record key on tc (no tenant key) | committed; 201, where the run answered 401 |

What the rehearsal proves that no bed ran before: the managed rules behind a front (the cell sees the front-signed
client address); an installation registered on the front's `Names` and installed on a cell owner's `Authz`, minted
through the front; and the cell edge's read of the install's `AgentApp` rows on the front's install `Authz`, over ring
calls. The plan called that last one an inference; it holds.

One finding for F245, not a failure: a JWT the lost key signed keeps minting until the new key commits, because the
edge verifies against the committed `TenantAppKey`, not the controller's storage. So a lost `OrgSlots` stops new JWTs
(the tenant's tasks cannot mint) but revokes nothing. The hosted run times the same steps.

**2. The wipe route.** `POST /_controller/tenant-wipe/{org}` (test-faults, `STATUS_TOKEN`, `TENANT_KEYS=on`) deletes
the org's `OrgSlots` storage (`workers/controller/src/worker.rs`, `orgslots.rs` `/tenant/wipe`). tenantbed checks it:
without the token it does nothing; with it the org's JWT is 404 until `agents tenant` draws new, different keys.
ctlboot passes in both modes, and the controller's wasm clippy with and without test-faults.

**3. `tests/m7/managed/row.sh` and `driver.mjs`.** row.sh is F284's `row.sh` with its steps kept and these added:
`ops`, `ratebed` and `controller` (the vault account's three new scripts), `MANAGED=on` and `--ops` on `celledge`, the
driver's `run` and `undo`, and the new scripts and their Durable Object namespaces in `teardown`. Its secrets on
graft-m4a are `graft-mrow-`. `bash -n` passes. The `state` step's dry run waits for the GO: it saves the row's start
(spend and revert targets) on its first run, so it runs on the day the row runs.

**What `agents init` would add that the minimal controller leaves out, and why no check reads it.** `deploy.mjs
--taskbox` would add the `TaskBox`'s Sandbox container application and image, `WEBHOOK_SECRET`, `AGENT_APP_KEY`,
`WORKSPACE_APP_KEY` and `MODEL_KEY` from a store, `AGENTS_FRONT`, the App ids, `HARNESS`, `GRAFTYARD_HOST` and
`ROUTE_OTHERS`; `agents init` itself the agents `graft-ops`, `graft-agents-front`, a release bucket and the store. The
row's controller routes, `/_controller/tenant/{org}`, `tenant-jwt` and `tenant-wipe`, read only `STATUS_TOKEN`,
`TENANT_KEYS` and the `ORGSLOTS` binding (`workers/controller/src/worker.rs`, `fetch`), and the edge's checks read the
committed `TenantAppKey` rows and the install's `AgentApp` rows, which the driver seeds. The `TaskBox` class is bound
because `entry.mjs` exports it; no task starts, so no box runs, and no container application exists to start one. A
webhook answers 503 without `WEBHOOK_SECRET`, which the `controller` step checks.

## Out of this row

- **Signup limits.** The front serves signup, so its limits would need `MANAGED=on` on graft-m4a's edge. graft-m4a
  has no account mail: its `FORMATS_ENABLED` has no 20.5, and it has no `EMAIL_REPLY_KEY` and no `EMAIL` binding.
  Turning mail on is its own day. managedbed's signup checks stay the evidence until an install with mail runs them.
  The orb also has one autonomous system, so a hosted per-ASN check could not show a second network.
- **A real cell `graft-ops`.** See "What runs where".

## What the lead ruled (2026-12-04)

1. GO once the $0 items pass, with the stops and revert triggers as written. graft-m4a goes to WP6 (F254 piece 5),
   then the fork thread's F305 row, then this row; the lead says when it is ours. The vault account is the cell and
   its agents account.
2. The row App records and slugs may stay in graft-m4a's install `Authz` history. The results name them as row debris:
   `mrow-<tag>-agent`, `mrow-<tag>-workspace` and `mrow-<tag>-ci`, with their ids (`driver.mjs undo` prints them).
3. A minimal controller in the vault account, carrying everything tenant keys and `OrgSlots` need (listed above).
4. Content limits behind a front: (c) for now. They stay off; the row measures the miss (check 4), and after it the
   lead gets the measured miss and a costed (a) versus (b).

Pieces 3 and 4 keep repository 32.60, tag 59 and network 33.2 and follow this row, with BF-89's local bed row. The DLS
spend (piece 6, F300) is the operator's.

## Decisions for the lead (as asked, now ruled above)

1. **GO for the row as planned:** graft-m4a as the front, the vault account as the cell and its agents account, the
   stops above, after the three $0 items pass. Is graft-m4a free, or is it still WP6's for F254 piece 5?
2. **Row Apps on graft-m4a's install `Authz`.** The cell's `AgentApp` rows live on the front's install account. Two
   App records and their slugs stay in graft-m4a's history, as F284's test accounts did. Their `GraftyardRun` rows are
   undone with `DeleteAgentApp`. Allowed?
3. **A minimal controller in the vault account.** It has `workers.dev` on behind `STATUS_TOKEN` and no container
   application, and it is deleted at the stop. The alternative is the full `graftyard agents init` set (front,
   controller, agents `graft-ops`, release bucket, App keys in a store), which this row does not need.
4. **The content limits behind a front.** The row is expected to measure that they do not run in a cell. Where should
   they count?
   - (a) The front counts issue-family writes in its own `RateCounter`s. It already counts the REST window there.
   - (b) `RATE_LIMITS=on` in the cell, counted in the cell account.
   - (c) Leave them off behind a front, and record that in `managed-rules`.
