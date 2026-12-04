#!/usr/bin/env python3
"""`restore-manifest` (`decisions/DECISIONS.md`): a restored chain's voters store rows only under the customer's signed
manifest (`crates/release/src/restore.rs`) for this install and the restore genesis's cutoff, and only the manifest's
count of rows ending in the row it names (`workers/site/src/lifeboat.rs`, `restore_rows`); `restore apply` refuses a
chain it cannot restore whole (`cli/src/restore.rs`, `manifest`).
Run from the repository root:

    python3 tests/m0carried/plant390.py          # every mutant
    python3 tests/m0carried/plant390.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

L = 'workers/site/src/lifeboat.rs'
M = 'crates/release/src/restore.rs'
C = 'cli/src/restore.rs'
TL = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'restore_rows_takes_only']
TM = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'a_manifest_verifies_only']
TC = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'the_manifest_names_each']
MUTANTS = [
    ("a manifest for another install or cutoff is taken", L,
     'if m.install != anchor.install || m.cutoff != cutoff {', 'if m.install != anchor.install && m.cutoff != cutoff {',
     TL),
    ("rows short of or past the manifest's index are taken", L,
     '    let end = req.from + rows.len() as u64 - 1;', '    let end = index.0;', TL),
    ("a last row other than the manifest's is taken", L,
     '    if m.page_end(req.chain, graftyard_types::Index(end)) != Some(sum) {',
     '    if m.page_end(req.chain, graftyard_types::Index(end)).is_none() {', TL),
    ("a manifest with trailing bytes verifies", M,
     '        if !r.0.is_empty() {\n            return Err("trailing bytes".into());', '        if false {\n            return Err("trailing bytes".into());',
     TM),
    ("a chain that starts from a snapshot is signed for", C,
     '        if cp.first != Index(1) {', '        if cp.first == Index(0) {', TC),
]

if __name__ == '__main__':
    run(MUTANTS)
