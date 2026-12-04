# capbed: per-account push caps in local workerd

capbed runs BF-86's tenant-caps clause at $0 (`build/BUILD-PLAN.md`, M7-WP14; `decisions/DECISIONS.md`, "`push-caps`"):
"one account pushing at 10 times its byte cap while another pushes normally".

```
bash tests/capbed/run.sh                 # build, serve, seed, drive, stop
B=<dir> bash tests/capbed/run.sh         # reuse release builds in <dir>/{site,edge}
KEEP=1 bash tests/capbed/run.sh          # serve and seed, then leave the bed up
```

Run it from the repository root. It needs `worker-build`, `go`, `git`, `python3`, and `tests/m0`'s wrangler (`npm ci` in
`tests/m0`).

## What runs

- Three site scripts of the site's own build with `test-faults`, one per site of `Tri`. Each serves its `GitShard`
  objects from a local `shard-server` (`containers/git/server`, ports 8840 to 8842) through the `SHARD_URL` seam below.
- Five edge scripts of the edge's own build with `test-faults`. Edges 0 to 3 have `PUSH_CAPS` capping account `capa`
  (`CAP_BYTES`, default 2 MiB a minute, and `CAP_PUSHES`, default 3 in flight). Edge 4 has no `PUSH_CAPS`.
- `front.mjs` routes `/e<N>/...` to edge N, since git sends no custom header.
- `seed.mjs` makes owners `capa` and `capb`, each with one repository `r` and a stored PAT. It writes the PATs to
  `<bed>/seed.json` with mode 0600; they never reach argv or the output.
- `driver.py` pushes with real git. Account `capb` pushes 64 KiB a second through edge 4. Account `capa` pushes 512 KiB
  from 8 clients. Rounds of 60 s alternate, 3 of each kind by default:
  - base: `capb` alone;
  - onex: `capb` while `capa` pushes exactly its byte cap a minute through edge 4, which is what `capb` would see if the
    cap admitted the cap and refused the rest at no cost;
  - capped: `capb` while `capa` offers ten times its cap through edges 0 to 3;
  - control: `capb` while `capa` offers ten times its cap through edge 4, with no cap.
- Git 2.56.0 retries a 429 by itself: with `http.maxRetries` 0, which its documentation calls off, it waited out the
  `Retry-After` and pushed again, and with 1 it failed at once and printed the refusal [measured]. The driver sets
  `GIT_HTTP_MAX_RETRIES=1` so a refused push fails.

## Pass lines

`driver.py` exits 1 unless all of these hold:

- In every window of `capa`'s byte counter that a capped round touched, as the counter itself records it
  (`/_bed/push_state`), the bytes are at most the cap plus that window's largest push, and that push is one of
  `capa`'s (512 KiB plus framing): a window holds at most the cap plus one push (F298, the bound
  `crates/wire/src/rate.rs` tests in memory). The record names the edge isolates that pushed in each window.
- `capa` is refused at least once at ten times its cap, and every refusal names the cap, `capa`, and the pusher.
- No `capb` push fails outside control.
- `capb`'s push p99 over every capped round's pushes is within 20% of its p99 over every onex round's.
- workerd logs no wasm trap.

`early.py` then checks the early answer (`decisions/DECISIONS.md`, "`push-caps`"). `capa` holds its lease cap with
slowed pushes, then pushes 8 MiB through a proxy passing 1 MiB a second. It exits 1 unless that push is refused naming
the cap and `capa`, and the refusal came back before the client had sent 256 KiB. It runs again with `CHUNKED=1`: the
same push sent chunked (`http.postBuffer` 64 KiB) is drained as before and must keep git's `[remote rejected]` line
(OPEN-QUESTIONS F308). `EARLY_ONLY=1 bash tests/capbed/run.sh` runs both without the driver.

**wrangler dev is not the product here.** Its ProxyWorker answers 500 "Network connection lost" to a push of a few MB
that a Worker answers before reading the body: the dev server's own hop drops it (workerd issue 7634's class). The
same push against the same script in raw `workerd serve` gets the answer, and capbed's 512 KiB pushes do not hit it.
Through the same hop, an 8 MiB push refused early can also lose git's `[remote rejected]` line and end `curl 55 Send
failure: Broken pipe` after its `remote:` lines (`early.py`, 2026-12-04), where raw workerd behind the same 1 MiB/s
proxy kept it in 3 of 3 pushes of 512 KiB and 4 MiB [measured, scratch]. Do not chase either as a product bug; the
driver counts `a_rejected_lines` so the hosted row reads what Cloudflare's edge does.

BF-86's own line is `capb`'s p99 within 20% of base. This bed cannot hold it, even with `capa` at its cap: every script
runs in one workerd process on one thread on this 4-CPU orb, so any `capa` push that the cap admits delays `capb`'s
pushes queued behind it (Results). So the bed judges what the cap controls, capped against onex, and prints the ratio
to base for the hosted row, which judges BF-86's line.

## Why a seam: Cloudflare Containers do not run here

Spike, 2026-12-03, wrangler 4.153.0 with Docker 29.9.2 and buildx in this orb:

1. `wrangler dev` builds `containers/git/Dockerfile` and starts the container. Its egress sidecar
   (`cloudflare/proxy-everything`) then exits at once, every time:
   `iptables v1.8.11 (nf_tables): RULE_APPEND failed (No such file or directory): rule in chain PREROUTING`, after
   `Extension socket revision 0 not supported, missing kernel module?`. The orb's kernel lacks the NAT modules.
2. `MINIFLARE_CONTAINER_EGRESS_IMAGE` pointed at a stand-in image (`alpine:3.22` running `sleep infinity`, in a local
   registry at `127.0.0.1:5055`) starts, but nothing proxies the container's port, so every call from the Durable
   Object fails with `Network connection lost`.

So the site script's `GitShard` reaches a local `shard-server` instead, through a seam that exists only under
`test-faults`, following the `GIT_URL` precedent: `GitShard::new` reads the `SHARD_URL` variable into
`graftyard_git::host::set_shard_url`, `ShardHost::send` sends container calls there, the shard counts as running, and
every shard is on image `git`. A product build has no `SHARD_URL` code: `PRODUCT=1 bash tests/edgeboot/run.sh` boots
the product edge, and the site's build without features has no `SHARD_URL` string in its `index.js` or wasm.

## Results

### The early answer (2026-12-04, branch `m7-wp14-early`)

`EARLY_ONLY=1 bash tests/capbed/run.sh`: `capa` at its 3-push lease cap, then an 8 MiB push through a proxy passing
1 MiB a second [measured]:

| Edge | Body | Client bytes sent when the refusal came back | Took | git's output | Check |
| --- | --- | --- | --- | --- | --- |
| main `9b607faf` | Content-Length | 8,392,431 (the whole body) | 9.0 s | `remote:` lines and `[remote rejected]` | **Fail** |
| branch | Content-Length | 33,277 | 0.9 s | `remote:` lines, then `curl 55 Send failure: Broken pipe` (wrangler dev's hop; see above) | Pass |
| main | chunked | 8,393,776 | 9.0 s | `remote:` lines and `[remote rejected]` | Pass |
| branch | chunked | 8,393,816 | 9.0 s | `remote:` lines and `[remote rejected]` | Pass |

The branch's chunked row is the same as main's: a chunked body is drained as before (OPEN-QUESTIONS F308).

### F298's fix: the counter admits each push (2026-12-04, branch `m7-wp14-f298`)

5 rounds of each kind, cap 2 MiB a minute and 3 pushes in flight, 8 `capa` clients at 512 KiB a push through 4 capped
edges [measured, `tests/m7/raw/f298-capbed/`]:

| Kind | capb pushes | failed | p50 ms | p99 ms | per-round p99 ms |
| --- | --- | --- | --- | --- | --- |
| base | 297 | 0 | 801 | 1,885 | 944, 2,878, 1,979, 1,438, 1,391 |
| onex | 265 | 1 | 828 | 4,989 | 2,603, 4,570, 4,989, 6,260, 6,607 |
| capped | 216 | 0 | 854 | 5,697 | 5,091, 6,255, 4,978, 5,697, 6,601 |
| control | 165 | 0 | 1,103 | 5,660 | 4,675, 4,508, 5,152, 4,958, 6,684 |

- **Throttled, from the counter's own record.** Each of the 8 byte windows the capped rounds touched held 2,098,951
  to 2,099,351 bytes against the 2,097,152-byte cap: the cap plus at most 2,199 bytes. That excess is the last
  admitted push's pack framing, so it is well under one push. Each window's largest single push was 524,825 to
  1,049,478 bytes. The 1 MiB pushes come from a client whose earlier push was refused: it cannot reset past its root
  commit, so its next push carries two commits. Two to four edge isolates pushed in each window, from the counter's
  record and the 4 isolates named by `x-graft-rate-isolate` on capped pushes. The isolate-view code before the fix had
  admitted up to 4.5 MiB here.
- **The driver's own count is not the line.** It assigns each push to the window it *started* in, at 512 KiB each, so a
  round-2 window showed 3.5 MiB there. The counter's record shows those pushes split over two windows, 2.0 MiB each.
- **The counter round trip a capped push waits on** (`capask` in `server-timing`, both scopes' `/push` calls): p50 6 ms,
  p90 13 ms in this bed.
- **Named.** 175 of 175 refusals named the cap, `capa` and the pusher: 155 on the byte window and 20 at 3 in flight.
  The bed now keeps every refusal that names no cap (`a_unnamed`), and there were none, so the stray refusal BF-86's
  hosted row saw did not reproduce here.
- **The other account.** capb's p99 capped is 1.14 times onex (the bed's line, within 20%) and 3.02 times base. One
  capb push failed in an onex round, where capa pushes uncapped through edge 4: `422 index-pack: git index-pack: exit
  status 128: fatal: did not receive expected object`. That is F285, under uncapped load, and not a cap refusal. The
  bed's "no capb push fails outside control" line counts it.

### The isolate-view version (2026-12-04, before F298)

Final run, 2026-12-04, branch `m7-wp14`, `KINDS=base,onex,capped,control`, `ROUNDS=3`, cap 2 MiB a minute and 3
pushes in flight [measured]. **PASS** on the bed's lines.

| Kind | capb pushes | failed | p50 ms | p99 ms | per-round p99 ms | capa offered a round | capa admitted a round |
| --- | --- | --- | --- | --- | --- | --- | --- |
| base | 175 | 0 | 863 | 1,845 | 1,947, 1,775, 1,794 | none | none |
| onex | 154 | 0 | 861 | 5,767 | 3,791, 5,767, 6,473 | 4 MiB | 4 MiB |
| capped | 132 | 0 | 863 | 6,785 | 6,785, 9,686, 6,645 | 20 to 20.5 MiB | 2.5, 3.0, 4.5 MiB |
| control | 93 | 0 | 1,037 | 8,225 | 6,961, 8,225, 6,761 | 20 MiB | 20 MiB |

- **Throttled within the bound.** In capped rounds `capa`'s admitted bytes in one counter window were at most 4.5 MiB
  (2.5, 3.0 and 4.5 MiB by round), against the bound of 8 MiB (the 2 MiB cap plus 4 × (1 MiB + 512 KiB)). Uncapped,
  the same load admitted 20 MiB a round.
- **Every refusal names the cap and the pusher.** 101 of 101 refused `capa` pushes did: 85 at a spent byte window and
  16 at 3 pushes in flight, for example `remote: Push refused: account capa already has 3 pushes in flight, its cap.`
  and `remote: Pushed by capa. Retry once one of them finishes.` A spent window refuses at the advertisement with a
  text 429: `Push refused: account capa is over its push cap of 2.0 MiB a minute (2.0 MiB pushed in this minute).` and
  `Pushed by capa. Retry after 17 s, or ask an admin to raise the cap.`
- **The other account.** No `capb` push failed. Its p99 capped was 1.18 times onex's (6,785 against 5,767 ms), within
  the bed's 20%. It was 3.68 times base's (1,845 ms), so BF-86's line is not met here.
- **The lead's ruling (2026-12-04).** The capped/onex ratio of 1.18 is this bed's evidence that the cap works: refused
  pushes cost `capb` little beyond what the bytes the cap admits cost it. Base against capped cannot be read on one
  workerd thread, which cannot tell cap enforcement from shared-CPU delay; it needs the accounts in separate isolates,
  so BF-86's 20%-of-base line is judged on the hosted BF-86 tenant-caps row.
- **No wasm trap** in workerd's log.

Where `capb`'s tail goes [measured, an earlier 3-round run of base, onex and capped]: its pushes over 2.2 s overlapped
an admitted `capa` push in 7 of 9 (onex) and 7 of 13 (capped), against 2 of 137 and 4 of 126 of its faster pushes. At
p50 every kind is within 1% of base but control, so the tail is `capb` queued behind `capa`'s admitted pushes on the
one workerd thread, not the refusals.

Earlier runs, kept for the record:
- 5 rounds of base, capped and control (no onex): `capb` p99 1,431 / 5,183 / 6,273 ms; `capa` admitted at most 2.5 MiB
  a window capped; 171 of 171 refusals named. Three `capb` pushes failed in control rounds, uncapped, with
  `422 index-pack: ... fatal: did not receive expected object`, the error earlier hosted runs logged for shard ingests
  (`tests/am1/results/am1-runs.md`); none failed in base or capped rounds. It came under ten times the cap offered with
  no cap; its own row is `decisions/OPEN-QUESTIONS.md`, F285.
- 3 rounds of base, onex and capped: p99 2,164 / 5,194 / 5,924 ms (capped 1.14 times onex).
