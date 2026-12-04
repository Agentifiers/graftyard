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

- In every whole window of `capa`'s byte counter in a capped round, the admitted bytes are at most the cap plus
  `4 × (PUSH_FLUSH_BYTES + one push)`, the bound `crates/wire/src/rate.rs` tests in memory (4 edges, 1 MiB, 512 KiB).
- `capa` is refused at least once at ten times its cap, and every refusal names the cap, `capa`, and the pusher.
- No `capb` push fails outside control.
- `capb`'s push p99 over every capped round's pushes is within 20% of its p99 over every onex round's.
- workerd logs no wasm trap.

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
