#!/usr/bin/env python3
"""R14's import route (`decisions/DECISIONS.md`, "`import-route`"; `workers/edge/src/import.rs`,
`crates/release/src/import.rs`): a file signed by another key or for another install, a request at a position the
file did not sign, the edge taking a file for another install, a request id not drawn from the file, and a step's
file sites taken from the caller. Plant 456, one mutant at a time; runs the tests that should catch each and restores
the file byte for byte. Uses plant121's `run`. Built as plant454 and renumbered at rebase (main's 454 and 455 merged
first). Run from the repository root:

    python3 tests/m0carried/plant456.py          # the native mutants
    BED=1 python3 tests/m0carried/plant456.py    # every mutant, the bed's too (about 20 minutes each)

Mutants 0 to 3 are caught natively. Mutants 4 to 6 are caught only by `tests/importbed/run.sh`: the edge skips the
install check (the file signed for another install commits), draws each request id afresh (the replay commits again
and the import refuses the archive ids it already holds), and stops filling a step's file sites from the buckets (the
step is refused for a blob with no site).

Run on branch `m7-import-route` (2026-12-04): the native mutants caught; the edge skipping the install check caught
by importbed's another-install check (`m7yq` committed), the fresh request id by the accounts stage's second send (7
requests refused as already done), the empty file sites by the step with files refused; 6 of 6. On branch
`m7-import-replay`: mutant 3 (`import send` sending a completed file again past the window) added, caught natively, 4
of 4 native; the bed mutants moved to 4 to 6 unchanged.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

REL = 'crates/release/src/import.rs'
EDGE = 'workers/edge/src/import.rs'
SEND = 'cli/src/import/send.rs'
REL_T = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'import']
CLI_T = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'import::send']
BED = ['bash', 'tests/importbed/run.sh']

MUTANTS = [
    ("the file's signature is checked under no key", REL,
     '        vk.verify_strict(body, &sig).map_err(|_| "the customer key\'s signature does not verify")?;\n',
     '        let _ = (vk, sig);\n', REL_T),
    ("a file signed for another install is taken", REL,
     '        if self.install != install {\n', '        if self.install != install && false {\n', REL_T),
    ("a request is checked against the file's first digest, not its own position's", REL,
     '            if request_digest(t) != self.requests[from + i] {\n',
     '            if request_digest(t) != self.requests[from] {\n', REL_T),
    # Added with the lead's replay condition (2026-12-04): `import send` sends a completed file again past the window.
    ("a completed send goes again past IMPORT_FRESH_MS", SEND,
     '    if now.saturating_sub(done) > IMPORT_FRESH_MS {\n', '    if now.saturating_sub(done) > IMPORT_FRESH_MS * 2 {\n',
     CLI_T),
    # Last three: only the bed catches them.
    ("the edge takes a file signed for another install", EDGE,
     '        f.check(anchor.install, crate::now())?;\n', '        f.check(f.install, crate::now())?;\n', BED),
    ("each request commits under a fresh id, not one drawn from the file", EDGE,
     '        let rid = RequestId(file.rid(k));\n', '        let rid = graftyard_lookup::request_id();\n', BED),
    ("a step's unplaced file keeps no sites", EDGE,
     '        b.sites =\n            held.map_err(', '        let _ =\n            held.map_err(', BED),
]

if __name__ == '__main__':
    if len(sys.argv) == 1 and not os.environ.get('BED'):
        sys.argv += ['0', '1', '2', '3']
    run(MUTANTS)
