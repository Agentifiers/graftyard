#!/usr/bin/env python3
"""`restore-new-install` (`decisions/DECISIONS.md`): a restore genesis names its source and a cutoff
(`crates/release/src/lib.rs`, `check_body`), and the restore planner (`workers/vault/src/restore.rs`, `plan`) takes each
chain but `Release` to its last row at or before the cutoff.
Run from the repository root:

    python3 tests/m0carried/plant388.py          # every mutant
    python3 tests/m0carried/plant388.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

L = 'crates/release/src/lib.rs'
R = 'workers/vault/src/restore.rs'
TL = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'genesis_body_rules']
TV = ['cargo', 'test', '-q', '-p', 'graftyard-vault', '--test', 'vault', 'a_restore_takes_each_chain_to_the_cutoff']
MUTANTS = [
    ("a restore genesis with an empty source passes", L,
     'if named.is_empty() || r.cutoff.0 == 0 {', 'if r.cutoff.0 == 0 {', TL),
    ("a restore genesis with no cutoff passes", L,
     'if named.is_empty() || r.cutoff.0 == 0 {', 'if named.is_empty() {', TL),
    ("a row stamped exactly at the cutoff is dropped", R,
     '                    if at <= cutoff {', '                    if at < cutoff {', TV),
    ("the source's Release chain is restored too", R,
     '.filter(|(c, _)| *c != ChainId::Release)', '.filter(|_| true)', TV),
]

if __name__ == '__main__':
    run(MUTANTS)
