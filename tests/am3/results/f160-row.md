# F160's hosted row on graft-m4a: an App's release, asset upload and review comment by its bot (32.38), and F158's finisher (18.11, 32.17)

Plan only. The row starts after the lead forwards AM2's L0-14 teardown line and names the main to build from (it may
carry LM-1's F162 fix). **Stop: $1.50** across graft-m4a and the runner account (`graft-agents-m4a-` and
`graft-runners`), counted from the row's `repo` step and read before every step.
Driver: `tests/am3/hosted/f160-row.sh` with the lines in `tests/am3/hosted/f160.mjs`. Logs go in
`tests/am3/raw/f160-<tag>/`, and the day in `tests/m4/raw/wp3/f160/<tag>/`.

What it proves hosted: `decisions/DECISIONS.md`, "`app-bot`", F160 (repository format 32.38). It also smoke-tests
F158's finisher: with 18.11 and 32.17 on, a repository create is `CreateRepoWith`, and F59's finisher has something
to finish.

## Plan

### Live state

- Sites a, b and c run `a8631a1e`. The plan took it to read 32.38, so the row has no site day. **That premise was
  wrong** (r1, F167): `a8631a1e` predates F160.
- The edge has the live 44 formats. 32.38, 18.11 and 32.17 are all off.
- `edge` adds exactly those three. It refuses to start if any of them is already on. Its check passes only when
  `FORMATS_ENABLED` gained exactly those three and lost none, and no other plain-text var moved (`EDGE DIFF`
  otherwise). edgever must also exit 0.

### Steps

1. `state`.
2. `repo`: m3org/f160-`<tag>` with branch `f` (a three-line `f.txt`) and pull request A. It also checks that m3-ci's
   installation holds `contents` and `pull_requests` write. The cost clock starts here.
3. **`base`, before the day:**
   - m3-admin's release create, asset upload and review comment each answer 201. Their masked replies are saved, and
     so are the raw bytes of six reads:
     - `GET releases/{id}`, `releases/{id}/assets`, `releases/assets/{id}`
     - `pulls/{n}/comments`, `pulls/{n}/reviews`
     - GraphQL `release(tagName:)`
   - m3-ci's release create and review comment answer 201 with `author` and `user` `null`, as on main. Its upload's
     answer is logged.
4. `edge`: one edge day from the named main, as above. It runs only after a passing `base`.
5. **`plain`, the non-App baseline, first after the day.** This step is byte-identical to main or the row stops; `app`
   and `smoke` refuse to run without its PASS.
   - The six reads of `base`'s objects return the same status and bytes.
   - The same three user writes answer what `base` answered, byte for byte. Before comparing, the values that differ
     between any two creates are masked: ids, node ids, numbers, times, the run's tag, and the URLs that carry them.
   - m3-ci's two `base` objects still read `null`.
6. **`app`:** m3-ci's release create, asset upload and review comment each answer 201 naming `m3-ci[bot]` with `type`
   `Bot`. Each is then read back over REST:
   - `GET releases/{id}` (author), `releases/{id}/assets` and `releases/assets/{id}` (uploader)
   - `pulls/{n}/comments` (user), and `pulls/{n}/reviews` (the comment's review's user)
   - `base`'s user release still names its user, and the App's `base` release stays `null`.
7. **`smoke`:** a second repository create, m3org/f160-`<tag>`-smoke. It must answer 201 and read back 200 on `main`,
   and then it is deleted (204).
8. `teardown`: the repository is deleted, then the shard sweep runs with `--shardkill`, failing loudly on any running
   shard container. 32.38, 18.11 and 32.17 stay enabled: they are gated product state.
9. `cost`, then a results section in this file.

## Blocker found while planning: the edge refuses every App's asset upload before `decide`

`workers/edge/src/api.rs`, `upload`, gates on `can_write`. `can_write` is true only for `Actor::User` with write, so
an installation token's `POST /api/uploads/repos/{o}/{r}/releases/{id}/assets` answers 403 "Resource not accessible by
integration". That happens before 32.38's `decide` runs, so step 6's upload line fails on any main built so far
[code read].

- The native test (`an_apps_release_asset_and_review_comment_name_its_bot_under_32_38`) commits through the harness,
  not the edge, so it does not reach this gate.
- Release create and the review comment do reach `decide` for an App (`need`, then `commit_issue`).
- `decide`'s `app_needs` already requires `contents: write` for `PutAsset`.
- A proposed fix: in `upload`, let an `Actor::App` whose stateless claims hold `contents` ≥ Write through, so `decide`
  authorizes it.
  - An App without contents write would still be refused before any blob bytes are placed.
  - It is an edge change, so it needs both edgeboots and its own merge before the day.
  - Otherwise the row drops the upload line and reports the gap.
- The lead decides which.

The lead's ruling (2026-11-30): fix it first, as F163 at $0 (`decisions/DECISIONS.md`, "`app-bot`", F163, on branch
`f163`). The row builds from the main that carries F163. If F163 is not merged when AM2 tears down, the row runs
without the upload line, and the upload goes on the next edge day; graft-m4a is not held idle for it.

## $0 checks

The driver and row script pass `node --check` and `bash -n`. No local dry run was made. F137's ran only the user lines
on plaindiff's bed (`/tmp/pd`, rebuilt in about 25 minutes), and every F160 line that differs from main needs
m3-ci's tokens, which need graft-ops.

## Cost

Prices are from `research/prices.json`. History is from earlier rows on graft-m4a.

| Item | Basis | Estimate |
| --- | --- | --- |
| Site day | none: the sites read 32.38 already | $0.00 |
| One edge day | `lm3-l004.md`: an edge day at $0.01; F137 r1's whole row, $0.08 with a site day and an edge day | $0.01 to $0.03 |
| Two repositories' shards warm while the lines run (about 20 minutes, one push) | containers at $0.000020 per vCPU-s and $0.0000025 per GiB-s [doc, `research/prices.json`]; F137 r1, $0.08 for 13 minutes | $0.05 to $0.20 |
| About 60 API calls and two token mints | Workers and Durable Object request prices: under a cent | $0.01 |
| Runner account | nothing runs there | $0.00 |
| **Total** | | **$0.07 to $0.24**, stop **$1.50**, read by `state` and before every line; past it the row tears down and reports |

## Result r1 (2026-11-30, edge from main `6eec7be2`, no upload line): plain PASS, smoke PASS, app FAIL on 32.38 (F167)

The row started at 06:40Z on the lead's word, after AM2's L0-14 teardown. `state` matched the lead's: sites a
`d698577d`, b `8d52853a` and c `8440106c` (all `a8631a1e`), edge `067bf04c` with 44 formats, and 32.38, 18.11 and 32.17
all off. F163 and LM-1's F162 fix were not merged, so the edge carried main as it was and `app` ran with
`F160_NO_UPLOAD=1`: **asset upload: F163, next edge day.** Logs are in `tests/am3/raw/f160-r1/`, and the day in
`tests/m4/raw/wp3/f160/r1/`.

| Step | Time (UTC) | Result |
| --- | --- | --- |
| `repo` | 06:41 | PASS (4 checks): m3org/f160-r1, pull request A at `ab3604c5`; m3-ci holds contents, issues, pull_requests and checks write |
| `base` | 06:42 | FAIL on two driver errors, nothing on main (below); the try changed nothing a later step reads |
| `base` (try 2, `F160_TRY=2`) | 06:46 | **PASS (4 of 4)**: a user's release, upload and review comment 201; the App's release and review comment 201 with `author` and `user` `null`, as on main; the App's upload **403 "Resource not accessible by integration"** (F163 seen hosted); five reads 200 |
| Edge day | 06:47 to 06:51 | PASS: `316db4b1` at 100%, `FORMATS_ENABLED` 44 → 47, adding exactly 18.11, 32.17 and 32.38 and removing none; no other plain-text var moved; edgever exit 0 |
| `plain` | 06:51 | **PASS (9 of 9)**: the five reads of `base`'s objects byte-identical; a user's release, upload and review comment replies equal `base`'s once ids, numbers, times and the tag are masked; the App's `base` release and comment still `null` |
| `app` | 06:52 | **FAIL (1 of 5)**: the App's release create and review comment each answered **503 "the repository's members do not read record format {\"family\":32,\"version\":38}"**, so the comment's reads found nothing; `base`'s user release still names its user and the App's stays `null` |
| `smoke` | 06:53 | **PASS (3 of 3)**: m3org/f160-r1-smoke created 201 (18.11, 32.17), read back 200 on `main`, deleted 204 |
| Teardown | 06:54 | PASS: m3org/f160-r1 deleted (204); m3-ci's AgentApp flag restored as read (below); the sweep found no shard container running. A minute later `git#0#net:65640` (this row's network) ran again on site a; a second sweep killed it (200), and two minutes after that every graft-m4a gitshard app and the runner account's `graft-runners-runnerbox` had 0 running |

### `base`'s first try: two driver errors

- `GET releases/{id}/assets` (and `GET releases`) answers 404 on main: neither route is served. The driver now reads a
  release's `assets` from its own `GET releases/{id}`. The missing list routes are F166.
- m3-ci was flagged an `AgentApp` (`third_party`, confine `refs/heads/claude/**`, left by AM1's L0-12 rows), so its
  release create was refused 403 "refused: agents may not create releases or tags" (`AgentRule::Release`), not a
  permission. The driver's `repo` now saves the flag and removes it (204), and `delete` restores it (200, read back
  equal). r1 removed it by hand after this try, logged in `repo.jsonl`.

### The failure: no member reads 32.38 (F167)

The edge enabled 32.38 and marks an App's release create and review comment with it (`IssueCall::bot_mark`), but the
sites run `a8631a1e`, the F158 merge, which predates F160 and has no 32.38. Every member therefore refuses the
command before it commits, as F160's design says an older member must. That is what kept nothing from being authored
`null` after the mark. The premise that `a8631a1e` reads 32.38 was wrong: `git merge-base --is-ancestor e0119d86
a8631a1e` is false, and `a8631a1e`'s `call.rs` has no `REPO_FORMAT_APP_AUTHOR`.

Consequence: **while 32.38 is enabled on graft-m4a's edge and the sites stay on `a8631a1e`, every App release create
and every App review comment there answers 503** (users are unaffected, as `plain` shows).

The lead's ruling (2026-11-30): fix forward. A site day from main `5f11e9a0`, which carries F160's reader, keeps every
live flag and adds none; the edge stays on `316db4b1` with its 47 formats, because rolling a format back is worse than
shipping the reader it needs. Then `plain` and `app` run again. The guard against a repeat is
`tests/m4/wp3/readers.py` (F167).

### Spend

$0.08 from 06:40:58Z to 06:57Z (graft-m4a $0.08, `graft-agents-m4a-` $0, graft-runners $0.0), against the $1.50 stop and the
estimate of $0.07 to $0.24.

## Result r2 (2026-11-30): the fix-forward site day, then `plain` PASS and `app` PASS 5 of 5

On the lead's ruling, a site day from main `5f11e9a0`, which carries F160's 32.38 reader; the edge stayed on
`316db4b1` with its 47 formats. The spend counts from r1's start. Logs are in `tests/am3/raw/f160-r1/` (the site day)
and `tests/am3/raw/f160-r2/`, and the day in `tests/m4/raw/wp3/f160/r1/site/`.

| Step | Time (UTC) | Result |
| --- | --- | --- |
| Site day | 07:27 to 07:29 | PASS: `deploy exit 0` from `5f11e9a0` (test-faults), a `1c5107c5`, b `4de6dd2f`, c `9fecc508`. Every live flag was kept (`AGENT_CI`, `ARTIFACTS_V4`, `REUSABLE`, `SECRETS_BRANCH`, `SECRETS_WAIT` and the ones BF-73's day sets) and none added; each site's plain-text vars were unchanged. The day recorded `5f11e9a0` for all three sites, and `readers.py check m4a 32.38,18.11,32.17` then answered `readers ok` |
| `plain` on r1's repository | 07:30 | not counted: r1's repository was deleted at r1's teardown, so every read answered 404 (`plain-2-norepo.log`) |
| `repo` (r2) | 07:32 | PASS (5 checks): m3org/f160-r2 with pull request A; m3-ci's AgentApp flag saved and removed (204) |
| `plain` (r2, against r1's pre-day `base`) | 07:34 | **PASS (6 of 6)**: the user's release, upload and review comment replies, and the reads of the release, the asset and GraphQL's `release(tagName:)`, equal r1's `base` once ids, times, tags, the repository name and its commit ids are masked. The first try failed on `target_commitish`, each repository's own `main` commit, which the cross-row mask now covers. The pull request's comment and review lists hold other rows' entries, so they compare only within one row (they did in r1's `plain`) |
| `app` (r2) | 07:35 | **PASS (5 of 5)**: m3-ci's release create **201, author `m3-ci[bot]` type `Bot`**; its review comment **201, user `m3-ci[bot]` type `Bot`**; `GET releases/{id}`, `pulls/{n}/comments` and `pulls/{n}/reviews` name the bot. The upload is skipped: **asset upload: F163, next edge day** |
| Teardown | 07:35 | PASS: m3org/f160-r2 deleted; m3-ci's flag restored (200, read back equal); the sweep found no shard container running, and a minute later every graft-m4a gitshard app and `graft-runners-runnerbox` had 0 running |

graft-m4a after the row: sites `1c5107c5`, `4de6dd2f`, `9fecc508` (`5f11e9a0`), edge `316db4b1` with 47 formats
(32.35 to 32.38, 18.11 and 32.17 among them). An App's release create and review comment no longer answer 503.

### Spend

$0.19 from 06:40:58Z (r1 and r2 together, the site day included; graft-m4a $0.19, `graft-agents-m4a-` $0, graft-runners
$0.0), against the $1.50 stop.

## Plan r3: the combined graft-m4a day (F162, F163, F165, and F168 if it is ready)

The lead's ruling (2026-11-30): one m4a day from a main head the lead names, carrying F162 (elect-self, edge), F163
(the App upload gate, edge), F165 (a missed answer counts as no evidence, edge) and, if ready, F168 (spare lapse,
site). If F165 is not on main by 12:00Z, the lead sends whatever head is ready. **Stop: $1.50**, counted from r3's
`repo` step. $0 until the head arrives. Rows go in `tests/am3/raw/f160-r3/`.

None of these fixes adds a repository format, so `edge` runs with `ADDFMT=""`. The F167 guard
(`tests/m4/wp3/readers.py`) still runs on any format a day adds; with none added it passes trivially, and the sites'
record (`5f11e9a0`) stays the one the next format-adding day reads until this day's site step records the new head.

Order, each step refused past the stop:
1. `state`: sites a `1c5107c5`, b `4de6dd2f`, c `9fecc508` (`5f11e9a0`); edge `316db4b1` with 47 formats.
2. `repo`: m3org/f160-r3 with pull request A; m3-ci's AgentApp flag saved and removed.
3. `base` with `F160_LIVE=1`: a user's release, upload and review comment, and their reads, saved raw. The App's release
   and comment are 201 by `m3-ci[bot]` (32.38 is live), and its upload is **403 "Resource not accessible by
   integration"** (F163 not yet live).
4. `edge` with `ADDFMT=""`: the head's edge with the live 47 formats, nothing added. The binding diff must show no
   plain-text var moved (`EDGE DIFF` otherwise), and edgever must exit 0. This ships F162, F163 and F165.
5. `site`: a site day from the head with test-faults. Every live `GRAFTYARD_*` flag of site a is kept and none added,
   and each site's vars are diffed before and after. It ships F161's `CLAIM_WAIT` and F168 if present, and records the
   head for F167's guard.
6. `plain`: byte-identical reads of `base`'s objects, and the same user writes equal to `base`'s, masked. A difference
   is a FAIL, and the row stops.
7. `app` without `F160_NO_UPLOAD`: the App's release create, **asset upload** and review comment each 201 naming
   `m3-ci[bot]` with type `Bot`, and read back over REST. The asset's uploader is read from `GET releases/{id}`'s
   `assets` and from `GET releases/assets/{id}`. This is the F160 cell F163 closes.
8. `smoke`: a repository create 201, read back, deleted.
9. `teardown`, then a second running-instance check a minute later on all three m4a gitshard apps and on runnerbox,
   since r1 saw a late restart.
10. `cost`.

Estimate: edge day $0.01 to $0.03, site day $0.02 to $0.08, two repositories' shards warm for about 20 minutes $0.05 to
$0.20, calls $0.01, runner account $0. **Total $0.08 to $0.32**, against the $1.50 stop.
