#!/usr/bin/env bash
# F168's hosted cell on graft-m6a (the orchestrator's ruling, 2026-12-01): one read of every site's and the spare's
# gitshard application, every active instance with its name, state, started_at and updated_at, saved raw (scrubbed:
# the image name carries the account id) to <raw>/containers-<tag>.json, and one summary line printed.
#   bash tests/m6/hosted/f168-read.sh <raw folder> <tag>
set -uo pipefail
R=${1:?raw folder}; TAG=${2:?tag}
source "$(dirname "${BASH_SOURCE[0]}")/bf50.sh" >/dev/null 2>&1
at=$(date -u +%FT%TZ)
out='{}'
for app in $(api /containers/applications | jq -r '.result[]? | select(.name|test("^graft-m6a-(site-[abc]|spare-wnam)-gitshard$")) | "\(.id)=\(.name)"'); do
  id=${app%%=*}; name=${app#*=}
  rows=$(api "/containers/applications/$id/instances-v2?state=active&per_page=1000" |
    jq -c '[.result[]? | {name, state: .status.state, started_at, updated_at: .status.updated_at, location: .location.name}]')
  out=$(jq -c --arg n "$name" --argjson r "$rows" '. + {($n): $r}' <<<"$out")
done
jq -c --arg at "$at" --arg tag "$TAG" '{at: $at, tag: $tag, apps: .}' <<<"$out" | scrub >"$R/containers-$TAG.json"
jq -c '{at, tag, running: (.apps | map_values([.[] | select(.state == "running")] | length)),
  active: (.apps | map_values(length))}' "$R/containers-$TAG.json"
