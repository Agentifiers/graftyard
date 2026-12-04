#!/usr/bin/env bash
# M7-WP5's group move in local workerd, on the site script's own build (workers/site, test-faults): three site scripts
# bound to each other's classes as f113bed binds them. `driver.mjs` builds a test-register group as `Solo` on site 0,
# keeps a writer appending to one key while it asks the leader's `/move` with the `Tri` record `graftyard
# leave-evaluation` signed as the intent's `default` (F249) until `Done` (two
# `Grow`s, each a one-site `Joint`, and their `Leave`s), then reads every voter's register. A member's `/ping` waits
# 40 ms (`PING_MS`), so a new voter passes MIN_PAIR_RTT. Exits 1 unless the Solo member led on its own, the move ends
# on three voters in `Normal`, no write failed, and every acknowledged write is in every voter's value and on its
# disk, in order (BM-7's "A `Solo` group moves to `Tri` under load with no failed write"), and each site's registry row
# names its voter and sites 0 to 2 (F252).
#   bash tests/solobed/run.sh             # build, serve, drive, stop
#   OUT=dir bash tests/solobed/run.sh     # reuse a site build in dir/out
# Needs worker-build and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8798}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=${OUT:-$(mktemp -d)}; cp "$here/driver.mjs" "$B/"
if [ ! -f "$B/out/index.js" ]; then
  (cd "$root/workers/site" && worker-build --release --out-dir "$B/out" --features test-faults) >"$B/build.log" 2>&1 \
    || { tail -20 "$B/build.log"; exit 1; }
fi
# The target record is what `graftyard leave-evaluation` signs (F249): an evaluation install on site 0 alone with a
# vendor key, its genesis signed and committed, then sites 1 and 2 and their latency rows recorded as `sites add`
# records them. The vendor key must be refused and the customer's intent must be one the group accepts.
G=${GRAFTYARD:-$root/target/debug/graftyard}
[ -x "$G" ] || (cd "$root" && cargo build -q -p graftyard) || exit 1
L="$B/leave"; rm -rf "$L"; mkdir -p "$L"
for k in customer vendor release; do
  openssl genpkey -algorithm ed25519 -out "$L/$k.pem" 2>/dev/null && openssl pkey -in "$L/$k.pem" -pubout -out "$L/$k.pub"
done
"$G" --config "$L/install.toml" init --account acct --zone solobed.example --customer-key "$L/customer.pub" --evaluation
site() { printf '\n[[sites]]\nid = %s\nscript = "solobed-%s"\naccount = "acct"\nregion = "%s"\nbucket = "solobed-%s"\nspare = false\n[sites.link.binding]\nmember_class = "Member"\n' "$1" "$1" "$2" "$1"; }
grep -v '^sites = \[\]$' "$L/install.toml" | grep -v '^rtt = \[\]$' >"$L/t" && mv "$L/t" "$L/install.toml"
site 0 enam >>"$L/install.toml"
"$G" --config "$L/install.toml" genesis --out "$L/genesis.unsigned" --release-key "$L/release.pub" \
  --vendor-key "$L/vendor.pub" --offline-keys >/dev/null || exit 1
"$G" sign "$L/genesis.unsigned" --out "$L/genesis.signed" --key "$L/customer.pem" >/dev/null || exit 1
python3 - "$L" <<'PY'
import json, sys, time
L = sys.argv[1]
g = open(f"{L}/genesis.signed", "rb").read().hex()
json.dump({"count": 1, "entries": [[g, int(time.time() * 1000) - 60000]], "pending": []}, open(f"{L}/view.json", "w"))
PY
site 1 weur >>"$L/install.toml"; site 2 apac >>"$L/install.toml"
for r in "0 1 98" "0 2 194" "1 2 187"; do set -- $r; printf '\n[[rtt]]\nfrom = %s\npeer = %s\nmedian_ms = %s\nat = 1\n' "$@" >>"$L/install.toml"; done
leave() { "$G" --config "$L/install.toml" leave-evaluation --entries "$L/view.json" --key "$L/$1.pem" --out "$L/leave.signed"; }
if leave vendor >"$L/vendor.out" 2>&1 || ! grep -q "vendor key" "$L/vendor.out"; then
  echo "FAIL: leave-evaluation signed with the vendor key: $(cat "$L/vendor.out")"; exit 1
fi
leave customer >"$L/leave.json" 2>"$L/leave.err" || { echo "FAIL: leave-evaluation: $(cat "$L/leave.err")"; exit 1; }
cat "$L/leave.err"
python3 - "$B" "$root" "$L" <<'PY'
import json, sys
b, root, L = sys.argv[1], sys.argv[2], sys.argv[3]
target = json.load(open(f"{L}/leave.json"))["record"]
print("target record from leave-evaluation:", json.dumps(target))
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
for s in sites:
    s["script"] = f"solobed-{s['id']}"
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/driver.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(sites), "PING_MS": "40", "TARGET": json.dumps(target)},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t['id']}", "class_name": c, **({} if t["id"] == me else {"script_name": t["script"]})}
            for n, c in classes for t in sites]},
        "r2_buckets": [{"binding": f"BUCKET_{t['id']}", "bucket_name": f"solobed-{t['id']}"} for t in sites],
        "queues": {"producers": [{"binding": "PRSYNC", "queue": f"solobed-q{me}"}]},
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }, open(f"{b}/wrangler{me}.json", "w"))
PY
setsid "$W" dev --port $P -c "$B/wrangler0.json" -c "$B/wrangler1.json" -c "$B/wrangler2.json" --persist-to "$B/state" \
  >"$B/dev.log" 2>&1 & DEV=$!
trap 's=$?; kill -- -$DEV 2>/dev/null; wait $DEV 2>/dev/null; [ -z "${OUT:-}" ] && rm -rf "$B"; exit $s' EXIT
for _ in $(seq 120); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
r=$(curl -s -m 300 "http://127.0.0.1:$P/drive?chain=${CHAIN:-repo:900301}")
[ -n "${OUT:-}" ] && echo "$r" >"$B/drive.json"
python3 - "$r" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
ok = True
def fail(m):
    global ok
    print("FAIL:", m); ok = False
if r.get("role") != "leader":
    fail(f"the Solo member never led on its own: {r}")
    sys.exit(1)
steps = [s["step"] for s in r["steps"]]
print("steps:", steps, f"in {r['moveMs']} ms")
for s in r["steps"]:
    if s["error"]:
        print("  step answer with error:", s)
if steps[-1:] != ["Done"]:
    fail("the move never reached Done")
# The member answers each step as its Debug form (`Grow { add: SiteId(1) }`).
taken = [s for s in steps if s not in ("Done", None)]
want = ["Grow { add: SiteId(1) }", "Leave", "Grow { add: SiteId(2) }", "Leave"]
if taken != want:
    fail(f"steps taken {taken}, want {want}")
if r["configKind"] != "normal" or len(r["voters"]) != 3:
    fail(f"the group ended on {r['configKind']} with voters {r['voters']}")
w = r["writes"]
acked = [x for x in w if x["ok"]]
failed = [x for x in w if not x["ok"]]
during = sum(1 for x in w if x["phase"] == "move")
print(f"writes: {len(w)}, {during} while moving, {len(acked)} acknowledged, {len(failed)} not")
for x in failed[:5]:
    print("  not acknowledged:", x)
if failed:
    fail(f"{len(failed)} writes failed")
if during < 10:
    fail(f"only {during} writes ran while the group moved")
want = "".join(f"{x['n']}," for x in acked)
for a in r["audits"]:
    print(f"  {a['do_name']} on site {a['site']}: {len((a['value'] or '').split(',')) - 1} values in fold, "
          f"{len((a['disk'] or '').split(',')) - 1} on disk")
    if a["value"] != want or a["disk"] != want:
        fail(f"{a['do_name']} does not hold every acknowledged write in order: {a.get('raw')}")
print("applied:", r["applied"])
# F252: each site's registry row names that site's voter and all three sites, as each voter rewrote it on the config
# that grew the group, the Solo member's row included.
by_site = {int(v.split("#f")[-1]): v for v in r["voters"]}
for x in r["rows"]:
    row = x["row"] or {}
    print(f"  registry row on site {x['site']}: {x['status']} {row.get('do_name')} sites {row.get('sites')}")
    if x["status"] != 200 or row.get("do_name") != by_site.get(x["site"]) or sorted(row.get("sites", [])) != [0, 1, 2]:
        fail(f"site {x['site']}'s registry row is not its voter's with sites 0 to 2: {x}")
sys.exit(0 if ok else 1)
PY
ok=$?
n=$(grep -c 'out of bounds\|RuntimeError\|panicked' "$B/dev.log"); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=1
[ $ok = 0 ] && echo PASS || { echo FAIL; exit 1; }
