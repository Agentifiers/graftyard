# M7-WP6: BF-65 at $0 (2026-12-03)

Piece 1 of M7-WP6 on branch `m7-import`: the repository side of `graftyard import ghes`, the plan preflight, and
BF-65 with its `rest:migrations` round trip, all native. No hosted run: no install has `REPO_FORMAT_IMPORT` enabled,
and no GHES instance exists, so the archive is synthetic, built from GitHub's documented `ghe-migrator` format and
never checked against a real export [inference] (`decisions/OPEN-QUESTIONS.md`, F253).

## The archive

`crates/git/tests/import.rs`, `archive()`: repository `octo/tool` with a label, a webhook (`push`, `pull_request`),
a milestone, issues and pull requests numbered 1, 3, 4 and 7 (out of order, with gaps), a merged pull request whose
merge commit is on `main`, a closed one, an open one with a review and a review-comment thread, comments that link
`#N`, a release, a protected branch, and a user (`mallory`) with no account here. The bundle has `main`, `fix`,
`idea` and a tag, and `.github/workflows` is in `main`'s tree. It is imported into `repo:7` on three real
`graftyard_raft::Member<RepoCmd>`s, through the steps `graftyard_git::migration::plan` makes.

## Results

| BF-65 check | Result |
| --- | --- |
| Webhook deliveries | `webhooks` over every import entry: none. The control, a user's comment after the import: one `issue_comment` delivery |
| Runs | `push_events`, `pr_events` and `gate_events` over every import entry: none, although the workflow file is on `main` |
| Notifications | `inbox::notices` with watchers subscribed before the import: none. The control: a notice to the watcher |
| `PrSync`, `MergeQueue`, `Insights` | none of their inputs read an import entry |
| Numbers | 1, 3, 4 and 7 kept; the next issue a client opens is #8 |
| `created_at` and authors | every issue, pull request, comment, review and release matches the archive; `mallory`'s records are `ghost` |
| Merged pull requests | `PrState::Merged` with the archive's merge commit, time and merger, and no `Merged` event in the log |
| `legacy_id` | resolves every archive id: issues, comments, review comments, reviews, releases, labels, milestones, hooks and rules |
| Secrets | the imported hook has no secret |
| The flag | `importing` is set from `Begin` to `Finish` and cleared after it |
| Round trip | export `repo:7`, plan the export into `repo:8`, export `repo:8`: the two exports are equal, record for record |

Refusals (`the_import_set_runs_only_while_importing_and_refuses_what_it_would_overwrite`): `Items` before `Begin`,
a second import while one runs, a used issue or milestone number, an archive id imported twice, a `Merged` event, a
hook URL that is not http(s), `Items` after `Finish`, and a repository its owner's chain does not name `Live`. A
client's issue during the import takes the number after the counter, and a step whose numbers come out of order
(#9 then #8) moves the counter past #9. `decide` also refuses a release on a tag that
already has one; no test sends one yet.

The CLI (`cli/src/import.rs`): a tar.gz with a real bare repository becomes ordered `graftyard.repo.command`
requests, `Begin` first and `Finish` last, with the pack inline in the git step; the preflight takes a pack at the
plan's limit and refuses one byte over it, for Pro, Business and Enterprise.

## Plants

`tests/m0carried/plant383.py`, plants 383 to 387, each caught:

| Plant | Mutant |
| --- | --- |
| 383 | the import set takes any event |
| 384 | the counter stays at the last item's number |
| 385 | no `legacy_id` row is written |
| 386 | a merged pull request imports as closed |
| 387 | the preflight lets a pack one byte over the limit through |

## Piece 2a: accounts, teams, keys and `legacy_id` (2026-12-04)

Branch `m7-import`, all native, $0 (DECISIONS, "`import-accounts`"). The archive's account fields are synthetic too
(`decisions/OPEN-QUESTIONS.md`, F253).

`cli/src/import/accounts.rs`, `a_whole_archive_s_accounts_teams_keys_and_legacy_rows_commit_in_file_order`: users
`mona` (an email, an SSH key with a comment, a GPG key), `devon`, `pat`, and `Hubot`, who has an account here already
and is mapped; org `octo` with mona an admin, devon and hubot members and pat pending; teams `core` (push on the
repository, mona, devon and pat) and `docs` (pull on another repository only); collaborator hubot with triage. Every request
of every stage is decided by its chain's leader, with each `deps` chain read from the folds so far, and checked as a
follower checks it.

| Check | Result |
| --- | --- |
| Claims | one `ClaimLogin` each for mona, devon, pat and octo, users first; none for the mapped `Hubot` |
| Accounts | each new login resolves, each owner has its placement and `Account` rows, each user's `Identity` was created at the archive's `created_at`, and the org has no `Identity` chain |
| Keys and email | mona's email, lowercased (the malformed one skipped), her GPG key, and her SSH key's `Tokens` row and listed text, with the comment dropped |
| Memberships | mona admin, devon and hubot members, pat (pending) not a member |
| Omissions reported | stage 2 reports `octo: pat (pending member)` and stage 3 `Core: pat`, each counted; `Core`'s `ImportTeam` does not name pat |
| Teams | `Core` with mona and devon and write on the repository; `Docs` with no grant on it |
| Collaborator | hubot triage |
| `legacy_id` | every account (mapped hubot too), both teams and the repository resolve to their ids here |
| Re-send | stage 3 sent twice leaves the org's fold unchanged |
| Mapped account | no chain of its own was written |
| Secrets | none: the requests carry no token, secret or registration |

`crates/identity/tests/legacy.rs` covers the ops on real members: `Legacy` and `ImportTeam` from the operator only,
re-sends writing nothing, `Taken`, `NoTeam`, `NoRepo`, `BadRecord`, a follower's refusal of a second row for one URL,
`ImportGpg` the operator's, and a fold with no row keeping 0x12.21's bytes.

`tests/m0carried/plant409.py`, plants 409 to 413, each caught:

| Plant | Mutant |
| --- | --- |
| 409 | an org admin may write the `legacy_id` rows |
| 410 | a row re-mapped to another id is taken as new |
| 411 | a re-sent team import creates a second team |
| 412 | a user's own credential may import a GPG key |
| 413 | a pending org membership imports as a member |

## Piece 2b: REST `/migrations` (2026-12-04)

Branch `m7-import`, all native and local workerd, $0 (DECISIONS, "`rest-migrations`"). GHES 3.22's 11 export routes
behind the edge's `GRAFTYARD_MIGRATIONS`, each export a status object and its archive in the owner's home bucket.

| Check | Result |
| --- | --- |
| Round trip through the archive | `crates/git/tests/import.rs`, `a_rest_export_archive_unpacks_checks_and_imports_again`: the archive `mig::archive` writes from the imported repository and a real pack (three commits, an annotated tag, two branches) unpacks with `tar -xzf`; its bare repository passes `git fsck --strict --no-dangling`, every ref at its object and `HEAD` at `main`; every record kind is the export's, with the collaborator, the org's two members and the team's `maintain` grant; and `plan` imports the records into a second repository that exports the same records |
| `.idx` | `crates/git/src/pack_idx.rs`: byte for byte `git index-pack`'s, for offset and for ref deltas; a thin or damaged pack refused |
| States | `crates/git/src/migrations.rs` unit tests: `pending`, `exporting`, `exported` with the archive; dead before `begin`, dead after the archive's put, woken late, past `RUN_MS`, a build error and a failed put all read `failed`, with no archive left |
| Delete | the object gone and the status `deleted`; a second delete 404 |
| Replies | `crates/api/tests/surfaces.rs`, `migrations_replies_are_ghes_s`: 15 replies (201, 200, list, repositories, 302 with `location`, 204s, the lock's 422 and an invalid body's 422, under an org and under `/user`), each valid against `ghes-3.22.json` by `crates/api/gh/validate.py` |
| Off | `tests/edgeboot/run.sh`, both builds: all 11 routes and the archive download answer 404 with `GRAFTYARD_MIGRATIONS` unset, no 500 or trap |

| Served (`tests/migbed`) | the edge's and the site's own builds in local workerd with local shard servers and buckets, `GRAFTYARD_MIGRATIONS=1`: 34 of 34 (2026-12-04). The org export of `m7x/one` and `m7x/two` and the user export of `m7xa/own` export in 0.1 to 0.5 s, download through the 302 with no token, unpack, pass `git fsck --strict --no-dangling` with every ref at the object `git ls-remote` reads, and import again to the same records (`a_downloaded_rest_export_imports_to_the_same_records`). The org member and the outsider get 404 on the org's list, start and export, and the outsider on m7xa's export. `m7x/big` (40 MiB of random bytes) fails in 1.7 s, `the repository's pack is over the export's 33554432 bytes (F293)`; `m7x/mid` (24 MiB) exports in 3.3 s, a 25,179,209-byte archive. No wasm trap |

The bed found two bugs the type checks did not: every route answered 503 on a real install, because the owner's bucket
was read through `artifacts::home_bucket`, which takes an Actions chain only (it now reads the owner's `Placement`
record), and a user export left its owner out of `users`, so the user's own records imported as `ghost`.

### Hosted on graft-m7w4 (2026-12-04, 09:38 to 09:51Z)

The lead's GO, stop $1, on WP4's graft-m7w4 after its BF-62 run, edge days only (`tests/migbed/hosted.sh`; raw logs in
`tests/m7/raw/m7-wp6-migrations/`). Both edge days deployed main's edge code at `3470772c`, the merge of `m7-import`
`3be81121` (built from `3be81121`), with WP4's own deploy line: version `eb38eeb5` with `GRAFTYARD_MIGRATIONS=1`, then
`c887b7bf` without it. The driver is migbed's, against `graft-m7w4-edge` from this orb. **34 of 34, no start retried.**

| Check | Result |
| --- | --- |
| Org export, `m7x/one` and `m7x/two` | 201 `pending`, `exported` seen at 3.8 s; the 302 followed with no token, 3,971 bytes; `tar -xzf`, `git fsck --strict --no-dangling` clean and 3 refs each at the objects `git ls-remote` reads; each repository imports again to the same records (3 issues, 4 records) |
| User export, `m7xa/own` | the same: `exported` at 1.2 s, 2,547 bytes, fsck clean, 3 refs, imports again to the same records |
| Over `EXPORT_PACK_MAX` (`m7x/big`, 40 MiB of random bytes) | `failed`, 6 s from `created_at` to `updated_at` (seen at 7.3 s) |
| Under it (`m7x/mid`, 24 MiB) | `exported` in 7 s against `RUN_MS` 25 s; its 25,179,241-byte archive downloads |
| Non-admins | org member `m7xm` and outsider `m7xo`: 404 on the org's list, start and export; `m7xo` 404 on m7xa's export |
| Lock, list, repositories, unlock, delete | 422 naming `lock_repositories`; the list names the export; both repositories listed; unlock 204; archive delete 204, then 404 and no `archive_url` |
| On, unauthenticated | the 11 API routes 401; `/_services/migration/100/1/<zeros>` 503, since owner 100 has no `Placement` row. Changed after the row (the lead's ruling): an owner with no `Placement` row is 404 on every route and the download, and only a failed read is 503 (migbed 35 of 35; rides WP6's next edge day) |
| Off | all 12 paths 404 after `c887b7bf`, and a token's `GET /user/migrations` 404 |

Cost: the prefix meter (`acctcost.py` from 08:29:11Z) read $1.49 at the handover and $1.57 after the off day, about
$0.08 for the row, which shares the install's meter with BF-62's idle members. Accounts `m7xa`, `m7xm`, `m7xo` and org
`m7x` (7500001 to 7500003, 7500010) and their repositories stayed for WP4's teardown, which deletes the install.

`tests/m0carried/plant421.py`, plants 421 to 423, each caught:

| Plant | Mutant |
| --- | --- |
| 421 | a run that died stays `pending` or `exporting` |
| 422 | `lock_repositories: true` is taken |
| 423 | deleting an archive marks the status but leaves the object |

## BF-65 end to end in local workerd (2026-12-04)

Branch `m7-import-hosted`, $0. `tests/importbed/run.sh` serves migbed's bed (three site scripts of the site's own build
and one edge, all test-faults; the edge with `GRAFTYARD_MIGRATIONS=1` and `tests/importbed/formats.txt`, which adds
32.56, 18.20, 20.8 and 20.5; the sites with `GRAFTYARD_ACTIVITY=1`) and runs `tests/importbed/drive.mjs`: `graftyard
import ghes` of `tests/importbed/archive.py`'s synthetic archive under m7y names, each stage's request file committed in
order through `/_bed/identity` as the operator, then BF-65's checks through the API. `/_bed/identity` now commits a
repository chain's command under its `RepoOwner`'s record, as it already read one; before, a `repo:` command without
`read` went to the system record (`workers/edge/src/lib.rs`).

Mapped users `m7yc` and `m7yw` exist first with PATs. The claims stage creates `m7ya`, `m7yb` and org `m7yo`; the
accounts stage commits up to the repository's create; `m7yo/tool` is created through REST as `m7yc`, so its
`RepoOwner` and first settings commit in band, and the stage's `CreateRepoWith` answers `Taken` as the CLI documents.
Then the owner's stage (team `core`, collaborator `m7yw`, seven `legacy_id` rows), `m7yw` watches, and the five import
steps on `repo:262144`. **20 of 20** (`run3.log`):

| Check | Result |
| --- | --- |
| Claims | one account each for `m7ya`, `m7yb`, `m7yo`; none for mapped `m7yc`, `m7yw` |
| Steps | 5 of 5 commit: Begin, 3 items (settings, label, hook), the git step, 14 items, Finish |
| Hook | listed with its four events and no secret; **no delivery** from the import |
| Runs | none (`.github/workflows/ci.yml` is on `main`; neither PR nor push trigger is set on this bed or on graft-m7w4, so the skip itself is the native test's) |
| Notifications | **none** to `m7yw`, who watches and is mentioned in imported #1, #4 and a comment |
| Numbers, `created_at`, authors, states | 1, 3, 4, 7 as the archive has them; #4 by `m7yz`, who has no account, is ghost (F255: REST renders `"user": null`) |
| Merged #3 | `merged: true`, the archive's merge commit and `merged_at` |
| Comments, release | `created_at`, bodies and authors as the archive; release `v1.0` with its `created_at` and author `m7ya` |
| Refs | `main`, `fix`, `idea` and `v1.0` at the archive's objects |
| Controls | a comment by `m7yc` on #7 mentioning `@m7yw`: one `issue_comment` delivery and one `mention` notification; the next issue is #8 |
| Round trip | REST export of `m7yo/tool` (`exported`; the first start answered 503, a leader shedding its read just after the import, and the retry 201), downloaded, `a_downloaded_rest_export_imports_to_the_same_records`: 3 issues, 15 records the same |

**With a run control (22 of 22, `run5.log`).** The lead asked for a positive control for "no run": the sites also
get `GRAFTYARD_PUSH_TRIGGER=1`, the edge 21.12, and a local Secrets Store `RUN_SERVICE_KEY` (`RUN_KEY=1`; without it
`create_run` answered 503 "Binding `RUN_SERVICE_KEY` is undefined" and no run was created). After the import and the
comment control, `m7yc` pushes one commit to `main`: exactly one run, `push` on `.github/workflows/ci.yml` at the pushed
sha, `Queued` (no runner), and the hook's deliveries go from the comment's and #8's to those plus one `push`. Before
that push there is no run, so the import's refs, which move `main` too, started none.

The round trip found a bug that the in-memory test did not cover: `migration::export` named a protected branch by the
rule's new id, not its archive id, so a re-import's `protected_branches` differed. It now maps back through `legacy_id`
like every other record, and `an_import_exports_the_archive_it_came_from` compares `protected_branches` too (it failed
before the fix).

## BF-65 hosted on graft-m7w4 (2026-12-04, 12:17 to 12:44Z)

The lead's GO, stop $2 above WP4's handover read ($2.67 at 12:12:48Z, prefix `graft-m7w4-` from 10:46:16Z). WP4
handed over at 12:12:49Z after BF-62 run 4. Days only on `graft-m7w4-edge` and `graft-m7w4-site-{a,b,c}`; m7y names
only; `m7w/bf62` untouched. Steps (`tests/importbed/hosted.sh`; raw logs in `tests/m7/raw/m7-wp6-bf65/`):

| Step | Time | What |
| --- | --- | --- |
| Run key | 12:17Z | `graft-m7w4-run-service-key` (32 random bytes) created in the install's Secrets Store, the lead's approval: the store went from 30 to 31 entries. `graft-m4a-run-service-key` untouched |
| `on` (edge) | 12:27Z | main `033c8fe4` (with `m7-import-hosted` `1970aa7c`), test-faults, WP4's deploy-edge line, version `26340037`, `GRAFTYARD_MIGRATIONS=1`, FORMATS_ENABLED WP4's 71 plus **32.56, 18.20, 20.8, 20.5, 21.12** (76; `formats-on.txt`) |
| `site-on` | 12:29 to 12:33Z | WP4's site line as run, from WP4's bundle (c329dfa6, test-faults), plus `GRAFTYARD_ACTIVITY=1`, `GRAFTYARD_PUSH_TRIGGER=1` and `--run-key <store>/graft-m7w4-run-service-key`: a `9d50fef4`, b `eaf4fd65`, c `e9a061aa`. Every WP4 var kept (`GRAFTYARD_SPLIT_KEEP`, `GRAFTYARD_LAST_PUSH`, the Insights key) |
| `drive` | 12:34 to 12:37Z | `drive.mjs` against the edge from this orb |
| `site-off` | 12:38Z | WP4's site line as it was: a `47bb30bb`, b `f558e78f`, c `ebaaa66b`; `GRAFTYARD_ACTIVITY`, `GRAFTYARD_PUSH_TRIGGER` and `RUN_SERVICE_KEY` gone, WP4's vars kept |
| Run key gone | 12:39:46Z | deleted; the store read back with 30 entries, as at handover |
| `off` (edge) | 12:44Z | WP4's deploy-edge line from c329dfa6, as WP4 ran it: version `5b84f5b8`, FORMATS_ENABLED byte-equal to WP4's `formats.txt`, no `GRAFTYARD_MIGRATIONS`; `GET /user/migrations` 404 |

**22 of 22** (`bf65.jsonl`). Accounts `m7ya` 327680, `m7yb` 393216, org `m7yo` 458752 (claimed), `m7yc` 7600003 and
`m7yw` 7600004 (mapped, with PATs); `m7yo/tool` is `repo:524288`. Five import steps committed in 4 s.

| Check | Result |
| --- | --- |
| Deliveries | the imported hook (four events, no secret): **none** from the import |
| Runs | **none** from the import, although `.github/workflows/ci.yml` (`on: [push, pull_request]`) is on `main` and the import's refs moved `main` |
| Notifications | **none** to `m7yw`, who watched first and is mentioned in imported #1, #4 and a comment |
| Numbers, `created_at`, authors, states | 1, 3, 4, 7 as the archive has them; `m7yz`'s #4 and comment ghost (F255) |
| Merged #3, comments, release, refs | as the archive: merge commit `298bc9e5` at its `merged_at`; `v1.0` by `m7ya`; four refs |
| Controls | `m7yc`'s comment on #7: one `issue_comment` delivery, one `mention` notification; the next issue is #8; one push to `main` (`6cee6d8d`): exactly one `push` run on `ci.yml` at that sha, `Queued` (no runner), and one `push` delivery |
| Round trip | REST export of `m7yo/tool` `exported`, downloaded (4,680 bytes), and imported again to the same records (3 issues, 15 records) |

Cost: the prefix meter read $2.69 at 12:17:01Z and $2.91 at 12:44:45Z, about $0.24 for the row including the two
installs' idle members, against the $2 stop. m7w4 went back to WP4 at 12:44:31Z for its teardown, with the m7y
accounts and `m7yo/tool` (one queued run, no runner) left for it.

**BF-65 met**, on a synthetic archive (F253): zero webhook deliveries, runs and notifications from the import, each
with a control that fired on the same install; numbers, `created_at` and authors preserved; the `rest:migrations`
export and import round trip. Open: F255 (REST `"user": null` for a ghost author), F254 (LFS objects, release assets
and attachments), F253 (no real `ghe-migrator` export checked).

## F254 piece 1 and F255 (2026-12-04, $0, branch `m7-f254-import`)

Native: `cargo test -p graftyard-git --test import` passes with the synthetic archive extended by one release asset, one LFS object and two attachments (one on mallory's comment, so `GHOST`), carried in 32.59 steps; the comment's body links `https://<host>/octo/tool/files/<sha256>/shot.png`, blob GC keeps all four, and `attachments` and `release_assets` round trip through export and re-import. `cargo test -p graftyard-api --test surfaces ghost`: a `GHOST` author renders GHES's `ghost` over REST and GraphQL, and a `None` author stays REST `null`. Plants 438 to 442: 5 of 5 caught.

Bed: `tests/importbed/run.sh` in local workerd, with 32.59 added to `formats.txt` and the driver now requiring REST's `ghost` for m7yz (it accepted `null` before F255): 22 of 22 checks pass, and m7yz's issue renders `ghost`. The bed's archive carries no files yet; placing and serving them are pieces 2 and 3.

## F254 pieces 2 to 4 (2026-12-04, $0, branch `m7-f254-blobs`)

Native: `cargo test -p graftyard-git --test import` passes. `a_rest_export_archive_unpacks_checks_and_imports_again` now finds all four files at the paths their records name, byte for byte, and checks each exclude flag: `exclude_attachments` drops the attachment records and their files, `exclude_releases` drops assets, `exclude_metadata` drops both, `exclude_git_data` drops the LFS object, and `org_metadata_only` drops every file. A mutant that writes no file bytes fails that test, and so does one where `exclude_attachments` keeps the files.

Bed: `tests/importbed/run.sh` in local workerd. The archive now carries an image attached to #1's comment, whose body links it, a log attached to #4 by `m7yz`, the release's asset `tool.tgz` and one LFS object. The driver places each `blob_files` entry through `/_bed/blob` before its step. 25 of 25 checks pass:
- the comment's body links `https://mb.example/m7yo/tool/files/<sha256>/shot.png`;
- the asset downloads byte for byte with `Accept: application/octet-stream`;
- each attachment serves at `/files/<sha256>/<name>` byte for byte, with its own content type and raw's CSP, and an anonymous reader of the private repository gets 404;
- the LFS object downloads through the batch API byte for byte;
- the REST export's re-import reads `m7yo/tool: 3 issues, 17 records the same, 4 files`, each file's bytes matching the SHA-256 its path names.

## F254 piece 5: BF-65 with files, hosted on graft-m4a (2026-12-04, $0.10, the lead's GO at $2)

The fork thread handed over graft-m4a, idle at sites `5baf4ba2`/`0967244f`/`518d43c5` and edge `732c05b5` with 59
formats. `tests/importbed/m4a.sh` ran each step; its logs are in `tests/m7/raw/bf65-m4a/`.

- **Site day, 18:01Z.** All three sites were built from main `5385102c` with test-faults and deployed through `fork-row.sh site` with `INSIGHTS=1`. The day kept every live flag and added `GRAFTYARD_PUSH_TRIGGER=1` for the run control: site a `9053ca87`, b `4e414bb8`, c `ed924c6c`.
- **Edge day, 18:09Z.** The same main. `readers.py check` passed for each added format on every site: 32.56, 32.59, 18.20, 20.8, 20.5 and 21.12. The day added those formats and `GRAFTYARD_MIGRATIONS=1`: edge `ab4a2d4f`, 65 formats.
- **Drive, 18:15Z.** `drive.mjs` ran against the workers.dev edge with m7y names: **25 of 25 PASS**.
  - The three files checks pass byte for byte: the release asset, both attachments at `/files/<sha256>/<name>` (with their content type and raw's CSP, and 404 to an anonymous reader), and the LFS object through the batch API.
  - The comment's body links this install's `/files/` address.
  - The REST export round trip reads `m7yo/tool: 3 issues, 17 records the same, 4 files`.
  - The import fired 0 deliveries, 0 runs and 0 notifications. The controls each fired once.
- **Back.**
  - Edge `7a2b2b04` at 18:23Z. FORMATS_ENABLED is the 59 from before the row, and every plain binding equals the before. This step's own log was lost because `m4a.sh` was stashed while it ran; `edge-back.log` is the live readback.
  - Sites at 18:35Z without `GRAFTYARD_PUSH_TRIGGER`: a `040f4836`, b `16678fad`, c `de139973`, with the same 20 flags as before. Crons are `[]`.
- **Teardown, 18:37Z.** The sweep stopped one shard container (`git#0#net:7864320`, the row's repository) and found 0 running.
- **Cost.** $0.10 on the graft-m4a prefix from 18:00:52Z.

M7-WP6's F254 is closed hosted. F253 stays open: no real `ghe-migrator` export has been checked.


## Gate remainder at $0: `legacy_id` through the bed, and the Octokit contract run (2026-12-04, branch `m7-wp6-gate`)

BF-65's Pass column says "`legacy_id` resolves every id", and `design/SHARED.md` names `rest:migrations`' oracle as an
"Octokit contract run with an export and import round trip". Neither had a served check: `drive.mjs` wrote the owner's
seven `legacy_id` rows and read none back, and `tests/migbed/driver.py` calls the routes over raw HTTP. Both run now in
`tests/importbed/run.sh` (local workerd, the site's and the edge's own builds), which passes **30 of 30**.

- **`legacy_id`.** Two test-faults reads return the rows as stored: `{"legacy": true}` on the repository chain (the
  metadata tier's rows as `[kind, legacy, id]`) and on the owner's `Authz` chain (`AuthzFold::legacy`).
  `archive.py` lists every archive id that should have a row from the archive's own records (`expect.legacy`): 17 for
  the repository (4 issues and pull requests, 2 comments, a review comment, 2 reviews, a release, its asset, a label, a
  milestone, a hook, a rule, 2 attachments) and 7 for the owner (5 accounts, the team, the repository). The check needs
  the rows to be exactly those ids, and each new id to be the one a client reads: the issue, comment, review, review
  comment, release, asset, label, milestone and hook replies carry it; the org, user and team replies carry the
  owner's; the rule's id is in no reply, so its protection is read; an attachment's id is read from its metadata row by
  its file's SHA-256. Result: `{"repo_rows":17,"owner_rows":7,"unresolved":[]}`.
- **Octokit.** Unmodified `@octokit/rest` 22.0.1 (`tests/m0/wp15`), under API versions `2022-11-28` and `2026-03-10`:
  `startForOrg` (201 `pending`, with `exclude_attachments`), `getStatusForOrg` to `exported`, `octokit.paginate` over
  `listForOrg` one per page, `listReposForOrg`, `downloadArchiveForOrg` (302; the archive holds the bare repository and
  no `attachments/`), `unlockRepoForOrg` 204, a `lock_repositories` start 422 naming the field, `deleteArchiveForOrg`
  204, then the archive 404, and `listForAuthenticatedUser` 200. Each of the 25 replies Octokit received was checked by
  `crates/api/gh/validate.py` against the pinned `ghes-3.22.json`: 0 failed. This is the category's own calls, not
  Schemathesis cases generated from the description, which no row in this repository runs yet.

**Found and fixed: the migrations lists had no `link` header.** GHES's description gives `GET /orgs/{org}/migrations`,
`GET /user/migrations` and `.../repositories` a `Link` header, and the edge paged them without one, so
`octokit.paginate` would stop after the first page; found reading the description before the bed ran. Each list is now `graftyard_api::migrations::page`, which writes
`prev`, `next`, `last` and `first` with the request's other parameters kept (`graftyard_wire::link_at`, the
repository-free form of `link`). `migrations_replies_are_ghes_s` follows `rel="next"` over three exports one per
page and reaches all three. The bed's first run read `listed: "error 500"` from `paginate`: the link names the
install's host, `mb.example`, which a bed serves only through its front, so the driver's Octokit now sends every URL
to the front, as the archive's 302 already was.

Plant 452 (`tests/m0carried/plant452.py`), 3 of 3: no `link` header, caught natively by `migrations_replies_are_ghes_s`;
the edge paging an owner's exports without it, caught by importbed's Octokit check; the repository read dropping the
`legacy_id` rows, caught by importbed's `legacy_id` check.

What the gate still lacks: F253 (no real `ghe-migrator` export), the R14 operator route the import's requests and file
placements go through (the driver uses test-faults `/_bed/identity` and `/_bed/blob`), and F322 (the re-issue notice
and SAML's mapping are not built).

## R14's import route at $0 (2026-12-04, branch `m7-import-route`)

The import's request files now commit through `POST /api/graftyard/v1/release/import` (DECISIONS, "`import-route`";
DESIGN, "Install operations", Import): `graftyard import send <file> --key <customer key>` signs the file (the install,
the signing time, each request's SHA-256 in order, each file a step names), places those files through the route,
and sends the requests in pages; the edge checks the whole call against its trust anchor, then commits each request
as the operator through the normal write path under a request id drawn from the requests' digest and the position.

Bed: `tests/importbed/run.sh` in local workerd, the edge now with `GRAFTYARD_INSTALL` and `GRAFTYARD_CUSTOMER_KEY`
from a customer seed the bed draws, and `drive.mjs` sending `claims.json`, `accounts.json` (in two sends around the
repository's REST create, `--to 18` then the whole file), `owner.json` and `requests.json` with `import send`. Only
the accounts that existed before the import are still seeded through test-faults `/_bed/identity`; `/_bed/blob` is
gone. 33 of 33 PASS, the BF-65 checks and the round trip unchanged, and three new:

- **A replay commits nothing new.** `owner.json` and `requests.json` signed again and sent again: every request's
  answer names the same entry index as the first send (owner `[11, 12, 13]`, requests `[6, 9, 10, 11, ..]`), so each
  joined its row; nothing was refused and nothing took a new index. The four files were placed again (each put found
  its object) and each step's sites came from the buckets.
- **Another anchor's file answers 422 and commits nothing.** A one-request file claiming login `m7yq`, signed by
  another customer key (`422 the customer key's signature does not verify`) and by this key for another install
  (`422 the file is signed for install .. not this one`); `GET /users/m7yq` stays 404.
- **Every stage went through the route**: 3 claims, 19 account requests (the create refused `Taken` as before), 3
  owner requests, 5 import steps with 4 files placed.

Natively: `crates/release/src/import.rs` (4 tests), `cli/src/import/send.rs` (3 tests). Edgeboot both ways passes.
Plant 456 (`tests/m0carried/plant456.py`), 6 of 6: the signature checked under no key, a file for another install
taken, and a request checked against another position's digest, caught natively; the edge taking a file for another
install (`m7yq` committed), a fresh request id per call (the accounts stage's second send refused 7 requests already
committed) and a step's file sites left empty (the step refused), caught by importbed.

What the gate still lacks: F253 (no real `ghe-migrator` export).

