#!/bin/bash
# The GC-on row's watch loop on graft-m2b (tests/m7/results/gcon2.md), run as a supervised orb service:
#
#   amp orb service start gcon-watch --command "bash tests/m7/wp12/watch.sh"
#
# Every 2 minutes: bf84.mjs `watch` (the leader's GC read, the doomed packs per bucket, whether a doomed blob fetches)
# and `caches` (each bucket's clone-cache, archive-cache and compose/ entries against the cut, and the answers-cut
# record). Logs go to tests/m7/raw/$BF84_RAW/, the workers subdomain scrubbed.
set -u
REPO=$(cd "$(dirname "$0")/../../.." && pwd)
O=$REPO/tests/m7/raw/${BF84_RAW:-gcon2}; mkdir -p "$O"
export GRAFT_EDGE=https://graft-m2b-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
scrub() { sed -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g"; }
while true; do
  timeout 300 node "$REPO/tests/m7/wp12/bf84.mjs" watch 2>&1 | scrub >>"$O/watch.log"
  timeout 300 node "$REPO/tests/m7/wp12/bf84.mjs" caches 2>&1 | scrub >>"$O/caches.log"
  sleep 120
done
