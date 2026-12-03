#!/usr/bin/env python3
"""codemodebed's checks (`run.sh`): graft-mcp's `/codemode` against the stub edge, each judged by what reached it.

Usage: drive.py <port> <stub edge port> <tokens.json>
"""
import json
import sys
import time
import urllib.error
import urllib.request

PORT, EDGE_PORT, TOKENS = sys.argv[1], sys.argv[2], json.load(open(sys.argv[3]))
BASE = f"http://127.0.0.1:{PORT}"
UPSTREAM = "ghu_codemodebedupstream"
fails = []


def http(path, body=None, headers=None, method=None, base=BASE):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, headers=headers or {}, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            raw = r.read()
            return r.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            return e.code, json.loads(raw)
        except ValueError:
            return e.code, raw.decode(errors="replace")


def rpc(method, params, tok, path="/codemode"):
    params = dict(params, _meta={"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                                 "io.modelcontextprotocol/clientCapabilities": {}})
    h = {"authorization": f"Bearer {tok}", "content-type": "application/json",
         "mcp-protocol-version": "2026-07-28", "mcp-method": method}
    if "name" in params:
        h["mcp-name"] = params["name"]
    return http(path, {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}, h)


def tool(name, code, tok):
    s, b = rpc("tools/call", {"name": name, "arguments": {"code": code}}, tok)
    if s != 200:
        return s, b, None
    text = b["result"]["content"][0]["text"]
    return s, b, json.loads(text)


def check(what, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + what + ("" if ok else f": {detail}"))
    if not ok:
        fails.append(what)


def stub(path):
    """The stub edge's own controls, on its own `wrangler dev` (graft-mcp reaches it over `EDGE`)."""
    return http(path, base=f"http://127.0.0.1:{EDGE_PORT}")[1]


def seen():
    return stub("/_stub/seen") or []


def code_mode(on):
    stub(f"/_stub/code_mode?on={1 if on else 0}")


W, R = TOKENS["write"], TOKENS["read"]

# Off.
code_mode(False)
seen()
s, b = rpc("tools/list", {}, W)
check("off: tools/list is 403 code_mode_off", s == 403 and b.get("error") == "code_mode_off", (s, b))
paths = [x["path"] for x in seen()]
check("off: only the policy read reached the edge", paths == ["/api/graftyard/v1/orgs/acme/agents"], paths)

# On (a fresh read: the cached `false` is younger than 60 s, so wait it out).
code_mode(True)
time.sleep(61)
s, b = rpc("tools/list", {}, W)
names = [t["name"] for t in (b or {}).get("result", {}).get("tools", [])] if s == 200 else []
check("on: tools/list lists search and execute", names == ["search", "execute"], (s, b))

s, b, out = tool("search", "return spec.operations.filter(o => o.operationId === 'issues/list-for-repo')"
                 ".map(o => o.method + ' ' + spec.prefix + o.path)", W)
check("search reads the pinned spec", out == ["GET /api/v3/repos/{owner}/{repo}/issues"], (s, b))
s, b, out = tool("search", "try { await fetch('https://example.com/'); return 'reached'; } catch (e) { return 'no network'; }", W)
check("search has no network", out == "no network", (s, b))
seen()

s, b, out = tool("execute", "const r = await codemode.request('GET', '/api/v3/repos/acme/mono/issues');"
                 " return { status: r.status, body: r.body[0].body, keys: Object.keys(codemode),"
                 " env: typeof env, token: JSON.stringify(r).includes('ghu_') }", W)
check("execute reads an issue as the trust view shows it",
      out == {"status": 200, "body": "Fix the build.", "keys": [], "env": "undefined", "token": False}, (s, b, out))
calls = [x for x in seen() if x["path"].startswith("/api/v3/")]
check("execute's request carried the scoped upstream under the trust view",
      [(c["path"], c["authorization"], c["accept"]) for c in calls]
      == [("/api/v3/repos/acme/mono/issues", f"Bearer {UPSTREAM}", "application/vnd.graftyard.agent+json")], calls)

s, b, out = tool("execute", "try { await fetch('https://example.com/'); return 'reached'; } catch (e) { return 'no network'; }", W)
check("execute has no network but codemode", out == "no network", (s, b))

s, b, out = tool("execute", "return await codemode.request('PUT', '/api/v3/repos/acme/mono/pulls/2/merge', {})", W)
check("a Write grant's merge is refused by the deny-list",
      (out or {}).get("status") == 403 and out["body"].get("refused_by") == "graft-mcp deny-list", (s, b, out))
s, b, out = tool("execute", "return await codemode.request('POST', '/api/graphql', {query: '{viewer{login}}'})", W)
check("GraphQL is refused", (out or {}).get("status") == 403, (s, b, out))
s, b, out = tool("execute", "return await codemode.request('POST', '/api/v3/repos/acme/mono/issues', {title: 'x'})", R)
check("a Read grant's write is refused", (out or {}).get("status") == 403, (s, b, out))
api = [x["path"] for x in seen() if not x["path"].startswith("/api/graftyard/v1/orgs/")]
check("refused requests made no edge call", api == [], api)

s, b = http("/_codemode/request", {"method": "GET", "path": "/api/v3/repos/acme/mono/issues"},
            {"content-type": "application/json"})
check("/_codemode/request from outside is 404", s == 404, (s, b))

# Off again: refused once the cached `true` lapses.
code_mode(False)
time.sleep(61)
s, b = rpc("tools/call", {"name": "execute", "arguments": {"code": "return 1"}}, W)
check("off again: refused within 61 s", s == 403 and (b or {}).get("error") == "code_mode_off", (s, b))

print(f"{len(fails)} failed" if fails else "all passed")
sys.exit(1 if fails else 0)
