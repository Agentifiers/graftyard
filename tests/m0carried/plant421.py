#!/usr/bin/env python3
"""M7-WP6 piece 2b (`crates/git/src/migrations.rs`; `decisions/DECISIONS.md`, "`rest-migrations`"): an export that
dies before it finishes reads `failed`, `lock_repositories: true` is the 422 of a feature this install lacks (F283),
and deleting an archive removes its object as well as marking the status. Plants 421 to 423, one mutant at a time;
runs the tests that should catch each and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant421.py          # every mutant
    python3 tests/m0carried/plant421.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

MIG = 'crates/git/src/migrations.rs'
UNIT = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', '--', 'migrations::']
MUTANTS = [
    # 421
    ("a run that died stays pending or exporting", MIG,
     '    if matches!(s.state, State::Pending | State::Exporting) && now.0 > s.created_at.0 + DEAD_MS {',
     '    if matches!(s.state, State::Pending | State::Exporting) && now.0 > s.created_at.0 + DEAD_MS && false {',
     UNIT),
    # 422
    ("lock_repositories: true is taken and the repositories go unlocked", MIG,
     '    if flag("lock_repositories")? {\n        return Err(Refused::Lacks("lock_repositories"));',
     '    if flag("lock_repositories")? && false {\n        return Err(Refused::Lacks("lock_repositories"));',
     UNIT),
    # 423
    ("deleting an archive marks the status but leaves the object", MIG,
     '    if !s.downloadable() {\n        return Ok(None);\n    }\n    b.delete(&[archive_key(owner, id)]).await?;',
     '    if !s.downloadable() {\n        return Ok(None);\n    }\n    b.delete(&[]).await?;',
     UNIT),
]

if __name__ == '__main__':
    run(MUTANTS)
