#!/usr/bin/env python3
"""BF-66's checks against ratebed's 20 edges (`tests/ratebed/run.sh`). Usage: driver.py <base url> <edges>.

Each request goes to `/e/<i>/api/v3/meta` with `x-bed-ip`, which the router sends on as `cf-connecting-ip`, so each
address is one anonymous key (limit 60 an hour) and each edge one isolate.
"""
import concurrent.futures as cf
import json
import random
import sys
import time
import urllib.error
import urllib.request

BASE, N = sys.argv[1], int(sys.argv[2])
LIMIT, FLUSH = 60, 20
BOUND = LIMIT + N * FLUSH


def get(edge, ip, path="/api/v3/meta"):
    r = urllib.request.Request(f"{BASE}/e/{edge}{path}", headers={"x-bed-ip": ip, "user-agent": "ratebed"})
    t0 = time.monotonic()
    try:
        with urllib.request.urlopen(r, timeout=60) as a:
            return a.status, dict(a.headers), a.read(), t0, time.monotonic()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read(), t0, time.monotonic()


def burst(ip, n, workers=40):
    edges = [random.randrange(N) for _ in range(n)]
    with cf.ThreadPoolExecutor(workers) as ex:
        return list(ex.map(lambda e: get(e, ip), edges))


def judge(name, got, bound):
    codes = [g[0] for g in got]
    ok = [g for g in got if g[0] == 200]
    bad = [c for c in codes if c not in (200, 403)]
    refusals = [g for g in got if g[0] == 403]
    zero = all(g[1].get("x-ratelimit-remaining") == "0" for g in refusals)
    # A 200's `used` may trail the requests answered before it started by at most the overshoot bound.
    done = sorted(g[4] for g in ok)
    trail = 0
    for g in ok:
        before = sum(1 for t in done if t < g[3])
        trail = max(trail, before - int(g[1].get("x-ratelimit-used", "0")))
    print(f"{name}: {len(ok)} admitted of {len(got)}, {len(refusals)} refused, other {sorted(set(bad))}, "
          f"refusals at remaining 0: {zero}, worst used trail {trail}")
    fail = []
    if len(ok) > bound:
        fail.append(f"admitted {len(ok)} > {bound}")
    if len(ok) < LIMIT:
        fail.append(f"admitted {len(ok)} < the limit {LIMIT}")
    if bad:
        fail.append(f"statuses {sorted(set(bad))}")
    if not zero:
        fail.append("a refusal without x-ratelimit-remaining: 0")
    if trail > N * FLUSH:
        fail.append(f"used trailed by {trail}")
    return fail, len(ok)


def abort(ip, wipe):
    key = f"rate:ip:{ip}"
    q = f"?key={key}" + ("&wipe=1" if wipe else "")
    try:
        urllib.request.urlopen(f"{BASE}/abort{q}", timeout=30).read()
    except Exception as e:  # the aborted object's answer may be lost with it
        print(f"abort {key}: {e}")


fails = []
# Warm: every edge serves the key once, so each isolate holds its window before the burst.
for e in range(N):
    get(e, "198.51.100.1")
f, _ = judge("overshoot", burst("198.51.100.1", 400), BOUND)
fails += f
for wipe, ip in ((False, "198.51.100.2"), (True, "198.51.100.3")):
    first = burst(ip, 200)
    f1, a1 = judge(f"kill{'+wipe' if wipe else ''} before", first, BOUND)
    abort(ip, wipe)
    time.sleep(0.5)
    after = burst(ip, 200)
    a2 = sum(1 for g in after if g[0] == 200)
    print(f"kill{'+wipe' if wipe else ''}: {a2} admitted after the kill, {a1 + a2} in the window")
    fails += f1
    if a1 + a2 > BOUND + LIMIT:
        fails.append(f"kill wipe={wipe}: {a1 + a2} admitted in the window > {BOUND + LIMIT}")
# `/rate_limit`: 35 requests on edges 0..4, then one more on each to flush, then edge N-1 reads the total.
ip = "198.51.100.4"
for k in range(30):
    get(k % 5, ip)
time.sleep(1.2)
for e in range(5):
    get(e, ip)
time.sleep(1.0)
s, h, body, *_ = get(N - 1, ip, "/api/v3/rate_limit")
s2, _, body2, *_ = get(N - 1, ip, "/api/v3/rate_limit")
core = json.loads(body)["resources"]["core"] if s == 200 else {}
core2 = json.loads(body2)["resources"]["core"] if s2 == 200 else {}
print(f"rate_limit: {s} core {core}, again {core2}")
if s != 200 or core.get("used") != 35 or core2.get("used") != 35 or core.get("limit") != LIMIT:
    fails.append(f"rate_limit: want used 35 twice at limit {LIMIT}")
print("\n".join(f"FAIL: {x}" for x in fails) or "driver ok")
sys.exit(1 if fails else 0)
