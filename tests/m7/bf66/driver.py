#!/usr/bin/env python3
"""BF-66 hosted (`tests/m7/bf66/row.sh run`). Usage: driver.py <edge url> <out dir>.

Every request is anonymous, so it counts against this orb's source address (`rate:ip:<addr>`, 60 an hour). Cloudflare
picks the isolates; each answer names its own in `x-graft-rate-isolate` (test installs), and the bound is
LIMIT + RATE_FLUSH per isolate seen, which is BF-66's at 20 isolates.

1. Latency: 60 `/rate_limit` reads, which do not count and each wait one counter round trip (server-timing `rate`),
   the first on a counter object that does not exist yet. Plus the `rate` stage of every counted request that waited.
2. Overshoot: 400 requests to `/api/v3/meta` at 40 at once. Pass: at most LIMIT + 20 * isolates answered 200, every
   refusal a 403 with `x-ratelimit-remaining: 0` and `retry-after`, no other status.
3. The kill: the key's counter is aborted with its storage kept, through a scratch Worker `graft-m4a-ratekill` bound to
   site a's `RateCounter`, then 200 more; then aborted with its storage deleted, then 200 more. Pass: each kill lets
   at most one window (LIMIT) plus RATE_FLUSH per isolate through.

The window is the key's (offset hashed from its name); a run starts only with 15 minutes of it left. Writes
<out>/requests.jsonl, one line per request.
"""
import concurrent.futures as cf
import hashlib
import json
import os
import re
import secrets
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

EDGE, OUT = sys.argv[1], sys.argv[2]
LIMIT, FLUSH = 60, 20
REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
WRANGLER = os.environ.get("WRANGLER", f"{REPO}/tests/m0/node_modules/.bin/wrangler")
rows = open(f"{OUT}/requests.jsonl", "a")


def get(path, phase):
    r = urllib.request.Request(f"{EDGE}{path}", headers={"user-agent": "graftyard-bf66"})
    t0 = time.time()
    try:
        with urllib.request.urlopen(r, timeout=60) as a:
            s, h, body = a.status, dict(a.headers), a.read()
    except urllib.error.HTTPError as e:
        s, h, body = e.code, dict(e.headers), e.read()
    except Exception as e:  # a transport failure is a status of its own
        s, h, body = 0, {}, str(e).encode()
    h = {k.lower(): v for k, v in h.items()}
    m = re.search(r"(?:^|, )rate;dur=(\d+)", h.get("server-timing", ""))
    row = {"phase": phase, "path": path, "status": s, "t0": t0, "t1": time.time(), "isolate": h.get("x-graft-rate-isolate"),
           "colo": h.get("x-graft-colo"), "used": h.get("x-ratelimit-used"), "remaining": h.get("x-ratelimit-remaining"),
           "retry_after": h.get("retry-after"), "rate_ms": int(m[1]) if m else None}
    rows.write(json.dumps(row) + "\n")
    rows.flush()
    return row, body


def burst(n, phase, workers=40):
    with cf.ThreadPoolExecutor(workers) as ex:
        return [r for r, _ in ex.map(lambda _: get("/api/v3/meta", phase), range(n))]


def address():
    t = urllib.request.urlopen("https://www.cloudflare.com/cdn-cgi/trace", timeout=20).read().decode()
    return re.search(r"^ip=(.+)$", t, re.M)[1]


def window_left(name, now):
    off = int.from_bytes(hashlib.sha256(name.encode()).digest()[:8], "big") % 3600
    start = (now - off) // 3600 * 3600 + off if now >= off else off - 3600
    return start + 3600 - now


class Ratekill:
    """The scratch Worker bound to site a's `RateCounter` (`RATE_0`), deployed with a one-time token, deleted after."""

    def __init__(self):
        self.name, self.tok, self.work = "graft-m4a-ratekill", secrets.token_hex(24), tempfile.mkdtemp()
        open(f"{self.work}/index.js", "w").write("""
export default { async fetch(req, env) {
  if (req.headers.get('x-t') !== env.TOKEN) return new Response('no', { status: 403 });
  const u = new URL(req.url), k = u.searchParams.get('key');
  const r = await env.RATE_0.get(env.RATE_0.idFromName(k)).fetch('https://rate/abort' + (u.searchParams.get('wipe') ? '?wipe=1' : ''), { method: 'POST' });
  return new Response(await r.text(), { status: r.status });
} };""")
        json.dump({"name": self.name, "main": f"{self.work}/index.js", "compatibility_date": "2026-10-01", "workers_dev": True,
                   "durable_objects": {"bindings": [{"name": "RATE_0", "class_name": "RateCounter",
                                                     "script_name": "graft-m4a-site-a"}]}}, open(f"{self.work}/w.json", "w"))
        fd = os.open(f"{self.work}/s.json", os.O_WRONLY | os.O_CREAT, 0o600)
        os.write(fd, json.dumps({"TOKEN": self.tok}).encode())
        os.close(fd)
        for wait in (10, 30, None):
            r = subprocess.run([WRANGLER, "deploy", "-c", f"{self.work}/w.json", "--secrets-file", f"{self.work}/s.json"],
                               capture_output=True, text=True)
            if not r.returncode or wait is None:
                break
            time.sleep(wait)
        if r.returncode:
            sys.exit(f"ratekill deploy failed: {r.stderr[-300:]}")
        self.base = f"https://{self.name}." + EDGE.split("://")[1].split(".", 1)[1]
        print("ratekill deployed", flush=True)

    def abort(self, key, wipe):
        q = f"?key={urllib.parse.quote(key)}" + ("&wipe=1" if wipe else "")
        for _ in range(12):
            r = subprocess.run(["curl", "-s", "-m", "30", "-X", "POST", "-H", "@-", "-w", "\n%{http_code}", self.base + q],
                               input=f"x-t: {self.tok}\n", capture_output=True, text=True)
            body, _, code = r.stdout.rpartition("\n")
            # The aborted object's own answer may be lost with it: h1's wipe answered 500 "error code: 1101" (the
            # Worker threw as its stub's object reset), and was retried 12 times over 60 s, each one a kill.
            if code == "200" or code == "500":
                return code, body[:120]
            time.sleep(5)
        return code, body[:120]

    def close(self):
        r = subprocess.run([WRANGLER, "delete", self.name, "--force"], capture_output=True, text=True)
        shutil.rmtree(self.work)
        print(f"ratekill deleted: {r.returncode == 0}", flush=True)


def judge(name, got, isolates, allow):
    ok = [g for g in got if g["status"] == 200]
    no = [g for g in got if g["status"] == 403]
    other = sorted({g["status"] for g in got} - {200, 403})
    shaped = all(g["remaining"] == "0" and g["retry_after"] for g in no)
    print(f"{name}: {len(ok)} admitted of {len(got)}, {len(no)} refused, other {other}, refusals shaped: {shaped}, "
          f"isolates seen so far {len(isolates)}, allowed {allow}")
    fail = []
    if len(ok) > allow:
        fail.append(f"{name}: admitted {len(ok)} > {allow}")
    if other:
        fail.append(f"{name}: statuses {other}")
    if not shaped:
        fail.append(f"{name}: a refusal without x-ratelimit-remaining: 0 and retry-after")
    return fail, len(ok)


import urllib.parse  # noqa: E402

ip = address()
key = f"rate:ip:{ip}" if ":" not in ip else None
if key is None:
    sys.exit("an IPv6 source: the key is its /64; this driver handles IPv4 only")
left = window_left(key, int(time.time()))
print(f"key rate:ip:<orb address>, window left {left} s", flush=True)
if left < 900:
    print(f"waiting {left + 5} s for the key's next window", flush=True)
    time.sleep(left + 5)

fails = []
isolates = set()
# 1. Latency: `/rate_limit` waits one counter round trip and does not count.
lat = [get("/api/v3/rate_limit", "latency")[0] for _ in range(60)]
first = lat[0]
rl = [g["rate_ms"] for g in lat[1:] if g["rate_ms"] is not None]
used0 = lat[-1]["used"]
print(f"latency: first /rate_limit (a new counter object) rate {first['rate_ms']} ms, status {first['status']}; "
      f"then p50 {statistics.median(rl) if rl else None} ms, p90 {sorted(rl)[int(len(rl) * 0.9)] if rl else None} ms over "
      f"{len(rl)}; used after them {used0}")
isolates |= {g["isolate"] for g in lat if g["isolate"]}
if not rl or any(g["status"] != 200 for g in lat):
    fails.append("latency: a /rate_limit read failed or carried no rate stage")
# Counts made before the run (the edge day's own checks, on this address) reach the counter as their isolates flush,
# so `used` may rise a little; 60 reads that counted would spend the whole window.
if int(used0 or 0) - int(lat[0]["used"] or 0) >= len(lat) // 2:
    fails.append(f"latency: /rate_limit counted ({lat[0]['used']} used before, {used0} after)")

# 2. Overshoot.
got = burst(400, "overshoot")
isolates |= {g["isolate"] for g in got if g["isolate"]}
f, a0 = judge("overshoot", got, isolates, LIMIT + FLUSH * max(len(isolates), 1))
fails += f
asked = [g["rate_ms"] for g in got if g["rate_ms"] is not None and g["status"] == 200]
print(f"counted requests that waited on the counter: {len(asked)}, rate p50 {statistics.median(asked) if asked else None} ms")

# 3. The kills.
k = Ratekill()
try:
    for wipe in (False, True):
        name = "kill+wipe" if wipe else "kill"
        code, body = k.abort(key, wipe)
        print(f"{name}: abort answered {code} {body!r}")
        time.sleep(1)
        got = burst(200, name)
        isolates |= {g["isolate"] for g in got if g["isolate"]}
        f, _ = judge(name, got, isolates, LIMIT + FLUSH * max(len(isolates), 1))
        fails += f
finally:
    k.close()

s, body = get("/api/v3/rate_limit", "after")
core = json.loads(body).get("resources", {}).get("core") if s["status"] == 200 else None
print(f"rate_limit after: {s['status']} core {core}; isolates seen {len(isolates)}; colos "
      f"{sorted({json.loads(l)['colo'] for l in open(f'{OUT}/requests.jsonl') if json.loads(l)['colo']})}")
print("\n".join(f"FAIL: {x}" for x in fails) or "BF-66 PASS")
sys.exit(1 if fails else 0)
