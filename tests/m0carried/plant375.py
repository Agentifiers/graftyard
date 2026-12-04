#!/usr/bin/env python3
"""M7-WP3, managed cells (`crates/wire/src/cell.rs`, `crates/release/src/ring.rs`; `decisions/DECISIONS.md`,
"`front-cells`"): an id's routing by the front's bits, a `/repositories/{id}` page or a caller's `/user/repos` served
by the front, an install path read as an owner's, a record routed by no site's account, and a cell call that leaves
the client's address or the route out of its signature or verifies as a ring call. Uses plant121's `run`. Run from the
repository root:

    python3 tests/m0carried/plant375.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

CELL = 'crates/wire/src/cell.rs'
RING = 'crates/release/src/ring.rs'
WIRE = ['cargo', 'test', '-q', '-p', 'graftyard-wire', '--lib', 'cell::']
REL = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'ring::']
MUTANTS = [
    ("an id with the front's own bits is not the front's", CELL,
     '        DbId(id).cell() == self.own\n', '        DbId(id).cell() == self.own && false\n', WIRE),
    ("an owner's record routes to the first cell, whatever its sites", CELL,
     '        self.cells.iter().find(|c| c.account == home.account)\n', '        let _ = home;\n        self.cells.first()\n',
     WIRE),
    ("a /repositories/{id} page is the front's own", CELL,
     '        ["repositories", id, ..] => id.parse().ok().map(CellKey::Repo),\n', '', WIRE),
    ("/user/repos is read as an account id", CELL,
     '        ["user", id] if id.bytes().all(|b| b.is_ascii_digit()) => id.parse().ok().map(CellKey::Account),\n',
     '        ["user", id] => id.parse().ok().map(CellKey::Account),\n', WIRE),
    ("an install path whose first segment starts with _ is an owner's", CELL,
     "    (!owner.is_empty() && !owner.starts_with('_')).then_some(CellKey::Login(owner))\n",
     "    (!owner.is_empty()).then_some(CellKey::Login(owner))\n", WIRE),
    ("the client's address is not signed", RING,
     '        call.client.as_bytes(),\n', '', REL),
    ("the route is not signed", RING,
     '        call.path_and_query.as_bytes(),\n', '', REL),
    ("a cell call is checked as a ring call's message", RING,
     '    checked(key, at, sig, now, listed, |key, at| cell_message(key, host, at, call))\n',
     '    checked(key, at, sig, now, listed, |key, at| message(key, host, at, call.method, call.path_and_query, b""))\n',
     REL),
]

if __name__ == '__main__':
    run(MUTANTS)
