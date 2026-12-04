#!/usr/bin/env python3
"""F276's abort handler on the site script (`crates/lookup/src/abort.rs`, installed at each entry and in each Durable
Object's constructor; `decisions/DECISIONS.md`, "`abort-at-entry`"). The mutant: `Member` never installs it, so a
member isolate whose first entry after a reset is a `Member` keeps worker 0.8.7's `schedule_reinit`. Caught by
`tests/f276bed/ab.sh` on a bed whose site is built with the mutant (`tests/f276bed/run.sh`, about 10 minutes a
mutant, then `INJECT=getTime bash tests/f276bed/ab.sh`): a trap or "previous WASM instance" after the throw. Run from
the repository root with a bed up (`B` its directory):

    B=<bed dir> python3 tests/m0carried/plant431.py
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

M = 'workers/site/src/member.rs'
# CAUGHT when the trial after the throw shows a trap or a stale call; one 30 s trial can miss (8 of 8 trials showed
# one on worker's glue, each in a different form), so a MISSED is rerun before it is believed.
BED = ['bash', '-c', 'cd workers/site && worker-build --release --out-dir "$B/site" --features test-faults >/dev/null 2>&1'
       ' && INJECT=getTime bash ../../tests/f276bed/ab.sh "$B" "$B/site" "$B/dev.log" 30 | tail -1'
       ' | grep -q "out of bounds 0, unreachable 0, previous instance 0"']
MUTANTS = [
    ("a Member never installs the handler: its isolate keeps worker's schedule_reinit", M,
     '    fn new(state: State, env: Env) -> Self {\n        graftyard_lookup::abort::install();\n        let sql',
     '    fn new(state: State, env: Env) -> Self {\n        let sql', BED),
]

if __name__ == '__main__':
    run(MUTANTS)
