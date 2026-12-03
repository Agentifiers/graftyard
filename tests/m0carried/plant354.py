#!/usr/bin/env python3
"""M7-WP11's merge rules (`crates/git/src/merge.rs`'s `check_protection`, `crates/git/src/prsync.rs`'s `LastPush`):
the pusher's own approval satisfies the last-push rule, an approval of an older head does, one code owner's line
satisfies every line, a plan with no facts passes the signature rule, and `PrSync` records a pusher for a head that has
moved on. Run from the repository root:

    python3 tests/m0carried/plant354.py          # every mutant
    python3 tests/m0carried/plant354.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

MERGE = 'crates/git/src/merge.rs'
SYNC = 'crates/git/src/prsync.rs'
RULES = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'merge_queue', '--', 'rules']
PRSYNC = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'prsync', '--', 'pusher']
MUTANTS = [
    ("the last pusher's own approval counts, so an agent that pushes and approves merges alone", MERGE,
     '                    && v.reviewer.is_some()\n                    && v.reviewer != last.pusher\n',
     '                    && v.reviewer.is_some()\n', RULES),
    ("an approval of an older head satisfies the last-push rule, so a push after review merges unreviewed", MERGE,
     '                v.state == ReviewState::Approved\n                    && v.commit == pr.head\n                    && v.reviewer.is_some()',
     '                v.state == ReviewState::Approved\n                    && v.reviewer.is_some()', RULES),
    ("one owned line's approval satisfies every line, so a change to another owner's path merges without them", MERGE,
     'if !f.owners.iter().all(owned) {', 'if !f.owners.iter().any(owned) {', RULES),
    ("a plan with no facts passes the signature rule, so an older plan merges unsigned commits", MERGE,
     'if p.signatures && !pr.facts.as_ref().is_some_and(|f| f.signed) {',
     'if p.signatures && !pr.facts.as_ref().is_none_or(|f| f.signed) {', RULES),
    ("a pusher is recorded for a head that has moved on, so an older push's author counts as the last pusher", SYNC,
     'if open_head(p.n).is_some_and(|(h, _)| h == p.head) && have', 'if open_head(p.n).is_some() && have', PRSYNC),
]

if __name__ == '__main__':
    run(MUTANTS)
