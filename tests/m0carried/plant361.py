#!/usr/bin/env python3
"""M7-WP12's object GC, its fold half and plan (`crates/git/src/gc.rs`; `decisions/DECISIONS.md`, "`object-gc`"):
`ref_log` records only after `Start` and only real moves, prunes by replacement time, a `Collect` is refused after a
ref moved or with a cruft generation consumed without expiring, cruft is kept 14 days and GC's first 35, the plan runs
daily and never expires on a fork network, and a blob goes only unreferenced for the window. Plants one mutant at a
time, runs `crates/git/tests/gc.rs`, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant361.py          # every mutant
    python3 tests/m0carried/plant361.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

G = 'crates/git/src/gc.rs'
T = 'crates/git/src/tiers.rs'
TEST = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'gc']
MUTANTS = [
    ("ref_log records before Start", G,
     '    if start(w).is_none() {\n        return;\n    }\n    let index = entry_index(w);',
     '    let index = entry_index(w);', TEST),
    ("a write that leaves the ref unchanged counts as a move", T,
     '    if old != new {\n        crate::gc::log_move', '    {\n        crate::gc::log_move', TEST),
    ("ref_log prunes a value one ms early", G,
     '            if *t as u64 > cutoff || at.0 < REF_LOG_KEEP_MS {',
     '            if *t as u64 >= cutoff || at.0 < REF_LOG_KEEP_MS {', TEST),
    ("a run that read before a ref moved is accepted", G,
     '    if c.moves != moves(core) {', '    if c.moves > moves(core) {', TEST),
    ("a cruft generation may be consumed without expiring", G,
     '        if consumed != c.expire.contains(i) {', '        if !consumed && c.expire.contains(i) {', TEST),
    ("cruft expires before fourteen days", G,
     '        if at.0 < row.at.0.saturating_add(CRUFT_KEEP_MS) {',
     '        if at.0 < row.at.0.saturating_add(CRUFT_KEEP_MS / 2) {', TEST),
    ("cruft expires inside GC's first window", G,
     '        if at.0 < s.at.0.saturating_add(REF_LOG_KEEP_MS) {', '        if false {', TEST),
    ("the plan runs more than once a day", G,
     '    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(GC_EVERY_MS)) {',
     '    if last(core).is_some_and(|(_, _, at)| now.0 < at.0) {', TEST),
    ("a fork network expires cruft", G,
     '    let may_expire = expiry && members == 1 &&', '    let may_expire = expiry &&', TEST),
    ("a blob named again is deleted", G,
     '    !referenced && now.0 >=', '    now.0 >=', TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
