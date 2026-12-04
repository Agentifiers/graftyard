#!/usr/bin/env python3
"""M7-WP6 piece 2a (`crates/identity/src/authz.rs`, `crates/identity/src/identity.rs`, `cli/src/import/accounts.rs`;
`decisions/DECISIONS.md`, "`import-accounts`"): an import's `legacy_id` rows and teams on the importing owner's `Authz`
chain and its GPG keys on `Identity` are the operator's, a re-sent command writes nothing and never a second team, and
the CLI's account stage leaves a pending org membership out. Plants 409 to 413, one mutant at a time; runs the tests
that should catch each and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant409.py          # every mutant
    python3 tests/m0carried/plant409.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

AZ = 'crates/identity/src/authz.rs'
ID = 'crates/identity/src/identity.rs'
ACC = 'cli/src/import/accounts.rs'
LEGACY = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'legacy']
CLI = ['cargo', 'test', '-q', '-p', 'graftyard', 'import::']
MUTANTS = [
    # 409
    ("an org admin may write the import's legacy_id rows", AZ,
     '            AuthzOp::Legacy { rows } => {\n                if !self.cred.is_operator() {',
     '            AuthzOp::Legacy { rows } => {\n                if self.cred.is_operator() && false {', LEGACY),
    # 410
    ("a legacy_id row re-mapped to another id is taken as a new row", AZ,
     '                        Some(_) => return Err(AuthzErr::Taken),\n                        None => {}\n'
     '                    }\n                    match r.kind {',
     '                        Some(_) => {}\n                        None => {}\n'
     '                    }\n                    match r.kind {', LEGACY),
    # 411
    ("a re-sent team import creates a second team", AZ,
     '                let (team, row) = match s.actions.more.more.more.more.more.more.get(LegacyKind::Team, url) {',
     '                let (team, row) = match None::<graftyard_types::DbId> {', LEGACY),
    # 412
    ("a user's own credential may import a GPG key", ID,
     '            IdentityOp::ImportGpg { name, armored } => {\n                if !self.cred.is_operator() {',
     '            IdentityOp::ImportGpg { name, armored } => {\n                if self.cred.account.is_some() && false {',
     LEGACY),
    # 413
    ("a pending org membership is imported as a member", ACC,
     '    if s(m, "state").is_some_and(|st| st != "active") {',
     '    if s(m, "state").is_some_and(|st| st == "none") {', CLI),
]

if __name__ == '__main__':
    run(MUTANTS)
