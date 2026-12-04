#!/usr/bin/env bash
# BF-65 hosted on graft-m7w4 (M7-WP6 pieces 1 and 2a; the lead's GO, stop $2 from WP4's handover read): edge days on
# `graft-m7w4-edge` and nothing else of the install's. Steps, each its own call:
#
#   tests/importbed/hosted.sh on      # edge day: main's edge, WP4's deploy-edge.mjs line with 32.56, 18.20, 20.8,
#                                     # 20.5 and 21.12 added to formats.txt, and GRAFTYARD_MIGRATIONS=1
#   tests/importbed/hosted.sh site-on # site day: WP4's site line (site.cmd) plus GRAFTYARD_ACTIVITY=1 and
#                                     # GRAFTYARD_PUSH_TRIGGER=1 (and --run-key $RUN_KEY when set), run from
#                                     # $SITE_TREE (WP4's tree, prebuilt)
#   tests/importbed/hosted.sh drive   # tests/importbed/drive.mjs against the edge (m7y names)
#   tests/importbed/hosted.sh off     # edge day: WP4's line as it was (formats.txt unchanged)
#   tests/importbed/hosted.sh site-off # site day: WP4's site line as it was
#   tests/importbed/hosted.sh meter   # the graft-m7w4- prefix meter since WP4's start
#
# $H (default ~/.graft-m7w4y) holds WP4's handover files: sites.json, install.toml, formats.txt, bed.token, deploy.cmd
# (the deploy-edge.mjs argument list after `node tests/m1/integ/deploy-edge.mjs`, one line), site.cmd (the
# deploy.mjs argument list after `node workers/site/deploy.mjs`, one line) and start.iso. Logs and
# drive.mjs's state go to $H/row. No token reaches argv or the output.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
H=${H:-$HOME/.graft-m7w4y}; mkdir -p "$H/row"; chmod 700 "$H"
EDGE_NAME=graft-m7w4-edge
EDGE="https://$EDGE_NAME.$CF_WORKERS_SUBDOMAIN.workers.dev"
# The import's own formats, 20.5 (`IdentityOp::Email`, which the accounts stage sends) and 21.12 (`CreateRunPush`, the
# run control's), each added only where formats.txt lacks it.
IMPORT_FORMATS=32.56,18.20,20.8,20.5,21.12
with_import() { python3 -c 'import sys; o=[]; [o.append(f) for f in sys.argv[1].split(",") if f and f not in o]; print(",".join(o))' "$1,$IMPORT_FORMATS"; }
log() { tee -a "$H/row/$1.log"; }
stamp() { date -u +%FT%TZ; }
source "$root/tests/fanout/live.sh"

deploy() {  # deploy <formats> <extra args...>: WP4's line from its files here, with FORMATS_ENABLED=<formats>
  live_guard "$EDGE_NAME"
  local f=$1; shift
  local args; args=$(sed -e "s#[^ ]*/sites\.json#$H/sites.json#; s#[^ ]*/install\.toml#$H/install.toml#" \
    -e "s#\$(cat [^)]*formats\.txt)#$f#" "$H/deploy.cmd")
  # EDGE_TREE: the checkout whose deploy-edge.mjs builds the edge (main's), else this one.
  eval "node \"${EDGE_TREE:-$root}/tests/m1/integ/deploy-edge.mjs\" $args \"\$@\""
}

site() {  # site <extra args...>: WP4's site line from $SITE_TREE, whose workers/site/build is WP4's bundle
  local t=${SITE_TREE:?WP4s tree with workers/site/build}
  for n in a b c; do live_guard "graft-m7w4-site-$n"; done
  local args; args=$(sed -e "s#[^ ]*/sites\.json#$H/sites.json#; s#[^ ]*/install\.toml#$H/install.toml#" "$H/site.cmd")
  (cd "$t" && eval "node workers/site/deploy.mjs $args \"\$@\"")
}

case "${1:-}" in
  site-on) { stamp; site --var GRAFTYARD_ACTIVITY=1 --var GRAFTYARD_PUSH_TRIGGER=1 ${RUN_KEY:+--run-key "$RUN_KEY"}; } 2>&1 | log site-on ;;
  site-off) { stamp; site; } 2>&1 | log site-off ;;
  on) { stamp; base=$(tr -d '\n' <"$H/formats.txt"); deploy "$(with_import "$base")" --var GRAFTYARD_MIGRATIONS=1; sleep 20
        echo "migrations list unauthenticated now (401 expected):"
        curl -s -m 30 -o /dev/null -w '%{http_code}\n' "$EDGE/api/v3/user/migrations"; } 2>&1 | log on ;;
  drive) { stamp; node "$here/drive.mjs" "$EDGE" "$H/bed.token" "$H/row"; } 2>&1 | log drive ;;
  off) { stamp; deploy "$(tr -d '\n' <"$H/formats.txt")"; sleep 20
         curl -s -m 30 -o /dev/null -w 'migrations list: %{http_code} (404 expected)\n' "$EDGE/api/v3/user/migrations"; } 2>&1 | log off ;;
  meter) PREFIX=graft-m7w4- timeout 120 python3 "$root/tests/fanout/acctcost.py" "$(cat "$H/start.iso")" | head -n 1 | tee -a "$H/row/spend.jsonl" ;;
  *) sed -n '2,13p' "$0"; exit 2 ;;
esac
