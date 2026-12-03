#!/usr/bin/env python3
"""AM3-WP6, the GitHub App manifest flow (`crates/identity/src/manifest.rs`, `AuthzOp::PutManifestApp` and
`ConvertManifest` in `crates/identity/src/authz.rs`): a manifest code converts once, within its hour, into a key whose
PEM signs for the record the conversion commits, for an App only its user or an org admin owns. The edge's routes are
wiring whose proof is LF-19's hosted vendor run. Run from the repository root:

    python3 tests/m0carried/plant393.py          # every mutant
    python3 tests/m0carried/plant393.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

A = 'crates/identity/src/authz.rs'
M = 'crates/identity/src/manifest.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'manifest']
SPEND = '                    AuthzEvent::ManifestCode { code: *code, row: None },\n'
LIVE = '                let row = s.actions.more.more.more.more.more.codes.get(code).filter(|c| c.expires > s.at);\n'
OWNER = '        Some(a) if a.opened() == Some(AccountKind::Org) && a.is_admin(me) => a.owner(),\n'
MUTANTS = [
    ("the conversion leaves the code's row, so the code converts twice", A, SPEND, '', T),
    ("a code converts after its hour", A, LIVE,
     '                let row = s.actions.more.more.more.more.more.codes.get(code);\n', T),
    ("a code converts at the instant its hour ends", A, LIVE,
     '                let row = s.actions.more.more.more.more.more.codes.get(code)'
     '.filter(|c| c.expires >= s.at);\n', T),
    ("the record keeps no key of the conversion's, so the pem verifies nothing", A,
     '                    keys: smallvec![key],\n', '                    keys: have.keys.clone(),\n', T),
    ("the pem is PKCS#8 under GitHub's PKCS#1 label", M,
     '    let pkcs1 = key.to_pkcs1_der().map_err(|e| format!("PKCS#1: {e}"))?;\n',
     '    let pkcs1 = rsa::pkcs8::EncodePrivateKey::to_pkcs8_der(&key).map_err(|e| format!("PKCS#1: {e}"))?;\n', T),
    ("any org member owns the App", M, OWNER,
     '        Some(a) if a.opened() == Some(AccountKind::Org) && a.role(me).is_some() => a.owner(),\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
