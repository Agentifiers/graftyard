# M7-WP3: the first hosted managed row (2026-12-04)

Run on the lead's GO of 2026-12-04 (`tests/m7/results/m7-wp3-managed-row-plan.md`, "What the lead ruled"), after the
fork thread handed graft-m4a over at 20:16Z. graft-m4a is the front. The cell `graft-cell` is in the vault account
(sites 3 to 5, cell bits 1), which is also the cell's agents account. The cell's edge ran `MANAGED=on` without
`RATE_LIMITS`, and `graft-cell-controller` ran `TENANT_KEYS=on`. Stops: $3 on graft-m4a and $1 on the vault account's
`graft-cell` prefix. Deploys came from main `60f63492`. The driver is `tests/m7/managed/row.sh` and `driver.mjs`, tag
`m1`. Logs are in `tests/m7/raw/mrow-m1/`, one line per driver request in `run/requests.jsonl`.

**Result: every check passed on the second run (`m1r3`), 0 failed.** Managed mode's public-service rules hold behind a
hosted front: the cell refused anonymous git past 600 an hour and past 8 concurrent POSTs, and creations and forks
past 50 an hour, each with `Retry-After`. Per-tenant App keys hold: each tenant's key minted only for its own
installation, and the App's own key minted for none. The content limits did not run behind the front, as the lead
ruled (option (c)): a new account's 22 labels in one minute all answered 201. Cost: $0.08 on graft-m4a, $0.04 on the
vault account. graft-m4a and the vault account read back as they were at the start, apart from the row debris below.

## What ran

| Step | When (UTC) | What |
| --- | --- | --- |
| State | 20:27:00Z | Revert targets: site a `040f4836`, b `16678fad`, c `de139973`, edge `5a1de79d`, each at 100%. Release view count 651, `Keys` generation 32, `Keys.ring` [], no controller pin. Vault account empty: no scripts, buckets, stores, Durable Object namespaces, containers or queues. graft-m4a's day total $4.75 |
| Init | 20:27:38Z | The cell install, local only: a new customer key, six ring seeds, and a genesis with system chains on 3 to 5, signed. `sites ring-check` passes |
| Store, keys | 20:27:58Z | The vault account's `graft-cell` store with the three cell seeds, and `graft-mrow-ring-0` on graft-m4a. graft-m4a's `Release`: a `Keys` adding the cell's three ring keys at index 1583, generation 33 |
| Cell sites | 20:28:21Z to 20:33:30Z | `graft-cell-site-{3,4,5}` (test-faults, `GRAFTYARD_CELL=1`), the cell's shard image pushed to the vault account's registry (`sha256:f338d776…`). Crons emptied, `workers.dev` off |
| Ops | 20:33:54Z | `graft-cell-ops`, the `/mint` stand-in, no public route |
| Cell edge | 20:38:21Z | `graft-cell-edge` with `MANAGED=on`, `OPS` bound to `graft-cell-ops`, and a `BED_TOKEN`. `release post` of the cell's genesis answered 201 |
| Ratebed | 20:41:08Z | `graft-cell-ratebed` bound to `graft-cell-site-3`'s `RateCounter`: 404 without its token, the counter's state with it |
| Controller | 20:41:28Z | `graft-cell-controller`: `TENANT_KEYS=on`, `TaskBox` and `OrgSlots`, no container application. `/_controller/status` 404 without the token and 200 with it; a webhook with no secret bound 503 |
| Front site day | 20:43:10Z | graft-m4a's three sites from `60f63492` (test-faults): every live variable and binding kept, plus the cell's sites in `GRAFTYARD_SITES`, `--ring-public` and `--keys`. New versions `d5528a3c`, `af4a4d88`, `8e20a5a3`; no plain-text variable changed but `GRAFTYARD_SITES` |
| Front edge day | 20:44:52Z | graft-m4a-edge `07911177`: every live variable kept, plus `GRAFTYARD_CELL=0`, `GRAFTYARD_CELLS` naming cell 1, `RATE_LIMITS=on` and `RING_KEY`. `MANAGED` stays unset on the front. `/meta` 200 |
| Run 1 (`m1`) | 20:45:41Z | Stopped after the seed: the driver asked for a second client address over IPv6, and the orb has no IPv6 route out (`ENETUNREACH`). Its every connection leaves through one proxy, so it has one egress address, IPv4. Not a row failure; see "Client addresses" |
| Run 2 (`m1r3`) | 20:51:59Z | **Every check passed.** The concurrency check ran first, on the address's fresh key, then the hour window on the same key |
| Undo | 20:57:24Z | `DeleteAgentApp` for both runs' row Apps; the workspace App's record key then minted on tc again (201). A customer-signed `Keys` with `ring: []` at index 1586, generation 34; `Keys.ring` read back equal to the start |
| Revert | 20:58:04Z to 20:58:17Z | `wrangler rollback` of graft-m4a-edge to `5a1de79d` and the sites to `040f4836`, `16678fad`, `de139973`, each at 100% with the start's plain-text variables; `workers.dev` off again on each site |
| Teardown | 20:58:59Z | Every `graft-cell-` script (the three new ones included), queue, container application, bucket (52 objects), the cell's secrets and the `graft-cell` store; `graft-mrow-ring-0` on graft-m4a. Vault account read back empty, Durable Object namespaces included |
| Shard sweep | 21:00Z | `teardown.py --sweep --shardkill`: no shard container running; the shardkill Worker deleted |

## Results (run `m1r3`)

| Check | Result |
| --- | --- |
| The cell's repositories, created through the front by `POST /user/repos`, carry cell bits 1 | `35184372285440`, `35184372350976` |
| With 8 leases held, an anonymous upload-pack POST | 429, `retry-after: 5` |
| With one lease free | 200, and 7 leases held after: its own given back when its answer ended |
| Anonymous advertisements at 598 of 600 | 200, 200, 429; the 429 carries `Retry-After` 3184 and a plain-text body, no git byte |
| An authenticated fetch from the spent address | 200 |
| The front's own `/meta` from the spent address | 200 |
| Creations into one owner at 49 of 50; a fork into it | 201, then 429 (`Retry-After` 2323); the fork 429 |
| A new account's 22 labels in one minute through the front (measured) | 22 of 22 answered 201: no content limit behind the front, as ruled |
| A second `agents tenant` for ta | the same keys |
| The controller's `OrgSlots` signed a JWT for ta and tb | yes |
| Each tenant's JWT on its own installation; on the other tenant's | 201; 401 (both tenants) |
| The row App's own key on ta, tb and tc (tc has no tenant key) | 401 each |
| `GET /orgs/{org}/installation` | the tenant's own key 200 with its id; the other's and the App's 401 |
| The non-agent App with its record's key | 201 |
| The tenant route without the token; tc's JWT, never drawn | 503 with no key; 404 |
| F245: tb's `OrgSlots` storage wiped | its JWT 404 at once |
| A JWT signed with tb's lost key, before the new key commits; after | 201; 401 |
| F245 timing, hosted | wipe to `agents tenant` 4.7 s, the commit 1.8 s, to the next 201 mint 6.6 s (first try): 13.1 s in all |
| F243: five label writes on the owner's repository through the front | 201 each |
| Pages at `per_page=2` | 3, each 200, `/repositories/{id}` after the first, the five labels once each |
| Unexpected 5xx | none |

Mints through the front took p50 2.0 s and at most 6.4 s over 12 calls. Each one is a front edge, a signed call to the
cell's edge, a ring read of the installation row on the front's `Names`, the owner's `Authz` in the cell, the
install's `AgentApp` rows on the front's install `Authz`, and the mint.

## Client addresses

The rehearsal used two addresses, as managedbed does. Hosted, the orb has one: `curl -6` and `curl -4` answer with
the same IPv4 address through the orb's proxy, and a direct IPv6 connection has no route (run 1's `ENETUNREACH`). The
driver now uses that one address hosted (`addresses()`, `b: null`). Concurrency runs first, while the key's hour
window is fresh, then the hour window on the same key. Only the "another address is not refused" control is lost; it
stays the rehearsal's (`tests/m7/managed/bed.sh`), where two addresses exist; the rehearsal with the changed driver
still passes in local workerd (32 checks, 0 failed, 0 wasm traps, 2026-12-04). Run 1 failed once on this cause and run 2
passed, so the twice-on-one-cause stop did not apply.

## F244 and the content-limit miss

F244's limits are still guesses: one orb address cannot show whether a large network's shared address hits 600
anonymous git requests an hour, 50 creations an hour, or 5 signups an hour. What the row settles is where each rule
runs behind a front: anonymous git and creations count in the cell's `RateCounter`s and refuse there, and the content
limits run nowhere (22 of 22 labels admitted). The lead asked for a costed (a) versus (b):

| | (a) The front counts issue-family writes | (b) `RATE_LIMITS=on` in each cell |
| --- | --- | --- |
| Where the count lives | The front's `RateCounter` for the caller's key, the same object that already counts the caller's REST window | The cell's `RateCounter`s, beside its managed git and creation counters |
| What it needs | The front must know a request is an issue-family write before it forwards it: a route table of the content-creating writes on the front, kept in step with the cell's `content` check (today one call site, `workers/edge/src/api.rs`) | Nothing new on the edge: `RATE_LIMITS=on` on the cell's edge. Every REST request in the cell also counts its `core` window there, a second count of what the front already counts, and the cell's `x-ratelimit-*` headers are replaced by the front's |
| A new account's reduced limits | The front reads the account's creation time from its `Identity` chain, in the cell, over a ring call per isolate per account | The cell reads it locally, as it does today |
| A user writing to two cells | One window across cells, as GitHub counts | A window per cell: up to 80 × cells a minute |
| Cross-account on the write path | No: the front counts before it forwards, as for `core` | No |
| Cost (B0 prices, `research/prices.json`: Durable Object requests $0.15 per million) | Each isolate flushes a key every `RATE_FLUSH` (20) requests or 1 s, so 1 million content writes add at most 50,000 counter requests on the front, about $0.008, plus a share of the `core` flushes it already sends | The same flushes for content writes, plus a second `core` count in the cell for every REST request it serves: at most 50,000 counter requests per million REST requests, about $0.008 per million, paid twice for `core` |

Both are cheap; the difference is correctness, not cost. (a) keeps one window per caller across cells, which is what
GitHub's secondary limits mean, at the price of a route table on the front. (b) is a variable change, but its window
is per cell. A recommendation: (a), when the lead decides; until then (c) stands.

**Ruled (2026-12-04): (a)**, since (b)'s per-cell windows let a caller write cells × the limit, which is not SHARED's limit. Built at $0 as "`front-content`" (`decisions/DECISIONS.md`); `tests/cellbed/run.sh` shows a new account's 21st label a minute across two cells refused by the front.

## Row debris kept in graft-m4a's history

These records and slugs stay in graft-m4a's install `Authz` (`authz:1`) and `Names` history, as the lead allowed.
Their `GraftyardRun` rows are undone (`DeleteAgentApp`):

- run `m1`: `mrow-m1-agent` (8126464), `mrow-m1-workspace` (8192000), `mrow-m1-ci` (8257536);
- run `m1r3`: `mrow-m1r3-agent` (8323072), `mrow-m1r3-workspace` (8388608), `mrow-m1r3-ci` (8454144).

Also kept, as F284's test accounts were: the users `mold-m1`, `mnew-m1`, `mold-m1r3`, `mnew-m1r3` and the orgs
`ta-`, `tb-`, `tc-m1` and `-m1r3` on graft-m4a's `Names` and `Tokens`. Their `Authz` chains and repositories lived in
the cell and went with it. Two `Keys` entries on graft-m4a's `Release` (indexes 1583 and 1586) are the ring add and
its undo.

## Spend

| | Start | End | The row |
| --- | --- | --- | --- |
| graft-m4a (prefix, day total) | $4.75 | $4.83 | $0.08 (stop $3) |
| vault account, `graft-cell` prefix | $0 | $0.04 at its peak, $0 after the teardown removed the scripts it reads | $0.04 (stop $1) |

## Hand-back state

graft-m4a reads back as handed over: sites `040f4836`, `16678fad`, `de139973`, edge `5a1de79d`, ops `ac4cd9a5`, each at
100%, the start's plain-text variables, `workers.dev` off on the sites, `Keys.ring` [], 0 shard containers.
`~/.graft-m4a/site-builds.json` records `5385102c` for all three sites again (the front site day had recorded
`60f63492`, and the rollback restored the `5385102c` builds). The store's `graft-mrow-` secret is gone; the other new
store entries since `state` are graft-m7w4's, another row's.
