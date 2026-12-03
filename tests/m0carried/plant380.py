#!/usr/bin/env python3
"""M7-WP5's F249, `graftyard leave-evaluation` dropped (`cli/src/leave.rs`; `cli/src/sites.rs`, `plan`;
`decisions/DECISIONS.md`, "`leave-evaluation`"): the vendor key let through to sign, a system record kept at the
generation it replaces (which the group refuses, so nothing is signed), the target taken as `Solo`, and `sites add`
refused on an evaluation install after its genesis. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant380.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

LEAVE = 'cli/src/leave.rs'
SITES = 'cli/src/sites.rs'
CLI = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'leave']
PLAN = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'plan_refuses']
MUTANTS = [
    ("the vendor key signs a LeaveEvaluation", LEAVE,
     '    if Some(signer) == keys.vendor {\n', '    if Some(signer) == keys.vendor && false {\n', CLI),
    ("a system record keeps the generation it replaces", LEAVE,
     'generation: old.generation + 1,', 'generation: old.generation,', CLI),
    ("the target is the evaluation install's Solo record", LEAVE,
     '    let default = system_record(&t, a.sites, false)?;\n',
     '    let default = system_record(&t, a.sites, true)?;\n', CLI),
    ("sites add refuses an evaluation install after its genesis", SITES,
     '    if t.genesis.is_some() && !t.evaluation {\n', '    if t.genesis.is_some() {\n', PLAN),
]

if __name__ == '__main__':
    run(MUTANTS)
