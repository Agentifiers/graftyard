#!/usr/bin/env python3
"""M7-WP3, per-tenant App keys (`decisions/DECISIONS.md`, "`tenant-app-keys`"): the key a tenant's installation takes
(`crates/identity/src/tenant.rs`, `installation_keys`) and `SetTenantAppKey`'s rules (`crates/identity/src/authz.rs`).
The edge's use of them under `MANAGED=on` and the controller's `OrgSlots` signer have no native test: their regression
is `tests/tenantbed/run.sh`. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant444.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

TENANT = 'crates/identity/src/tenant.rs'
AUTHZ = 'crates/identity/src/authz.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'tenant']
MUTANTS = [
    ("a tenant key is added to the record's keys instead of replacing them", TENANT,
     '        (Some(k), _) => smallvec::smallvec![k.clone()],\n',
     '        (Some(k), _) => record.keys.iter().cloned().chain([k.clone()]).collect(),\n', T),
    ("managed falls back to the cell's key for an owner with no tenant key", TENANT,
     '        (None, true) => smallvec::SmallVec::new(),\n',
     '        (None, true) => record.keys.clone(),\n', T),
    ("a non-operator sets a tenant key", AUTHZ,
     '            AuthzOp::SetTenantAppKey { app, key } => {\n                if !self.cred.is_operator() {\n',
     '            AuthzOp::SetTenantAppKey { app, key } => {\n                if false && !self.cred.is_operator() {\n', T),
    ("a key that is not an RSA public key is taken", AUTHZ,
     '                if key.as_ref().is_some_and(|k| !apps::rsa_public_ok(&k.public)) {\n',
     '                if key.as_ref().is_some_and(|k| k.public.0.is_empty()) {\n', T),
    ("a drop leaves the key in the fold", AUTHZ,
     '            AuthzEvent::TenantAppKey { app, key: None } => {\n                self.more.more.more.more.more.more.more.keys.remove(app);\n',
     '            AuthzEvent::TenantAppKey { app, key: None } => {\n                let _ = app;\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
