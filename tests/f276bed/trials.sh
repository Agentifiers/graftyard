#!/usr/bin/env bash
# F276 bed, N trials under load (`load.mjs`, BF-62's mix at IN_FLIGHT, default 24): each trial arms one thrown import
# in site 0's isolate at AT s (glue.mjs INJECT, default getTime) and drives the group for SECONDS. Per trial it prints
# the 5xx after the throw and, from the log lines the trial wrote, the new instances, the handler's line, "Module
# terminated" answers, traps and stale calls. The site build must already carry the glue rewrite (`glue.mjs`).
#   bash tests/f276bed/trials.sh <bed dir> <log> [N=8] [SECONDS=20] [AT=6]
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
B=$1 LOG=$2 N=${3:-8} SECONDS_=${4:-20} AT=${5:-6} F=${FRONT:-http://127.0.0.1:8811}
for t in $(seq "$N"); do
  L=$(wc -l <"$LOG")
  out=$(IN_FLIGHT=${IN_FLIGHT:-24} timeout $((SECONDS_ + 40)) node "$here/load.mjs" "$F" "$B" "$SECONDS_" "$AT" 2>&1)
  sleep 2
  new=$(tail -n +$((L + 1)) "$LOG" | sed 's/\x1b\[[0-9;]*m//g')
  c() { printf '%s\n' "$new" | grep -c "$1"; }
  fivexx=$(printf '%s\n' "$out" | sed -n 's/^5xx from the throw //p')
  after=$(printf '%s\n' "$out" | sed -n 's/^from the throw //p')
  printf '%s\n' "$out" >"${OUT:-/dev/null}.$t"
  echo "trial $t: 5xx after the throw $fivexx, statuses $after (0 = no answer in 60 s); new instances $(c 'F276 new instance'), handler $(c 'instance terminated: the next entry'), Module terminated $(( $(c 'Uncaught Error: Module terminated') / 2 )), out of bounds $(c 'out of bounds'), null function $(c 'null function'), unreachable $(c 'RuntimeError: unreachable'), previous instance $(( $(c 'previous WASM instance') / 2 )), stale object $(c 'stale object')"
done
