#!/usr/bin/env python3
"""F172, the archive alarm's log view (`crates/git/src/log_archive.rs`, `LogTally`): a leader's view summed every
stored row above the last archive and walked every row above the last promotion each minute, so its cost grew with the
stored log. `LogTally` folds in only the committed rows it has not read. The site's `TALLY` map and its row query are
wiring the hosted alarm's CPU per minute shows. Run from the repository root:

    python3 tests/m0carried/plant305.py          # every mutant
    python3 tests/m0carried/plant305.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

L = 'crates/git/src/log_archive.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'log_archive', 'the_archive_view_reads_only']
RESET = '        let key = (term, archived_to, promoted_to, bound);\n'
MUTANTS = [
    ("every view recounts the whole log (F172 as found)", L,
     '        if (self.term, self.archived_to, self.promoted_to, self.bound) != key {\n', '        if true {\n', T),
    ("the cursor never advances", L, '                self.through = i;\n', '', T),
    ("rows above commit are kept", L, '            if i <= commit {\n                self.through = i;',
     '            if true {\n                self.through = i;', T),
    ("a new archive keeps the old tally", L, RESET,
     '        let key = (term, self.archived_to, promoted_to, bound);\n', T),
    ("a new promotion keeps the old tally", L, RESET,
     '        let key = (term, archived_to, self.promoted_to, bound);\n', T),
    ("a new leadership keeps the old tally", L, RESET,
     '        let key = (self.term, archived_to, promoted_to, bound);\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
