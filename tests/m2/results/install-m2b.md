# The `graft-m2b` test install

A second test install, so hosted test work stops queuing behind `graft-m1`. It is built the way `tests/m1/integ/throwaway.sh` builds a fresh install, with the test-faults flags of `tests/m2/results/m2-wp1.md` and `tests/m1/results/m1-wp8.md`. Nothing here touches `graft-m1-site-*`, `graft-m1-edge`, or `graft-m1-lin-*`. Built 2026-11-05.

## Resources

All resources are in account `<cf-account-id>`. The work directory is `~/.graft-m2b` on the orb, and it holds the install's private keys and tokens.

| Resource | Name or id | Made by |
| --- | --- | --- |
| Install | `01M6MNQWC88HGQ669NCJTJ4JA2`, zone `git.m2b.example`, not an evaluation install | `graftyard init` |
| Site 0 script | `graft-m2b-site-a`, `enam` | `graftyard sites add`, then `workers/site/deploy.mjs --test-faults --anchor --image` |
| Site 1 script | `graft-m2b-site-b`, `weur` | the same |
| Site 2 script | `graft-m2b-site-c`, `apac` | the same |
| R2 buckets | `graft-m2b-site-a-packs` (ENAM), `graft-m2b-site-b-packs` (WEUR), `graft-m2b-site-c-packs` (APAC) | `sites add` |
| Container apps | `graft-m2b-site-a-gitshard`, `graft-m2b-site-b-gitshard`, `graft-m2b-site-c-gitshard` | `sites add` |
| Git shard image | `registry.cloudflare.com/<cf-account-id>/graft-m1-wp6-bed-gitshard-git@sha256:b7bbc1f6644c428a7f27495fe676fa3d6772b02c73030ffcab3039b56e46b43e`, the image the M1 test install runs; reused, not rebuilt | |
| Cron Trigger | `*/15 * * * *` on each site script, for the pack sweeper and the fold audit | `sites add` |
| Secrets Store | `graft-ops-01m6mnqwc88hgq669ncjtj4ja2` (id `<store>`), holding `graftyard-drain-0` and `graftyard-executor-0` | `graftyard genesis` |
| Genesis | digest `b21e46c4ddaebca2b9b5570f22bcef3489e251bb4e5c8905f047f9e977465b8f`, committed at `Release` index 3. Every system chain is `Tri` on sites 0, 1, and 2, with home 0 | `genesis`, `sign`, `install --genesis` |
| Git edge | `graft-m2b-edge`, `https://graft-m2b-edge.<workers-subdomain>.workers.dev`, a test-faults build with the install's anchor and secret `BED_TOKEN` (`~/.graft-m2b/bed.token`) | `tests/m1/integ/deploy-edge.mjs --test-faults --anchor` |
| Raw `/member` test edge | `graft-m2b-tools-edge`, `https://graft-m2b-tools-edge.<workers-subdomain>.workers.dev`, secret `TOKEN` (the M0 token, `tests/m0/.m0-token`) | `tests/m1/wp7/deploy-edge.mjs` with `SITES`, `GENESIS`, and `EDGES` |
| Seed | owner `m2b` 7000001, writer 7000002, reader 7000003, revoked 7000004; repository `bf20` = `repo:65536`, `smoke` = `repo:65537` | `tests/m1/integ/seed.ts --login m2b --repos bf20,smoke --out ~/.graft-m2b` |
| BF-20 tier | `repo:65536` seeded to 1.33 M metadata rows, 3.99 GB on each member | `tests/m2/bf20/seed.py` |

Measured member round trips at `sites add`: 2 to 0 230 ms, 2 to 1 157 ms, 0 to 1 133 ms, 0 to 2 147 ms.

**Deviation.** The buckets are named `graft-m2b-site-{a,b,c}-packs`, not `graft-m2b-packs-{a,b,c}`. `graftyard sites add` names each site's bucket `<script>-packs`, and the install was built with the CLI unchanged.

Fetch the state: `download_thread_file` of `.amp/xfer/graft-m2b.tgz` from M7-WP12's thread ([thread](https://ampcode.com/threads/T-01a23a72-3f00-708a-bf7e-5360578ce079), workspace `~/workspace/repo`), the current holder since 2026-12-04 for BF-84 (it came from M7-WP13's [thread](https://ampcode.com/threads/T-01a23a72-4a4a-7079-99ca-f4d471915cfa), which shredded its copy, and before that from [thread](https://ampcode.com/threads/T-01a20679-a80d-7288-a3a4-c13a1d909c97)), then `tar -C $HOME -xzpf graft-m2b.tgz` (it unpacks `~/.graft-m2b` with its modes) and shred the tarball. Never print its files. The holder keeps `~/.graft-m2b` in its orb and packs it to `.amp/xfer/graft-m2b.tgz` (mode 0600) when another thread asks.

Files in `~/.graft-m2b`: `install.toml`, `customer.key` and `release.key` with their `.pub` files, `genesis.unsigned`, `genesis.signed`, `genesis-records.json` (the placements the tools edge reads), `sites.json`, `tokens.txt`, `repos.json`, and `bed.token`.

## Days

Each new site or edge version, newest last. A site day resets the members (AGENTS.md, invariants).

| Date (UTC) | Day | From | Versions | Changed |
| --- | --- | --- | --- | --- |
| 2026-12-03 13:44 | Image | main `4df767fd` | `graft-m1-site-gitshard-git:bf85` | Rebuilt because `containers/` changed (`tests/m7/raw/bf85/image.txt`) |
| 2026-12-03 14:06 | Site (M7-WP13, BF-85) | main `4df767fd` | a `67f9236c` (was `2961e9d9`), b `b70ae0c6` (was `d256bb1d`), c `182a9065` (was `2093439c`) | Kept `SHARD_INSTANCE=standard-4` and the `*/15` crons, and added `GRAFTYARD_AUDIT=1` (`tests/m7/raw/bf85/day-site.log`) |
| 2026-12-03 14:12 | Edge (M7-WP13, BF-85) | main `4df767fd` | `graft-m2b-edge` `d0e4363f` (was `31854782`) | `FORMATS_ENABLED` gained `18.11,32.17,32.45,32.46,18.18` through the edge variable, not a `FormatsEnable` (F124); every other variable was carried over (`tests/m7/raw/bf85/day-edge.log`) |
| 2026-12-04 02:22 | Image (M7-WP12, BF-84) | `ef3ee03a` | `graft-m1-site-gitshard-git:bf84` | Rebuilt because `containers/` changed (`tests/m7/raw/bf84/image.txt`) |
| 2026-12-04 02:40 | Site (M7-WP12, BF-84) | `ef3ee03a` | a `46e51a68`, b `49645f74`, c `55a15861` | Added `GRAFTYARD_GC=1`, `GRAFTYARD_ROLLUP=1` and `GRAFTYARD_GC_CHAINS=65541` (`tests/m7/raw/bf84/day-site1.log`) |
| 2026-12-04 02:50 | Edge (M7-WP12, BF-84) | `733bf271` | `graft-m2b-edge` `ce30b589` (was `d0e4363f`) | `FORMATS_ENABLED` gained `32.53`; bound `PAGES`, `TRAFFIC` and `SLO_STREAM` (`tests/m7/raw/bf84/day-edge.log`) |
| 2026-12-04 02:58 | Site (M7-WP12, BF-84) | `733bf271`, same build | a `23c3a78a`, b `8f06686b`, c `9b3e3542` | Added `GRAFTYARD_GC_EXPIRE=1` (`tests/m7/raw/bf84/day-site2.log`) |
| 2026-12-04 03:53 | Site (M7-WP12, BF-84 teardown) | `733bf271`, same build | a `71515c18`, b `86b40d89`, c `edca94ea` | Dropped every GC variable; `GRAFTYARD_AUDIT` and `SHARD_INSTANCE` kept (`tests/m7/raw/bf84/day-siteoff.log`) |
| 2026-12-04 11:12 | Site (M7-WP12, GC-on row) | main `c329dfa6` | a `c3e218ae` (was `d6e53583`), b `01e94951` (was `9d5465e3`), c `f4f42d64` (was `41a78d21`) | Added `GRAFTYARD_GC=1`, `GRAFTYARD_ROLLUP=1` and `GRAFTYARD_GC_CHAINS=65541`; image `e0dac143`; the two F295 crons (`tests/m7/raw/gcon/day-site1.log`) |
| 2026-12-04 11:16 | Edge (M7-WP12, GC-on row) | main `c329dfa6` | `graft-m2b-edge` `f4fa453b` (was `ce30b589`) | `SLO_STREAM` bound to a new stream; no plain-text change (`tests/m7/raw/gcon/day-edge.log`) |
| 2026-12-04 11:17 | Site (M7-WP12, GC-on row) | `c329dfa6`, same build | a `3dcd102a`, b `e4f3fd41`, c `7b7e4749` | Added `GRAFTYARD_GC_EXPIRE=1` (`tests/m7/raw/gcon/day-site2.log`) |
| 2026-12-04 12:40 | Edge (M7-WP12, GC-on row teardown) | rollback | `graft-m2b-edge` `ce30b589` (was `f4fa453b`) | `wrangler rollback` (`tests/m7/raw/gcon/rollback.log`) |
| 2026-12-04 12:41 | Site (M7-WP12, GC-on row teardown) | `c329dfa6`, same build | a `34c23895`, b `fbe9a7ca`, c `f4bbcb65` | Dropped every GC variable; `GRAFTYARD_AUDIT` and `SHARD_INSTANCE` kept (`tests/m7/raw/gcon/day-siteoff.log`) |

`graft-m2b-ops` ran `46cd412d` with the pager and daily jobs from 02:58 to 03:52 on 2026-12-04 and is back on `c53e4459` with no trigger. The edge stays on `ce30b589`; its `SLO_STREAM` binding names a deleted stream, whose sends are logged and never fail a request (`tests/m7/results/bf84.md`, Teardown).

M7-WP12's GC-on row ran `graft-m2b-ops` `886dfaa2` with the pager, the daily jobs and the vCPU alarm from 11:18 to 12:38 on 2026-12-04; it is back on `c53e4459` with no trigger. The row's SLO stream, sink, pipeline, bucket, tokens and secrets are deleted (`tests/m7/results/gcon.md`).

BF-85's accounts (7850001 to 7850009, logins `bf85-*`) are suspended and the site admin is out of `authz:1`. Its repositories are listed in `tests/m7/results/bf85.md` for a later purge.

## Point the drivers at it

Each driver keeps its `graft-m1` default and reads the install from the environment (commit `bc976f6`):

```sh
export GRAFT_TOOLS_EDGE=https://graft-m2b-tools-edge.<workers-subdomain>.workers.dev   # seed.ts, observe.ts, tests/m2/bf20/*
export GRAFT_EDGE=https://graft-m2b-edge.<workers-subdomain>.workers.dev               # tests/m2/bf20/push.sh
export BF20_HOME=$HOME/.graft-m2b   # tokens.txt and repos.json
export BF20_DIR=/tmp/m2b/bf20       # the drivers' work directory and logs
export BED_TOKEN_FILE=$HOME/.graft-m2b/bed.token
export REPO=65536                   # the BF-20 repository; CH=repo:65536 for m.sh
export WRITER=7000002
```

- `node tests/m1/wp8/observe.ts --stats FILE --chains repo:65537` reads each member's stats through `GRAFT_TOOLS_EDGE`.
- `tests/m1/integ/seed.ts` seeds through `GRAFT_TOOLS_EDGE`.
- `tests/m1/wp7/deploy-edge.mjs` redeploys the tools edge with `SITES=~/.graft-m2b/sites.json GENESIS=~/.graft-m2b/genesis-records.json EDGES=graft-m2b-tools-edge`.
- `tests/m2/bf20/bf20c.sh` and `bf20d.sh` run BF-20 with the variables above.
- Redeploy the sites with `node workers/site/deploy.mjs ~/.graft-m2b/sites.json --test-faults --anchor ~/.graft-m2b/install.toml --image <the image above>`. Every new version resets the members.

## Proof it works

- `git push https://x:<writer>@graft-m2b-edge.<workers-subdomain>.workers.dev/m2b/smoke.git HEAD:refs/heads/main` succeeded, and `git ls-remote` through the same edge listed `03cc126d…` on `refs/heads/main`.
- `observe.ts --stats` with `GRAFT_TOOLS_EDGE` set read every member of `repo:65537` and `ids`. The `repo:65537` leader is site 0, with commit 4,266 ms for the first push, and its appends to sites 1 and 2 ended `ok`.
- BF-20's drivers ran there at 300 commands per second (`tests/m2/results/f47.md`).

The first push failed with `no such table: c_counter`, because a fresh member's `tier::reshape` did not create a table a release adds. Commit `3abfca5` cherry-picks the fix from `m2-wp5` (`5f43a65`).

## Teardown

Run these in order. Each step is safe to repeat.

1. Delete the scripts `graft-m2b-edge`, `graft-m2b-tools-edge`, `graft-m2b-site-a`, `graft-m2b-site-b`, and `graft-m2b-site-c` (`npx --prefix tests/m0 wrangler delete --name <script>`). Deleting a site script deletes its Durable Objects and their storage.
2. Delete the container applications `graft-m2b-site-{a,b,c}-gitshard` (`wrangler containers list`, then `wrangler containers delete <id>`).
3. Empty and delete the buckets `graft-m2b-site-{a,b,c}-packs` (`wrangler r2 bucket delete <name>` after removing their objects).
4. Delete the Secrets Store `<store>` (`wrangler secrets-store store delete <store> --remote`).
5. Remove `~/.graft-m2b`. It holds the install's private keys and tokens.

The git shard image belongs to the M1 test install. Do not delete it.
