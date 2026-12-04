#!/usr/bin/env python3
"""F276's trigger (`crates/api/src/hosted.rs`, `each_named`; `tests/m7/results/m7-wp4-bf62.md`, "F276's trigger"): the
accounts a tier names come from pages of `NAMING_PAGE` rows, never one read of a whole naming table. The mutants: a
whole-table read again (the scan that ran a ~422 MB member past 128 MB of Wasm memory), a page boundary that counts
its first row twice, and a read that stops after the first page. Each is caught by
`named_accounts_page_through_a_table_larger_than_a_page`. Run from the repository root:

    python3 tests/m0carried/plant435.py          # every mutant
    python3 tests/m0carried/plant435.py 1        # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

H = 'crates/api/src/hosted.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'narrow', 'named_accounts_page_through']
MUTANTS = [
    ("one read of the whole table", H,
     '        let page = r.scan(table, &from, NAMING_PAGE);\n',
     '        let page = r.prefix(table, &[]);\n', T),
    ("each page counts the row the page before ended on", H,
     '            if last.as_ref() == Some(&k) {\n', '            if false && last.as_ref() == Some(&k) {\n', T),
    ("the read stops after the first page", H,
     '            (Some(k), true) => from = k.clone(),\n', '            (Some(_), true) => return,\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
