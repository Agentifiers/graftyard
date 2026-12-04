#!/usr/bin/env bash
# F276's bed (`decisions/OPEN-QUESTIONS.md`, F276): BF-62's trapping member at its size, in local workerd on the site's
# and the edge's own builds (test-faults). tests/coldwrite's three site scripts, one edge and its front, seeded with
# its owner, repository and PAT (`seed.mjs`); `site.mjs` here adds `/m` (one raw member call) and `/f276throw`. Then a
# git advertisement makes `repo:65536` through the edge (`ensure_group`, with its owner), and `seedrows.mjs` puts
# 1,800-byte comment rows on each member until its SQLite passes TARGET (default 422 MB, BF-62's), as
# tests/m7/wp4/seedrows.mjs did on graft-m7w4. The bed stays up; `ab.sh` then runs one trial against it.
#   B=<dir on disk> bash tests/f276bed/run.sh      # /tmp is too small for three 422 MB members
# Needs worker-build and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8811}; W=$root/tests/m0/node_modules/.bin/wrangler; B=${B:?set B to a directory on disk}
mkdir -p "$B"
cp "$here/site.mjs" "$here/seedrows.mjs" "$B/"
sed 's#if (url.pathname === "/mk") return#if (["/mk", "/m", "/f276throw"].includes(url.pathname)) return#' \
  "$root/tests/coldwrite/driver.mjs" >"$B/driver.mjs"
# coldwrite's run.sh builds both scripts into $B, writes the configs and seeds; it copies its own site.mjs and
# driver.mjs over ours, so run it with KEEP=1 and copy ours back (wrangler reloads them).
B=$B KEEP=1 EDGES=1 CALL_MS=0,0,0 P=$P bash "$root/tests/coldwrite/run.sh" || exit 1
cp "$here/site.mjs" "$B/site.mjs"
sed 's#if (url.pathname === "/mk") return#if (["/mk", "/m", "/f276throw"].includes(url.pathname)) return#' \
  "$root/tests/coldwrite/driver.mjs" >"$B/driver.mjs"
sleep 8
F=http://127.0.0.1:$P
T=$(node -e "console.log(require('$B/seed.json').token)")
curl -s -o /dev/null -w "advertisement %{http_code}\n" -u "x:$T" -H "x-cw-edge: 0" "$F/cw/r.git/info/refs?service=git-upload-pack"
(cd "$B" && node seedrows.mjs "$F" repo:65536 "${TARGET:-422000000}") || exit 1
echo "bed up on $P in $B; site build in $B/site"
