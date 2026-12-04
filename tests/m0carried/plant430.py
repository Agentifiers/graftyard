#!/usr/bin/env python3
"""F276's abort handler (`crates/lookup/src/abort.rs`; `decisions/DECISIONS.md`, "`abort-at-entry`"). The mutants: a
handler that is never installed, so worker 0.8.7's `schedule_reinit` reinitializes inside the next call of any kind
(graft-m7w4's loop), and a handler that logs but does not mark `criticalError`, so the instance stays terminated and
every call answers "Module terminated". Each is caught by `tests/edgeboot/run.sh`'s terminate check, which builds the
edge (about 4 minutes a mutant). Run from the repository root:

    python3 tests/m0carried/plant430.py          # every mutant
    python3 tests/m0carried/plant430.py 1        # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

A = 'crates/lookup/src/abort.rs'
BED = ['bash', 'tests/edgeboot/run.sh']
MUTANTS = [
    ("worker's own handler stays: the next call of any kind makes the new instance and runs on into it", A,
     '    wasm_bindgen::handler::set_on_abort(on_abort);\n', '    let _ = on_abort;\n', BED),
    ("the handler logs but leaves criticalError unset: the instance stays terminated", A,
     '  globalThis.__worker_init_state.criticalError = true;\n', '', BED),
]

if __name__ == '__main__':
    run(MUTANTS)
