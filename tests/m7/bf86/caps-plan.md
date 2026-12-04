# BF-86's tenant-caps row: the hosted plan

The lead ruled on 2026-12-04 that BF-86's tenant-caps line is judged hosted. That line reads: "one account pushing at
10 times its byte cap while another pushes normally ... The capped account is throttled while the other's push p99
stays within 20% of baseline". The ruling came because `tests/capbed`'s single workerd thread cannot tell cap
enforcement from shared-CPU delay. This is that row's plan. Nothing here has run, and it waits on the lead's GO, a stop,
and an install. It is planned with the rest of BF-86 (SAML, SCIM, LDAP, residency, deployments, the registry). It runs
on its own day, with only the edge day it needs, because none of BF-86's other parts are built yet.

## What the bed showed, and what the row adds

- **Local evidence** (`tests/capbed/README.md`, the lead's reading): `capb`'s p99 with `capa` capped was 1.18 times its
  p99 with `capa` at exactly its cap through an uncapped edge. So the refusals themselves cost the other account little.
  Base against capped needs the accounts in separate isolates.
- **What the hosted row adds:**
  - Real edge isolates in more than one colo, each its own isolate.
  - Real git cache containers per site, with the network share (`netShare`).
  - The counter's real round trip.
  - `capb`'s p99 against its own baseline, in the same rounds.

## Install and days

- **Install.** graft-m4a, if its owners agree to one edge day, or a fresh small install as BF-83 used (graft-m7r,
  $1.21 at peak). Never `graft-m1-*`, and never `graft-m3c-*` while another thread runs on it.
- **No site day** if the install's sites already run main from `93bdc4a4` or later. The site script must have the
  `RateCounter` with `/hold` and `/release` (`workers/site/src/rate.rs`), which reached sites on main through
  `m7-wp14`. Otherwise one site day from main, with every live plain-text var kept.
- **Edge day 1:**
  - Every live var kept.
  - Add `PUSH_CAPS={"<capa login>": {"bytes": 2097152, "pushes": 3}}`.
  - `RATE_LIMITS` stays as it is: push caps do not need it.
  - The binding diff must show only `PUSH_CAPS`.
- **Edge day 2:** after the row, the same edge without `PUSH_CAPS`, so the install answers as before (DECISIONS
  "`push-caps`", Unset).

## Driver

The driver is `tests/capbed/driver.py`, unchanged but for its target:
- The front URL becomes the install's host.
- `/e<N>/` routing is dropped: every push goes to the install's own edge, and Cloudflare spreads the isolates.
- capb and capa get one seeded repository and PAT each. The tokens go in a 0600 seed file and are never printed.

Rounds of 60 s are base, onex and capped. Control (capa at ten times uncapped) is left out of the hosted row: it is the
uncapped noisy tenant that F285's 422s appeared under, and it proves nothing about the cap. Run 5 rounds of each,
interleaved, with capb at one 64 KiB push a second and capa's 8 clients at 512 KiB, as on the bed. Run both accounts'
clients from one orb, with capa's from a second orb if one is free, so the isolates differ.

## Lines

| Line | Pass | Fail |
| --- | --- | --- |
| Throttled | In every counter window of a capped round, capa's admitted bytes are at most the cap plus `isolates × (PUSH_FLUSH_BYTES + 512 KiB)`, where `isolates` is the count of distinct isolates that admitted capa's pushes (from `cf-ray` or a test header), and capa is refused at least once | Admitted past the bound, or never refused |
| Named | Every capa refusal names the cap, `capa`, and the pusher's login, as `ng` `remote:` lines or the advertisement's text 429 | A refusal without them |
| Other account (BF-86) | No capb push fails. capb's push p99 over every capped round is within 20% of its p99 over every base round | capb slowed past 20%, or any failed push |
| Unset | After edge day 2, a push answers byte for byte as before (the advertisement's headers, and `ok` lines) | Any new header or line |

The onex rounds are recorded beside these but judge nothing.

## Stop and cost

- **Stop:** $1, counted from the install's day total at edge day 1.
- **Cost:** about 20 minutes of pushes from two accounts at about 5 MiB a minute in all, plus one edge day each way.
  It should be cents, like BF-66's $0.03; it is not costed by `scripts/cost.py`.
- **Sweep:** after the run, the usual shard-container teardown and spend read
  (`tests/fanout/teardown.py --sweep --shardkill`).

## If it fails

- **capb past 20% with capa throttled:** the `push-caps` Flip applies, and the cap moves into the shard's admission as
  well.
- **A 422 `did not receive expected object` on capb:** that is F285 again, and it counts as a failed push for this line.
  The failing push's pack and the shard's refs at that moment are kept for F285.
