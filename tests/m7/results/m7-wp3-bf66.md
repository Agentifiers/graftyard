# M7-WP3: BF-66 hosted on graft-m4a (2026-12-03)

The lead's GO of 2026-12-03 for graft-m4a, with a $2 stop counted from graft-m4a's day total at the start ($3.69). The
driver is `tests/m7/bf66/row.sh` and `driver.py`, run as tag `h1`; the logs are in `tests/m7/raw/bf66-h1/`, one line
per request in `requests.jsonl`.

## What ran

| Step | When (UTC) | What |
| --- | --- | --- |
| Watchdog | 14:08Z | Three git shard containers were left running from before this row: site a `git#0#net:5898240`, and site c `git#2#net:5898240` and `git#2#net:65648`, all started 13:32Z to 13:33Z. They were torn down through `teardown.py --sweep --shardkill` (3 of 3 answered 200), and the sweep found none still running |
| Site day | 14:48Z to 14:49Z | All three sites from main `34210221`, test-faults. Every live plain-text var of site a was kept and nothing added. The shard image (`6f644c54…`), `--ops`, the audit stream, `--run-key` and `--oidc` stayed the same. Migration v5 → v7 adds `RateCounter` (`RATE_0..2` on each site). Sites a/b/c are now `2171430d` / `f4bddc15` / `a6149522`, at tag `v7`, with every var unchanged and the crons left cleared |
| Edge day 1 | 14:54Z | The edge from `c8edd6eb` (main `34210221` plus test-only headers: `x-graft-rate-isolate` and a `rate` stage in `server-timing`), the web build from main, every live var kept (`FORMATS_ENABLED` and its 55 formats included), plus `RATE_LIMITS=on`. The edge is `cf05553d`. The only plain-text diff is `RATE_LIMITS` |
| Run | 14:55Z to 14:57Z | `driver.py` |
| Edge day 2 | 14:58Z | The same edge and vars without `RATE_LIMITS`, so rate limits are off again. The edge is `d739c27e`, and `/api/v3/meta` answers with no `x-ratelimit-*` header |
| Sweep | 14:59Z | No shard container is running. The row cost $0.03 (graft-m4a was at $3.72 for the day) |

## Results

Every request was anonymous from one orb address, so all of them hit one key (`rate:ip:<addr>`, 60 an hour). All of
them entered at LAX, and Cloudflare served them from 14 edge isolates. The bound is 60 + `RATE_FLUSH` (20) for each
isolate seen.

| Line | Result | Bound | Verdict |
| --- | --- | --- | --- |
| Overshoot | 400 requests, 40 at a time: 138 admitted and 262 refused, with no other status. Every refusal was a 403 with `x-ratelimit-remaining: 0` and `retry-after`. The 10 isolates that admitted requests admitted 32, 20, 19, 16, 11, 11, 11, 11, 6 and 1 | 260 (10 isolates) | **Pass** |
| Kill, storage kept | Counter aborted (200 `{"aborted":true}`), then 200 more requests: 0 admitted, 200 refused, all in the 403 shape. The counter kept the window's total, so nothing was refunded | at most one window refunded | **Pass** |
| Kill, storage deleted | The wipe-and-abort call answered 500 (error 1101, the stub's object reset under it) and was retried 12 times over 60 s, so the counter was killed several times. Then 200 more requests: 11 admitted (4, 2, 2, 2, 1 across 5 isolates, 4 of them new) and 189 refused, all in the 403 shape | 60 refunded at most, plus 20 per isolate | **Pass** |
| `/rate_limit` | 60 reads answered 200. `used` went from 0 to 3 while late flushes of the edge day's three checks landed. 60 reads that counted would have spent the window | does not count | **Pass** (the driver's check first compared it with 0, which was too strict; fixed after the run) |
| Counter latency | A `/rate_limit` read waits one counter round trip, the same wait as a key's first request. Over 60 reads: p50 20 ms, p90 28 ms, p99 and max 43 ms; the first read, which created the object, took 25 ms. The 6 counted requests that waited on the counter took 18 to 48 ms | `rate-counter`'s Flip: over 50 ms at p50 | **Under the Flip line**, measured from LAX to the site a counter's colo |

## Gaps

- BF-66 names 20 isolates. One client at one colo reached 14, and 10 of them admitted requests, so the 20-isolate count
  holds only in local workerd (`tests/ratebed`, 20 edge scripts). The bound scales per isolate, and 138 admitted is under even the 14-isolate
  bound (340).
- The wipe kill could not be told apart from a series of kills, because the scratch Worker's call failed as the
  object reset and was retried 12 times. Each retry deleted the counter's rows again, so the run tested the harder
  case. The driver now treats a 500 from the aborted object as done.
- Latency was measured only from LAX.
