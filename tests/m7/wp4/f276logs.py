#!/usr/bin/env python3
"""f276logs.py FROM_ISO TO_ISO [OUT.jsonl]: F276's signatures in graft-m7w4's site scripts' Workers Logs (read only),
per site, in 60 s windows: our abort handler's line ("instance terminated", `graftyard_lookup::abort`), the shim's
"Reinitializing", "Module terminated" answers, traps (`out of bounds`, `null function`, `unreachable`), and stale calls
("previous WASM instance", "stale object"). Prints counts per site and pattern, and writes each matching event's time,
site, pattern and first 300 characters to OUT. Token from the environment, only as a header.
"""
import collections, json, os, sys, time, urllib.request
from datetime import datetime, timezone

acct, tok = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
URL = f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/observability/telemetry/query"
H = {"authorization": f"Bearer {tok}", "content-type": "application/json"}
ms = lambda s: int(datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp() * 1000)
iso = lambda m: datetime.fromtimestamp(m / 1000, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + f"{m % 1000:03d}Z"
PATTERNS = ["instance terminated", "Reinitializing", "Module terminated", "out of bounds", "null function",
            "unreachable", "previous WASM instance", "stale object"]


def window(svc, t, needle):
    f = [{"key": "$metadata.service", "operation": "eq", "type": "string", "value": svc}]
    body = {"queryId": "f276", "timeframe": {"from": t, "to": t + 60_000}, "view": "events", "limit": 2000,
            "parameters": {"filters": f, "needle": {"value": needle, "isRegex": False, "matchCase": True}, "limit": 2000}}
    for i in range(5):
        try:
            req = urllib.request.Request(URL, data=json.dumps(body).encode(), method="POST", headers=H)
            return json.load(urllib.request.urlopen(req, timeout=120))["result"].get("events", {}).get("events", [])
        except Exception as e:
            print("retry", i, e, file=sys.stderr)
            time.sleep(3 + 3 * i)
    raise SystemExit("query failed")


def main():
    a, b = ms(sys.argv[1]), ms(sys.argv[2])
    out = sys.argv[3] if len(sys.argv) > 3 else None
    rows, full = [], []
    for site in "abc":
        svc = f"graft-m7w4-site-{site}"
        t = a
        while t < b:
            for p in PATTERNS:
                ev = window(svc, t, p)
                if len(ev) >= 2000:
                    full.append([site, p, iso(t)])
                for e in ev:
                    text = json.dumps(e.get("source") or e.get("$metadata", {}).get("message") or "")
                    if p not in text and p not in json.dumps(e):
                        continue
                    rows.append({"at": iso(e["timestamp"]), "site": site, "p": p, "text": text[:300]})
            t += 60_000
    rows.sort(key=lambda r: r["at"])
    if out:
        with open(out, "w") as f:
            for r in rows:
                f.write(json.dumps(r) + "\n")
    c = collections.Counter(f"{r['site']} {r['p']}" for r in rows)
    first = {}
    for r in rows:
        first.setdefault(f"{r['site']} {r['p']}", r["at"])
    print(json.dumps({"counts": dict(sorted(c.items())), "first": first, "capped": full}, indent=1))


main()
