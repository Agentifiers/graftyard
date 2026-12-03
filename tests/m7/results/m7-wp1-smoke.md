# M7-WP1 self-hosted smoke on graft-m7 (2026-12-03)

This row installed M7-WP1 end to end on the test account, with the lead's GO (T-01a17bda). It was a self-hosted
install, on main `d481efc9`, in a new host (`git-m7.graftyard.dev`) of the existing Pro zone. Terraform imported the
zone by its id. The sites were `graft-m7-site-{a,b,c}`, and spend stopped at $10 on the `graft-m7` prefix. The gate
was that `terraform apply`, `init` and `sites add` finding the buckets pass within 15 minutes and under $1.

**Result: passed.** Every step ran. After `graftyard seal`, all five Wrangler deploy tools and `sites add` refused the
install, and no script got a new version. Teardown left the zone with no `http_ratelimit` entrypoint and nothing
named `graft-m7`. Spend for the `graft-m7` prefix, read with `tests/fanout/acctcost.py` from 09:35:11Z, peaked at
$1.21 at 10:37Z. It read $0 at 10:40Z, after teardown, because the meter prices only applications that still exist
[measured]. The whole account read $2.62 for the window, including other installs.

## Steps

All times are UTC.

| Step | Time | Result |
| --- | --- | --- |
| `terraform plan` / `apply` | 09:35:11 to 09:35:14 | 1 imported (the zone, no change), 13 added: three site buckets in ENAM, WEUR and APAC, each with the multipart abort rule and `graftyard-actions-artifacts-90d`; `graft-m7-export` with `expire7`; `graft-m7-releases`; three `PrSync` queues; and the `http_ratelimit` entrypoint with two rules on `git-m7` only. A re-plan showed no resource drift, only the `buckets` output's location case (R2 reads `ENAM` for `enam`), which is fixed |
| `init --mode self-hosted` | 09:4x | `--vault-account` set to the install account was refused ("the vault account must be its own account, not the install's"). With the runner account as the vault account (FRAME, 2026-11-23) it wrote `[mode]` with no runner account |
| `sites add` x3 | 09:48:53 to 09:49:55 | Each found its Terraform bucket ("location ENAM (Terraform's)") and created none. Container applications and phase 1 and 2 deploys as before. RTT: a to b 124 ms, a to c 207 ms, c to a 223 ms, c to b 200 ms |
| 15-minute gate | 09:50:16 | **Passed**: all of the above within 15 min of the start, `graft-m7` spend $0 |
| Site deploy, `--export-bucket` | 09:50 | All three sites deployed with `EXPORT` and `PRSYNC` bound. The tool created no bucket, queue or lifecycle rule: it found Terraform's |
| `genesis` | 09:51 | `--vendor-key` was refused ("a self-hosted install names no vendor key (Keys { vendor: None })"). Without it, the drain and executor key write failed with `1003 maximum_stores_exceeded`, because the account already has its one Secrets Store, so the genesis used `--offline-keys` (as graft-m4a's did). `sign` printed "vendor key none (self-hosted)" |
| Edge, then `install --genesis` | 09:52 to 10:35:08 | The genesis was committed at `Release` index 3. All 3,072 `Tokens` shard groups were created, which took 42 min |
| Workflows, graft-ops (`--executor`), graft-front | 10:00 | Deployed. graft-ops' deploy, executor and drain secrets were random placeholders, and `gate` was `pending`, so its cron could move nothing |
| `terraform apply` with `front_script` | 10:01 | The custom domain `git-m7.graftyard.dev` was created on graft-front. `GET /nobody/x.git/info/refs` answered 404 "Repository not found." through it |
| `vault init` (runner account as vault, `CLOUDFLARE_RUNNER_API_TOKEN`) | 10:02 | Run with the install account, it was refused: "--account is not the vault account install.toml records". With the runner account it created the bucket in ENAM with 4 lock rules, and deployed the signed vault release `4814e312…` with its pull cron and a 1-day install export token. The runner token had the rights it needed. By teardown the vault held 172 objects, copied from the feed |
| Edge with `--genesis-signed` | 10:35 | Deployed |
| `seal` | 10:35 | With an executor file missing `workflows` it was refused ("names no workflows script"). With every script it set `[mode] sealed = true` |
| After the seal | 10:36 | `workers/site/deploy.mjs`, `deploy-edge.mjs`, and `workers/{front,ops,workflows}/deploy.mjs` each exited 1 with "this install is sealed … only graft-ops creates versions now", and `sites add` with "this install is sealed". The seven scripts' deployed versions were the same before and after |

## Teardown

1. `terraform state rm cloudflare_zone.install`.
2. The first `terraform destroy` removed the lifecycle rules, the custom domain, the ruleset and four buckets. It got
   409 on the export bucket (not empty) and on the queues (they had consumers).
3. Each queue's consumer was deleted. Deleting a site script before that answered 10064 ("a consumer for a Queue").
   Then the seven scripts and the three container applications were deleted.
4. The export bucket was emptied (172 objects). The second `destroy` removed 4 resources, and the state is empty.
5. In the vault account: lock rules cleared, bucket emptied (172) and deleted, then the vault script deleted.
6. The four `graft-m7-*` Secrets Store secrets were deleted.

The read-back afterwards found no `http_ratelimit` entrypoint on the zone ("could not find entrypoint ruleset"). The
zone was still active on Pro. Nothing named `graft-m7` was left: no scripts, buckets, queues, container
applications, secrets, custom domains or DNS records in the install account, and no scripts or buckets in the runner
account.

## Findings

- **`genesis` on an account that already has a Secrets Store.** Cloudflare's beta allows one store per account, so
  `genesis` cannot create `graft-ops-<install>` there. A customer account has no store yet, so the product path is
  unaffected. On test accounts the genesis keys stay offline, as on graft-m4a (OPEN-QUESTIONS C25).
- **Teardown order.** `terraform destroy` cannot remove a queue that still has a consumer, or a bucket the feed has
  written to. Scripts, consumers and objects are not Terraform's, so the runbook now lists the order
  (`deploy/install/README.md`, Teardown).
- **Tokens precreation took 42 min**, the longest step. It ran through the edge's `workers.dev` route, unchanged by
  M7-WP1.
