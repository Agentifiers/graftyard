#!/usr/bin/env python3
"""M7-WP3, a cell's pointers (`decisions/DECISIONS.md`, "`cell-pointers`"): a managed cell's install, whose table lists
the front's sites beside its own three, read as account-separated, so its system chains could not go on its own
sites. The front's read of a cell's view and its pin on the forwarded call have no native test: their regression is
`tests/cellbed/run.sh`. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant376.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

CONFIG = 'cli/src/config.rs'
CLI = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'config::']
MUTANTS = [
    ("any site outside the install's account separates it, the front's sites on a cell's table included", CONFIG,
     '        own <= 1 && self.sites.iter().any(|s| s.account != self.account)\n',
     '        let _ = own;\n        self.sites.iter().any(|s| s.account != self.account)\n', CLI),
    ("only a table with no site in the install's account is separated", CONFIG,
     '        own <= 1 && self.sites.iter().any(|s| s.account != self.account)\n',
     '        own == 0 && self.sites.iter().any(|s| s.account != self.account)\n', CLI),
]

if __name__ == '__main__':
    run(MUTANTS)
