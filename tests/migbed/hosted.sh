#!/usr/bin/env bash
# REST `/migrations` hosted on graft-m7w4 (M7-WP6 piece 2b; the lead's GO, stop $1 from WP4's handover read): two edge
# days on `graft-m7w4-edge` and nothing else of the install's. Steps, each its own call:
#
#   tests/migbed/hosted.sh on      # edge day: WP4's deploy-edge.mjs line plus --var GRAFTYARD_MIGRATIONS=1
#   tests/migbed/hosted.sh seed    # tests/migbed/seed.mjs through /_bed/identity (m7x names)
#   tests/migbed/hosted.sh drive   # tests/migbed/driver.py against the edge
#   tests/migbed/hosted.sh off     # edge day: WP4's line as it was, then all 12 paths 404
#   tests/migbed/hosted.sh meter   # the graft-m7w4- prefix meter since WP4's start
#
# $H (default ~/.graft-m7w4x) holds WP4's handover files: sites.json, install.toml, formats.txt, bed.token,
# deploy.cmd (the exact deploy-edge.mjs argument list after `node tests/m1/integ/deploy-edge.mjs`, one line) and
# start.iso. Logs go to $H/row. No token reaches argv or the output.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
H=${H:-$HOME/.graft-m7w4x}; mkdir -p "$H/row"; chmod 700 "$H"
EDGE_NAME=graft-m7w4-edge
EDGE="https://$EDGE_NAME.$CF_WORKERS_SUBDOMAIN.workers.dev"
log() { tee -a "$H/row/$1.log"; }
stamp() { date -u +%FT%TZ; }
source "$root/tests/fanout/live.sh"

deploy() {  # deploy <extra args...>: WP4's line, run from its sites.json and install.toml copies here
  live_guard "$EDGE_NAME"
  # deploy.cmd names WP4's paths; ours are the same files under $H.
  local args; args=$(sed -e "s#[^ ]*/sites\.json#$H/sites.json#; s#[^ ]*/install\.toml#$H/install.toml#" \
    -e "s#\$(cat [^)]*formats\.txt)#$(cat "$H/formats.txt")#" "$H/deploy.cmd")
  eval "node \"$root/tests/m1/integ/deploy-edge.mjs\" $args \"\$@\""
}

paths() {  # every route and the download, as edgeboot sends them; prints each status. $1: the routes' status, $2 the
  # download's (default $1): on, the routes are 401 with no token and the download 404 for owner 100, who does not exist
  local ok=1 m p c want
  for r in "GET /api/v3/orgs/o/migrations" "POST /api/v3/orgs/o/migrations" "GET /api/v3/orgs/o/migrations/1" \
    "GET /api/v3/orgs/o/migrations/1/archive" "DELETE /api/v3/orgs/o/migrations/1/archive" \
    "DELETE /api/v3/orgs/o/migrations/1/repos/r/lock" "GET /api/v3/orgs/o/migrations/1/repositories" \
    "GET /api/v3/user/migrations" "POST /api/v3/user/migrations" "GET /api/v3/user/migrations/1/archive" \
    "GET /api/v3/user/migrations/1/repositories" "GET /_services/migration/100/1/00000000000000000000000000000000"; do
    m=${r%% *}; p=${r#* }
    c=$(curl -s -m 30 -X "$m" -o /dev/null -w '%{http_code}' -H 'accept: application/json' "$EDGE$p")
    want=$1; [ "${p#/_services/}" != "$p" ] && want=${2:-$1}
    echo "$m $p: $c"; [ "$c" = "$want" ] || ok=0
  done
  [ $ok = 1 ] && echo "PASS: the routes answer $1, the download ${2:-$1}" || echo "FAIL: want $1 on every route, ${2:-$1} on the download"
}

case "${1:-}" in
  on) { stamp; deploy --var GRAFTYARD_MIGRATIONS=1; sleep 20; echo "unauthenticated paths now:"; paths 401 404; } 2>&1 | log on ;;
  seed) { stamp; node "$here/seed.mjs" "$EDGE" "$H/bed.token" "$H/row"; } 2>&1 | log seed ;;
  drive) { stamp; python3 "$here/driver.py" "$EDGE" "$H/row"; } 2>&1 | log drive ;;
  off) { stamp; deploy; sleep 20; paths 404; } 2>&1 | log off ;;
  meter) PREFIX=graft-m7w4- timeout 120 python3 "$root/tests/fanout/acctcost.py" "$(cat "$H/start.iso")" | head -n 1 | tee -a "$H/row/spend.jsonl" ;;
  *) sed -n '2,13p' "$0"; exit 2 ;;
esac
