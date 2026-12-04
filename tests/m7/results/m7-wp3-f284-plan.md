# M7-WP3: F284, a cell on the existing test accounts (study and plan, 2026-12-04)

The operator ruled on 2026-12-04 that there will be no more Cloudflare test accounts (`FRAME.md`, "Operator decision,
2026-12-04, R2 in the vault account and no more test accounts"). The lead asked whether BF-9's full managed-cell row
can run with graft-m4a as the front and a cell in the vault account or the runner account. This is the study, made
with read-only API calls ($0), and the plan for the account that works. Nothing here has run: it waits on the lead's
GO.

## What the row needs

- The cell's sites in an account other than the front's, so the front's `by_record` can tell a cell owner's home site
  from a front owner's.
- Site ids unique across the front and the cell: graft-m4a uses 0 to 2, so the cell takes 3 to 5.
- The front's ring keys in the cell's signed `Keys.ring`, so the cell verifies the front's calls. A new cell gets them
  from its genesis: `graftyard genesis` writes every `Https` site's key into `Keys.ring`, and the cell's table lists
  graft-m4a's three sites as `Https` sites. Piece 1 fixed `separate_accounts`, which refused such a table before
  (`decisions/DECISIONS.md`, "`cell-pointers`").
- The cell's `Names` and `Tokens` records name the front's sites (0 to 2) and reach them over `SiteLink::Https`. So
  each graft-m4a site has to serve ring calls on a public route, under the cell's ring key, which needs a site day on
  graft-m4a. That is the row's largest cost and its main risk.

## The two accounts (read 2026-12-04, read-only)

| | Vault account | Runner account |
| --- | --- | --- |
| Workers scripts | none | `graft-runners`, `graft-agents-m4a-{front,controller,ops,probe}` |
| Durable Object namespaces | none | `RunnerBox`, `TaskBox`, `OrgSlots` |
| R2 buckets | none (R2 on since today) | `graft-agents-m4a-releases` |
| Secrets Store | no store yet | one store, `graft-runners` (one store per account in the beta, 100 secrets) |
| Containers | none | `graft-runners-runnerbox`, `graft-agents-m4a-controller-taskbox` |
| workers.dev subdomain | yes | yes |
| Plans | Workers Paid, R2 Paid | Workers Paid, R2 Paid, Observability |

**Vault account: workable.** It holds nothing, so `graft-cell-` scripts and buckets collide with nothing. What it
costs the vault's own rows:

- **A Secrets Store.** The cell's ring seeds need one, and there is one store per account. The cell would create it
  as `graft-cell` and keep its secrets under a `graft-cell-` prefix. BM-7 and the restore rows do not use a store in
  that account today (`cli/src/vault.rs` binds none), so they would share it, which is fine.
- **Account scope.** A vault account that the install's tokens cannot reach is the design's point. The cell is a
  test install with its own deploy token on that account, so for the length of the row, that token reaches the vault
  account's buckets. Running the cell only while no BM-7 or restore row runs, and deleting everything at the stop,
  keeps that window to the row's own.

**Runner account: workable, but it is the worse choice.** Its only Secrets Store is `graft-runners`', so a cell's ring
seeds would share it with `HostedRunnersAppKey`. Its container quota and its Durable Object namespaces are shared with
`graft-runners` and graft-agents-m4a's controller, which runs AM rows. A cell's git shard container would share that
quota, which is a noisy-tenant fault for the rows that own the account.

**Recommendation: the vault account,** under a `graft-cell-` prefix, created and deleted inside one row.

## Plan (waits on GO)

Front: graft-m4a. Cell: `graft-cell` in the vault account, sites 3 (enam), 4 (weur) and 5 (apac).

1. **Cell install, local only.** Run `graftyard init` for the cell, with its own customer key, and build its table:
   sites 3 to 5 as `Binding` in the vault account, and graft-m4a's 0 to 2 as `Https` sites at their `workers.dev`
   ring hosts, with three new ring seeds. Record the round-trip rows. Sign a genesis with `--sites 3,4,5` and check
   it with `graftyard sites ring-check`.
2. **Cell site day, vault account.** Run `deploy.mjs` for `graft-cell-site-{3,4,5}` and buckets `graft-cell-packs-{3,4,5}`
   with `RING_KEY` from the new `graft-cell` store. `deploy.mjs` always declares the `GitShard` container class; no
   shard starts unless a git request reaches one, and the row sends none. No
   repository chain needs a shard here: the row reads labels, and a repository's metadata lives on its members.
3. **Cell edge, vault account.** Deploy `graft-cell-edge` with `GRAFTYARD_CELL=1` (cell bits 1), `HOST` set to graft-m4a's
   host, the cell's anchor and `GRAFTYARD_GENESIS_SIGNED`, and `RING_KEY`. Then `graftyard install --genesis`
   through it: the `Release`, `Ids` and `Authz(install)` groups on sites 3 to 5. Precreating `Names` and `Tokens` is
   skipped, because those are the front's.
4. **graft-m4a front changes (the risky step).** Three things change on graft-m4a:
   - graft-m4a's own `Release` group commits a customer-signed `Keys` that adds the cell's three ring keys, so each
     graft-m4a site's `listed()` accepts the cell members' calls to the front's `Names` and `Tokens`
     (key-before-switch);
   - each graft-m4a site script needs a public route to take those calls. Its `workers.dev` route is off today. The
     lead ruled for a site day with a guard (option (b)) over turning on `workers.dev` alone (option (a)), which
     would have served `POST /prsync/first`, `POST /archive/promote` and `GET /_graftyard/ssh/active` to the internet.
     Built at $0: a site script now answers a request on any host but its own `SITE` binding's only on the ring
     route, and 404 otherwise, whatever its own link (`decisions/DECISIONS.md`, "`cell-pointers`", ring calls only on
     a public route). `deploy.mjs --ring-public` turns on a `Binding` site's `workers.dev`. `tests/ringbed/run.sh`
     passes 12 of 12 with 0 wasm traps: site 1 lists itself as `Binding` and its peers list it as `Https`, every
     internal path and any other path answers 404 on sites 1 and 2, and a call under an unlisted key answers 401.
     The graft-m4a site day carries this build and `--ring-public`, so every graft-m4a member resets once (AGENTS.md
     invariant).
   - graft-m4a's edge is deployed with `GRAFTYARD_CELL=0`, `GRAFTYARD_CELLS=[{cell: 1, account: <vault account>,
     host: <cell edge>, script, install, customer_key}]`, `RATE_LIMITS=on`, and a `RING_KEY`, and its
     `GRAFTYARD_SITES` gains the cell's three sites as `Https` sites of the vault account, so `by_record` finds the
     cell.

   The `Keys` entry is permanent in graft-m4a's history, so the lead allowed it only with its undo in step 6.
5. **Run.** `tests/m7/bf9/driver.py`, extended with cellbed's checks: a cell owner seeded on the front's `Names` with
   a `Placement` on sites 3 to 5, whose `Authz` and repository are in the cell; labels paged at `per_page=2`;
   `/repositories/{id}` pages served by the cell; front owners kept on the front; one rate window; the cell's
   refusals; and piece 1's pin, an `EdgePointer` undo on the cell's `Release` that reaches the front's forwarded
   calls.
6. **Revert and stop.** Commit a second customer-signed `Keys` on graft-m4a's `Release` that drops the cell's three
   ring keys, and read the latest `Keys.ring` back equal to its value before step 4. Then roll back graft-m4a's edge
   and site scripts with `wrangler rollback`, checked with `live_guard`'s deployed-version read (F297). The rollback
   is a second graft-m4a site day, so the members reset once more. Then delete every `graft-cell-` script, bucket and secret, and the
   `graft-cell` store, in the vault account. Read the vault account back empty.

## Cost and stops

- Cell: three site scripts and an edge with a few hundred requests, a few thousand Durable Object rows, no
  containers, three empty-then-small buckets. That is under $0.10 by the B0 prices (`research/prices.json`); Workers
  Paid's base fee already covers it.
- graft-m4a: an edge day and two site days, one in and one back (members reset, then re-elect). BF-9 (i)'s two edge days cost
  $0.02 on graft-m4a (`tests/m7/results/m7-wp3-bf9.md`). A site day re-warms three sites' members, so call it $0.50 at
  most.
- **Estimate: under $1 in total. Stop at $3 on graft-m4a and $1 on the vault account,** under the row's $10 and each
  install's $40 a day. Revert at once on any 5xx that cellbed does not reproduce, or on any graft-m4a member that has
  not re-elected 10 minutes after the site day.

## What the lead ruled (2026-12-04)

1. GO for the vault account as the cell's account: `graft-cell-` prefix, sites 3 to 5, cell bits 1, a `graft-cell`
   Secrets Store, all deleted at the stop. Stops: $1 on the vault account, $3 on graft-m4a.
2. Option (b), with the guard proven in ringbed first (done above), then one site day on graft-m4a carrying it.
3. The permanent `Keys` entry only with the undo in step 6.
4. The hosted run waits until the lead says graft-m4a is free.
