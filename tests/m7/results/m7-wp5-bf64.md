# M7-WP5: BF-64 on graft-m7ev

BF-64 (`build/BUILD-PLAN.md`, M7-WP5): `LeaveEvaluation` on a Cloudflare `Solo` install under write load, and
separately a vendor-signed `LeaveEvaluation`. It also carries BM-7's "A `Solo` group moves to `Tri` under load with no
failed write". The lead's GO (T-01a17bda, 2026-12-03) set the terms below. The driver is `tests/m7/hosted/bf64.sh`,
with `bf64-seed.mjs` and `bf64-writer.mjs`; its raw logs are under `tests/m7/raw/bf64/`.

## Terms, recorded before the run

- **Install.** A fresh evaluation install, `graft-m7ev`, made with `graftyard init --evaluation`. Its genesis names a
  vendor key and places every system chain `Solo` on site 0 (enam). It is built from origin/main as it stands after
  2026-12-04T00:00Z (`LEAVE_RULES_FROM`), and it starts after that time. No existing install is touched; graft-m4a is
  not involved.
- **Stops.** $10 on the `graft-m7ev` prefix (`tests/fanout/acctcost.py`), counted from $0 at the row's start. If the
  spend reaches $9 before `IntentDone`, the writer and the move stop (graft-ops' cron off) and the row records a
  partial.
- **The counted no-failed-write window** runs from the commit of the customer's `LeaveEvaluation` intent (its entry's
  time in the `Release` group) to the commit of its `IntentDone`. Every write the writer sent in that window must be
  acknowledged, and every acknowledged write, in or out of the window, must read back. A failed write in the window
  fails the row's BM-7 clause.
- **Step 3's restart is not counted.** The site day that binds the new sites to site a (step 3) restarts the `Solo`
  group's only member. A `Solo` site day always restarts its only member, and an evaluation install carries no SLO.
  The writes that fail between the start of `grow` and its end are counted separately and reported. They are not a
  fail.
- **Step 4 runs before step 5.** The vendor-signed `LeaveEvaluation` must answer 422 `WrongSigner`. After it, the view
  must still show the flag set and every system chain `Solo`, with nothing current.
- **Pass.** Every system chain's record and every owner's record end `Tri` on sites 0 to 2 with `moving_from` clear.
  Every group's registry row names sites 0 to 2. No acknowledged write is lost. `Placement::solo` is refused
  afterwards (`placement set <owner> solo`). The vendor-signed `LeaveEvaluation` is refused.
- **Teardown.** In M7-WP1's order (`deploy/install/README.md`, "Teardown"): queue consumers, scripts, container
  applications, buckets (emptied first), queues; then Workflows, store secrets and the image. A read-back finds nothing
  named `graft-m7ev`, and a 15-minute idle meter read on the prefix follows.

## Plan

| Phase | What |
| --- | --- |
| `start`, `keys`, `image` | Pre-checks, keys (customer, release, vendor, executor, drain), the git shard image |
| `init`, `genesis` | `init --evaluation`, `sites add` site a (enam), its site day; genesis with the vendor key, `sign`, the test-faults edge with graft-m4a's 56 formats, `install` (every `Tokens` and `Names` shard created on `Solo`) |
| `ops`, `seed`, `writer start` | The bench, a customer `Keys` naming this row's executor and drain keys; orgs `bf64a`, `bf64b` and user `bf64u` on `Solo`, a repository and issue #1 each; the writer: 1.5 issue comments per second on each of the three repositories and a push to `bf64u/r3` every 10 s |
| `grow` | `sites add` site b (weur) and site c (apac); the site day for all three sites; the edge, bench, Workflows and graft-ops with three sites |
| `vendor` | The same intent signed by the vendor key, posted: want 422 `WrongSigner`, and no change in the view |
| `leave`, `watch` | `graftyard leave-evaluation` with the customer key, posted; the view each minute until `IntentDone` |
| `check` | The writer stopped and every acknowledged write read back; the records, registry rows and configs; `Placement::solo` refused |
| `teardown`, `spend` | As above |

## Result

Not run yet.
