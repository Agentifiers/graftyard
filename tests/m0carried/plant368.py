#!/usr/bin/env python3
"""M7-WP1, a customer install's mode rules dropped (`cli/src/genesis.rs`, `genesis` and `seal`; `cli/src/config.rs`,
`InstallMode::check` and `check_side_account`; `workers/site/installguard.mjs`): a self-hosted genesis that names a
vendor key, a vault account that is the install's own, a vault command that deploys to any account, a seal over an
executor file that names another site script, and a `sealed = true` outside `[mode]` that refuses a deploy. `sites
add`'s find-only bucket path on a mode install has no mutant: no native test reaches the Cloudflare API it calls.
Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant368.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

GENESIS = 'cli/src/genesis.rs'
CONFIG = 'cli/src/config.rs'
GUARD = 'workers/site/installguard.mjs'
CLI = ['cargo', 'test', '-q', '-p', 'graftyard']
NODE = ['node', '--test', 'workers/site/tests/installguard.test.mjs']
MUTANTS = [
    ("a self-hosted genesis names the vendor key it was given", GENESIS,
     '        (Some(Mode::SelfHosted), Some(_)) => {\n', '        (Some(Mode::SelfHosted), Some(_)) if false => {\n', CLI),
    ("the vault account may be the install's own", CONFIG,
     '        if v.is_empty() || v == install_account {\n', '        if v.is_empty() {\n', CLI),
    ("a vault or runner command deploys to any account", CONFIG,
     '        Some(r) if r == given => Ok(()),\n', '        Some(_) => Ok(()),\n', CLI),
    ("seal takes an executor file that names another site script", GENESIS,
     '            (Some(got), Some(n)) if got != n => {\n', '            (Some(got), Some(n)) if got != n && false => {\n', CLI),
    ("a sealed = true outside [mode] seals the install", GUARD,
     '    else if (table === "mode" && /^sealed', '    else if (/^sealed', NODE),
]

if __name__ == '__main__':
    run(MUTANTS)
