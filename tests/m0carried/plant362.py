#!/usr/bin/env python3
"""M7-WP12's object GC, step 2 (`crates/git/src/gc.rs`, `crates/git/src/log_archive.rs`; `decisions/DECISIONS.md`,
"`object-gc`"): the window hook is refused below its format and for a window over its constant, every rule reads the
shorter windows, a quiet chain is not repacked, a GC run promotes the tail before it collects, and a leader answers a
recorded entry its fold refuses rather than append it for its followers to refuse. Plants one mutant at a time, runs
the GC and archive tests, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant362.py          # every mutant
    python3 tests/m0carried/plant362.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

G = 'crates/git/src/gc.rs'
L = 'crates/git/src/log_archive.rs'
R = 'crates/raft/src/member/leader.rs'
GC = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'gc']
ARCHIVE = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'log_archive', 'the_leader_promotes']
MUTANTS = [
    ("a window hook commits in an entry below its format", G,
     '            if format.is_none_or(|f| f < REPO_FORMAT_GC_GUARD) {', '            if format.is_none() {', GC),
    ("a window may be longer than its constant", G,
     '.find(|(_, v, max)| *v == 0 || v > max)', '.find(|(_, v, _)| *v == 0)', GC),
    ("ref_log prunes by the constant, not the chain's window", G,
     '    let keep = windows(w).ref_log_keep_ms;', '    let keep = REF_LOG_KEEP_MS;', GC),
    ("verify judges cruft age by the constant", G,
     '        if at.0 < row.at.0.saturating_add(win.cruft_keep_ms) {',
     '        if at.0 < row.at.0.saturating_add(CRUFT_KEEP_MS) {', GC),
    ("the plan runs on a chain's every_ms only once a day", G,
     '    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(win.every_ms)) {',
     '    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(GC_EVERY_MS)) {', GC),
    ("a quiet chain is repacked every run", G,
     '    if same && expire.is_empty() {', '    if false && same && expire.is_empty() {', ARCHIVE),
    ("a run collects before promoting the tail", L,
     '    if run.gc_chased != Some(done) && names_a_pack(h, done, v.commit)? {',
     '    if false && run.gc_chased != Some(done) && names_a_pack(h, done, v.commit)? {', ARCHIVE),
    ("a leader appends a recorded entry its fold refuses", R,
     '                if let Err(why) = self.check_record(format, &events) {',
     '                if let Err(why) = Ok::<(), Box<str>>(()) {',
     ARCHIVE),
]

if __name__ == '__main__':
    run(MUTANTS)
