#!/usr/bin/env python3
"""F163: the edge's upload gate (`workers/edge/src/api.rs`, `can_write`, used by an asset upload and an LFS upload
before any bytes are placed) lets an installation token through only when its claims and its installation's current
row both hold `contents: write` and the token reaches the repository; a user still needs `Write`. Before F163 every
App was refused 403 there, so 32.38's App upload never reached `decide`. Run from the repository root:

    python3 tests/m0carried/plant296.py          # every mutant
    python3 tests/m0carried/plant296.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

E = 'workers/edge/src/api.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'an_apps_contents_write']
MUTANTS = [
    ("every App is refused at the upload gate (F163 as found)", E,
     '            graftyard_identity::app_permission(claims, &folds, &access) >= Some(RepoPermission::Write)\n',
     '            let _ = (claims, folds, access);\n            false\n', T),
    ("the gate reads the token's claims alone, not the installation's current row", E,
     '            graftyard_identity::app_permission(claims, &folds, &access) >= Some(RepoPermission::Write)\n',
     '            let _ = (folds, access);\n'
     '            claims.permissions.0.get("contents") >= Some(&graftyard_identity::Access::Write)\n', T),
    ("any App permission on the repository passes the gate", E,
     '            graftyard_identity::app_permission(claims, &folds, &access) >= Some(RepoPermission::Write)\n',
     '            graftyard_identity::app_permission(claims, &folds, &access) >= Some(RepoPermission::Read)\n', T),
    ("a reader passes the gate", E,
     'graftyard_api::view::Directory::permission(&rd.dir, u.0) >= Some(RepoPermission::Write)',
     'graftyard_api::view::Directory::permission(&rd.dir, u.0) >= Some(RepoPermission::Read)', T),
]

if __name__ == '__main__':
    run(MUTANTS)
