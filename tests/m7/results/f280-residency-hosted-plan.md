# M7-WP14: F280's residency cases hosted (plan, 2026-12-04)

Residency is built and merged (`decisions/DECISIONS.md`, "`residency`"; main `3f015fca`). A transfer across a residency
boundary is refused at its commit point (`ReserveTransferResident`, Authz 0x12.22, a 422). A resident org's fork of an
outside network is detached into its own network, with the parent's objects copied once (`CreateDetachedFork`, then
`Detach` at repository 32.58). A pull request from a detached head to its parent answers 422 on REST and GraphQL.
plant437 caught 7 of 7, but none of this has run hosted. This plan runs BF-86's residency clause ("a resident org's
fork PR and a cross-boundary transfer"; `build/BUILD-PLAN.md`, M7-WP14) on a real install. Nothing here has run. It
waits on the lead's GO, the slot and the stop.

## What the row measures

BF-86's pass line for this clause is "The residency cases follow SHARED's rows", and its fail line is "a residency
rule broken". SHARED's rows are "Known deviations from GitHub" (the two residency rows) and "Public service concerns",
Residency. That makes four cases and three controls, each judged by its reply and by state read back after it:

| # | Case | Pass |
| --- | --- | --- |
| 1 | `POST /repos/f280tri/r/transfer` to the `Eu2w` org `f280eu` (a `Tri` root into a resident org) | 422 whose message names the residency rule; `f280tri/r` still resolves to the same id; `f280eu` holds no `r` (no `Reserved` or `Live` name), and no group `Move` started |
| 2 | `POST /repos/f280eu/home/transfer` to the `Tri` user `f280tri` (a resident root out of its residency) | The same 422; `f280eu/home` unchanged |
| 3 | `POST /repos/f280tri/r/forks` with `organization: f280eu` (a resident org forks an outside network) | 202, then `GET /repos/f280eu/r` has `fork: true` and `parent` `f280tri/r`; the fork's chain has a `detached` row and no `fork` row; the parent's network chain has no `ForkAdded` for it (`GET /repos/f280tri/r/forks` does not list it, `forks_count` unchanged); its pack is under `pack/<fork id>/` (the fork's own network) in the record's buckets; a clone of the fork has the parent's branches and tags at the same object ids; then a push to the parent does not show in the fork |
| 4 | A pull request from `f280eu:main` (the detached fork) to `f280tri/r`, through REST `POST /repos/f280tri/r/pulls` and through GraphQL `createPullRequest` with the fork's `headRepositoryId` | REST 422 and GraphQL `UNPROCESSABLE` naming the residency rule; no pull request is created on `f280tri/r` |
| c1 | `f280eu/a` transferred to the second `Eu2w` org `f280eu2` (same residency) | 202 and the move finishes: `f280eu2/a` resolves to the same id, and the old name redirects |
| c2 | `f280tri2` (a `Tri` user) forks `f280eu/home` | It joins the resident network: `fork: true`, listed in `GET /repos/f280eu/home/forks`, no `detached` row |
| c3 | `f280tri2` forks `f280tri/r` and opens a pull request to it | 201: an ordinary fork and pull request still work with the new formats enabled |

There is one more line, which is a finding from reading the code before the row, not a SHARED row: **which buckets hold
the resident org's bytes**. `design/DESIGN.md` says a Witness "stores (term, index, digest), never content", and that
an `Eu2w` record's "content stays in the EU". But the push path tees a pack to the bucket of every site in the owner's
record (`workers/edge/src/lib.rs`, `placement_for` and `buckets`), and so does the detach copy (`workers/site/src/archive.rs`,
`in_band`'s `to_record.sites`). In both, the Witness's site is included, and only the two-region count (`Copies::TwoRegions`)
gates the ack [inference from the code; no row has run a `*2w` push]. The row lists `pack/<network>/` in all three buckets
after case 3 and after one push to `f280eu/home`. A pack in the Witness site's bucket is that finding confirmed. It is
reported as a new open question with a proposed $0 fix (place a `*2w` record's packs in its Full sites' buckets
only), and it does not fail the SHARED rows above. If the lead wants that fix first, it goes in before the GO at $0,
and the line becomes a pass or fail.

## Install, sites and placement

**Install: graft-m2b, after WP12's GC-on row releases it** (T-01a23a72, taken 2026-12-04 with a $2 stop and about 2
hours). The alternative is a fresh small install. That costs F306's precreate, $1.48 or more for the `Tokens` and
`Names` shard groups, before any case runs, against well under $1 for the whole row on m2b (below). So a fresh
install is worth it only if m2b stays busy past the lead's window.

**Eu2w on m2b's sites.** m2b has three sites on one account: 0 enam, 1 weur and 2 apac, none spare and no
jurisdiction. An `Eu2w` record cannot be written there through the CLI, because `Placement::new` refuses an unmeasured
or same-continent pair and m2b has no eeur site. But `InitPlacement`'s `decide` checks only the record's shape
(`Placement::from_record`: the site count, distinct sites, and a Full home). So the bed seed (`/_bed/identity` as the
operator, as `tests/m7/bf86/seed.mjs` does) writes `{ name: "Eu2w", sites: [1, 2, 0], home: 1 }`. That makes weur
(home) and apac Full, and enam the Witness, as the design's `Eu2w` has enam. BF-68 used the same shortcut on
graft-m4a with sites [1, 0, 2] (`tests/m4/wp2/hosted/bf68.mjs`).

**The caveat, as BF-68 stated it:** residency is judged by the placement record's name alone
(`PlacementName::residency`), so every rule this row tests runs as built. But the bytes sit on weur and apac, not on
two EU sites. Holding them on real EU sites is Milestone 5's EU sites. A true pair needs a `GRAFTYARD_SITES` table with
weur and eeur active, of different regions on one continent (`cli/src/sites.rs`, `may_share_a_group`), and an enam
site for the Witness: four sites, one of them new. The rules this row tests do not depend on which regions are used,
so a fourth site adds cost and no case.

## Days

- **Sites.** WP12's teardown leaves the sites on a GC-off day from main, built from `b42de4a1` or later, with a gitshard
  image rebuilt for `base=1`. If that build contains `3f015fca` (residency), the sites already read 0x12.22 and 32.58
  and **no site day is needed**. The row then records that build (`python3 tests/m4/wp3/readers.py record m2b <commit>
  a b c`; m2b has no `site-builds.json` yet) and checks it before the edge day. If that build does not contain it, the
  row runs one site day from main at or after `72ea3e86`, with `test-faults`, every live plain-text var
  (`GRAFTYARD_AUDIT=1`, `SHARD_INSTANCE=standard-4`) and WP12's new image carried, as `tests/m7/bf86/row.sh site`
  does. Either image serves `/gc?part=live`, which the detach copy calls: it came with GC step 2 (`8dcd0305`), and
  BF-84's `e0dac143` already has it.
- **Edge day** from main with `test-faults` (for `/_bed/identity`): every live var kept, and `FORMATS_ENABLED`
  adds only what the cases need. m2b's edge (`ce30b589`) lacks all of these:
  - transfer: 32.10 and 18.4 (`workers/edge/src/transfer.rs`, `NEEDS`);
  - forks: 18.16, 16.4, 33.1 and 32.34 (`workers/edge/src/forks.rs`, `NEEDS`);
  - REST pull-request create: 32.52;
  - the residency pair: 18.22 and 32.58 (`DETACH_NEEDS` and `ReserveTransferResident`).

  `readers.py check m2b` must pass for all nine before the deploy. The binding diff must show only
  `FORMATS_ENABLED`. The edge keeps WP12's teardown version as its revert point.
- **Revert.** A `wrangler rollback` of the edge to the version read in `state`, and the binding diff against it. The
  sites stay where WP12 left them, or on main if this row ran a site day. Enabled formats are not withdrawn on the
  sites. Only the edge stops sending them, as every edge-day row on m2b has done.

## Steps

One script, `tests/m7/f280/row.sh <tag> state|seed|edge|run|revert|sweep`, copied from `tests/m7/bf86/row.sh` (its
`live_guard`, binding diffs and scrubbed logs). A `site` step is added only if the build check above fails. The seed
and the driver are written after the GO, at $0.

1. **state.** Versions, migration tags and plain-text vars of the edge and the three sites, the shard containers
   running (none expected), and m2b's day total (`PREFIX=graft-m2b python3 tests/fanout/acctcost.py <day>T00:00:00Z`).
   Then the build check and `readers.py`.
2. **seed** (`tests/m7/f280/seed.mjs`, from `tests/m7/bf86/seed.mjs` and `tests/m7/wp10/seed.mjs`). These are created:
   - `Tri` users `f280tri` and `f280tri2`, each with a PAT;
   - `Eu2w` orgs `f280eu` and `f280eu2`, both administered by `f280tri`, so case 1's caller is an admin of both owners
     and the 422 is the residency rule's, not a 403;
   - repositories `f280tri/r` and `f280eu/home`, `f280eu/a`, each with two branches and a tag pushed over HTTPS, so the
     copy has more than one root.

   The seed is idempotent, writes 0600 files, and never prints a token.
3. **edge.** As above.
4. **run** (`tests/m7/f280/cases.mjs`). Cases 1, 2 and c1, then 3 and c2, then 4 and c3, then the bucket line. Each
   case logs its reply status and body, and the state read back. A detach that has not finished 120 s after its 202 is
   read again once, and is then a fail (the `Audit` alarm finishes a fork left over after `FINISH_AFTER`, 60 s).
5. **revert, sweep.** The edge rollback, every shard container torn down (`tests/fanout/teardown.py --sweep`), and the
   PATs revoked and read back as 401. The seeded repositories and orgs stay, as BF-86's did. Then the spend.

## Expected size and time

The copy is the only unmeasured step: the parent's objects at the cut, a few small files, built by one `/gc?part=live`
on the parent network's shard and placed through `place_promoted`. That takes seconds plus one container cold start,
which was 20 to 40 s on m2b with `standard-4` in the earlier rows [inference]. The row from `state` to `sweep` should
take under an hour of wall time, with the run itself about 10 minutes.

## Cost and stops

| Part | Estimate | Basis |
| --- | --- | --- |
| Edge day and rollback | about $0.07 | BF-86's edge deploys |
| Site day, only if needed | about $0.15 | BF-86's first row, $0.57 with a site day, against $0.38 to $0.52 without one |
| Seed, cases and pushes (DO requests, rows, R2) | about $0.05 | A few hundred commands |
| Shard containers, about 30 minutes on `standard-4` across the parent's and the fork's networks | about $0.2 | The BF-86 rows' container share |
| **Total** | **about $0.3, or $0.45 with a site day** | [inference] |

**Proposed stops, for the lead to set:** $1 on m2b's prefix, read at `state`, after the edge day, after the run and at
`sweep`. A wall-clock stop of 90 minutes from `state` to `revert`. Over either, the row reverts the edge, sweeps, and
reports what ran.

## Risks

- **The slot.** m2b is WP12's until it says so, and other rows queue behind it. The row never deploys while another
  thread is mid-run on m2b. It starts with `live_guard` on every script it touches.
- **The format list.** Nine formats go on at once. A format the sites do not read gets a 503 per command, not a wrong
  answer (`Unsupported`). `readers.py` guards it, but only once m2b's site build is recorded.
- **The copy on a cold network.** The parent network's shard may be cold, and `/gc` takes maintenance's hold, so a
  copy can wait behind a repack (503 `maint-held`, retried by the alarm). That would show as a slow detach, not a
  wrong one.
- **The Witness bucket.** If the bucket line finds packs in enam's bucket, the residency clause's data claim is wrong
  for every `*2w` owner on every install, not only on m2b. The lead decides whether that becomes a fail line before
  the GO.
- **A two-and-witness record has never run hosted** (OPEN-QUESTIONS G36: `warm_sites` can name the Witness). A fetch
  or clone of `f280eu/*` may warm or miss on enam. That would be a G36 finding, reported, not this row's fail.

## What rides the row

- The first hosted `*2w` group with real pushes, so G36 gets an answer either way.
- The forks formats on m2b's edge for the first time. graft-m4a ran them in AM3's fork row.

## Not in this row

- **Real EU sites** (Milestone 5): weur and eeur Full with an enam Witness.
- **Search residency**: BF-68 passed it on graft-m4a.
- **SAML, SCIM and LDAP**, BF-86's other clauses: not built.
- **A transfer that moves a group between records** (BF-30's row): no allowed case here crosses records, since c1 is
  `Eu2w` to the same `Eu2w` record.
