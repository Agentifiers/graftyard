#!/usr/bin/env bash
# BM-6's span: stop graft-m6a's warm git shard containers without a graft-m6a script version (OPEN-QUESTIONS F168, the
# orchestrator's ruling of 2026-11-30). R67's lapse does not stop a move's warms on the sites' 70aa964b, so each
# move's warmed shards are torn down by hand: through each shard's own `/teardown`, from a scratch Worker named
# outside the install's prefix (`bm6-shardkill-scratch`, tests/fanout/shardkill), bound to every site script's
# `GitShard` by script_name, deployed with a one-time token in a 0600 secrets file and deleted at once. No graft-m6a
# script gets a version, and the span's version lists stay comparable to `before`.
#   bash tests/m6/hosted/bm6-shardkill.sh <raw folder> <tag> [min_up_s] [skip regex]
# Stops every running shard instance up at least min_up_s (default 600) whose name does not match the skip regex
# (shards a client still reads, such as the lifeboat's gate). Writes <raw>/kill-<tag>.jsonl, one line per shard, and
# prints one summary line: the counts before and after, the codes, and the Worker's lifetime.
set -uo pipefail
R=${1:?raw folder}; TAG=${2:?tag}; MIN=${3:-600}; SKIP=${4:-'^$'}
source "$(dirname "${BASH_SOURCE[0]}")/bf50.sh"
NAME=bm6-shardkill-scratch
counts() { api /containers/applications | jq -c '[.result[]? | select(.name|test("^graft-m6a-(site-[abc]|spare-wnam)-gitshard$")) | {(.name|sub("graft-m6a-";"")|sub("-gitshard";"")): .health.instances.active}] | add'; }
before=$(counts); now=$(date +%s)
# Each running instance up at least MIN seconds, as site and name.
targets=$(for app in $(api /containers/applications | jq -r '.result[]? | select(.name|test("^graft-m6a-(site-[abc]|spare-wnam)-gitshard$")) | .id'); do
  api "/containers/applications/$app/instances-v2?state=active&per_page=1000" |
    jq -r --argjson now "$now" --argjson min "$MIN" --arg skip "$SKIP" '.result[] | select(.status.state == "running")
      | select(($now - (.status.updated_at | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601)) >= $min) | select(.name | test($skip) | not) | .name'
done)
: >"$R/kill-$TAG.jsonl"
if [ -z "$targets" ]; then echo "{\"kill\":\"$TAG\",\"before\":$before,\"targets\":0}"; exit 0; fi
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
jq -n --arg main "$ROOT/tests/fanout/shardkill/index.js" --arg n $NAME '{name: $n, main: $main, compatibility_date: "2025-09-01",
  workers_dev: true, durable_objects: {bindings: [
  {name: "SHARD_0", class_name: "GitShard", script_name: "graft-m6a-site-a"},
  {name: "SHARD_1", class_name: "GitShard", script_name: "graft-m6a-site-b"},
  {name: "SHARD_2", class_name: "GitShard", script_name: "graft-m6a-site-c"},
  {name: "SHARD_3", class_name: "GitShard", script_name: "graft-m6a-spare-wnam"}]}}' >"$W/wrangler.json"
python3 -c "import secrets,os,json,sys;t=secrets.token_hex(24);d=sys.argv[1]
for n,b in (('secrets.json',json.dumps({'TOKEN':t})),('tok',t)):
  fd=os.open(f'{d}/{n}',os.O_WRONLY|os.O_CREAT,0o600);os.write(fd,b.encode());os.close(fd)" "$W"
up=$(date -u +%FT%TZ)
"$WRANGLER" deploy -c "$W/wrangler.json" --secrets-file "$W/secrets.json" >"$W/deploy.log" 2>&1 || { echo "{\"kill\":\"$TAG\",\"deploy\":\"failed\"}"; "$WRANGLER" delete $NAME --force >/dev/null 2>&1; exit 1; }
BASE="https://$NAME.$CF_WORKERS_SUBDOMAIN.workers.dev"; sleep 5
for n in $targets; do
  site=${n#git#}; site=${site%%#*}
  for t in 1 2 3 4 5 6; do
    c=$(curl -s -m 60 -X POST -H @- -o /dev/null -w '%{http_code}' "$BASE/?site=$site&name=$(jq -rn --arg n "$n" '$n|@uri')" <<<"x-t: $(cat "$W/tok")")
    [ "$c" = 200 ] && break; sleep 3
  done
  echo "{\"shard\":\"$n\",\"code\":\"$c\",\"at\":\"$(date -u +%FT%TZ)\"}" >>"$R/kill-$TAG.jsonl"
done
"$WRANGLER" delete $NAME --force >/dev/null 2>&1; down=$(date -u +%FT%TZ)
sleep 30
echo "{\"kill\":\"$TAG\",\"worker\":\"$NAME\",\"up\":\"$up\",\"down\":\"$down\",\"before\":$before,\"after\":$(counts),\"codes\":$(jq -s 'group_by(.code) | map({(.[0].code): length}) | add // {}' "$R/kill-$TAG.jsonl")}"
