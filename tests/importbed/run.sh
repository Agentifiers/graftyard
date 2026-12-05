#!/usr/bin/env bash
# importbed: BF-65 end to end in local workerd, at $0 (M7-WP6; `tests/m7/results/m7-wp6-bf65.md`). migbed's bed
# (`tests/migbed/run.sh`: three site scripts of the site's own build and one edge, all test-faults, the edge with
# `GRAFTYARD_MIGRATIONS=1`), with the import's formats added to the edge's FORMATS_ENABLED, `GRAFTYARD_ACTIVITY=1` and
# `GRAFTYARD_PUSH_TRIGGER=1` on the sites (`Notify` and `ActionsTrigger`, so the no-notification and no-run checks
# each have a control that fires), a trust anchor on the edge (`GRAFTYARD_INSTALL` and `GRAFTYARD_CUSTOMER_KEY`, from a
# customer seed drawn into <dir>/customer.key once), and `drive.mjs` as its driver: `graftyard import ghes` of
# `archive.py`'s archive, every stage sent with `graftyard import send` through the edge's import route, then BF-65's
# checks and the `rest:migrations` round trip.
#   bash tests/importbed/run.sh              # build site, edge and the CLI, serve, import, check, stop
#   B=<dir> bash tests/importbed/run.sh      # reuse builds in <dir>/{site,edge}; KEEP=1 leaves the bed up
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
(cd "$root" && CARGO_INCREMENTAL=0 cargo build -q -p graftyard) || exit 1
export FORMATS="$(cat "$here/formats.txt")"
export SITE_VARS='{"GRAFTYARD_ACTIVITY": "1", "GRAFTYARD_PUSH_TRIGGER": "1"}'
export RUN_KEY=1
B=${B:-$(mktemp -d)}; export B
export IMPORT_INSTALL=01JM7Y00000000000000001MP0 IMPORT_KEY="$B/customer.key"
[ -s "$IMPORT_KEY" ] || (umask 077; python3 -c 'import os; print(os.urandom(32).hex())' >"$IMPORT_KEY")
pub=$(python3 -c 'import sys
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as K
from cryptography.hazmat.primitives import serialization as s
k = K.from_private_bytes(bytes.fromhex(open(sys.argv[1]).read().strip()))
print(k.public_key().public_bytes(s.Encoding.Raw, s.PublicFormat.Raw).hex())' "$IMPORT_KEY") || exit 1
export IMPORT_PUB=$pub EDGE_VARS="{\"GRAFTYARD_INSTALL\": \"$IMPORT_INSTALL\", \"GRAFTYARD_CUSTOMER_KEY\": \"$pub\"}"
export IMPORT_HOST=mb.example
export DRIVER="d() { node $here/drive.mjs \"\$1\" \"\$2/bed.token\" \"\$2/row\" --mk; }; d"
exec bash "$root/tests/migbed/run.sh"
