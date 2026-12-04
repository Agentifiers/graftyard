#!/usr/bin/env bash
# BM-7's lifeboat-export restore, dry run in local workerd at $0 (`tests/m7/results/m7-wp7-lifeboat-restore-plan.md`,
# "Code at $0 before the row"): lifeboatbed's install feeds its lifeboat, step 9 exports the copy as a vault bucket on
# disk (`graftyard lifeboat export`), and a new install is restored from that export with restorebed's own destination
# path (`graftyard restore plan --dir` and `restore apply --dir`), then checked with `compare.py --entries`.
#
#   LB=<dir> bash tests/m7/wp7/lifeboat-dry.sh
#
# LB is a lifeboatbed run kept with KEEP=1 B=<dir> (its install and lifeboat still up, `<dir>/export` written by step
# 9). The destination runs on restorebed's port and harness; the lifeboat's install keeps running beside it, so nothing
# the destination reads can come from it except through the export directory.
#
# Passes only if: the export plans every chain the copy holds with none stuck; the plan to a cutoff before the newest row
# and the plan at the cursor differ by the rows after it (the RPO line); apply restores every planned chain at its index
# (a chain held for a pack the lifeboat does not hold counts, as BM-7 lets it); every chain answers `opened` except a
# held one; and `compare.py --entries` finds every chain with writes past creation byte-equal to the export through the
# destination's export endpoint. Needs restorebed's tools. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../../.." && pwd); rb=$root/tests/restorebed
LB=${LB:?a kept lifeboatbed directory}; X=$LB/export
[ -f "$X/state/vault" ] || { echo "no export at $X/state/vault: run lifeboatbed with KEEP=1 B=$LB first"; exit 1; }
P=${P:-8815}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
B=$(mktemp -d); mkdir -p "$B/dst"
cp "$rb/driver.mjs" "$rb/front.mjs" "$B/"
cp -r "$LB/builds/site" "$LB/builds/edge" "$B/"; ln -s "$B/site" "$B/out"
G() { (cd "$root" && cargo run -q -p graftyard -- --config "$B/dst/install.toml" "$@"); }
export SITE_S3_URL="http://127.0.0.1:$P/_s3" SITE_S3_KEY_ID=restorebed SITE_S3_SECRET=restorebed-s3
key() { openssl genpkey -algorithm ed25519 -out "$1.pem" 2>/dev/null && openssl pkey -in "$1.pem" -pubout -out "$1.pub" 2>/dev/null; }
key "$B/release"; key "$B/dst/customer"
DEV=
stop() { [ -n "$DEV" ] && { kill -- -"$DEV" 2>/dev/null; wait "$DEV" 2>/dev/null; DEV=; }; }
trap 's=$?; stop; [ -n "${KEEP:-}" ] && cp -r "$B" "$KEEP"; rm -rf "$B"; exit $s' EXIT
ok=1
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; ok=0; }

echo "== the export's plan: to the cursor, and to a cutoff one row before it"
G restore plan --cutoff "$(($(date +%s) * 1000))" --dir "$X" --out "$B/cursor.json" | sed 's/^/  /' || fail "plan at the cursor"
# The cutoff: one millisecond before the newest row the export holds, so that row is past it and nothing else moves.
CUTOFF=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["newest"] - 1)' "$B/cursor.json")
G restore plan --cutoff "$CUTOFF" --dir "$X" --out "$B/plan.json" | sed 's/^/  /' || fail "plan at the cutoff"
python3 - "$B/cursor.json" "$B/plan.json" <<'PY' && pass "the plan to the cutoff is the cursor's less its newest row, none stuck" || ok=0
import json, sys
cur, cut = (json.load(open(p)) for p in sys.argv[1:3])
bad = [c for c, p in cur["chains"].items() if p["stuck"]] + cur["stuck"] + cut["stuck"]
fewer = sum(p["index"] - cut["chains"].get(c, {"index": 0})["index"] for c, p in cur["chains"].items())
print(f"  cursor: {len(cur['chains'])} chains, newest {cur['newest']}; cutoff: {len(cut['chains'])} chains, {fewer} rows fewer")
sys.exit(1 if bad or fewer < 1 else 0)
PY

echo "== the destination: a new install restored from the export"
G init --account bed --zone restorebed.example --customer-key "$B/dst/customer.pub" >/dev/null || exit 1
# restorebed's install(): the three sites and the scripts' configs under this anchor.
python3 - "$B" "$root" <<'PY'
import json, re, sys
b, root = sys.argv[1], sys.argv[2]
d = f"{b}/dst"
src = open(f"{root}/tests/restorebed/run.sh").read()
body = src[src.index("python3 - \"$B\" \"$root\" \"$1\" <<'PY'\n") + len("python3 - \"$B\" \"$root\" \"$1\" <<'PY'\n"):]
body = body[:body.index("\nPY\n")]
sys.argv = ["", b, root, "dst"]
exec(compile(body, "restorebed install()", "exec"))
PY
G genesis --out "$B/dst/genesis.unsigned" --release-key "$B/release.pub" --offline-keys \
  --restore-from lifeboat:lifeboat.lbbed.test --cutoff "$CUTOFF" >/dev/null || exit 1
G sign "$B/dst/genesis.unsigned" --out "$B/dst/genesis.signed" --key "$B/dst/customer.pem" >/dev/null || exit 1
d=$B/dst
setsid "$W" dev --port $P -c "$d/front.json" -c "$d/edge.json" -c "$d/site0.json" -c "$d/site1.json" -c "$d/site2.json" \
  --persist-to "$d/state" >>"$B/dev.log" 2>&1 & DEV=$!
for _ in $(seq 120); do curl -s -m 2 "http://127.0.0.1:$P/nope" >/dev/null 2>&1 && break; sleep 1; done
F=http://127.0.0.1:$P
G install --genesis "$B/dst/genesis.signed" --edge "$F" | sed 's/^/  /' || exit 1
apply() { G restore apply --genesis "$B/dst/genesis.signed" --key "$B/dst/customer.pem" --dir "$X" \
  --edge "$F" --no-tokens --mint-key "$B/dst/mint-key.json" --out "$B/apply.json" "$@"; }
apply 2>&1 | grep -v ': 200 index' | sed 's/^/  /'; rc=${PIPESTATUS[0]}
python3 - "$B/plan.json" "$B/apply.json" "$rc" <<'PY' && pass "every planned chain restored at its index and opened, but any held for a missing pack" || ok=0
import json, sys
plan, rep, rc = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), int(sys.argv[3])
held = set(rep["packs"]["held"])
bad = []
for c, p in plan["chains"].items():
    a = rep.get(c) or {}
    ans = a.get("answer") or {}
    if a.get("status") != 200 or ans.get("index") != p["index"]:
        bad.append(f"{c}: {a.get('status')} at {ans.get('index')}, plan {p['index']}")
    elif ans.get("opened") != (c not in held):
        bad.append(f"{c}: opened {ans.get('opened')}, held {c in held}")
print(f"  {len(plan['chains'])} chains, {rep['packs']['copied']} packs copied, held {sorted(held)}, apply exit {rc}")
for b in bad[:10]:
    print("  FAIL " + b)
sys.exit(1 if bad or (rc != 0) != bool(held) else 0)
PY

echo "== rows byte for byte against the export (compare.py --entries)"
G vault token --key "$B/dst/customer.pem" --scope install --holder lifeboat-dry --days 1 --out "$B/export.token" >/dev/null || exit 1
python3 "$here/compare.py" "$B/plan.json" --entries "$X" "$F" "$B/export.token" | tail -4 | sed 's/^/  /'
[ "${PIPESTATUS[0]}" = 0 ] && pass "compare.py: every chain with writes past creation is the export's" || fail "compare.py"

n=$(grep -c 'out of bounds\|RuntimeError\|panicked' "$B/dev.log"); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
[ $ok = 1 ] && echo PASS || { echo FAIL; exit 1; }
