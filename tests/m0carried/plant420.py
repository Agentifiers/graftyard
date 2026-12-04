#!/usr/bin/env python3
"""F215's second fix, `join-after` (`workers/site/src/member.rs`: `Routes::join`, `measured_rows`, `place_inner`;
`decisions/DECISIONS.md`, "`join-after`"). The mutants: a bootstrap join that answers first and then never measures, a
near check that takes a home's empty rows as measured, and a member that measures before answering whatever the
join asked. Each is caught by `tests/joinbed/run.sh`'s create step, which builds the site (about 10 minutes a
mutant). `graftyard_lookup::create` sending `background` is not planted: no bed without an edge reaches it, and
`tests/invitebed`'s signup holds no time bound. Run from the repository root, with no build beside it:

    python3 tests/m0carried/plant420.py          # every mutant
    python3 tests/m0carried/plant420.py 1        # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

M = 'workers/site/src/member.rs'
BED = ['bash', 'tests/joinbed/run.sh']
MUTANTS = [
    ("a bootstrap join answers first and never measures its peers", M,
     '                        if let Err(e) = me.measure_peers(&peers, now).await {\n',
     '                        if let Err(e) = Ok::<(), String>(()) {\n', BED),
    ("the near check takes a home with no rows as measured, so a new group is checked over nothing", M,
     '            if !peers || !rows.is_empty() {\n', '            if true {\n', BED),
    ("a bootstrap join measures before it answers, so create waits on the farthest peer's pings again", M,
     '            let after = body["background"].as_bool() == Some(true);\n', '            let after = false;\n', BED),
]

if __name__ == '__main__':
    run(MUTANTS)
