#!/usr/bin/env bash
# BM-7's restore time from a fully precreated pair (`tests/m7/results/m7-wp7-restore-time-plan.md`): the vault restore
# pair of `m7-wp7-restore.md` rerun as graft-m7t, the source's precreate run to the end and the destination's `restore
# apply` without `--no-tokens`. One step per call, each logged with a UTC time on every line under $L, so the marks
# T0 to T8 are read from the logs:
#   bash tests/m7/wp7/m7t.sh <step>
# Steps, in order: build, push, src, src-install, vault, seed-a, cutoff, seed-b, s3, plan-wait, src-down, dst (T0 to T3),
# apply (T4 to T7), check (T8), spend, down. Needs the install and vault accounts' tokens in the environment, the
# release key pair in $K/release.{key,pub}, and $IMG (the digest-pinned git shard image). No SSH front: F309.
# P names the prefix (default graft-m7t). SSH_DST=1 also builds and pushes the sshfront image and deploys the
# destination with the SSH front, which needs $SIMG, $STORE and $K/hostkeys.json (tests/m7/wp7/m7p.sh sets them).
set -uo pipefail
root=$(cd "$(dirname "$0")/../../.." && pwd); cd "$root" || exit 1
P=${P:-graft-m7t}; tag=${P#graft-}; L=${L:-$HOME/.cache/$tag}; K=${K:-$HOME/.$P}
mkdir -p "$L" "$K/src" "$K/dst"; chmod 700 "$K"
G=${G:-$root/target/release/graftyard}
ts() { awk '{ print strftime("%FT%TZ", systime(), 1), $0; fflush() }'; }
log() { tee -a "$L/$1.log" | ts >>"$L/all.log"; }
mark() { echo "$(date -u +%FT%TZ) MARK $*" | tee -a "$L/marks.log"; }
api() { local p=$1; shift; curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID$p" "$@"; }
sub() { api /workers/subdomain | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["subdomain"])'; }
edge() { echo "https://$P-$1-edge.$(sub).workers.dev"; }
sites_json() { # $1: src|dst
  api "/workers/scripts/$P-$1-site-a/settings" | python3 -c '
import json,sys; b=json.load(sys.stdin)["result"]["bindings"]
print(next(x["text"] for x in b if x["name"]=="GRAFTYARD_SITES"))' >"$K/$1/sites.json"
}
spend() { PREFIX=$P timeout 100 python3 tests/fanout/acctcost.py "$(cat "$L/start.iso")" 2>&1 | head -1; }
gate() { # $1: dollars; exits 3 past it
  local s; s=$(spend); echo "spend $s" | ts | tee -a "$L/spend.log"
  python3 -c 'import json,sys; sys.exit(3 if json.loads(sys.argv[1])["prefix_usd"] > float(sys.argv[2]) else 0)' "$s" "$1"
}
install_side() { # $1: src|dst
  local d=$K/$1
  [ -f "$d/customer.key" ] || { openssl genpkey -algorithm ed25519 -out "$d/customer.key" 2>/dev/null; openssl pkey -in "$d/customer.key" -pubout -out "$d/customer.pub" 2>/dev/null; }
  [ -f "$d/bed.token" ] || { python3 -c 'import secrets;print(secrets.token_hex(24))' >"$d/bed.token"; chmod 600 "$d/bed.token"; }
  (cd "$d" && "$G" --config install.toml init --account "$CLOUDFLARE_ACCOUNT_ID" --zone "git-$tag-$1.example" --customer-key customer.pub) || return 1
  for s in a:enam b:weur c:apac; do
    for try in 1 2 3; do
      (cd "$d" && "$G" --config install.toml sites add --script "$P-$1-site-${s%%:*}" --region "${s#*:}" --bundle "$root/workers/site/build" --image "$IMG") && break
      sleep 65   # R2's same-name recreation wait (10073) after a rolled-back add
    done || return 1
  done
  sites_json "$1"
  local fmts; fmts=$(cat "$L/formats.txt")
  for try in 1 2; do  # a first deploy can upload and then read the new worker back as 10007; the second converges
    node tests/m1/integ/deploy-edge.mjs "$d/sites.json" "$P-$1-edge" --test-faults --anchor "$d/install.toml" --var "FORMATS_ENABLED=$fmts" --ssh-off ${2:+--export-bucket "$2"} && break
    [ $try = 2 ] && return 1; sleep 20
  done
  if [ "$1" = dst ] && [ -n "${SSH_DST:-}" ]; then
    # The SSH front on the destination (tests/m7/wp7/m7p.sh): the site day binds the edge (deployed above, SSH off),
    # then the edge again with the public host keys. $STORE holds SSH_HOST_KEY_A and B, read only (R60).
    node workers/site/deploy.mjs "$d/sites.json" --skip-build --test-faults --anchor "$d/install.toml" --image "$IMG" \
      --ssh "$STORE" --ssh-image "$SIMG" --edge "$P-$1-edge" || return 1
    node tests/m1/integ/deploy-edge.mjs "$d/sites.json" "$P-$1-edge" --test-faults --anchor "$d/install.toml" --var "FORMATS_ENABLED=$fmts" --ssh "$K/hostkeys.json" || return 1
  else
    node workers/site/deploy.mjs "$d/sites.json" --skip-build --test-faults --anchor "$d/install.toml" --image "$IMG" --ssh-off ${2:+--export-bucket "$2"} || return 1
  fi
  (cd tests/m0 && npx wrangler secret put BED_TOKEN --name "$P-$1-edge" <"$d/bed.token") || return 1
}

case "${1:-}" in
build)
  cargo build -q --release -p graftyard 2>&1 | log build || exit 1
  (cd workers/site && worker-build --release --features test-faults) 2>&1 | tail -3 | log build || exit 1
  (cd workers/vault && worker-build --release --out-dir "$L/vaultbuild") 2>&1 | tail -3 | log build || exit 1
  # The vault's release folder, signed by the row's release key, as tests/m6/hosted/bm6.sh writes one.
  [ -f "$K/release.key" ] || { openssl genpkey -algorithm ed25519 -out "$K/release.key" 2>/dev/null; openssl pkey -in "$K/release.key" -pubout -out "$K/release.pub" 2>/dev/null; }
  R=$L/vaultrel; rm -rf "$R"; mkdir -p "$R/vault"
  cp "$L/vaultbuild/index.js" "$R/vault/entry.js"; cp "$L/vaultbuild/index_bg.wasm" "$R/vault/"
  python3 - "$R" "$tag-vault $(git rev-parse --short HEAD)" <<'PY'
import hashlib, json, os, sys
d, label = sys.argv[1], sys.argv[2]
files = [{"name": os.path.relpath(os.path.join(r, n), d), "sha256": hashlib.sha256(open(os.path.join(r, n), "rb").read()).hexdigest()}
         for r, _, ns in os.walk(d) for n in ns if n not in ("release.json", "release.sig")]
open(f"{d}/release.json", "wb").write(json.dumps({"files": sorted(files, key=lambda f: f["name"]), "label": label}, sort_keys=True).encode())
PY
  openssl pkeyutl -sign -rawin -inkey "$K/release.key" -in "$R/release.json" -out "$R/release.sig" || exit 1
  # The git shard image, built here and pushed at `src` (spend starts with the push).
  sudo -n docker build -q -t "$P-gitshard:$(git rev-parse --short HEAD)" containers/git 2>&1 | log build || exit 1
  [ -z "${SSH_DST:-}" ] || sudo -n docker build -q -t "$P-sshfront:$(git rev-parse --short HEAD)" containers/ssh 2>&1 | log build || exit 1
  ;;
push)
  date -u +%FT%TZ >"$L/start.iso"
  for c in gitshard ${SSH_DST:+sshfront}; do
    (cd tests/m0 && sudo -n -E env "PATH=$PATH" "HOME=$HOME" npx wrangler containers push "$P-$c:$(git rev-parse --short HEAD)") 2>&1 | log build
  done
  echo "set IMG (and SIMG for sshfront) to the digest-pinned registry names the push printed"
  ;;
src)
  [ -f "$L/start.iso" ] || date -u +%FT%TZ >"$L/start.iso"
  install_side src "$P-src-export" 2>&1 | log src
  ;;
src-install)
  # The whole precreate: "created all 3072 Tokens shard groups" and "created all 1024 Names shard groups". The $2.5 gate
  # is read every 2 minutes while it runs; past it the install is stopped and the row ends at F306's figure.
  d=$K/src
  # A rerun (install's "run install again" after ranges that did not start) keeps the signed genesis: `install` then
  # answers "already installed" and retries every precreate range.
  [ -f "$d/genesis.signed" ] || (cd "$d" && "$G" --config install.toml genesis --out genesis.unsigned --release-key "$K/release.pub" --offline-keys \
    && "$G" --config install.toml sign genesis.unsigned --out genesis.signed --key customer.key) 2>&1 | log src-install || exit 1
  mark precreate-start
  (cd "$d" && timeout 3600 "$G" --config install.toml install --genesis genesis.signed --edge "$(edge src)") 2>&1 | log src-install &
  ip=$!
  while kill -0 $ip 2>/dev/null; do
    sleep 120
    gate 2.5 || { mark "GATE: $P past \$2.5 before the precreate finished"; kill $ip; wait $ip; exit 3; }
  done
  wait $ip; rc=$?
  mark "precreate-end exit $rc"
  grep -q "created all 3072 Tokens" "$L/src-install.log" && grep -q "created all 1024 Names" "$L/src-install.log" || exit 1
  ;;
vault)
  d=$K/src
  (cd "$d" && "$G" --config install.toml vault init --account "$CLOUDFLARE_VAULT_ACCOUNT_ID" --key customer.key \
    --release "$L/vaultrel" --release-key "$K/release.pub" --bucket "$P-vault" --script "$P-vault" --edge "$(edge src)" --days 2) 2>&1 | log vault
  ;;
seed-a) node tests/m7/wp7/seed.mjs a "$(edge src)" "$K/src/bed.token" "$K/src/seed" 2>&1 | log seed ;;
cutoff)
  # The next whole minute, after set A.
  python3 -c 'import time; t=int(time.time()//60+1)*60; print(time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t)))' >"$L/cutoff"
  c=$(cat "$L/cutoff"); mark "cutoff $c"
  while [ "$(date -u +%FT%TZ)" \< "$c" ]; do sleep 2; done
  ;;
seed-b) node tests/m7/wp7/seed.mjs b "$(edge src)" "$K/src/bed.token" "$K/src/seed" 2>&1 | log seed ;;
s3)
  # Two account-owned R2 tokens, as S3 keys: the vault bucket read (vault account) for plan and apply, and the
  # destination's three pack buckets read and write (install account) for apply's pack copy. Deleted at `down`.
  tok() { # $1 account, $2 api token, $3 name, $4 permission groups (comma list), $5... buckets
    local a=$1 t=$2 n=$3 pg=$4; shift 4
    python3 - "$a" "$n" "$pg" "$@" <<'PY' | curl -s -X POST -H "Authorization: Bearer $t" -H 'content-type: application/json' \
      "https://api.cloudflare.com/client/v4/accounts/$a/tokens" --data @-
import json, sys
a, n, pg, bs = sys.argv[1], sys.argv[2], sys.argv[3].split(","), sys.argv[4:]
print(json.dumps({"name": n, "policies": [{"effect": "allow", "permission_groups": [{"id": p} for p in pg],
  "resources": {f"com.cloudflare.edge.r2.bucket.{a}_default_{b}": "*" for b in bs}}]}))
PY
  }
  tok "$CLOUDFLARE_VAULT_ACCOUNT_ID" "$CLOUDFLARE_VAULT_API_TOKEN" "$P-vault-read" 6a018a9f2fc74eb6b293b0c548f38b39 "$P-vault" >"$K/vtok.json"
  tok "$CLOUDFLARE_ACCOUNT_ID" "$CLOUDFLARE_API_TOKEN" "$P-site-write" 2efd5506f9c8494dacb1fa10a3e7d5b6,6a018a9f2fc74eb6b293b0c548f38b39 \
    "$P-dst-site-a-packs" "$P-dst-site-b-packs" "$P-dst-site-c-packs" >"$K/stok.json"
  chmod 600 "$K/vtok.json" "$K/stok.json"
  python3 - "$K" <<'PY' >"$K/s3.env" || exit 1
import hashlib, json, os, sys
k = sys.argv[1]
for pre, f, a in (("VAULT", "vtok", "CLOUDFLARE_VAULT_ACCOUNT_ID"), ("SITE", "stok", "CLOUDFLARE_ACCOUNT_ID")):
    r = json.load(open(f"{k}/{f}.json"))
    if not r.get("success"):
        sys.exit(f"{f}: {json.dumps(r.get('errors'))}")
    t = r["result"]
    print(f"export {pre}_S3_URL=https://{os.environ[a]}.r2.cloudflarestorage.com")
    print(f"export {pre}_S3_KEY_ID={t['id']}")
    print(f"export {pre}_S3_SECRET={hashlib.sha256(t['value'].encode()).hexdigest()}")
PY
  chmod 600 "$K/s3.env"; echo "wrote $K/s3.env" | log plan
  ;;
plan-wait)
  # Until a plan read adds no row to the one before: the vault has pulled past the cutoff.
  # shellcheck disable=SC1091
  set -a; . "$K/s3.env"; set +a
  prev=""
  for i in $(seq 20); do
    out=$(cd "$K/dst" && "$G" restore plan --cutoff "$(cat "$L/cutoff")" --bucket "$P-vault" --out "$L/plan.json" 2>&1 | tail -1)
    echo "$out" | log plan
    [ -n "$prev" ] && [ "$out" = "$prev" ] && break
    prev=$out; sleep 60
  done
  ;;
src-down)
  echo "source's last read: $(spend)" | log spend
  bash tests/m7/wp7/teardown.sh "$P-src" "$K/src/bed.token" "$(edge src)" 2>&1 | log teardown
  ;;
dst)
  mark T0
  install_side dst "" 2>&1 | log dst || exit 1
  mark "T1 (sites, edge, site day and BED_TOKEN done)"
  set -a; . "$K/s3.env"; set +a
  d=$K/dst
  (cd "$d" && "$G" --config install.toml genesis --out genesis.unsigned --release-key "$K/release.pub" --offline-keys \
    --restore-from "vault:$CLOUDFLARE_VAULT_ACCOUNT_ID" --cutoff "$(cat "$L/cutoff")" \
    && "$G" --config install.toml sign genesis.unsigned --out genesis.signed --key customer.key \
    && "$G" --config install.toml restore plan --cutoff "$(cat "$L/cutoff")" --bucket "$P-vault" --out plan.json) 2>&1 | log dst || exit 1
  mark T2
  (cd "$d" && "$G" --config install.toml install --genesis genesis.signed --edge "$(edge dst)") 2>&1 | log dst || exit 1
  mark T3
  ;;
apply)
  # T4 is "copied N packs"; T5 the first pass's last chain line; T6 "restored N chains"; T7 "created all" twice. A pass
  # with transient 503s is rerun at once, inside the time. The 60-minute wall-clock stop on the first pass is read from
  # the log by the operator of the row, not enforced here.
  set -a; . "$K/s3.env"; set +a
  d=$K/dst
  for run in 1 2 3 4; do
    mark "apply run $run"
    (cd "$d" && "$G" --config install.toml restore apply --genesis genesis.signed --key customer.key --bucket "$P-vault" \
      --edge "$(edge dst)" --out restore-apply.json --mint-key mint.key) 2>&1 | ts | tee -a "$L/apply-$run.log" >>"$L/all.log"
    grep -q "created all 1024 Names" "$L/apply-$run.log" && { mark "apply done on run $run"; break; }
  done
  ;;
check)
  mark T8-start
  # The vault's `feed/` objects, read once through the vault account's token, for compare.py.
  mkdir -p "$L/feed"
  R2_ACCOUNT=$CLOUDFLARE_VAULT_ACCOUNT_ID R2_TOKEN_VAR=CLOUDFLARE_VAULT_API_TOKEN python3 tests/m5/vaulthosted/r2.py "$P-vault" snap "$L/vault-snap.json" | log check
  for k in $(python3 -c 'import json,sys; print(*[k for k in json.load(open(sys.argv[1])) if k.startswith("feed/")])' "$L/vault-snap.json"); do
    R2_ACCOUNT=$CLOUDFLARE_VAULT_ACCOUNT_ID R2_TOKEN_VAR=CLOUDFLARE_VAULT_API_TOKEN python3 tests/m5/vaulthosted/r2.py "$P-vault" get "$k" "$L/feed/${k//\//_}" >/dev/null
  done
  node tests/m7/wp7/check.mjs "$(edge dst)" "$K/src/seed" 2>&1 | log check
  (cd "$K/dst" && "$G" --config install.toml vault token --key customer.key --scope install --holder $tag-compare --days 1 --out export.token) 2>&1 | log check
  python3 tests/m7/wp7/compare.py "$K/dst/plan.json" "$L/feed" "$(edge dst)" "$K/dst/export.token" 2>&1 | log check
  mark T8
  ;;
spend)
  gate 8; echo "exit $?"
  CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN spend | sed 's/^/vault /' | log spend
  ;;
down)
  bash tests/m7/wp7/teardown.sh "$P-dst" "$K/dst/bed.token" "$(edge dst)" 2>&1 | log teardown
  bash tests/m7/wp7/teardown.sh vault "$P-vault" "$P-vault" 2>&1 | log teardown
  for f in vtok:CLOUDFLARE_VAULT stok:CLOUDFLARE; do
    a=${f#*:}_ACCOUNT_ID t=${f#*:}_API_TOKEN; id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["result"]["id"])' "$K/${f%%:*}.json" 2>/dev/null) || continue
    curl -s -X DELETE -H "Authorization: Bearer ${!t}" "https://api.cloudflare.com/client/v4/accounts/${!a}/tokens/$id" | python3 -c "import json,sys; print('token ${f%%:*} deleted:', json.load(sys.stdin)['success'])" | log teardown
  done
  api /containers/applications | python3 -c 'import json,sys; print("containers left:", [a["name"] for a in json.load(sys.stdin)["result"] if a["name"].startswith(sys.argv[1])])' "$P" | log teardown
  api /workers/scripts | python3 -c 'import json,sys; print("scripts left:", [s["id"] for s in json.load(sys.stdin)["result"] if s["id"].startswith(sys.argv[1])])' "$P" | log teardown
  api "/r2/buckets?per_page=1000" | python3 -c 'import json,sys; print("buckets left:", [b["name"] for b in json.load(sys.stdin)["result"]["buckets"] if b["name"].startswith(sys.argv[1])])' "$P" | log teardown
  api "/queues?per_page=1000" | python3 -c 'import json,sys; print("queues left:", [q["queue_name"] for q in json.load(sys.stdin)["result"] if q["queue_name"].startswith(sys.argv[1])])' "$P" | log teardown
  CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN api /workers/scripts | python3 -c 'import json,sys; print("vault scripts left:", [s["id"] for s in json.load(sys.stdin)["result"] if s["id"].startswith(sys.argv[1])])' "$P" | log teardown
  CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN api "/r2/buckets?per_page=1000" | python3 -c 'import json,sys; print("vault buckets left:", [b["name"] for b in json.load(sys.stdin)["result"]["buckets"] if b["name"].startswith(sys.argv[1])])' "$P" | log teardown
  ;;
*) echo "usage: m7t.sh build|push|src|src-install|vault|seed-a|cutoff|seed-b|s3|plan-wait|src-down|dst|apply|check|spend|down"; exit 1 ;;
esac
