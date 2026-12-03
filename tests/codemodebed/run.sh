#!/usr/bin/env bash
# Code Mode in graft-mcp's own build (`workers/mcp`, `entry.mjs`, `src/codemode.rs`) in local workerd: a real Dynamic
# Worker per call, the Worker Loader binding, `ctx.exports.CodeModeCap`, and a stub edge over the `EDGE` service binding
# that answers the org's `code_mode` (switchable through `/_stub/code_mode`), one issue with hidden text, and records
# every request. Checks, each against what reached the stub edge:
#   - with `code_mode` off, `/codemode` answers 403 and no edge request but the policy read is made;
#   - on, `tools/list` lists `search` and `execute` on the 2026-07-28 lane; `search` reads the pinned GHES 3.22 spec
#     with no network (its `fetch()` throws); `execute` reads an issue through `codemode.request()`, which carries the
#     scoped upstream token to the edge and returns the trust view, while the model code cannot read the token or
#     reach the Internet;
#   - a merge with a Write grant is refused by the deny-list with no edge call;
#   - `POST /_codemode/request` from outside answers 404;
#   - turned off, calls are refused 61 s later, past `POLICY_TTL_MS`, with no new Dynamic Worker run.
# Exits 1 on any failed check. Run from the repository root; it builds graft-mcp (about 2 minutes) and waits 61 s.
set -uo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd); P=${P:-8796}; W=$root/tests/m0/node_modules/.bin/wrangler
B=$(mktemp -d)
cd "$root/workers/mcp" && worker-build --release --out-dir "$B/build" >"$B/build.log" 2>&1 \
  || { tail -20 "$B/build.log"; exit 1; }
cp "$root/workers/mcp/entry.mjs" "$B/"
cp "$root/tests/codemodebed/edge.js" "$B/"
python3 - "$B" <<'PY'
import json, sys
b = sys.argv[1]
json.dump({"name": "codemodebed-edge", "main": "edge.js", "compatibility_date": "2026-10-01"},
          open(f"{b}/edge.json", "w"))
json.dump({"name": "codemodebed", "main": "entry.mjs", "compatibility_date": "2026-10-01",
           "compatibility_flags": ["enable_ctx_exports"],
           "worker_loaders": [{"binding": "LOADER"}],
           "services": [{"binding": "EDGE", "service": "codemodebed-edge"}],
           "secrets_store_secrets": [
               {"binding": "MCP_CLIENT_SECRET_0", "store_id": "codemodebed", "secret_name": "client"},
               {"binding": "MCP_SEAL_KEY", "store_id": "codemodebed", "secret_name": "seal"}],
           "vars": {"MCP_CLIENT_ID": "Iv1.0000000000000007", "MCP_ORIGIN": "https://mcp.bed.example",
                    "HOST_ORIGIN": "https://bed.example", "DENY_ZONES": "bed.example"}},
          open(f"{b}/wrangler.json", "w"))
PY
cd "$B"
SEAL=5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a
for s in "client:bed-client-secret" "seal:$SEAL"; do
  echo -n "${s#*:}" | "$W" secrets-store secret create codemodebed --name "${s%%:*}" --scopes workers \
    --persist-to "$B/state" -c wrangler.json >"$B/secret.log" 2>&1 || { cat "$B/secret.log"; exit 1; }
done
# The stub edge runs in its own `wrangler dev`, so the driver can reach its controls; graft-mcp's `EDGE` binding finds
# it through wrangler's local dev registry.
E=$((P + 1))
"$W" dev --port $E -c edge.json --inspector-port $((P + 101)) >"$B/edge.log" 2>&1 & EDGE=$!
"$W" dev --port $P -c wrangler.json --persist-to "$B/state" >"$B/dev.log" 2>&1 & DEV=$!
trap 'kill $DEV $EDGE 2>/dev/null; wait $DEV $EDGE 2>/dev/null; rm -rf "$B"' EXIT
for _ in $(seq 90); do grep -q "Ready on" "$B/dev.log" && grep -q "Ready on" "$B/edge.log" && break; sleep 1; done
grep -q "Ready on" "$B/dev.log" || { tail -30 "$B/dev.log"; exit 1; }
# Access tokens sealed as graft-mcp seals them (`Sealer::seal`, kind `gymcp_`), by the crate's own code.
cd "$root" && cargo run -q -p graftyard-mcp --example seal -- "$SEAL" >"$B/tokens.json" 2>"$B/seal.log" \
  || { cat "$B/seal.log"; exit 1; }
python3 "$root/tests/codemodebed/drive.py" "$P" "$E" "$B/tokens.json" || { tail -40 "$B/dev.log"; exit 1; }
