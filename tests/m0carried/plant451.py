#!/usr/bin/env python3
"""F239 (`decisions/DECISIONS.md`, "`restore-rerun`"): a `restore apply` rerun posts only the chains its last report,
under the same signed manifest, does not show at their index, then opens only the chains it does not show opened;
`--all` posts every chain (`cli/src/restore.rs`, `apply` and `earlier`).
Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant451.py          # every mutant
    python3 tests/m0carried/plant451.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

C = 'cli/src/restore.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'a_rerun_posts_only_the_chains_not_at_their_index']
MUTANTS = [
    ("a rerun posts every chain again", C,
     '                            if done.contains(c) {', '                            if done.contains(c) && all {', T),
    ("a report under another manifest counts", C,
     '        Some(Value::Object(m)) if m.get("manifest") == Some(&json!(signed)) => m,',
     '        Some(Value::Object(m)) => m,', T),
    ("a chain at its index counts as opened", C,
     '        if a["status"] == json!(200) && a["answer"]["opened"] == json!(true) {',
     '        if a["status"] == json!(200) {', T),
    ("--all reads the last report anyway", C,
     '    let before = if all { serde_json::Map::new() } else { earlier(out, &signed) };',
     '    let before = earlier(out, &signed);', T),
]

if __name__ == '__main__':
    run(MUTANTS)
