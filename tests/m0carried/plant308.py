#!/usr/bin/env python3
"""`report-guard` (`decisions/DECISIONS.md`, "`report-guard`"): a member keeps its alarm armed until the `export`
object acks its commit, an idle, caught-up chain arms nothing, a follower that knows no leader reports, a missing row
is unknown and never 0, the answer's `held` acks never past the commit, a commit of noops alone is never owed, and
the sweep is a full audit after each site day and on the first claim, else a daily backstop. Run from the repository root:

    python3 tests/m0carried/plant308.py          # every mutant
    python3 tests/m0carried/plant308.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

EX = 'crates/git/src/export.rs'
GIT = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', '--', 'export::']
IDLE = '    if owed == Some(false) || (!leading && (owed.is_none() || knows_leader)) {'
MUTANTS = [
    ("an idle, caught-up leader stays armed after a failed try (F171's idle wakes)", EX, IDLE,
     '    if !leading && (owed.is_none() || knows_leader) {', GIT),
    ("a follower that knows a leader reports too", EX, IDLE,
     '    if owed == Some(false) || (!leading && owed.is_none()) {', GIT),
    ("a follower that knows no leader never reports (m3fx49b's group with no leader)", EX, IDLE,
     '    if owed == Some(false) || !leading {', GIT),
    ("a missing row counts as 0, so an upgrade arms every member", EX,
     '    let owed = acked.map(|a| owes(a, commit));',
     '    let owed = Some(owes(acked.unwrap_or(Index(0)), commit));', GIT),
    ("a failed report does not re-arm the alarm", EX,
     '    let armed = owed == Some(true) || tries > 0;',
     '    let armed = owed == Some(true) && tries == 0;', GIT),
    ("the backoff has no cap", EX,
     '    REPORT_EVERY_MS.saturating_mul(1u64 << tries.min(16)).min(REPORT_BACKOFF_MAX_MS)',
     '    REPORT_EVERY_MS.saturating_mul(1u64 << tries.min(16))', GIT),
    ("an ack past the member's own commit is stored", EX,
     '    Some(a.held.map_or(commit, |h| h.min(commit)))',
     '    Some(a.held.unwrap_or(commit))', GIT),
    ("the answer's held is the reported index, not the higher one the object holds", EX,
     '    ReportAnswer { newer, held: Some(if newer { reported } else { held.unwrap_or(reported) }) }',
     '    ReportAnswer { newer, held: Some(reported) }', GIT),
    ("a site day starts no audit", EX,
     '        && was != now\n    {\n        s.left = slots;',
     '        && was != now\n    {\n        s.left = 0;', GIT),
    ("the first claim after the guard ships starts no audit (no backfill)", EX,
     '    let mut s = prev.cloned().unwrap_or(SweepPos { pos: 0, left: slots, days: None });',
     '    let mut s = prev.cloned().unwrap_or(SweepPos { pos: 0, left: 0, days: None });', GIT),
    ("a probe lowers a member's stored ack", EX,
     '    Some(acked.map_or(seen, |a| a.max(seen)))',
     '    Some(seen)', GIT),
    ("a noop commit counts as exportable (graft-m3f d2's loop: idle leaders' noops reported and armed)", EX,
     '    while i.0 > 0 && noop_at(i) == Some(true) {',
     '    while i.0 > 0 && noop_at(i) == Some(true) && false {', GIT),
    ("only the newest noop is stripped, so a second term's noop still counts", EX,
     '    while i.0 > 0 && noop_at(i) == Some(true) {\n        i = Index(i.0 - 1);\n    }',
     '    if i.0 > 0 && noop_at(i) == Some(true) {\n        i = Index(i.0 - 1);\n    }', GIT),
]

if __name__ == '__main__':
    run(MUTANTS)
