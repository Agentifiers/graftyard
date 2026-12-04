# M7-WP7: the hosted vault restore pair, graft-m7r-src to graft-m7r-dst (2026-12-04)

This row ran BM-7's vault restore once on a hosted pair, with the lead's GO (T-01a17bda): a $6 combined stop, a
15-minute gate of under $1.2 with the source up and the vault pulling, two short-lived R2 tokens through the tokens API,
and the teardown order in `tests/m7/wp7/teardown.sh`. Both installs were three sites (`graft-m7r-{src,dst}-site-{a,b,c}`
in enam, weur and apac) on the install account, built from main `b9b83ec7` plus `m7-restore` (`a9c0e25b`), site and
edge with `--test-faults`, for `/_bed/identity` seeding. The vault (`graft-m7r-vault`, its bucket and Worker) ran on the
vault account. The runner account was not used.

**Result: pass on every correctness line run, with three deviations.** Restoring to cutoff `2026-12-04T09:05:00Z`, the
destination holds every chain the vault held at the cutoff. All 1,601 chains with writes past their creation row, which
is every non-sharded chain plus each `Tokens` and `Names` shard set A wrote, are byte-equal to the vault through their
plan index, read back through the destination's export endpoint (`tests/m7/wp7/compare.py`, 1,601 of 1,601). After the
restore, both users' kept PATs answer 200 and `m7ra`'s PAT revoked after the cutoff answers 401. The org answers by
name, with `m7ra` an admin. Both repositories are at set A's heads. `m7ra/after`, created after the cutoff, is 404.
`m7ra/own` clones (`fsck --strict` clean) and takes a push. The SSH key removed after the cutoff no longer
authenticates: its `Tokens` row reads `sshKey: null, sshRemoved: true` on the destination. `GET /user/keys` still lists
it, though (finding 3 below).

**Deviations, recorded by the lead's ruling:**

1. **The source's install was stopped partway through the precreate.** The source's `graftyard install` was killed at
   09:03Z, 16 minutes into its `Tokens` and `Names` precreate, after its $1.48 broke the 15-minute gate (below). The
   source therefore holds only the shard groups the precreate made by then (3,070 of 3,072 `Tokens`, 331 of 1,024
   `Names`; the vault's plan of the source) and the ones set A touched. The destination restores only those.
2. **The destination skipped the precreate** (`restore apply --no-tokens`). The restore was never measured with the
   full 3,072 `Tokens` and 1,024 `Names` groups, so **BM-7's restore-time figure does not count from this row; only
   its correctness lines do.**
3. **BM-7's SSH clone line was not run hosted** (OPEN-QUESTIONS F309). `graftyard ssh spectrum --hostname
   git-m7r.graftyard.dev` was refused with 400 11034 "Zone cannot create more applications for requested protocol".
   graftyard.dev's plan allows one `tcp/22` Spectrum app, and production's `ssh.graftyard.dev` (graft-m3f) holds it.
   The lead ruled out repointing it and a new zone. In its place, two checks over HTTPS on the destination (see SSH
   below).

## Steps

All times are UTC.

| Step | Time | Result |
| --- | --- | --- |
| Builds | to 08:29 | The release CLI; the site bundle (built twice, once without and once with `test-faults`); the vault bundle; images `graft-m7r-gitshard` and `graft-m7r-sshfront` pushed and pinned by digest. The spend clock started at 08:26:18 |
| Source: `init`, `sites add` x3 | 08:31 to 08:33 | Three sites, buckets, `PrSync` queues, container applications |
| Source: edge, then site day | 08:34 to 08:46 | The site day binds the edge's `EDGE` for SSH, so the edge had to exist first. The first site day failed with 10143 "Service binding 'EDGE' references Worker ... which was not found". The edge was deployed `--ssh-off`, then the site day ran with `--export-bucket graft-m7r-src-export --ssh <store> --ssh-image <digest> --edge graft-m7r-src-edge`, then the edge again with `--ssh` (graft-m3f's public host keys, R60) and `--export-bucket`, then `BED_TOKEN` |
| Source: `install --genesis` | 08:47 | `Release` committed the genesis at index 3. The precreate loop started |
| `vault init` | 08:48 | Bucket `graft-m7r-vault` in ENAM, 4 lock rules (35 days on `feed/`, `entries/`, `snapshot/`, `pack/`), the vault Worker from a release folder signed by the test's release key, pull cron every minute, a 2-day install-scoped export token |
| Set A (`tests/m7/wp7/seed.mjs a`) | 08:51 to 08:53 | Users `m7ra` (7310001) and `m7rb` (7310002), each with PATs `keep` and `late`; org `m7rorg` (7310010) with `m7ra` as admin; `m7ra/own` (`repo:65536`) with two pushes; `m7rorg/orgrepo` (`repo:131072`) with one push; `m7ra`'s SSH keys `keep` and `late`. Every PAT answered `GET /user` 200 |
| Feed's first round | 09:00 | The site's `*/15` cron kicked the export feed's first round: `export/000029939581/0000000000` (122 KB) |
| 15-minute gate | 09:02 | **Functional half passed**: the vault held 3 feed objects, 2 packs and 4 snapshot objects. **Cost half failed**: `graft-m7r` at $1.32 against $1.2. All of it was the precreate (Spend) |
| Source's install stopped | 09:03 | Exit 143. Prefix spend stopped climbing ($0.01 in the next three minutes) |
| Cutoff | 09:05:00 | Chosen after set A and before set B |
| Set B (`seed.mjs b`) | 09:05:08 to 09:05:26 | `m7ra`'s `late` PAT revoked through `/_bed/identity` (`GET /user` then 401); `m7ra`'s `late` SSH key deleted (`DELETE /user/keys/{id}`, 204); `own` pushed `b1.txt` (`6eeacf17`); `m7ra/after` created (`repo:65537`) |
| R2 tokens | 09:07 | Two account-owned tokens through `POST /accounts/{id}/tokens`: Object Read on the vault bucket in the vault account, and Object Read and Write on the destination's three pack buckets |
| Destination: `init`, `sites add` x3 | 08:54 to 08:57 | Site c's join probe answered a transient Worker exception and `sites add` rolled it back cleanly. The retry was refused for 60 s (R2's 10073: "same-name recreation is blocked"), then passed |
| Destination: restore genesis, plan | 09:07 to 09:08 | `genesis --restore-from vault:<vault account> --cutoff 2026-12-04T09:05:00Z`, signed with the destination's customer key. `restore plan`: 3,194 chains, then 3,407 once the vault had pulled past the cutoff (below) |
| Destination: edge, site day (`--ssh`), edge (`--ssh`), `BED_TOKEN`, `install` | 09:09 to 09:11 | `Release` committed the restore genesis at index 3: "a restore genesis: run `graftyard restore apply`" |
| `restore apply --no-tokens --mint-key` | 09:12 to 10:43 | Below. 2 packs copied into the site buckets, 0 chains held. Every chain answered 200 at its plan index, and 3,408 of 3,410 opened on the open pass. The other two (`tokens:1003`, `tokens:1067`, each a 503 with one voter not answering) answered 200 at their index on the rerun at 10:58, which was stopped for teardown at 11:11 before its open pass, so those two stayed closed |
| Source torn down | 09:33 to 09:34 | As soon as no check read from it (the vault holds what the destination reads). Read-back empty |
| Checks | 10:43 to 11:09 | Below |

## `restore apply`

**Serial was about 12 s per chain.** Apply as built posted one chain at a time, and each call waits out its chain's
election, about 12 s hosted. 27 chains took 5 minutes 50 s (09:12:10 to 09:18:00), so 3,407 chains would have taken
about 11 h. The pass loop now posts `RESTORE_AT_ONCE` = 32 chains at a time within each restore order class (`Names`,
then the owners' chains, then repositories), so each class still finishes before the next starts. At 16 it ran about 75
chains a minute, and at 32 about 180 for chains not yet restored. A rerun, where each chain answers from what it holds,
ran 400 to 700 a minute. Commit "restore apply posts 32 chains at a time"; restorebed passed on it.

What the hosted pass found, each fixed in the same commit:

- **A hung call stalled a pass.** One call never answered, and the pass waited on it for good. Each call now times
  out after `RESTORE_CALL_FOR` (180 s, against the edge's 60 s feed and about 20 s election).
- **Fresh TLS handshakes failed now and then.** Two passes stopped on one `tls connection init failed` (`Connection
  timed out`, then `Resource temporarily unavailable`), and one pass with the error counted per chain lost 8 calls that
  way. The calls now share one `ureq::Agent`, so the 32 threads reuse their connections, and the next pass lost none.
  A transport failure now counts as a chain not restored yet, as a 503 does, and the rerun repeats it, instead of
  ending the pass.
- **A transient 503 every few thousand calls.** One voter of a `Tokens` shard gave no answer within the feed window
  (`"fed": [{"answer": "no answer", ...}]`), on 1 to 2 chains of 3,410 per pass. The rerun restored each. Not a fix;
  apply already says to run it again.

**A repository created after the cutoff was planned** (commit "restore plan leaves out a repository its restored
Names rows do not own"). `m7ra/after`'s entry 1 is its bootstrap config, whose `at` is its placement record's
(`m7ra`'s, from 08:51), not the repository's creation, so the planner counted it as at or before the cutoff. Apply
posted it with no owner and the edge answered 422 "repo:65537 is restored with its owner". Its `RepoOwner` row is past
the cutoff, so the restored `Names` rows name no owner for it: it did not exist then. `read_plan` now drops a
repository, repository-metadata or network chain whose restored `Names` rows give it no owner. The plan test adds two
repositories under one owner, with entry 1 before the cutoff and `RepoOwner` before and after it; the second must be
absent, and the test fails without the fix.

**The vault's lag.** The first plan, at 09:07, found 3,194 chains with the newest row at 09:04:13, 47 s behind the
cutoff, before the vault had pulled the feed rounds that held the rest of the minute. It is the RPO line the report
states (`behind_cutoff_ms`). The plan apply used, at 10:00, held 3,410 chains, the same newest row and 8,246 rows.

## Checks

**Rows byte for byte** (`compare.py`): for each of the 1,601 chains with writes past creation (every non-sharded
chain: `authz:1`, `authz:7310001`, `authz:7310002`, `authz:7310010`, `identity:7310001`, `identity:7310002`, `ids`,
`repo:65536`, `repo:131072`; and every `Tokens` and `Names` shard past index 1), the destination's
`GET /api/graftyard/v1/export/chains/<chain>/entries` from 1, under an install-scoped export token the destination's
customer key signed, against every `feed/` object the vault holds, decoded with `decode_object`'s framing.
**1,601 of 1,601 byte-equal through the plan index.** Each served more rows than the index: the restore's own entries
after the imported ones (election, re-apply, open).

**After the restore** (`tests/m7/wp7/check.mjs`, 10:43:51 to 10:44:23):

| Check | Result |
| --- | --- |
| `m7ra` keep PAT, `GET /user` | 200, `m7ra`, 7310001 |
| `m7rb` keep PAT, `GET /user` | 200, `m7rb`, 7310002 |
| `m7ra` late PAT, revoked after the cutoff | **401** (re-applied `Revoke` on `tokens:405`) |
| `m7rb` late PAT, never revoked | 200 |
| `GET /orgs/m7rorg`; `m7ra`'s membership | 200, 7310010; 200, `admin` |
| `m7ra/own`, `m7rorg/orgrepo` | 200 with their ids; `main` at set A's heads `20f291ee` and `f21d3527`, not `b1`'s `6eeacf17` |
| `m7ra/after`, created after the cutoff | 404 |
| Clone `m7ra/own` over HTTPS | `fsck --strict` clean; files `README.md`, `a1.txt`, `a2.txt` (no `b1.txt`) |
| Push to `m7ra/own` after the restore | Acknowledged and served back: `main` `b7ed0939` |
| `m7ra`'s SSH keys, `GET /user/keys` | **Lists both** `keep` and `late` (finding 3) |

**SSH** (the lead's ruling; F309). The SSH clone line was not run (deviation 3). Over HTTPS on the destination:

- The signed manifest's re-apply list names `late`'s `RemoveSshKey` on its `Tokens` shard (`tokens:1669`). The edge
  committed it after the shard's restored rows (index 5 on that chain).
- `late`'s `Tokens` row reads `{"sshKey": null, "sshRemoved": true}` on the destination, and `keep`'s reads
  `{"account": 7310001}` (`/_bed/identity` read). That row is what the SSH front's key lookup and a push's leader read
  (`workers/edge/src/ssh.rs`, `key_owner`), so `late` authenticates nothing over SSH.
- `GET /user/keys` lists `keep` and also `late`. That fails the check as the lead wrote it ("lists keep and not late").

**Finding 3: a removed SSH key stays listed after a restore.** `DELETE /user/keys/{id}` commits two things:
`RemoveSshKey` on the key's `Tokens` shard, then `RemoveCredential` on the owner's `Identity` chain, which is the
listing `GET /user/keys` reads. Step 4 re-applies the first: `reapply` maps `Tokens` and `Authz` events only. An
`Identity` chain's `Removed` past the cutoff is not re-applied, so the listing comes back. The key authenticates
nothing, because its `Tokens` row is gone, but GHES's list shows it. The fix is a third mapping in `reapply`:
`Identity`'s `CredentialEvent::Removed` for an SSH key becomes `IdentityOp::RemoveCredential`, whose `decide` allows it
once the `Tokens` row is gone, plus a restorebed case. It is not made on this branch: the lead decides whether it
lands here or on its own branch.

**Fixed at $0 on branch `f-restore-identity`** (2026-12-04, the lead's call; `decisions/DECISIONS.md`,
"`restore-reapply-identity`"). `reapply` maps a restored `Identity` chain's `CredentialEvent::Removed` to
`RemoveCredential`, `McpGrant { revoked: true }` to `RevokeMcpGrant`, and `SessionEvent::Ended` to `SignOut`, and
`Identity` chains restore in the last class, after every `Tokens` chain, since `RemoveCredential` is refused while the
`Tokens` row is live. A GPG key's, address's or second factor's removal and an SSO unlink take no operator command and
stay unmapped. `tests/restorebed` now carries one account with a PAT and two SSH keys, the `late` key removed after
the cutoff; on the destination `GET /user/keys` under the PAT lists `keep` alone. Not rerun hosted.

## Spend

`tests/fanout/acctcost.py` from 08:26:18Z, the prefix `graft-m7r` on the install account; the vault account whole.

| Read | `graft-m7r` | Vault account |
| --- | --- | --- |
| 08:35, builds and source sites | $0 | $0 |
| 09:02, the 15-minute gate | $1.32 | $0.00 |
| 09:05 | $1.49 | |
| 09:20 | $1.65 | |
| 09:38 | $0.78 (the source's scripts deleted at 09:34, so their spend leaves the prefix sum) | |
| 10:03 | $1.50 | |
| 10:25 | $2.01 | |
| 10:41 | $2.43 | |
| 11:01 | $2.55 | $0.02 |

**The precreate: $1.48 in 16 minutes** (08:47 to 09:03, by window: $0.00 before, $1.48 in it, $0.01 in the three
minutes after), almost all Durable Object rows written (site b $0.66, site a $0.45, the rest on site c). Filed as
OPEN-QUESTIONS F306.

**The reads undercount once a script is deleted.** The prefix sum attributes cost by script and container application
name, and a deleted one drops out: after the source's teardown at 09:34 the prefix read only the destination ($0.78 at
09:38, against $1.65 for both at 09:20). The whole install account, other threads' installs included, read $5.17 from
08:26 at 09:38 and $4.34 over the longer window at 11:14, so it drops deleted resources too. The source's last full
read is $1.65 at 09:20, with the destination's first minutes in it; the destination's is $2.55 at 11:01, 12 minutes
before its teardown.

## Teardown

`tests/m7/wp7/teardown.sh`: shard sweep through the test edge (`tests/fanout/teardown.py --sweep`), queue consumers,
scripts (`?force=true`), container applications, buckets emptied and deleted, queues, then a read-back by prefix.

- **Source, 09:33 to 09:34.** 9 shard containers torn down, then 3 consumers, 4 scripts, 6 container applications, 4
  buckets (23, 33, 22 and 26 objects) and 3 queues deleted. Read-back: `scripts [] containers [] buckets [] queues []`.
- **Destination, 11:11 to 11:13.** 2 shard containers, 3 consumers, 4 scripts, 6 container applications, 3 buckets
  (13, 7 and 9 objects) and 3 queues. Read-back: `scripts [] containers [] buckets [] queues []`.
- **Vault account, 11:13.** Lock rules cleared, 32 objects emptied, the bucket and the `graft-m7r-vault` script
  deleted; read-back: no bucket, no script.
- **Tokens and images.** Both R2 tokens deleted; neither account lists a `graft-m7r` token. Both images
  (`graft-m7r-gitshard:a9c0e25b`, `graft-m7r-sshfront:a9c0e25b`) deleted. The registry still lists
  `graft-m7r-gitshard:4df767fd`, BF-83's image from 2026-12-03 (`m7-wp11-bf83.md`), not this row's.
- **Read-back, 11:14.** No `graft-m7r` script, bucket, queue, container application, Secrets Store secret or token on
  the install account. The zone's one Spectrum app is still `ssh.graftyard.dev`, untouched. `graft-m7r` spend from
  11:13 reads $0.

**Total: about $4.2 to $4.4 for the pair**, against the $6 stop: the source about $1.6 to $1.7 (the precreate $1.48,
then idle containers until 09:34), the destination about $2.6 to $2.7 (its restore, about 2 h 47 min with the serial
pass and the reruns, and idle containers), and the vault account $0.02. The lead's estimate after the gate was $2.5 to
$3; the restore's length is the difference. No read came within $1 of the stop: the highest whole-account read,
other threads included, was $5.17.

## What is left

- **Finding 3** (`GET /user/keys` lists a key removed after the cutoff): fixed at $0 on `f-restore-identity`; the
  hosted check rides the next restore pair.
- **F306**: the precreate's cost, measured whole.
- **F309**: a hosted SSH restore check, on a second Pro zone or in a planned graft-m3f SSH window.
- **BM-7's restore time** from a pair with every shard precreated; this row's does not count.
- The lifeboat-export restore, BM-7's second restore.
