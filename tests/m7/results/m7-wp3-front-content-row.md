# M7-WP3: the front counts the content limits, hosted (2026-12-05)

Run on the lead's GO of 2026-12-05 for the front-content row (ruling (a), `decisions/DECISIONS.md`, "`front-content`").
graft-m4a is the front. Its edge ran `RATE_LIMITS=on` and, for this row only, `MANAGED=on`. The cell `graft-cell` is in
the vault account (sites 3 to 5, cell bits 1), with `RATE_LIMITS` off. The front's own cell 0 is the second serving
place. Stops: $0.50 on graft-m4a and $0.25 on the vault account's `graft-cell` prefix. Deploys came from branch
`m7-front-row` `bb4fdd2e` (test-faults). The driver is `tests/m7/managed/row.sh` and `driver.mjs` with `CHECKS=content`,
`RING_PUBLIC=1` and `FRONT_MANAGED=1`, tag `f1`. Logs are in `tests/m7/raw/mrow-f1/`, one line per driver request in
`run/requests.jsonl`.

**Result: every check passed on the first run, 0 failed.** A new account's writes, alternating a repository in the
cell and one served by the front's own cell 0, answered 201 to the 20th and 429 from the **21st** (N = 1 front
isolate), each 429 from the front with `Retry-After`. The front's counter for the account's content minute held 20,
exactly the 201s; the cell's held 0. A two-day-old account's 24 writes all answered 201. Cost: $0.06 on graft-m4a,
$0.02 at the vault account's peak. graft-m4a and the vault account read back as they were at the start.

## The pass line (the lead's)

Align to the new account's content minute, then write until the first 429 or 20 + 20N + 5 writes (cap 100). Pass if the
first 429 comes at index 21 to 20 + 20N, every write after it is 429 with `Retry-After`, no 429 came from a cell, the
cell's `content_minute` for the user reads 0, the front's counter equals the number of 201s exactly, and the old
account sends the same count, all 201. Writes that do not fit in the minute make the run void, not failed. N is the
number of front isolates that answered the new account's writes, read from `x-graft-front-isolate` (test-faults) on
answers the front forwards and `x-graft-rate-isolate` on answers it serves itself.

## What ran

| Step | When (UTC) | What |
| --- | --- | --- |
| State | 01:03:23Z | Revert targets: site a `040f4836`, b `16678fad`, c `de139973`, edge `5a1de79d`, each at 100%. Release view count 653, `Keys` generation 34, `Keys.ring` [], no controller pin. Vault account empty: no scripts, buckets, stores, Durable Object namespaces, containers or queues. graft-m4a's day total $0.08 (a new UTC day) |
| Init | 01:03:49Z | The cell install, local only: a new customer key, six ring seeds, and a genesis with system chains on 3 to 5, signed |
| Store, keys | 01:03:50Z | The vault account's `graft-cell` store with the three cell seeds, and `graft-mrow-ring-0` on graft-m4a. graft-m4a's `Release`: a `Keys` adding the cell's three ring keys at index 1589, generation 35 |
| Cell sites | 01:04:29Z | `graft-cell-site-{3,4,5}` (test-faults, `GRAFTYARD_CELL=1`, `--ring-public`), versions `827f9eeb`, `145ef667`, `b3036d10`, `workers.dev` on (the lead's approval), crons emptied |
| Ops | 01:10:33Z | `graft-cell-ops` `f6e32b7b`, the `/mint` stand-in, no public route |
| Cell edge | 01:10:54Z | `graft-cell-edge` `50652acc`, `RATE_LIMITS` unset, a `BED_TOKEN`. `release post` of the cell's genesis answered 201 |
| Ratebed | 01:18:33Z | `graft-cell-ratebed` bound to the cell's `RateCounter`: 404 without its token |
| Front site day | 01:19:04Z | graft-m4a's three sites from `bb4fdd2e`: every live variable and binding kept, plus the cell's sites in `GRAFTYARD_SITES`, `--ring-public` and `--keys`. New versions `eda417d4`, `1c29c784`, `44e85e34`; no plain-text variable changed but `GRAFTYARD_SITES` |
| Front edge day | 01:20:41Z | graft-m4a-edge `c2327b74`: every live variable kept, plus `GRAFTYARD_CELL=0`, `GRAFTYARD_CELLS` naming cell 1, `RATE_LIMITS=on`, `MANAGED=on` and `RING_KEY`. The F297 guard stopped the first try on `/settings` disagreeing with the deployed `5a1de79d` (the m1 row's settings, as before m1's edge day); `LIVE_SETTINGS_OK=1` went on from the deployed version. `/meta` 200 |
| Run (`f1`) | 01:22:17Z | **Every check passed**, first try |
| Undo | 01:27:22Z | No row Apps (a content-only run seeds none). A customer-signed `Keys` with `ring: []` at index 1592, generation 36; `Keys.ring` read back equal to the start |
| Revert | 01:27:38Z to 01:27:58Z | `wrangler rollback` of graft-m4a-edge to `5a1de79d` and the sites to `040f4836`, `16678fad`, `de139973`, each at 100% with the start's plain-text variables, `MANAGED` unset on each, read back from the bindings; `workers.dev` off on each site; `/meta` 0 `x-ratelimit-*` headers |
| Teardown | 01:29:06Z | Every `graft-cell-` script, queue, container application, bucket (26 objects), the cell's secrets and the `graft-cell` store; `graft-mrow-ring-0` on graft-m4a. Vault account read back empty, Durable Object namespaces included; graft-m4a's store back to 22 secrets, none `graft-mrow-` |
| Shard sweep | 01:30Z | `teardown.py --sweep --shardkill`: `mfront`'s network shard on site 0 (`git#0#net:8519680`) torn down (200), then no shard container running; the shardkill Worker deleted |

## Results (run `f1`)

| Check | Result |
| --- | --- |
| The cell's repositories carry cell bits 1; `mfront`'s, on the front's own sites 0 to 2, carries 0 | `35184372154368`, `35184372219904`; `8519680` |
| mnew's writes fit in its content minute | 24 writes, yes |
| mnew's first 429 | **write 21**, N = 1 front isolate (pass: 21 to 40); exactly 21 meets the strict line too |
| Every write from the first 429 on | 429 with `retry-after` 19, 18, 17, 16 |
| 429s from the cell | 0 |
| 201s before the limit, by serving place | 10 on cell 1, 10 on cell 0 |
| The front's `content_minute` counter for mnew (`/_bed/rate_total`) | 20, equal to the 20 201s |
| The cell's `content_minute` counter for mnew (ratebed flush) | 0 |
| mold, two days old, the same 24 writes | 24 of 24 answered 201 |
| Unexpected 5xx | none |

## Spend

| | Start | End | The row |
| --- | --- | --- | --- |
| graft-m4a (prefix, day total) | $0.08 | $0.14 | $0.06 (stop $0.50) |
| vault account, `graft-cell` prefix | $0 | $0.02 at its peak, $0 after the teardown removed the scripts it reads | $0.02 (stop $0.25) |

## Hand-back state

graft-m4a reads back as handed over: sites `040f4836`, `16678fad`, `de139973`, edge `5a1de79d`, each at 100%, the
start's plain-text variables, `MANAGED` unset, `workers.dev` off on the sites, `Keys.ring` [], 0 shard containers.
`~/.graft-m4a/site-builds.json` records `5385102c` for all three sites again (the front site day had recorded
`bb4fdd2e`, and the rollback restored the `5385102c` builds). The handover files stay in `~/.graft-m4a`. graft-m4a goes
back for the next fork row.

## Row debris kept in graft-m4a's history

The users `mold-f1`, `mnew-f1` and `mfront-f1` stay on graft-m4a's `Names` and `Tokens`, as the m1 row's test accounts
did. `mfront-f1`'s `Authz` chain and its public repository `f` (`8519680`) stay on graft-m4a's sites 0 to 2; the other
two users' chains and repositories lived in the cell and went with it. Two `Keys` entries on graft-m4a's `Release`
(indexes 1589 and 1592) are the ring add and its undo.
