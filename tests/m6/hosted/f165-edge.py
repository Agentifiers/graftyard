#!/usr/bin/env python3
"""f165-edge.py FROM_ISO TO_ISO OUT.jsonl: graft-m6a-edge's evidence for F165's cell, from Workers Logs (read only),
in 60 s windows: every `spread_line` the edge logged (`graftyard_lookup::spread_line`: "spread" is "shed", "tierOff",
"elect" or "unanswered", with each member asked and what it answered) and every 5xx line (`fivexx`, with `why`). Both
are structured logs, so the filter is on the key, as `tests/fanout/fivexxwhy.py` does. Prints counts by verdict and
chain, and by 5xx reason. Token from the environment, only as a header.
"""
import collections, json, os, re, sys, time, urllib.request
from datetime import datetime, timezone

acct, tok = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
URL = f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/observability/telemetry/query"
H = {"authorization": f"Bearer {tok}", "content-type": "application/json"}
ms = lambda s: int(datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp() * 1000)
iso = lambda m: datetime.fromtimestamp(m / 1000, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + f"{m % 1000:03d}Z"
SVC = "graft-m6a-edge"


def window(t, key, typ):
    f = [{"key": "$metadata.service", "operation": "eq", "type": "string", "value": SVC},
         {"key": key, "operation": "exists", "type": typ}]
    body = {"queryId": "f165", "timeframe": {"from": t, "to": t + 60_000}, "view": "events", "limit": 2000,
            "parameters": {"filters": f, "limit": 2000}}
    for i in range(5):
        try:
            req = urllib.request.Request(URL, data=json.dumps(body).encode(), method="POST", headers=H)
            return json.load(urllib.request.urlopen(req, timeout=120))["result"].get("events", {}).get("events", [])
        except Exception as e:
            print("retry", i, e, file=sys.stderr)
            time.sleep(3 + 3 * i)
    raise SystemExit("query failed")


def main():
    a, b, out = ms(sys.argv[1]), ms(sys.argv[2]), sys.argv[3]
    rows, full, t = [], [], a
    while t < b:
        for kind, key, typ in (("spread", "spread", "string"), ("5xx", "fivexx", "number")):
            ev = window(t, key, typ)
            if len(ev) >= 2000:
                full.append([kind, iso(t)])
            for e in ev:
                s = e.get("source") or {}
                req = ((e.get("$workers") or {}).get("event") or {}).get("request") or {}
                row = {"at": iso(e["timestamp"]), "kind": kind, "ray": (e.get("$metadata") or {}).get("rayId"),
                       "method": req.get("method"), "path": req.get("path"), "service": (req.get("search") or {}).get("service")}
                if kind == "spread":
                    row.update({k: s.get(k) for k in ("spread", "chain", "second", "held", "members")})
                else:
                    row.update({"status": s.get("fivexx"), "src": s.get("kind"),
                                "why": re.sub(r"https://[^/\s]+/", "/", str(s.get("why") or ""))[:600]})
                rows.append(row)
        t += 60_000
    rows.sort(key=lambda r: r["at"])
    with open(out, "w") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")
    spread = collections.Counter(f"{r['spread']} {r['chain']}" for r in rows if r["kind"] == "spread")
    fivexx = collections.Counter(f"{r['status']} {r['src']} {r['why'][:160]}" for r in rows if r["kind"] == "5xx")
    print(json.dumps({"spread": dict(spread.most_common(20)), "fivexx": dict(fivexx.most_common(10)),
                      "fullWindows": full}))


if __name__ == "__main__":
    main()
