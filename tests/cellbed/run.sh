#!/usr/bin/env bash
# cellbed: a managed front and two cells end to end in local workerd, at $0 (`build/BUILD-PLAN.md`, M7-WP3 and BF-9's
# managed-cell half; `design/DESIGN.md`, Shape, "Managed cells"; `decisions/DECISIONS.md`, "`front-cells`"). The
# edge's and the site's own builds (test-faults), as six workerd processes, one per account and one per front site:
#
# - the front: its edge (`GRAFTYARD_CELLS` names both cells, `RING_KEY` is front site 0's seed) behind a stand-in
#   front script that sends every request to the install's host, as the zone would; and its three site scripts, each
#   its own process so each has its own ring host, holding the global `Names` and `Tokens` groups;
# - cell 1 and cell 2: each one process with its edge (`GRAFTYARD_CELL`, `RING_KEY` its first site's seed) and its
#   three site scripts (`GRAFTYARD_CELL`), whose `Ids` group leases with the cell's bits. Its table lists the front's
#   sites as `Https`, so its members and edge reach the front's `Names` and `Tokens` only through signed ring calls.
#
# Site ids are global: the front's are 0 to 2, cell 1's 8 to 10, cell 2's 16 to 18, so one owner's `Placement` row
# means the same sites to the front and to the cell. `drive.py` seeds one owner per cell (its login, `Placement` row
# naming the cell's sites, and PAT on the front; its `Authz` chain and repository in the cell; the `RepoOwner` row on
# the front), creates five labels per repository through the front, and pages each list two at a time by its `link`
# headers, as `octokit.paginate` does: page 2 on is `/repositories/{id}`, routed by the id's cell bits. Every page must
# be the owner's own repository's, and each cell's log must show its own pages and none of the other's. The front
# counts rate limits (`RATE_LIMITS=on`) for what it forwards: each routed page's `x-ratelimit-used` is one above the
# last, the window shared across both cells' routes. Then the
# caller's routes (`/user` by token, `/users/{login}`), an id with the other cell's bits, the front's own `/meta`, and
# a cell edge's refusals of calls the front did not sign. Exits 1 unless all hold and no process logged a wasm trap.
#   bash tests/cellbed/run.sh             # build the edge and the site, serve, drive, stop
#   B=<dir> bash tests/cellbed/run.sh     # reuse builds already in <dir>/{edge,site}
# Needs worker-build, tests/m0's wrangler, and python3's `cryptography`. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite
P=${P:-8840}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=${B:-$(mktemp -d)}; mkdir -p "$B"
# coldwrite's site entry, with its `/mk` naming each member by its slot in the record, as
# `PlacementRecord::bootstrap_members` does: coldwrite's sites are 0 to 2, where slot and site agree, and a cell's are
# not.
python3 - "$cw/site.mjs" "$B/site.mjs" <<'PY' || exit 1
import sys
s = open(sys.argv[1]).read()
for old, new in [("getByName(`${chain}#${record.generation}#f${s}`)",
                  "getByName(`${chain}#${record.generation}#f${record.sites.indexOf(s)}`)"),
                 ("slot: s, generation: record.generation, do_name: `${chain}#${record.generation}#f${s}`",
                  "slot: record.sites.indexOf(s), generation: record.generation, "
                  "do_name: `${chain}#${record.generation}#f${record.sites.indexOf(s)}`"),
                 ("    if (url.pathname === \"/mk\") {",
                  "    if (url.pathname === \"/call\") {\n"
                  "      const { site: at, name, path, body } = await req.json();\n"
                  "      const r = await this.env[`MEMBER_${at}`].getByName(name).fetch(`https://member${path}`,\n"
                  "        body === undefined || body === null ? {} : { method: \"POST\", body: JSON.stringify(body) });\n"
                  "      const t = await r.text();\n"
                  "      let v = t;\n"
                  "      try { v = JSON.parse(t); } catch {}\n"
                  "      return Response.json({ status: r.status, body: v });\n"
                  "    }\n"
                  "    if (url.pathname === \"/mk\") {"),
                 ]:
    assert s.count(old) == 1, old
    s = s.replace(old, new)
open(sys.argv[2], "w").write(s)
PY
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$1" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
[ -f "$B/site/index.js" ] || build site
[ -f "$B/edge/index.js" ] || build edge
ln -sfn "$B/site" "$B/out"
# The ring seeds, one per site. Then cell 1's install (`graftyard init`, its own customer key), its table (its three
# sites, and the front's three as `Https` sites of the front account, so the genesis's `Keys.ring` lists the front's
# keys, `graftyard genesis`), and a genesis its customer key signs, which places its system chains on its own sites.
(cd "$root" && cargo build -q -p graftyard) || exit 1
G() { "$root/target/debug/graftyard" --config "$B/cell1/install.toml" "$@"; }
python3 - "$B" <<'PY' || exit 1
import json, os, sys
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as ser
b = sys.argv[1]
seeds = {i: os.urandom(32) for i in [0, 1, 2, 8, 9, 10, 16, 17, 18]}
json.dump({i: s.hex() for i, s in seeds.items()}, open(f"{b}/seeds.json", "w"))
json.dump({i: list(Ed25519PrivateKey.from_private_bytes(s).public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw))
           for i, s in seeds.items()}, open(f"{b}/pubs.json", "w"))
PY
rm -rf "$B/cell1"; mkdir -p "$B/cell1"
for k in customer release; do
  openssl genpkey -algorithm ed25519 -out "$B/cell1/$k.pem" 2>/dev/null
  openssl pkey -in "$B/cell1/$k.pem" -pubout -out "$B/cell1/$k.pub" 2>/dev/null
done
G init --account cell1 --zone cells.example --customer-key "$B/cell1/customer.pub" >/dev/null || exit 1
python3 - "$B" "$P" <<'PY' || exit 1
import json, re, sys
b, port = sys.argv[1], int(sys.argv[2])
pubs = json.load(open(f"{b}/pubs.json"))
path = f"{b}/cell1/install.toml"
toml = "".join(l + "\n" for l in open(path).read().splitlines() if l not in ("sites = []", "rtt = []"))
for n, (i, acct) in enumerate([(8, "cell1"), (9, "cell1"), (10, "cell1"), (0, "front"), (1, "front"), (2, "front")]):
    toml += (f'\n[[sites]]\nid = {i}\nscript = "{acct}-site-{i}"\naccount = "{acct}"\n'
             f'region = "{["enam", "weur", "apac"][n % 3]}"\nbucket = "{acct}-packs-{i}"\nspare = false\n')
    if acct == "cell1":
        toml += '\n[sites.link.binding]\nmember_class = "Member"\n'
    else:
        toml += f'\n[sites.link.https]\nring_host = "127.0.0.1:{port + 1 + i}"\nkey = {pubs[str(i)]}\n'
for a, peer, ms in [(8, 9, 90), (8, 10, 180), (9, 10, 170)]:
    toml += f"\n[[rtt]]\nfrom = {a}\npeer = {peer}\nmedian_ms = {ms}\nat = 1\n"
open(path, "w").write(toml)
json.dump({k: re.search(rf'^{k}\s*=\s*"([^"]*)"', toml, re.M).group(1) for k in ("install", "customer_key")},
          open(f"{b}/cell1-anchor.json", "w"))
PY
G genesis --out "$B/cell1/genesis.unsigned" --release-key "$B/cell1/release.pub" --offline-keys --sites 8,9,10 \
  >/dev/null || exit 1
G sign "$B/cell1/genesis.unsigned" --out "$B/cell1/genesis.signed" --key "$B/cell1/customer.pem" >/dev/null || exit 1
python3 - "$B" "$root" "$P" <<'PY' || exit 1
import json, sys
b, root, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
HOST = "cells.example"
regions = ["enam", "weur", "apac"]
accounts = {"front": [0, 1, 2], "cell1": [8, 9, 10], "cell2": [16, 17, 18]}
pubs = {int(k): v for k, v in json.load(open(f"{b}/pubs.json")).items()}
def site(i, acct, link):
    return {"id": i, "script": f"{acct}-site-{i}", "account": acct, "region": regions[accounts[acct].index(i)],
            "jurisdiction": None, "bucket": f"{acct}-packs-{i}", "release": None, "link": link, "spare": False}
binding = {"binding": {"member_class": "Member"}}
https = lambda i, host: {"https": {"ring_host": host, "key": pubs[i]}}
# Each front site's ring host is its own process's port. A cell's three sites share its process's port: the front
# reads a new account's `Identity` chain in its cell over the ring ("`front-content`"), and the cell's entry sends a
# ring call to the site of the member slot its object name ends in (`#f<slot>`), each chain here being on the cell's
# three sites in order.
front_host = {i: f"127.0.0.1:{port + 1 + n}" for n, i in enumerate(accounts["front"])}
cell_port = {"cell1": port + 10, "cell2": port + 20}
front_table = [site(i, "front", binding) for i in accounts["front"]] + [
    site(i, a, https(i, f"127.0.0.1:{cell_port[a]}")) for a in ("cell1", "cell2") for i in accounts[a]]
cell_table = {a: [site(i, a, binding) for i in accounts[a]] + [site(i, "front", https(i, front_host[i])) for i in accounts["front"]]
              for a in ("cell1", "cell2")}
tri = lambda ids: {"name": "Tri", "sites": ids, "home": ids[0], "generation": 1, "moving_from": None, "at": 1}
front_genesis = {"names": tri(accounts["front"]), "tokens": tri(accounts["front"]), "ids": tri(accounts["front"])}
cell_genesis = {a: {"names": tri(accounts["front"]), "tokens": tri(accounts["front"]), "ids": tri(accounts[a])}
                for a in ("cell1", "cell2")}
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
formats = "32.1,32.4,32.5,32.6,32.7,32.9,16.2,17.2,18.2,20.1,32.10,18.4,32.8,32.12,32.14,18.3"
cells = [{"cell": 1, "account": "cell1", "host": f"127.0.0.1:{port + 10}"},
         {"cell": 2, "account": "cell2", "host": f"127.0.0.1:{port + 20}"}]
# Cell 1 runs a real `Release` group (its anchor, from `graftyard init` below): the front reads its view over the
# signed call and pins its edge while it holds an `EdgePointer`. Cell 2 names no anchor, so the front reads nothing.
anchor = json.load(open(f"{b}/cell1-anchor.json"))
cells[0].update({"script": "cell1-edge", "install": anchor["install"], "customer_key": anchor["customer_key"]})
trust = {"GRAFTYARD_INSTALL": anchor["install"], "GRAFTYARD_CUSTOMER_KEY": anchor["customer_key"]}
json.dump({"host": HOST, "port": port, "cells": cells, "front_sites": front_host}, open(f"{b}/bed.json", "w"))
def ring(i):
    return [{"binding": "RING_KEY", "store_id": f"ring{i}", "secret_name": "ring"}]
def site_cfg(i, acct, table, genesis, cell_bits):
    mine = accounts[acct]
    return {
        "name": f"{acct}-site-{i}", "main": f"{b}/site.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(i), "GRAFTYARD_SITES": json.dumps(table), "GRAFTYARD_GENESIS": json.dumps(genesis),
                 "GRAFTYARD_CELL": str(cell_bits), "CALL_MS": "0", **(trust if acct == "cell1" else {})},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t}", "class_name": c, **({} if t == i else {"script_name": f"{acct}-site-{t}"})}
            for n, c in classes for t in mine]},
        "r2_buckets": [{"binding": f"BUCKET_{t}", "bucket_name": f"{acct}-packs-{t}"} for t in mine],
        "secrets_store_secrets": ring(i),
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }
def edge_cfg(name, acct, table, genesis, extra, key_site):
    mine = accounts[acct]
    return {
        "name": name, "main": f"{b}/edge/index.js", "compatibility_date": "2026-10-01",
        "vars": {"PLAN": "pro", "SSH_OPTION": "off", "EDGE_CAP_BYTES": "80000000", "FORMATS_ENABLED": formats,
                 "PART_BYTES": "5242880", "HOST": HOST, "GRAFTYARD_SITES": json.dumps(table),
                 "GRAFTYARD_GENESIS": json.dumps(genesis), "LOGINS": "{}", **(trust if acct == "cell1" else {}),
                 **extra},
        "durable_objects": {"bindings": [{"name": f"{c}_{t}", "class_name": k, "script_name": f"{acct}-site-{t}"}
                                         for c, k in classes for t in mine]},
        "r2_buckets": [{"binding": f"BUCKET_{t}", "bucket_name": f"{acct}-packs-{t}"} for t in mine],
        "secrets_store_secrets": ring(key_site),
    }
# The front: a stand-in zone script, then the front edge, in one process; each front site in its own.
open(f"{b}/front.mjs", "w").write(
    "export default { async fetch(req, env) { const url = new URL(req.url); url.hostname = %s; url.port = '';"
    " return env.EDGE.fetch(new Request(url, req)); } };\n" % json.dumps(HOST))
json.dump({"name": "front-zone", "main": f"{b}/front.mjs", "compatibility_date": "2026-10-01",
           "services": [{"binding": "EDGE", "service": "front-edge"}]}, open(f"{b}/w-front-zone.json", "w"))
front_edge = edge_cfg("front-edge", "front", front_table, front_genesis,
                      {"GRAFTYARD_CELL": "0", "GRAFTYARD_CELLS": json.dumps(cells), "RATE_LIMITS": "on",
                       "MANAGED": "on"}, 0)
# The front's `RateCounter` (`workers/edge/src/rate.rs`, `RATE_<first site>`) is the site build's class in a script of
# the front edge's own process: local workerd hands an object of this class called from another process no `id.name`,
# which it keys its windows by, and a hosted front edge and its first site share an account.
front_edge["durable_objects"]["bindings"].append({"name": "RATE_0", "class_name": "RateCounter", "script_name": "front-rate"})
json.dump(front_edge, open(f"{b}/w-front-edge.json", "w"))
open(f"{b}/rate.mjs", "w").write("export { RateCounter } from './site/index.js';\nexport default { fetch() { return new Response(null, { status: 404 }); } };\n")
json.dump({"name": "front-rate", "main": f"{b}/rate.mjs", "compatibility_date": "2026-10-01",
           "durable_objects": {"bindings": [{"name": "RATE_0", "class_name": "RateCounter"}]},
           "migrations": [{"tag": "v1", "new_sqlite_classes": ["RateCounter"]}]}, open(f"{b}/w-front-rate.json", "w"))
for i in accounts["front"]:
    json.dump(site_cfg(i, "front", front_table, front_genesis, 0), open(f"{b}/w-front-site-{i}.json", "w"))
# Each cell: its entry (`/mk` to its first site script, a ring call to the site of its object's slot, the rest to its
# edge, unchanged), its edge, its sites.
open(f"{b}/cell.mjs", "w").write(
    "export default { async fetch(req, env) { const p = new URL(req.url).pathname;"
    " if (p.startsWith('/_graftyard/ring/')) {"
    " const slot = /%23f(\\d+)/.exec(p) ?? /#f(\\d+)/.exec(decodeURIComponent(p));"
    " return env[`SITE_${slot ? slot[1] : 0}`].fetch(req); }"
    " return ['/mk', '/call'].includes(p) ? env.SITE_0.fetch(req) : env.EDGE.fetch(req); } };\n")
for n, a in ((1, "cell1"), (2, "cell2")):
    first = accounts[a][0]
    json.dump({"name": f"{a}-entry", "main": f"{b}/cell.mjs", "compatibility_date": "2026-10-01",
               "services": [{"binding": f"SITE_{k}", "service": f"{a}-site-{t}"} for k, t in enumerate(accounts[a])]
               + [{"binding": "EDGE", "service": f"{a}-edge"}]},
              open(f"{b}/w-{a}-entry.json", "w"))
    json.dump(edge_cfg(f"{a}-edge", a, cell_table[a], cell_genesis[a], {"GRAFTYARD_CELL": str(n)}, first),
              open(f"{b}/w-{a}-edge.json", "w"))
    for i in accounts[a]:
        json.dump(site_cfg(i, a, cell_table[a], cell_genesis[a], n), open(f"{b}/w-{a}-site-{i}.json", "w"))
open(f"{b}/.dev.vars", "w").write("BED_TOKEN=cell-bed\n")
PY
cd "$B" || exit 1
DEVS=()
trap 's=$?; for d in "${DEVS[@]}"; do kill -- -$d 2>/dev/null; done; wait 2>/dev/null; [ -z "${KEEP:-}" ] && rm -rf "$B/state"*; exit $s' EXIT
secret() {  # store site, config, state dir
  python3 -c "import json,sys; print(json.load(open('seeds.json'))[sys.argv[1]], end='')" "$1" |
    "$W" secrets-store secret create "ring$1" --name ring --scopes workers --persist-to "$3" -c "$2" >>"$B/secrets.log" 2>&1 \
    || { tail -20 "$B/secrets.log"; exit 1; }
}
serve() {  # name port inspector state configs...
  local name=$1 port=$2 insp=$3 state=$4; shift 4
  local cfgs=(); for c in "$@"; do cfgs+=(-c "$c"); done
  setsid "$W" dev --port "$port" --inspector-port "$insp" "${cfgs[@]}" --persist-to "$state" >"$B/dev-$name.log" 2>&1 &
  DEVS+=($!)
}
for i in 0 1 2; do
  secret "$i" "w-front-site-$i.json" "$B/state-front-$i"
  serve "front-site-$i" $((P + 1 + i)) $((P + 101 + i)) "$B/state-front-$i" "w-front-site-$i.json"
done
secret 0 w-front-edge.json "$B/state-front"
serve front "$P" $((P + 100)) "$B/state-front" w-front-zone.json w-front-edge.json w-front-rate.json
for n in 1 2; do
  ids=$( [ $n = 1 ] && echo "8 9 10" || echo "16 17 18" ); cfgs=("w-cell$n-entry.json" "w-cell$n-edge.json")
  for i in $ids; do secret "$i" "w-cell$n-site-$i.json" "$B/state-cell$n"; cfgs+=("w-cell$n-site-$i.json"); done
  serve "cell$n" $((P + 10 * n)) $((P + 110 + n)) "$B/state-cell$n" "${cfgs[@]}"
done
for l in "$B"/dev-*.log; do
  for _ in $(seq 120); do grep -q "Ready on" "$l" && break; sleep 1; done
  grep -q "Ready on" "$l" || { echo "FAIL: $(basename "$l") never came up"; tail -30 "$l"; exit 1; }
done
# Let the dev registry see every process before the first cross-process binding call.
sleep 3
python3 "$here/drive.py" "$B" "$root"; ok=$?
n=$(cat "$B"/dev-*.log | grep -c 'out of bounds\|RuntimeError'); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=1
[ -n "${KEEP:-}" ] && echo "KEEP: logs in $B"
[ $ok = 0 ] && echo PASS || { echo FAIL; exit 1; }
