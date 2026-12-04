# M7-WP3: BF-9's managed-cell half, the same-account stand-in (2026-12-04)

Run on the lead's GO of 2026-12-04 for option (i), with graft-m4a as the front and graft-m2b as the cell. The stop was
$2 per install, plus revert at once on any 5xx that cellbed does not reproduce (the driver's exit 3). The driver is
`tests/m7/bf9/row.sh` and `driver.py`, run as tag `h1` from main `4d783748` plus `59a646d1`, which keeps m2b's
`PAGES` and `TRAFFIC` bindings on the cell day. The logs are in `tests/m7/raw/bf9-h1/`, with one line per request in
`requests.jsonl`.

**Result: 12 of 12 checks pass.** This is a stand-in, not the full row (`decisions/OPEN-QUESTIONS.md`, F284). graft-m2b's
`Keys.ring` lists no key, so the cell refuses every call the front signs. What this proves is that the front routes an
id to the right cell, that the cell refuses a call it cannot verify, and that the front keeps one rate window. It does
not prove that page 2 is served. The installs share one account, so the front's `by_record` cannot route a login.
cellbed's local run stays the evidence for a page served by its own cell.

## What ran

| Step | When (UTC) | What |
| --- | --- | --- |
| State | 04:15:33Z | Revert targets saved: graft-m4a-edge `ec060f16` and graft-m2b-edge `ce30b589`, the lead's target, each at 100%. Day totals at the start: graft-m4a $1.58 and graft-m2b $1.09. The Ids read took no bed token, by the lead's ruling: 16 site scripts were scanned and none sets `GRAFTYARD_CELL`. `IdsFold::new` takes `crate::cell_bits()`, which is 0 when the variable is unset, and was `IdsFold::new(0)` before `98de25c8`. So every `Ids` group in the account leases cell 0, and bits 1 are unused |
| Base | 04:16Z | `GET /repositories/65653` (`m3org/fork-fb1`) through m4a: m4a's own 404, since the request was anonymous and the repository is private |
| Seed | 04:19:56Z | Secrets Store secret `graft-bf9-front-ring` holds a random 32-byte seed, written from a 0600 file that was then removed. Only its name is logged |
| Cell day | 04:21:07Z | graft-m2b-edge `01c9ac47` from this tree, test-faults. Every live var was kept, along with `PAGES` and `TRAFFIC`. The only plain-text change is `GRAFTYARD_CELL=0`. `SLO_STREAM`, whose stream was deleted, was left out. `/meta` answered 200 |
| Front day | 04:22:31Z | graft-m4a-edge `2370a033`: every live var kept, plus `GRAFTYARD_CELL=1`, `GRAFTYARD_CELLS=[{cell: 0, account: "bf9-no-account", host: <m2b edge>}]`, `RATE_LIMITS=on` and `RING_KEY` from the secret. Compatibility flag `global_fetch_strictly_public` (`tests/m1/integ/deploy-edge.mjs`). `/meta` answered 200 |
| Run | 04:22:54Z | `driver.py run`, 13 requests, all anonymous and read-only. No 5xx |
| Revert | 04:23:23Z to 04:23:26Z | `wrangler rollback` brought graft-m4a-edge back to `ec060f16` and graft-m2b-edge back to `ce30b589`, each at 100%. The secret was deleted. The deployed versions' plain-text vars match the row's start on both installs (read from the version, below). `GET /repositories/65653` through m4a is m4a's own 404 again, not the cell's 401 |
| Idle meter | 04:26:48Z to 04:41:48Z | $0.01 on each prefix, all site scripts (their members idling after the row's reads), no edge or container cost; see Cost |

## Results

| Check | Result |
| --- | --- |
| Id route, twice: `GET /repositories/16318464` (m2b's `p1`, bits 0) through m4a | 401 `cell: Keys.ring does not list the caller's key` both times. That is m2b's refusal of the front's signed call, passed back through the front |
| One rate window on the front | `x-ratelimit-used` went 2, then 3, on the cell's answers. The front counts the request and sets its own headers (`api::front_count`). The window had one earlier request from the front day's `/meta` check |
| Page 2 by id: `GET /repositories/16318464/labels?per_page=2&page=2` | The cell's 401: page 2 goes to the right cell, which refuses it |
| An id with the front's bits: `/repositories/35184372154368` (cell 1, block 1) | m4a's own 404, not the cell's 401 |
| `/meta` and `/rate_limit` | 200 from m4a |
| Login route, m2b owner: `GET /repos/m2b/smoke` | **m4a's own 404.** The request was not routed and got no 503. The front's `account_of("m2b")` reads m4a's `Names`, which has no such login, so `route` answers `None` and m4a serves it. Even for a login m4a holds, `by_record` picks the cell whose `GRAFTYARD_CELLS` account holds the owner's home site. Every site here is in the one account, so naming it would send every m4a owner to m2b. That is why the stand-in names `bf9-no-account` (F284). No wrong-cell serve |
| Login route, m4a owner: `GET /repos/m3org/j4` | m4a's own 404. It stays on the front |
| Straight at m2b: a key the cell does not list | 401 `Keys.ring does not list the caller's key` |
| Straight at m2b: cell headers with no signature | 401 `a ring header is missing or malformed` |
| Straight at m2b: a plain request (`/meta`) | 200, served as before |
| Noted, the window's cost: `GET /repositories/65653` (m4a's own id, bits 0) through m4a during the window | The cell's 401. It routed to m2b until the revert, as the lead's plan said. After the revert it was m4a's 404 again |

The local stand-in, a cellbed variant with the same shape (front bits 1, one cell with bits 0, no `Https` sites in
the cell, and the cell's own genesis), gave the same 12 of 12 with 0 wasm traps before the window.

## Finding: `/settings` does not follow a rollback (F297)

After the revert, `GET /workers/scripts/{name}/settings` still listed the rolled-back versions' bindings, though the
deployments API showed `ec060f16` and `ce30b589` at 100% and the edges served them:

- graft-m4a-edge: `/settings` listed `GRAFTYARD_CELL`, `GRAFTYARD_CELLS`, `RATE_LIMITS`, `RING_KEY` and the compatibility
  flag. `ec060f16`'s `resources.bindings` holds none of them, and has no compatibility flags.
- graft-m2b-edge: `/settings` listed `GRAFTYARD_CELL` and no `SLO_STREAM`. `ce30b589` binds `SLO_STREAM`, `PAGES` and
  `TRAFFIC`, and no `GRAFTYARD_CELL`.

It was the same at 04:27:54Z, 4 minutes later. What the edges served matched the deployed versions: m4a's `/meta` had
no `x-ratelimit-*` header, and m2b's id through m4a was m4a's own 404. A day that carried "every live var" from
`/settings` would have deployed the BF-9 front config onto m4a again, including a `RING_KEY` binding to the deleted
secret. The day scripts now read the deployed version through `tests/fanout/live.sh`, and a deploy step stops when the
two disagree (`decisions/OPEN-QUESTIONS.md`, F297).

## Cost

graft-m4a went from $1.58 to $1.60 for the day, and graft-m2b from $1.09 to $1.10 (`tests/fanout/acctcost.py`). That
is about $0.02 and $0.01, including both edge days and the revert. The idle read from 04:26:48Z to 04:41:48Z, taken
at 04:36Z, was $0.01 on each prefix, all of it site scripts (m2b: site a $0.0055, b and c $0.002 each; m4a: site b
$0.0039, a and c under $0.002), with no edge and no container usage. These are the members the row's reads woke, not
a running job.

## Left as it was

Both installs serve the edge versions they served before the row. No site script changed. No repository, account,
`Keys` or `Ids` entry was written. The Secrets Store secret is deleted. graft-m4a was free for fork mode's fh3 from
04:23:23Z.
