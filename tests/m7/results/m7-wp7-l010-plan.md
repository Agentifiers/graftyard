# M7-WP7: L0-10 through BM-7's vault restore (plan, 2026-12-05)

L0-10 moved to BM-7 by the lead's ruling (`decisions/DECISIONS.md`, "`l010-at-bm7`"): 10,000 replayed agent commits on
the restore pair's source, each resolved to a session or a pull request before the vault restore to the chosen cutoff
and again after it, as one run. Pass: 100% before and after. Fail: any lost (`build/BUILD-PLAN.md`, M0's table, L0-10,
and M7-WP8). This plan runs it on the vault restore pair's flow (`tests/m7/wp7/m7t.sh`). Nothing here has run hosted.
It waits on the lead's GO and the stops the lead sets.

## The driver

`tests/m7/wp7/l010.mjs` replays M0-WP16's mix (`tests/m0/wp16/provgen.py`, `tests/m0/results/m0-wp16.md`) through the
product's own routes. M0-WP16's prototype had its own Durable Object, fold and resolver.

- **`setup`**, through the test-faults edge's `/_bed/identity` as the operator: three users who are org admins, an org
  `l10org`, its repository `mono`, and one App `l10-agent`. The App is owned by the install account, installed on the
  org, and flagged `ThirdParty` with `confine refs/heads/claude/**`, as AM1's hosted rows flag theirs. The driver
  publishes its own Ed25519 verifying key on `tokens:0` (kid 41) and signs the App's `ghs_` installation tokens itself
  in `stateless::sign`'s form, as `tests/bf77bed` does. So the row needs no graft-ops and no mint.
- **`push`**: sessions of 5 to 15 commits, pushed 1 to 4 commits at a time, 24 sessions live at once. Each session is
  on `refs/heads/claude/<sid>`, forked from main's tip, and opens a draft pull request after its first push. The kinds
  are weighted as provgen.py weighs them:

  | Kind | Weight | What each commit carries | Pushed by | Expected |
  | --- | --- | --- | --- | --- |
  | run | 0.4 | `Graftyard-Session: https://<host>/l10org/mono/_graftyard/sessions/<task>` naming the App's own external task | the App's `ghs_` | `session:<task>` (a linked `Source::Session`) |
  | claude | 0.3 | `Claude-Session: https://claude.ai/code/<sid>` | the App | `pr:<n>` |
  | notes | 0.2 | `Co-Authored-By: Claude <noreply@anthropic.com>` | the App | `pr:<n>` |
  | forged | 0.1 | `Graftyard-Session` naming another session's live task | a human | `pr:<n>`, never a session |

  Every agent session holds an external task (`POST .../tasks`), named in `X-Graftyard-Agent-Session` when its pull
  request opens, and completed after its last push. Half the pull requests are squash-merged: a human marks the pull
  request ready, two other humans approve it (the two writers `AgentGate` asks of a task with no requester), and one of
  them merges it with `merge_method: squash`. Each squash commit is expected to resolve to its pull request. Branches
  are kept. Half the messages carry a `Signed-off-by` block, which the provenance trailer joins.
- **`late`**: one more run session of 4 commits, pushed after the cutoff.
- **`resolve <label>`**: `GET /repos/l10org/mono/commits/<sha>` under `application/vnd.graftyard.agent+json` for every
  expected sha. This is journey A6, step 2's read (`crates/api/src/trust.rs`, `with_provenance`). A commit resolves to
  `session:<id>` when `graftyard_provenance.sources` holds a linked session, else to `pr:<n>` from
  `graftyard_provenance.pr`, else `none`. GitHub's 422 "No commit found" or a 404 counts as `missing`. The command
  writes the answer per sha, and exits 1 on any sha not as expected. After the restore, it also exits 1 when any late
  sha is not `missing`.

M0-WP16's notes kind also wrote `refs/notes/ai` notes and checked that the vendor App's own note write is refused. That
check is AM1's B0-37 (refused writes to host-owned and notes refs) and does not count toward L0-10's pass line, so it
is left out here. The notes kind keeps its trailer.

## Local proof at $0 (`tests/m7/wp7/l010bed.sh`)

The bed is two installs in local workerd. Each uses restorebed's `install()`: three site scripts of the site's own
build with test-faults and a real trust anchor, the edge's own build, and restorebed's front with its S3 stand-in. Each
site serves its `GitShard`s from a local `shard-server` through the test-faults `SHARD_URL` seam, as migbed does, so
pushes, squash merges and the commit route's object reads all run. The source posts a signed genesis, runs `setup`,
`push N`, `resolve before`, then a cutoff, then `late`. Every chain on the registry is written into a vault bucket on
disk as the vault Worker writes `entries/` pages, and every stored pack the rows name is copied under `pack/`. The
destination then takes restorebed's destination path (`genesis --restore-from vault:bed --cutoff`, `install`,
`restore plan --dir`, `restore apply --dir --no-tokens`) on new shard-servers with empty disks, and runs
`resolve after`.

| Run | Commits pushed | Expected (commits + squashes) | Kinds | Before | After | Late, on the source / after |
| --- | --- | --- | --- | --- | --- | --- |
| N=40 | 40 | 43 | run 32, claude 8 | 43 of 43 | 43 of 43 | 4 resolve to their session / 4 missing |
| N=1000 | 1,000 in 104 sessions, 141 s | 1,053 (53 squash merges) | run 415, claude 267, notes 182, forged 136 | 1,053 of 1,053 (415 sessions, 638 PRs) | 1,053 of 1,053, the same answer for every sha | 4 resolve to their session / 4 missing |

At N=1000 the source's `mono` chain held 1,374 rows and one stored pack, the vault 31 chains and 1,498 rows, and the
plan 30 chains to the cutoff (the source's `Release` is not restored) with none stuck. Apply copied the pack into all
three site buckets, held no chain, and restored all 30. workerd logged no wasm trap.

The bed found and fixed three things in the driver before it passed. First, a squash merge of a pull request with
`AgentMeta` and no requester needs two approvals, so the bed now uses a third human. Second, a forged session's pull
request is the human pusher's own and cannot be approved by that human. Third, GitHub answers a sha a repository lacks
with 422, not 404. The bed also found that the commit route reads each commit's object from the git cache's
upload-pack: about 2 s a read under local workerd with its shard-server, and about 130 ms a commit to push.

## Hosted steps

The row is m7t.sh's pair (`tests/m7/results/m7-wp7-restore-time.md`), run under its own prefix, with these changes:

1. **Builds** as m7t.sh does: the release CLI, the site with test-faults, the vault, and the gitshard image. The edge
   is deployed with m7t's formats list, which holds 32.8, 32.12, 32.14 and 32.52.
2. **Source:** `init`, `sites add` ×3, site day with `--export-bucket`, edge, `BED_TOKEN`, then `install` run to the
   end (F306's whole precreate, $1.73 last time), then `vault init`.
3. **`l010.mjs setup`** and **`l010.mjs push 10000`** against the source edge, then **`resolve before`**. The driver
   resumes from `<out>/l010.json` if it is stopped.
4. **Cutoff**, the next whole minute, then **`l010.mjs late`**, then **`resolve late`** (the late session resolves on
   the source).
5. **Plan-wait** until the vault is past the cutoff, then tear the source down.
6. **Destination**, steps `dst`, `apply` and `check` of m7t.sh unchanged, then **`resolve after`** with
   `LATE_ABSENT=1`. `compare.py` runs as before, so the repository chain (about 15,000 rows, expected in pages at
   `PAGE_BYTES`) is checked byte for byte against the vault.
7. **Spend** and **down**, with the read-back by prefix.

The F309 SSH line is not in these steps (see "F309").

## Expected size and time

- **Rows.** Each push is one entry on `repo:<mono>`, and so is each task create, task completion, pull request open,
  ready, approval and merge. 10,000 commits in about 1,000 sessions come to about 3,500 pushes, about 500 squash merges
  with their ready and approvals, and about 1,000 pull requests and 900 tasks with their completions: about 9,000 to
  10,000 entries on one chain. At 1,000 commits the bed made 1,374 rows [measured, the N=1000 run].
- **Archive and snapshots.** A member archives its stored log only past `LOG_KEEP` (30 days) or `LOG_MAX_BYTES`
  (2 GiB) (`crates/fold/src/snapshot.rs`), so `mono` does not archive in this row. A snapshot may be written, but
  `restore plan` starts each chain at row 1 whenever the vault holds row 1 (`workers/vault/src/restore.rs`), and the
  vault pulls every row from the feed. So neither changes the plan [inference from the code].
- **Push time.** The bed pushed at about 0.13 s a commit locally. Hosted pushes carry about 100 to 300 ms of network and
  a 60 to 200 ms leader commit each [guess from m7t's set A, about 5 s a push including clone]. The driver keeps one
  working tree and does not clone per push. So 10,000 commits take about 1 to 2 hours [guess].
- **Resolve time.** Each resolve is one commit-route read, which fetches the object from the git cache. With 8 reads at
  once, 10,500 reads at 0.3 to 1 s each take about 7 to 25 minutes per pass [guess]. There are two passes, so about
  15 to 50 minutes.
- **Restore.** m7t's T0 to T6 was 49 min 34 s for 4,106 chains. One more chain of about 10,000 rows goes in about 3 to
  5 pages and adds a few minutes [inference].
- **Whole row:** about 4 to 5.5 hours of wall clock.

## Cost and stops

| Part | Estimate | Basis |
| --- | --- | --- |
| Source precreate | about $1.75 | F306, $1.73 on graft-m7t |
| Source during the push and resolve (1.5 to 2.5 h) | about $1.0 to $2.0 | m7t's source otherwise was about $0.2 for 45 minutes idle. Here the repository's leader and the git cache's container run for the whole push, about 10,000 entries and about 10,000 container reads [guess] |
| Destination restore and checks | about $2.0 to $2.5 | m7t's destination about $2 for 4,106 chains, plus one 10,000-row chain and one resolve pass [inference] |
| Containers on both installs | about $0.5 to $1.0 | m7t's $0.75 over about 2.5 h; this row runs about twice as long [inference] |
| Vault account | about $0.05 | m7t |
| **Total** | **about $5.3 to $7.3** | |

**Proposed stops, for the lead to set:**

- **The source's precreate gate**, as on graft-m7t: over $2.5 before `install` prints "created all" for both families,
  stop and tear down.
- **The push gate:** a spend read every 1,000 commits. Over $5 on the prefix before `resolve before` ends, stop the push
  and resolve what was pushed. The row is then reported at the count reached, against L0-10's 10,000, which is a fail
  by its own text. The lead decides whether to carry it.
- **The row:** stop at $9.5 combined across the prefix and the vault account, under the $10 row cap. Spend is read at
  each step and every 15 minutes during apply.
- **Wall clock:** if the push has not reached 5,000 commits 90 minutes after it starts, stop and report the rate.

The prefix read undercounts once a script is deleted, so the source's last read is taken before its teardown, as on
graft-m7t.

**Prefix:** this plan proposes `graft-m7p`, on the install account and the vault account. No new account or zone is
used. The lead names the prefix.

## F309: the SSH clone line

F309's check is a clone through Spectrum with the kept key, and the removed key refused, on the destination. This
plan checked whether that can ride the pair without a second Pro zone (read-only API calls and Cloudflare's docs,
2026-12-05):

- graftyard.dev is on the Pro plan. Its only Spectrum app is `ssh.graftyard.dev`, `tcp/22` with a Worker origin
  (graft-m3f's edge), `traffic_type: worker` [measured].
- Cloudflare's "Protocols per plan" says a Pro zone may have one SSH app, one Minecraft app, and, separately, one
  Worker-origin TCP app on any single port, "in addition to their existing plan-supported applications" [doc,
  developers.cloudflare.com/spectrum/protocols-per-plan, dated 2026-11-19]. graftyard.dev's one app is itself a
  Worker-origin app. So the Worker-origin slot is probably the one it uses, and the refusal F309 recorded (400 11034
  for a second `tcp/22`) does not say whether a Worker-origin app on another port would be refused [unverified].
- `graftyard ssh spectrum` writes only `tcp/22` apps, and the edge's SSH path takes connections on whatever port
  Spectrum sends. A clone on another port needs `ssh://git@<host>:<port>/...` and a CLI flag for the port.

Three options, for the lead:

- **(a)** Try one Worker-origin app on another port of graftyard.dev, such as `tcp/2222` for `ssh-m7p.graftyard.dev`,
  pointed at the destination's edge, through the API. If Cloudflare refuses it, that is the finding, and nothing
  changed. If it accepts, the destination deploys with `--ssh <store>`, and the clone runs with the kept key and the
  removed key. Then the app is deleted. This costs nothing beyond the row: Spectrum on Pro carries no per-app price
  that this plan found [unverified]. It needs a `--port` on `graftyard ssh spectrum` (a small CLI change at $0) and the
  destination's SshFront containers, about $0.1 to $0.3 more [guess].
- **(b)** A planned graft-m3f SSH window: repoint `ssh.graftyard.dev` at the destination's edge for the check, then
  back. This takes production SSH off graft-m3f for that window, which the lead ruled out earlier.
- **(c)** Carry F309 open, and run L0-10 without it.

This plan proposes (a) as a 5-minute try at the destination's `check` step, with (c) as its fallback, and makes no
Spectrum call until the GO.

## Risks

- **The push's hosted rate is a guess.** The wall-clock stop bounds it.
- **One hot repository chain.** About 10,000 entries on `repo:<mono>`, at about 2 pushes a second at peak. That is
  under `HOT_PUSHES` per 5 s [inference]. Admission demotes an actor past `DEMOTE_PER_MIN` (60) writes a minute to
  Agent class, which only reorders its commands.
- **The repository chain in pages:** about 10,000 rows of small pushes is under `PAGE_BYTES` per page in 3 to 5 pages
  [inference]. Paging passed hosted on graft-m7t with `big`.
- **The install account is shared** with other threads. The prefix read is this row's figure.

## What rides the row

- L0-10 at 10,000 commits (the gate clause carried from LM-3).
- A second hosted measure of BM-7's vault restore time, now with one large repository chain.
- F309 under option (a), if the lead takes it.
