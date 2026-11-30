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

- Sites a, b and c already run `a8631a1e`, which reads 32.38. So the row has no site day.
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
