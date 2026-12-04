# M7-WP7: BM-7's lifeboat-export restore into new accounts (plan, 2026-12-04)

BM-7 asks for two restores: "A vault restore to a chosen cutoff and a lifeboat-export restore into new accounts each
lose no entry up to their cutoff, and afterward a developer's PAT and SSH key, a user-owned repository, and an org name
all work, while a PAT revoked after the cutoff fails" (`build/BUILD-PLAN.md`, M7-WP8). The vault half passed hosted on
graft-m7t (`tests/m7/results/m7-wp7-restore-time.md`). This plan runs the lifeboat half: a source install feeds a
lifeboat, the source is treated as lost in a Cloudflare-wide event, the lifeboat's copy is exported as a vault bucket on
disk (`graftyard lifeboat export`, `decisions/DECISIONS.md`, "`lifeboat-export`"), and a new install is restored from
that export with `restore apply --dir`. Nothing here has run. It waits on the lead's GO and the stops the lead sets.

## What the row measures

**Pass lines, BM-7's own**, judged on the destination as the vault rows judged them (`tests/m7/wp7/check.mjs`):

| Line | Pass |
| --- | --- |
| No entry lost up to the cutoff | Every chain the export holds is restored at the plan's index, and rows 1 to the index are the export's byte for byte (`compare.py`, reading the export directory instead of `feed/`) |
| PAT | Both users' `keep` PATs answer `GET /user` 200 |
| PAT revoked after the cutoff | `m7ra`'s `late` PAT answers 401 |
| SSH key | `GET /user/keys` lists `keep` and not `late` (F309 stays as ruled: no SSH clone) |
| User-owned repository | `m7ra/own` and `m7ra/big` at set A's heads over HTTPS, clone `fsck --strict` clean, take a push |
| Org name | `GET /orgs/m7rorg` 200 with `m7ra` an admin |

**The cutoff.** DESIGN's step 1 names "the source cursor after a Cloudflare-wide loss": the restore reaches whatever
the lifeboat held when the source was lost. A restore to that cursor has nothing past its cutoff, so BM-7's line "a
PAT revoked after the cutoff fails" cannot be run against it as written. "The revoked-PAT line" below sets out the
choice; the plan restores to a named cutoff before the cursor and reports the cursor's RPO beside it.

**Timed, as the vault row was** (T0 to T6, the destination's `init` to the open pass's end), and beside it the export:
E0 `lifeboat export` starts, E1 it ends, with its byte count.

## The revoked-PAT line

The vault restore re-applies revocations from the rows past the cutoff that the vault holds (`reapply`, step 4). An
export holds nothing past its cursor, so with a cursor-cutoff restore there is no "after the cutoff" to re-apply from,
and a PAT revoked after the lifeboat's cursor comes back. That is the RPO, not a bug: the write was lost with the
source. The line can be run in two shapes, and the lead picks one:

- **(a) Cutoff before the cursor.** Set B (the revocation) runs while the feed is live, the lifeboat pulls it, and the
  restore names a cutoff between set A and set B. The export then holds set B's rows past the cutoff, and `reapply`
  turns the revocation into its command, exactly as from the vault. This tests BM-7's line as written, and the export
  path end to end. It does not test a cursor-cutoff restore.
- **(b) Both.** As (a), then a second `restore plan` at the cursor (no apply) to report the RPO the cursor gives. No
  extra spend beyond a plan read.

**The plan assumes (b).** An apply to the cursor itself would only show that a revocation after the cursor is lost,
which is the stated RPO and needs no money to know.

## Where things run

- **Source:** `graft-m7b-src`, three sites (`a`, `b`, `c` in enam, weur, apac) on the install account, built from main at
  the GO, site and edge with `--test-faults` and `--export-bucket graft-m7b-src-export` (the change feed the lifeboat
  pulls), `--ssh-off` (F309). Precreate run to the end, as graft-m7t did. The prefix is **`graft-m7b`**, which no file
  in the repository names (`graft-m7e` is taken by other rows), so spend reads cannot mix rows; the lead confirms it.
- **Lifeboat:** in this orb, as BF-53 and BM-6's lifeboat line ran it (`tests/m6/hosted/bf53.sh`,
  `bm6-lifeboat.sh`): `lifeboat init` (`LifeboatAdd`, customer-signed), a local CA, `lifeboat bundle` from the same
  builds, workerd and graft-blob as orb services, the bundle's feed token an R2 Object Read token on the source's export
  bucket only. No DNS name is published: enroll and `gh` are BM-6's lines, already met, and not part of this row. $0 on
  Cloudflare beyond the source's export reads.
- **The loss:** the source's edge blocked and its feed stopped for this orb (`/etc/hosts` to loopback, as
  `bm6-lifeboat.sh block` and `stop` do), then the source torn down **before** the export runs, so nothing the export
  reads can come from the source. This is the row's stand-in for a Cloudflare-wide loss: the lifeboat holds the only
  copy.
- **Export:** `graftyard lifeboat export --admin 127.0.0.1:<admin> --blob http://127.0.0.1:<blob> --out <dir>` in the
  orb. A halted chain fails the export by name; there should be none.
- **Destination:** `graft-m7b-dst`, three sites in the same regions on the **same install account** ("into new accounts"
  is the new install's `InstallId` and fresh `Release` group, as in the vault rows; the lead ruled no new test accounts),
  `restore apply --dir <export>` reading the export on disk, with the site-bucket R2 token for the pack copy. No vault,
  so the vault account is not used.

## Steps

1. **Builds** (as `m7t.sh build`): release CLI, site and edge (test-faults), gitshard image; plus the lifeboat builds
   BM-6 used: `lifeboat/` (product build), graft-blob, and `lifeboat-git` if clones are read (they are not in this row).
2. **Source:** `init`, `sites add` ×3, edge, site day with `--export-bucket`, `BED_TOKEN`, `install --genesis` and the
   whole precreate (`m7t.sh src`, `src-install`, renamed by prefix).
3. **Lifeboat up:** the R2 read token on `graft-m7b-src-export`, `lifeboat init` (LifeboatAdd), `lifeboat bundle`,
   graft-blob and workerd up as orb services with the open-file limit BF-53 needed (one SQLite file per chain, about
   4,100 chains). Wait until `/status` shows nothing owed.
4. **Set A** (`seed.mjs a`, with `big`). Wait for the next feed round and for the lifeboat's `/status` to hold set A's
   chains at the source's indexes.
5. **Cutoff,** the next whole minute.
6. **Set B** (`seed.mjs b`), with the feed live. Wait until the lifeboat holds set B's rows (the late PAT's `Revoked`,
   the SSH key's removal, `b1.txt`, `m7ra/after`).
7. **The loss:** block the edge and stop the feed for this orb, read the lifeboat's `/status` (its cursor), take the
   source's last spend read, then tear the source down (`teardown.sh graft-m7b-src`), read-back empty.
8. **Export (E0 to E1):** `lifeboat export`, then `restore plan --dir <export> --cutoff <step 5>` and a second plan at
   the cursor for the RPO line. The plan must name no stuck chain; every pack is exported or a roll's consumed one.
9. **Destination, T0 to T3:** `init`, `sites add` ×3, `genesis --restore-from lifeboat:<boat host> --cutoff <step 5>`,
   signed, `restore plan --dir`, edge, site day, `BED_TOKEN`, `install`. The R2 token for the site buckets.
10. **`restore apply --dir <export> --mint-key`** (T4 to T7), as an operator runs it. A rerun for a failed chain posts
    only the chains not at their index (`decisions/DECISIONS.md`, "`restore-rerun`"), and counts inside the time.
11. **Checks:** `check.mjs` and `compare.py` against the export (T8).
12. **Teardown:** destination, the lifeboat's services and state, the R2 tokens, the image; `/etc/hosts` lines removed;
    read-back by prefix.

## Code at $0 before the row

- **`compare.py` reads the export directory.** It reads the vault's `feed/` objects today. The export writes
  `entries/<chain>/<from>-<to>` pages; a `--entries <dir>` mode reads those instead. Small, in `tests/m7/wp7/`.
- **`m7t.sh` generalized by prefix** or a sibling `m7b.sh` with the lifeboat steps lifted from `bm6-lifeboat.sh`
  (`token`, `bundle`, `up`, `down`, `status`, `block`, `stop`, `teardown`). The second keeps `m7t.sh` as the record of
  the row it ran; the plan takes it.
- **A local dry run** of steps 3 to 11 on lifeboatbed's install (it already reaches step 9's export) plus restorebed's
  destination, both in workerd, before any spend. If it needs more than gluing the two beds, it is reported, not
  built here.
- **The restore genesis's source.** `genesis --restore-from lifeboat:<host>` writes `RestoreSource::Lifeboat`; `restore
  plan` and `apply` read whatever `--dir` names and do not check the genesis's source against it. That is as built for
  the vault (`--dir` serves beds). No change; noted because the manifest binds the cutoff and install, not the source.

**Done, 2026-12-04, branch `m7-lifeboat-row`, $0.** `compare.py --entries <dir>` reads the export's
`entries/<chain>/<from>-<to>` pages and fails a page whose row count differs from its name. `m7b.sh` is the hosted
driver. `tests/m7/wp7/lifeboat-dry.sh` is the local dry run, and it passes: lifeboatbed (`KEEP=1`, all 35 lines ok)
exported 14 chains (78 rows) and 7 packs, and failed by name on its halted `names:174` as designed. The dry run then
planned that export at the cursor (13 chains, 69 rows) and at a cutoff one row before the newest (68 rows, none stuck).
It restored a new install in workerd with restorebed's destination path: 7 packs were copied, all 13 chains were 200 at
their plan index and opened, none was held, and apply exited 0. `compare.py --entries` found 13 of 13 chains byte-equal
to the export through the destination's export endpoint, and the logs showed no wasm trap. Against the same restored
destination, `compare.py --entries` also failed on three corrupted copies of the export, each with exit 1: one row
changed and re-framed with a valid digest (MISMATCH), a page missing its last row, and a flipped byte (frame digest).

## Expected size, time and cost

| Part | Estimate | Basis |
| --- | --- | --- |
| Source precreate | about $1.75 | F306 whole, $1.73 for 4,096 groups (graft-m7t) |
| Source otherwise, with the feed on | about $0.5 | graft-m7t's source $2.11 less its precreate, plus about an hour longer up for the lifeboat to catch up and set B to reach it [inference] |
| Lifeboat | $0 on Cloudflare beyond R2 reads of the export bucket (Class B, cents) | BM-6's lifeboat line: its own spend was the install's |
| Destination | about $2 | graft-m7t's $2.03 |
| **Total** | **about $4.5 to $5** | |

**Time:** the export of about 4,100 chains through the puller's `/rows`, one chain at a time, has not been timed
hosted; lifeboatbed's 9th step exports a handful. At the copy's local SQLite reads, a few minutes [guess]. The
destination's T0 to T6 as graft-m7t's, about 45 to 50 minutes.

**Proposed stops, for the lead to set:** the same as graft-m7t: $2.5 on `graft-m7b` before the precreate ends, $8 for
the row, 60 minutes of wall clock for apply's first pass. One more: if the lifeboat has not caught up (nothing owed)
30 minutes after `up`, stop and report the puller's status, since without a whole copy there is nothing to restore.

## Risks

- **The lifeboat at 4,100 chains.** BM-6's copy held 3,159 chains and needed the open-file limit raised. This one holds
  about 4,100 with every shard precreated. Each shard chain holds one row, so the copy is small, but it is the largest
  copy yet.
- **The export at that scale.** One request per chain through `/rows`. A slow or failing request fails the export; the
  operator reruns it into a fresh directory.
- **The puller's cursor versus set B.** If set B has not reached the lifeboat before step 7, the re-apply list is short
  and the revoked-PAT line fails for that reason alone. Step 6 waits on `/status` for each of set B's chains.
- **Shared install account**, as before.

## Not in this row

- F309, the SSH clone line; enroll and `gh` against the lifeboat (BM-6's lines, met).
- An apply to the cursor itself ("The revoked-PAT line"): its outcome is the stated RPO.
- F303 (snapshot restores): a lifeboat copy starts every chain from entry 1, so none is needed.
