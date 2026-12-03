#!/usr/bin/env python3
"""F203 (`decisions/OPEN-QUESTIONS.md`): a base's `dep` read for its workspace fork (`graftyard_git::repo::base_rows`)
reads `BASE_TABLES` from the core tier, so a metadata table there panics the base's leader on a site member and every
fork-mode push is refused `NotRead`. Native tests now see it: a fold's `MemStore` tiers are built with `MemStore::of`
and refuse a table outside their schema, as the site's `TierSql` does. Plants one mutant at a time, runs the tests
that cover it, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant330.py          # every mutant
    python3 tests/m0carried/plant330.py 0 1      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

R = 'crates/git/src/repo.rs'
S = 'crates/fold/src/store.rs'
FORK = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'fork_mode']
MUTANTS = [
    ("the base's rows name agent_task_meta again, as before the fix", R,
     'pub const BASE_TABLES: [&str; 12] = [\n    "settings",\n    "agent_policy",\n    "agent_task",\n',
     'pub const BASE_TABLES: [&str; 13] = [\n    "settings",\n    "agent_policy",\n    "agent_task",\n'
     '    "agent_task_meta",\n', FORK),
    ("the base's rows name another metadata table (issue) in place of settings", R,
     'pub const BASE_TABLES: [&str; 12] = [\n    "settings",\n',
     'pub const BASE_TABLES: [&str; 12] = [\n    "issue",\n', FORK),
    ("a fold's test tiers accept any table", S,
     '        let Some(s) = &self.1 else { return };\n', '        let Some(s) = None::<&Schema> else { return };\n',
     ['cargo', 'test', '-q', '-p', 'graftyard-fold', '--lib', 'a_schema_store']),
]

if __name__ == '__main__':
    run(MUTANTS)
