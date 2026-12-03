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

## What the hosted rerun needs

This is the LM-4 row on real `standard-4` containers. It is the same shape as M0-WP16's run, with the product's container image and its `/predict` in place of the prototype's.
- k = 7 shards on one site, the replay network loaded into each, and the bed's runner pointed at their `/predict` through one Worker with a Durable Object per shard. M0-WP16's `run/wp16.ts` and `src/wp16/shard.ts` are the model.
- One run at A1's 4.17 pushes/s with the 60 s leading window: found, false conflicts, p95, the site's CPU share, and 0 pairs while it leads.
- Cost [inference from M0-WP16's run and `research/prices.json`]:
  - M0-WP16's padded run used 8,449 container CPU-s. At the containers' $0.000020 per vCPU-s, that is $0.17 of CPU.
  - Seven `standard-4` containers (12 GiB, 20 GB of disk each) held for about 40 minutes, loads included, cost about $0.50 of memory (7 × 12 GiB × 2,400 s × $0.0000025) and $0.02 of disk. The Workers and Durable Object requests are pennies.
  - That makes under $1 per run. Its stop would be $3, inside the $10 per-row limit.
- It waits for the lead's GO (`build/BUILD-PLAN.md`, AM4-WP1).
