#!/usr/bin/env bash
# A whole-install restore's members, packs and re-applied revocations (M7-WP7, pieces c to f; `design/DESIGN.md`,
# "Install operations", Whole-install restore, steps 2 to 5) in local workerd, at $0. Two installs, one after the other, each three site scripts of the site's own build
# (workers/site, test-faults, `driver.mjs` in front) with a real trust anchor and no GRAFTYARD_GENESIS stand-in:
#   1. The source: its `Release` group from a genesis its customer key signed, then `tokens:7`, `ids`, `tokens:0` and
#      the `Names` shard of one repository, each written to before a cutoff and once after it (a `RevokeJti`, an id
#      lease, a third verifying key, and the repository's owner changing), and one account's `Identity` chain, whose
#      SSH key removed after the cutoff must stay unlisted. Each chain's committed rows go into a vault bucket on disk as the vault Worker
#      writes `entries/` pages (`drive.py source`). Beside them, two repository chains on that `Names` shard as the vault
#      holds them (`workers/vault/examples/restorebed.rs`): one whose rows name a stored pack the vault holds, and one
#      whose rows name one it holds and one it lacks, with their `RepoOwner` rows written before the cutoff.
#   2. The destination: a new install (`graftyard init`, its own customer key), a restore genesis naming the cutoff
#      (`graftyard genesis --restore-from vault:bed --cutoff`), signed and installed through the edge's own build
#      (workers/edge, test-faults) behind `front.mjs`, which must create no system chain itself. Then `graftyard restore
#      plan` and `graftyard restore apply --dir`, which signs the manifest and posts each chain to the edge's restore
#      route, which feeds the voters and elects. Before the rows, apply copies each pack the rows name from the vault into
#      the site buckets over `front.mjs`'s S3 stand-in, which checks every signature and digest as R2 does.
#      Apply runs twice: with `--no-open`, after which every chain is at its index and refuses a client write `gated`
#      (the held one `held`; `drive.py gated`), then without it, which signs the open statement and opens every chain
#      but the held one, with the first run's packs and re-apply commands joined, not written twice.
# Passes only if every chain answers 200 at the plan's index, the row after the cutoff is not restored, a restored
# voter leads, each fold is the source's at the cutoff, rows 1 to the index are the source's byte for byte, a new write
# commits on each, every chain over 300 bytes went in pages and its rerun sent two, the edge refuses a manifest the
# key did not sign, rows short of the manifest's index, and a page that ends at no signed row, has no head or runs past
# the index, each pack
# the vault held sits in all three site buckets with its SHA-256 and a `Committed` marker naming its chain and row,
# the repository whose pack is missing answers its writes `held` and is listed in the report while the other takes
# writes, apply exits non-zero for the held chain, the `jti` revoked after the cutoff is revoked again, `tokens:0`'s
# restored keys retire at the cutoff beside the new key apply drew, `GET /user/keys` lists the kept SSH key and not the
# one removed after the cutoff, the edge refuses re-apply commands the manifest did
# not sign, every chain but the held one answers `opened` and the rerun's re-apply commands joined their first rows, and
# workerd logs no wasm trap (`drive.py check`). Exits 1 otherwise.
#   bash tests/restorebed/run.sh                 # build, serve, drive, stop
#   PREBUILT=dir bash tests/restorebed/run.sh    # site/ and edge/ builds from dir (each test-faults)
# Needs worker-build, cargo, openssl and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8814}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=$(mktemp -d); mkdir -p "$B/src" "$B/dst"
cp "$here/driver.mjs" "$here/front.mjs" "$B/"
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$1" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
if [ -n "${PREBUILT:-}" ]; then cp -r "$PREBUILT/site" "$PREBUILT/edge" "$B/"; else build site; build edge; fi
ln -s "$B/site" "$B/out"   # driver.mjs imports ./out/index.js
G() { local d=$1; shift; (cd "$root" && cargo run -q -p graftyard -- --config "$B/$d/install.toml" "$@"); }
# The site buckets' S3 token, as the stand-in checks it (`front.mjs`); a bed value, not a secret.
export SITE_S3_URL="http://127.0.0.1:$P/_s3" SITE_S3_KEY_ID=restorebed SITE_S3_SECRET=restorebed-s3
key() { openssl genpkey -algorithm ed25519 -out "$1.pem" 2>/dev/null && openssl pkey -in "$1.pem" -pubout -out "$1.pub" 2>/dev/null; }
key "$B/release"
# An install: a customer key, install.toml with the three sites and their round trips, as `sites add` records them,
# and the site scripts' configs under its anchor (and, for the destination, the edge's and the front's).
install() { # $1: src|dst
  key "$B/$1/customer"
  G "$1" init --account bed --zone restorebed.example --customer-key "$B/$1/customer.pub" >/dev/null || exit 1
  python3 - "$B" "$root" "$1" <<'PY'
import json, re, sys
b, root, side = sys.argv[1], sys.argv[2], sys.argv[3]
d = f"{b}/{side}"
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
toml = "".join(l + "\n" for l in open(f"{d}/install.toml").read().splitlines() if l not in ("sites = []", "rtt = []"))
for s in sites:
    toml += f'\n[[sites]]\nid = {s["id"]}\nscript = "restorebed-{s["id"]}"\naccount = "bed"\nregion = "{s["region"]}"\n'
    toml += f'bucket = "restorebed-{s["id"]}"\nspare = false\n\n[sites.link.binding]\nmember_class = "Member"\n'
for a, p, ms in [(0, 1, 90), (0, 2, 180), (1, 2, 170)]:
    toml += f"\n[[rtt]]\nfrom = {a}\npeer = {p}\nmedian_ms = {ms}\nat = 1\n"
open(f"{d}/install.toml", "w").write(toml)
anchor = {k: re.search(rf'^{k}\s*=\s*"([^"]*)"', toml, re.M).group(1) for k in ("install", "customer_key")}
for s in sites:
    s["script"], s["bucket"] = f"restorebed-{s['id']}", f"restorebed-{s['id']}"
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
buckets = [{"binding": f"BUCKET_{t['id']}", "bucket_name": t["bucket"]} for t in sites]
trust = {"GRAFTYARD_INSTALL": anchor["install"], "GRAFTYARD_CUSTOMER_KEY": anchor["customer_key"]}
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/driver.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(sites), "PING_MS": "40", **trust},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t['id']}", "class_name": c, **({} if t["id"] == me else {"script_name": t["script"]})}
            for n, c in classes for t in sites]},
        "r2_buckets": buckets,
        "queues": {"producers": [{"binding": "PRSYNC", "queue": f"restorebed-q{me}"}]},
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }, open(f"{d}/site{me}.json", "w"))
# The edge, as tests/vaultbed binds it, with this install's anchor and no GRAFTYARD_GENESIS: it reads the `Release`
# group as a hosted edge does.
json.dump({"name": "restorebed-edge", "main": f"{b}/edge/index.js", "compatibility_date": "2026-10-01",
           "vars": {"PLAN": "pro", "SSH_OPTION": "off", "EDGE_CAP_BYTES": "80000000", "FORMATS_ENABLED": "32.1",
                    "PART_BYTES": "5242880", "HOST": "restorebed.example", "GRAFTYARD_SITES": json.dumps(sites),
                    "LOGINS": "{}", **trust},
           "durable_objects": {"bindings": [{"name": f"{n}_{t['id']}", "class_name": c, "script_name": t["script"]}
                                            for n, c in classes[:3] for t in sites]},
           "r2_buckets": buckets}, open(f"{d}/edge.json", "w"))
json.dump({"name": "restorebed-front", "main": f"{b}/front.mjs", "compatibility_date": "2026-10-01",
           "vars": {"S3_KEY_ID": "restorebed", "S3_SECRET": "restorebed-s3",
                    "S3_BUCKETS": json.dumps({t["bucket"]: f"S3_{t['id']}" for t in sites})},
           "r2_buckets": [{"binding": f"S3_{t['id']}", "bucket_name": t["bucket"]} for t in sites],
           "services": [{"binding": "EDGE", "service": "restorebed-edge"}, {"binding": "SITE", "service": "restorebed-0"}]},
          open(f"{d}/front.json", "w"))
PY
}
DEV=
dev() { # $1: src|dst
  local d="$B/$1"
  setsid "$W" dev --port $P -c "$d/front.json" -c "$d/edge.json" -c "$d/site0.json" -c "$d/site1.json" -c "$d/site2.json" \
    --persist-to "$d/state" >>"$B/dev.log" 2>&1 & DEV=$!
  for _ in $(seq 120); do curl -s -m 2 "http://127.0.0.1:$P/nope" >/dev/null 2>&1 && return; sleep 1; done
}
stop() { [ -n "$DEV" ] && { kill -- -"$DEV" 2>/dev/null; wait "$DEV" 2>/dev/null; DEV=; }; }
trap 's=$?; stop; [ -n "${KEEP:-}" ] && cp -r "$B" "$KEEP"; rm -rf "$B"; exit $s' EXIT
: >"$B/dev.log"
F="http://127.0.0.1:$P"

# 1. The source.
install src
G src genesis --out "$B/src/genesis.unsigned" --release-key "$B/release.pub" --offline-keys >/dev/null || exit 1
G src sign "$B/src/genesis.unsigned" --out "$B/src/genesis.signed" --key "$B/src/customer.pem" >/dev/null || exit 1
GHEX=$(python3 -c "import sys; print(open(sys.argv[1], 'rb').read().hex())" "$B/src/genesis.signed")
dev src
python3 "$here/drive.py" source $P "$GHEX" "$B" || exit 1
stop
# The repositories, written into the same vault before the cutoff.
REPOS=$(python3 -c "import json, sys; d = json.load(open(sys.argv[1])); print(*d['repos'])" "$B/source.json")
(cd "$root" && cargo run -q -p graftyard-vault --example restorebed -- "$B/vault" \
  "$(python3 -c "import json, sys; print(json.load(open(sys.argv[1]))['repos_at'])" "$B/source.json")" \
  $REPOS "$B/repos.json") || exit 1
CUTOFF=$(python3 -c "import json, sys; print(json.load(open(sys.argv[1]))['cutoff'])" "$B/source.json")

# 2. The destination: a new install restored from the source's vault at the cutoff.
install dst
G dst genesis --out "$B/dst/genesis.unsigned" --release-key "$B/release.pub" --offline-keys \
  --restore-from vault:bed --cutoff "$CUTOFF" >/dev/null || exit 1
G dst sign "$B/dst/genesis.unsigned" --out "$B/dst/genesis.signed" --key "$B/dst/customer.pem" >/dev/null || exit 1
G dst restore plan --cutoff "$CUTOFF" --dir "$B/vault" --out "$B/plan.json" || exit 1
dev dst
G dst install --genesis "$B/dst/genesis.signed" --edge "$F" || exit 1
# Pages of at most PAGE_BYTES row bytes (`restore-pages`): 300 by default here posts every chain of more than 300 bytes in
# pages of a row or two, each voter's importer resuming from its last row; the rerun sends only each chain's first
# page and its last.
apply() { G dst restore apply --genesis "$B/dst/genesis.signed" --key "$B/dst/customer.pem" --dir "$B/vault" \
  --edge "$F" --no-tokens --mint-key "$B/dst/mint-key.json" --page-bytes "${PAGE_BYTES:-300}" "$@"; }
# Step 5 first with writes left closed: every chain is at its index, and each refuses a client write `gated`.
apply --out "$B/apply-closed.json" --no-open; closed=$?
ok=1; [ $closed = 0 ] || { echo "FAIL: restore apply --no-open exited $closed"; ok=0; }
python3 "$here/drive.py" gated $P "$B" "$B/apply-closed.json" || ok=0
# Then again, which opens them: every re-apply command joins the row it committed the first time.
apply --out "$B/apply.json"; applied=$?
# One repository's pack is missing from the vault: apply restores every chain, holds that one, and exits non-zero.
[ $applied != 0 ] || { echo "FAIL: restore apply exited 0 with a chain held for a missing pack"; ok=0; }
python3 "$here/drive.py" check $P "$B" "$B/apply.json" || ok=0
n=$(grep -c 'out of bounds\|RuntimeError\|panicked' "$B/dev.log"); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
[ $ok = 1 ] && echo PASS || { echo FAIL; exit 1; }
