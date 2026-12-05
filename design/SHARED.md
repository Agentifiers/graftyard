# Graftyard shared specification

This document is the platform-independent part of Graftyard: what unmodified GitHub clients see, the chain event and command types, tokens, the issue and pull request model, folds, Actions, event delivery, the two-release format rule, repository repair and retention, release signing, public service rules, and the web app. It holds no storage or fleet mechanics. `design/DESIGN.md` maps every mechanism here onto Raft groups of Durable Objects on three sites. Where the two disagree, `design/DESIGN.md` wins.

## Read this first

- Evidence tags carry over from the source: [measured], [doc], [inference], [guess], [unverified]. A claim with no tag and no citation is a design decision.
- A chain is one gap-free log of entries: a repository, a fork network, an owner's `Authz` or `Identity` chain, and the other chains that `design/DESIGN.md` lists in `ChainId`. Each chain is one group there, and a chain position is an `Index`.
- `commit`, `Command`, `decide`, `Acked`, `fresh`, `Fresh`, `Stale`, `ReadView`, `PackRef`, `DurablePack`, and `PackStore` are defined in `design/DESIGN.md`, "Shape". This document uses them and does not redefine them.
- `ObjectId` here and `Oid` in `design/DESIGN.md` name the same git object id [inference].
- "The blob store" means the pack buckets and the Actions blob bucket that `design/DESIGN.md` defines in "Shape" and "Stack".
- "The git cache" means the git cache shards of `design/DESIGN.md`, "Shape", which run upstream git.
- `design/DESIGN.md` changes some reused parts. It adds `provenance`, `protected`, and `changed` to `Push`, the `parent_tip` rule to the merge queue, lazy test merges, agent admission, and agent refusals in `decide`. It also defines `Names`, `Tokens`, `Actions`, and `Ids` entries, `IdentityEvent::Record`, the recorded stall `ExtendLeases`, the `DbId` layout, and the `Release` group's rollback barrier. Each section below points to those changes where they apply.

## Wire compatibility

Graftyard targets GitHub Enterprise Server (GHES) 3.22. gh classifies a host as GHES because it is not `github.com`, `*.ghe.com`, or `github.localhost` (`research/clients.md#1`). It derives `/api/v3/` and `/api/graphql` (`#3`) and reads `installed_version` from `/api/v3/meta` (`#9`). Nothing else is configured.

An "Octokit contract run" means Schemathesis cases generated from the pinned `ghes-3.22` OpenAPI file for that category, executed through unmodified `@octokit/rest` with `octokit.paginate`, under both API versions `2022-11-28` and `2026-03-10`, with responses validated against the schema (`research/clients.md` conformance table, octokit row). It is always paired with a named client run where one exists.

### Surfaces, tiers, and oracles

In the Approach column, a "row" is a row in a SQLite fold table, derived from chain entries. Tiers are T0 (launch) to T3, and Out means not served.

| Surface | Tier | Oracle | Approach |
| --- | --- | --- | --- |
| `git-http` | T0 | `git clone`, `git push --atomic`, `git fetch --filter=blob:none` with git 2.39 and 2.51, plus `GCM_TRACE=1 git clone` with no provider override. M1-WP6 ran every row but the GCM one on 2.39.5, 2.51.0, and 2.56.0 (29 of 29 each); `GCM_TRACE` is not yet run, because Git Credential Manager was not installed (`tests/m1/results/m1-wp6.md`) | Smart HTTP only, dumb HTTP refused. Graftyard's own receive-pack, upstream upload-pack on the git cache, refs from the fresh core tier. |
| `git-ssh` | T0 | `ssh -T git@HOST` prints the GitHub-style greeting and exits 1, then `git clone git@HOST:o/r.git` and push; registering a public key that another account already holds returns 422 | One service host key set. The client key's service-wide unique fingerprint resolves to its account, the repository path comes from the exec command, and the request is authorized and committed as HTTPS is (`design/DESIGN.md`, journey 4, supplies the SSH path). |
| `git-protocol-v2` | T0 | `GIT_TRACE_PACKET=1 git ls-remote https://HOST/o/r` shows `ls-refs=unborn` and `fetch=shallow wait-for-done filter` | Advertise exactly github.com's capability set (`research/wire-census.md#41`). `bundle-uri` and `packfile-uris` stay off until T2. |
| `lfs` | T0 | `git lfs track '*.bin' && git push && git lfs fetch --all && git lfs locks` over HTTPS and SSH | Batch API whose `basic` transfer hrefs point at the edge, which serves the upload and download itself from `R2Key::Blob` objects, because a presigned URL needs an R2 S3 credential on the request path and names only one bucket (M2-WP4), `verify` action required, `LfsObject` entries for verified objects, and locks as `LfsLock` entries on the repository chain. Objects over `BLOB_MAX` (100 MiB [guess]) get a per-object 422 in the batch; multipart uploads are not built. `verify` returns only after the object is a `DurableBlob`, as durable as a stored pack [inference: the source's rule was a second-Region copy before `verify`]. |
| `rest:actions` | T0 | `gh run list`, `gh run view --log`, `gh workflow run`, `gh secret set`, plus Octokit contract run | Registration, runners, runs, jobs, secrets (sealed box), variables at T0. Remaining operations T1. |
| `rest:activity` | T1 | `gh status`, `gh api notifications`, `gh api user/starred`, Octokit contract run | Stars, watches, subscriptions, follows, and notification thread state are `IdentityEvent::Record` entries on the actor's `Identity` chain, off the repository chain. The `Counts` consumer writes coalesced star and watcher counts, and a derived watcher index of stars, watches, and thread subscriptions, to each repository's metadata tier. `/stargazers`, `/subscribers`, and `Notify` read that index. Notifications, feeds, `/issues`, and `/user/repos` come from a derived per-account `Inbox` that the `Notify` consumer fills from chain cursors (`design/DESIGN.md`, "Shape", Identity), and they lag ("Known deviations from GitHub"). |
| `rest:agent-automations` | Out | none | dotcom-only Copilot agent surface, absent from GHES 3.22. |
| `rest:agent-tasks` | Out | none | dotcom-only, absent from GHES 3.22. |
| `rest:agents` | Out | none | dotcom-only, absent from GHES 3.22. |
| `rest:announcement-banners` | T2 | Octokit contract run | Rows per enterprise and org. |
| `rest:apps` | T0 | Renovate in GitHub App mode, ARC with app credentials, `@octokit/app` installation token flow | App JWT auth, installations, stateless `ghs_` tokens. |
| `rest:billing` | T2 | Octokit contract run | Metering rows. |
| `rest:branches` | T0 | `TF_ACC=1 go test ./github -run TestAccGithubBranchProtectionV3`, Octokit contract run | `Rule` entries on the repository chain, enforced in `Push::decide` and `Merge::decide`. |
| `rest:campaigns` | Out | none | dotcom-only. |
| `rest:checks` | T0 | `gh pr checks`, Jenkins GitHub Branch Source posting checks | `CheckRun` and `CheckSuite` entries in the metadata tier, kept `check_retention_days`; required conclusions for open pull request heads, queue refs, and protected tips also as `RequiredCheck` entries in the core tier. |
| `rest:classroom` | Out | none | dotcom-only. |
| `rest:code-quality` | Out | none | dotcom-only. |
| `rest:code-scanning` | T2 | `github/codeql-action/upload-sarif` on a pinned runner | SARIF in the blob store, alerts as rows. |
| `rest:code-security` | T2 | Octokit contract run | Configuration rows. |
| `rest:codes-of-conduct` | T3 | Octokit contract run | Static data. |
| `rest:codespaces` | Out | none | dotcom-only, and Codespaces is a separate product. |
| `rest:collaborators` | T0 | `go test ./github -run TestAccGithubRepositoryCollaborator`, Octokit contract run | Outside collaborators as `Collaborator` entries on the repository chain, org members and teams as `Grant` entries on the owner's `Authz` chain, never both ("Who owns which fact"), and repository `Invitation` entries with accept and decline. |
| `rest:commits` | T0 | Jenkins multibranch commit status, `gh api repos/o/r/commits`, Octokit contract run | Commit data from the git cache, statuses as metadata-tier `Status` entries, and statuses a rule requires also as `RequiredCheck` entries. |
| `rest:copilot` | Out | none | dotcom-only. |
| `rest:copilot-spaces` | Out | none | dotcom-only. |
| `rest:credentials` | Out | none | dotcom-only. |
| `rest:dependabot` | T2 | `dependabot update -f job.yml` with `source.hostname=HOST` | Dependabot runs as Actions jobs on labelled runners (`research/clients.md#41`). |
| `rest:dependency-graph` | T2 | `actions/dependency-review-action` on a pinned runner | Manifests parsed by a chain consumer. |
| `rest:deploy-keys` | T0 | `gh repo deploy-key add`, then `git clone` with that key | `ssh_key` rows scoped to one repository. |
| `rest:deployments` | T1 | A workflow with `environment:` protection and `gh api` deployment listing | Environments and deployments rows, approvals gate job queueing. |
| `rest:emojis` | T3 | Octokit contract run | Static data. |
| `rest:enterprise-admin` | T1 | Octokit contract run over the GHES-only operations, `gh api` admin scripts | User and org administration first. Appliance console operations map to the install's own admin API, and in managed mode to vendor staff tooling. |
| `rest:enterprise-teams` | T2 | Octokit contract run | Team rows at enterprise scope. |
| `rest:gists` | T2 | `gh gist create`, `gh gist view` | Gists are repositories in the same storage. |
| `rest:git` | T0 | Renovate with `platformCommit=enabled`, Octokit contract run | Objects written by the git cache as a small pack, refs through `commit`. |
| `rest:gitignore` | T3 | Octokit contract run | Static templates. |
| `rest:interactions` | Out | none | dotcom-only. |
| `rest:issues` | T0 | `gh issue create/list/view/comment/close` in cli/cli acceptance tests | `IssueOpened` and related entries, numbers from the fold at decide, lists from the metadata tier. |
| `rest:licenses` | T2 | Octokit contract run | License detection by a chain consumer. |
| `rest:markdown` | T1 | `gh api markdown -f text=...`, VS Code Pull Requests preview | Rust renderer matched against GitHub's output corpus. |
| `rest:meta` | T0 | GCM provider probe, `gh auth status`, Desktop sign-in | `installed_version: "3.22.0"`, `verifiable_password_authentication: false`. |
| `rest:metrics` | T2 | Octokit contract run | Derived from consumer counters. |
| `rest:migrations` | T1 | Octokit contract run with an export and import round trip; for `import ghes`, a synthetic `ghe-migrator` archive built from GitHub's documented format, untested against a real GHES export [inference] (`decisions/DECISIONS.md`, "Decisions for a Pro-only build with no GHES, 2026-10-31") | Archives in the blob store, imports as chunked entries. `graftyard import ghes <archive>` maps a `ghe-migrator` archive: users, orgs, teams, and memberships into name claims and `Authz` and `Identity` chains, repositories as git bundles with LFS objects (Graftyard's extension: `ghe-migrator` does not migrate LFS objects [doc: GitHub, "About ghe-migrator"], so an archive holds them where `git lfs fetch --all` puts them in a bare repository, `repositories/<owner>/<repo>.git/lfs/objects/aa/bb/<oid>`, and the export writes them there), then issues, pull requests, reviews, comments, labels, milestones, releases with assets, issue and comment attachments (each served at `/<owner>/<repo>/files/<sha256>/<name>`, which an imported body's link to it is rewritten to), branch protections, and webhooks. Every entry an import writes is an `Imported(ImportBatch)`, a repository event as `Split` is (`design/DESIGN.md`, Shape, "Chains"; `decisions/DECISIONS.md`, "`import`"). `Webhooks`, `ActionsTrigger`, `Notify`, `RunOwner`, `PrSync`, `MergeQueue`, and `Insights` skip it, and only `Search`, `Counts`, and `Audit` may read it, so an import fires no hook, run, or notification. The import writes it through one import-only command, `Import`, whose steps are `Begin`, `Items` (issues, pull requests, comments, reviews, labels, milestones, releases, branch protections, webhooks, and the bundle's refs), and `Finish`. `Begin` sets the repository's `importing` row and `Finish` clears it, and `decide` takes `Items` only while that import is `importing`. Each item keeps the archive's issue number, `created_at`, and author, mapped to the imported login or to `ghost` when none was imported. `decide` refuses a number already used and moves the number counter past the largest, so `#N` links in imported bodies still resolve. A merged pull request is an imported pull request with `merged: (merge commit, time, actor)`. `apply` records the merged state and commit with no `Merged` event, because the imported refs already hold the merge commit, so no tree-diff check or merge engine is recorded. The `Finish` step clears `importing`. Every mode assigns new ids. A `legacy_id(kind, legacy, id)` table maps archive ids to new ones: issue, comment, review, and release ids in that repository's metadata tier, and account, team, and repository ids in the importing owner's `Authz` core tier. SSH and GPG public keys carry over. PATs, OAuth tokens, webhook secrets, Actions secrets, and runner registrations do not, so users re-issue tokens, owners re-enter secrets, and runners register again [inference: the archive carries no usable secrets]. The notice is the operator's step, not a product email: `graftyard import ghes` writes `reissue.json`, each imported user's login, account, and archive emails, and the install runbook has the operator send it (`deploy/install/README.md`, "Importing from GHES"). Instance OIDC (`preferred_username`) and instance SAML (GHES's order of assertion fields, "Instance SAML" below) sign in the account whose login GHES's username normalization makes from the IdP's identifier, the rule that made the archive's logins (`Login::from_idp`) [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-iam/iam-configuration-reference/username-considerations-for-external-authentication], so each identity maps to its imported login. The export routes keep each export as one status object and its `ghe-migrator` archive in the owner's home bucket, run after the start's reply, and refuse `lock_repositories: true` with 422 (`decisions/DECISIONS.md`, "`rest-migrations`"; F283). |
| `rest:oauth-authorizations` | T3 | Octokit contract run | Deprecated GHES-only API, read paths only. |
| `rest:orgs` | T0 | `go test ./github -run TestAccGithubOrganization`, `gh org list`, Octokit contract run | `Authz` and `Identity` entries, org `Invitation` entries on the `Authz` chain, the login claim in the `Names` groups, deletes as `Deleted` tombstones kept 90 days. |
| `rest:packages` | T2 | `gh api` package listing after a container push | Metadata over the package tag records. |
| `rest:pages` | T2 | `gh api repos/o/r/pages` after a Pages deploy | Site metadata rows. |
| `rest:private-registries` | T2 | Octokit contract run | Sealed-box secrets as rows. |
| `rest:projects` | T2 | `gh project list`, Octokit contract run | Project rows. |
| `rest:pulls` | T0 | cli/cli acceptance `pr` tests, Renovate onboarding and update PRs | `PrOpened` and related entries on the base chain, merge as one `Merged` entry. |
| `rest:rate-limit` | T0 | VS Code Pull Requests `HEAD /api/v3/rate_limit`, Jenkins hub4j endpoint check | One `RateCounter` object per key (user, installation, `GITHUB_TOKEN` repository, minted agent token, or IP) holds each window's total, `search` among them, because the pinned GHES 3.22 rate-limit overview requires `core` and `search` (M2-WP4) (`design/DESIGN.md`, Shape, Identity), with GitHub's documented numbers in managed mode and the error bound in "Public service concerns". `/rate_limit` reads the same objects and does not count against them. |
| `rest:reactions` | T1 | Octokit contract run | Reaction rows. |
| `rest:releases` | T0 | `gh release create --generate-notes`, `gh release upload`, `gh release download` | `Release` and `ReleaseAsset` entries in the metadata tier, asset bytes as `R2Key::Blob` objects in two buckets. `generate_release_notes` writes the tag as the name with an empty body [guess], because GitHub's notes need the git cache's commit walk. |
| `rest:repos` | T0 | `go test ./github -run TestAccGithubRepository`, `gh repo create/view/clone`, `gh repo fork`, `gh repo rename`, Octokit contract run | `RepoName` entries on the owner's `Authz` chain, contents through the git cache, renames as `Alias` entries, deletes as `Deleted` tombstones kept 90 days, forks in their network. |
| `rest:search` | T1 | `gh search issues`, `gh search prs`, `gh search repos` | FTS5 tables in `SearchShard` objects, 16 per residency domain by repository hash [guess] (`design/DESIGN.md`, Shape, Identity), fed by the `Search` consumer. A query fans out to the shards of the `Default` domain and of the viewer's orgs' domains, and filters by public visibility or the viewer's reach from `Authz` folds. A shard that misses a 5 s deadline [guess] is left out and the reply sets `incomplete_results`. Search inside one repository uses that repository's own metadata-tier FTS5 tables ("Folds"). Code search T2. |
| `rest:secret-scanning` | T2 | Octokit contract run with a seeded secret push | Scanner as a push consumer. |
| `rest:security-advisories` | T2 | Octokit contract run | Advisory rows. |
| `rest:teams` | T0 | `go test ./github -run TestAccGithubTeam` | `Team` entries on the org's `Authz` chain, CODEOWNERS uses them. |
| `rest:users` | T0 | `gh api user`, cli/cli acceptance tests | `Identity` entries and SSH and GPG keys. SSH fingerprints are unique across the service. |
| `graphql` | T0 | Static validation of VS Code PR's 4 `.gql` files, JetBrains' 86 `.graphql` files, Renovate's queries, and gh's raw strings against introspection, then the cli/cli acceptance run and a `@vscode/test-electron` list-review-merge run | Schema generated from GHES 3.22 SDL, so `__type` probes match. Resolvers for the harvested operation set at T0, the rest T1. Unimplemented fields return `undefinedField` errors. |
| `webhooks` | T0 | Argo CD refresh on push, Jenkins multibranch discovery, go-playground/webhooks parsing recorded payloads for all 272 event-action pairs | Chain consumer. Core events (push, pull_request, issues, workflow_job, check_run) T0, the rest T1. |
| `oauth-web-flow` | T0 | `gh auth login --web`, GitHub Desktop Playwright sign-in | Authorization code flow with seeded first-party apps. |
| `oauth-device-flow` | T0 | `gh auth login`, VS Code `getSession('github-enterprise', ['repo'])`, `GCM_GITHUB_AUTHMODES=device` | Device flow with `slow_down` and form or JSON responses. |
| `github-apps` | T0 | Renovate app mode, ARC app auth, Argo CD `--github-app-enterprise-base-url` | Manifests, private keys, JWT auth, installation tokens. |
| `tokens` | T0 | Renovate token checks (`ghp_`, `github_pat_`, `ghs_`), gh `X-Oauth-Scopes` handling | GitHub prefixes and CRC32, stateless `ghs_`. |
| `actions-runner-protocol` | T0 | Pinned unmodified `actions/runner` `config.sh` then a job, and ARC `gha-runner-scale-set` scaling from zero (ARC at T1) | `use_v2_flow: true`: broker, run service, launch, results. |
| `actions-workflow-syntax` | T0 | A corpus of public workflows parsed differentially against `@actions/workflow-parser`, then executed by the pinned runner | Rust port of the runner's `WorkflowParser` and `MatrixBuilder`. |
| `actions-cache` | T0 | `actions/cache@v4` and `@v5` save and restore on a GHES-classified host | Cache v1 at T0, twirp v2 with the Azure Blob dialect shim at T1. |
| `actions-artifacts` | T0 | `upload-artifact@v3.2.2` and `download-artifact@v3`, then `upload-artifact@v4` through the pin map (T1) | Legacy pipelines artifacts at T0. Twirp v4 plus block shim at T1, reachable through vendor forks ("Actions"). |
| `actions-oidc` | T0 | `aws-actions/configure-aws-credentials` assuming a role through an IAM OIDC provider | Issuer `https://HOST/_services/token` (managed: `https://graftyard.dev/_services/token`), JWKS with every current and previous signing key epoch, legacy `sub` format. |
| `actions-logs-results` | T0 | `gh run view --log` after a pinned runner job, live log streaming in the web UI | Results twirp, `comp=appendblock` into the blob store. |
| `packages-container` | T1 | `docker login HOST && docker push HOST/o/img:tag && docker pull` | OCI distribution over blob-store blobs, manifests by digest, tags as conditional records added at T1 [inference]. |
| `packages-npm` | T2 | `npm publish --registry https://HOST/_registry/npm/` | Same blob store. |
| `packages-maven` | T2 | `mvn deploy` to the GHES Maven path | Same blob store. |
| `packages-nuget` | T2 | `dotnet nuget push` | Same blob store. |
| `packages-rubygems` | T2 | `gem push --host` | Same blob store. |
| `pages` | T2 | `actions/deploy-pages` through the pin map, then `curl` the site | Static files in the blob store behind the edge. |
| `codeload-archives` | T0 | `gh release download --archive=tar.gz`, runner action tarball download | `git archive` on the git cache. The result is a derived `R2Key::ArchiveCache` object in the warm site's bucket beside the clone cache, named by no entry and rebuilt on a miss. |
| `raw-content` | T0 | `curl -L https://HOST/o/r/raw/main/README.md` | Served from the git cache with a sandbox CSP, `nosniff`, and `text/plain`. |
| `uploads-release-assets` | T0 | `gh release upload v1 ./dist/app.tgz` | `/api/uploads` streams to two buckets as a `DurableBlob`, then commits `ReleaseAsset`. |
| `meta-endpoint` | T0 | GCM HEAD probe for `X-GitHub-Request-Id`, gh feature detection, Desktop header read | GHES `/meta` shape, version from the build. |

### Cross-cutting conventions

These come from `research/wire-census.md` section B. They live in one shared wire layer, so no handler can skip them.

- Every response, git smart HTTP included, carries `X-GitHub-Request-Id` in GitHub's colon-separated hex shape, with the trace id inside it, and `X-GitHub-Enterprise-Version: 3.22.0`.
- REST responses carry `x-github-media-type: github.v3; format=json` and `x-github-api-version-selected`.
- `X-GitHub-Api-Version` selects `2022-11-28` (the default) or `2026-03-10`. An unknown value returns 400. The `2026-03-10` breaking changes (`#13`) are per-version response shapes generated from the two versioned OpenAPI files.
- ETags are weak and derive from the index of the last entry that changed the resource. A `304` costs one fresh read and does not count against the rate limit (`#17`).
- Pagination emits `link` headers with `/repositories/{id}/...` URLs, clamps `per_page` to 100 silently, and uses keyset scans behind `page`, `since`, `before`, and `after`.
- Error bodies use `basic-error` and `validation-error` with a string `status`.
- The 404 rule (`#21`) is the `Decision::Hidden` variant. A handler cannot render 403 for a private resource, because `authorize` never returns `Forbidden` there.
- Requests without `User-Agent` are rejected.
- A renamed repository resolves through its `Alias` entry. The API returns 301 to `/repositories/{id}`, and git is served transparently (`#23`).
- GHES rate limits are off by default (`#19`) in BYOC and self-hosted, and on in managed.

### Hostnames and endpoints

These rules follow `research/clients.md` and `research/actions-protocol.md` section H.

- The install host is validated at install time. No host name label may equal `github.com`, `ghe.com`, or `localhost`, or end in `.github.com`, `.ghe.com`, or `.localhost`, so every client classifies Graftyard as GHES; `notgithub.com` is allowed, since clients classify and normalize only those names and suffixes (`research/clients.md` #1 and #2). Managed is one host, `graftyard.dev`.
- `/api/v3`, `/api/graphql`, `/api/uploads`, `/login/oauth/*`, and `/login/device/code` live on one bare host on port 443, because gh rejects ports and the runner drops them (`research/clients.md#4`, `research/actions-protocol.md#4`).
- `GET /status` returns 200 with `X-GitHub-Request-Id` for Dependabot. `GET /api/v3/status` returns a body that starts `GitHub lives!` for VS Code Pull Requests. `GET /api/v3/` returns the root document with `rate_limit_url` for Jenkins (`research/clients.md` implication 4).
- Self-hosters are told that a `github.` label, for example `github.example.com`, lets GCM and Desktop skip their probe.
- Subdomain isolation (`raw.`, `codeload.`, `uploads.`, `objects.`) is on in managed, where the service certificate covers `graftyard.dev` and `*.graftyard.dev` (`research/wire-census.md#33`). It is optional elsewhere.
- `RESERVED` keeps every first path segment the host serves out of the login namespace ("Names").

### Client ids and object ids

- The five first-party OAuth client ids in `FirstPartyClient` ("Identity and tokens") are seeded once, when the managed service or the install is created, and cannot be deleted.
- Every numeric id is `i64` in storage and JSON, and allocation stops below 2^53. GraphQL exposes `databaseId: Int` only where the value fits, and `fullDatabaseId: BigInt` as a string everywhere (`research/wire-census.md#28`).
- Node ids use GitHub's new MessagePack format, with the repository id first for repository-scoped types. They accept the legacy base64 form as input and honor `X-Github-Next-Global-ID: 1` (`#26`, `#27`). A legacy repository-scoped id carries no repository id, so it resolves only once the request has named the repository, and it cannot route a request by itself (M2-WP4).

### Known deviations from GitHub

These are the places where an unmodified client can observe a difference. Each one has an oracle that proves the documented behavior. `design/DESIGN.md` adds its own: the push size cap by Cloudflare plan ("Scale" and "Compared with the AWS design") and `mergeable: null` past the test-merge budget ("Shape").

| Deviation | GitHub | Graftyard | Oracle |
| --- | --- | --- | --- |
| Atomic push size | No limit found in the research [unverified] | At most 10,000 ref updates per `--atomic` push [guess at GitHub's own limit], rejected whole with a message that names the limit. Non-atomic pushes are not capped. | An atomic push of 10,001 tags is rejected with the message, and one of 10,000 tags succeeds |
| Pull request refs | Updated after the push [inference] | `refs/pull/N/head` and `refs/pull/N/merge` move within seconds through `PrSync` | After a push to a PR branch, `git ls-remote origin refs/pull/N/head` shows the new SHA within 10 s |
| Automatic webhook retries | Never; failed deliveries are redelivered manually for 3 days (`research/wire-census.md#37`) | One automatic attempt by default, as on GitHub. A hook may opt in to automatic retries with backoff for 3 days under the same `X-GitHub-Delivery` GUID | A default hook answering 500 receives exactly one delivery, and an opted-in hook receives a retry with the same GUID |
| `upload-artifact@v4` and later pinned by SHA | Works | Fails as on GHES unless an org admin approves the signed pin map | A SHA-pinned v4 upload fails with the pin-map annotation, then passes after approval |
| `@actions/attest` provenance | Works | Unsupported, because the toolkit accepts only `github.com` and `*.ghe.com` issuers (`research/actions-protocol.md` section H) | A workflow using `actions/attest-build-provenance` fails with the toolkit's host error |
| Token revocation | Takes effect at once [inference] | A revoked token is refused for writes at once and for reads within 10 s, the read cache bound (`design/DESIGN.md`, "Shape", `READ_CACHE`, and journey 4) | A token revoked, then used for `git push` at once, is refused, and for `gh api user` 11 s later gets 401 |
| Notifications, feeds, `/issues`, and `/user/repos` | Current at once [inference] | Served from a per-account `Inbox` that the `Notify` consumer fills from chain cursors, so they lag commits by seconds (`design/DESIGN.md`, "Shape", Identity) | A comment on a watched issue appears in `gh api notifications` within 10 s, and the same `Inbox` rebuilt from cursors keeps read state |
| Reads during signed stale mode | No such mode [inference] | Fetches and reads serve each group's applied state for the flag's limit, so a read may miss an acknowledged write, and writes get 503. The mode starts only by a signed flag (`design/DESIGN.md`, "Shape", the read path) | During a stale drill, a push acknowledged just before the flag may be missing from a fetch, and it is present once the mode ends |
| Pull request from a resident org's detached fork to an outside upstream | Allowed for ordinary orgs | 422 with a message that names the residency rule ("Public service concerns") | `gh pr create` from such a fork returns that 422 |
| Transfer across a residency boundary | Allowed [inference] | 422 that names the residency rule when a transfer would move a resident network's owner outside its residency or bring an outside network into a resident org | `gh api -X POST repos/bob/tool/transfer -f new_owner=beta`, for a US network and an EU-resident `beta`, returns that 422 |

## Chain events and commands

Every acknowledged change is one chain entry, and every event inside it exists if and only if that entry committed. Refs, pull request state, reviews, rules, required check conclusions, and the event stream of a repository are entries on its one chain, so a merge decides on every input committed before it (`history/arena/round4/SYNTHESIS.md`).

### Event types

```rust
pub enum Event { Repo(RepoEvent), Network(NetworkEvent), Authz(AuthzEvent), Identity(IdentityEvent) }
pub enum RepoEvent {
    Genesis { owner: AccountId, network: NetworkId, name: RepoName, fork_of: Option<(RepoId, Index)> },
    Refs { push: PushId, actor: Actor, updates: Vec<RefUpdate>, pack: Option<PackRef> },   // one atomic push or bot batch
    /// Core tier. The refs one push's `decide` refused, each with its `RejectReason`, written in the push's own entry
    /// beside its `Refs` (or alone when nothing applied). It changes no ref and names no pack. `Push::replay` answers a
    /// re-send from it, so a duplicate reports each refused ref's own reason; replaying an absent ref as `Stale` made
    /// git's t5541 #20 print `fetch first` [measured, `tests/m1/results/m1-wp8.md`, fix 1]. A row written before this
    /// event existed still replays an absent ref as `Stale`.
    Refused { push: PushId, refs: Vec<(RefName, RejectReason)> },
    PrOpened { n: IssueNumber, head: HeadSpec, base: RefName, capture: PrCapture },
    /// Both tiers. `by` is who merged, which `PrState::Merged` records: the caller for `Merge`, the enqueuing user for a
    /// `QueueMerge` [inference: the state named an actor the event lacked; `crates/git/src/repo.rs`].
    Merged { n: IssueNumber, base: RefUpdate, head: ObjectId, method: MergeMethod, also: Vec<RefUpdate>,
             pack: Option<PackRef>, verified: TreeDiffDigest, engine: EngineVersion, by: UserId },
    PrClosed { n: IssueNumber, final_head: ObjectId }, IssueOpened { n: IssueNumber, capture: IssueCapture },
    IssueChanged { n: IssueNumber, change: IssueChange, actor: Actor },
    Comment(CommentEvent), Review(ReviewEvent), Labels(LabelEvent), Queue(QueueEvent), Rule(BranchRule),
    Settings(RepoSettings), Collaborator { who: AccountId, permission: Option<RepoPermission> },
    DeployKey(DeployKeyEvent), LfsLock(LfsLockEvent), Takedown(TakedownEvent),
    /// An invitation to become an outside collaborator ("Who owns which fact"). Accepting it appends `Collaborator` in
    /// the same entry.
    Invitation(InvitationEvent),
    /// Graft 1, bounded: a required conclusion, from a check run or a commit status, for the head of an open pull
    /// request, a merge-queue ref, or a protected branch tip. `apply` prunes its row when the pull request closes or
    /// its head moves. `conclusion: None` is a queued or in-progress run or a pending status, so a re-run blocks a
    /// merge again. For one (sha, name), the higher run id wins, then the higher version, and a status's version is its
    /// `StatusId` [inference]. Runs come from Actions shards, so id order holds only within the group that assigned
    /// them. Hosted `POST /statuses/{sha}` mints a `StatusId` from the edge's clock, and `decide` assigns max(that id,
    /// the highest id on the commit + 1), so ids on one commit follow commit order whatever the edges' clocks say, and
    /// two statuses minted in one millisecond keep both rows [measured in memory, `tests/m3/results/m3-close.md`, F51;
    /// `tests/m2/results/m2-wp6.md`, BF-22]. The edge's clock orders only a commit's first status.
    RequiredCheck { sha: ObjectId, name: Box<str>, source: CheckSource, version: u64, conclusion: Option<CheckConclusion> },
    /// Metadata tier. Every check run, check suite, and commit status is an entry, required or not. `apply` deletes a
    /// row once an entry's `at` passes the row's time (the `at` of the entry that last wrote the row) plus
    /// `RepoSettings.check_retention_days`, so every member prunes the same rows. The archive keeps the entries.
    /// `WorkflowJob` (32.24, tag 46) is one job's step for the `workflow_job` webhook, kept like a check run.
    CheckRun(CheckRunUpdate), CheckSuite(CheckSuiteUpdate), Status(StatusUpdate), WorkflowJob(WorkflowJobUpdate),
    /// Core tier. One lazy test merge of pull request `n` (`design/DESIGN.md`, Shape, `TestMerge`). `apply` records
    /// `Mergeability { base, head, result }` on the `pull_head` row and moves `refs/pull/N/merge` to the merge commit, or
    /// deletes it on a conflict. `pack` holds the merge commit's objects. Whoever ran the merge commits it: `PrSync`
    /// after a head push, `ActionsTrigger` on dispatch, or the edge on a single pull request GET.
    TestMerged { n: IssueNumber, base: ObjectId, head: ObjectId, result: MergeabilityResult, pack: Option<PackRef> },
    /// Core tier. A consumer's position on this chain, committed in the same entry as the work it covers, so a new
    /// leader or a restored member resumes from it ("Event fan-out"). `PrSync` uses it (M2-WP5).
    ConsumerCursor { consumer: Consumer, through: Index },
    /// Metadata tier, plus Core when `tag` is set: publishing a release whose tag does not exist creates the tag in the
    /// same entry. `record: None` deletes the release.
    Release { id: RepoReleaseId, record: Option<ReleaseRecord>, tag: Option<RefUpdate>, actor: Actor },
    /// Metadata tier. Committed by the upload after the bytes are a `DurableBlob`. `asset: None` deletes it.
    ReleaseAsset { release: RepoReleaseId, id: AssetId, asset: Option<AssetRecord>, actor: Actor },
    /// Metadata tier. Committed by the LFS `verify` action after the bytes are a `DurableBlob`, so `verify` answers only
    /// once the object is as durable as a stored pack. The batch API answers a download from these rows.
    LfsObject { blob: BlobRef, actor: Actor },
    /// Core tier. A repository webhook ("Event fan-out", `HookRecord`). `record: None` deletes it.
    Hook { id: HookId, record: Option<HookRecord>, actor: Actor },
    /// Core tier. A repository or environment secret or variable ("Actions", Secrets and variables). `None` deletes it.
    ActionsSecret { scope: SecretScope, name: ActionsName, record: Option<SecretRecord>, actor: Actor },
    ActionsVariable { scope: SecretScope, name: ActionsName, record: Option<VariableRecord>, actor: Actor },
    /// Graft 2: the named refs return to their targets at `to`; every other ref and the metadata tier stay.
    RestoredTo { to: Index, refs: Vec<RefName>, actor: Actor, reason: Box<str> },
    /// A separate admin intent: the whole fold becomes its state at `to`; entries between stay as history.
    ResetTo { to: Index, actor: Actor, reason: Box<str> },
    /// Core, repository 32.13 (tag 33): written by `InitRepo`, or by `Audit`'s `Lifecycle::Init` (32.17), with the first `Settings`; its entry's `at` is
    /// `created_at`. `updated_at` and `pushed_at` render as that time until something records them [inference].
    Created { actor: Option<AccountId> },
    /// Core, 32.13 (tag 34), by `DeleteRepo` after the name's `Deleted`, or by `Audit`'s `Lifecycle::Delete` (32.17):
    /// from then the chain refuses every push and issue command.
    Deleted { retain_until: Timestamp, actor: Option<AccountId> }, Undeleted { actor: Actor },   // kept 90 days
}
pub enum CheckSource { Run { app: AppId, run: CheckRunId }, Status { creator: AccountId } }
pub enum NetworkEvent { ForkAdded { repo: RepoId, parent: RepoId }, Compacted { consumed: Vec<PackId>, produced: Vec<PackRef> },
                        Takedown(TakedownEvent) }
/// What gates requests. An org's `Opened` names its enterprise, whose own `Authz` chain is a third dependency.
pub enum AuthzEvent { Opened { kind: AccountKind, enterprise: Option<AccountId> },
    Member { user: AccountId, role: Option<OrgRole> }, Team(TeamEvent),
    /// Org members and teams only. An outside collaborator is a repository `Collaborator` ("Who owns which fact").
    Grant { repo: RepoId, grantee: Grantee, permission: Option<RepoPermission> },
    RepoName { key: RepoNameKey, entry: Option<RepoEntry> },   // Reserved | Live | Alias | Deleted ("Names")
    /// `row: None` once uninstalled; a narrowing or an uninstall moves `not_before` to the entry's `at`, never back.
    Installation { id: InstallationId, row: Option<InstallationRow>, not_before: Timestamp }, Policy(OrgPolicy) /* incl. rulesets */,
    /// An invitation to join the org. Accepting it appends `Member`, and `Team` entries for its teams, in the same entry.
    Invitation(InvitationEvent),
    /// The Apps and OAuth apps this account owns ("Identity and tokens"). `None` deletes the registration.
    App { app: AppId, record: Option<AppRecord> }, OAuthApp { client: ClientId, record: Option<OAuthAppRecord> },
    /// Only on the install's own `Authz` chain, the account that `Genesis` names (`design/DESIGN.md`, Shape, "Release
    /// group"). Written by a `SiteAdmin` and read fresh by every sign-in.
    InstanceAuth(InstanceAuth),
    Deleted { retain_until: Timestamp }, Undeleted,
    /// An org's enterprise change, its commit point ("Multi-chain operations"); tag 13, after 11 and 12 [inference].
    Enterprise { enterprise: Option<AccountId> },
    /// A repository create's commit point, written with its `Live` name by `CreateRepoWith` (0x12.11, tag 17); it
    /// changes no fold row, and `Audit` reads it from the log ("Multi-chain operations"). Its follower check requires
    /// the matching `Live` name.
    RepoCreate { key: RepoNameKey, repo: RepoId, init: Box<[u8]> /* requested `RepoSettings`, at most CREATE_INIT_MAX */ } }
/// Never gates a request. `Record` holds stars, watches, follows, and notification state (`UserRecord`, `design/DESIGN.md`).
/// `Session` (tag 5) lists web sessions; sign-out everywhere is the `Account` row's `sessions_not_before` [inference].
/// `KeyText` (tag 6, Identity 0x14.2, written by `AddKey`, op tag 7) holds a listed SSH key's public text, which
/// `GET /user/keys` renders and the `Tokens` row does not hold; the leader refuses text that does not hash to it.
pub enum IdentityEvent { Created(AccountCapture), Credential(CredentialEvent), Sso(SsoEvent), Audit(AuditEvent),
                         Record(UserRecord), Session(SessionEvent),
                         KeyText { fingerprint: Fingerprint, key: Box<str> } }
pub struct AccountCapture { pub login: Login, pub kind: AccountKind, pub created: Timestamp }
/// `Added` is refused unless the credential's `Tokens` row is live for the account, and `Removed` while it is. The
/// password and second factors are hashes and verifiers the edge checks; `decide` sees only that one exists [inference].
pub enum CredentialEvent { Added { credential: CredentialRef, title: Box<str> }, Removed { credential: CredentialRef },
                           Password { hash: Box<str> }, SecondFactor { id: u32, verifier: Option<Box<[u8]>> } }
pub enum CredentialRef { Token { hash: [u8; 32], kind: TokenKind }, SshKey(Fingerprint) }
pub enum SessionEvent { Started { id: WebSessionId, method: SignInMethod }, Ended { id: WebSessionId } }
pub enum SignInMethod { Password, Saml, Oidc, Ldap, Link /* `graftyard admin bootstrap`, whatever InstanceAuth says */ }
pub enum SsoEvent { Linked { org: OrgId, subject: Digest }, Unlinked { org: OrgId } }
pub struct AuditEvent { pub action: Box<str>, pub at: Timestamp }
```

The source design also carried `Sealed` and `Unsealed` events on every chain kind. They fenced moves of chains between cells. `design/DESIGN.md` has no such move, so they are not part of this specification. Its `ChainId` also adds `Tokens`, `Names`, `Actions`, `Ids`, and `Release` chains, whose entries it defines, and `Event` gains `Names`, `Tokens`, and `Actions` variants there.

Every entry's tier tag sits outside its encoded body. An entry in a format not yet enabled is refused, by followers in `verify` and by the lifeboat, never skipped. The tag only lets the core tier apply an entry without decoding its metadata body ("Folds"). `tier_of` assigns the tags.

### Refs and pushes

```rust
pub struct ObjectId([u8; 20]);        // SHA-1 at launch; SHA-256 is a new variant, not a flag
pub struct RefName(Box<[u8]>);        // git check-ref-format valid; at most 900 bytes [guess]
/// `expect: None` creates. `new: None` deletes. Checked against the fresh core tier inside `decide`.
pub struct RefUpdate { pub name: RefName, pub expect: Option<ObjectId>, pub new: Option<ObjectId> }
pub enum Atomicity { AllOrNothing, PerRef }
/// impl Command. The last three fields come from the git cache's `validate`; their types are in `design/DESIGN.md`, "Shape".
/// `credential()` comes from `actor.credential`, and `request` is the edge's `RequestId` for the client request.
pub struct Push { pub updates: BoundedVec<RefUpdate, 10_000>, pub atomicity: Atomicity, pub pack: Option<DurablePack>,
                  pub actor: Principal, pub options: PushOptions, pub request: RequestId,
                  pub provenance: SmallVec<[Provenance; 4]>, pub protected: SmallVec<[ProtectedHits; 1]>,
                  pub changed: SmallVec<[ChangedPaths; 1]> }
pub struct PackId(Ulid);              // fresh for every placement; never derived from the pack's content
pub enum RefOutcome { Ok, Rejected(RejectReason) }
/// `Atomic`: a ref that would have passed, refused because another ref of an `AllOrNothing` push failed; git shows
/// `atomic push failure`, as GitHub prints (`tests/m1/results/m1-wp6.md`). `NameConflict`: the name and an existing or
/// pushed ref are a directory and a file of each other (`refs/heads/a` and `refs/heads/a/b`). `AtomicTransaction`: every
/// ref of an `AllOrNothing` push with a `NameConflict`, as upstream receive-pack reports (git's t5541 #20).
pub enum RejectReason { Stale, NonFastForward, Protected(RuleViolation), TooManyRefs, Hidden, Atomic, NameConflict,
                        AtomicTransaction }
```

`report_status` takes `&Acked`, so git's `ok` cannot precede the commit. `Acked` cannot cross a Durable Object binding, so the member renders the report-status bytes from it and the edge only frames them into the receive-pack reply (`tests/m1/results/m1-wp6.md`). A push's `Acked` carries one `RefOutcome` per ref [inference: the source's `Acked` held `per_ref`, and `design/DESIGN.md` makes `Acked` generic over the command's output].

**Push, up to 10,000 refs atomically.** Receive-pack quarantines and indexes the pack, checks connectivity against the fresh core tier, and places it (`PackStore::place`, `design/DESIGN.md`). `commit` then runs `Push::decide`:

1. Each update's expected old value must equal the fold. If it does not, the ref gets `Stale`, which git shows as `fetch first`.
2. Rules come from the fold's `Rule` rows and the owner's rulesets.
3. `AllOrNothing` rejects every update when one fails: the failing ref gets its own reason and every other ref `Atomic`. `PerRef` marks only the failing ref.

The edge caps an `--atomic` push at 10,000 ref updates [guess at GitHub's own limit] and refuses a larger one whole before `commit`, so it leaves no entry; a non-atomic push is not capped by count, only by `COMMAND_MAX` below ("Known deviations from GitHub"; BF-17 committed a non-atomic push of 10,001 refs, `tests/m1/results/m1-wp6.md`). A refusal inside `Push::decide` still commits an entry with the push's `request` row, so a re-send is answered from it (`design/DESIGN.md`, Shape, the write path). A pack with zero objects names nothing.

**Size.** One command's encoding stays under `COMMAND_MAX` (`design/DESIGN.md`, "Shape", the write path). The edge encodes the push with its updates first. If an inline pack would take it over the cap, the edge stores the pack through `PackStore::place` instead. If the ref updates alone exceed the cap, the edge refuses the whole push before `commit`: every ref gets `ng <ref> push has too many ref updates, split it into smaller pushes` and a `remote:` line names the limit [guess at GitHub-style wording]. GitHub documents an optional per-repository cap on branch and tag updates in one push, off by default (https://docs.github.com/en/enterprise-server@3.15/repositories/managing-your-repositorys-settings-and-features/managing-repository-settings/managing-the-push-policy-for-your-repository).

Invariants:

- **Linearizable per chain, atomic per push.** A multi-ref push is one entry, so readers see all of it or none of it. Pushes to one repository serialize on its chain with group commit, which approximates GitHub's 2026 per-reference ordering (`research/git-storage.md#6`).
- **Idempotent retries.** The edge mints one `RequestId` per client request and re-sends with it after `NotLeader`. The entry maps the request id to its events, and the group's `request` table answers a duplicate from them. Git re-sends expected old values, so a push that git itself retries over a new connection gets `Stale` instead of applying twice.
- **Reachability.** Every ref target is reachable from the network's live packs, because the entry names its pack.
- **Compaction never drops an object.** It follows git's cruft-pack model. Upstream git writes reachable objects into a geometric pack with a bitmap and unreachable ones into a cruft pack with per-object times. It places both, then appends `Compacted`, so a push that lands during compaction stays live. `consumed` names stored packs only, including the packs that `Promoted` entries made from inline ones, and never an inline pack. The base records it on each repository chain beside `Promoted`, as `RepoEvent::Compacted` with the index range the consumed promotions cover (`design/DESIGN.md`, Shape, `Promoted`).
- **Inline packs are promoted before archive.** Before a chain archives a range, the objects of every pack, inline or stored, that the range names are placed as one self-contained stored pack, and a `Promoted` entry records the range and that pack. A git cache rebuilds a network from its stored packs plus the inline packs after each member chain's last `Promoted` (`design/DESIGN.md`, "Shape", Packs).
- **GC is the only deleter of objects.** Its roots are every member chain's fresh fold refs plus its `ref_log` table, which keeps each ref value until 35 days after the entry that replaced it and records per ref the newest index it has pruned. It deletes an object only 14 days after the object leaves that set, at a capped rate. GC reads its roots at an index and its `Compacted` names that index, and `decide` refuses it if any ref changed after it. GC then rechecks only whether an object it would delete became reachable: if none did, it resubmits the same packs at the new index, and otherwise it replans. A push that names objects it does not send, and `RestoredTo`, name the pack-set index their connectivity walk read, and `decide` refuses either if a `Compacted` committed after it, so the client re-reads and retries [measured, `tests/m0/results/m0-wp8.md`, G6: 0 objects lost in 145 raced trials with the guards, 55 lost in 80 without the `Compacted` guard]. A deleted repository's fold keeps its refs until `retain_until`, so GC keeps its objects that long.
- **Orphan sweep.** After `Acked` the committing leader writes a create-only marker for each stored pack and blob its entry names. A sweeper deletes a pack or blob object that has no marker after 24 hours, once the chain named in the object's metadata confirms that its request never committed. That removes objects placed for a commit that failed, without scanning any chain. A commit is refused for a pack placed more than an hour earlier [guess], so that answer is final.
- **Write-once objects.** Every pack, snapshot, and archive object is written create-only under a key that is a ULID or a content digest named by an entry, never a chain position. Racing writers and restored timelines never collide on one key (`research/uptime.md#31`).
- **Maintenance cadence.** Compaction is scheduled by pack count and bytes, with geometric factor 2, and a full repack with bitmaps runs weekly above 1 GiB.

### Multi-chain operations

Every multi-chain operation names its commit point, its finisher, and its abort path, or says it has none: a repository delete has no abort, because its commit point already removed it from every route.

- **Transfer.** The commit point is a `Reserved` `RepoName` on the destination owner's `Authz` chain, which `decide` treats as taken; from `Authz` 0x12.22 the edge commits it as `ReserveTransferResident`, whose `decide` also refuses `Residency` (422 naming the rule) when the network's root would leave its residency or the destination is resident and the network is not in its residency, reading both owners' placement records and the network root's `RepoOwner` row as dependencies. `Settings` on the repository chain, carrying the new `owner` and its `enterprise`, the `Live` name, the old owner's `Alias`, and the repository's `RepoOwner` row on `Names` follow, and none of them can be refused. The repository chain's own `Settings` command refuses any change of `owner` or `enterprise` (`OwnerChange`), so the transfer and the enterprise change need a `Settings` command of their own that only their finisher sends: a transfer `Settings` with no account and no key, `RepoCmd::Transfer` in repository format 32.10, read by a site day before any finisher sends it; it refuses `NotReserved` unless the destination's `Authz` holds the name as `Reserved` or `Live` (`decisions/DECISIONS.md`, "A transfer's own `Settings` command, and the move between placements pending"). When the destination owner's placement record differs, the repository's group, and the network's group for a root repository, move to it before `Live` commits, so a route through either owner reaches a member that knows the config. `reconfigure` accepts a `Joint` whose halves differ by one site and refuses a disjoint one (`NotOneChange`), so the move goes one voter site per config change, each a one-site `Joint` then `Normal`, with leadership leaving a site before it is dropped and `Home` last [measured, BF-30, `tests/m3/results/m3-finish.md`]. The edge commits `ReserveTransfer` under the caller's credential, starts `/finish` on the destination's `Authz` leader, and answers 202; that leader runs the move, `Settings`, `Live`, `Alias`, and `RepoOwner` in band, and the `Audit` alarm on the same chain finishes any transfer left unfinished after `FINISH_AFTER` (60 s). No Workflow runs a transfer (`decisions/DECISIONS.md`, "BF-30's transfer as built: one voter site per change, finished in band"). Between the `Alias` and `RepoOwner` steps, `RepoOwner` still names the old owner, which holds only the `Alias`, so `/repositories/{id}` resolves through the old owner's `Alias` as well as a `Live` name (`AuthzFold::id_name`; before `b18894e` it answered 404 in 35 of 2,715 samples [measured]).
- **Enterprise change.** The commit point is the org's `Authz` `Enterprise` entry that names its new enterprise, which only `graft-ops` writes. `Audit`, from its cursor on that chain, then appends the transfer `Settings` with that `enterprise` to each of the org's `Live` repository chains (2 of 2 in BF-30), and until it lands a repository's `deps` still name the old enterprise.
- **Repository create and delete** (repository 32.13, 32.17; `Authz` 0x12.11). A create's commit point is `CreateRepoWith` on the owner's `Authz` chain, which commits the name `Live` and an `AuthzEvent::RepoCreate { key, repo, init }` carrying the requested settings in one entry (taken: 422; not an admin: 403; settings over `CREATE_INIT_MAX`, 8 KiB of serialized `RepoSettings` [guess]: 422). The edge then writes `RepoOwner` on `Names`, with `auto_init` the README push under its own request id, and `InitRepo`, whose leader renders the 201 from `&Acked`; `InitRepo` is refused `NotFound` unless the owner's `Authz`, read as a dependency, names this repository `Live`. The finisher is `Audit`: from the `RepoCreate` it owes `RepoOwner`, then `Lifecycle::Init` (repository format 32.17), which writes the first `Settings` and `Created` once, from the owner's current enterprise, and is a no-op after the edge's own `InitRepo`. It never redoes the README push, which needs the git cache's `validate`; a create cut after the push owes only initialization. The abort path: when no `Created` has committed `CREATE_ABORT_AFTER` (600 s [guess]) after the commit point, `Audit` sends the operator-only `AbortCreate`, which releases the name only while it is still `Live` for that repository, so a stale abort never frees a same-named replacement and a late `InitRepo` is refused. A delete's commit point is the name's `Deleted` on the owner's `Authz` chain, carrying `repo` and `retain_until` and held 90 days; the chain's `Deleted { retain_until }` follows. `Audit` owes that tombstone, through `Lifecycle::Delete` (32.17), while the name is still `Deleted` for the same repository with the same `retain_until`, `RepoOwner` agrees, and the deadline has not passed. A delete has no abort path: once the name is `Deleted` the repository is gone to every route, and only its tombstone is owed. The order is the reverse of `m3-repos`', whose chain-first delete could leave a live name on a deleted chain [measured, in memory, `tests/m3/results/f59.md`, 58 of 58 tests, 21 of 21 plants] (`decisions/DECISIONS.md`, "F59 closes: `Audit` finishes repository create and delete").
- **Fork.** The commit point is its `RepoName` on the fork owner's `Authz` chain, which `CreateFork` (`Authz` 0x12.16) commits with the parent and the network in the same entry, so the `Audit` consumer can finish a fork whose edge died, as it finishes a create. Then the fork's `RepoOwner` row with its network on `Names`, `ForkAdded { repo, parent }` on the network chain, then `Genesis` on the fork's chain with its first settings, `Created`, and the parent's branches and tags as one `Refs` with no pack, since the packs are the network's (repository 32.34); every step is idempotent by repository id, and the abort is a create's. `ForkAdded` names the parent so `GET /forks` and `forks_count` read the network chain alone (`decisions/DECISIONS.md`, "`fork-create`"). A fork's copied refs start no workflow and send no push webhook, as GitHub sends none when a fork is created. If `ForkAdded` meets a taken-down network, the finisher tombstones the fork's name instead. A **detached fork** (Residency) commits `CreateDetachedFork` (`Authz` 0x12.22) with its own id as its network and no `ForkAdded`: its `RepoOwner` row names that network, then the site copies the parent's objects at the cut into a pack stored in the fork owner's buckets, validated as a push's is, and the fork chain's first touch, `Detach` (repository 32.58), writes `Genesis` on its own network with `fork_of`, the first settings, `Created`, and the parent's branches and tags as one `Refs` with that pack. The fork chain keeps the parent and cut for `fork: true` and `parent` but never reads the parent's chain or packs again (`decisions/DECISIONS.md`, "`residency`").
- **Signup.** The commit point is the login claim, which carries the account record. The owner's two chains begin from it on first touch. `design/DESIGN.md` places login claims on its `Names` groups, and signup's follow-ups write the owner's placement record there before either chain is created.
- **Credentials.** The commit point of a new PAT, OAuth token, or SSH key is its `Tokens` entry, which is also where an SSH fingerprint is unique. The edge appends the `Identity` side right after that commit.
- **Workflow run.** The commit point is `RunCreated` on the run's Actions shard, which `ActionsTrigger` appends at most once per (chain, index, workflow path) ("Actions runs and jobs"). `RunOwner` is the finisher. From its cursor on the shard it appends to the repository chain the check suite, one `CheckRun` per job, and `RequiredCheck { conclusion: None }` for each job whose check a rule requires. For each job that reaches `Completed` it appends the conclusion as a `CheckRun` and, when required, a `RequiredCheck`. Every repository entry is keyed by (job, attempt), so a replay after a crash appends nothing twice: a check run's id is its job's id, a suite's is its run's, and each row's version follows its job's state, so the repository's `RunChecks` command (format 32.21) drops an update its row already holds [measured, BF-56's in-memory half, `crates/actions/tests/gates.rs`]. With the same command (32.24) it appends each job's steps that the shard's entries hold, not the fold, so a step between two rounds is not lost: `queued` when the job enters `Queued` from creation or `NeedsMet`, `in_progress` at `Acquired`, `completed` at its conclusion, each a `WorkflowJob` entry that a `workflow_job` row drops on replay by (job, version) [measured in memory, `decisions/OPEN-QUESTIONS.md`, R24]. `RunOwner` commits its `OwnerCursor` on the shard only after the repository acknowledged those writes. `completejob` commits `Finished` on the shard first, then appends the repository entries itself before it answers, and `RunOwner` appends any that it did not.
  - The abort path is `Cancel`. When the repository chain refuses the run's entries, because the repository was deleted or taken down, `RunOwner` cancels every unfinished job. A purged repository has no group left to refuse them; when a write to it fails because its chain has no group, every site's registry holds no row for the chain, and the owner its `RepoOwner` row names holds it under no name in `Authz`, `RunOwner` takes the same path. The lookup's own no group is not enough, because it is relative to the record it used, and neither is the name alone: a repository in a transfer can lose its old owner's name while it lives, and its group can move to the new owner's placement first, where the old owner's record does not find it. A write that found no group is sent again under the record of the owner `RepoOwner` names now, when that is another owner. The other cursor consumers that write to a repository they do not own use the same check (`decisions/DECISIONS.md`, "`repo-gone`"). A cancel by a user or a concurrency group takes the same path. A cancelled job gets its conclusion entries wherever the repository still accepts them, and a refused repository has no merge left to wait.
  - No crash leaves a `RequiredCheck` with no conclusion. `RunOwner` writes `conclusion: None` only for a job that a committed `RunCreated` holds. Every such job reaches `Completed`, through `Finished`, `LeaseExpired`, `QueueExpired`, `NeedsFailed`, or `Cancel`. `RunOwner`'s cursor passes a `Completed` transition only after the repository chain acknowledges or refuses its conclusion entries.
- **Finisher.** The `Audit` consumer finishes any other chain operation that nobody touched within a minute, such as a credential whose edge died between the two commits. It scans `Names` and `Tokens` shards, and keeps an `AuditCursor { through }` on each owner's `Authz` chain (`Authz` format 0x12.4, event tag 16, op tag 29), from which it owes a transfer for a `Reserved` name, an enterprise change for an `Enterprise` event, a create for a `RepoCreate`, and a tombstone for a repository name's `Deleted` (0x12.11). It writes repository chains only through the finisher-only `Settings` of a transfer (32.10) and `Lifecycle` (32.17), and reads each repository chain after its owner rows. A create whose initialization keeps being refused holds the owner's cursor until its abort commits, up to `CREATE_ABORT_AFTER`, so later owed work on that owner waits behind it [inference, `tests/m3/results/f59.md`, Risks]. Its first scan after 0x12.11 is enabled also owes tombstones for names deleted before it, from their existing `Deleted` entries. A finisher killed after `Reserved` was finished by `Audit` alone in 76.2 s, with 0 of 586 route samples lost [measured, BF-30].

### Names

```rust
/// 1..=39 ASCII letters, digits, or single hyphens, not starting or ending with a hyphen [unverified as a rule].
pub struct Login(Box<str>); pub struct LoginKey(Box<str>);   // LoginKey: ASCII lowercase, the only form compared
pub struct Shortcode(ArrayString<8>);                         // an enterprise's managed-user suffix
pub enum OwnerName { Public(Login), Managed { base: Login, shortcode: Shortcode } }   // "<base>_<shortcode>"
/// 1..=100 of [A-Za-z0-9._-], not "." or "..", a trailing ".git" stripped [unverified exact GitHub limits].
pub struct RepoName(Box<str>); pub struct RepoNameKey(Box<str>);
/// Every first path segment the host serves, so no login can shadow a route. Generated from the router; CI fails on drift.
pub const RESERVED: &[&str] = &["api", "login", "logout", "session", "settings", "orgs", "organizations", "users", "repositories",
    "notifications", "search", "status", "site", "raw", "gist", "codeload", "uploads", "_services", "_t", "_codeload", "_registry" /* .. */];
pub struct AccountId(DbId); pub enum AccountKind { User, Org, Enterprise }
pub struct RepoId(DbId); pub struct NetworkId(DbId);   // a network id is its root repository's id
/// Bumped by the `Authz` entry that changes which names resolve to a repository: rename, transfer, alias overwrite.
pub struct NameEpoch(u32);
/// `Reserved` is a transfer's commit point and counts as taken. `Deleted` keeps the name until `retain_until`.
pub enum RepoEntry { Reserved { repo: RepoId, from: AccountId }, Live { repo: RepoId, epoch: NameEpoch },
                     Alias { repo: RepoId, epoch: NameEpoch }, Deleted { repo: RepoId, retain_until: Timestamp } }
```

- **One namespace, one key.** Users, orgs, and enterprises share one login per `LoginKey`. Logins are ASCII, so lowercasing is exact.
- **Repository names are `Authz` entries.** Creating, renaming, transferring, or deleting a repository is a `RepoName` entry on the owner's `Authz` chain. Its `decide` rejects a taken or reserved key with 422 `already_exists` (`research/wire-census.md#20`).
- **Repository renames.** A rename leaves `Alias` at the old key, which the API answers with 301 and git with 200 (`research/wire-census.md#23`).
- **Owner renames.** An owner rename keeps the old login pointing at the account as a former name, because GitHub frees an old username and keeps old repository links working (https://docs.github.com/en/account-and-profile/reference/username-reference). A new claim of the old login ends the redirect.
- **Retirement.** When an owner renames or is deleted, each public repository with more than 100 clones or Actions uses in the prior week, or with a Marketplace action, is retired under the old login before the old login can be claimed. Later claims of that owner and repository pair fail with GitHub's text (same page). A retired pair is kept forever.
- **Ids.** `DbId` is `i64` with 0 < id < 2^53 (`research/wire-census.md#28`), and no id repeats. `design/DESIGN.md` packs a cell, a block, and an offset into it and leases blocks to groups ("Shape", `DbId`), so a managed front routes an id by its cell. Issue numbers stay per repository.
- **Fork networks.** GitHub opens pull requests only within one network (https://docs.github.com/en/rest/pulls/pulls). Every fork joins its network, except a resident org's fork of a network outside its residency, which is detached into a network of its own ("Public service concerns", Residency) and opens no pull request to its parent; so a pull request from any fork touches chains of one network, and a fork merge touches one base chain: a fork merge's pack carries the fork head's objects the base lacks, so the base chain's history never needs a fork's chain to load.

## Identity and tokens

```rust
pub enum TokenKind { Pat, FineGrained, OAuth, UserToServer, Installation, Refresh }
// prefixes:          ghp_  github_pat_  gho_   ghu_          ghs_          ghr_
/// Stored tokens: 30 base62 chars plus a CRC32 in 6 (research/wire-census.md#29), about 177 random bits.
pub struct OpaqueToken { kind: TokenKind, secret: [u8; 30], crc: [u8; 6] }
pub struct UserId(AccountId); pub struct OrgId(AccountId); pub struct TeamId(DbId);
pub enum OrgRole { Member, Admin, BillingManager }
pub enum Grantee { User(UserId), Team(TeamId) }
/// Installation tokens, including the Actions GITHUB_TOKEN: "ghs_", the App id in decimal, "_", then a compact JWS
/// (GitHub's `ghs_APPID_JWT`, `research/agents.md`, finding 4.3). `kid` names the signing key epoch. `task` is the agent
/// layer's; M3-WP4's claims have none.
/// `task` is set only when the token request's additive `graftyard_task` field named a live Graftyard-run `AgentTask`,
/// the token's App is the task's App or the install's `graftyard-workspace`, and every repository in `repos` is the
/// task's repository or its workspace fork (`design/DESIGN.md`, Shape, agent block).
pub struct InstallationClaims { pub app: AppId, pub installation: InstallationId, pub repos: RepoScope,
    pub permissions: PermissionSet, pub task: Option<SessionId>, pub jti: Ulid, pub iat: Timestamp, pub exp: Timestamp,
    pub kid: Kid }
/// On the owner's `Authz` chain. `Install` commits only after the id's `Names` route names this App and owner, and its
/// permissions never exceed the App's record, read on the App owner's chain.
pub struct InstallationRow { pub app: AppId, pub repos: RepoScope, pub permissions: PermissionSet }
/// A web sign-in session on the `Identity` chain. Not the agent layer's `SessionId`.
pub struct WebSessionId(Ulid);
/// Built so far: `Stored`, `Session`, and `Stateless` (M3-WP4). `Ssh` arrives with M6-WP2, and `RunnerJwt` and
/// `RuntimeToken` with Actions (`build/BUILD-PLAN.md`).
pub enum Credential { Stored([u8; 32]), Stateless(InstallationClaims), Ssh(Fingerprint), Session(WebSessionId),
                      RunnerJwt(RunnerId), RuntimeToken(JobId) }
pub enum Actor { User(UserId), App { app: AppId, installation: InstallationId }, Job { run: RunId, job: JobId },
                 Runner(RunnerId), Anonymous, SiteAdmin(UserId) }   // SiteAdmin: installs only, audited in the same entry
/// The authenticated caller.
pub struct Principal { pub actor: Actor, pub scopes: ScopeSet, pub credential: Credential,
                       pub sso_orgs: SmallVec<[OrgId; 2]> }   // from the token or the session
/// Install scope only, chosen at launch as GHES offers: built-in accounts, SAML, or OIDC, and LDAP at T1. An
/// `AuthzEvent::InstanceAuth` entry on the install's own `Authz` chain; secrets inside the configs are to be
/// ciphertext, but no wrap key exists yet and the OIDC client secret is stored in plaintext (F57).
pub enum InstanceAuth { Builtin, Saml(SamlConfig), Oidc(OidcConfig), Ldap(LdapConfig),
                        SamlWith { config: SamlConfig, username_attribute: Option<Box<str>> } }   // tag 4, Authz 0x12.24
pub struct SamlConfig { pub sso_url: Url, pub issuer: Box<str>, pub certificate: Box<[u8]> /* the IdP's, DER */ }
/// An OAuth client id, 20 characters as GitHub's: 20 hex digits for an OAuth app, and for a GitHub App `Iv1.` and its
/// App id in 16 hex digits, unique with no claim of its own [inference: GitHub's are `Iv1.` and 16 random hex digits].
pub struct ClientId(ArrayString<20>);
/// SHA-256 of a client secret. The secret is shown once and never stored. Two allow a rotation [guess].
pub struct SecretHash([u8; 32]);   pub const CLIENT_SECRETS_MAX: usize = 2;
/// Core tier of the owner's `Authz` chain. The edge reaches it through the `Names` route from the App id, slug, or
/// client id to the owner (`design/DESIGN.md`, Shape, Identity). The edge verifies an App JWT against `keys` before it
/// mints, and an installation's permissions never exceed `permissions`. The `Webhooks` consumer delivers `events` to
/// `webhook`, signed with `webhook_secret`, which is ciphertext as org webhook secrets are.
pub struct AppRecord { pub id: AppId, pub slug: Box<str>, pub name: Box<str>, pub client: ClientId,
                       pub keys: SmallVec<[AppKey; 2]>, pub permissions: PermissionSet, pub events: SmallVec<[EventKind; 8]>,
                       pub webhook: Option<Url>, pub webhook_secret: Option<Box<[u8]>>,
                       pub client_secrets: SmallVec<[SecretHash; 2]>, pub callbacks: SmallVec<[Url; 2]>, pub public: bool }
/// An App's RS256 public key. GitHub keeps the private half only with the App's owner.
pub struct AppKey { pub id: DbId, pub public: RsaPublic, pub created: Timestamp }
/// Core tier of the owner's `Authz` chain. `FirstPartyClient` ids have no record: their embedded secrets are ignored.
pub struct OAuthAppRecord { pub client: ClientId, pub name: Box<str>, pub callbacks: SmallVec<[Url; 1]>,
                            pub client_secrets: SmallVec<[SecretHash; 2]>, pub device_flow: bool }
pub struct InvitationId(DbId);
/// On the chain that owns the fact: the repository chain for an outside collaborator, the org's `Authz` chain for a
/// member. A pending invitation lapses at `expires`, 7 days after `Sent` [unverified for GitHub's repository
/// invitations], with no command. `Notify` puts pending invitations in the invitee's `Inbox` for
/// `/user/repository_invitations` and `/user/memberships/orgs`. Until that `Inbox` is built (M4-WP2), the edge lists
/// only the repository named by `?repo=o/r`, and with no `?repo` the list is empty. An admin cancels a pending
/// repository invitation with `CancelInvitation` (repository 32.11). `expires` is a week after the entry's time.
pub enum InvitationEvent {
    Sent { id: InvitationId, invitee: Invitee, grant: InvitationGrant, inviter: Actor, expires: Timestamp },
    Accepted { id: InvitationId }, Declined { id: InvitationId }, Cancelled { id: InvitationId, actor: Actor } }
pub enum Invitee { User(UserId), Email(Digest) /* org invitations only; the user who verifies the email accepts */ }
pub enum InvitationGrant { Repo(RepoPermission), Org { role: OrgRole, teams: SmallVec<[TeamId; 2]> } }
/// First-party GitHub clients, seeded once with their real client ids.
pub enum FirstPartyClient { GhCli, Gcm, VsCode, DesktopProd, DesktopDev }
impl FirstPartyClient {
    pub const fn client_id(self) -> &'static str { match self {
        Self::GhCli => "178c6fc778ccc68e1d6a", Self::Gcm => "0120e057bd645470c1ed",
        Self::VsCode => "01ab8ac9400c4e429b23", Self::DesktopProd => "de0e3c7e9973e1c4dd77",
        Self::DesktopDev => "3a723b10ac5575cc5bb9" } }
}
/// Node ids in GitHub's new format: type prefix + "_" + base64url(msgpack([0, ids..])); repo id first where scoped.
pub struct NodeId { pub ty: NodeType, pub ids: SmallVec<[DbId; 3]> }
/// Pure over the repository core tier and the owner's `Authz` fold, plus the enterprise's for an enterprise-owned org:
/// membership, teams, grants, base permission, SSO enforcement, installations, collaborators, visibility. Denial on a
/// private resource returns Hidden, rendered as 404 (research/wire-census.md#21). An anonymous git request for a
/// repository that is not visibly public gets 401 at once.
/// A user's permission is the highest of owner admin, a direct grant, a team's grant, the org's base permission for a
/// member, a `Collaborator` row, and `Read` on an internal repository for a member of the org or its enterprise.
pub fn authorize(p: &Principal, a: ReadAction, authz: &[ReadView], repo: &ReadView) -> Decision;
pub fn authorize_write(p: &Principal, a: WriteAction, authz: &[Fresh], repo: &Fresh) -> Decision;   // never `Stale`
/// The edge's gate before any repository route: `Allow` on a public repository, `Hidden` for an anonymous caller or a
/// token whose reach misses the repository, else `authorize(.., Contents, ..)`. Never `Forbidden`. The edge caches the
/// decision for `READ_CACHE` per repository and a stored token's hash, an installation token's `jti` hashed with a
/// domain prefix (`04487ca`), or no token, never a web session; anonymous git gets 401, anyone else hidden gets 404. A
/// REST repository request whose credential the edge refuses (revoked, lapsed, or unknown) gets 401 "Bad credentials"
/// before the gate runs, as GitHub answers, so a bad token is never served as anonymous, even on a public repository;
/// git already answers it 401 (`932cc33`; `decisions/DECISIONS.md`, "A refused credential is 401 before the read
/// gate").
pub fn authorize_read(p: Option<&Principal>, t: Option<&TokenFields>, authz: &[ReadView], repo: &ReadView) -> Decision;
pub enum Decision { Allow, Forbidden, Hidden }
pub enum ReadAction { Metadata, Contents, Issues }   // each needs `Read`
/// By GitHub's repository roles [inference]: `Participate` (open, comment, react) needs Read, `Triage` (label, assign,
/// close) Triage, `Push` (push, merge, record a check or status) Write, `Maintain` Maintain, `Administer` (rules,
/// settings, collaborators, transfer) Admin.
pub enum WriteAction { Participate, Triage, Push, Maintain, Administer }
/// The rows `authorize` reads. Rulesets, residency, custom roles, webhooks, and secrets join it in later packages.
pub struct OrgPolicy { pub base_permission: Option<RepoPermission>, pub sso_enforced: bool }
```

`design/DESIGN.md` adds `ActorKind::Agent` and the agent refusals in `decide` ("Shape", agent load and agent safety).

**Who owns which fact.**

- The `Authz` chain holds memberships, teams, repository grants, repository names, org policies, apps' installations with their repository selections, and the installation `not_before`. Org policies are base permission, SSO enforcement, residency, custom roles, rulesets, webhooks, and Actions secrets as ciphertext. It also holds the owner's App and OAuth app registrations (`AppRecord`, `OAuthAppRecord`) with their client secret hashes, org invitations, and, on the install's own `Authz` chain only, `InstanceAuth`.
- The `Identity` chain holds the account record, password hashes, second factors, sessions, SSO authorizations, and the identity audit log. It holds no client secret. Sign-in churn never touches what gates requests, and an org's authorization and its sign-ins never share a chain.
- Logins, emails, the routes from an App id, App slug, or client id to the owning account, installation owners, and each account's `Account` row (`suspended`, `sessions_not_before`) live in the `Names` groups. Token hashes, SSH key fingerprints, verifying keys, and the short-lived OAuth and sign-in codes live in the `Tokens` groups. An edge resolves all of them without an owner's chain (`design/DESIGN.md`, "Shape", Identity, and "Not needed here").
- **Collaborators and grants never overlap.** A user's direct permission on an org-owned repository is a `Grant` on the org's `Authz` chain while the user is an org member, and a `Collaborator` entry on the repository chain while the user is not. Every collaborator on a user-owned repository is a `Collaborator`. The edge picks the chain from the owner's `Authz` fold, read fresh, and a repository `decide` refuses a `Collaborator` write for a current member, because it reads the owner's `Authz` as a dependency. `authorize` takes the higher of a member's `Grant` and a `Collaborator` row left from before the user joined, so joining keeps the access the user had. Removing such a member's access writes both. Adding an outside collaborator sends a repository `Invitation`, and adding an org member sends an `Authz` `Invitation`. Each acceptance appends the grant in the same entry as `Accepted`. Where GHES 3.22 is silent or differs from GitHub.com, the edge chose (BF-34, `tests/m3/results/m3-rows.md`): `PUT .../collaborators/{u}` answers 204 for a new invitation, as the GHES 3.22 description lists, not GitHub.com's 201; an org invitation is declined by `DELETE /user/memberships/orgs/{org}`, since no GHES route declines one [inference]; a 404 from `GET .../collaborators/{u}` carries GitHub's JSON error body, which the GHES 3.22 description omits; a team's `node_id` uses the Organization node type, because `graftyard_wire` has no Team type; and an SSH key's `created_at` is the epoch and its `id` the first 6 bytes of its fingerprint, because neither is stored (`decisions/DECISIONS.md`, "BF-34's compatibility choices, and M3's last row shapes").

**Authentication and sign-in.** The edge checks a token's prefix and CRC offline, then resolves it. Sign-in checks the password hash and second factor in the `Identity` fold, appends a session entry there, and signs a session cookie that the edge checks against the account's `sessions_not_before`. Suspension and sign-out-everywhere live on the `Account` row, which the leader reads fresh in every write's entry. Second factors are TOTP, WebAuthn keys and recovery codes; a factor's spend starts the session in the same entry, so no code signs in twice. An org whose `Authz` policy requires two factors keeps its members without one and the edge refuses them its non-public repositories, from an `Identity` read at most `READ_CACHE` old (`decisions/DECISIONS.md`, "`second-factors`"; `decisions/OPEN-QUESTIONS.md`, F220).

**Revocation.** Membership, team, grant, ruleset, and installation changes are `Authz` entries, and visibility and collaborator changes are repository entries. They bind every command decided after the acknowledgment. App uninstall bumps `not_before` on the `Authz` chain, so its stateless tokens fail at once. `design/DESIGN.md` sets the token revocation bounds: every write command decided after the revocation is refused, because the leader reads each command's credential shard once per entry, and reads honor a revocation within 10 s. Stateless installation tokens are revoked by `jti` ("Shape", Identity and write path, and journey 4).

**Stored tokens** (`ghp_`, `github_pat_`, `gho_`, `ghu_`, `ghr_`). Creating a PAT or finishing an OAuth flow stores the token's hash, never the token. A first use at any edge finds it at once. `design/DESIGN.md` shards them in `Tokens` groups.

**Installation tokens are stateless**, matching github.com since 2026-10-02 (`research/wire-census.md#30`).

- Each is "ghs_", the App id, "_", then a compact JWS: header `{alg: EdDSA, typ: JWT, kid}`, payload `iss`, `ins`, `repos` (absent for all), `perms`, `jti` (ULID text), `iat`, and `exp` in whole seconds. Signing keys are Ed25519.
- Length varies with the claims, 338 characters for one repository and one permission [measured, `tests/m3/results/m3-wp4.md`, BF-32], so nothing may assume a length. Every token matches `ghs_[A-Za-z0-9\.\-_]{36,}`, which Renovate accepts (`research/clients.md#38`).
- The edge parses a token offline, then verifies it against its `kid`'s `VerifyingKey` row: a retired key is refused, the lifetime is at most `INSTALLATION_TOKEN_TTL` (1 h), or `JOB_TOKEN_MAX` (24 h) for the install's Actions App alone, and `iat` may be at most `CLOCK_SKEW` (60 s [guess]) ahead. A token request names at most `TOKEN_REPOS_MAX` repositories (500 [unverified for GHES 3.22]), and a permission the App or the installation lacks is 422.
- `authorize` intersects the claims with the installation's current selection in the `Authz` fold: the installation must be live on the repository's owner, for the token's App, with `iat` at or after `not_before`, and the repository must be in both the claims and the row. `contents` gives `Read` or `Write`, any other permission `Read` [inference], and the lower of the claims' and the row's level wins.
- An App JWT is RS256 under any of `AppRecord.keys`, with `iss` the App id (number or string) or its client id, `exp - iat` at most 600 s, and `iat` at most 60 s ahead. A client secret is compared by SHA-256 against every `client_secrets` hash.
- `GET` and `PATCH /app/hook/config` take the App JWT, as GHES 3.22 documents [doc, `ghes-3.22.json`, `apps/update-webhook-config-for-app`], and read and write the record's `webhook` and `webhook_secret`. The edge wraps a new secret through `graft-ops` (`POST /wrap`), the path repository hook secrets take, and commits `AuthzOp::SetAppHook` on the App owner's `Authz` chain. `decide` patches the current record, so a hook change never undoes a key or permission change. App deliveries are JSON and verify TLS, because `AppRecord` holds no content type and no `insecure_ssl`, so a body asking for `form` or `insecure_ssl` 1 is 422 [inference: GitHub's App settings offer no content type].
- An issue command under an installation token carries its claims, and `decide` authorizes it against the installation's current row: a permission the token lacks on a repository it reaches answers 403 "Resource not accessible by integration", and a private repository it does not reach 404, as GitHub documents [doc, docs.github.com, "Troubleshooting the REST API"]. GHES 3.22's description lists no 403 for `POST /repos/{owner}/{repo}/labels`, so its status there is [unverified] (`decisions/OPEN-QUESTIONS.md`, F56). An App cannot merge, because `Merged` names a user.
- `DELETE /installation/token` commits `JtiRevoked` under the token itself, and only that token or `graft-ops` may; a second delete answers 204, as GitHub does for a revoked token [inference].
- Each job's `GITHUB_TOKEN` `jti` is derived from the job and its attempt, so nothing stores it. The acquire entry that hands a runner the token marks the job issued, and `RunOwner` denies a marked job's `jti` when the job ends by any path: finished, cancelled (which a repository's deletion does to its runs), or its lease expired because the runner vanished. The deny commits before `RunOwner`'s cursor passes the entry, so a crash repeats it, and lives `JOB_TOKEN_MAX` past the end ("Actions", `GITHUB_TOKEN`).
- A job's `GITHUB_TOKEN` is an installation token of the install-owned Actions App (`ACTIONS_APP`) on the run's owner. That installation's id is the owner's id negated, which `Ids` never assigns, so it collides with no real installation. It has no `Names` route and the App no `AppRecord`, so no App JWT mints for it, no webhook names it, and no GHES 3.22 listing shows it; the edge serves no installation-listing route [inference: GHES lists `github-actions` under no installation route]. `Install` of it reads no dep, and the first `acquirejob` on an owner commits it (`decisions/DECISIONS.md`, "`gh-token`").
- An installation token, a job's `GITHUB_TOKEN` among them, opens an issue with `POST /repos/{o}/{r}/issues` under `issues: write` and sets a commit status under `statuses: write`, as GHES 3.22 grants those permissions [doc: GHES 3.22, "Permissions required for GitHub Apps"]; either without its permission answers 403 "Resource not accessible by integration". The issue's author, shown as `user`, and a status's creator are both the App's bot account, whose `AccountId` is the App's id negated, which no account `Ids` assigns takes, and which renders as GitHub's bot `simple-user`: `login` `{slug}[bot]` (`github-actions[bot]` for `ACTIONS_APP`), `id` the App's, `type` `Bot`, a `BOT_` node id, and `html_url` `/apps/{slug}` [measured: `api.github.com/users/github-actions%5Bbot%5D`, 2026-11-26]. Both ride repository format 32.29, which a member refuses until its release reads it, so neither commits on a release that cannot render or check it (`decisions/DECISIONS.md`, "`app-bot`"). An installation token's release create, asset upload and pull-request review comment are its App's bot account's too, in repository format 32.38; one committed before 32.38 keeps no author (F160).
- A comment on an issue or a pull request's conversation through `POST /repos/{o}/{r}/issues/{n}/comments` commits `addComment`'s `Comment` and answers 201 with the pinned `issue-comment` and `Location`. It needs `issues: write` of an installation token, or `pull_requests: write` on a pull request, and an installation token's comment is its App's bot account's, as its issue is. It rides repository format 32.32, which a member refuses until its release reads it, and the edge serves it only once `FormatsEnable` enabled 32.32 (`decisions/DECISIONS.md`, "`issue-routes`").
- An issue's title or its body alone through `PATCH /repos/{o}/{r}/issues/{n}` commits one title or body `Change` and answers 200 with the issue after the entry. A body that names more than one field, or `state`, is GHES's all-or-nothing update, which a later repository format builds as one command (M4-WP4); until then it answers as before. The edge serves the single-field edit only once `FormatsEnable` enabled 32.33, whose entry may pause the issue's Graftyard-run tasks (`decisions/DECISIONS.md`, "`issue-edit`").
- The REST issue reads serve what the fold records: an item's labels (`issues/{n}/labels`), the repository's conversation comments (`issues/comments`, ascending id, or by `sort` with `direction` and `since`) and one by id, a merged pull request's `merged` event (`issues/{n}/events`, `issues/events` newest first, `issues/events/{id}`), and an item's timeline of `commented`, `reviewed` and `merged`. The fold keeps no history of label, assignee, title, lock or state changes, nor who closed an item, so no other event kind is served (`decisions/DECISIONS.md`, "`issue-reads`"; `decisions/OPEN-QUESTIONS.md`, F137).
- A REST issue `PATCH` that sets more than one of title, body, state, labels and assignees is one command, `IssueOp::Edit`, whose parts are each decided against the same fold and which commits whole or not at all; a label set from a caller below triage is dropped, as GHES drops it. A comment's `PATCH` answers 200 with the comment and its `DELETE` 204; a lock's `PUT` and `DELETE` answer 204, and a lock that names no reason is `LockReason::Unspecified`. The edits and the lock ride repository format 32.35, which the edge serves only once `FormatsEnable` enabled it (`decisions/DECISIONS.md`, "`issue-writes`").
- One label by name: `GET /repos/{o}/{r}/labels/{name}` and `DELETE` match the name case-insensitively and percent-decoded; `PATCH` is a `DefineLabel` of the label's id with the body's `new_name`, `color` and `description`, each kept from the row when the body leaves it out, and answers 200 with the label, a taken `new_name` 422 `already_exists`. The update rides repository format 32.36, which the edge serves only once `FormatsEnable` enabled it. A refused delete's `documentation_url` names the route's own page (`decisions/DECISIONS.md`, "`label-routes`").
- Milestones: `GET`/`POST /repos/{o}/{r}/milestones`, `GET`/`PATCH`/`DELETE milestones/{n}` and `GET milestones/{n}/labels` read and write a repository's milestones, numbered from 1 and never reused. An item's milestone is its own metadata row, and `open_issues` and `closed_issues` read an index that moves in the entry of every state change. An issue `PATCH` or create that names `milestone` sets it in the same command, all or nothing. GraphQL's `Issue.milestone`, `Repository.milestone(number:)` and `Repository.milestones(states:, first:, after:)` read the same rows, and `milestoneId` on `createIssue`, `updateIssue` and `updatePullRequest` sets an item's milestone in the command its other fields plan. An installation token's milestone write needs `issues` or `pull_requests` write [doc: GHES 3.22, "Permissions required for GitHub Apps"]. Every milestone write rides repository format 32.37, and the edge serves every milestone route and GraphQL field, reads included, only once `FormatsEnable` enabled it (`decisions/DECISIONS.md`, "`milestones`").
- A new verifying key is published at least one token lifetime before it signs. The old one retires at the switch plus `SIGNING_KEY_CACHE`, `JOB_TOKEN_MAX` (the longest token lifetime), and `CLOCK_SKEW`, because an isolate that cached it may sign with it for up to `SIGNING_KEY_CACHE` after the switch [measured in memory, `tests/m3/results/m3-wp4.md`, rotation].
- `design/DESIGN.md` signs every installation token in `graft-ops` ("Shape", Identity, and "Install operations").

**SSO** attaches to orgs and enterprises, with SCIM provisioning at T1. The SAML or OIDC endpoint appends an `Sso` entry to the member's `Identity` chain and records the org in the token's or the session's `sso_orgs`. `authorize` checks the principal's `sso_orgs` when the owner's `Authz` policy enforces SSO. Break-glass owners are local accounts with hardware keys and no IdP dependency (`research/uptime.md` implication 25).

**Instance sign-in in installs.** An install chooses built-in accounts, SAML, or OIDC at launch, with LDAP at T1 (`InstanceAuth`). The choice is an `AuthzEvent::InstanceAuth` entry on the install's own `Authz` chain, the account that `Genesis` names, and only a `SiteAdmin` writes it. A `SiteAdmin` actor bypasses org and repository permissions, and every bypass is audited in the same entry as the action. A site admin is an admin of the install account's org, read fresh from the install's `Authz` chain as a dependency of each command it signs. On a repository the bypass needs an unlock first: an audited `SiteAdminCmd` that names a reason and lapses within 2 hours [guess] (`decisions/OPEN-QUESTIONS.md`, F234), it lets them read through the API and fetch with git, and each issue write under it appends `RepoEvent::SiteAdmin { Bypass }` naming the admin and the reason in the same entry (repository format 32.46). A push never bypasses. A site admin who has not unlocked the repository is the plain user they are, and a non-admin who asks is answered 404. The staff console in `web/` (`/stafftools`) is served behind Cloudflare Access, and the edge's `/api/graftyard/v1/admin/*` routes behind it check the site admin again (`decisions/DECISIONS.md`, "`site-admin`"). `graftyard admin bootstrap` creates the first site admin with a one-time sign-in link that lives 15 minutes [guess]. The link is a `SignInLink` code row on a `Tokens` shard. `design/DESIGN.md`, "Install operations", says who mints it.

**Instance SAML** (M7-WP14, not built). It is GHES 3.22's service-provider profile, on an install's host only: GHES 3.22 documents no org-level SAML, which is GHEC's [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-iam/iam-configuration-reference/saml-configuration-reference; https://docs.github.com/en/enterprise-cloud@latest/admin/managing-iam/iam-configuration-reference/saml-configuration-reference]. `GET /saml/metadata` serves the SP metadata (entity ID `https://HOST`, ACS `https://HOST/saml/consume`, HTTP-POST). `GET /sso` redirects to `sso_url` with a deflated, unsigned `AuthnRequest` whose ID is `_` and the hex SHA-256 of a drawn `RelayState`, which rides in an HttpOnly, Secure, `SameSite=None` cookie scoped to the ACS, as OIDC's `state` does. `POST /saml/consume` takes a response only when that cookie names its `RelayState` and its `InResponseTo` is that request's ID; an unsolicited response gets a new `AuthnRequest`, GHES's default with IdP-initiated SSO off [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-iam/using-saml-for-enterprise-iam/configuring-saml-single-sign-on-for-your-enterprise]. The verifier is Graftyard's own (`graftyard_identity::saml`, on `roxmltree` and the `rsa` crate the edge already verifies JWTs with): it refuses a response over 256 KB [guess], a DTD, a comment, a processing instruction, an `EncryptedAssertion`, a repeated `ID`, and any `Assertion` but one child of the `Response`. It needs at least one signature, each the direct child of the `Assertion` or the `Response`, with one SHA-256 `Reference` to that element's `ID`, exactly the enveloped-signature and exclusive c14n transforms, and RSA-SHA256 under `certificate`, whose expiry it does not enforce, as GHES does not; it reads every field from the element a verified signature covers, never by a second search, so a wrapped copy is never read, and refuses a `NameID` that is not one text node. It checks `Issuer`, `Audience` `https://HOST`, `Recipient` the ACS, `Destination` when the `Response` is signed, `NotBefore` and `NotOnOrAfter` within 60 s of skew [guess], and refuses a bearer `NotOnOrAfter` more than `SAML_ASSERTION_MAX` (1 h [guess]) ahead [doc: https://docs.oasis-open.org/security/saml/v2.0/saml-profiles-2.0-os.pdf, 4.1.4.3]. The login is `Login::from_idp` of the first of GHES's identifiers present, in GHES's order: the attribute `username_attribute` names (by `Name` or `FriendlyName`), the `http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name` attribute, the `.../claims/emailaddress` attribute, then the `NameID`, which is required even when another is present [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-iam/iam-configuration-reference/username-considerations-for-external-authentication]. An imported user so signs in to the login GHES made from the same assertion (`rest:migrations`; test `a_saml_identity_maps_to_the_login_ghes_made_from_it`). The edge then commits `PutCode { kind: SamlAssertion }` (Tokens 0x11.7) for the hash of the issuer and the assertion ID, living `SAML_ASSERTION_MAX` plus the skew, so a replay is refused `Exists` with no new store [doc: same PDF, 4.1.4.5], and then `SamlSignIn` (Identity 0x14.10) on the account's `Identity` chain. Its `decide` applies `SignIn`'s rule, and on the account's first SAML sign-in binds it to the hash of the `NameID` and its format with `SsoEvent::Linked` under the install's `OrgId`; a later different subject is refused `OtherSubject`, GHES's "Another user already owns the account", which also keeps out a second identity that normalizes to a held login [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-iam/using-saml-for-enterprise-iam/troubleshooting-saml-authentication]. A login no account holds is signed up first through `ClaimLogin`, GHES's just-in-time provisioning [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-iam/understanding-iam-for-enterprises/about-saml-for-enterprise-iam], and a login an org holds is refused 403. The ACS is a cross-site POST, so it answers 200 with a page that navigates within the host, where the `SameSite=Strict` session cookie it set is sent. A new IdP certificate is a new `SetInstanceAuth`, one certificate at a time as in GHES, and the admin route's `GET` answers its SHA-256 fingerprint. The edge calls no IdP, so an IdP outage stops only new SAML sign-ins, and `graftyard admin bootstrap`'s link still signs a site admin in. Not in the first cut: encrypted assertions, signed `AuthnRequest`s, IdP-initiated SSO, the `administrator`, `emails`, `public_keys`, and `gpg_keys` attributes, and `SessionNotOnOrAfter` (`decisions/OPEN-QUESTIONS.md`, F325).

**OAuth.** Authorization code and device flow run on the bare host at `/login/oauth/*` and `/login/device/code`. First-party apps are seeded once with GHES-era callbacks: `http://localhost/` for gh and GCM, `http://127.0.0.1/` also accepted, and `x-github-desktop-auth://` for Desktop [unverified exact path]. They are public clients, so their embedded secrets are accepted and ignored (`research/clients.md#44`-`#47`). Every other client is an `OAuthAppRecord` or an `AppRecord`, found through its client id's `Names` route, and its secret is checked against `client_secrets`. The pages where a person enters a user code (`/login/device`) or approves an authorization (`/login/oauth/authorize`) are the web app's. With no session they sign the person in first (`/login?return_to=`), and they authorize under the web session, never a PAT (`decisions/DECISIONS.md`, "`second-factors`"). Device codes, user codes, and authorization codes are TTL rows on `Tokens` shards keyed by the code's hash (`design/DESIGN.md`, "Shape", Identity). A device code expires after 900 s and an authorization code after 10 minutes, as on GitHub [unverified for GHES 3.22]. An exchange marks the code used before it stores the new token's hash, so one code never yields two tokens. An edge that dies between the two commits leaves a spent code and no token, which is the failed second commit `design/DESIGN.md` describes: nothing is stored, so `Audit` has nothing to finish, and the client's next poll or exchange is refused and it starts again [inference: `crates/identity`, `TokensOp::UseCode`; BF-33 kills the code shard's leader mid-flow].

## Issues and pull requests

```rust
pub struct IssueNumber(u32);
pub enum IssueKind { Issue, PullRequest }
pub struct HeadSpec { pub repo: RepoId, pub branch: RefName }   // same network as the base repository
pub enum PrState { Open { draft: bool }, Closed { at: Timestamp, final_head: ObjectId },
                   Merged { at: Timestamp, by: UserId, merge_commit: ObjectId, final_head: ObjectId } }
/// Keyed by the SHA pair, so a stale result is visibly stale instead of needing invalidation.
pub struct Mergeability { pub base: ObjectId, pub head: ObjectId, pub result: MergeabilityResult }
pub enum MergeabilityResult { Clean { merge: ObjectId }, Conflict { paths: SmallVec<[Box<str>; 4]> } }
pub enum MergeMethod { Merge, Squash, Rebase }
/// Produced by the git cache. The tree-diff check has already passed when this exists (research/uptime.md#49).
/// `up_to_date` says whether `head` contains `base_old`, which a `strict` rule needs and the fold cannot see [inference].
pub struct MergePlan { pub base_old: ObjectId, pub head: ObjectId, pub commit: ObjectId, pub pack: DurablePack, pub method: MergeMethod,
                       pub up_to_date: bool, pub verified: TreeDiffDigest, pub engine: EngineVersion }
/// impl Command. `decide` reads only the core tier, where review verdicts live, but the entry is tagged with both tiers
/// because `Merged` touches both. `credential()` comes from `actor.credential`.
pub struct Merge { pub n: IssueNumber, pub plan: MergePlan, pub expected_head: Option<ObjectId>, pub actor: Principal }
/// Pure. Reads the rule, `RequiredCheck`, and review-verdict rows from the core tier. A rule whose data the core tier
/// does not hold yet refuses every merge: `code_owners` (no `CODEOWNERS` read), `last_push` (no last pusher recorded),
/// and `signatures` (no signature check) [inference: refusing is the safe default; `crates/git/src/merge.rs`].
pub fn check_protection(rule: &BranchRule, pr: &PrView, required: &[RequiredCheckView], reviews: &[ReviewView]) -> Result<(), RuleViolation>;
pub enum MergeError { HeadModified, BaseModified, Protection(RuleViolation), NotOpen, Store(StoreError) }
// Every variant but Store renders GitHub's text and is never retried into success.
/// Graft 1, bounded. Commits a `CheckRun` entry. When a rule requires (name, app) and the fresh core tier shows the SHA
/// as the head of an open pull request, a merge-queue ref, or a protected branch tip, the same entry carries a
/// `RequiredCheck` keyed by (run, version), so a repeat changes nothing. `record_status` does the same for a `Status`.
pub async fn record_check(repo: RepoId, run: CheckRunUpdate, arrived: Instant) -> Result<(), CheckError>;
pub async fn record_status(repo: RepoId, status: StatusUpdate, arrived: Instant) -> Result<(), CheckError>;

// Stored formats of the `RepoEvent` payloads in "Event types". Each follows "Record formats and the two-release rule".
/// `Refused` stores each ref as its name and a fixed reason byte (Stale 0, NonFastForward 1, Hidden 2, TooManyRefs 3,
/// Atomic 4, NameConflict 5, AtomicTransaction 6, `crates/git`'s `reason_tag`), so reordering `RejectReason` changes
/// no digest. `Protected` needs a byte when M2 adds rules. Adding `Refused` left `Refs`'s bytes unchanged.
/// Captured at `IssueOpened`, and inside `PrCapture` at `PrOpened`. A title is at most 256 characters and a body at
/// most 65,536 [unverified GitHub limits].
pub struct IssueCapture { pub id: DbId, pub author: Actor, pub title: Box<str>, pub body: Box<str>,
                          pub labels: SmallVec<[LabelId; 4]>, pub assignees: SmallVec<[AccountId; 2]> }
/// Metadata tier, plus Core for any `State` or `Draft` change, since `tier_of` sees the event and not the fold.
/// `State` reopens a closed pull request; closing one is `PrClosed`.
pub enum IssueChange { Title(Box<str>), Body(Box<str>), State { open: bool, reason: Option<StateReason> },
                       Draft(bool), Locked(Option<LockReason>) }
pub enum StateReason { Completed, NotPlanned, Reopened }
pub struct CommentId(DbId);
/// Metadata tier. Issue, review, and commit comments, with bodies of at most 65,536 characters [unverified]. A review's
/// comments ride in the entry of its `ReviewEvent`. `Resolved` also updates the core count of unresolved threads per
/// pull request, which `check_protection` reads when a rule requires conversation resolution, as GHES's "Require
/// conversation resolution before merging" does, and merges read only Core. `Resolved` names only the thread, so a
/// thread's first review comment (`Created` on a review with no `reply_to`), which opens it unresolved and maps it to
/// its pull request, and every `Deleted`, which does not say whether it named a thread, also touch Core. So those three
/// `Comment` events touch both tiers (M2-WP2, `crates/git/src/tiers.rs`). A review comment made outside a review (REST
/// `POST /pulls/{n}/comments`, a reply too) is, as on GHES, a single-comment review's: `decide` adds a COMMENTED review
/// with no body on the comment's commit to the same entry, after the comment, and the comment names it. From repository
/// format 32.22 it is a `SingleComment`, so every such commenter gets one and an APPROVED or CHANGES_REQUESTED verdict
/// stays, as GHES keeps it. Before 32.22 it is a `Submitted`, which replaces a verdict, so a commenter who holds one
/// gets no review.
pub enum CommentEvent {
    Created { id: CommentId, on: CommentTarget, author: Actor, body: Box<str>, reply_to: Option<CommentId> },
    Edited { id: CommentId, body: Box<str>, actor: Actor }, Deleted { id: CommentId, actor: Actor },
    Resolved { thread: CommentId, resolved: bool, actor: Actor } }
pub enum CommentTarget { Issue(IssueNumber), Review { n: IssueNumber, review: Option<ReviewId>, at: LineAnchor },
                         Commit { sha: ObjectId, at: Option<LineAnchor> } }
/// Where a review comment was written. Reads re-anchor it lazily against the current head.
pub struct LineAnchor { pub commit: ObjectId, pub path: Box<str>, pub line: u32, pub start_line: Option<u32>,
                        pub side: DiffSide }
pub enum DiffSide { Left, Right }
pub struct ReviewId(DbId);
/// `Submitted` touches both tiers: the core `review_verdict` row keeps (reviewer, state, commit), and the metadata
/// tier keeps the body. `Dismissed` touches both tiers, because it removes the core `review_verdict`. A `Pending`
/// review is visible only to its author and is never a verdict. `SingleComment` (format 32.22) is a review comment's
/// COMMENTED single-comment review with no body: both tiers, like `Submitted`, but it writes the core `review_verdict`
/// only when the reviewer has none or a COMMENTED one, so it never replaces an APPROVED or CHANGES_REQUESTED verdict.
pub enum ReviewEvent {
    Submitted { id: ReviewId, n: IssueNumber, reviewer: Actor, state: ReviewState, commit: ObjectId, body: Box<str> },
    Dismissed { id: ReviewId, message: Box<str>, actor: Actor },
    Requested { n: IssueNumber, reviewers: SmallVec<[Grantee; 2]>, removed: bool, actor: Actor },
    SingleComment { id: ReviewId, n: IssueNumber, reviewer: Actor, commit: ObjectId } }
pub enum ReviewState { Pending, Approved, ChangesRequested, Commented }
/// A name is at most 50 characters [unverified] and compares case-insensitively within a repository.
pub struct LabelId(DbId); pub struct LabelName(Box<str>);
/// Metadata tier. `Defined` creates a label or renames and edits it by id.
pub enum LabelEvent {
    Defined { id: LabelId, name: LabelName, color: [u8; 3], description: Option<Box<str>> /* <= 100 chars */ },
    Deleted { id: LabelId },
    Applied { n: IssueNumber, add: SmallVec<[LabelId; 4]>, remove: SmallVec<[LabelId; 4]>, actor: Actor } }
/// Core tier, `Rule` entries, in the shape of GitHub's branch protection API. `pattern` matches branch names as
/// GitHub's fnmatch patterns do. A repository ruleset's branch rules compile to the same struct, and an org ruleset is
/// an `OrgPolicy` row on `Authz`. `protection: None` deletes the rule.
pub struct BranchRule { pub id: DbId, pub pattern: Box<str>, pub protection: Option<Protection> }
pub struct Protection { pub checks: Option<RequiredChecks>, pub reviews: Option<RequiredReviews>,
                        pub push: Option<SmallVec<[Pusher; 4]>> /* who may push; None is anyone with write */,
                        pub enforce_admins: bool, pub linear_history: bool, pub force_pushes: bool, pub deletions: bool,
                        pub block_creations: bool, pub conversation_resolution: bool, pub lock_branch: bool,
                        pub signatures: bool, pub merge_queue: Option<MergeQueueSettings> }
/// `strict` requires the head to contain the base tip. `app: None` accepts any source that reports the name.
/// Success, Neutral, and Skipped satisfy a required check, as on GitHub [unverified for GHES 3.22].
pub struct RequiredChecks { pub strict: bool, pub checks: SmallVec<[(Box<str>, Option<AppId>); 4]> }
pub struct RequiredReviews { pub count: u8 /* 0..=6 */, pub dismiss_stale: bool, pub code_owners: bool,
                             pub last_push: bool, pub dismissers: SmallVec<[Pusher; 2]>, pub bypass: SmallVec<[Pusher; 2]> }
pub enum Pusher { User(UserId), Team(TeamId), App(AppId) }
/// The `merge_queue` rule's parameters (https://docs.github.com/en/enterprise-server@3.22/rest/repos/rules):
/// `check_response_timeout_minutes`, `grouping_strategy`, `max_entries_to_build`, `min_entries_to_merge`,
/// `max_entries_to_merge`, `min_entries_to_merge_wait_minutes`, and `merge_method`.
pub struct MergeQueueSettings { pub check_timeout_minutes: u16, pub grouping: Grouping, pub max_build: u8,
                                pub min_merge: u8, pub max_merge: u8, pub min_wait_minutes: u16, pub method: MergeMethod }
pub enum Grouping { AllGreen, HeadGreen }
/// Core tier, and Metadata keeps `check_retention_days`, which its pruning reads. Every `Settings` entry carries the
/// whole record. `owner` and `enterprise` change only by a transfer or an
/// enterprise change ("Multi-chain operations"), and `Command::deps` reads them.
pub struct RepoSettings { pub owner: AccountId, pub enterprise: Option<AccountId>, pub visibility: Visibility,
                          pub default_branch: RefName, pub archived: bool, pub description: Option<Box<str>>,
                          pub homepage: Option<Url>, pub topics: SmallVec<[Box<str>; 4]>, pub has_issues: bool,
                          pub has_wiki: bool, pub has_projects: bool, pub merge_methods: SmallVec<[MergeMethod; 3]>,
                          pub delete_branch_on_merge: bool, pub allow_auto_merge: bool, pub allow_update_branch: bool,
                          pub check_retention_days: u16 /* 1..=400, default 90, as GHES 3.22 */ }
pub enum Visibility { Public, Private, Internal }
pub struct CheckRunId(DbId); pub struct CheckSuiteId(DbId); pub struct StatusId(DbId);
pub enum CheckStatus { Queued, InProgress, Completed, Waiting, Requested, Pending }
/// Check run and suite conclusions. An Actions job's `Conclusion` maps to the variant of the same name.
pub enum CheckConclusion { ActionRequired, Cancelled, Failure, Neutral, Success, Skipped, Stale, TimedOut,
                           StartupFailure }
/// The run's whole state after one create or update. `version` counts updates, and the highest version wins.
pub struct CheckRunUpdate { pub run: CheckRunId, pub suite: CheckSuiteId, pub app: AppId, pub head_sha: ObjectId,
                            pub name: Box<str>, pub version: u64, pub status: CheckStatus,
                            pub conclusion: Option<CheckConclusion>, pub started: Option<Timestamp>,
                            pub completed: Option<Timestamp>, pub external_id: Option<Box<str>>,
                            pub details_url: Option<Url>, pub output: Option<CheckOutput> }
/// `summary` and `text` are at most 65,535 characters [unverified]. Annotations append, at most 50 per update, as
/// GitHub's API takes them.
pub struct CheckOutput { pub title: Box<str>, pub summary: Box<str>, pub text: Option<Box<str>>,
                         pub annotations: Vec<CheckAnnotation> }
pub struct CheckAnnotation { pub path: Box<str>, pub start_line: u32, pub end_line: u32, pub level: AnnotationLevel,
                             pub message: Box<str>, pub title: Option<Box<str>> }
pub enum AnnotationLevel { Notice, Warning, Failure }
pub struct CheckSuiteUpdate { pub suite: CheckSuiteId, pub app: AppId, pub head_sha: ObjectId,
                              pub head_branch: Option<RefName>, pub version: u64, pub status: CheckStatus,
                              pub conclusion: Option<CheckConclusion> }
/// The latest status per (sha, context) is that context's state. A required one maps Success to Success, Error and
/// Failure to Failure, and Pending to `None` in its `RequiredCheck`.
pub struct StatusUpdate { pub id: StatusId, pub sha: ObjectId, pub context: Box<str>, pub state: StatusState,
                          pub target_url: Option<Url>, pub description: Option<Box<str>>, pub creator: AccountId }
pub enum StatusState { Error, Failure, Pending, Success }
/// SHA-256 of the bytes, stored under `R2Key::Blob { repo, oid }` (`design/DESIGN.md`, Shape, "Packs"). LFS objects
/// and release assets use it. GC deletes a blob RESTORE_WINDOW after the last row that names it is deleted (not built
/// yet, M2-WP4).
pub struct BlobRef { pub oid: Digest, pub bytes: u64, pub sites: SiteSet }
/// Built only when the bytes are in the buckets of two sites in two regions, each put create-only, as `DurablePack`.
pub struct DurableBlob { blob: BlobRef, _sealed: () }
pub struct RepoReleaseId(DbId); pub struct AssetId(DbId);
pub struct ReleaseRecord { pub tag: RefName, pub target: ObjectId, pub name: Box<str>, pub body: Box<str>,
                           pub draft: bool, pub prerelease: bool, pub latest: bool, pub author: Actor }
pub struct AssetRecord { pub name: Box<str>, pub label: Option<Box<str>>, pub content_type: Box<str>, pub blob: BlobRef }
/// `RepoEvent::LfsLock`, metadata tier: a lock on one path, which `git lfs lock` takes and `git lfs unlock` releases.
pub struct LockId(DbId);
pub enum LfsLockEvent { Created { id: LockId, path: Box<str>, refspec: Option<RefName>, owner: AccountId },
                        Deleted { id: LockId, actor: Actor } }
```

`design/DESIGN.md` adds `MergeQueueEntry` with the `parent_tip` rule, the `QueueEvent` variants, the `QueueOp` and `QueueMerge` commands, and the `MergeQueue` consumer ("Shape", "Merge queue"), and lazy `TestMerge` under a budget ("Shape", agent block).

**Same-repository merge.**

1. The plan reads the fresh fold: the pull request, head ref, base ref, reviews, rule, and required checks.
2. The git cache runs `merge-tree` and `commit-tree`, and checks that the result equals the base plus the pull request's own diff (`research/uptime.md#49`, implication 19).
3. `Merge::decide` re-checks on the fold it is given:
   - Head moved: `Head branch was modified. Review and try the merge again.`
   - Base moved: `Base branch was modified. Review and try the merge again.`
   - A new review, rule, or required conclusion: the protection error.
4. It emits one `Merged` entry, with head-branch deletion in `also`.

A 409 is never retried into success, because a rerun of `decide` re-runs protection (`history/arena/round4/candidate-3/DESIGN.md`, "Commit and read paths"). Each `Merged` entry records `engine` and the pre-merge base.

**Required checks are race-free and bounded** (`history/arena/round4/SYNTHESIS.md`, graft 1).

- A conclusion for a check that a branch rule requires is also a `RequiredCheck` entry on the repository chain. A merge's `decide` sees every required conclusion committed before it, and one committed after it is a check of a merged pull request.
- Commit statuses that a rule requires take the same path, so a Jenkins-style status cannot race a merge either.
- Only conclusions for SHAs that are heads of open pull requests, merge-queue refs, or protected branch tips are appended. `apply` prunes the row when the pull request closes or its head moves, or when a `Queue` event deletes the queue ref whose SHA it names unless an open pull request still has that SHA as its head, so the core tier stays small [inference for queue refs: `crates/git/src/tiers.rs`, `prune_required`]. Every check run and status is also a metadata-tier `CheckRun` or `Status` entry, which a merge reads only for a fork head ("Fork merge").
- If a rule change newly requires a check whose conclusion already exists, the merge planner appends that conclusion as a `RequiredCheck` entry before it plans, idempotent by run and version. A merge never waits on a check that already ran [inference: GitHub counts existing runs].
- Pinning check versions at plan time instead would reopen the race between a failing required check and a merge.

**Fork merge.** The head is the fork's chain, in the same network. The plan proves it fresh and pins the head SHA, and GitHub's `sha` parameter, when given, must match. The `Merged` entry goes on the base chain alone. A push to the fork between plan and commit is not merged, and the pull request closes merged at the reviewed head. That is a valid ordering of the merge before that push (`history/review/round4-judge.md`, Correctness). The base chain guards only the head it recorded at open, so `record_check` appends no `RequiredCheck` for a later fork tip. When a rule refuses for a check with no row on the pinned head, the merge's own entry appends the latest conclusion of each such check from the metadata tier's `CheckRun` and `Status` rows on that head, as `record_check` would have, and judges the rule on them. While the metadata tier loads, that merge answers 503 with `Retry-After` [measured: `crates/git/tests/fork_checks.rs`; `decisions/DECISIONS.md`, "`fork-merge-checks`"].

**Merge queue.** `Queue` events on the base chain record each enqueue, each group built with its temporary `gh-readonly-queue/*` refs, each ejection, and each landing. When a group's required checks pass on its queue refs, one `QueueMerge` entry carries a `Merged` per pull request and the base fast-forward, each tree diff verified separately, so a group lands whole or not at all. The base rule's `MergeQueueSettings` set the group sizes, the wait, and the check timeout. `design/DESIGN.md` adds that each queue entry's `parent_tip` must equal the previous entry's `group_tip`, checked in `decide`, so queue tips only fast-forward, and it names the `MergeQueue` consumer that drives the queue ("Shape", "Merge queue").

**Branch-rule changes.** A repository rule is a `Rule` entry on the same chain as pushes, so a push decided before it is refused and re-decides under it. An org ruleset is an `Authz` entry, and every push reads the owner's `Authz` chain fresh as a dependency of its `decide`.

**Pull request state never diverges from refs in any way that decides anything.**

- An open pull request's head is the head branch's ref in the fork's fresh core tier.
- A merge sets the base ref and `Merged { final_head }` in one entry.
- `refs/pull/N/head` and `refs/pull/N/merge` are derived refs. The `PrSync` consumer moves `refs/pull/N/head` within seconds in a coalesced bot `Refs` entry, ordered below user commands in the entry. As built in M2-WP5 it moves `refs/pull/N/head` in the same command as the head's `TestMerged`, so the head ref waits on the merge, `/merge` p50 2.16 s, p90 2.38 s, and since the first attempt runs in band, on nothing else; BF-24's head ref arrived within 10 s in 75 of 75 trials [measured, `tests/m2/results/m2-wp5.md`, design gap 7 and "2026-11-05"]; whether to move it first, in its own command, is open (`build/BUILD-PLAN.md`, M2-WP5). A `TestMerged` entry moves `refs/pull/N/merge` each time a lazy test merge runs.
- Issues and pull requests share one number space. An issue's number comes from the fold that `IssueOpened`'s `decide` saw, so numbering and labels commit together.
- Comments, reviews, and timeline events are entries. Review comments anchor to `(commit, path, line)` and re-anchor lazily on read.
- Comments and reactions share the chain under a per-repository cap of 50 entries a second, so a viral issue cannot starve pushes. Stars stay off the repository chain. Check runs, check suites, and statuses are metadata-tier entries that `apply` prunes after `RepoSettings.check_retention_days`.

## Folds

A fold is a SQLite database derived from one chain's entries. It is the query index for every list, filter, and sort. `design/DESIGN.md` keeps both tiers in each member's SQLite ("Shape").

```rust
/// Graft 5. Each repository chain has two folds. `Authz`, `Identity`, and network chains have only a core tier.
pub enum Tier { Core, Metadata }
/// Core: ref, rule, collaborator, deploy_key, pull_head(n, head, base, state, agent_app), review_verdict(n, reviewer, state,
/// commit), required_check(sha, name, conclusion) pruned when its pull request closes or its head moves, settings, and the
/// agent rows that `decide` reads: agent_task(session, kind, state, prefix, requester, app), lease, agent_gate, and
/// agent_policy (`design/DESIGN.md`, Shape, agent block). Metadata: issue, issue_label, issue_assignee, issue_mention, pull,
/// review bodies, comment, timeline, reaction, and the agent rows nothing gates on: a task's prompt, summary, and pr,
/// path_set, provenance, and the activity feed's ring. The entry's `tiers` tag says which tiers must decode it.
pub fn tier_of(e: &RepoEvent) -> TierSet;   // Merged, PrOpened, Settings, and Review touch both tiers; Refs and Refused only Core;
                                            // Comment only Metadata, except a thread's first review comment,
                                            // `Resolved`, and `Deleted`, which touch both
/// The only writer. Refuses an entry whose index is not applied + 1 or whose `prev` digest is wrong. A tier applies the
/// events it owns and advances `applied` past every entry, so both tiers check the same digest chain.
pub fn apply(fold: &mut Fold, e: &LogEntry) -> Result<(), FoldError>;
/// A tier's `fold_digest` is SHA-256 of the tier, `applied`, the term and digest of entry `applied`, and the sum mod
/// 2^256 of SHA-256 over each row's (table, key, writing index, columns) [inference: chosen so members agree whatever
/// their row order, and `apply` keeps it with one subtract and one add per write; `crates/fold`].
/// Refolds sampled chains on each release and daily, compares `fold_digest`, and alarms on any mismatch. It refolds
/// from the tier's newest committed snapshot at or below the audited index, checked against its trailer as it streams
/// and staged as pages of at most 256 KB, one SQLite row each, then applies the stored log tail with the same `apply`,
/// one entry at a time, over a view of those pages with each batch's changed rows saved beside them
/// (`refold_segment`; `decisions/DECISIONS.md`, "`refold-stream`"). It writes no tier table: each page and each
/// changed row once, both deleted at its end. Memory is a few pages and one batch. A refold from one snapshot to the next must reach the next trailer's digest, so
/// archived ranges are audited segment by segment; the first snapshot is trusted as written [measured in memory,
/// `tests/m3/results/m3-wp5.md`, F48]. The site's cron runs it in alarm batches of at most 1 MB, 20,000 rows, or 2 s,
/// and skips nothing for log size; a deep audit refolds the core tier from its oldest snapshot through the whole stored
/// log, checking each later trailer on the way. On hosted `repo:65536`, 107.7 MB of log refolded in 213 batches at a
/// peak of 64.9 MB of wasm memory, equal to all three voters [measured, `tests/m3/results/m3-wp5.md`, "2026-11-06",
/// F48]. A chain whose snapshots would take its pages past half the member's room below `SPLIT_AT` is reported, not
/// refolded (F52). A chain whose last refold matched every voter and that committed no entry
/// writing its fold since is not refolded: each voter's digests at that index are compared again, with no write and no
/// election. A tombstoned repository is neither refolded nor compared until its purge (`decisions/DECISIONS.md`,
/// "audit-moved").
pub async fn fold_audit(sample: &[ChainId]) -> Result<AuditReport, FoldError>;
```

**Two tiers keep git off the metadata path.** The source design's top flaw, found by its judge, was that every repository-scoped list, pull request page, and authorization needed one warm fold, so a giant repository's git and authorization could wait on a 2 GB load or a refold storm (`history/review/round4-judge.md`, "Most serious flaw"). Graft 5 splits the fold.

- The core tier holds what git, merges, and `authorize` read: refs, rules, collaborators, deploy keys, pull request heads, review verdicts (reviewer, state, and commit), required checks, and settings. On a repository with agents it also holds the agent rows that pushes and merges check: each `AgentTask`'s core part, live leases, `AgentGate`, and `AgentPolicy`. An `AgentApp` flag is an `Authz` row, which has only a core tier. It has one row per ref, rule, collaborator, open pull request, current verdict, open task, and live lease [inference: tens of MB for the largest repositories, measured in Milestone 0]. It loads first and alone gates fetches, pushes, merges, and authorization.
- The metadata tier holds issues, comments, review bodies, labels, and the timeline. It loads lazily the first time a list or pull request page needs it.
- A core request, a merge included, never waits for a metadata load, except a fork merge that needs a check the base chain never recorded ("Fork merge"). A metadata schema change never touches git.

**Snapshots and archive.** Each tier is snapshotted at one index, and a new reader loads the newest snapshot and then the tail. One follower, chosen by the snapshot's index, writes each snapshot as a stream of row chunks while it keeps applying entries, after a fixed number of entries or log bytes and at least daily on a day the chain commits. A member whose next entry has been archived installs the newest snapshot and the archives after it before it follows again. Entries older than 30 days move to immutable archive objects, so every fold can be rebuilt from genesis. Snapshots carry their schema, release, and fold digest. A release marked bad has its snapshots ignored, and its folds are refolded from the archive. `design/DESIGN.md` supplies the writer, the cadence, the frame format, `InstallSnapshot`, snapshot placement, the archive keys, and `LOG_MAX_BYTES` ("Shape", Packs, and "Scale").

**List endpoints.**

- The metadata tier has tables `issue(number, kind, state, author, created, updated, comments, locked)`, `issue_label`, `issue_assignee`, `issue_milestone` (an item's milestone, its own row so `issue` rows keep their digests; `decisions/DECISIONS.md`, "`milestones`"), `issue_mention`, `pull(number, head, base, draft, ...)`, `review`, and `comment`, each with indexes per GitHub filter.
- `GET /repos/{o}/{r}/issues` maps `milestone`, `state`, `assignee`, `creator`, `mentioned`, `labels` (all must match), `since`, `sort` (created, updated, comments), and `direction` to one indexed SQLite query.
- Pulls add `head`, `base`, and `sort=popularity|long-running`.
- GraphQL `filterBy` and `orderBy` use the same queries with keyset cursors.
- The metadata tier also holds SQLite FTS5 tables over issue and pull request titles, bodies, and comments (`design/DESIGN.md`, "Stack"). `apply` updates them with the other metadata tables, so repository issue and pull request search has no lag behind the fold.
- Cross-repository lists (`/issues`, `/user/repos`, notifications) come from the per-account `Inbox` and, like cross-repository search, lag by seconds, as GitHub's search does [inference] (`history/arena/round4/candidate-3/DESIGN.md`, "List endpoints").

**Derived indexes are not stored formats.** A member may keep an index derived from a tier's rows, such as the FTS5 tables or the accounts a tier names (`design/DESIGN.md`, "Follower read"), if it is not in `fold_digest` or a snapshot and every member can build it from the rows alone. One kept in memory is built from the rows after a start or an install and then moved by `apply`; it is never written, so it adds no format, needs no refold, and a member restored from a snapshot taken before the index existed builds the same one. Anything a reply depends on that cannot be built from the rows is fold state and follows the two-release rule.

**Schema change is a refold, never a migration.** No table schema exists to migrate. A fold schema change ships in a release that reads both schemas and refolds lazily per chain. The old schema's file keeps serving until the new one catches up [inference]. A core-tier schema change ships only in a release dedicated to it, because every fetch, push, merge, and authorization reads the core tier, and the core tier reads both schemas until each chain's refold is done. `design/DESIGN.md` rolls refolds one site at a time ("Downtime").

## Actions runs and jobs

```rust
pub struct RunId(DbId); pub struct JobId(DbId); pub struct RunnerId(DbId);
pub enum JobState {
    Pending { needs: SmallVec<[JobId; 4]> },
    Queued { labels: LabelSet, since: Timestamp },
    Assigned { runner: RunnerId, lease_until: Timestamp },
    InProgress { runner: RunnerId, lease_until: Timestamp },
    Completed { conclusion: Conclusion, at: Timestamp },
}
pub enum Conclusion { Success, Failure, Cancelled, Skipped, TimedOut, StartupFailure }
pub enum JobEvent { NeedsMet, NeedsFailed, Matched(RunnerId), Acquired, Renewed, Finished(Conclusion), LeaseExpired,
                    QueueExpired, Cancel }
/// Pure transition table. Each transition commits against the job's current version.
pub fn transition(s: &JobState, e: &JobEvent, now: Timestamp) -> Result<JobState, IllegalTransition>;
/// Run status is derived from job states by the run's single owner (the `RunOwner` consumer), never written by jobs.
/// `RunOwner` records each change as a status flip on the run's Actions shard (`design/DESIGN.md`, `ActionsEvent`).
pub enum RunStatus { Queued, InProgress, Completed(Conclusion) }
pub fn derive_run_status(jobs: &[JobState]) -> RunStatus;
pub struct WorkflowRun { pub id: RunId, pub repo: RepoId, pub workflow: WorkflowRef, pub head_sha: ObjectId,
                         pub trigger: (ChainId, Index), pub attempt: u16, pub concurrency: Option<ConcurrencyKey> }
/// One job as run creation records it, before any state change. `needs` names jobs of the same run. `matrix` is this
/// job's row of the expanded matrix, empty for a job with no matrix. `labels` are the lowercased `runs-on` labels.
/// `environment` names the deployment environment whose secrets the job reads after approval. A job with no `needs`
/// starts `Queued`, and every other job starts `Pending`.
pub struct JobSpec { pub id: JobId, pub name: Box<str>, pub labels: LabelSet, pub needs: SmallVec<[JobId; 4]>,
                     pub matrix: SmallVec<[(Box<str>, MatrixValue); 4]>, pub environment: Option<EnvName> }
/// Who may take a job: runners registered to one repository, or to the whole owner, an org or a user. GitHub has no
/// user-level runners, so a user's `Owner` scope holds only hosted runners ("Actions", Hosted runners).
pub enum RunnerScope { Owner, Repo(RepoId) }
/// Written by registration or a JIT config. `key` verifies the runner's JWT assertions (`Credential::RunnerJwt`).
/// `hosted` marks a runner that the hosted-runner service started. An ephemeral runner's record is deleted after its job.
pub struct RunnerRecord { pub scope: RunnerScope, pub name: Box<str>, pub labels: LabelSet, pub key: RsaPublic,
                          pub ephemeral: bool, pub hosted: bool, pub version: RunnerVersion }
/// Opened by the runner's `POST {broker}/session` and closed by its `DELETE`. Both are committed entries, so any broker
/// object accepts a session that another one opened.
pub struct RunnerSessionId(Ulid);
/// Wire type, private to the Actions service. Built from job state, never stored.
struct AgentJobRequestMessage { /* plan, timeline, steps as template tokens, context data, variables, SystemVssConnection */ }
pub trait Broker {
    async fn poll(&self, session: RunnerSessionId, wait: Duration) -> Option<RunnerMessage>;
    async fn acquire(&self, runner: RunnerId, job: JobId) -> Result<AgentJobRequestMessage, AcquireError>;
    async fn renew(&self, job: JobId) -> Result<Timestamp, RenewError>;
    async fn complete(&self, job: JobId, result: JobResult) -> Result<(), CompleteError>;
    /// Hosted-runner demand, answered by the owner's `Owner`-scope broker ("Actions", Hosted runners).
    async fn demand(&self) -> HostedDemand;
}
/// Per hosted label: the queued jobs no runner holds, the runners to start, and the hosted runners to destroy.
/// `start` counts already-registered idle hosted runners against `queued` and stays under the owner's cap. Each
/// `start` entry names the owner's `Owner` scope, for a user as for an org, so one group counts every hosted runner
/// against the cap [inference, `decisions/DECISIONS.md`, "M4-WP4"]. `stale` lists hosted runners idle for 10 minutes
/// [guess] after the broker first saw them, whose job completed, or idle beyond their label's queued jobs. `runners`
/// is every registered hosted runner with its label, which the service sums against `RUNNER_VCPU_STOP_PCT`.
pub struct HostedDemand { pub labels: Vec<(Box<str>, LabelDemand)>, pub stale: Vec<RunnerId>,
                          pub runners: Vec<(RunnerId, Box<str>)> }
pub struct LabelDemand { pub queued: u32, pub oldest: Option<Timestamp>, pub start: SmallVec<[(RunnerScope, u16); 2]> }
```

Job state lives in the owner's Actions groups, which `design/DESIGN.md` defines ("Shape", `ChainId::Actions`, `ActionsEvent`, and `actions_shard`, and "Failure modes", `actions state`).

Invariants:

- **One runner at a time.** `Queued -> Assigned` commits against the job's version, so one runner wins. A second `acquirejob` by the runner that holds the job `InProgress` writes nothing and gets the job message again, with a fresh job token and the same lease; any other runner's gets 409. The runner retries an acquire whose answer it lost and drops the job on a 404, 409, or 422 [doc: actions/runner v2.338.2, `RunServer.GetJobMessageAsync` and `Runner.cs`], so a 409 to its own retry left the job to fail at its lease end [measured: BF-54 run 2, job 1185331; that the answer was lost is an inference, F77].
- **Leases.** A lease that expires, with no `renewjob` for 10 minutes, moves the job to `Completed { Failure }` with GitHub's infrastructure-failure category, or back to `Queued` if it was never acquired. A lease is extended only by a recorded stall of at least `EXTEND_MIN` (`design/DESIGN.md`, `ExtendLeases`), by the same rule as path leases, never by idle time, so a dead runner's job fails at its lease end.
- **Few writes per job.** A job writes only on state changes, and the lease is rewritten only when less than 5 minutes remain. A 2-hour job writes it about 24 times, not 120.
- **Idempotent run creation.** A run is created at most once per `(chain, index, workflow path)`, and a `merge_group` run once per queue ref as well, since one `GroupBuilt` entry builds several, and a `pull_request` run once per `refs/pull/N/merge` as well, since one entry moves several pull requests' heads (`decisions/DECISIONS.md`, "`pr-trigger`") (`decisions/DECISIONS.md`, "M4-WP3: BF-37's merge queue setting and `ActionsTrigger` for `merge_group`"). One `RunCreated` event carries the run and every `JobSpec`, so no reader sees a run without its jobs, and `decide` refuses a second one for the same key. A 256-job matrix at a few hundred bytes a job fits in one entry [inference]. A re-run commits `RunCreated` again with the same `RunId`, `attempt + 1`, and fresh `JobId`s for the jobs it reruns.
- **Queue limit.** A job `Queued` for 24 hours gets `QueueExpired` and completes with `Failure`, as GitHub ends a self-hosted job that waits that long [unverified: the limit and the conclusion]. The leader's lease alarm covers it, so no job waits forever.
- **Completion.** `completejob` commits `Finished` on the Actions shard. The check-run conclusion and the `RequiredCheck` entry follow on the repository chain as "Multi-chain operations", Workflow run, says, each keyed by (job, attempt).
- **Needs.** The entry that completes a job also releases every `Pending` job of its run whose `needs` are now all complete: `NeedsMet` when all succeeded, otherwise `NeedsFailed`, which skips the job, and a skip releases its own dependents in the same entry, since `needs` name only earlier jobs [doc: GitHub skips a job whose need failed or was skipped]. Dispatch never waits on the repository chain (`crates/actions/src/shard.rs`, `release_needs`) [measured, `crates/actions/tests/gates.rs`].
- **Isolation.** If Actions state is impaired, job dispatch stops and merges that require checks wait. Git, other merges, and the API keep serving.

Label matching: the `RunnerBroker` of each (owner, runner scope) (`design/DESIGN.md`, Shape, Identity) keeps an in-memory table of the distinct label sets of the queued jobs that its runners may take, each with its hash and, per shard, the oldest such job. A `Repo` scope reads one shard, its repository's. An `Owner` scope reads all 16 of the owner's shards. A broker loads each shard's queued summary when it starts. After that it applies the hint that each shard's leader sends after a commit that moves a job into or out of `Queued`. Each hint carries the shard's count of such moves, and the broker reloads a shard whose hint skips a count or that sent none for 30 s [guess]. A runner's poll tests each queued set for being a subset of the runner's labels in memory, then asks the shard that holds the oldest matching job to commit `Matched(runner)` against that job's version, and only a committed match becomes the runner's message. A lost hint delays a job by at most the reload interval and never assigns it twice. An `Owner` scope's runners register on shard 0, so the other shards hold no record of them: the broker reads the runner's labels there and sends them with its match to the job's shard, and the job request names that shard, so the runner's `acquirejob` reaches it [inference: BF-55]. A match committed but whose answer was lost, with a broker or its site or with a poll the runner gave up on, is handed to its runner again on a poll more than 30 s after the match, rather than waiting out the job's lease, in either scope: one rule picks for both, over the one shard of a `Repo` scope and the 16 of an `Owner` scope [guess: the runner acquires within a second of a delivered match, measured; the `Repo` scope measured in BF-54, `decisions/OPEN-QUESTIONS.md`, F76]. An `Owner` broker matches only after it has read every shard that has a group in that poll, because a shard it could not read may hold an earlier match of the same runner, and it never matches an ephemeral runner again once it has matched it or seen it holding a job, because the runner's last poll is still held when its job ends and the record goes only at its `DELETE session` [measured: BF-55 run 1, `tests/m4/results/m4-wp3.md`]. Labels are lowercased at registration and job creation [unverified that GitHub matches labels case-insensitively]. Check suites shard 16 ways above 256 runs.

## Actions

**Workflow engine.** The server owns triggers and filters, matrix expansion, the `needs` graph, job-level `if`, concurrency groups, reusable workflows and `secrets: inherit`, environments and approvals, `GITHUB_TOKEN` minting and `permissions`, OIDC, label matching, job outputs, and retention (`research/actions-protocol.md#62`). The parser is a Rust port of the runner's MIT `GitHub.Actions.WorkflowParser`, including `MatrixBuilder`, with `workflow-v1.0.json` as data and `@actions/workflow-parser` as a differential oracle (`#59`, `#60`). The template-token and context-data JSON converters are ported byte-exact (`#19`). Triggering is a chain consumer (`ActionsTrigger`), so a run exists only if its push or pull request entry committed. The consumer reads `.github/workflows/*.yml` at the pushed SHA from the git cache. A pull request's `opened`, `synchronize`, and `reopened` (the default activity types) each start a run of every workflow whose `on:` takes `pull_request` for the base branch, at the pull request's current test merge: `head_sha` is the merge commit and `head_ref` is `refs/pull/N/merge` [doc: GitHub's "Events that trigger workflows", `pull_request`: `GITHUB_SHA` is the "Last merge commit on the `GITHUB_REF` branch" and `GITHUB_REF` is `refs/pull/PULL_REQUEST_NUMBER/merge`; https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows]. So an event whose head has already moved on still gets its run, at the merge current when the run is created. Before it reads the workflows, the consumer asks for that merge with `demand` (`MergeCause::Dispatch`, `design/DESIGN.md`, Shape, `TestMerge`). A pull request whose merge conflicts gets no run [doc: same page, "Workflows will not run on `pull_request` activity if the pull request has a merge conflict"]. Actions dispatch time, which B0-35 bounds, runs from the acknowledgment of the push or pull request entry to `RunCreated` committed on the Actions shard (`decisions/DECISIONS.md`, "`pr-trigger`"). A `push` starts a run of every workflow whose `on.push` branch, tag, and path filters take it, once per branch or tag the entry moves to a new commit, at that commit: `head_sha` is the tip pushed and `head_ref` the updated ref [doc: GHES 3.22, "Events that trigger workflows", `push`]. A `Refs` push, a pull request's merge into its base, and a release's new tag each count, with the pusher as `github.actor`. A delete starts none, and neither do tags when more than three are pushed in one entry [doc: same page], nor a head commit whose message says `[skip ci]` or a sibling marker [doc: GHES 3.22, "Skipping workflow runs"]. Path filters read the two-dot diff from the old tip, a force push included, or for a new branch from its merge base with the default branch, and pass for a new tag or more than 1,000 commits, which GitHub always runs [doc: GHES 3.22, "Workflow syntax", "Git diff comparisons"]. The run's `github.event` is the `push` payload with the pushed commits, the head commit, and `forced`, recorded beside the run, with no `added`, `removed`, or `modified` [doc: same `push` section] (`decisions/DECISIONS.md`, "`push-trigger`").

**Reusable workflows and job outputs.** A job-level `uses:` is flattened when the run is created, so a called workflow's jobs are jobs of the caller's run, named `caller / called` and `caller (leg) / called` for a matrix leg, as GHES shows them (`crates/actions/src/reusable.rs`; `decisions/DECISIONS.md`, "`reusable`"):
- **Fetch and pin.** `./.github/workflows/x.yml` is read in the calling file's repository at the calling file's commit, and `owner/repo/.github/workflows/x.yml@ref` at a full SHA, else a tag, else a branch [doc: GHES 3.22, "Reuse workflows": "If a release tag and a branch have the same name, the release tag takes precedence"]. The other repository is resolved by name on the install alone and read as an anonymous caller, as the launch service reads an action's, and the file comes from that network's git cache at the resolved commit, which the run records. So a tag moved after the run was created changes nothing the run reads. The edge's dispatch and `ActionsTrigger` read it the same way (`decisions/OPEN-QUESTIONS.md`, F132), so a push or pull request run calls another repository's workflow as a dispatched one does.
- **Limits** as GHES: four levels of workflows, the caller included, at most 20 distinct called files in one file's tree, no loop, a called file whose `on:` takes `workflow_call`, `with:` naming only declared inputs and giving every required one without a default, an explicit `secrets:` naming only declared secrets and every required one, and a nested job's permissions within its caller's [doc: GHES 3.22, "Reusing workflow configurations", Limitations and "Access and permissions for nested workflows"]. A tree that breaks one starts no run, and the dispatch answers 422 with the reason. A called job without `permissions:` takes its caller job's, and the caller's workflow `env` does not reach it [doc: same page].
- **Needs.** A called job with no `needs` of its own waits for its caller job's, and a job that needs the caller needs every called job, so `needs.<caller>` is ready only when the whole call is.
- **The plan** (format 0x15.9): a run that calls a reusable workflow or whose jobs declare `outputs:` is created with `CreateRunPlanned`, whose entry also commits `RunPlanned { run, plan }`. The plan has, per job, its key in its file, its call, and its `outputs:` token, and per call its caller's key and parent call, the called file's repository, path, ref and commit, the caller's `with:` and `secrets:` tokens or `inherit`, the called file's declared inputs and `on.workflow_call.outputs`, the caller's `needs`, and its matrix leg. A run with neither keeps the call it had, so no plan is written until a site day sets `GRAFTYARD_REUSABLE` (the trigger) or `FormatsEnable` enables 0x15.9 (the edge's dispatch).
- **Job outputs.** The job message carries the job's `outputs:` as `jobOutputs`, which the runner evaluates after the steps, skipping any value that holds a secret, and sends in `completejob` [doc: actions/runner, `JobExtension.cs`]. A planned run's job commits them with its `Finished` (`FinishWith`, event `JobOutputs`), at most 1 MB per job [doc: GHES 3.22, "Workflow syntax", `jobs.<job_id>.outputs`]. At `acquirejob` the leader builds the job's `needs` context from its needs' conclusions and committed outputs. A call's outputs are its file's `on.workflow_call.outputs`, each `value` evaluated over the `jobs` it ran, and for a matrix call the value of the last leg to complete that set one, in completion order, not matrix order [doc: "Reuse workflows", Using outputs: "the output set by the last successful completing reusable workflow of the matrix which actually sets a value"]. A `number` input given an expression's string takes its number.
- **Inputs and secrets.** A called job's `inputs` are its file's declared defaults, then its caller's `with:` evaluated over the caller job's `github`, `vars`, `needs`, `inputs`, and `matrix`, typed as declared. Its secrets are every secret its caller had with `secrets: inherit`, each mapped one evaluated over those with an explicit `secrets:`, and none otherwise, so in A > B > C, C gets only what B passed it [doc: "Reuse workflows", Passing secrets to nested workflows]. The edge still opens the run's repository's and the job's environment's secrets, and the leader passes the job only its call's share.

**Runner protocol.** Graftyard returns `use_v2_flow: true` and implements runner admin registration, the broker, the run service, the launch service, and the results service (`research/actions-protocol.md#5`, `#6`, `#12`, `#16`, `#17`, `#22`).

- The legacy distributedtask family is frozen and needs the VSS location service. The broker family is where GitHub invests, and the launch service is the one place Graftyard controls which bytes run for each `uses:` (`#17`).
- Each Graftyard release pins one tested runner version. It sends `RunnerRefresh` to older runners with a download URL that the install itself serves from the actions pack's runner tarballs.
- Each release publishes the next runner floor one release ahead, with a warning to runners below it, and refuses versions below the current floor with `RunnerVersionTooOld` (`#25`).
- JIT configs always set `GitHubUrl` and `IsHostedServer=false` (`#2`).
- The job message sets `system.github.launch_endpoint` to the install's root, because the runner creates its launch client only when that variable is set and joins `/actions/build/{plan}/jobs/{job}/runnerresolve/actions` onto it as an absolute path [measured: runner 2.338.2 without it failed every `uses:` job with "Launch client is not initialized", `tests/m4/results/m4-wp3-launch.md`]. The edge answers that path only for a `POST` carrying the job's own token, so no other request's reply changes. It resolves each `owner/repo` by name on the install alone, case-insensitively, read as an anonymous caller, and each version as a full commit SHA, then a tag, then a branch. It answers an abbreviated SHA, a missing version, or a missing or unreadable repository with a 422 in the runner's error shape, and never looks outside the install. `tar_url` and `zip_url` point at the install's own codeload path for the resolved SHA, served with no redirect (`decisions/DECISIONS.md`, "M4-WP3 slice A: the launch service"; a private action repository is `decisions/OPEN-QUESTIONS.md`, F90).
- ARC scale-set endpoints (`_apis/runtime/runnerscalesets`, sessions, message queue, `acquirejobs`, `generatejitconfig`) ship at T1 against a pinned ARC range (`#30`).

**Toolkit hostname heuristics and SHA pins.** Graftyard is GHES to the toolkit, and nothing on the server can change that, because `isGhes()` reads only `GITHUB_SERVER_URL` (`research/actions-protocol.md#43`, `#44`). The T0 contract is the GHES contract: cache v1 for `actions/cache@v4+`, legacy artifacts for `upload-artifact@v3.2.2` and `download-artifact@v3`, and the runner protocol.

- Graftyard never alters the bytes of an action. The launch service resolves every `uses:` to the exact upstream bytes, from the install's `actions` mirror org. The mirror holds byte-for-byte copies of upstream tags and commits. Managed syncs it directly, and installs load it from the signed actions pack.
- For `upload-artifact@v4+`, `download-artifact@v4+`, `upload-pages-artifact`, and `deploy-pages`, the vendor publishes forks under `graftyard-actions/*`. They differ from upstream only in the `isGhes()` test, which also trusts `GRAFTYARD_ACTIONS=true`, set by every job.
- CI builds each fork release reproducibly from the upstream tag, and regenerates a signed **pin map** from upstream SHA to fork SHA for every upstream release, so the map is derived, not hand-kept. The build (`tests/m4/wp3/bf76/build-forks.sh`) changes every bundled `isGhes()` in the tag's `dist/`, the only place it exists because it is in the bundled `@actions/artifact`, and commits on the tag's commit with a fixed author, date, and message, so a fork SHA is the same wherever it is built [measured: `upload-artifact` v4.6.2 and `download-artifact` v4.3.0, `decisions/DECISIONS.md`, "`actions-artifacts`", the v4 amendment].
- Substitution is an org policy with two settings. With tag substitution on (the managed default for orgs migrating from github.com), `actions/upload-artifact@v4` resolves to `graftyard-actions/upload-artifact@v4`. SHA pins are substituted only when an org admin has approved the vendor's signed pin map, and then only for SHAs that appear in it.
- Every substitution prints one log line naming both references and both SHAs, and the job's OIDC token and run metadata record the bytes that ran.
- An unapproved SHA pin to `upload-artifact@v4+` fails exactly as it does on GHES. Its annotation links the pin-map approval page and names the fork SHA that matches the pinned upstream SHA, so a team can pin the fork directly (graft from `history/arena/candidate-2`).
  - **GHES's failure, read from source.** The launch service resolves the pin (it is in the mirror), the runner downloads it at "Set up job", and the action's own step fails: its first `@actions/artifact` call throws `GHESNotSupportedError`, whose message is "@actions/artifact v2.0.0+, upload-artifact@v4+ and download-artifact@v4+ are not currently supported on GHES." [measured from source: `upload-artifact` v4.6.2 `dist/upload/index.js`, `DefaultArtifactClient.uploadArtifact` and `errors.js`]. Upload logs a `##[warning]Artifact upload failed with error: GHESNotSupportedError: ...` line, then `core.setFailed` writes `##[error]` with the message, exit 1; download writes `##[error]Unable to download artifact(s): ` and the message (`download-artifact` v4.3.0 `dist/index.js`, the `run().catch`). The runner turns each `##[error]` into an `Issue` of type error on that step and sends it as a `failure` annotation in the step's `stepResults` on `completejob` (`Runner.Worker/ExecutionContext.cs`, `Complete`; `Sdk/RSWebApi/Contracts/IssueExtensions.cs`, `ToAnnotation`) [measured from source: runner 2.338.2]. GHES shows it on the job's check run as an annotation of level `failure` [inference: GHES 3.22 docs show workflow `error` commands as check-run annotations, "Workflow commands for GitHub Actions", Setting an error message].
  - **Graftyard's.** The same step fails with the same lines: the unapproved pin resolves to the exact upstream bytes, which on Graftyard (GHES to the toolkit) throw the same error. The shard writes each step's `failure` and `warning` annotations from `completejob` onto the job's check run, which REST `GET .../check-runs/{id}/annotations` and GraphQL `CheckRun.annotations` serve. For a step whose action is an unapproved pin that the approved map would substitute, the check run also carries one annotation of level `failure`, path `.github`, titled "Pinned action needs the Graftyard pin map": "`actions/upload-artifact@<upstream sha>` is upload-artifact v4+, which GHES does not support. Approve the pin map at `<web>/organizations/<org>/settings/actions/pin-map`, or pin `graftyard-actions/upload-artifact@<fork sha>`." The edge adds it at `completejob`, from the step's own `action_name` and `ref` in `stepResults` and the org's policy and maps as it reads them then, so the launch service stays a read and a job's annotations commit once, in the entry of its `Finished` [inference: GHES itself names no fork, so this line is Graftyard's addition to the same failure, as this section's first sentence requires].
  - **Storing them.** The edge maps each `stepResults[].annotations` entry, and `completejob`'s job-level `annotations`, to a check-run annotation: the runner's `level` as `notice`, `warning`, or `failure`; its `path`, `.github` when it names none; its `startLine` and `endLine`, 1 when 0, as the Checks API's lines start at 1; its `title` up to 255 characters [doc: "REST API endpoints for check runs", Update a check run, `title` "The maximum size is 255 characters"]. A job keeps at most 50 of them [doc: `actions/toolkit` `docs/problem-matchers.md`, "50 annotations per job"] and at most 8 KB of their messages and titles [guess: the shard's fold is one blob of at most 8 MB, and a job's rows stay in it as its outputs do], the Graftyard annotation first, then the steps' in order, and the rest are dropped. The shard commits them as `ActionsEvent::JobAnnotations` in the entry of the job's `Finished` (`ActionsOp::FinishAnnotated`, format 0x15.10), and `RunOwner` writes them as the completed check run's `output`, with a null title and summary as an Actions job's check run has them.
  - **The substitution log line.** The edge logs one line per substituted `uses:` naming both references and both SHAs; the job log shows the runner's own "Download action repository '<as written>' (SHA:<fork sha>)". A server-side line in the job log needs a runner protocol the runner does not have [measured from source: runner 2.338.2, `ActionManager.cs`, the download line is the only line it prints per action].
- **The pin map.** A JSON document `{"version": 1, "pins": [{"upstream": "actions/upload-artifact", "upstream_sha", "fork": "graftyard-actions/upload-artifact", "fork_sha", "tag"}]}` and its Ed25519 signature by the `Keys.release` key, the vendor's release key that "signs only releases, action packs, and pin maps" below (Keys), never by `Keys.vendor`, the vendor's intent key, which a self-hosted install has as `None`. Its digest is the SHA-256 of the document's bytes.
- **The org policy.** `ActionsSubstitution { tags: bool, pin_map: Option<Digest> }` on the org's `Authz` chain, written by an org admin (format 0x12.15). `tags` is off until set (the managed default sets it on for migrating orgs). `pin_map` names the one approved document. The edge holds the document under `actions/pin-maps/<digest>` in the install's home bucket, verified against `Keys.release` before it is stored and again before it is used, so a changed object resolves nothing. A site admin uploads the vendor's map with its signature (`PUT /api/graftyard/v1/actions/pin-map`), which also makes it the install's current map, `actions/pin-maps/current`: the map whose fork SHA an unapproved pin's annotation names. An org admin approves a digest the install holds and verifies (`PUT /api/graftyard/v1/orgs/{org}/actions/substitution`, `{tags, pin_map}`). `pin_map: null` withdraws the approval, and a field left out keeps its value. The annotation path reads the install's current map whenever a step ran an action that has a fork, whatever the org's policy: with tag substitution off and no approval, the current map is the only thing that tells an unapproved pin from any other SHA [measured: BF-76 r1, check run 1972519, had only the runner's annotations while the policy read returned before the current map].
- This beat Gitea's JavaScript rewriting (`#57`), because rewriting changes the bytes behind a SHA without anyone approving it and depends on string patterns in 118 bundles.
- An install loads action packs with `graftyard actions import`, and an in-install sync job pulls new packs when the install has outbound access, as GHES's `actions-sync` does [unverified]. The pack carries an allowlist of third-party actions, and an admin can add any public action to the install's `actions` mirror [unverified that GHES's `actions-sync` allows the same].

**Hosted runners.** Managed hosted runners run unmodified `actions/runner`, one job per sandbox, destroyed after the job. A runner gets a JIT config and reaches Graftyard only through the public front, exactly like a customer's runner, so a compromised runner holds only that job's runtime token, `ghs_` token, and OIDC capability. The runner's environment has no trust into and no route to Graftyard's own accounts other than the front. `design/DESIGN.md` runs them in containers in a separate runner account, one per job, each started with the runner image of the service version that starts it, so a canary version runs its own image ("Stack" and "Deployment modes").

- The hosted-runner service learns of work only from the `Owner`-scope broker's `demand`, served at `GET /api/graftyard/v1/owners/{owner}/actions/hosted/demand`. It authenticates as the install's `graftyard-hosted-runners` App, installed on each owner that enables hosted runners with self-hosted-runner write permission.
- A `workflow_job` delivery to that App prompts a demand read, so the App subscribes to `workflow_job` and its installation also has `actions` read ("Event fan-out", App deliveries). An App delivery gets one attempt, as on GitHub, and a sweep of the App's installations every 5 minutes [guess] catches a lost one.
- For each `start` entry it registers one runner for the named scope with the hosted label at `POST /api/graftyard/v1/owners/{owner}/actions/hosted/runners`, the Graftyard form of `generate-jitconfig` that takes the runner's public key, writes the JIT config with the private key it generated, and starts a sandbox that runs the runner with that config. GHES's `generate-jitconfig` answers a config built from a key the server holds, and Graftyard's install never holds a runner's private key [inference, `decisions/DECISIONS.md`, "M4-WP4"]. A runner that exits deletes its own registration and stops its sandbox. For a runner in `stale` the service deletes the registration first (`DELETE .../hosted/runners/{id}`) and destroys the sandbox only after the install answers that the runner holds no job, so a runner matched since the demand read keeps its job. An `Owner`-scope runner takes jobs from every shard, so the install reads the hosted summary of each shard the owner's jobs can land on (`OWNER_SCOPE_SHARD` and each of the owner's repositories' `actions_shard`) before the delete and again after it commits, and refuses (422) when either read finds the runner holding a job; `decide` refuses the delete too while a job on the registration shard names the runner. A match can commit only before the second read, which sees it, or after it, and then after the delete: a runner already deleted never takes that job, which returns to the queue at its lease end and is not failed [inference: both reads are `fresh`] (`decisions/OPEN-QUESTIONS.md`, F78).
- Each owner runs at most 20 hosted runners at once [guess], unless its `OrgPolicy` sets another cap. `decide` refuses a hosted registration past the cap, so two overlapping demand reads never start more runners than the cap. A job whose labels match no hosted label waits like a job with no runner, until the queue limit.

Every value in the hosted label table is a [guess]. Hosted runners are Linux x64 only [guess: the Sandbox CPU architecture is unchecked].

| Hosted label | vCPU | Memory | Disk |
| --- | --- | --- | --- |
| `ubuntu-latest`, `ubuntu-24.04` | 2 | 8 GiB | 16 GB |
| `ubuntu-22.04` | 2 | 8 GiB | 16 GB |
| `ubuntu-24.04-4core` | 4 | 12 GiB | 20 GB |

**`GITHUB_TOKEN`.** Each job gets one at `acquirejob`, for its run's repository alone, living the job limit (360 minutes, GHES's default `timeout-minutes`) plus one lease, capped at `JOB_TOKEN_MAX` (24 h) [doc: GHES 3.22, "GITHUB_TOKEN": it "expires when the job finishes or after its effective maximum lifetime", and on a self-hosted runner, whose jobs run up to 5 days, "it can only be refreshed for up to 24 hours"]. The job-end deny ("Identity and tokens") is the real bound. Its permissions follow GHES's calculation: the default, then the workflow's `permissions:`, then the job's, any of which may grant above the default, a scope left out of a mapping being `none`, and for a pull request from a fork every write becomes read [doc: GHES 3.22, "Workflow syntax for GitHub Actions", `permissions`]. The default is GHES's restricted one, `contents` and `packages` read, because Graftyard has no repository or org `default_workflow_permissions` setting yet (`decisions/OPEN-QUESTIONS.md`, F93). The declared permissions ride the run's entry under format 0x15.5, which `FormatsEnable` enables before any leader writes one.

**Cache.** Cache v1 (`_apis/artifactcache`) at T0, and twirp `CacheService` v2 at T1 with the Azure dialect shim that accepts Put Block, Put Block List, and Put Blob and returns `x-ms-request-id` (`#35`, `#39`). The job message's `CacheServerUrl` names it, which the runner exports as `ACTIONS_CACHE_URL` (`#20`); every `@actions/cache` from 4 to 6 speaks v1 on a GHES-classified host (`#43`, `#49`). Downloads are a plain `GET` of `archiveLocation` for any host but `*.blob.core.windows.net` (`#36`; `cacheHttpClient.ts`, `downloadCache`, in 4.0.5, 4.1.0, 5.0.0 to 5.3.0 and 6.1.0 to 6.3.0), so `archiveLocation` is a Graftyard-signed edge URL, as LFS transfer hrefs are, not a presigned bucket URL (`design/DESIGN.md`, `ActionsEvent`, which wins); it still answers `Range`. Entries are scoped by repository and ref, with GitHub's restore order: the run's ref, then a `pull_request` run's base branch, then the default branch, each scope searched for the exact key, then the key as a prefix, then each restore key as a prefix, newest first [doc: GHES 3.22, "Dependency caching reference", "Cache key matching" and "Restrictions for accessing a cache"]. A run writes only its own ref's scope, and on the default branch only from `push`, `workflow_dispatch`, `repository_dispatch`, `delete`, `registry_package`, `page_build`, or `schedule` (same page, "Cache access for low-trust workflow triggers"). Eviction is LRU per repository at 10 GB, and an entry unread for 7 days is removed.

**Artifacts.** Legacy pipelines artifacts (`#40`) at T0, which `upload-artifact@v3.2.2` and `download-artifact@v3.1.0` speak through `@actions/artifact` 1.1.3 on a GHES-classified host (`#44`). They are R2 objects alone, under `actions/artifacts/<shard chain>/<repo>/<run>/` in the owner's home bucket, with no fold rows (`decisions/DECISIONS.md`, "`actions-artifacts`"):
- **Upload.** The runner's `ACTIONS_RUNTIME_URL` is the run service, so `POST run/_apis/pipelines/workflows/{run}/artifacts` creates an artifact and answers its container URL, `artifacts/<owner>/<shard>/<repo>/<run>` under the run service. Each `PUT ?itemPath=` carries one chunk of one file at its `Content-Range` (8 MiB, gzipped by the client when that shrinks it [doc: `@actions/artifact` 1.1.3, `upload-http-client.js`]) and the edge streams it to its own object through a `FixedLengthStream`. A file's first chunk starts a fresh upload of that path, and its record names the upload once that upload's chunks tile the file, so a re-upload of one path replaces it whole: the last upload to finish wins, and two uploads' chunks never mix, as v3's "file share" does [doc: upload-artifact v3.2.2 README, "Uploading to the same artifact"]. A concurrent same-path upload may answer 503, as v3 documents. `PATCH ?artifactName=` (the finalize) writes the artifact's manifest, and only an artifact with a manifest lists, so an upload whose finalize never comes never lists.
- **Download.** `GET` of the run's artifacts lists the finalized ones; `GET` of a container with an artifact's name lists its files; `GET` of a file streams the chunks its record names, in order, with the stored `content-encoding: gzip` and the bytes exactly as the client sent them.
- **Who.** Every call carries the job token. The run and its repository come from the job's row on the shard, and a container naming any other run, repository, or shard is 403.
- **Retention.** 90 days, by an R2 lifecycle rule on each site bucket's `actions/artifacts/` prefix that the install sets at setup, never a request path. A repository delete drops its artifacts with its cache ("Repository repair, tombstones, and retention").
- **REST.** `GET /repos/{owner}/{repo}/actions/artifacts`, `.../actions/runs/{run_id}/artifacts` (both with `name`, `per_page`, `page`), `.../actions/artifacts/{id}`, `.../actions/artifacts/{id}/zip`, and `DELETE .../actions/artifacts/{id}`, which `gh run download` uses. Each finalize writes the artifact's row as an R2 object beside its files, with `expires_at` its creation plus the `retention-days` the create asked for (90 without one, capped at 90), and the lists read those rows; there are no fold rows here either (`decisions/DECISIONS.md`, "`actions-artifacts`", the amendment). The zip is 302 to a run-service URL that works for one minute [doc: GHES 3.22 REST, "Download an artifact"], which streams one zip composed from the stored chunks, a gzipped file's deflate stream passed through; an expired artifact's zip is 410. A read needs read access or an App token's `actions: read`, a delete write access or `actions: write`.
- **T1.** Twirp `ArtifactService` v4 (`#37`, `#38`), which `@actions/artifact` 2.x speaks only where `isGhes()` is false, so only the `graftyard-actions` forks reach it ("Toolkit hostname heuristics and SHA pins"). Its artifacts are R2 objects under the same run prefix, with the same REST rows, so BF-75's lists, zip, and delete serve them unchanged (`decisions/DECISIONS.md`, "`actions-artifacts`", the v4 amendment):
  - **Where.** The client posts JSON to `/twirp/github.actions.results.api.v1.ArtifactService/<Method>` at the origin of `ACTIONS_RESULTS_URL` and ignores its path [measured from source: `@actions/artifact` 2.3.2 in `upload-artifact` v4.6.2 `dist/upload/index.js`, `ArtifactHttpClient.request` and `getResultsServiceUrl`], so the edge answers that path at the install's root, with the job token as the bearer. The job message names `ResultsServiceUrl`, which the runner exports as `ACTIONS_RESULTS_URL` (`#20`). The client reads its run and job from the token's `scp` claim, `Actions.Results:<run backend id>:<job backend id>` (`getBackendIdsFromToken`), so the job token carries it, naming the run's plan GUID and the job's GUID, and every call's `workflow_run_backend_id` must be the token's own run.
  - **Upload.** `CreateArtifact` refuses a name the run already finalized (409 `already_exists`, as v4's artifacts are immutable) and answers a signed upload URL: an edge URL whose 128-bit ticket in the run's repository prefix names the run, the job, the name, and a fresh upload, for the job token's life. The Azure client sends each 8 MiB buffer as Put Block (`comp=block&blockid=`) and then one Put Block List (`comp=blocklist`, `<Latest>` ids in order), never Put Blob (`#37`). Each block is its own object, streamed through a `FixedLengthStream` of its `Content-Length`; the list commits once every id it names is a staged block of that upload, as one record naming the blocks in order, and the blocks no record names are deleted after. `FinalizeArtifact` then writes the manifest and the REST row with the committed size, the client's `sha256:` hash as its digest, and the retention its `expires_at` asked for (90 days without one, capped at 90).
  - **Download.** `ListArtifacts` lists the run's unexpired rows, filtered by `name_filter` or `id_filter`. `GetSignedArtifactURL` answers BF-75's one-minute zip URL, which streams a v4 artifact's committed blocks in order, the zip the client uploaded. `DeleteArtifact` is BF-75's delete.
  - **Off** unless the edge's `GRAFTYARD_ARTIFACTS` is `1`, as the v3 routes are, and the job message names none of it unless a site day set `GRAFTYARD_ARTIFACTS_V4`, which also sets `GRAFTYARD_ACTIONS=true` in every job's environment (the job message's `environmentVariables`).

**Logs.** The results service twirp with Graftyard-signed URLs that accept `comp=appendblock` and `seal=true` (`#22`, `#23`). Blocks land as chunk objects, which are compacted per step. Live logs stream over the `FeedStreamUrl` WebSocket and `WorkflowStepsUpdate`. The job message's `FeedStreamUrl` names the job's live-log relay. The relay takes the runner's WebSocket and sends each line to every web viewer's WebSocket. It keeps only a short tail for viewers that join late and stores nothing, because the step logs already land as blobs. A viewer that finds no runner stream on its relay reads the step log blobs instead. If the relay's socket breaks, the runner reconnects or drops live output [unverified], and its uploads through the results service lose nothing. `design/DESIGN.md` places the relay (`LogRelay`).

**Secrets and variables.** `gh secret set` seals each value to the owner's public key with libsodium's `crypto_box_seal`, and Graftyard stores the sealed bytes as sent [inference from the `rest:actions` row, "secrets (sealed box)"]. Repository and environment secrets and variables are `RepoEvent::ActionsSecret` and `ActionsVariable` entries. Org secrets and variables, and the owner's key pairs, are `OrgPolicy` rows on the owner's `Authz` chain in the same formats.

```rust
/// One X25519 key pair per owner. `GET .../actions/secrets/public-key` returns the newest unretired `key_id` and
/// `public`. The private half is stored only wrapped.
pub struct SealKey { pub key_id: Box<str>, pub public: [u8; 32], pub private: Wrapped, pub created: Timestamp,
                     pub retired: Option<Timestamp> }
/// AES-256-GCM under the wrapping key slot that `slot` names (`design/DESIGN.md`, `SecretName::SecretsWrapKey`).
pub struct Wrapped { pub slot: u8, pub nonce: [u8; 12], pub ciphertext: Box<[u8]> }
/// Upper-case letters, digits, and underscores, not starting with `GITHUB_` [unverified as GitHub's exact rule].
pub struct ActionsName(Box<str>);
pub enum SecretScope { Repo, Env(EnvName), Org { visibility: SecretVisibility, repos: SmallVec<[RepoId; 4]> } }
pub enum SecretVisibility { All, Private, Selected }
/// `sealed` is the `crypto_box_seal` output the client sent, under the owner's key `key_id`.
pub struct SecretRecord { pub sealed: Box<[u8]>, pub key_id: Box<str>, pub updated: Timestamp }
pub struct VariableRecord { pub value: Box<str>, pub updated: Timestamp }
```

- **Who decrypts.** Two components decrypt to use a value. Job-message assembly at `acquirejob` opens the secrets the job may read: its repository's, its environment's once approved, and the org secrets visible to its repository. It reads them from the repository's narrow actions rows (its `settings`, secrets, and variables), not the whole tiers, which a voter sheds within a second of rebuilding its dump while the job's check runs commit; on that read 74 of 586 acquires failed while every voter asked answered within 1 s [measured: BF-54 run 2; that the voters shed it is an inference from the code and a live reproduction, `decisions/OPEN-QUESTIONS.md`, F77]. A read that still fails fails the acquire, and the runner retries it, so no job starts without its secrets. The same holds for every read the acquire makes before it commits: the job row, its run, the repository's owner, the owner's login, and its `Authz` name the job's `github.repository` and choose its secrets, and a failure of any of them answers 503 and commits nothing, never a job message with an empty repository or without its secrets; a job or run the shard does not hold answers 404. The runner retries a 503 up to 5 times, 5 to 15 s apart, then keeps polling; only 404, 409, and 422 drop the job [doc: actions/runner v2.338.2, `RunServer.GetJobMessageAsync`, `RunnerService.RetryRequest`, and `Runner.cs`]. So the job stays `Assigned`: the broker hands it to the runner again after `RESEND_AFTER`, and its lease returns it to the queue, never fails it (`decisions/OPEN-QUESTIONS.md`, F79: one acquire answered 200 with an empty repository, and the runner failed the job [measured]). A job for a pull request from a fork gets none, as on GitHub. Webhook signing unwraps a hook's secret (`HookRecord.secret`) or an App's `webhook_secret`, which is `Wrapped` bytes too, to compute the HMAC. `design/DESIGN.md` puts the wrapping key behind `graft-ops`, which also runs rotation ("Shape", `SecretName`).
- **Rotation.** A new `SealKey` is minted every 90 days [guess] and on demand. Each secret sealed to an older key is opened and resealed to the new one inside the rotation job, which returns no plaintext. Then the old key's `retired` is set, and the key is dropped once no record names it. The wrapping key has two slots. Its rotation rewraps every `Wrapped` value under the new slot, then clears the old slot.

**OIDC.** The issuer is `https://HOST/_services/token`, which in managed mode is `https://graftyard.dev/_services/token` for the whole service. The claim set and legacy `sub` format are GHES's, with the `OWNER@ID/REPO@ID` format as an opt-in (`#41`, `#42`). Private signing keys never leave the signer, and the JWKS under the issuer publishes every current and previous key epoch. As built (`crates/actions/src/oidc.rs`; `decisions/DECISIONS.md`, "`actions-oidc`"):
- **The runner's wire.** A job granted `id-token: write` gets `GenerateIdTokenUrl` in its job message's `SystemVssConnection`, `{services}run/idtoken?api-version=2.0`, and the runner exports it as `ACTIONS_ID_TOKEN_REQUEST_URL` with the job token as `ACTIONS_ID_TOKEN_REQUEST_TOKEN` [doc: actions/runner, `ScriptHandler.cs`]. A job without the grant gets neither. The toolkit appends `&audience=`, sends a `GET` with that bearer, and reads `{"value"}`. The grant is kept in the job's declared permissions (`JobTokens`), and no `GITHUB_TOKEN` carries it. Only the job's current attempt, `InProgress`, and not a fork's pull request, gets a token; otherwise 403.
- **Discovery and JWKS** take no token. The key is `ActionsOidcKey`, RSA-2048, RS256 because AWS STS takes RSA or ECDSA keys only [doc: AWS IAM, "Create an OpenID Connect (OIDC) identity provider in IAM"], `kid` its RFC 7638 thumbprint, in two slots that every site binds. Tokens are signed under the `Release` view's slot, and the JWKS lists both, so a token signed before a `Rotate` still verifies after it (`design/DESIGN.md`, "Install operations", Rotation runbook).
- **Claims** are GHES 3.22's, each value a string, with a 5-minute life (`exp` is `iat` plus 300 s) and `nbf` 600 s before `iat`, GitHub's offset, so a relying party whose clock lags the install's takes a fresh token (`decisions/OPEN-QUESTIONS.md`, F129): `iss`, `aud` (the owner's URL unless `audience` names one), `sub`, `jti`, `iat`, `nbf`, `exp`, `ref`, `ref_type`, `sha`, `repository`, `repository_id`, `repository_owner`, `repository_owner_id`, `repository_visibility`, `run_id`, `run_attempt`, `event_name`, `workflow`, `workflow_ref`, `workflow_sha`, `job_workflow_ref`, `job_workflow_sha`, `runner_environment`, `environment` for a job with one, and `enterprise` and `enterprise_id` for an org in one. `base_ref` is a `pull_request` run's target branch, its short name as GitHub's tokens carry it (`main`), from the run's `RunBase`, and empty otherwise; `head_ref` is a same-repository one's source branch, the same way, from its `RunHead` (format 0x15.7), and empty otherwise. `actor` and `actor_id` are the account that started the run (a pull request event's sender, a dispatch's admin) from its `RunActor`, and `run_number` its number among its workflow's runs in its repository from its `RunNumber` (format 0x15.8), both left out for a run with none. A repository's `sub` follows `PUT .../actions/oidc/customization/sub`: its own `include_claim_keys`, or with `use_default` false and none of its own the organization's template, each key written `key:value` in order with `repo` and `context` as GHES writes them. `runner_environment` is `github-hosted` on `graft-runners`' Sandboxes, what GHES tells relying parties of platform runners, and `self-hosted` otherwise. A called job's `job_workflow_ref` is its called file's `owner/repo/path@ref` and its `job_workflow_sha` that file's commit, from its call in the run's plan, while `workflow`, `workflow_ref`, `ref`, `actor` and `run_number` stay the caller's run's [doc: GHES 3.22, "Using OpenID Connect with reusable workflows"]; every other job names its own workflow (F118). Not built, each an open question: `base_ref`, `head_ref`, `actor` and `run_number` on an install whose sites send no 0x15.7 or 0x15.8, the immutable `sub`, and the `x5t` header (`decisions/OPEN-QUESTIONS.md`, F119 to F123).
- **The oracle** is `aws-actions/configure-aws-credentials` v6.2.0 with `sts-endpoint` and `output-env-credentials: false` against MinIO's STS, the credentials then reading a bucket [measured, `tests/m4/wp3/oidc/run.sh`]. v6.2.1 and later call `GetCallerIdentity` after the assume, which MinIO does not serve, and v6.2.0 also takes `AWS_ENDPOINT_URL_STS` [measured, same probe].

**Coping with GitHub changing the toolkit.** The runner is pinned per release. A nightly conformance job runs the newest runner, the newest major of each first-party action, and the newest `@actions/cache` and `@actions/artifact` against a canary, and opens a ticket on the first failure. Fork rebuilds and pin-map regeneration run in the same job. If GitHub merges a vendor-neutral escape, such as trusting `ACTIONS_RESULTS_URL` (toolkit issue #2439, `#51`), the forks become unnecessary and the substitution policy is retired.

## Event fan-out

Consumers read chains, never a separate outbox, so an event exists if and only if its change committed. `design/DESIGN.md` delivers events from leader cursors through Queues to consumer Workers, except `PrSync` and `MergeQueue`, whose leader runs each batch's first attempt at once, without a queue hop, and sends only re-sends through Queues ("Shape", "Dominant access patterns", and "Failure modes", `event pipeline`).

```rust
pub enum Consumer { Webhooks, ActionsTrigger, RunOwner, PrSync, MergeQueue, Notify, Search, Audit, Counts, Insights }
/// Generated from the GHES 3.22 webhook schema. Each event captures at commit every mutable field its payload needs.
/// `issue` holds the title, body, author, labels, and assignees, because a pull request is also an issue.
pub struct PrCapture { pub head_sha: ObjectId, pub base_sha: ObjectId, pub state: PrState, pub labels: Vec<LabelName>,
                       pub issue: IssueCapture, pub changes_from: Option<Changes> }
pub static SUBSCRIPTIONS: &[(EventKind, &[Consumer])] = &[/* .. */];   // only deployed consumers subscribe
/// One automatic attempt, as on GitHub; manual redelivery for 3 days (research/wire-census.md#37). Rows live in the
/// hook owner's delivery store, keyed by `guid`, and `expires` is 3 days after the last attempt.
pub struct HookDelivery { pub guid: Uuid, pub hook: HookId, pub entry: (ChainId, Index, u16), pub attempts: SmallVec<[Attempt; 4]>,
                          pub expires: Timestamp }
/// Core tier of the repository chain (`RepoEvent::Hook`). `secret` is `Wrapped` as "Actions", Secrets and variables,
/// says, and only webhook signing unwraps it. `retry` opts in to automatic retries ("Known deviations from GitHub").
pub struct HookRecord { pub url: Url, pub events: SmallVec<[EventKind; 8]>, pub content_type: HookContentType,
                        pub active: bool, pub insecure_ssl: bool, pub secret: Option<Wrapped>, pub retry: bool }
pub enum HookContentType { Json, Form }
/// Webhook attempts in flight at once per hook owner, compiled [guess].
pub const HOOK_OWNER_CONCURRENCY: u16 = 50;
/// The `Webhooks` consumer's cursor per chain. `read` passes an entry once its `HookDelivery` rows are recorded.
/// `replay_from` trails at the oldest entry with a delivery not yet finished, its one attempt or its retries.
pub struct HookCursor { pub read: Index, pub replay_from: Index }
```

- **Order.** Events reach each consumer in chain order, which is commit order. Each hook gets one chain's webhooks in chain order, so a webhook for a repository never arrives before an earlier one from the same chain to the same hook.
- **Idempotence.** Each consumer handles each event idempotently by (restore generation, chain, index, event position in the entry).
- **Delivery identity.** The `X-GitHub-Delivery` GUID derives from (restore generation, chain, index, event position, hook). A redelivery after a crash keeps its GUID, and a restore never reuses one (`research/wire-census.md#36`). The restore generation changes with each whole-install restore: it is 1 for an install from a plain genesis and, for a restored one, a hash of the new install's id, which a restore never shares with its source (`design/DESIGN.md`, "Install operations", Whole-install restore; `decisions/DECISIONS.md`, "`restore-new-install`").
- **Nothing is lost while a consumer is down.** A cursor advances only after its work is recorded, so a consumer outage of any length only delays.
- **Isolation.** Each consumer has its own cursors, so a stuck consumer holds only its own work. A handler that fails 10 times on one entry parks that chain for that consumer, and an operator command replays it. Oldest pending work and parked chains per consumer are SLO signals and deploy gates.
- **Webhooks.** The consumer renders each payload from the entry's captured fields, so a delayed `pull_request.synchronize` still shows its own head SHA. For each event it records one `HookDelivery` row per matching active hook in the hook owner's delivery store, then advances `read`. The cursor never waits on a delivery attempt. `design/DESIGN.md` makes the store a `HookSequencer` object per hook owner ("Shape", Identity).
- **App deliveries.** The same consumer records a row for each App installed on the repository's owner whose installation reaches the repository, whose `AppRecord` subscribes to the event and has a `webhook`, and whose installation has read on the event's permission (`workflow_job`: `actions`; `push`: `contents`; GHES's webhook docs [doc]). It rides the owner's store with the App id negated as its `HookId`, so order holds per (chain, App), and adds `installation` to that App's body. The attempt is signed with `webhook_secret`, the raft-codec bytes of a `Wrapped`, and carries `X-GitHub-Hook-Installation-Target-Type: integration` [inference]. A repository with no hook and no cursor starts at its applied entry when an App first reaches it, so an App never gets older history.
- **Webhook order.** The store's sequencer keeps one queue per (chain, hook) and runs at most one attempt at a time on each queue, so order holds per (chain, hook). Different hooks, and one hook's queues for different chains, move independently. A retried delivery holds its queue until it succeeds or its 3 days end.
- **Webhook attempts.** An attempt POSTs with a 10 s deadline. Each delivery gets one automatic attempt, as on GitHub (`research/wire-census.md#37`). A hook with `retry` set gets automatic retries with backoff for 3 days under the same GUID. At most `HOOK_OWNER_CONCURRENCY` attempts run at once per hook owner, picked round robin across queues. Hooks whose last attempt failed or timed out share at most half of those slots.
- **A slow hook delays only itself.** It holds one slot per queue for at most 10 s, and the owner's other hooks keep at least 25 slots. No other hook's queue and no cursor waits on it.
- **A lost store loses no delivery.** A delivery store lost with its site is rebuilt by replaying each cursor from `replay_from`. That redelivers finished deliveries in the range under their own GUIDs, which is at-least-once delivery.
- **Hook management.** The consumer queues a `ping` delivery when it reads a new `Hook` entry, and `POST .../hooks/{id}/pings` queues one with no chain entry. The deliveries list, `.../deliveries/{id}`, `.../attempts`, and manual redelivery read and write the store.
- **Other consumers.** `PrSync` holds its position as a `RepoEvent::ConsumerCursor` row in the chain's core tier, committed with the work it covers, and the other consumers that commit to the chain they read do the same [inference]. A consumer that reads one chain and writes others commits its cursor on the chain it reads, after the work, so a batch lost before its cursor runs again and re-sends only idempotent steps: `Audit` reads `Tokens` and `Names`, writes `Identity`, `Authz`, and `Names`, and keeps an `AuditCursor` on each `Tokens` and `Names` shard, moved last or once `CURSOR_STRIDE` entries have passed [measured, `tests/m3/results/m3-close.md`, "Audit, hosted"]; `Webhooks` keeps `HookCursor`. `PrSync` writes bot `Refs` entries and, after a head push, the `TestMerged` entry of the lazy test merge. `MergeQueue` builds queue groups, ejects failures, and lands groups (`design/DESIGN.md`, "Shape", "Merge queue"). `ActionsTrigger` commits each run's `RunCreated` on its Actions shard. It runs as a stream, not in rounds: each queue ref or pull request event starts as soon as its entry is applied and one of `IN_FLIGHT_MAX` (100 [guess]) slots is free, and each ends on its own, so no event waits for another's merge [measured: in rounds, which ended with their slowest event, an entry waited p50 26 s and p99 97 s for the round in flight on B0-35 m54, `tests/m4/results/m4-wp4.md`]. An event it could not finish, such as a pull request whose test merge was shed, is tried again alone `RETRY_MS` later, and its cursor stays just below the oldest entry with an event not done, queued, running, or waiting to be tried again, so a crash replays it and never skips it (`decisions/DECISIONS.md`, "`pr-trigger`" and "`trigger-stream`"). `RunOwner` records run status and writes the repository's check suites, check runs, and required checks ("Multi-chain operations", Workflow run). `Notify` fills each account's `Inbox`, pending invitations included, and `Search` feeds the search index. `Counts` writes coalesced star and watcher counts as bot entries. `Insights` is the agent layer's (`design/DESIGN.md`, agent block). `Audit` finishes multi-chain operations that nobody touched within a minute. The edge writes the `Identity` side of a new credential itself, so `Audit` appends it only when the edge died between the two commits. A consumer whose target is unreachable pauses without counting attempts.

## Record formats and the two-release rule

No stored record has a schema, index, or DDL to migrate, which removes GitHub's index, migration, and dropped-column incident classes (`research/uptime.md#44`).

Every stored format that outlives a release follows a two-release rule (graft from round 1's candidate 2). That covers entry bodies, event kinds, snapshot framing, stored webhook payloads, and every other persisted record. It also covers every message one component sends another: commands and read requests from the edge, and member-to-member calls. Those are sent by one release and read by another during every rollout.

1. Release N learns to read format k+1.
2. Release N+1 starts writing it only after the format is recorded as enabled.
3. A format is enabled only when every component that can read the chain reports a release that reads it.
4. Once a format is enabled, swap-back below the reading release is refused and pages.

A variant's wire position never changes once released. The stored encoding (postcard) numbers an enum's variants by position, so every stored or member-sent enum carries explicit wire tags, and a new variant only appends. `crates/git/tests/wire_tags.rs` and its golden file `wire_tags.golden` pin the tag, name, and sample bytes of 655 variants in 120 enums, raft's `EntryBody`, `Message`, `Deny`, and `GroupConfig` included: swapping two variants fails with the tag message, and inserting one fails it or fails to compile on exhaustive matches. A diff in the golden file is a stored-format change; `GRAFTYARD_PIN=1` regenerates it [measured, `tests/m3/results/wire-fix.md`]. When `m3-repos` put 32.13's `Created` and `Deleted` ahead of 32.14's lease events in `RepoEvent`, lease entries stored under `9fb5032` decoded as other variants and three `graft-m1` groups could not restore [measured, `tests/am1/results/am1-fix.md`] (`decisions/DECISIONS.md`, "Released wire positions are pinned, and `RepoEvent` keeps leases at 35 to 38").

Each entry carries its tier tag outside the encoded body. A release refuses an entry in a format not yet enabled, and the tag only lets the core tier apply an entry without decoding its metadata body, so the core tier never stalls on a metadata schema. CI decodes release N+1's corpus with release N and fails on any record N cannot read. A release record's `phase` (enable, retire, or none) says which step it takes ("Release registry and signing").

For messages, rule 2 means a caller sends a new command, message kind, or field only after its format is enabled, so a caller on N+1 still speaks format k to a receiver on N. A receiver that cannot decode a message changes nothing and answers a typed `Unsupported` that names its release. The edge renders it as a retryable 503 with `Retry-After`, never as a refusal of the request (`design/DESIGN.md`, "Shape", the write path).

`design/DESIGN.md` enables formats through `FormatsEnable` in the `Release` group after every site, spare canary, and registered lifeboat runs N+1, adds `verify` on followers, and wires rule 4 and `rollbackBarrier` into the `Release` group, which refuses and pages on any rollback, pointer, or `Abort` to a release that cannot read an enabled format ("Shape" and journey 7).

## Repository repair, tombstones, and retention

**Repair from the chain** (`history/arena/round4/SYNTHESIS.md`, graft 2).

- `graftyard admin repo-restore <repos> --refs <refs> --to <t>` appends one `RestoredTo { to, refs }` entry to each named repository chain, at the last index whose `at` is at or before `t`. The leader reads the targets from the chain's `ref_log` and walks their closure over the live and cruft packs before `commit`, as it reads `deps`. The command carries the targets and the pack-set index it walked, and `decide` refuses if the fold's `ref_log` disagrees, anything was missing, or a `Compacted` committed after that index, because `decide` is pure and cannot read R2 (`design/DESIGN.md`, Shape, the `Command` trait; `tests/m0/results/m0-wp8.md`).
- `apply` returns those refs to their targets at `to` and leaves every other ref and the metadata tier alone. The `Refs`-shaped difference emits `push` events.
- Any `to` within the last 35 days restores. A restore needs no downtime for other repositories.
- `graftyard admin repo-reset <repo> --to <t>` is the separate whole-fold reset. Its `ResetTo { to }` entry makes both tiers their state at `to`, by loading the newest snapshot at or below `to` and replaying to it. Entries between stay in the chain as history.
- Both start as customer-signed `Release` entries, `RepoRestore` and `RepoReset`, not intents, so the vendor cannot sign them. `design/DESIGN.md` turns each into an idempotent command keyed by the `Release` index ("Shape", Release group, and "Install operations"). In managed, a restore is a support action under the cell's customer key.
- `ref_log` keeps each ref value 35 days past its replacement as GC roots, each tier keeps a snapshot at or below every index in the window, and the vault keeps packs 35 days past GC (`design/DESIGN.md`, "Shape", Packs).

**Tombstones.**

- Deleting a repository turns its name entry `Deleted`, the commit point, then appends `Deleted { retain_until }` to its chain, 90 days by default; `Audit` appends the chain's if the edge did not ("Multi-chain operations"). Deleting an org appends `Deleted { retain_until }` to its `Authz` chain.
- Undelete is chain-local. `graftyard admin undelete` is an audited site-admin API call, not an intent. It appends `Undeleted` and restores the name entry or login before `retain_until`, and refuses 409 after it. A repository's undelete turns the owner's name entry `Live` at the next epoch with `AuthzEvent::Undeleted { repo, actor, reason }` (the commit point), then appends `LifecycleOp::Undelete`, which drops the chain's tombstone and records `RepoEvent::SiteAdmin { Undelete }`; the `Audit` finisher appends it if the edge did not. A user or org is deleted by a site admin with `AuthzEvent::Deleted { retain_until, actor, reason }` on its `Authz` chain (format 0x12.18): while it holds the tombstone its login resolves to nothing and its own commands are refused, and the finisher suspends or restores the account row to match. The install account is never deleted.
- A deleted repository's fold keeps its refs until `retain_until`, so GC keeps its objects that long.
- A deleted repository's Actions caches and artifacts do not wait for `retain_until`. They live on the owner's Actions shard and home bucket, not on the repository's chain, so the `Audit` finisher's delete, once the chain holds its tombstone, commits `CacheDropRepo` on that shard, which evicts every cache entry of the repository and no other's and deletes their chunks after the commit, and then deletes the repository's `actions/artifacts/` prefix. It is a step of the delete, retried until a read finds neither left (F125). Undelete does not bring them back, as a cache entry's eviction does not.
- A deleted repository or org loses nothing within 90 days, and comes back in minutes [guess].
- **Purge.** After `retain_until` a deleted repository is purged forever, as GHES purges a deleted repository after 90 days unless a legal hold applies [doc: https://docs.github.com/en/enterprise-server@3.22/admin/managing-accounts-and-repositories/managing-repositories-in-your-enterprise/restoring-a-deleted-repository]. `POST /api/graftyard/v1/admin/repos/{id}/purge`, a site-admin route on product builds, purges one, before `retain_until` only with `{"early": true}`. Each member of the repository chain and its metadata child, from every record's bootstrap names, each site's registry row, and the newest committed config's voters and learners, deletes its storage and its registry row, then each site's bucket loses the network's objects, twice, the second pass after the sweeps already running end. It refuses 409, retiring nothing, unless the owner's `Authz` names the repository `Deleted`, every voter and learner of the newest committed config any member answers holds answers, every joined one holds the chain's `Deleted` tombstone in its fold, and none of them is in a group change: a committed `Joint`, a config appended but not committed, or a placement running. A member outside that config (a voter a replacement removed, a `Degraded` config's lost voter, a registry row's member that never received a config) is retired first, with no check, and the in-config members after it. Each member checks its own rule again before it deletes anything (`decisions/DECISIONS.md`, "`repo-purge`" and "`purge-outside`"). Before it reads the members, the route sends one probe read per chain through the leader lookup, which starts an election in a group whose leader lapsed before it told its followers the last commit, so a purge refused for a missing tombstone passes when called again (`decisions/DECISIONS.md`, "`r29-commit-heartbeat`"). On an install with the change feed, the route answers 503 until the feed has carried each chain to the highest commit a member answers, so the vault and lifeboats receive the repository's last entries, its retire included. It waits at most an hour [guess] from its first call, then purges and names the entries never exported, so a stalled feed never blocks a purge. After the members go, it drops the chains' commit reports, which no leader would send again (`decisions/DECISIONS.md`, "`feed-retired`").

**Retention.**

| What | Kept | Source |
| --- | --- | --- |
| Deleted repositories and orgs | 90 days by default | `Deleted { retain_until }` |
| Objects outside every member chain's refs and `ref_log` | 14 days, then GC deletes them at a capped rate | "Refs and pushes" |
| Pack objects that no entry names | 24 hours, then the orphan sweeper deletes them | "Refs and pushes" |
| Chain entries in the live log | 30 days, 14 on a chain with GC on, then archive objects, so every fold rebuilds from genesis (`decisions/DECISIONS.md`, "`object-gc`", Retention for inline objects) | "Folds"; `design/DESIGN.md` adds `LOG_MAX_BYTES` |
| Check runs and statuses | 90 days, settable from 1 to 400, as GHES 3.22 does | "Issues and pull requests", `RepoSettings.check_retention_days` |
| Webhook deliveries | Manual redelivery for 3 days | `research/wire-census.md#37` |
| Actions caches | LRU per repository at 10 GB, and 7 days after last use, as GHES 3.22 does ("GitHub will remove any cache entries that have not been accessed in over 7 days"); dropped with their repository's delete ("Tombstones") | "Actions" |
| Actions artifacts | 90 days, GHES 3.22's default [doc: GHES 3.22, "Removing workflow artifacts": "By default, GitHub stores build logs and artifacts for 90 days"], by an R2 lifecycle rule on `actions/artifacts/`, with no per-repository or per-artifact setting yet; dropped with their repository's delete ("Tombstones") | "Actions" |
| Retired owner and repository pairs | Forever | "Names" |
| Repair window for `RestoredTo` and `ResetTo` | 35 days | `design/DESIGN.md`, "Downtime" |

## Release registry and signing

Graftyard ships one signed release in every mode. `design/DESIGN.md`, "Deployment modes", lists its Cloudflare artifacts. The platform-independent contents are:

- the web assets;
- the record formats the release reads and the formats it may enable;
- the fold schemas;
- the release `phase`;
- the next runner floor;
- a signed actions pack with the `actions/*` mirror, the `graftyard-actions/*` forks, the pin map, and runner tarballs.

**Keys.** The vendor's release key signs only releases, action packs, and pin maps. Each install's own keys sign that install's intents and config. `design/DESIGN.md` names them ("Install operations", Keys).

**The registry.** The vendor's existing release registry and signing machinery transfer unchanged. Its facts:

- A release is keyed by the SHA-256 of `release.json`.
- The release record holds `builtAt`, `ciRunId`, `compatibility { comparedWith, reasons, rollbackBarrier }`, an optional digest-pinned deployer image, per-file SHA-256 and size, `label`, `publishedAt`, `releaseManifestSha256`, and `sourceCommit`. The signature is ECDSA P-256 (`ECDSA_SHA_256`) over the raw record bytes.
- Every registry write is create-only, and nobody may overwrite or delete. Only the publisher may write or sign.
- Retention is by tag. Development bundles expire after 180 days. `release retain` retags a release `retention=customer`, which never expires. Records and signatures never expire.
- Rollback is a deploy to an older release that was verified on that install, is not expired, and has no barrier on its `comparedWith` chain. A gap in the chain blocks it. `rollback-check` runs the same rule.

**What Graftyard adds to the registry.**

- Graftyard publishes under its own key, or its own product prefix, so one product's publisher cannot sign for another.
- The release record gains `product` and `phase` fields. The phase (enable, retire, or none) feeds the compatibility check, so only a retire phase sets `compatibility.rollbackBarrier`. Recovery after a barrier is roll-forward only.
- `comparedWith` is computed per release line, so a customer pinned at N-2 keeps its rollback.
- Every retire-phase release is retagged `retention=customer` (finding 15).

**Release timing per mode.**

| Mode | Release timing | Rate limits |
| --- | --- | --- |
| Managed | Weekly vendor waves, canary first. Inside an install or cell, `design/DESIGN.md` rolls one site a day | On |
| BYOC | Waves after the managed soak. The customer may pin up to N-2, and security fixes take an expedited lane | Off by default |
| Self-hosted | The customer pulls | Off by default |

**While the vendor is unreachable.** The install keeps its release and every release it already holds, and no upgrade or fix arrives. Action packs already imported keep resolving, and new upstream tags wait for the next pack. The approved pin map keeps working, and new upstream SHAs get no fork mapping until the next pack. `design/DESIGN.md` states that no runtime path calls the vendor ("Deployment modes").

## Public service concerns

**Anonymous access and rate limits.**

- Anonymous callers get public reads only, keyed by source IP (the /64 for IPv6).
- Anonymous REST allows 60 requests per hour (`research/wire-census.md#18`). GraphQL requires authentication, as on GitHub [unverified]. Anonymous git allows 600 negotiations per hour and 8 concurrent per IP [guess].
- Authenticated limits follow GitHub's numbers: 5,000 REST requests per hour per user, 1,000 per repository for `GITHUB_TOKEN`, 5,000 GraphQL points per hour, and secondary limits of 100 concurrent requests and 80 content-creating requests per minute (`#18`, `#35`).
- Limits do not multiply with the number of serving processes. One `RateCounter` object per key holds the window's total, and each isolate adds its own count every 20 requests or 1 s [guess] (`design/DESIGN.md`, Shape, Identity). So `x-ratelimit-remaining` overstates by at most 20 requests, or one second of requests, for each other isolate serving that key, and enforcement errs the same way. GitHub documents its own counts as approximate, with per-region variation (`#18`). A lost counter refunds at most one window, and an isolate that cannot reach the counter counts locally against the full limit.
- Excess gets 429 before any git byte. Under load, a repository admits authenticated traffic first and sheds anonymous requests first, with 503 and `Retry-After`.
- In managed these rules run on the edge behind its `MANAGED` variable, each counted in a `RateCounter` like the limits above: anonymous git by address apart from its REST window, each upload-pack request counted and each upload-pack POST holding one of the 8 leases until its answer ends; an anonymous fetch asks only its home shard and waits there 2 s [guess] before it is shed; and the signup, new-account and creation limits below (`decisions/DECISIONS.md`, "`managed-rules`"; the numbers are F244's) Behind a managed front, the front counts every REST and GraphQL limit and the content limits, a new account's included, so they do not multiply with the number of cells; the git and creation rules count in the owner's cell ("`front-content`").
- Identical public clones are served from a response cache keyed by wants, haves, and capabilities, so a clone storm at one tip costs reads instead of `pack-objects` CPU [inference: identical full clones dominate anonymous traffic]. `design/DESIGN.md` supplies it as the clone cache ("Shape").

**Abuse and spam.**

- Signup sits behind limits per IP and per ASN, with email verification and 24 hours of reduced content-creation limits for new accounts: 5 signups an hour per IP and 100 per ASN, and 20 content-creating requests a minute and 100 an hour for an account under 24 hours old [guess].
- Repository creation and forks are capped per account per hour, because each writes the owner's `Authz` chain: 50 an hour into one owner [guess].
- Suspension is one `Account` write. The leader reads that row fresh in every write's entry, so the next write fails, and reads fail within the token read bound of `design/DESIGN.md`. Content is hidden at render time.

**Takedowns.**

- A repository takedown is a `Takedown` entry on its chain. Every request for that repository reads it through the fresh core tier, so it applies at once to git, the API, raw files, and archives.
- A whole fork network's takedown is a `Takedown` entry on the network chain. First-touch completion copies it onto every member chain in parallel, and each member stops serving when its entry commits [inference: minutes for the largest networks].
- Country-scoped takedowns return 451 [unverified that GitHub uses 451], using a GeoIP table at the edge.
- An account takedown is a suspension.

**Public content behind a CDN.** Managed enables subdomain isolation (`research/wire-census.md#33`). Only immutable public bytes are cached: raw files and archives keyed by commit SHA, release assets, and avatars. The repository's core tier is checked first, then the request gets a 302 to a signed URL that lives 10 minutes and carries the repository's `content_epoch`. A takedown or a switch to private bumps the epoch in its own entry, so no new URL is issued and old ones expire within 10 minutes, with no cache invalidation on the request path. Git smart HTTP and the APIs are never cached. Public repositories advertise `bundle-uri` for clients that enable it, which default clients do not [inference], so the clone response cache carries anonymous clone load.

**Residency.** An org or enterprise with residency keeps its owner chains, all its networks, its Actions runners, and its search documents in its residency domain. `design/DESIGN.md` supplies the residency placements (`Us2w`, `Eu2w`, `Apac2w`, "Shape") and puts search documents in the domain's own `SearchShard` objects, under the domain's DO jurisdiction.

- A fork into a resident org, of a network that lives outside the residency, is created detached: a new network inside the residency, objects copied, and `fork: true`. A pull request from it back upstream gets 422 with a message that names the residency rule.
- A fork of a resident network by anyone joins that network.
- A transfer that would move a resident network's owner outside its residency, or bring an outside network into a resident org, gets the same kind of 422 ("Known deviations from GitHub").
- Resident orgs' Actions secrets are ciphertext on the org's `Authz` chain.
- Everything on the owner's `Identity` chain stays in the residency domain: password hashes, TOTP seeds, recovery codes, WebAuthn credentials, sessions, plaintext email addresses and their verification state, IdP configuration and SCIM tokens, sign-in history with IP addresses, and the identity audit log. App and OAuth app client secret hashes live on the owner's `Authz` chain, which is placed in the same residency domain.
- In managed, the `Names` and `Tokens` groups are placed on three continents, so a login, a token hash, and an SSH key fingerprint leave the residency domain [inference from `design/DESIGN.md`, "Not needed here" and "Shape", Identity]. An enterprise that needs every identity fact in one geography, logins and token hashes included, gets its own namespace through BYOC, as GitHub offers `*.ghe.com`.

**Enterprise managed users.** An enterprise claims a shortcode, and the claim reserves the whole login suffix `_<shortcode>`. Managed users get `<base>_<shortcode>` logins that only the enterprise's SCIM endpoint can create, one claim per enterprise rather than one per user. A public login cannot collide, because public logins contain no underscore [inference from GitHub's EMU naming].

## Frontend and native app

**Web.** React 19 on TanStack Start in SPA mode, with TanStack Router, Query, and DB, shadcn/ui on Base UI with ReUI's free components, and HugeIcons' free icons (`FRAME.md`, "Operator decision, 2026-11-08, web stack"). It replaces Primer React, the stack GitHub itself ships (`research/clients.md#62`-`#64`).

- SPA mode builds static assets and one HTML shell, with no server functions or server routes, so the app adds no runtime to any mode.
- One TanStack Query `queryOptions` per page region is the unit the edge seeds when it inlines the first route's data, and the unit each region's error boundary retries.
- The app reads data through the same public GraphQL and REST endpoints that clients use, with persisted queries, plus a small private `/_t/ui/*` API for diffs, file trees, and blame computed by the git cache.
- Dogfooding the public API means a UI regression is often a wire regression caught by the same oracles.
- There is no Node server-side rendering tier, because that would add a runtime and a stateful-looking fleet to every mode.
- The edge serves the HTML shell. For the first route, it runs that route's persisted GraphQL query and inlines the JSON, so first paint needs no second round trip.
- Static assets ship inside the edge build and are served with immutable cache headers.

**How the edge serves it (M4-WP5)** [inference: SHARED names the parts, not their wire shapes].

- *Shell and assets.* The edge script carries the web build through the Workers static-assets binding `ASSETS`, with `run_worker_first`, so every request still reaches the edge first and no GHES path changes. `/assets/*` (content-hashed file names) is served from `ASSETS` with `cache-control: public, max-age=31536000, immutable`. A browser `GET` (one whose `accept` names `text/html`) of any path the edge serves nothing else on, which is a `Web` path or a `Repo` path that `graftyard_git::smart::route` does not claim, gets `_shell.html` with `cache-control: private, no-store`. Every other request is routed as before, so `/api/v3`, `/api/graphql`, `/login/oauth/*`, git, and LFS answer as they did.
- *The first route's data.* For `/{owner}/{repo}` and `/{owner}/{repo}/pull/{n}` (with its `tab`), the edge reads the repository once (both tiers, behind the same read gate as the API) and renders, in process, the reads that route's regions make on first render, with the same renderers that serve them, then inlines them as `<script id="__graft_seed" type="application/json">` holding `{"at": ms, "queries": [[queryKey, data], ...]}`. The client puts each entry into TanStack Query before the router starts, under the key its region's `queryOptions` uses, so those regions render from the shell and their first fetch waits for `staleTime`. A read that fails is left out, and its region fetches it as usual, so a failing read never blocks the shell. The chrome's own widgets (the notification bell, watch and star, the agent card) are not seeded and may start reads before first paint; BF-38 measures the route's regions.
- *Persisted queries.* The app sends GraphQL only as persisted documents: `{"operationName", "variables", "extensions": {"persistedQuery": {"version": 1, "sha256Hash"}}}` with no `query`. The documents live in `web/src/api/persisted.json` (hash to text, checked by `npm run check`), which the edge embeds at build time and looks up; an unknown hash answers GraphQL's `PersistedQueryNotFound` error at 200. A request that carries `query` is executed as before, so no client that does not opt in sees a change. The one document so far is `PullMergeState` (`mergeable`, `mergeStateStatus`, `reviewDecision`, `headRefOid`).
- *Sign-in and the session cookie.* `POST /_t/ui/login/session` with `{login, password}` reads the account's `Identity` fold, checks the password against its hash, commits `SignIn { method: Password }`, and sets `__Host-gy_session=<account>.<session ulid>` (`Secure`, `HttpOnly`, `SameSite=Strict`, `Path=/`, 14 days). `PUT /_t/ui/settings/password` with `{password}` (at least 8 characters) under the account's own credential commits `SetPassword`. The hash is PBKDF2-HMAC-SHA256, `$pbkdf2-sha256$<iterations>$<salt b64>$<hash b64>`, 100,000 iterations [guess] with a 16-byte random salt. The cookie authenticates a request only when it also carries `x-graftyard-web: 1`, which a browser sends cross-origin only after a CORS preflight the edge never grants, so a cross-site form cannot use it; a GHES client sends no such header, so its replies do not change. A browser's `WebSocket` cannot set a header, so the live-log viewer's upgrade (`/_t/logrelay/repos/...`) uses the cookie when its `Origin` is the edge's own `https://` origin instead: a browser always sends `Origin` on an upgrade and a page cannot forge it, and `SameSite=Strict` already keeps the cookie off a cross-site one [inference; BF-38's live-log step found the viewer anonymous without it]. The one exception is the shell's own document `GET` (below), which a browser sends without custom headers: it accepts the cookie alone to render the seed, because the seed is read-only, lands in HTML a cross-origin page cannot read, and `SameSite=Strict` keeps the cookie off a cross-site navigation [inference; BF-38 found a private repository unseeded without it]. The edge accepts the cookie when the account's `Identity` fold lists the session and the `Account` row's `sessions_not_before` is not after the session's time; the principal carries `Credential::Session`, so every write's leader checks `sessions_not_before` again. The cookie is not signed: it names a session the fold must hold, whose 80 random bits are the secret, so no new key or secret is needed [inference, a change from "signs a session cookie" above]. A read-class request may use a session check up to `READ_CACHE` old, as tokens are.
- *The private API.* Every route is under `/_t/ui/`, a prefix no GHES path uses and no login may claim (`RESERVED`), behind the same authentication, `resolve`, and read gate as `/api/v3/repos/{owner}/{repo}`. A read that the members or the git cache shard could not answer is 503 with `Retry-After` (1 s when shed, else 5 s), as the API's reads are. Git-derived routes ask the network's git cache shard (`/ui/*` on the container, `containers/git/server/ui.go`) in `shard_order`; a ref is resolved to a commit from the repository's fold first, so the shard only reads commits. Routes:
  - `GET resolve/{splat}`, `tree-commits/{ref}[/{path}]`, `blame/{ref}/{path}`, and `readme[?ref=]`: the file tree with each entry's last commit, a blame, and a directory's README.
  - `GET pulls/{n}/files` and `pulls/{n}/commits`: the pull request's diff from the merge base (GHES `diff-entry` items, at most 3,000 files and 5 MiB of patch) and its commits oldest first (GHES `commit` items, at most 250).
  - The public pull request's `commits`, `additions`, `deletions`, and `changed_files` (REST `pull-request`, GraphQL `additions`, `deletions`, and `commits.totalCount`) are the shard's `/ui/compare` for the base tip and head: `ahead_by`, and the diff from the merge base to the head with renames found, a binary file counted as a changed file with no lines, as GHES counts them. The edge renders the reply, reads the compare for each pair the render asked for, and renders again; a pair the shard does not answer counts 0, as every count did before. A webhook payload rendered by the site still counts 0 [inference: the site reads no shard].
  - `GET pulls/{n}/events`, `pulls/{n}/threads`, and `pulls/{n}/merge-requirements`: the pull request's own timeline events, each review thread's resolution, and what stands between it and a merge, computed from the fold as `mergeStateStatus` is, with `behind_by` from the shard.
  - `GET pulls/{n}/viewed` answers `{"paths": []}`, because no fold holds viewed files yet; its `PUT` and the other writes the mock has (thread resolution, draft, auto-merge) are not served.
  - `GET subscription/events` answers `{"events": null}` (no custom watch).
  - `POST login/session` and `PUT settings/password`, above.
- *The client.* Only `GET` queries retry, and only on a network error or a 5xx: at most 2 retries per query, from a budget of 10 retry tokens per page that refills by 0.1 per successful response, each delay the larger of full jitter (300 ms doubling, capped at 4 s) and the reply's `Retry-After`, capped at 10 s. A pull request whose `mergeable` is `null` (GraphQL `UNKNOWN`) is polled every 3 s until it is computed. Every region keeps its own boundary, so a read the edge does not serve fails only its region (`decisions/OPEN-QUESTIONS.md`, F61, which `f61-reads` closed for the chrome's reads).

**Staying up when backends degrade.**

- The shell and assets come from the edge, so the UI loads whenever the edge does.
- Each page region (file tree, diff, checks, timeline, search box) is its own error boundary with its own query, so a search outage empties the search box and nothing else (`research/uptime.md#49`).
- The client retries only idempotent reads, with a retry budget and jitter, and it never polls faster than `x-poll-interval`.
- Long diffs virtualize lines, following GitHub's 2026 diff work (`research/clients.md#62`).

**GPUI native app.** It does not earn a place at launch. Unmodified gh, GitHub Desktop, VS Code, and JetBrains already cover native workflows against a GHES-shaped host, and that compatibility is the product. GPUI is pre-1.0 with frequent breaking changes and is tied to Zed's repository (`research/clients.md#57`-`#59`). One narrow scope could justify it later: an offline-capable review inbox for very large pull requests, if the web diff misses its latency target on pull requests above 10,000 changed lines. That decision waits for measurements from the web app, and the app would be a pure API client with no private endpoints.
