#!/usr/bin/env bash
# M7-WP7's hosted restore row (`tests/m7/results/m7-wp7-restore.md`): one install of the pair torn down, in
# `deploy/install/README.md`'s order as tests/m7/hosted/bf64.sh does: its git shards (teardown.py --sweep through the
# test edge), queue consumers, scripts (force), container applications, buckets (emptied first), queues; then a
# read-back of every kind by prefix. `vault` instead tears down the vault account's bucket (lock rules cleared,
# emptied, deleted) and script.
#   bash tests/m7/wp7/teardown.sh <prefix> <bed token file> <edge url>   e.g. graft-m7r-src
#   bash tests/m7/wp7/teardown.sh vault <bucket> <script>                 under CLOUDFLARE_VAULT_*
set -uo pipefail
P=${1:?prefix}
if [ "$P" = vault ]; then
  A=$CLOUDFLARE_VAULT_ACCOUNT_ID; T=CLOUDFLARE_VAULT_API_TOKEN; B=${2:?bucket}; S=${3:?script}
  r2() { R2_ACCOUNT=$A R2_TOKEN_VAR=$T python3 tests/m5/vaulthosted/r2.py "$B" "$@" | tail -1; }
  r2 lock-clear; r2 empty; r2 bucket-delete
  curl -s -X DELETE -H "Authorization: Bearer ${!T}" "https://api.cloudflare.com/client/v4/accounts/$A/workers/scripts/$S?force=true" |
    jq -c --arg s "$S" '{script: $s, deleted: .success, errors: [.errors[]?.code]}'
  sleep 5
  curl -s -H "Authorization: Bearer ${!T}" "https://api.cloudflare.com/client/v4/accounts/$A/r2/buckets?per_page=1000" |
    jq -c --arg b "$B" '{vault_bucket_left: [.result.buckets[].name | select(. == $b)]}'
  curl -s -H "Authorization: Bearer ${!T}" "https://api.cloudflare.com/client/v4/accounts/$A/workers/scripts" |
    jq -c --arg s "$S" '{vault_script_left: [.result[].id | select(. == $s)]}'
  exit 0
fi
TOK=${2:?bed token file}; EDGE=${3:?edge url}
A=$CLOUDFLARE_ACCOUNT_ID
api() { local p=$1; shift; curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "https://api.cloudflare.com/client/v4/accounts/$A$p" "$@"; }
INSTALL=$P GRAFT_EDGE=$EDGE BED_TOKEN_FILE=$TOK python3 tests/fanout/teardown.py --sweep 2>&1 | tail -3
queues() { api "/queues?per_page=1000" | jq -r --arg p "$P" '.result[] | select(.queue_name | startswith($p)) | .queue_id'; }
for q in $(queues); do
  for c in $(api "/queues/$q/consumers" | jq -r '.result[]?.consumer_id'); do api "/queues/$q/consumers/$c" -X DELETE | jq -c '{consumer_deleted: .success}'; done
done
for s in $(api /workers/scripts | jq -r --arg p "$P" '.result[].id | select(startswith($p))'); do
  api "/workers/scripts/$s?force=true" -X DELETE | jq -c --arg s "$s" '{script: $s, deleted: .success, errors: [.errors[]?.code]}'
done
for a in $(api /containers/applications | jq -r --arg p "$P" '.result[] | select(.name | startswith($p)) | .id'); do
  api "/containers/applications/$a" -X DELETE | jq -c '{container_app_deleted: .success}'
done
for b in $(api "/r2/buckets?per_page=1000" | jq -r --arg p "$P" '.result.buckets[] | select(.name | startswith($p)) | .name'); do
  echo "$b: $(R2_ACCOUNT=$A R2_TOKEN_VAR=CLOUDFLARE_API_TOKEN python3 tests/m5/vaulthosted/r2.py "$b" empty | tail -1)"
  echo "$b: $(R2_ACCOUNT=$A R2_TOKEN_VAR=CLOUDFLARE_API_TOKEN python3 tests/m5/vaulthosted/r2.py "$b" bucket-delete | tail -1)"
done
for q in $(queues); do api "/queues/$q" -X DELETE | jq -c '{queue_deleted: .success}'; done
sleep 10
echo "read-back $P: scripts $(api /workers/scripts | jq -c --arg p "$P" '[.result[].id | select(startswith($p))]')" \
  "containers $(api /containers/applications | jq -c --arg p "$P" '[.result[] | select(.name | startswith($p)) | .name]')" \
  "buckets $(api "/r2/buckets?per_page=1000" | jq -c --arg p "$P" '[.result.buckets[] | select(.name | startswith($p)) | .name]')" \
  "queues $(api "/queues?per_page=1000" | jq -c --arg p "$P" '[.result[] | select(.queue_name | startswith($p)) | .queue_name]')"
