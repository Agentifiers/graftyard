# Installing Graftyard: BYOC and self-hosted

This is the runbook for a customer install (M7-WP1; `design/DESIGN.md`, "Install operations" and "Deployment modes",
"What each mode requires of the customer"). It uses the same tools as the test installs. Terraform creates the zone,
DNS, buckets, queues and WAF. The operator CLI creates the Spectrum app and the Actions OIDC rule. Wrangler creates
each script once, and from `graftyard seal` on only `graft-ops` creates versions.

## Before you start

- An install account with Workers Paid, Containers and R2 on, and the container vCPU quota request filed. Also a
  vault account, and a runner account if the install uses hosted runners. All three are separate accounts.
- A zone for the install's host. The rate rules need Pro or higher, and pushes over 200 MB need Enterprise.
- Tokens, each set only for its own steps:
  - `CLOUDFLARE_API_TOKEN`, the deploy token. It has Workers Scripts Edit, Containers Edit and Secrets Store Edit on
    the install account. For Terraform and the CLI's zone steps it also needs Zone Edit, DNS Edit, Workers R2
    Storage Edit, Queues Edit, Zone WAF Edit and Workers Routes Edit. `graft-ops` later stores a token with only the
    first three.
  - `CLOUDFLARE_VAULT_API_TOKEN` on the vault account, and `CLOUDFLARE_RUNNER_API_TOKEN` on the runner account.
- The customer key pair (`openssl genpkey -algorithm ed25519`), kept offline. Self-hosted also signs releases, so it
  holds the release key too. BYOC gets the vendor's release and intent public keys.
- Terraform 1.7 or later, Node with Wrangler (`npx --prefix tests/m0 wrangler`), and `cargo build --release -p
  graftyard`.

## Steps

1. **Terraform: zone, buckets, queues, WAF.** Copy `example.tfvars`, set `account_id`, `zone`, `host`, the bucket
   names and one `sites` entry per site and spare (each script's region, and its jurisdiction if it has one). Pass
   `zone_id` to import a zone that already exists.

   ```
   terraform init
   terraform apply -var-file=install.tfvars
   ```

   A new zone starts on Free, so the rate rules refuse the first apply until the plan changes. Point the registrar at
   the `name_servers` output, buy Pro in the dashboard, and apply again.
2. **`graftyard init`.** It mints the install id and records the mode and the side accounts. It creates nothing.

   ```
   graftyard init --account <install account> --zone <host> --customer-key customer.pub \
     --mode self-hosted --vault-account <vault account> [--runner-account <runner account>]
   ```

   The vault and runner accounts must differ from the install account and from each other. From now on, `vault` and
   `runners` commands refuse any `--account` other than the one recorded here.
3. **Sites.** Run `graftyard sites add --script <name> --region <region> --image <git shard image>` for each of the
   three sites, then `sites add-spare --regions ...`. Use the script names from the tfvars. On a mode install,
   `sites add` creates no bucket. It finds the Terraform bucket and checks its location, and it refuses a missing or
   misplaced bucket. To fix one, change the site's entry in Terraform. Write `sites.json` from a site's
   `GRAFTYARD_SITES` variable, as `tests/m1/integ/throwaway.sh` does.
4. **Site scripts with the feed.** Run `node workers/site/deploy.mjs sites.json --anchor install.toml --image <image>
   --export-bucket <export bucket> --ops <graft-ops>`, adding `--ssh`, `--oidc` and `--run-key` as the install
   uses them. Terraform already created the buckets, queues and the `expire7` rule, so the deploy tool finds them.
5. **Genesis.**

   ```
   graftyard genesis --out genesis.unsigned --release-key release.pub     # BYOC adds --vendor-key vendor.pub
   graftyard sign genesis.unsigned --out genesis.signed --key customer.key
   node tests/m1/integ/deploy-edge.mjs sites.json <edge> --anchor install.toml
   graftyard install --genesis genesis.signed --edge https://<host>
   node tests/m1/integ/deploy-edge.mjs sites.json <edge> --anchor install.toml --genesis-signed genesis.signed
   ```

   A self-hosted genesis names no vendor key (`Keys { vendor: None }`), and `genesis` refuses `--vendor-key`. A
   BYOC genesis needs `--vendor-key`. The drain and executor keys go into `graft-ops`'s Secrets Store, and no copy is
   kept.
6. **`graft-front`, `graft-ops` and Workflows.**
   - `node workers/workflows/deploy.mjs <workflows> sites.json --anchor install.toml`.
   - `node workers/ops/deploy.mjs <graft-ops> <store id> MintWrapKey ... --executor executor.json`. Write the deploy
     and read tokens into the store first, with Wrangler, value on stdin. The executor file's `scripts` names every
     site as `site/<id>`, plus `edge`, `front`, `ops` and `workflows`. `releases` is the Terraform release bucket.
   - `node workers/front/deploy.mjs sites.json <graft-front> --edge <edge> --anchor install.toml [--mcp <graft-mcp>
     --mcp-host mcp.<host>]`, with no `--domain`.
   - Set `front_script` (and `mcp_script`) in the tfvars and apply again. Terraform then creates the host's and
     `mcp.<host>`'s Workers Custom Domains.
7. **Operator-CLI resources.**
   - `graftyard oidc bic-rule --zone <zone id> --host <host>`, then `graftyard oidc check --edge https://<host>`.
   - For SSH, `graftyard ssh spectrum --account <install account> --zone <zone id> --hostname ssh.<host> --edge
     <edge>` (optional; Enterprise or the Spectrum add-on).
   - `graftyard vault init --account <vault account> ...` with `CLOUDFLARE_VAULT_API_TOKEN`.
   - `graftyard runners init --account <runner account> ...` with `CLOUDFLARE_RUNNER_API_TOKEN`.
   - `graftyard admin bootstrap` for the first site admin.
8. **`graftyard seal --executor executor.json`.** It refuses before the genesis commits. It also refuses unless the
   executor file names every site's script, as install.toml records them, plus the edge, front, ops and workflows
   scripts. After sealing, `workers/*/deploy.mjs` and `deploy-edge.mjs` refuse this install's `--anchor`, and so
   does `sites add`.

## Importing from GHES

`graftyard import ghes <archive>` writes the import's request files stage by stage (`cli/src/import.rs`;
`design/SHARED.md`, `rest:migrations`). Send each with `graftyard import send <file> --key <customer key>`, which
signs it on your machine and commits it through the edge's import route, the files its steps name first
(`decisions/DECISIONS.md`, "`import-route`"). Sign and send each file within 24 hours; a rerun after a failure joins
the requests already committed. Record the claims' answers from `claims.json.sent.json` as the `--claimed` file, and
the repository's id from the accounts stage's create as `--repo`. An attachment whose file the archive lacks is
left out and listed with the record that named it; pass `--strict` to refuse the import instead. Its third stage also writes `reissue.json`: each imported user's login, account id, whether the import created the
account, and the emails the archive holds. The archive carries no working secret, so after the import, send every
user in that file the re-issue notice. Tell them that PATs, OAuth grants, webhook and Actions secrets and runner
registrations did not come over, and that they sign in with the same login. Send it from your own mail; the
install sends no notice itself.

## Teardown

A test install is removed in this order, and the zone stays:

1. `terraform state rm cloudflare_zone.install`, so `destroy` leaves the zone.
2. Remove each `PrSync` queue's consumer, then delete the scripts and the `GitShard` container applications. A
   queue that still has a consumer refuses its delete, and a script that consumes a queue refuses its own (10064).
3. Empty the export bucket, which the feed has written to, and then run `terraform destroy`.
4. In the vault account: clear the lock rules, empty the bucket, and delete the bucket, then the vault script.
5. On a zone where Email Routing or Email Sending was set up (M7-WP9), remove their locked MX, DKIM and SPF records,
   which the DNS API will not delete: one `DELETE zones/<zone>/email/routing/dns` per subdomain they were added for,
   each with body `{"name": "<subdomain>"}`, then one with no body for the apex records Routing adds by itself (its
   MX, DKIM and SPF on the zone name, which a body naming the zone refuses as "Subdomain not found"). The bare
   `DELETE` alone disables Routing but leaves the subdomains' records; the per-subdomain ones alone leave the apex's
   and Routing enabled (`tests/m7/results/m7-wp9-bf81.md`, `tests/m7/results/m7-wp9-f215.md`).

## After the seal

Every new version, including a secret, variable, binding or container change, ships through a signed intent:
`graftyard release roll`, which `graft-ops` executes as site days (`design/DESIGN.md`, "Install operations", Tools
and Site day). A new site needs an intent too, not `sites add`. Terraform stays the owner of what it created: apply
it again to change a bucket, queue, custom domain or rate rule.

Not in this module:

- The `PAGE` alert on Workers Logs. The provider has no resource for it, and `graftyard alerts init` (M7-WP12) will
  create it.
- The vault account's bucket, which `graftyard vault init` creates.
- Containers and scripts. No Terraform resource covers them.
- The Actions OIDC rule, which `oidc bic-rule` owns. It sits in `http_config_settings`, a phase this module leaves
  alone.

The two default rate rules, `/api/graftyard/v1/release/` and `/login/`, are guesses
(`decisions/OPEN-QUESTIONS.md`, F238). A Pro zone allows two rules, each counted by IP per data center over at most
60 s.
