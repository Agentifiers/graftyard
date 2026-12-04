# M7-WP7: BM-7's restore time from a fully precreated pair, graft-m7t (2026-12-04)

This row ran `tests/m7/results/m7-wp7-restore-time-plan.md` once, with the lead's GO (T-01a17bda): a $2.5 gate on the
`graft-m7t` prefix before the source's precreate finished, an $8 stop on the row combined with the vault account, and
60 minutes of wall clock for apply's first pass. Both installs were three sites (`graft-m7t-{src,dst}-site-{a,b,c}` in
enam, weur and apac) on the install account, built from main `4c710079`, site and edge with `--test-faults` and no
SSH front (`--ssh-off`, F309). The vault (`graft-m7t-vault`) ran on the vault account. The driver is
`tests/m7/wp7/m7t.sh`, one step per call, with every log line timestamped.

**Result: restore time T0 to T6 = 49 min 34 s** (17:21:55 to 18:11:29), from the destination's `graftyard init` to the
open pass's last chain, for 4,106 chains. The source precreated every shard group (3,072 `Tokens`, 1,024 `Names`), and
apply ran without `--no-tokens`. **Every correctness line passed** (`check.mjs`, every check; `compare.py`, 2,132 of 2,132 chains byte-equal to the vault).
The large repository `big` (about 5.3 MiB of inline pushes) went in **2 pages** and clones `fsck --strict` clean, the
first hosted measure of `PAGE_BYTES`. **F306's whole precreate: $1.73 in 20 minutes** for 4,096 groups. **Spend
about $4.14 for the row**, under the $8 stop. Everything is torn down.

## Timeline

All times are UTC, from `$L/marks.log` and the timestamped logs.

| Step | Time | Result |
| --- | --- | --- |
| Builds | to 16:07 | Release CLI, site bundle with `test-faults`, vault bundle and signed release folder, gitshard image |
| Image push | 16:08:44 | Spend clock start. `graft-m7t-gitshard`, pinned by digest |
| Source: `init`, `sites add` ×3 | 16:09 to 16:13 | Site c's latency check got a transient HTML error page; `sites add`'s own rerun converged |
| Source: edge, site day, `BED_TOKEN` | 16:13 to 16:22 | The edge's first deploy uploaded, then read the new Worker back as 10007 ("does not exist"); the second deploy went through. `m7t.sh` now retries it once |
| Source: `install --genesis` | 16:22:51 | `Release` committed the genesis at index 3 |
| Source: precreate | 16:22:51 to 16:40:48 | "created all 3072 Tokens shard groups" at 16:36:29, "created all 1024 Names shard groups" at 16:40:48 |
| `vault init` | 16:43 | Bucket in ENAM, 4 lock rules, the vault Worker from the signed release, pull cron every minute, a 2-day export token |
| Set A | 16:44 to 16:46 | As last time (`m7ra`, `m7rb`, PATs `keep` and `late`, `m7rorg`, `m7ra/own`, `m7rorg/orgrepo`), plus `m7ra/big` (`repo:65537`) with 6 inline pushes of 900,000 random bytes |
| Vault holds set A | 17:02 | After the 17:00 feed round: 54 `feed/`, 6 `snapshot/`, 3 `pack/` objects |
| Cutoff | 17:04:00 | |
| Set B | 17:04:04 to 17:04:30 | `m7ra`'s `late` PAT revoked, `late` SSH key removed, `own` pushed `b1.txt`, `m7ra/after` created |
| R2 tokens | 16:50 | Two account-owned tokens through the tokens API (`m7t.sh s3`) |
| Plan wait | 17:05 to 17:18 | 4,106 chains to the cutoff; 10,586 rows, then 10,587 from 17:07 on, unchanged after the 17:15 round |
| Source torn down | 17:19 to 17:21 | After its last spend read. Read-back empty |
| **T0** destination `init` | **17:21:55** | |
| **T1** sites, edge, site day, `BED_TOKEN` | **17:25:23** | 3 min 28 s. The edge deployed on its first try |
| Restore genesis | 17:25:23 | `genesis --restore-from vault:<vault account> --cutoff 2026-12-04T17:04:00Z`, signed |
| **T2** `restore plan` | **17:29:12** | 3 min 49 s, of which about 3 min 25 s was one S3 GET that never answered (below). The plan matches the one plan-wait wrote, byte for byte |
| **T3** `install` | **17:29:18** | "a restore genesis: run `graftyard restore apply`" |
| **T4** packs copied | **17:29:52** | 3 packs, 0 chains held |
| **T5** every chain at its index, writes closed | **18:03:31** | Run 1's first pass reached 4,104 of 4,106 chains by 17:56:46 (27 min after T4); run 2 reached all 4,106 |
| **T6** open pass ends | **18:11:29** | "restored 4106 chains"; every chain answered `opened true` |
| **T7** shard create after the rows | **18:13:57** | "created all" for both families, every group already there |
| **T8** checks | 18:14:32 to 18:44:59 | Below. The 1,200 s `timeout` the step was run under stopped `compare.py` at 1,400 chains read with no mismatch; the other 732 were compared at once from the same feed copy and export token |

**By step:** T0→T1 3 min 28 s (sites and deploys), T1→T2 3 min 49 s (genesis and plan), T2→T3 6 s (install),
T3→T4 34 s (pack copy), T4→T5 33 min 39 s (rows to every chain, two runs), T5→T6 7 min 58 s (open pass), T6→T7
2 min 28 s, T7→T8 31 min, nearly all of it `compare.py` reading 2,132 chains one at a time.

## `restore apply` by class

Each `restore_order` class finishes before the next starts: `Names`, then `Tokens`, `Authz` and `Ids`, then
`Identity` and repositories.

| Pass | `Names` (1,024) | `Tokens`, `Authz`, `Ids` (3,077) | `Identity`, repositories (5) |
| --- | --- | --- | --- |
| Run 1, rows (new chains) | 17:30:05 to 17:36:38, 6 min 33 s, about 156 a minute | 17:36:49 to 17:56:30, 19 min 41 s, about 156 a minute; 2 failed | 17:56:42 to 17:56:46 |
| Run 2, rows (each chain answers from what it holds) | 17:57:16 to 17:58:36, 1 min 20 s | 17:58:38 to 18:03:26, 4 min 48 s; the 2 restored | 18:03:28 to 18:03:31 |
| Run 2, open | 18:03:33 to 18:05:24, 1 min 51 s | 18:05:26 to 18:11:24, 5 min 58 s | 18:11:26 to 18:11:29 |

- **Run 1 left 2 of 4,106.** `tokens:1618` answered 503 (a voter not answering within the feed window, as last time)
  and `tokens:2436` failed in transport (status 0). Apply said to run it again, and run 2 restored both. A rerun
  re-posts every chain, so the two cost the whole 6 min 40 s of run 2's rows pass; T5 would have been about 17:56:46
  without them, which puts **T0 to T6 at about 43 minutes** for a pass with no transient failure [inference].
- **The re-apply list** held 4 commands, each committed after its chain's rows: `Revoke` of `m7ra`'s `late` PAT
  (`tokens:2268`), `RemoveSshKey` of `late` (`tokens:1569`), `RemoveCredential` of `late` on `identity:7310001`
  (finding 3's fix, `restore-reapply-identity`), and the minting key rotation (`PutVerifyingKey`, `tokens:0`).
- **Paging.** `repo:65537` (`big`, plan index 14) went in 2 pages: config at 1, page ends at 1 and 9, then the last
  page to 14 (`restore-apply.json`, `pages`; the edge's answer `"pages": 2`). Its whole-chain call came back 200 in
  the same few seconds as the other repositories on both runs. `PAGE_BYTES`'s 4 MiB held at about 5.3 MiB of rows;
  no page answered 413 or 5xx.
- **The shard create after the rows** took 2 min 28 s for 4,096 groups that existed already.

**The plan's S3 GET hung.** At 17:25:23 `restore plan` read the vault; one of its signed GETs held an open
connection and never answered, with no time limit, for 3 min 25 s before it was killed and rerun (17:28:50); the
rerun took 22 s. `cli/src/restore.rs`'s vault reads and site-bucket puts had no timeout (only `restore apply`'s edge
calls did). Fixed on this branch: every S3 call now times out after `S3_CALL_FOR` (300 s, a pack's body included),
and a vault read that fails in transport or times out is sent again, freshly signed, up to 3 times. Checked locally
against a socket that accepts and never answers: with the timeout at 2 s, `restore plan` failed after 3 tries in 6 s
instead of hanging. The time the hang cost is inside T1→T2.

## Checks

**After the restore** (`tests/m7/wp7/check.mjs`, 18:15:11 to 18:16:06): **every check passed.**

| Check | Result |
| --- | --- |
| `m7ra` keep PAT, `m7rb` keep PAT | 200, 7310001; 200, 7310002 |
| `m7ra` late PAT, revoked after the cutoff | 401 |
| `m7rb` late PAT, never revoked | 200 |
| `GET /orgs/m7rorg`; `m7ra`'s membership | 200, 7310010; 200, `admin` |
| `m7ra`'s SSH keys, `GET /user/keys` | **`keep` listed, `late` not** (finding 3's fix, hosted) |
| `m7ra/own`, `m7rorg/orgrepo`, `m7ra/big` | 200, ids 65536, 131072, 65537; `main` at set A's heads over HTTPS |
| Clone `m7ra/big` | `fsck --strict` clean, 6 big files |
| `m7ra/after`, created after the cutoff | 404 |
| Clone `m7ra/own` | `fsck --strict` clean, `README.md`, `a1.txt`, `a2.txt` |
| Push to `m7ra/own` after the restore | Acknowledged and served back |

**Rows byte for byte** (`compare.py`): every chain with writes past creation, 2,132 of them (every non-sharded chain
and every `Tokens` and `Names` shard past index 1), read through the destination's export endpoint under an
install-scoped export token and compared with every `feed/` object the vault holds. **2,132 of 2,132 byte-equal through the plan index**: 1,400 in
the first run (18:16 to 18:34, no mismatch; `$L/check.log`) and the other 732 in the second (18:36 to 18:44, "732 of
732 chains byte-equal"; `$L/compare-rest.log`).

## Spend

`tests/fanout/acctcost.py` from 16:08:44Z, the prefix `graft-m7t` on the install account; the vault account whole.

| Read | `graft-m7t` |
| --- | --- |
| 16:24 to 16:26, precreate under way | $0 (the meter lags a few minutes) |
| 16:28 | $0.11 |
| 16:32 | $0.33 |
| 16:36 | $0.74 |
| 16:40 | $1.41 |
| 16:42, precreate done | $1.73 |
| 17:18, source's last read before teardown | $2.11 |
| 17:46, destination in apply | $0.30 (the source's deleted scripts have left the sum) |
| 18:02 | $0.95 |
| 18:10 | $1.66 |
| 18:36, checks | $2.00 |
| 18:45, destination's last read before teardown | $2.03 |
| Vault account, whole, 18:45 | $0.00 |

**F306: the whole precreate cost $1.73 in 20 minutes** (16:22:51 to 16:40:48 plus the meter's lag; $0 before it,
$0.32 more over the 36 minutes after, with the sites idle and set A and B). That is $0.42 per 1,000 groups, against
F306's $1.48 for 3,401 (also about $0.44 per 1,000); the plan's estimate was about $1.8. The $2.5 gate never came
close.

**Total: about $4.14**, against the $8 stop: the source $2.11 (its last read), the destination $2.03 (its last read,
about 1 h 23 min up, of which 31 min of checks), and the vault account $0.00. The whole install account, other
threads' installs included, read $3.34 from 16:08 at 18:45, so it too drops the source's deleted scripts. The plan's estimate was about $5 to $5.5.

## Teardown

`tests/m7/wp7/teardown.sh` and `m7t.sh down`.

- **Source, 17:19 to 17:21.** 12 shard containers torn down through the test edge, 4 scripts, the container
  applications, 4 buckets (61, 58, 31 and 41 objects) and 3 queues deleted. Read-back:
  `scripts [] containers [] buckets [] queues []`.
- **Destination, 18:46 to 18:48.** 3 shard containers, 4 scripts, 3 container applications, 3 buckets (19, 9 and 14
  objects), 3 queues. Read-back: `scripts [] containers [] buckets [] queues []`.
- **Vault account.** Lock rules cleared, 73 objects emptied, the bucket and the `graft-m7t-vault` script deleted.
  Read-back: no bucket, no script.
- **Tokens and image.** Both R2 tokens deleted; neither account lists a `graft-m7t` token. The image
  `graft-m7t-gitshard:4c710079` deleted; the registry lists no `graft-m7t` image.
- **Read-back, 18:49.** `containers left: []`, and no `graft-m7t` script, bucket or queue on either account.

## What this settles and what is left

- **BM-7's restore time,** measured: 49 min 34 s from `init` to open for 4,106 chains, about 43 minutes without the
  two transient failures. BM-7 has no numeric target, so this is the figure, not a pass line.
- **Finding 3,** hosted: `GET /user/keys` lists `keep` and not `late` after the restore.
- **`restore-pages`,** hosted once: a 5.3 MiB chain in 2 pages at the default `PAGE_BYTES`. The flip line ("pages
  that take longer than the whole post did") did not trip: `big`'s call took as long as the other repositories'.
- **F306,** measured whole: $1.73 for 4,096 groups.
- **New:** the vault read without a timeout, fixed on this branch.
- **Left:** a rerun that re-posts every chain for two failures is most of run 2's time. `restore apply` could rerun
  only the chains `restore-apply.json` lists as not 200; not built, as a follow-up for the lead. F309 (SSH clone
  line) and the lifeboat-export restore are unchanged.
