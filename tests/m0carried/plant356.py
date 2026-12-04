#!/usr/bin/env python3
"""F107's write reads (`crates/api/src/narrow.rs`, `write_answer`; `decisions/DECISIONS.md`, "`write-rows`"): the
member leaves out the rows `lease::marks` reads, names only the logins the plan asked for, plans with 32.37 off
whatever the edge's install enabled, leaves a login the body names unresolved, or answers a fork's head narrowly. Each
makes the edge's plan over the narrow rows differ from its plan over both whole tiers, or its render's logins differ
from a whole-tier read's. Run from the repository root:

    python3 tests/m0carried/plant356.py          # every mutant
    python3 tests/m0carried/plant356.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

NARROW = 'crates/api/src/narrow.rs'
WRITES = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'narrow', '--', 'write']
MUTANTS = [
    ("the rows lease::marks reads are not recorded, so a body edit of a plan draft commits without its 32.14 mark",
     NARROW, '        graftyard_git::lease::marks(&op, &c);\n', '        let _ = &op;\n', WRITES),
    ("the logins are only those the plan asked for, not every account a whole-tier read's render knew", NARROW,
     'picks.extend(login_picks(all.clone(), spec.at.owner_id, &all));',
     'picks.extend(login_picks(all.clone(), spec.at.owner_id, &dir.asked.borrow()));', WRITES),
    ("the member plans with 32.37 off, so an issue create with a milestone reads no label row", NARROW,
     '        self.write.unwrap_or(true)', '        self.write.map(|_| false).unwrap_or(true)', WRITES),
    ("a login the body names stays unresolved, so an assignment's current assignees are never read", NARROW,
     '            return Some(AccountId(DbId(0)));', '            return None;', WRITES),
    ("a fork's head is planned narrowly, though only the edge's directory holds it", NARROW,
     '    fn heads_by_owner(&self, _: &str) -> Option<RepoRef> {\n        self.edge_only()',
     '    fn heads_by_owner(&self, _: &str) -> Option<RepoRef> {\n        None', WRITES),
]

if __name__ == '__main__':
    run(MUTANTS)
