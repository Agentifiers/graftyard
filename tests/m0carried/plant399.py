#!/usr/bin/env python3
"""M7-WP4 (`crates/git/src/split.rs`, `workers/site/src/hookseq.rs`; `decisions/OPEN-QUESTIONS.md`, F268): a
`REPO_FORMAT_SPLIT_KEEP` slim keeps the parent's `provenance` and `path_set` rows while a 32.20 slim still deletes
them, and a webhook payload over a split parent fills its slimmed text from the child. Plants one mutant at a time,
runs the tests that should catch it, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant399.py          # every mutant
    python3 tests/m0carried/plant399.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

S = 'crates/git/src/split.rs'
H = 'workers/site/src/hookseq.rs'
INSIGHTS = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'insights']
SITE = ['cargo', 'test', '-q', '--manifest-path', 'workers/site/Cargo.toml', '--lib', 'split_tests']
MUTANTS = [
    ("a 32.54 slim still deletes provenance and path_set", S,
     '        SplitEntry::MetaSlim if format >= REPO_FORMAT_SPLIT_KEEP => slim(w, SLIM_KEEP),',
     '        SplitEntry::MetaSlim if format >= REPO_FORMAT_SPLIT_KEEP => slim(w, SLIM_TABLES.len()),', INSIGHTS),
    ("a 32.20 slim keeps provenance and path_set, so graft-m1's committed slims refold to new digests", S,
     '        SplitEntry::MetaSlim => slim(w, SLIM_TABLES.len()),',
     '        SplitEntry::MetaSlim => slim(w, SLIM_KEEP),', INSIGHTS),
    ("the keep slim's pass runs on through the tables it keeps", S,
     '            cur.done = cur.table as usize >= tables;',
     '            cur.done = cur.table as usize == SLIM_TABLES.len();', INSIGHTS),
    ("a webhook payload renders the parent's slimmed rows", H,
     '        render_over(&host, fold, meta, entry, (repo, dir, generation), from, through, apps)',
     '        render_over(&host, fold, &fold.meta, entry, (repo, dir, generation), from, through, apps)', SITE),
]

if __name__ == '__main__':
    run(MUTANTS)
