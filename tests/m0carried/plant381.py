#!/usr/bin/env python3
"""F251, a `LeaveEvaluation` that ends with an owner still `Solo` (`workers/workflows/move.mjs`, `leave`;
`workers/site/src/family.rs`, `solo_owners`): owners read from the `authz:` rows only, no check before the step ends,
and a `Names` shard that reports an owner `Solo` on another site, or a `Tri` one, as `Solo` on this one. Uses
plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant421.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

MOVE = 'workers/workflows/move.mjs'
FAMILY = 'workers/site/src/family.rs'
WF = ['node', '--test', 'workers/workflows/tests/move.test.mjs']
SITE = ['bash', '-c', 'cd workers/site && cargo test -q --lib a_names_shard_reads_its_solo_owners_on_a_site']
MUTANTS = [
    ("owners come from the authz: rows only", MOVE,
     '  const owners = [...new Set([...authzOwners, ...(await soloOn("solo owners"))])]',
     '  const owners = [...new Set([...authzOwners])]', WF),
    ("the owners' step ends with an owner still Solo", MOVE,
     '  if (left.length > 0) throw new Error(', '  if (left.length < 0) throw new Error(', WF),
    ("a Names shard reports any Solo record, on any site", FAMILY,
     '            r.name == graftyard_types::PlacementName::Solo && r.sites.iter().map(|s| u64::from(s.0)).eq([site])\n',
     '            r.name == graftyard_types::PlacementName::Solo && site < 256\n', SITE),
    ("a Names shard reports every record on the site, Tri included", FAMILY,
     '            r.name == graftyard_types::PlacementName::Solo && r.sites.iter().map(|s| u64::from(s.0)).eq([site])\n',
     '            r.sites.iter().any(|s| u64::from(s.0) == site)\n', SITE),
]

if __name__ == '__main__':
    run(MUTANTS)
