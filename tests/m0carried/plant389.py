#!/usr/bin/env python3
"""`restore-new-install` (`decisions/DECISIONS.md`), restore generation: a restored install's webhook delivery GUIDs
take its restore generation from its genesis (`crates/release/src/types.rs`, `Genesis::restore_generation`), so they
never repeat its source's or another restore's.
Run from the repository root:

    python3 tests/m0carried/plant389.py          # every mutant
    python3 tests/m0carried/plant389.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

G = 'crates/release/src/types.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'hooks_gates', 'a_restored_install_never_reuses']
MUTANTS = [
    ("a restore keeps the source's generation", G,
     '        if self.restore.is_none() {\n            return 1;\n        }',
     '        if self.restore.is_some() || self.restore.is_none() {\n            return 1;\n        }', T),
    ("every restore takes the same next generation", G,
     '        u64::from_be_bytes(d[..8].try_into().expect("8 bytes")).max(2)',
     '        { let _ = d; 2 }', T),
]

if __name__ == '__main__':
    run(MUTANTS)
