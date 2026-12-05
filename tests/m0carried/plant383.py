#!/usr/bin/env python3
"""M7-WP6 (`crates/git/src/import.rs`, `crates/git/src/tiers.rs`, `cli/src/import.rs`; BF-65): the import keeps
issue numbers and moves the counter past the largest, records a merged pull request with no `Merged` event, fills
`legacy_id`, refuses events outside the import set, and the plan preflight refuses a pack over the plan's limit. Plants
383 to 387, and two more for a missing attachment file (skipped, or refused under `--strict`), one mutant at a time; runs the tests that should catch each and restores the file byte for byte. Run from
the repository root:

    python3 tests/m0carried/plant383.py          # every mutant
    python3 tests/m0carried/plant383.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

I = 'crates/git/src/import.rs'
T = 'crates/git/src/tiers.rs'
C = 'cli/src/import.rs'
IMPORT = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'import']
CLI = ['cargo', 'test', '-q', '-p', 'graftyard', 'import::']
MUTANTS = [
    # 383
    ("the import set takes any event, so a Merged event (and its hooks and runs) slips in", I,
     '        _ => false,\n    }\n}\n\n/// The blob an item\'s event names',
     '        _ => true,\n    }\n}\n\n/// The blob an item\'s event names', IMPORT),
    # 384
    ("the counter stays at the last item's number, not the largest", T,
     '                        top = Some(top.unwrap_or_else(|| get_rec(w, "counter", &[]).unwrap_or(0)).max(n.0));',
     '                        top = Some(n.0);', IMPORT),
    # 385
    ("no legacy_id row is written", T,
     '                        put_rec(w, "legacy_id", vec![int(kind as i64), int(it.legacy)], &id);',
     '                        let _ = (kind, id);', IMPORT),
    # 386
    ("a merged pull request imports as closed, not merged", T,
     '                        close_core(w, *n, state);\n                    }\n                }\n                if let Some(top) = top {',
     '                        let _ = state;\n                        close_core(w, *n, PrState::Closed { at: m.at, final_head: capture.head_sha });\n'
     '                    }\n                }\n                if let Some(top) = top {', IMPORT),
    # 387
    ("the preflight lets a pack one byte over the plan's limit through", C,
     '    if pack_bytes > limit {',
     '    if pack_bytes > limit + 1 {', CLI),
    # Added with the lead's ruling on missing attachment files (2026-12-05, branch `m7-import-skip`).
    ("a missing attachment file fails the import again instead of being skipped", 'crates/git/src/migration.rs',
     '            Some(path) if !git.files.contains_key(path) => {',
     '            Some(path) if !git.files.contains_key(path) && false => {', CLI),
    ("--strict imports past a missing attachment file", C,
     '    if o.strict && !skipped.is_empty() {',
     '    if o.strict && skipped.is_empty() {', CLI),
]

if __name__ == '__main__':
    run(MUTANTS)
