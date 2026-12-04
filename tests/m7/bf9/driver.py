#!/usr/bin/env python3
"""BF-9's managed-cell half, the same-account stand-in (`tests/m7/bf9/row.sh run`; the lead's GO of 2026-12-04, option
(i); `decisions/OPEN-QUESTIONS.md`, F284). graft-m4a's edge is the front (`GRAFTYARD_CELL=1`, `GRAFTYARD_CELLS` names
cell 0 at graft-m2b's edge, `RATE_LIMITS=on`); graft-m2b's edge is cell 0 (`GRAFTYARD_CELL=0`). m2b's `Keys.ring`
lists no key, so the cell refuses every signed call: this proves the id route and the refusal, not a served page.

    driver.py run <front url> <cell url> <out dir> <m2b repo id> <m4a repo id>
    driver.py base <front url> <out dir> <m4a repo id>     # the m4a id read, before the window and after the revert

Every request is anonymous and read-only. `run` exits 1 on a failed check and 3 on a 5xx the checks do not expect
(the row's stop), and writes <out>/requests.jsonl.
"""
import base64
import json
import os
import sys
import time
import urllib.error
import urllib.request

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as ser

CELL_REFUSAL = "Keys.ring does not list the caller's key"
ok, stop = True, False


def call(url, headers=None, log=None):
    r = urllib.request.Request(url, headers={"user-agent": "graftyard-bf9/1", **(headers or {})})
    t0 = time.time()
    try:
        with urllib.request.urlopen(r, timeout=60) as res:
            s, h, b = res.status, dict(res.headers), res.read()
    except urllib.error.HTTPError as e:
        s, h, b = e.code, dict(e.headers), e.read()
    body = b.decode("utf-8", "replace")
    if log:
        keep = {k.lower(): v for k, v in h.items() if k.lower().startswith(("x-ratelimit", "x-graft-colo", "retry-after"))}
        log.write(json.dumps({"at": round(t0, 3), "url": url.split("workers.dev", 1)[-1], "status": s, "headers": keep,
                              "body": body[:300], "ms": round((time.time() - t0) * 1000)}) + "\n")
    return s, {k.lower(): v for k, v in h.items()}, body


def check(name, cond, detail=""):
    global ok
    print(("ok    " if cond else "FAIL  ") + name + (f": {detail}" if detail else ""))
    ok = ok and bool(cond)


def guard(name, s, expected_5xx=False):
    """The row's stop: any 5xx a check does not expect."""
    global stop
    if s >= 500 and not expected_5xx:
        print(f"STOP  {name}: {s}, a 5xx cellbed does not reproduce")
        stop = True


def signed(seed, cell_host, path, authority, client="192.0.2.1", sign_client=None):
    """A front-to-cell call signed here, as `tests/cellbed/drive.py` signs it (`crates/release/src/ring.rs`,
    `cell_message`)."""
    sk = Ed25519PrivateKey.from_private_bytes(seed)
    key = sk.public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
    at = int(time.time() * 1000)
    parts = [key, cell_host.encode(), at.to_bytes(8, "big"), b"GET", authority.encode(), path.encode(),
             (sign_client if sign_client is not None else client).encode()]
    msg = b"graftyard/cell/request/v1" + b"".join(len(p).to_bytes(4, "big") + p for p in parts)
    return {"x-graftyard-ring-key": key.hex(), "x-graftyard-ring-at": str(at),
            "x-graftyard-ring-sig": base64.urlsafe_b64encode(sk.sign(msg)).rstrip(b"=").decode(),
            "x-graftyard-cell-authority": authority, "x-graftyard-cell-client": client}


def base(front, out, m4a_id):
    with open(f"{out}/requests.jsonl", "a") as log:
        s, _, b = call(f"{front}/api/v3/repositories/{m4a_id}", log=log)
    # m4a's repositories are private, so an anonymous read answers m4a's own 404; routed to m2b, it is the cell's 401.
    by = "m2b (routed)" if CELL_REFUSAL in b else "m4a"
    print(json.dumps({"repositories": m4a_id, "status": s, "served_by": by, "body": b[:200]}))
    return 0 if by == "m4a" and s < 500 else 1


def run(front, cell, out, m2b_id, m4a_id):
    front_host, cell_host = front.split("://", 1)[1], cell.split("://", 1)[1]
    log = open(f"{out}/requests.jsonl", "a")
    # 1. The id route: an m2b repository's id has cell bits 0, which GRAFTYARD_CELLS names, so the front sends it to
    #    m2b's edge signed with its ring key, and m2b refuses it (its `Keys.ring` is empty). Twice, to see the front's
    #    count move.
    used = []
    for n in range(2):
        s, h, b = call(f"{front}/api/v3/repositories/{m2b_id}", log=log)
        guard("id route", s)
        check(f"id route {n + 1}: the cell's refusal came back through the front", s == 401 and CELL_REFUSAL in b,
              f"{s} {b[:120]!r}")
        used.append(h.get("x-ratelimit-used"))
    check("the front counted both, with its own x-ratelimit-* on the cell's answer",
          all(u is not None for u in used) and int(used[1]) == int(used[0]) + 1, f"used {used}")
    # 2. The repository-list form a `link` header carries, the page-2 shape BF-9 names.
    s, _, b = call(f"{front}/api/v3/repositories/{m2b_id}/labels?per_page=2&page=2", log=log)
    guard("page 2", s)
    check("page 2 by id goes to the cell, which refuses it", s == 401 and CELL_REFUSAL in b, f"{s} {b[:120]!r}")
    # 3. An id with the front's own bits (1) names no cell: the front serves it, so no cell refusal.
    own = (int(os.environ.get("FRONT_BITS", "1")) << 45) | (1 << 16)
    s, _, b = call(f"{front}/api/v3/repositories/{own}", log=log)
    guard("front id", s)
    check("an id with the front's bits is served by m4a", s == 404 and CELL_REFUSAL not in b, f"{s} {b[:120]!r}")
    # 3b. The window's known cost: an existing m4a id has bits 0 too, so it goes to m2b until the revert.
    s, _, b = call(f"{front}/api/v3/repositories/{m4a_id}", log=log)
    guard("m4a id", s)
    print(f"note  m4a's own id {m4a_id} during the window: {'routed to m2b' if CELL_REFUSAL in b else 'served by m4a'} ({s})")
    # 4. The front's own routes.
    for p in ("/api/v3/meta", "/api/v3/rate_limit"):
        s, h, b = call(f"{front}{p}", log=log)
        guard(p, s)
        check(f"{p} is the front's own", s == 200 and CELL_REFUSAL not in b, str(s))
    # 5. Login routes (the lead's check 3): the front reads `account_of(login)` on its own `Names` (m4a's), then the
    #    owner's `Placement`, then `by_record`, which picks the cell whose `account` holds the record's home site.
    #    GRAFTYARD_CELLS names an account no site has, so no record picks m2b. Recorded per owner; a 200 from m4a
    #    for an m2b owner's repository would be a wrong-cell serve.
    for owner, repo in (("m2b", "smoke"), ("m3org", "j4")):
        s, h, b = call(f"{front}/api/v3/repos/{owner}/{repo}", log=log)
        guard(f"login route {owner}", s)
        kind = ("routed to the cell" if s == 401 and CELL_REFUSAL in b else "503" if s == 503
                else f"served by m4a ({s})")
        print(f"note  login route GET /repos/{owner}/{repo} through the front: {kind}: {b[:120]!r}")
        if owner == "m2b":
            check("no wrong-cell serve of the m2b owner's repository", s != 200, kind)
        else:
            check("an m4a owner's login route stays on m4a", CELL_REFUSAL not in b, kind)
    # 6. Straight at the cell: forgeries are refused, a plain request is served as before.
    path = f"/api/v3/repositories/{m2b_id}"
    for name, h, want in [
        ("a key the cell does not list", signed(os.urandom(32), cell_host, path, front_host), CELL_REFUSAL),
        ("cell headers with no signature", {"x-graftyard-cell-authority": front_host,
                                            "x-graftyard-cell-client": "192.0.2.1"}, "ring header"),
    ]:
        s, _, b = call(f"{cell}{path}", h, log=log)
        guard(name, s)
        check(f"m2b refuses {name}", s == 401 and want in b, f"{s} {b[:120]!r}")
    s, _, b = call(f"{cell}/api/v3/meta", log=log)
    guard("cell meta", s)
    check("m2b serves a plain request as before", s == 200 and CELL_REFUSAL not in b, str(s))
    log.close()
    print("PASS" if ok and not stop else "FAIL")
    return 3 if stop else (0 if ok else 1)


if __name__ == "__main__":
    a = sys.argv[1:]
    if a[:1] == ["run"] and len(a) == 6:
        sys.exit(run(*a[1:]))
    if a[:1] == ["base"] and len(a) == 4:
        sys.exit(base(*a[1:]))
    print(__doc__)
    sys.exit(2)
