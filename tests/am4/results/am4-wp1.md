# AM4-WP1: the predictor (2026-12-03)

Branch `am4-predictor`, cut from `main` at `4d9a6c2a` and rebased on `cb2ed3d3`. Code and a local bed only, at $0: no Cloudflare resource was created and nothing was deployed. The package has no gate row of its own. It carries LM-4's rerun of L0-05 and L0-06 on the product's own predictor (`build/BUILD-PLAN.md`, AM4-WP1). This note says what was built, what the local bed measured, and what the hosted rerun still needs.

## What was built

- **The container half**, `containers/git/server/predict.go`: `POST /predict?net=N` with body `{base, head, against: [oid, at most 8], wait_ms?}`. It runs M0-WP16's queue-order method, the one that matched queue truth on every pair (`tests/m0/results/m0-wp16.md`, "What the replay showed about `predict`"):
  1. It lands the head on base: `merge-tree --write-tree base head`, then `commit-tree` with parents (base, head) at a fixed date, into a quarantine object directory that is removed with the request. Nothing is written to the repository.
  2. It checks that each other ref lands on base. That answer is remembered per (base, other) until the memo fills.
  3. It runs `merge-tree --write-tree --name-only <landed head> <other>` with git's own merge base.
  4. A side that conflicts with base itself answers `stale`, not `conflict`.
- **`PREDICT_CPU`**: at most floor(0.5 × vCPU) predictor `merge-tree`s run at once in the whole container, at least one. vCPU comes from the cgroup's `cpu.max`, else the CPU count. Each `merge-tree` is one single-threaded process, so the slots are the cap. A pair still waiting for a slot 30 s after its job arrived (`PREDICT_WAIT_MS`, or a shorter `wait_ms`) answers `stale` and counts in `late`, rather than queueing without limit. A missing commit answers 409, so the shard object catches up and asks again, as for `/merge`.
- **The pure half**, `crates/git/src/predict.rs`:
  - `Verdict` with the API names and the feed's worst-first order.
  - `overlaps`, the `PathGlob` rule over `paths` and `planned`.
  - `plan`. It orders by class (approved, queued, or human-requested first), then by most shared paths, then by most recent push. The first `PREDICT_PAIRS` run, and the rest are `Stale`. A ref that overlaps only through `planned` globs answers `PathOverlap` and takes no pair. A paused plan runs nothing.
  - `predictor_site`, the network's second warm site, or `None` on a one-site record (`Solo`), and `paused`, true while that site leads.
- **The call**, `ShardHost::predict` (`crates/git/src/host.rs`). The site's `GitShard` routes `/predict` (`workers/site/src/shard.rs`): the first shard forwards a job to the pool shard that rendezvous on the head picks, so predictions spread over the network's k as pushes do. It merges on the disk first and waits for a catch-up only when a commit is missing (`merge_cache::merge_then_catch_up`, now generic over the answer). It answers `warming` past `MERGE_WAIT`. The caller, which checks `predictor_site` and `paused` before it sends, is AM4-WP2's `Insights` consumer.
- **Checks**: `crates/git/tests/predict.rs` (5 tests), `containers/git/server/predict_test.go` (`TestPredict`, on a real repository: queue order, a stale base on each side, the cap, the deadline), and plant335, which catches 10 of 10 (`tests/m0carried/plant335.py`).

## The local bed

`tests/am4/predictbed/run.sh` runs the product's predictor on M0-WP16's linux replay: 3,134 pushes on 805 agent refs from v7.1 to v7.3, with every push's base at master's real tip (`tests/m0/wp16/topics.py`, `replay.py`). For each push, in order, the bed (`src/main.rs`) does five things:
- keeps the live `PathSet` rows as the fold does;
- takes the overlapping rows with `predict::overlaps` and the pairs with `predict::plan`;
- sends them to the shard server the head picks by rendezvous, at the push's place in the replay;
- plans the jobs in a 60 s window at 80% of the replay as `paused`, standing for the predictor's site leading;
- scores every verdict against `truth.py`.

`truth.py` is an oracle written apart from the product code. It applies the same overlap rule and the same queue truth as M0-WP16, from `tests/m0/wp16/jobs.py` and `truth.py`. The shard servers are `containers/git/server` processes whose network 1 holds a bare linux clone shallow at 2025-06-01. A sampler reads `/proc` every 100 ms and counts the predictor's `merge-tree -z` children of each server. That count shows the slot cap directly.

The oracle reproduces M0-WP16's truth exactly: 15,700 overlapping (push, ref) pairs, of which 77 conflict, 13,071 merge clean, 1,312 have a head that conflicts with its base, and 1,240 have another ref that does. 1,326 pushes have an overlap, and 628 have more than 8.

The orb has 4 vCPU, so one shard server stands for one of the design's k shards. That shard's share of A1's 4.17 pushes/s is 4.17/k. Runs at 4.17/2 and 4.17/4 stand for one shard of k = 2 and of k = 4. The design places k = 7 (`tests/m0/results/m0-wp16.md`, L0-06 setup). The K=2 run put two 4-vCPU shard servers on 4 real vCPU, so it oversubscribed the machine and is kept only as a record.

| Run | Shards on the orb | Rate (pushes/s) | Truth conflicts on current tips | Found | Missed: late / past the cap | False conflicts | Verdicts that ran and disagree with truth | Push to verdict p50 / p95 / max | CPU share of the shards' vCPU, whole run / worst minute | Most `merge-tree`s at once | Raw file |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| k = 4 equivalent | 1 | 1.0425 | 68 | 43 | 25 / 0 | 0 | 0 of 5,608 | 24.7 / 31.0 / 31.2 s | 37.4% / 57.3% (slot sampler: mean 36.8%, worst 60 s 49.7%) | 2 | `raw/predictbed-k4eq.json` |
| k = 2 equivalent | 1 | 2.085 | 68 | 17 | 51 / 0 | 0 | 0 of 3,693 | 30.0 / 31.0 / 31.7 s | 45.5% / 60.1% | (not sampled) | `raw/predictbed-k2eq.json` |
| K = 2, oversubscribed | 2 on 4 vCPU | 4.17 | 66 | 12 | 54 / 0 | 0 | 0 | 30.0 / 31.2 / 31.8 s | 42.8% of 8 claimed / 51.3% | (not sampled) | `raw/predictbed-k2-oversub.json` |

"Verdicts that ran and disagree with truth" counts the pairs the container answered with a run, `clean` or `conflict` or a base-conflict `stale`. A `stale` the container gave because the pair waited past 30 s is late, not wrong. Every miss in every run is such a late `stale`: each missed conflict sat at rank 0 to 4 of its job's 8, and none fell past the cap. In all three runs, while the site led, 0 pairs reached a shard and every truth conflict in that window read `Stale` (9 of 9 in the k = 4 run).

### What the bed shows

- **Correctness holds on the product code.** The bed's overlap sets matched the oracle's on all 3,134 pushes. There were 0 false conflicts, and every verdict that ran agreed with queue truth, 5,608 of 5,608 at k = 4. The order put every conflict in the top 5, as M0-WP16 found.
- **The cap holds.** The sampler never saw more than 2 predictor `merge-tree`s at once on the 4-vCPU shard. The busiest 60 s averaged 49.7% of its vCPU. The cgroup-free `cpuMs` meter gave 57.3% in its worst minute, because it books a job's CPU in the minute the job ends.
- **Pausing holds.** No pair runs while the predictor's site leads.
- **Latency does not pass on this machine.** Per run pair, a linux `merge-tree` here costs 0.45 to 0.71 CPU-s, landing and the base checks included (0.21 to 0.24 CPU-s for one raw `merge-tree`). M0-WP16's containers measured 0.37 vCPU-s per pair in the padded run. So 2 slots carry about 3 to 4 pairs/s. At 1.0425 pushes/s that is too little for the bursts of pushes with 8 overlapping refs. Jobs wait on the slots, and 519 of 1,282 jobs hit the 30 s deadline. That is a capacity result for this orb's cores, not a predictor fault: M0-WP16 met p95 6.8 s at the design's k = 7 on `standard-4` containers. A commit-graph and git's delta cache did not change the cost here.

## Rows

| Row | Result | Verdict |
| --- | --- | --- |
| L0-05 (LM-4 rerun, local) | 0 false conflicts, 0 verdicts that ran and disagreed with queue truth, and every missed conflict a late `Stale` from the 30 s shed, none past the cap; overlap check from `PathSet` rows on the head SHA at push time; p95 31.0 s on one 4-vCPU shard at k = 4's rate | **Not met locally.** Correctness passes; the 100%-found and 30 s bars wait on the hosted run on k = 7 |
| L0-06 (LM-4 rerun, local) | 2 `merge-tree`s at most at once on a 4-vCPU shard, worst 60 s 49.7% of its vCPU; 0 pairs sent while the site led | **Pass locally** for the shard's cap and the pause. The site-wide share needs the hosted run |

## The hosted rerun on graft-m4p (2026-12-03)

The lead's GO came with a $3 stop, on a fresh prefix `graft-m4p` built from main `b0f525a7`, and a first gate at 10 minutes: verdicts arriving and the prefix under $0.50. The driver is `tests/am4/hosted/predict/row.sh`, and its logs are in `tests/am4/raw/m4p/`.
- **The install.** One script, `graft-m4p-predict` (`shard.js`), with a `PredictShard` container class running the product image, built from `containers/git` at `b0f525a7` and pushed digest-pinned. The bucket `graft-m4p-net` holds M0-WP16's network pack: 493,644 objects, 811 MB, shallow at v7.0-rc4 (`tests/m0/wp16/netpack.sh`).
- **The shards.** k = 7 `standard-4` shards with the weur hint, which landed in cdg, lhr, ams, and mad. Each loaded the pack through the product's own `/ingest` in 45 to 116 s.
- **The runner.** `tests/am4/predictbed` with `PREDICTBED_TOKEN`, the same bed and oracle as the local runs, at A1's 4.17 pushes/s with its 60 s leading window. It sampled each shard's predictor `merge-tree`s once a second through `/procs`.

| Measure | Result | Bar | Raw |
| --- | --- | --- | --- |
| Truth conflicts on current tips found | 66 of 66 (the other 11 of the 77 fall in the leading window, all reported `Stale`) | 100% | `raw/predictbed-m4p.json` |
| False conflicts | 0 | at most 5% | same |
| Verdicts that ran and disagree with queue truth | 0 of 5,645 pairs run | | same |
| Push to verdict p50 / p95 / p99 / max | 6.1 / 26.2 / 30.7 / 31.2 s, over 1,181 jobs | p95 at most 30 s, fail over 120 s | same |
| Jobs that shed a pair past 30 s | 24 jobs, 78 pairs `Stale`; no truth conflict among them | | same |
| Pairs sent while the site led | 0 of 250 pushes | 0 | same |
| Peak `merge-tree`s at once per shard | 2 on every one of the 7 shards (1 s samples) | floor(0.5 × 4) = 2 | `raw/predictbed-m4p-burst.json` |
| Site CPU share, whole run / worst minute | 25.3% / 47.9% of 28 vCPU (the jobs' own git CPU) | at most 50%, fail over 60% | `raw/predictbed-m4p.json` |
| Spend | about $0.60: container application 8,219 CPU-s, $0.58; Durable Object duration $0.01; Workers requests under $0.01. The 10-minute gate read $0.45 | $3 stop, $0.50 at the gate | `raw/m4p/` |

The main run's sampler keyed its shares by local process ids, so it printed no `slots`. A second, short run fixed that: the first 1,000 pushes at 12 pushes/s, nearly three times A1's rate. In it every shard peaked at exactly 2 `merge-tree`s at once, all 13 truth conflicts were found, and there were 0 false conflicts and 0 errors.

**Two harness bugs cost two false starts, both stopped within 4 minutes, and neither was a predictor fault.**
1. All 7 loaded containers stopped within 5 minutes of loading, and every job then answered 404 "no repository for network 1". The inactivity timeout belongs to the object instance that set it. The product's shard object re-arms it on construction for this reason (F168, `crates/git/src/host.rs`, `set_inactivity`), and `shard.js` first did not. Now it re-arms on construction and on a one-minute alarm, and answers 503 for a stopped container rather than restarting it empty.
2. The bed's `ureq` had no TLS backend, so every https job failed in about 17 ms. It now builds with `tls` and `proxy-from-env`.

`row.sh check` confirms every shard holds the network before the run starts.

| Row | Result | Verdict |
| --- | --- | --- |
| L0-05 (LM-4 rerun, hosted) | 66 of 66 conflicts on current tips found, 0 false in 5,645 pairs run, p95 26.2 s on k = 7 `standard-4` shards, overlap check from `PathSet` rows on the head SHA at push time | **Pass** |
| L0-06 (LM-4 rerun, hosted) | 25.3% of the site's 28 vCPU over the run (worst minute 47.9%), at most 2 `merge-tree`s at once per shard, 0 pairs while the site led | **Pass**, partial as in M0-WP16: the shards ran the predictor alone, without A1's other git work for the site |

p95 has less margin than in M0-WP16, 26.2 s against its 6.8 s. M0-WP16 ran jobs on a shard picked by a hash of the ref, and this run used rendezvous on the head, as the site's `/predict` does. Its CPU per run pair was 0.98 s, against M0-WP16's 0.32 s on the same replay. The likely difference [inference, not measured apart] is the product's landing step, a full `merge-tree` per job, plus a base check per (base, ref) for every ref the memo has not seen. So bursts of 8-pair pushes queue on one shard's 2 slots. The p95 still meets the bar, and so does everything else. Whether to trade the base checks for a memo kept across jobs is OPEN-QUESTIONS F205.
