#!/usr/bin/env python3
"""M7-WP13's `rest:enterprise-admin` gates (`crates/identity/src/identity.rs`, `decide_admin_audit`;
`crates/api/src/wire.rs` and `crates/api/src/enterprise_admin.rs`; `workers/edge/src/enterprise_admin.rs`): an audit
line any org admin can write, one written under another account's credential, an empty line, `site_admin` never
rendered, an impersonation token whose reply says a scope it does not have, a `DELETE` that revokes another admin's
token, and routes that admit a non-admin. Run from the repository root:

    python3 tests/m0carried/plant394.py          # every mutant
    python3 tests/m0carried/plant394.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

ID = 'crates/identity/src/identity.rs'
WIRE = 'crates/api/src/wire.rs'
EA = 'crates/api/src/enterprise_admin.rs'
EDGE = 'workers/edge/src/enterprise_admin.rs'
SITE = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'site_admin']
API = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', 'enterprise_admin']
EDGE_TEST = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--', 'enterprise_admin']
MUTANTS = [
    ("any member of the install's org writes a site admin's audit line", ID,
     '    if !crate::access::site_admin(&[a], crate::credential::UserId(admin)) {\n',
     '    if a.role(crate::credential::UserId(admin)).is_none() {\n', SITE),
    ("an audit line names an admin whose credential it is not", ID,
     '    if cmd.cred.account != Some(admin) {\n        return Err(IdentityErr::Forbidden);\n',
     '    if cmd.cred.account.is_none() {\n        return Err(IdentityErr::Forbidden);\n', SITE),
    ("an empty audit line commits", ID,
     '    let ok = |s: &str| !s.is_empty() && s.len() <= ADMIN_AUDIT_MAX;\n',
     '    let ok = |s: &str| s.len() <= ADMIN_AUDIT_MAX;\n', SITE),
    ("a site admin renders site_admin false", WIRE,
     '"site_admin": site_admin,', '"site_admin": false,', API),
    ("an impersonation token's reply echoes a scope it does not have", EA,
     '"scopes": ["repo"], "token": token,', '"scopes": ["public_repo"], "token": token,', API),
    ("ending impersonation revokes another admin's tokens", EA,
     '    title.starts_with("impersonation by ") && title.ends_with(&format!(" ({})", admin.0.0))\n',
     '    let _ = admin;\n    title.starts_with("impersonation by ")\n', API),
    ("a member of the install's org is admitted", EDGE,
     '    matches!(actor, Actor::User(u) if graftyard_identity::site_admin(&[install], u))\n',
     '    matches!(actor, Actor::User(u) if install.role(u).is_some())\n', EDGE_TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
