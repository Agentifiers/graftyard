#!/usr/bin/env python3
"""F252, a voter's registry row left stale by a move (`crates/identity/src/group_move.rs`, `row_sync`;
`workers/site/src/host.rs`, `sync_row`): a dropped voter's row never deleted, a member a `Joint` keeps only in its
old half writing its row back, and a row that names only the voter's own site, as a `Solo` row did after BF-64's
`LeaveEvaluation`. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant420.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

MOVE = 'crates/identity/src/group_move.rs'
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'group_move']
MUTANTS = [
    ("a voter a config drops keeps its registry row", MOVE,
     '            delete.push((m.site, m.do_name.clone()));\n', '            let _ = m;\n', ID),
    ("a member only in a Joint's old half writes its row", MOVE,
     '        GroupConfig::Joint { new, .. } => new.voters().iter().any(|n| n.do_name == m.do_name),\n',
     '        GroupConfig::Joint { .. } => true,\n', ID),
    ("a row names only its own voter's site", MOVE,
     '        if !sites.contains(&m.site) {\n            sites.push(m.site);\n',
     '        if &*m.do_name == me && !sites.contains(&m.site) {\n            sites.push(m.site);\n', ID),
]

if __name__ == '__main__':
    run(MUTANTS)
