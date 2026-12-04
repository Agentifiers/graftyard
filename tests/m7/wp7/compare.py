#!/usr/bin/env python3
"""M7-WP7's hosted restore row (`tests/m7/results/m7-wp7-restore.md`): every non-sharded chain the plan restored, and
the `Tokens` and `Names` shards set A wrote past their creation row, read back from the destination's export endpoint
(`GET /api/graftyard/v1/export/chains/<chain>/entries`, a follower's stored rows) and compared with the rows the vault
holds, byte for byte (`decode_object` and `frame` in crates/git/src/export.rs). The vault side is each `feed/` object
read once through tests/m5/vaulthosted/r2.py's API; the token is an install-scoped export token the destination's
customer key signed (`graftyard vault token`), read from a 0600 file and sent only in a header.

    compare.py <plan.json> <feed dir> <dst edge> <export token file>
    compare.py <plan.json> --entries <bucket dir> <dst edge> <export token file>

`--entries` reads the rows from a vault bucket on disk instead (its `entries/<chain>/<from>-<to>` pages, framed), as
`graftyard lifeboat export` writes one (`decisions/DECISIONS.md`, "`lifeboat-export`"): BM-7's lifeboat-export restore
(`tests/m7/results/m7-wp7-lifeboat-restore-plan.md`).

Prints a line for each non-sharded chain and each mismatch: the plan's index, how many rows the destination served
(its own entries after the restored ones included), and whether rows 1 to the index are the vault's; then a summary.
Exits 1 on any mismatch.
"""
import hashlib
import json
import os
import struct
import sys
import time
import urllib.error
import urllib.request

entries_dir = None
if sys.argv[2] == "--entries":
    plan, entries_dir, edge, tokfile = sys.argv[1], sys.argv[3], sys.argv[4], sys.argv[5]
else:
    plan, feed_dir, edge, tokfile = sys.argv[1:5]
token = open(tokfile).read().strip()


def frames(b):
    i = 0
    while i < len(b):
        (n,) = struct.unpack(">I", b[i:i + 4])
        body, digest = b[i + 4:i + 4 + n], b[i + 4 + n:i + 36 + n]
        if hashlib.sha256(body).digest() != digest:
            raise ValueError("frame digest")
        yield body
        i += 36 + n


# The vault's rows per chain, by index, from every feed object (an object holds each chain's rows from `first`).
# Or, with `--entries`, from each chain's pages: `entries/<chain>/<from:020>-<to:020>`, rows from..to framed.
vault = {}
if entries_dir:
    top = os.path.join(entries_dir, "entries")
    for chain in os.listdir(top):
        for name in os.listdir(os.path.join(top, chain)):
            first, last = (int(x) for x in name.split("-"))
            got = list(frames(open(os.path.join(top, chain, name), "rb").read()))
            if len(got) != last - first + 1:
                sys.exit(f"entries/{chain}/{name}: {len(got)} rows, not {last - first + 1}")
            vault.setdefault(chain, {}).update({first + k: r for k, r in enumerate(got)})
else:
    for name in sorted(os.listdir(feed_dir)):
        it = frames(open(os.path.join(feed_dir, name), "rb").read())
        head = json.loads(next(it))
        for chain, first, n in head["entries"]:
            rows = vault.setdefault(chain, {})
            for k in range(n):
                rows[first + k] = next(it)

chains = json.load(open(plan))["chains"]
# Every chain but the creation-only shards (one row, the precreate's), which are many and say nothing set A wrote.
pick = [c for c, p in chains.items() if not (c.startswith(("tokens:", "names:")) and p["index"] <= 1)]


def entries(chain, index):
    out, frm = [], 1
    while frm <= index:
        url = f"{edge}/api/graftyard/v1/export/chains/{chain}/entries?from={frm}"
        req = urllib.request.Request(url, headers={"authorization": f"Bearer {token}", "user-agent": "graftyard-m7r"})
        for attempt in range(4):
            try:
                with urllib.request.urlopen(req, timeout=60) as r:
                    page = list(frames(r.read()))
                break
            except urllib.error.HTTPError as e:
                if attempt == 3:
                    return out, f"HTTP {e.code} {e.read()[:200]!r}"
                time.sleep(3)
            except OSError as e:
                if attempt == 3:
                    return out, f"{e}"
                time.sleep(3)
        if not page:
            break
        out += page
        frm += len(page)
    return out, None


bad = 0
for n, c in enumerate(sorted(pick)):
    if n % 200 == 0:
        print(f"{n} of {len(pick)} read", flush=True)
    index = chains[c]["index"]
    got, err = entries(c, index)
    want = [vault.get(c, {}).get(i) for i in range(1, index + 1)]
    ok = err is None and got[:index] == want and None not in want
    bad += not ok
    if not ok or not c.startswith(("tokens:", "names:")):
        print(f"{c}: index {index} served {len(got)} {'byte-equal' if ok else 'MISMATCH'}{' ' + err if err else ''}", flush=True)
print(f"{len(pick) - bad} of {len(pick)} chains byte-equal to the vault through their plan index")
sys.exit(1 if bad else 0)
