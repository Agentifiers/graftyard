# BF-86's tenant-caps row on graft-m2b (2026-12-04)

**Verdict: fails three of its four lines.**
- **Throttled:** capa was refused 133 times, but its admitted bytes went past the only bound the row could read.
- **Named:** 132 of 133 refusals named the cap.
- **Other account:** capb's push p99 over the capped rounds was 1.47 times its base.
- **Unset:** passes.

The edge is back on `ce30b589` with the same bindings as before the row. The sites stay on main at migration tag v7, and every shard container was torn down. The row cost $0.57 against a $1 stop. The plan is `tests/m7/bf86/caps-plan.md`. The lead's GO was given on 2026-12-04, with a site day from main and two edge days. Logs are in `tests/m7/raw/bf86-1/`, and `capbed.json` holds every push.

## What ran

| Step | When (UTC) | What |
| --- | --- | --- |
| `state` | 05:02 | Edge `ce30b589-3d56-…` at 100%, no migration tag, 47 bindings saved for the revert. Sites a `71515c18`, b `86b40d89` and c `edca94ea`, each at tag v7. m2b was at $1.12 for the day |
| `seed` | 05:03 | Users `bf86capa` (7860001) and `bf86capb` (7860002), seeded through `/_bed/identity` (`tests/m7/bf86/seed.mjs`). Each has a login, an `AccountLogin` row, `Placement`, `Authz`, one repository `r` (repo 17039360 and repo 17104896) and a PAT in a 0600 file |
| `probe` | 05:03 | The Unset probe on `ce30b589` (`tests/m7/bf86/probe.py`) |
| `site` | 05:07 to 05:09 | `live_guard` passed on all three sites. main `26341f12` test-faults, `--skip-build`, with `GRAFTYARD_AUDIT=1`, `SHARD_INSTANCE=standard-4` and BF-84's image `…gitshard-git@sha256:e0dac143…` carried. Sites a `36f7c53a`, b `70e9e0e7` and c `087bd4dc`, still at **v7** (main adds no migration). `/api/v3/meta` returned 200 |
| `edge` | 05:09 to 05:14 | `live_guard` with `LIVE_SETTINGS_OK=1`, which stopped on F297's known mismatch (`/settings` has GRAFTYARD_CELL, the deployed version has SLO_STREAM). main's edge, every live var kept, PAGES and TRAFFIC kept, plus `PUSH_CAPS={"bf86capa":{"bytes":2097152,"pushes":3}}`. The plain-text diff was **only `PUSH_CAPS` added**. The binding names diff was PUSH_CAPS added and SLO_STREAM dropped, since its stream was deleted, as on BF-9's cell day. Version `36976aca`; `/api/v3/meta` returned 200 |
| `run` | 05:15 to 05:41 | `tests/capbed/driver.py` with `HOSTED=1 KINDS=base,onex,capped ROUNDS=5`, from this orb |
| `revert` | 05:41 | `wrangler rollback ce30b589-3d56-4921-9b4f-aa360a1e6a6d`, after which the deployment was `ce30b589-…` at 100%. The bindings match those saved at `state`: yes |
| `probe` | 05:42 | The Unset probe again |
| `sweep` | 05:43 | `teardown.py --sweep`: 6 shards torn down, then "no shard container running". m2b was at $1.69, so the row cost **$0.57** |

The driver's hosted mode has no `/e<N>/` front, so every push goes to the install's own edge. It reads colos from `cf-ray` in git's curl trace and judges BF-86's own line, capb's p99 within 20% of base. Rounds run 60 s each:
- capb pushes 64 KiB a second.
- In onex rounds, capa pushes exactly its cap from 8 clients at 512 KiB a push.
- In capped rounds, capa offers ten times its cap.

## Lines

| Line | Result | Verdict |
| --- | --- | --- |
| Throttled | capa offered 19.5 to 21 MiB a minute and was refused 133 times: 74 on the byte window, 58 at 3 pushes in flight, and 1 not matching either cap message (see Named). Its admitted bytes in each round's heaviest window were 8.5, 5.0, 4.0, 3.5 and 4.5 MiB. Every push came through one colo (LAX), so the bound the row could read was the cap plus 1 × (1 MiB + 512 KiB), 3.5 MiB. Four of five rounds passed it. The bound counts isolates, and git pushes do not carry `x-graft-rate-isolate` (only REST answers do), so the real isolate count is unknown. The 8.5 MiB window is within the bound with 5 or more isolates | **Fail** as measured. Not judgeable as written without an isolate count |
| Named | 132 of 133 refusals named the cap, `bf86capa` and the pusher. The other refusal, in round 4, matched neither cap message: it was a failed capa push of some other kind. The driver kept only one sample refusal text, so its text is lost | **Fail** (1 unnamed, unexplained) |
| Other account (BF-86) | No capb push failed: 0 of 260. capb's pooled p99 was 5,284 ms in base rounds (89 pushes), 5,136 ms in onex rounds (90) and **7,769 ms** in capped rounds (81). Capped over base is **1.47**, against a line of 1.20. The p50s were level: 3,497, 3,469 and 3,556 ms. Per-round p99: base 3.9 to 5.3 s, onex 3.9 to 5.1 s, capped 5.6 to 7.8 s | **Fail** |
| Unset | After the revert, both accounts' receive-pack advertisements had the same status and the same headers, and the same `--porcelain` lines (`* [new branch]`, `Done`), as before edge day 1. `diff` of `probe.log` and `probe-2.log` (timestamps dropped) is empty | **Pass** |

## Reading

- **capb's tail comes from capa's admitted pushes, not its refusals.** These are timings of capb pushes grouped by how many of capa's *admitted* pushes they overlapped (from `capbed.json`):

  | Overlapping admitted capa pushes | capb pushes | Slowest |
  | --- | --- | --- |
  | 0 (capped rounds) | 31 | 4,316 ms |
  | 3 | 21 | 7,769 ms |

  Every capped round's slowest capb push overlapped 3 admitted capa pushes, the in-flight cap. With capa at exactly its cap (onex), capb's p99 was 0.97 times base. Refusals cost little: a refused push took a p50 of 3.3 s end to end, an admitted one 5.2 s.
- **The cap admitted 2 to 4 times its bytes a minute.** The byte check reads the isolate's view: the counter's last answer plus the isolate's own unsent bytes. An isolate asks again only once its own unacked bytes reach `PUSH_FLUSH_BYTES` (1 MiB). Bytes count only after a push's body is read, and pushes took about 5 s each. So up to 3 pushes in flight per window are admitted on a stale view, isolate by isolate. That is the slack the bound allows per isolate. At 8 clients over one colo, the slack was larger than the cap.
- So capb saw more of capa's load than the cap means to allow, and the onex control shows load at the cap itself is within 20%. Both readings point at the byte cap's admission, not at the shard.
  - The `push-caps` Flip ("capb past 20% with capa throttled: the cap moves into the shard's admission as well") would add a second gate. It would not stop the edge admitting past the cap.

## Open, for the lead

F298 (`decisions/OPEN-QUESTIONS.md`) records the open questions:
- whether the byte check should ask the counter on every capped push, or reserve a push's bytes at admission;
- the isolate header git pushes lack, without which the Throttled line cannot be judged;
- the one unnamed refusal.

A rerun would need another edge day, after a fix and the driver keeping every refusal text. This row does not chase F285: none of the 260 capb pushes failed.

## Rerun (2026-12-04, main 7a35071d, graft-m2b)

**Verdict: passes three of four lines; Other account still fails.** After F298's fix (`7a35071d`), the counter's record bounds every capped window, and every refusal names its cap. capb's push p99 over the capped rounds was 1.40 times base, against a line of 1.20. The row cost **$0.44** (m2b went from $2.29 to $2.73). The edge is back on `ce30b589` with the saved bindings, and no shard container is running. Logs are in `tests/m7/raw/bf86-2/`, and `capbed.json` holds every push.

### What ran

| Step | When (UTC) | What |
| --- | --- | --- |
| `site` | before 09:11 | Shared with WP12's teardown site day, built from `7a35071d`. Sites a `d6e53583`, b `9d5465e3` and c `41a78d21`, each at tag v7. Ops `c53e4459` |
| `edge` | 09:11 | Version `aa016813`. The plain-text diff was **only `PUSH_CAPS={"bf86capa":{"bytes":2097152,"pushes":3}}` added**. The binding names diff was PUSH_CAPS added and SLO_STREAM dropped, as in the first run. `/api/v3/meta` returned 200 |
| `run` | after `edge` | `tests/capbed/driver.py` with `HOSTED=1 KINDS=base,onex,capped ROUNDS=5`, from this orb. Every refusal text is now kept |
| `revert` | after `run` | `wrangler rollback ce30b589-3d56-4921-9b4f-aa360a1e6a6d`, after which the deployment was `ce30b589-…` at 100% with the bindings saved at `state` |
| `probe` | after `revert` | The Unset probe again (`probe-2.log`) |
| `sweep` | after `probe` | `teardown.py --sweep`. The first try got a 408, and the second tore down 6 shards, then reported "no shard container running" (`sweep-2.log`) |

### Lines

| Line | Result | Verdict |
| --- | --- | --- |
| Throttled | The counter's record (`/_bed/push_state`) holds 8 capped windows of 2,099,156 to 2,623,946 bytes. Each is at most the 2 MiB cap plus that window's largest push, 524,877 to 1,049,477 bytes (a 1 MiB push is a client that carries two commits after a refusal). 3 to 4 isolates a window by the counter, and 12 distinct isolates by `x-graft-rate-isolate` | **Pass** |
| Named | 173 of 173 refusals named the cap, `bf86capa` and the pusher: 152 on bytes and 44 on pushes by text match (some texts match both). 0 unnamed | **Pass** |
| Other account (BF-86) | No capb push failed: 0 of 272. capb's pooled p99 was 5,103 ms in base rounds, 4,611 ms in onex rounds and **7,164 ms** in capped rounds. Capped over base is **1.40**, and onex over base is 0.90. The p50s were level: 3,338, 3,382 and 3,400 ms. Per-round p99, capped: 6,765, 6,801, 6,629, 5,951 and 7,164 ms. Base: 4,530, 4,252, 4,150, 3,710 and 5,103 ms | **Fail** |
| Unset | `diff` of `probe.log` and `probe-2.log` (timestamps dropped) is empty | **Pass** |

capask, the counter's admission round trip, was p50 11 ms and p90 22 ms hosted.

### Reading

- **capb's tail is the start of each capped round** [measured]. Every capped round's slowest capb push started at t≈0 s. It overlapped capa's opening burst: 3 admitted pushes (the in-flight cap) that took 6.1 to 8.6 s, and 5 refused pushes. From `capbed.json`:

  | capb pushes overlapping | n | Slowest |
  | --- | --- | --- |
  | 0 admitted capa pushes | 60 | 4,431 ms |
  | 3 admitted, capped rounds | 15 | 7,164 ms |
  | 3 admitted, onex rounds | 10 | 4,245 ms |

  capa's admitted pushes took a p50 of 6.1 s in capped rounds and 7.0 s in onex rounds. A refused push took a p50 of 3.1 s.
- With capa at its cap alone (onex), capb's p99 was 0.90 times base, so capa's admitted load at the cap is within 20%. What differs in capped rounds is the refused traffic that arrives with the admitted burst.
- Hypotheses, not tested [inference]:
  - (a) The edge reads a refused push's whole pack before it answers, so the 5 refused 512 KiB bodies drain at the same moment as the 3 admitted ones.
  - (b) Both accounts' clients run from this one orb, so they share its uplink. The plan wanted capa on a second orb.
  - (c) With about 86 capb pushes per kind, the pooled p99 is in effect the maximum, so one burst decides the line.

### Open, for the lead

F298 keeps the Other account line open. A rerun that separates (a) from (b) needs capa's clients on a second orb, or a refusal that answers before the pack is read.

## Two-orb run (2026-12-04, main e03d4151 with the driver's two-machine mode, graft-m2b): void

**The lead ruled this run void for the Other account line: the harness was at fault, so it is not a second fail on the same cause.** capa's clients ran on a second orb (T-01a24171) with `ROLE=a`, and capb's ran here with `ROLE=b`, from one `START` (`tests/capbed/driver.py`, `bf86-two-orbs` 18779359). Two faults:
- `run_a` slept onex's 120 s gap with `time.sleep`, which the round's stop could not cut. Each onex round ran about 45 s past its 15 s gap, so capa's rounds drifted up to 117 s late (`late_s` 0, 0, 45, 30, 15, 60, 57, 42, 87, 72, 57, 102, 87, 72, 117). Capped rounds 2 and 3 fell wholly in capb's base slots, and rounds 0 and 1 in part.
- The revert (15:12:31Z) ran while capa's last capped round was still pushing (15:12:27 to 15:13:32), so that round's 40 pushes went to the uncapped edge. They do not count against the cap.

The cap lines it did show, from capped rounds 0 to 3 on edge `ccb5764d`:
- **Throttled:** at most 2.0 MiB a window by the driver's count. capa was admitted 6, 6, 4 and 4 of 40, 41, 40 and 40 pushes.
- **Named:** 141 of 141 refusals named the cap and `bf86capa`.

The row cost $0.52 (m2b $3.42 to $3.94). Logs are in `tests/m7/raw/bf86-3/`.

## Two-orb rerun (2026-12-04, `bf86-two-orbs` 88dc00e8 on main e03d4151, graft-m2b)

**Verdict: passes all four lines.** capb's pooled push p99 was **0.62 times base** with capa capped (5,617 against 9,029 ms), and 0 of 258 capb pushes failed. The rerun cost **$0.38** (m2b $3.95 to $4.33). The edge is back on `ce30b589` with the saved bindings, and no shard container is running. Logs and both sides' raw files are in `tests/m7/raw/bf86-4/`, and the merged run is in `capbed.json`.

### What changed from the void run

- Both client loops wait on the round's stop (`stop.wait`). Each side exits 1 when a round starts more than 2 s past its slot, and the merge fails on either side's lateness. **Every one of the 15 slots started 0.0 s late on both sides.** On capa's side, the last push of any round ended at most 63 s after the slot start, inside the 15 s gap.
- `row.sh`'s revert refused to run until capa's `capbed-a.json` held all 15 slots, so the edge stayed capped through capa's last round. capa's file arrived at 15:44Z, and the rollback ran at 15:46:30Z.
- Both sides ran on Cloudflare's clock (`/cdn-cgi/trace` `ts`): this orb's skew was 4.546 ± 0.080 s and capa's was 0.317 ± 0.041 s.

### Lines

| Line | Result | Verdict |
| --- | --- | --- |
| Throttled | The counter's record holds 9 capped windows. Seven held 2,099,232 to 2,099,352 bytes, the cap plus at most 2,200. Two held 2,623,830 and 2,623,946 bytes, the cap plus one 512 KiB push, against largest pushes of 1,049,477 bytes. One held 524,878, a window the round only touched. Every window is within the cap plus its largest push. 1 to 4 isolates a window, and 18 by `x-graft-rate-isolate` | **Pass** |
| Named | 172 of 172 refusals named the cap, `bf86capa` and the pusher: 150 on the byte window and 22 at 3 in flight. 57 kept git's `[remote rejected]` line; the byte-window 429s end in git's own "rate limited" | **Pass** |
| Other account (BF-86) | 0 of 258 capb pushes failed. Pooled p99: base 9,029 ms, onex 5,395 ms, capped **5,617 ms**. Capped over base is **0.62**, against a line of 1.20. p95: base 4,714, onex 4,605, capped 4,400 ms. p50: 3,542, 3,540 and 3,620 ms | **Pass** |
| Unset | After the revert, both accounts' advertisements had the same status and headers and the same `--porcelain` lines as before the edge day (`probe.log` of `bf86-3` against `probe-2.log` here, timestamps dropped). The first probe after the rollback got capa's push exit 128 while the sweep ran beside it; the next probe, after the sweep, matched | **Pass** |

capask, the counter's admission round trip, was p50 12 ms and p90 23 ms over 128 capped pushes.

### Hypothesis (c), and the overlap breakdown

- **(c), the pooled p99 is the maximum:** yes. Each kind had 86 capb pushes, so the p99 index is 85, the slowest push (`p99_rank` 1 for every kind). Base's 9,029 ms is one push, the run's first, at slot 0 + 0.03 s. Without it base's slowest is 5,339 ms, and capped's 5,617 ms would be 1.05 times that. The line passes either way. A p99 that is not one push needs at least about 200 pushes a kind (ROUNDS of 12 or more), so the summary now prints p95 and each kind's slowest three beside it.
- **Overlap breakdown (capped rounds).** capb's pushes, grouped by how many of capa's admitted and refused pushes overlapped them:

  | Admitted capa pushes overlapping | Refused | capb pushes | Slowest |
  | --- | --- | --- | --- |
  | 0 | 0 | 34 | 4,188 ms |
  | 0 | 1 to 4 | 2 | 3,680 ms |
  | 0 | 5 or more | 24 | 4,400 ms |
  | 1 to 2 | any | 10 | 5,050 ms |
  | 3 | 0 | 1 | 3,611 ms |
  | 3 | 5 or more | 11 | 5,617 ms |
  | 4 | 1 to 4 | 4 | 3,967 ms |

  The capped tail is still in capa's admitted bursts (3 admitted and 5 or more refused), but it is 5.6 s here, against 7.2 s on the one-orb rerun. Refused pushes alone (0 admitted, 5 or more refused) peaked at 4,400 ms, below base's second-slowest.

### Reading, with the caveats

- What moved since the one-orb rerun (capped 1.40 times base): capa's clients and their git processes run on another orb, and a refused push with a `Content-Length` body is answered before its pack (the early answer, F308, on main since `66b16d50`). This run cannot separate those two [inference].
- **Shared egress, a caveat.** Both orbs exit through <orb-egress-ipv4> at LAX (AS7018), so the second orb did not separate the uplink. capa's ten times load is about 20 MiB a minute, about 2.8 Mbit/s, and a 50 MB upload from this orb ran at 35 to 75 MB/s [measured, three uploads to `speed.cloudflare.com`], so capa's load is under 1% of the uplink.
