#!/usr/bin/env bash
# F276 bed, one trial: rewrite the running bed's site glue (glue.mjs, with INJECT and FIX from the environment), wait
# for wrangler to reload it, lead the repository group with a git advertisement, make one site-0 import throw inside
# wasm, then drive the group for SECONDS (PAR loops, default 6, each a git advertisement and each member's /status every second) and count, in the
# log lines written since: traps (`memory access out of bounds`, `unreachable`), stale calls ("previous WASM instance",
# "stale object"), new instances, and whether a leader answered at the end.
#   INJECT=setTimeout [FIX=1] bash tests/f276bed/ab.sh <bed dir> <site build dir> <log> [SECONDS=60]
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
B=$1 S=$2 LOG=$3 SECONDS_=${4:-60} F=${FRONT:-http://127.0.0.1:8811}
node "$here/glue.mjs" "$S" || exit 1
sleep 8
T=$(node -e "console.log(require('$B/seed.json').token)")
refs() { curl -s -m 30 -o /dev/null -w "%{http_code}" -u "x:$T" -H "x-cw-edge: 0" "$F/cw/r.git/info/refs?service=git-upload-pack"; }
roles() { for s in 0 1 2; do curl -s -m 20 "$F/m?site=$s&chain=repo:65536&path=/status" | python3 -c "import json,sys
try: v=json.load(sys.stdin); print(v.get('role') or 'ERR', end=' ')
except Exception: print('ERR', end=' ')"; done; }
echo "before: refs $(refs), roles $(roles)"
L=$(wc -l <"$LOG")
curl -s "$F/f276throw?n=1" >/dev/null
end=$((SECONDS + SECONDS_))
drive() { while [ $SECONDS -lt $end ]; do refs >/dev/null; roles >/dev/null; sleep 1; done; }
for _ in $(seq "${PAR:-6}"); do drive & done
wait
echo "after: refs $(refs), roles $(roles)"
new=$(tail -n +$((L + 1)) "$LOG")
printf '%s\n' "$new" >"${OUT:-/dev/null}"
count() { printf '%s\n' "$new" | grep -c "$1"; }
echo "out of bounds $(count 'memory access out of bounds'), unreachable $(count 'RuntimeError: unreachable'), previous instance $(count 'previous WASM instance'), null function $(count 'null function'), stale object $(count 'stale object'), new instances $(count 'F276 new instance'), refused $(count 'this call of the old one is refused'), Reinitializing $(count 'Reinitializing'), module terminated $(count 'Module terminated'), 5xx $(count ' 50[0-9] ')"
