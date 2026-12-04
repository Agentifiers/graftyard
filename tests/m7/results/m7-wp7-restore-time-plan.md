# M7-WP7: BM-7's restore time from a fully precreated pair (plan, 2026-12-04)

The hosted vault restore pair (`tests/m7/results/m7-wp7-restore.md`) passed every correctness line it ran. It does not
count for restore time, for two reasons: the source's precreate was stopped at 3,070 of 3,072 `Tokens` and 331 of
1,024 `Names` shard groups, and the destination ran `restore apply --no-tokens`. This plan reruns the pair with every
shard precreated on the source and the destination's apply as an operator would run it, and times the restore from
the destination's first command to its open. Nothing here has run. It waits on the lead's GO and the stop the lead
sets.

## What the row measures

BM-7 has no restore-time pass line. Its row asks that each restore lose no entry up to its cutoff and that PATs, SSH
keys, a user-owned repository and an org name work afterward (`build/BUILD-PLAN.md`, M7-WP8). The RPO table's
"Account compromise or destructive deploy" row gives the RTO only as the procedure (`design/DESIGN.md`, "Downtime").
So this row reports the time as a measured figure, split by step, and passes or fails on BM-7's correctness lines as
the last row did. If the lead wants a time target, it goes into BM-7 as a design or operator change, not into this
plan.

**Timed, on the destination, in UTC from the timestamped logs:**

| Mark | When |
| --- | --- |
| T0 | `graftyard init` starts |
| T1 | The third `sites add` returns |
| T2 | `restore plan` has written the plan that apply uses (the vault already past the cutoff) |
| T3 | `install` reports "a restore genesis" (edge, site day, edge, `BED_TOKEN` and install done) |
| T4 | `restore apply` reports its packs copied |
| T5 | The last chain of the first pass answers: every chain is at its plan index, with writes closed |
| T6 | The open pass ends: every chain answers `opened` |
| T7 | Apply's shard create after the rows reports "created all" for both families |
| T8 | `check.mjs` and `compare.py` pass |

**The restore time is T0 to T6**, the time to open writes. Each segment is reported too, and the first pass is split by
restore order class (`Names`; then `Tokens`, `Authz` and `Ids`; then `Identity` and repositories), from the chain
lines apply prints in class order. A rerun for a transient 503 counts inside the time it took. T6 to T7 and T7 to T8
are reported beside it.

Apply prints its chain lines without a time, so every command's output goes through
`awk '{ print strftime("%FT%TZ", systime(), 1), $0; fflush() }'`. That makes no code change.

## Expected size and time

- **Chains.** The source holds `Ids`, `Authz` for the install, 3,072 `Tokens` and 1,024 `Names` shard chains, and
  set A's about 10 chains (two users' `Authz` and `Identity`, the org's `Authz`, two repositories). That is about
  4,110 chains, against 3,410 last time. The source's `Release` chain is not restored.
- **Apply's first pass.** It runs at about 180 new chains a minute at `RESTORE_AT_ONCE` = 32
  (`m7-wp7-restore.md`, "`restore apply`"), so about 23 minutes [inference].
- **Open pass.** At the rerun's 400 to 700 chains a minute, about 6 to 10 minutes [inference].
- **The shard create after the rows.** Every shard group already exists, so each create answers the probe. This has
  never been timed. At the precreate's rate, 3,401 groups in 16 minutes, it takes at most 20 minutes, and probably
  far less [guess].
- **T0 to T3** took about 17 minutes last time (08:54 to 09:11, the restore genesis and plan included), so **T0 to
  T6 is expected at about 50 to 60 minutes** [inference].
- **Paging.** Every chain set A writes is far below `PAGE_BYTES` (4 MiB), so paging does not trigger. The lead
  recorded the 4 MiB as [inference] until a hosted restore measures it. One optional change makes this row measure it.
  Set A gains a repository `big` with 6 pushes of a 900 KB random file each. Each is under `INLINE_MAX` (1 MiB), so
  it is stored inline in its entry, and the chain's rows are about 5.3 MiB. That makes 2 pages at the default size.
  `check.mjs` then checks `big`'s head over HTTPS. Both are changes to `tests/m7/wp7/seed.mjs` and `check.mjs` at $0,
  made after the GO, and the lead can drop them.

## Steps

The same sequence and scripts as the last row (`m7-wp7-restore.md`, "Steps"), built from main at its head when the
GO comes. The site and edge use `--test-faults` for `/_bed/identity`. The prefix is `graft-m7t`, so the spend reads
cannot mix this row with the last. Sites a, b and c are in enam, weur and apac on the install account, and the vault
is on the vault account. No new account, zone or Spectrum app is used.

1. **Builds.** The release CLI, the site bundle (with and without `test-faults`), the vault bundle and the gitshard
   image. **No SSH front.** The SSH clone line cannot run hosted (F309), so the site day runs with `--ssh-off` and
   the edge without `--ssh`, as `tests/m7/f284/row.sh` does. That drops the `sshfront` containers and the edge-first
   ordering the last row needed for `EDGE`. SSH keys are still added and removed over the API, and `check.mjs` reads
   them back.
2. **Source: `init`, `sites add` ×3, site day with `--export-bucket`, edge, `BED_TOKEN`.**
3. **Source: `install --genesis`, run to the end.** It must print "created all 3072 Tokens shard groups" and "created
   all 1024 Names shard groups". A failed range is retried by running `install` again, as the CLI says. The spend
   for this window is F306's measurement of a whole precreate.
4. **`vault init`** on the vault account, as last time.
5. **Set A** (`seed.mjs a`, plus `big` if kept). Wait for the export feed's next round (the site's `*/15` cron) and
   for the vault to hold set A.
6. **Cutoff,** the next whole minute. **Set B** (`seed.mjs b`).
7. **Wait for the vault to pull past the cutoff.** That is the next feed round plus a minute of pull. Read
   `restore plan`'s `newest row` until no later read adds rows. The last row's first plan was 47 s behind the cutoff
   because it ran too soon. Then tear the source down (`teardown.sh graft-m7t-src`), after one last spend read of it.
8. **Destination, T0 to T3.** `init`, `sites add` ×3, `genesis --restore-from vault:<vault account> --cutoff`,
   `restore plan`, two R2 tokens through the tokens API as last time, site day, edge, `BED_TOKEN`, `install`.
9. **`restore apply --mint-key`**, without `--no-tokens` or `--page-bytes`, at the default 32 at a time. A pass with
   transient 503s is rerun at once, and the rerun counts in the time.
10. **Checks.** `check.mjs` (finding 3's `GET /user/keys` line now expects `keep` and not `late`) and `compare.py`
    over every chain with writes past creation.
11. **Teardown** of the destination, the vault and the tokens, with a read-back by prefix (`teardown.sh`).

## Cost and stops

| Part | Estimate | Basis |
| --- | --- | --- |
| Source precreate | about $1.8 | $1.48 for 3,401 groups (F306), scaled to 4,096 by count [inference] |
| Source otherwise (sites idle, set A and B, about 45 minutes before teardown) | about $0.2 | Last source $1.6 to $1.7 less its $1.48 precreate |
| Destination restore | about $2.5 | Last destination about $2.6 to $2.7, of which about $0.5 containers, so about $2.1 for 3,410 chains over 9 apply runs; scaled to about 4,110 chains [inference] |
| Destination's shard create after the rows | up to $0.5 | Never measured; the groups exist, so each create should write little [guess] |
| Containers, both installs | about $0.5 | $1.01 last time with `sshfront` over about 2.5 h; gitshard only now |
| Vault account | about $0.05 | $0.02 last time |
| **Total** | **about $5 to $5.5** | |

**Proposed stops, for the lead to set:**

- **The source's gate:** if `graft-m7t` reads over $2.5 before `install` prints "created all" for both families, stop
  the install, tear down, and report F306's figure. There is no restore-time row without a whole precreate.
- **The row:** stop at $8 combined across the install account's `graft-m7t` prefix and the vault account, under the
  $10 per row. Read spend at each mark, T0 to T8, and every 15 minutes during apply. Over $8, stop the apply and tear
  down.
- **Wall clock:** if apply's first pass has not reached every chain 60 minutes after T4, stop and report what it
  reached. A stall there is the finding, and the time does not count.

The prefix read undercounts once a script is deleted (`m7-wp7-restore.md`, "Spend"). So the source's last read is
taken before its teardown, and the row's total is the sum of the two installs' last reads plus the vault account.

## Risks

- **F306.** The precreate's cost is the largest single line, and only a fraction of it has been measured. The source
  gate bounds it.
- **Transient 503s.** One `Tokens` voter that does not answer within the feed window, on 1 to 2 chains of 3,410 per
  pass, needs a rerun. At about 4,110 chains, expect 1 to 3 per pass.
- **The shard create after the rows is unmeasured** on a destination where every shard exists. If it is slow or
  costly, it is reported apart from the restore time, which ends at the open.
- **The install account is shared** with other threads' installs. The prefix reads are this row's only figure, and the
  whole-account read is context.
- **Vault lag.** A plan read before the vault passes the cutoff restores less. Step 7 waits for it.

## What rides the row

- Finding 3's fix (`restore-reapply-identity`): `GET /user/keys` lists `keep` and not `late` after the restore, the
  check the last row failed.
- `restore-pages`: the manifest is `graftyard/restore-manifest/4`. Every chain goes whole unless `big` is seeded, and
  then `big` goes in 2 pages, which is the first hosted measure of `PAGE_BYTES`.
- F306's whole-precreate cost, from step 3.

## Not in this row

- **F309**, the SSH clone line. It still needs a second Pro zone or a planned graft-m3f SSH window.
- **L0-10** (`decisions/DECISIONS.md`, "`l010-at-bm7`"). Its 10,000 replayed agent commits on the source before the
  cutoff are an AM3 replay, not this row's seed. Adding them would change the chain count and the cost, so it gets its
  own plan if the lead wants it on the same pair.
- **The lifeboat-export restore**, BM-7's second restore, which comes next.
- **F303**, snapshot restores.
