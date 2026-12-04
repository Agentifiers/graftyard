#!/bin/bash
# M7-WP12's GC-on row on graft-m2b (tests/m7/results/gcon.md): the resources BF-84's days need beyond the scripts, made
# fresh and removed at the end, on the lead's GO with a $2 stop. Run from the repository root:
#
#   bash tests/m7/wp12/gcon.sh setup|teardown|state
#
# - setup: the read token (R2 Storage Read, Account Analytics Read, Workers Scripts Read, and Workers Containers Read
#   for F279's vCPU alarm), the catalog token (Basin SQL Read, Data Catalog Write, R2 Storage Read and Write), the
#   Secrets Store secrets graft-m2b-bf84-read-token, -pager-dest (a webhook.site bin) and -executor-trip (not a seed,
#   so every executor run pages); the SLO bucket graft-m2b-slo with Basin Catalog, the stream graft_m2b_slo from
#   tests/m7/wp12/slo-schema.json, the sink graft_m2b_slo_sink (table graftyard.slo_gcon: graftyard.slo was left in the catalog by BF-84, and a sink cannot write an existing table) and the pipeline graft_m2b_slo_pipe.
#   Each step keeps what an earlier run of it made. The stream id goes to $W/stream.id for days.sh's edge day.
# - teardown: all of the above deleted, the bucket emptied first. SLO_TABLE names the sink's table (default slo_gcon;
#   a sink cannot write a table an earlier row left in the catalog).
# Token and secret values stay in 0600 files under ~/.graft-m2b/bf84 and are never printed.
set -uo pipefail
PH=${1:?phase}
REPO=$(cd "$(dirname "$0")/../../.." && pwd)
W=$HOME/.graft-m2b/bf84; mkdir -p "$W"; chmod 700 "$W"
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -m 120 -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
STORE=$(api /secrets_store/stores | jq -r '.result[] | select(.name | startswith("graft-ops-01m6")) | .id')
WR() { (cd "$REPO/tests/m0" && npx wrangler "$@" 2>&1 | grep -v -e 'Proxy environment' -e '^$' -e WARNING); }
BUCKET=graft-m2b-slo STREAM=graft_m2b_slo SINK=graft_m2b_slo_sink PIPE=graft_m2b_slo_pipe

mint() {
  local name=$1; shift
  if jq -e .success "$W/$name.json" >/dev/null 2>&1; then echo "{\"mint\": \"$name\", \"kept\": true}"; return; fi
  local groups; groups=$(printf '{"id":"%s"},' "$@"); groups="[${groups%,}]"
  ( umask 077
    jq -nc --arg n "$name" --arg a "com.cloudflare.api.account.$CLOUDFLARE_ACCOUNT_ID" --argjson g "$groups" \
      '{name: $n, policies: [{effect: "allow", resources: {($a): "*"}, permission_groups: $g}]}' |
      api /tokens -X POST -H 'content-type: application/json' --data-binary @- >"$W/$name.json" )
  jq -c --arg n "$name" '{mint: $n, ok: .success, errors: [.errors[]?.code]}' "$W/$name.json"
}
secret_id() { api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -r --arg n "$1" '.result[] | select(.name == $n) | .id'; }
# put_secret <name> <file holding {"value": ...}>
put_secret() {
  [ -n "$(secret_id "$1")" ] && { echo "{\"secret\": \"$1\", \"kept\": true}"; return; }
  jq -c --arg n "$1" '[{name: $n, value: .value, scopes: ["workers"]}]' "$2" |
    api "/secrets_store/stores/$STORE/secrets" -X POST -H 'content-type: application/json' --data-binary @- |
    jq -c --arg n "$1" '{secret: $n, ok: .success, errors: [.errors[]?.code]}'
}
stream_id() { api /pipelines/v1/streams?per_page=100 | jq -r --arg n "$STREAM" '.result[]? | select(.name == $n) | .id'; }

case $PH in
setup)
  # Permission groups by name (GET /accounts/{id}/tokens/permission_groups).
  PG=$(api /tokens/permission_groups)
  pg() { for n in "$@"; do echo "$PG" | jq -r --arg n "$n" '.result[] | select(.name == $n) | .id'; done; }
  mint graft-m2b-bf84-read $(pg "Workers R2 Storage Read" "Account Analytics Read" "Workers Scripts Read" "Workers Containers Read")
  mint graft-m2b-bf84-catalog $(pg "Workers R2 SQL Read" "Workers R2 Data Catalog Write" "Workers R2 Storage Read" "Workers R2 Storage Write")
  ( umask 077; jq -c '{value: .result.value}' "$W/graft-m2b-bf84-read.json" >"$W/read.value"
    [ -s "$W/webhook.json" ] || curl -s -m 30 -X POST https://webhook.site/token -H 'content-type: application/json' \
      --data '{"default_status": 200, "expiry": false}' >"$W/webhook.json"
    jq -c '{value: ({kind: "webhook", url: "https://webhook.site/\(.uuid)"} | tojson)}' "$W/webhook.json" >"$W/dest.value"
    echo '{"value": "not-a-seed: every executor run pages"}' >"$W/trip.value" )
  put_secret graft-m2b-bf84-read-token "$W/read.value"
  put_secret graft-m2b-bf84-pager-dest "$W/dest.value"
  put_secret graft-m2b-bf84-executor-trip "$W/trip.value"
  api "/r2/buckets/$BUCKET" | jq -e .success >/dev/null || WR r2 bucket create "$BUCKET" | tail -2
  WR basin catalog enable "$BUCKET" | tail -2
  [ -n "$(stream_id)" ] || WR basin pipelines streams create "$STREAM" --schema-file "$REPO/tests/m7/wp12/slo-schema.json" \
    --http-enabled false | tail -3
  WR basin pipelines sinks list | grep -q "$SINK" || WR basin pipelines sinks create "$SINK" --type r2-data-catalog \
    --bucket "$BUCKET" --namespace graftyard --table "${SLO_TABLE:-slo_gcon}" --roll-interval 60 \
    --catalog-token "$(jq -r .result.value "$W/graft-m2b-bf84-catalog.json")" | tail -3
  WR basin pipelines list | grep -q "$PIPE" || WR basin pipelines create "$PIPE" --sql "INSERT INTO $SINK SELECT * FROM $STREAM" | tail -3
  stream_id >"$W/stream.id"; echo "stream id: $( [ -s "$W/stream.id" ] && echo written || echo MISSING)"
  ;;
teardown)
  WR basin pipelines delete "$PIPE" --force | tail -1
  WR basin pipelines sinks delete "$SINK" --force | tail -1
  WR basin pipelines streams delete "$STREAM" --force | tail -1
  yes | WR basin catalog disable "$BUCKET" | tail -1
  # Empty the bucket (objects, then open multipart uploads), then delete it.
  python3 - "$BUCKET" <<'PY'
import json, os, sys, urllib.request
b = sys.argv[1]
base = f"https://api.cloudflare.com/client/v4/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/r2/buckets/{b}"
H = {"authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}"}
def call(path, method="GET"):
    try:
        return json.load(urllib.request.urlopen(urllib.request.Request(base + path, method=method, headers=H), timeout=60))
    except urllib.error.HTTPError as e:
        return json.loads(e.read() or b"{}")
n = 0
while True:
    keys = [o["key"] for o in call("/objects?per_page=1000").get("result") or []]
    if not keys:
        break
    for k in keys:
        call("/objects/" + urllib.parse.quote(k, safe=""), "DELETE"); n += 1
print(json.dumps({"bucket": b, "objects_deleted": n}))
PY
  WR r2 bucket delete "$BUCKET" | tail -1
  for n in graft-m2b-bf84-read-token graft-m2b-bf84-pager-dest graft-m2b-bf84-executor-trip; do
    id=$(secret_id "$n"); [ -n "$id" ] && api "/secrets_store/stores/$STORE/secrets/$id" -X DELETE | jq -c --arg n "$n" '{delete: $n, ok: .success}'
  done
  for n in graft-m2b-bf84-read graft-m2b-bf84-catalog; do
    id=$(api "/tokens?per_page=50" | jq -r --arg n "$n" '.result[] | select(.name == $n) | .id')
    [ -n "$id" ] && api "/tokens/$id" -X DELETE | jq -c --arg n "$n" '{revoke: $n, ok: .success}'
    rm -f "$W/$n.json"
  done
  [ -s "$W/webhook.json" ] && curl -s -m 30 -o /dev/null -w '{"webhook_bin_delete": %{http_code}}\n' -X DELETE \
    "https://webhook.site/token/$(jq -r .uuid "$W/webhook.json")" && rm -f "$W/webhook.json"
  rm -f "$W/read.value" "$W/dest.value" "$W/trip.value" "$W/stream.id"
  ;;
state)
  echo "tokens: $(api '/tokens?per_page=50' | jq -c '[.result[] | select(.name | startswith("graft-m2b-bf84")) | .name]')"
  echo "secrets: $(api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -c '[.result[] | select(.name | startswith("graft-m2b-bf84")) | .name]')"
  echo "bucket: $(api "/r2/buckets/$BUCKET" | jq -c '{exists: .success}')"
  echo "streams: $(api /pipelines/v1/streams?per_page=100 | jq -c --arg n "$STREAM" '[.result[]? | select(.name == $n) | .name]')"
  ;;
*) echo "phase: setup teardown state"; exit 2 ;;
esac
