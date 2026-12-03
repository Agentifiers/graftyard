#!/usr/bin/env python3
"""M7-WP11's GPG keys (`crates/identity/src/gpg.rs`, `crates/identity/src/identity.rs`'s `IdentityOp::Gpg`): the
operator adds a key to an account, a key is listed twice, a corrupted armor's checksum is not checked, a revoked subkey
shows as live, and a subkey's expiry is read onto the primary. Run from the repository root:

    python3 tests/m0carried/plant353.py          # every mutant
    python3 tests/m0carried/plant353.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

GPG = 'crates/identity/src/gpg.rs'
DECIDE = 'crates/identity/src/identity.rs'
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'gpg']
MUTANTS = [
    ("the operator may add a key to an account's list, so a key the account never chose verifies its commits", DECIDE,
     '            IdentityOp::Gpg(op) => {\n                if self.cred.account != Some(account) {\n'
     '                    return Err(IdentityErr::Forbidden);\n                }\n',
     '            IdentityOp::Gpg(op) => {\n', ID),
    ("a key already listed is added again, so the list shows it twice", DECIDE,
     'if rows.keys.contains_key(&key_id) || rows.keys.len() >= MAX_GPG_KEYS {',
     'if rows.keys.len() >= MAX_GPG_KEYS {', ID),
    ("a corrupted armor is read anyway, so a key whose bytes changed in transit is stored", GPG,
     '                && crc24(&data) != c\n', '                && false\n', ID),
    ("a subkey revocation is ignored, so a revoked signing subkey still verifies", GPG,
     '                    (0x28, Some(s)) => s.revoked = true,\n', '', ID),
    ("a subkey's binding signature is read as the primary's, so the subkey never expires", GPG,
     '                    (0x18, Some(s)) => apply(s, flags, expiry),\n',
     '                    (0x18, Some(_)) => apply(&mut out.primary, flags, expiry),\n', ID),
]

if __name__ == '__main__':
    run(MUTANTS)
