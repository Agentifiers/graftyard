#!/usr/bin/env python3
"""AM3-WP6, the controller's test gate and per-org caps (`crates/git/src/taskbox.rs`, `TaskBox::test_gate` and
`tested`; `crates/git/src/orgslots.rs`, `OrgSlots`): a push whose commit the current Sandbox has not reported passing
is refused, and an org capped at n runs n tasks while the rest wait. Each mutant breaks one decisive line: the gate
checks one ref of a push, a failed run counts as a pass, an old Sandbox's report is taken, an old Sandbox's passes
carry over to the next, the cap lets one more in, an expired lease is kept, and a release frees nothing. The Workers
host's wiring is the hosted row's (LF-19). Run from the repository root:

    python3 tests/m0carried/plant321.py          # every mutant
    python3 tests/m0carried/plant321.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

TB = 'crates/git/src/taskbox.rs'
OS = 'crates/git/src/orgslots.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'taskbox']
MUTANTS = [
    ("the gate checks only a push's first ref", TB,
     '            commands.iter().filter(|(_, new)| *new != ObjectId::ZERO',
     '            commands.iter().take(1).filter(|(_, new)| *new != ObjectId::ZERO', T),
    ("a failed test run counts as a pass", TB,
     '        self.passed.retain(|c| *c != t.commit);\n        if t.ok {\n',
     '        self.passed.retain(|c| *c != t.commit);\n        if t.ok || t.exit != 0 {\n', T),
    ("a report from a Sandbox the task no longer holds is taken", TB,
     '        if self.hold.is_some() || self.current() != Some(from) {\n',
     '        if self.hold.is_some() {\n', T),
    ("a new Sandbox keeps the old one's passing commits", TB,
     '        self.generation += 1;\n        self.passed.clear();\n', '        self.generation += 1;\n', T),
    ("an org capped at n runs n + 1 tasks", OS,
     '        if at < free {\n', '        if at <= free {\n', T),
    ("a lease not renewed for LEASE_TTL is kept", OS,
     '        let live = |at: u64| now.saturating_sub(at) < LEASE_TTL.as_millis() as u64;\n',
     '        let live = |at: u64| now.saturating_sub(at) <= LEASE_TTL.as_millis() as u64;\n', T),
    ("a release frees no slot", OS,
     '    pub fn release(&mut self, task: &str) {\n        self.held.retain(|(t, _)| **t != *task);\n',
     '    pub fn release(&mut self, task: &str) {\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
