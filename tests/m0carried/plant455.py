#!/usr/bin/env python3
"""M7-WP3, the front's content count (`crates/wire/src/rate.rs`, `content_rest` and `content_graphql`;
`decisions/DECISIONS.md`, "`front-content`"): a page by repository id not counted, a label read counted, a merge
counted, an approval counted, and a `createRepository` not counted. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant455.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RATE = 'crates/wire/src/rate.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-wire', '--lib', 'the_front_counts_the_edges_content_writes']
MUTANTS = [
    ("a write by repository id is not counted", RATE,
     '        ["repos", _, _, tail @ ..] | ["repositories", _, tail @ ..] => repo_content(method, tail),\n',
     '        ["repos", _, _, tail @ ..] => repo_content(method, tail),\n', T),
    ("a label read counts as a write", RATE,
     '                    "POST",\n                    ["issues"]\n',
     '                    "POST" | "GET",\n                    ["issues"]\n', T),
    ("a merge counts", RATE,
     '                        | ["collaborators", _]\n',
     '                        | ["collaborators", _]\n                        | ["pulls", _, "merge"]\n', T),
    ("an approval counts", RATE,
     '!= Some("APPROVE")\n', '!= Some("NONE")\n', T),
    ("createRepository is not counted", RATE,
     '        | "createRepository"\n', '', T),
]

if __name__ == '__main__':
    run(MUTANTS)
