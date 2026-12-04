#!/usr/bin/env bash
# evalbed: an evaluation install on workerd on this host, end to end at $0 (`design/DESIGN.md`, "Deployment modes";
# `build/BUILD-PLAN.md`, M7-WP5; F250). Everything goes through the operator's own path: `graftyard init --evaluation`
# with site 0 alone, `genesis`, `sign`, `graftyard evaluation bundle`, the bundle's `start.sh` (graft-blob,
# shard-server and raw workerd), and `graftyard install`, which posts the genesis and creates every `Tokens` and
# `Names` shard group, each `Solo` on site 0. The site is the product build (no test-faults), so its git cache
# shards reach shard-server only through `local_shard_url`'s three conditions; the edge is the test-faults build,
# whose `/_bed/identity` seeds the owner (`seed.mjs`), with the bed's token added to the bundle's edge bindings.
# Checks:
#   1. the bundle refuses a genesis without the evaluation flag;
#   2. real git: a push of an inline pack and one over INLINE_MAX (a stored pack, in graft-blob's R2 store), a clone
#      that matches the pushed refs and passes `git fsck`;
#   3. a pull request through REST, read back with its head and base;
#   4. a lease through `/api/graftyard/v1` and the activity feed on the one site, which reports it;
#   5. the pump: a claimed cron period (the site's scheduled handler ran), no backlog, no failed delivery;
#   6. a restart of start.sh keeps the refs, the stored pack and the pull request;
#   and workerd logs no wasm trap.
# Needs worker-build, go, git, curl, python3 with cryptography, tests/m0's workerd, and `sudo -n` to add one loopback
# name to /etc/hosts (removed on exit). PREBUILT=<dir> takes site/ (product) and edge/ (test-faults) from <dir>.
# KEEP=1 leaves it up. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8807}; PP=${PP:-8781}; BP=${BP:-8810}; SP=${SP:-8841}
WD=$root/tests/m0/node_modules/.bin/workerd
[ -x "$WD" ] || { echo "no workerd under tests/m0 (npm ci in tests/m0)"; exit 1; }
HOST=evalbed.test
B=${B:-$(mktemp -d)}; mkdir -p "$B/k" "$B/run" "$B/builds/evaluation"; chmod 700 "$B/k" "$B/run"
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/builds/$1" "${@:2}") >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
if [ -n "${PREBUILT:-}" ]; then cp -r "$PREBUILT/site" "$PREBUILT/edge" "$B/builds/"
else build site; build edge --features test-faults; fi
cp "$root"/workers/evaluation/*.mjs "$B/builds/evaluation/"
(cd "$root/containers/git/server" && go build -o "$B/shard-server" .) || exit 1
cd "$root" || exit 1
cargo build -q -p graftyard -p graftyard-lifeboat --bin graftyard --bin graft-blob || exit 1
CLI=$root/target/debug/graftyard
K=$B/k; C=(--config "$K/install.toml")
F=http://127.0.0.1:$P; E=http://$HOST:$P

NO_PROXY="${NO_PROXY:-${no_proxy:-}}"; NO_PROXY="${NO_PROXY:+$NO_PROXY,}localhost,127.0.0.1,$HOST"
export NO_PROXY no_proxy="$NO_PROXY"
getent hosts $HOST >/dev/null || echo "127.0.0.1 $HOST # evalbed" | sudo -n tee -a /etc/hosts >/dev/null \
  || { echo "cannot add $HOST to /etc/hosts (sudo -n)"; exit 1; }
SPID=""
cleanup() {
  s=$?
  [ -n "${KEEP:-}" ] && { echo "KEEP: start.sh $SPID in $B"; return; }
  [ -n "$SPID" ] && kill -- -"$SPID" 2>/dev/null; wait 2>/dev/null
  sudo -n sed -i '/# evalbed$/d' /etc/hosts
  rm -rf "$B"; exit $s
}
trap cleanup EXIT

# ---- keys, install.toml with site 0 alone, the genesis ----
for k in customer release; do
  openssl genpkey -algorithm ed25519 -out "$K/$k.key" 2>/dev/null; openssl pkey -in "$K/$k.key" -pubout -out "$K/$k.pub" 2>/dev/null
done
site() { printf '\n[[sites]]\nid = %s\nscript = "evalbed-%s"\naccount = "bed"\nregion = "%s"\nbucket = "evalbed-%s"\nspare = false\n[sites.link.binding]\nmember_class = "Member"\n' "$1" "$1" "$2" "$1"; }
mk() { # $1: install.toml, then init's extra flags
  "$CLI" --config "$1" init --account bed --zone $HOST --customer-key "$K/customer.pub" "${@:2}" >/dev/null || exit 1
  grep -v '^sites = \[\]$' "$1" | grep -v '^rtt = \[\]$' >"$1.t" && mv "$1.t" "$1"; site 0 enam >>"$1"
}
mk "$K/install.toml" --evaluation
"$CLI" "${C[@]}" genesis --out "$K/genesis.unsigned" --release-key "$K/release.pub" --offline-keys >/dev/null || exit 1
"$CLI" sign "$K/genesis.unsigned" --out "$K/genesis.signed" --key "$K/customer.key" >/dev/null || exit 1

ok=1
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; ok=0; }
bundle() { "$CLI" --config "$1" evaluation bundle --genesis "$2" --builds "$B/builds" --listen 127.0.0.1:$P \
  --pump 127.0.0.1:$PP --blob 127.0.0.1:$BP --blob-root "$B/run/blob" --shard "$B/shard-server" \
  --shard-listen 127.0.0.1:$SP --shard-data "$B/run/git" --workerd "$WD" --state "$B/run/state" \
  --formats "$FORMATS" --out "$3"; }
# bf64's list (graft-m4a's live formats) and 32.52, REST pull request create: every member of a new install runs this
# build, so the bundle's list is the release's.
FORMATS="32.1,32.4,32.5,32.6,32.7,32.9,32.11,32.13,16.2,17.2,18.2,20.1,20.2,32.8,32.12,32.14,18.3,32.18,32.16,32.19,20.3,32.22,32.23,18.12,32.24,18.13,21.6,21.5,18.14,21.7,21.8,32.28,21.9,32.29,21.10,18.15,32.30,21.13,32.32,32.33,21.14,32.35,32.36,32.37,32.38,18.11,32.17,18.16,16.4,33.1,32.34,32.39,18.17,20.4,17.4,32.48,32.52"

echo "== 1. the bundle refuses a genesis without the flag"
# Without the flag the system chains need `Tri`: three sites with their round trips, as `sites add` records them.
mkdir -p "$B/plain"
mk "$B/plain/install.toml"
site 1 weur >>"$B/plain/install.toml"; site 2 apac >>"$B/plain/install.toml"
for r in "0 1 98" "0 2 194" "1 2 187"; do set -- $r; printf '\n[[rtt]]\nfrom = %s\npeer = %s\nmedian_ms = %s\nat = 1\n' "$@" >>"$B/plain/install.toml"; done
"$CLI" --config "$B/plain/install.toml" genesis --out "$B/plain/g.unsigned" --release-key "$K/release.pub" --offline-keys >/dev/null \
  && "$CLI" sign "$B/plain/g.unsigned" --out "$B/plain/g.signed" --key "$K/customer.key" >/dev/null || exit 1
out=$(bundle "$B/plain/install.toml" "$B/plain/g.signed" "$B/plain/config.capnp" 2>&1)
if [ $? != 0 ] && echo "$out" | grep -q "no evaluation flag" && [ ! -e "$B/plain/config.capnp" ]; then
  pass "an unflagged genesis is refused, no config written: ${out##*error: }"
else fail "the bundle took an unflagged genesis: $out"; fi
rm -rf "$B/run"

echo "== the bundle, start.sh, install"
bundle "$K/install.toml" "$K/genesis.signed" "$B/run/config.capnp" || exit 1
# The bed's token for the test-faults edge's `/_bed/identity`, which no product bundle binds.
python3 - "$B/run/config.capnp" <<'PY'
import sys
p = sys.argv[1]; t = open(p).read()
i = t.index("const edge :Workerd.Worker")
j = t.index("  bindings = [\n", i) + len("  bindings = [\n")
open(p, "w").write(t[:j] + '    (name = "BED_TOKEN", text = "evalbed-bed"),\n' + t[j:])
PY
{ WORKERD=$WD setsid "$B/run/start.sh" >"$B/workerd.log" 2>&1 & SPID=$!; }
for _ in $(seq 120); do curl -s -m 2 -o /dev/null "$F/api/v3/meta" -H "host: $HOST" && break; sleep 0.5; done
t0=$SECONDS
"$CLI" "${C[@]}" install --genesis "$K/genesis.signed" --edge "$F" || { tail -30 "$B/workerd.log"; exit 1; }
echo "  install took $((SECONDS - t0)) s"

echo "== seed"
node "$here/seed.mjs" "$F" evalbed-bed "$K" || { tail -30 "$B/workerd.log"; exit 1; }
read -r LOGIN REPO < <(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print(s["login"], s["repo"])' "$K/seed.json")
creds=$K/git-creds; printf 'http://%s:%s@%s:%s\n' "$LOGIN" "$(cat "$K/pat")" "$HOST" "$P" >"$creds"; chmod 600 "$creds"
export GIT_TERMINAL_PROMPT=0 GIT_AUTHOR_NAME=ev GIT_AUTHOR_EMAIL=ev@evalbed.test GIT_COMMITTER_NAME=ev GIT_COMMITTER_EMAIL=ev@evalbed.test
g() { git -c credential.helper="store --file=$creds" -c protocol.version=2 "$@"; }
api() { curl -s -m 120 -H @<(printf 'authorization: token %s\n' "$(cat "$K/pat")") -H 'user-agent: evalbed' "$@"; }

echo "== 2. real git: push, a stored pack, clone"
W=$B/w; git init -q -b main "$W"
echo hello >"$W/README"; git -C "$W" add -A; git -C "$W" commit -qm one
h=$(g -C "$W" push -q "$E/$LOGIN/$REPO.git" main 2>&1) && pass "an inline push to main" || fail "push main: $h"
git -C "$W" checkout -q -b f
head -c $((3 << 20)) /dev/urandom >"$W/big.bin"; git -C "$W" add -A; git -C "$W" commit -qm big
h=$(g -C "$W" push -q "$E/$LOGIN/$REPO.git" f 2>&1) && pass "a 3 MiB push to f (over INLINE_MAX)" || fail "push f: $h"
stored=$(find "$B/run/blob/r2/site-0/d" -type f -size +1M 2>/dev/null | wc -l)
[ "$stored" -ge 1 ] && pass "graft-blob's R2 store holds the stored pack ($stored data files over 1 MiB)" \
  || fail "no stored pack in graft-blob: $(find "$B/run/blob" -type f | head -5)"
want() { git -C "$W" for-each-ref --format='%(objectname) %(refname)' refs/heads | sort -k2; }
matches() { diff <(want) <(git -C "$1" for-each-ref --format='%(objectname) %(refname)' refs/remotes/origin \
  | sed 's#refs/remotes/origin/#refs/heads/#' | grep -v ' refs/heads/HEAD$' | sort -k2) >"$B/refs.diff" \
  && git -C "$1" fsck --no-progress --strict 2>"$B/fsck.log"; }
rm -rf "$B/c1"; h=$(g clone -q "$E/$LOGIN/$REPO.git" "$B/c1" 2>&1)
if [ $? = 0 ] && matches "$B/c1"; then pass "a clone matches both refs and passes fsck"
else fail "clone: $h $(cat "$B/refs.diff" "$B/fsck.log" 2>/dev/null | head -5)"; fi

echo "== 3. a pull request"
pr=$(api -H "host: $HOST" -X POST "$F/api/v3/repos/$LOGIN/$REPO/pulls" -d '{"title": "eval pr", "head": "f", "base": "main"}')
num=$(echo "$pr" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("number", ""))' 2>/dev/null)
[ -n "$num" ] && pass "POST /pulls opened #$num" || fail "POST /pulls: ${pr:0:300}"
readpr() { api -H "host: $HOST" "$F/api/v3/repos/$LOGIN/$REPO/pulls/$num" | python3 -c '
import json,sys; v=json.load(sys.stdin); print(v.get("title"), v["head"]["ref"], v["base"]["ref"], v["head"]["sha"])' 2>/dev/null; }
PR1=$(readpr)
[ "$PR1" = "eval pr f main $(git -C "$W" rev-parse f)" ] && pass "GET /pulls/$num reads it back: $PR1" || fail "GET /pulls/$num: $PR1"

echo "== 4. a lease and the activity feed on the one site"
V1=$F/api/graftyard/v1/repos/$LOGIN/$REPO
feed0=$(api -H "host: $HOST" "$V1/activity?wait=0")
cur=$(echo "$feed0" | python3 -c 'import json,sys; print(json.load(sys.stdin)["cursor"])' 2>/dev/null)
[ -n "$cur" ] && pass "the feed answers on the Solo group with a cursor" || fail "activity: ${feed0:0:300}"
l=$(api -H "host: $HOST" -X POST "$V1/leases" -d '{"paths": ["src/**"], "mode": "shared", "ttl_seconds": 300, "intent": "evalbed"}' -w ' %{http_code}')
lid=$(echo "${l% *}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["lease"]["id"])' 2>/dev/null)
[ "${l##* }" = 201 ] && [ -n "$lid" ] && pass "POST /leases took lease $lid (201)" || fail "POST /leases: ${l:0:300}"
ev=$(api -H "host: $HOST" "$V1/activity?wait=5&cursor=$cur")
python3 - "$ev" "$lid" <<'PY' && pass "the feed reports the lease after the cursor" || fail "activity after the lease: ${ev:0:300}"
import json, sys
v, lid = json.loads(sys.argv[1]), sys.argv[2]
sys.exit(0 if any(json.dumps(e).find(lid) >= 0 for e in v.get("events", [])) else 1)
PY
ls=$(api -H "host: $HOST" "$V1/leases?paths=**")
echo "$ls" | grep -q "$lid" && pass "GET /leases lists it" || fail "GET /leases: ${ls:0:300}"

echo "== 5. the pump"
st=""
for _ in $(seq 40); do
  st=$(curl -s -m 5 "http://127.0.0.1:$PP/status")
  python3 -c 'import json,sys; v=json.loads(sys.argv[1]); sys.exit(0 if v["claimed"] is not None and v["backlog"] == 0 else 1)' "$st" 2>/dev/null && break
  sleep 3
done
python3 -c 'import json,sys; v=json.loads(sys.argv[1]); sys.exit(0 if v["claimed"] is not None and v["backlog"] == 0 else 1)' "$st" 2>/dev/null \
  && pass "the pump claimed cron period $(echo "$st" | python3 -c 'import json,sys; print(json.load(sys.stdin)["claimed"])'), backlog 0" \
  || fail "pump status: $st"
grep -q "sweep" "$B/workerd.log" && pass "the site's scheduled handler ran (its sweep logged)" || fail "no sweep line in workerd's log"
n=$(grep -c "pump: .* failed" "$B/workerd.log"); [ "$n" = 0 ] && pass "no failed pump call" || fail "$n failed pump calls"

echo "== 6. a restart keeps everything"
kill -- -"$SPID" 2>/dev/null; wait "$SPID" 2>/dev/null
{ WORKERD=$WD setsid "$B/run/start.sh" >>"$B/workerd.log" 2>&1 & SPID=$!; }
for _ in $(seq 120); do curl -s -m 2 -o /dev/null "$F/api/v3/meta" -H "host: $HOST" && break; sleep 0.5; done
rm -rf "$B/c2"; h=$(g clone -q "$E/$LOGIN/$REPO.git" "$B/c2" 2>&1)
if [ $? = 0 ] && matches "$B/c2"; then pass "after a restart a clone still matches and passes fsck"
else fail "clone after restart: $h $(cat "$B/refs.diff" "$B/fsck.log" 2>/dev/null | head -5)"; fi
[ "$(readpr)" = "$PR1" ] && pass "the pull request survives the restart" || fail "after restart: $(readpr)"

n=$(grep -c 'out of bounds\|RuntimeError\|panicked' "$B/workerd.log"); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
[ $ok = 1 ] && echo PASS || { echo FAIL; exit 1; }
