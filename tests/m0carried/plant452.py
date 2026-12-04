#!/usr/bin/env python3
"""M7-WP6's gate remainder (`build/BUILD-PLAN.md`, M7-WP6; `tests/m7/results/m7-wp6-bf65.md`, "Gate remainder"):
`rest:migrations`' lists page with the `link` header GHES's description gives them, so `octokit.paginate` reaches every
export, and BF-65's bed reads each `legacy_id` row back and resolves it against the API. Plant 452, one mutant at a
time; runs the tests that should catch each and restores the file byte for byte. Uses plant121's `run`. Run from the
repository root:

    python3 tests/m0carried/plant452.py          # the native mutant
    BED=1 python3 tests/m0carried/plant452.py    # every mutant, the bed's too (about 20 minutes each)

Mutants 1 and 2 are caught only by `tests/importbed/run.sh`: the edge's lists lose the header (Octokit's paginate
over the org's exports, one per page, stops after the first), and the bed's repository read drops the import's
`legacy_id` rows (the check that every archive id resolves).

Run on branch `m7-wp6-gate` (2026-12-04): 0 caught natively; 1 and 2 caught by importbed, 3 of 3.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

WIRE = 'crates/api/src/migrations.rs'
EDGE = 'workers/edge/src/migrations.rs'
SITE = 'workers/site/src/family.rs'
WIRE_T = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', 'migrations_replies']
BED = ['bash', 'tests/importbed/run.sh']

MUTANTS = [
    ("a migrations list writes no link header", WIRE,
     '    match graftyard_wire::link_at(url, &keep, p, items.len() > p.end(), Some(last)) {\n',
     '    match None::<String> {\n', WIRE_T),
    # Last two: only the bed catches them.
    ("the edge pages an owner's exports without the link header", EDGE,
     '                    wire::page(&url, query, &all)\n',
     '                    let _ = &url;\n                    let p = graftyard_wire::Page::parse(query);\n'
     '                    Reply::json(200, Value::Array(all.into_iter().skip(p.skip()).take(p.per_page).collect()))\n',
     BED),
    ("the bed's repository read drops the import's legacy_id rows", SITE,
     '            Value::Array(rows.collect())\n',
     '            Value::Array(rows.take(0).collect())\n', BED),
]

if __name__ == '__main__':
    if len(sys.argv) == 1 and not os.environ.get('BED'):
        sys.argv += ['0']
    run(MUTANTS)
