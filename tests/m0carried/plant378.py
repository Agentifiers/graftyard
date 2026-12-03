#!/usr/bin/env python3
"""M7-WP5, `LeaveEvaluation` and the `Solo` group move dropped (`crates/release/src/group.rs`, `check_intent`,
`check_leave` and `apply`; `crates/release/src/ops.rs`, `steps` and `move_instance`; `crates/identity/src/group_move.rs`,
`next_step`; `crates/raft/src/member/election.rs`, `propose_bootstrap`; `decisions/DECISIONS.md`, "`leave-evaluation`"):
a `LeaveEvaluation` accepted with any key, its body unchecked, a `Solo` record let through, a stale generation let
through, a system step that leaves `moving_from`, every step reading one Workflow instance, the planner that cannot grow
a group, and a `Solo` group that never commits its bootstrap. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant378.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

GROUP = 'crates/release/src/group.rs'
OPS = 'crates/release/src/ops.rs'
MOVE = 'crates/identity/src/group_move.rs'
RAFT = 'crates/raft/src/member/election.rs'
REL = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'leave']
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'group_move']
MUTANTS = [
    ("a LeaveEvaluation takes the vendor key as well", GROUP,
     '                Intent::LeaveEvaluation(_) => need(&[Customer]),\n',
     '                Intent::LeaveEvaluation(_) => need(&[Vendor, Customer]),\n', REL),
    ("a LeaveEvaluation's body is never checked", GROUP,
     '            Intent::LeaveEvaluation(l) if at >= LEAVE_RULES_FROM => {\n',
     '            Intent::LeaveEvaluation(l) if at >= LEAVE_RULES_FROM && false => {\n', REL),
    ("a LeaveEvaluation may leave a system chain Solo", GROUP,
     '        crate::check_system_records(&l.placements, &sites, false)?;\n',
     '        crate::check_system_records(&l.placements, &sites, true)?;\n', REL),
    ("a system record may keep the generation it replaces", GROUP,
     '            if new.generation <= old.generation {\n', '            if new.generation < old.generation {\n', REL),
    ("a system step leaves its chain's moving_from", GROUP,
     '                    r.moving_from = None;\n                }\n                c.next += 1;\n',
     '                    let _ = r;\n                }\n                c.next += 1;\n', REL),
    ("every LeaveEvaluation step reads the intent's one Workflow instance", OPS,
     '        Intent::LeaveEvaluation(_) => format!("{}-{}", c.intent.id.0, c.next),\n',
     '        Intent::LeaveEvaluation(_) => c.intent.id.0.to_string(),\n', REL),
    ("a group with fewer voters than its target cannot grow", MOVE,
     '    if vs.len() < target.len() {\n', '    if vs.len() < target.len() && false {\n', ID),
    ("a Solo group waits for Proposed acks that never come", RAFT,
     '        // A `Solo` group\'s one voter is its own quorum: no `Proposed` will come.\n        self.check_boot();\n',
     '        // A `Solo` group\'s one voter is its own quorum: no `Proposed` will come.\n', ID),
]

if __name__ == '__main__':
    run(MUTANTS)
