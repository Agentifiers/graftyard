#!/usr/bin/env bash
# F276's trigger in the bed (`tests/m7/results/m7-wp4-bf62.md`, "F276's trigger"): how much Wasm memory site 0's
# member grows to when a fresh instance builds the tiers' named-account index, at the bed's 451 MB. Local workerd does
# not stop an isolate at 128 MB as Workers does (a bed trace read 292 MiB), so this reads the size the scan grew to.
# One thrown import (`glue.mjs` INJECT=getTime) makes the next entry start a new instance, whose Wasm memory starts
# small and only grows. Three issue comments then each need the accounts the repository names (a narrow write's
# answer, `family::named_accounts`), and the instance's `wasmMemMb` is read from `/stats`. Prints the size and fails
# above LIMIT MiB (default 96, under Workers' 128 MB with room for the rest of the member).
#   bash tests/f276bed/named.sh <bed dir> [front=http://127.0.0.1:8811]
set -uo pipefail
B=$1 F=${2:-http://127.0.0.1:8811} LIMIT=${LIMIT:-96}
tok=$(python3 -c "import json;print(json.load(open('$B/seed.json'))['token'])")
login=$(python3 -c "import json;print(json.load(open('$B/seed.json'))['login'])")
repo=$(python3 -c "import json;print(json.load(open('$B/seed.json'))['repo'])")
api() { curl -s -m 120 -o /dev/null -w '%{http_code}' -H 'host: cw.example' -H "authorization: token $tok" -H 'x-cw-edge: 0' \
  -H 'content-type: application/json' "$@"; }
mem() { curl -s -m 60 "$F/m?site=0&chain=repo:65536&path=/stats?summary=1" | python3 -c \
  "import json,sys;v=json.load(sys.stdin);print(v.get('wasmMemMb') or v.get('summary',{}).get('wasmMemMb'))"; }
echo "before: $(mem) MiB"
curl -s -m 20 "$F/f276throw?n=1" >/dev/null
# The next entry throws inside wasm (the armed import), and the one after it is served by a new instance.
curl -s -m 60 -o /dev/null "$F/m?site=0&chain=repo:65536&path=/status"
sleep 1
echo "new instance: $(mem) MiB"
codes=""
for i in 1 2 3; do
  codes+=" $(api -X POST "$F/api/v3/repos/$login/$repo/issues/1/comments" -d "{\"body\":\"named $i\"}")"
done
m=$(mem)
echo "comments:$codes; after: $m MiB (limit $LIMIT)"
python3 -c "import sys; sys.exit(0 if float('$m') <= $LIMIT else 1)" && echo PASS || { echo FAIL; exit 1; }
