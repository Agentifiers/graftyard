#!/usr/bin/env python3
"""F169 (`decisions/OPEN-QUESTIONS.md`): not knowing never reads as gone. The edge answers a repository chain 404 only
when a fresh leader read proved it has no `RepoOwner` row (`repo_owner_of` in `workers/edge/src/lib.rs`); a member's
answer under `StaleMode`, or no group found, is retried. A lifeboat asks a chain it marked gone again once a day and on
each decoder day, and one that answers rows comes back and catches up (`lifeboat/src/puller.rs`, `lifeboat/src/pass.rs`).
Run from the repository root:

    python3 tests/m0carried/plant302.py          # every mutant
    python3 tests/m0carried/plant302.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

EDGE = 'workers/edge/src/lib.rs'
PULLER = 'lifeboat/src/puller.rs'
PASS = 'lifeboat/src/pass.rs'
EDGE_T = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', '--', 'only_a_fresh_read']
PASS_T = ['cargo', 'test', '-q', '-p', 'graftyard-lifeboat', '--test', 'pass']
MUTANTS = [
    ("an empty answer from any read is proof of no owner, as before", EDGE,
     '        None if basis == ReadBasis::Fresh => Err(', '        None if basis != ReadBasis::Fresh => Err(', EDGE_T),
    ("a member's stale answer counts as a fresh one", EDGE,
     '    if v.get("stale").is_some() { ReadBasis::Stale } else { ReadBasis::Fresh }\n',
     '    let _ = v;\n    ReadBasis::Fresh\n', EDGE_T),
    ("a gone chain is never asked again", PULLER,
     '                        true => self.recheck_due(**c, now),\n', '                        true => false,\n', PASS_T),
    ("a gone chain is asked on every pass", PULLER,
     '        now.saturating_sub(self.gone_asked.get(&c).copied().unwrap_or(0)) >= GONE_RECHECK_MS\n',
     '        { let _ = (c, now); true }\n', PASS_T),
    ("a decoder day does not make the gone chains due", PULLER,
     '        self.gone_asked.clear();\n', '', PASS_T),
    ("a gone chain that answers rows stays gone", PULLER,
     '            self.behind.insert(chain, REVIVED);\n', '            self.gone.insert(chain);\n', PASS_T),
    ("a chain back from gone stops after its first page", PASS,
     '                        let behind = st.puller.behind.get(&p.chain).is_some_and(|b| *b != REVIVED);\n',
     '                        let behind = st.puller.behind.contains_key(&p.chain);\n', PASS_T),
    ("a chain back from gone is never caught up", PULLER,
     '        if self.behind.get(&chain) == Some(&REVIVED) {\n            self.behind.remove(&chain);\n',
     '        if self.behind.get(&chain) == Some(&REVIVED) {\n', PASS_T),
]

if __name__ == '__main__':
    run(MUTANTS)
