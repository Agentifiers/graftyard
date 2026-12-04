#!/usr/bin/env python3
"""`restore-open` (`decisions/DECISIONS.md`): a restored voter's write gate opens only under the customer's open
statement over the manifest it took its rows under, once it holds the manifest's index, and never for a chain the
manifest holds for a missing pack (`workers/site/src/lifeboat.rs`, `opens`); while closed it takes only the re-apply
commands that manifest signed for its chain (`reapply_cmd`); the statement binds the manifest's bytes
(`crates/release/src/restore.rs`, `open_bytes`).
Run from the repository root:

    python3 tests/m0carried/plant425.py          # every mutant
    python3 tests/m0carried/plant425.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

L = 'workers/site/src/lifeboat.rs'
M = 'crates/release/src/restore.rs'
TL = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'the_gate_opens_only']
TM = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'a_manifest_verifies_only']
MUTANTS = [
    ("a voter short of the manifest's index opens", L,
     '    if held < index.0 {', '    if held < index.0 && false {', TL),
    ("a chain held for a missing pack opens", L,
     '    if m.held(chain) {', '    if m.held(chain) && false {', TL),
    ("a gated voter takes a command list the manifest did not sign", L,
     '    if texts.is_empty() || !m.reapplies(chain, &texts) {', '    if texts.is_empty() {', TL),
    ("the open statement does not bind the manifest", M,
     '    out.extend_from_slice(&sha2::Sha256::digest(manifest));\n', '', TM),
]

if __name__ == '__main__':
    run(MUTANTS)
