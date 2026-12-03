#!/usr/bin/env python3
"""F237, a deleted user's own reads (`crates/identity/src/edge.rs`, `account_acts` and `account_shown`;
`crates/identity/src/finish.rs`, `put_account`; `workers/edge/src/rcache.rs`, `usable_row`): a suspended account's token
still a caller, a deleted login's profile still shown, the row's suspension never written or never restored, and a
suspended account's token row kept in the read cache. Run from the repository root:

    python3 tests/m0carried/plant364.py          # every mutant
    python3 tests/m0carried/plant364.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

EDGE = 'crates/identity/src/edge.rs'
FINISH = 'crates/identity/src/finish.rs'
RC = 'workers/edge/src/rcache.rs'
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'site_admin']
EDGE_TEST = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--', 'rcache']
MUTANTS = [
    ("a suspended account's token still reads", EDGE,
     '    !row.is_some_and(|r| r.suspended)\n', '    let _ = row;\n    true\n', ID),
    ("a deleted login's profile still shows", EDGE,
     '    authz.tombstone().is_none()\n', '    let _ = authz;\n    true\n', ID),
    ("the row's suspension is never written, so a deleted user's token reads on", FINISH,
     '    if row.as_ref().map_or(!suspended, |r| r.suspended == suspended) {\n        return None;\n    }\n'
     '    let sessions_not_before',
     '    if row.is_some() || !suspended {\n        return None;\n    }\n    let sessions_not_before', ID),
    ("an undelete never restores the row, so the user's token stays dead", FINISH,
     '    if row.as_ref().map_or(!suspended, |r| r.suspended == suspended) {\n',
     '    if !suspended || row.as_ref().map_or(!suspended, |r| r.suspended == suspended) {\n', ID),
    ("a suspended account's token row is kept, so an undelete waits out the cache", RC,
     '    !r.revoked && !r.suspended\n', '    !r.revoked\n', EDGE_TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
