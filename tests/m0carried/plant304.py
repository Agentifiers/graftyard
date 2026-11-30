#!/usr/bin/env python3
"""F171 (`decisions/OPEN-QUESTIONS.md`, F171): the feed's source read asks one member's `/status` for a chain whose
voters this isolate does not hold, learns the config and the leader from it, and reads that member's page first
(`graftyard_lookup::log_rows_io`); it asks every bootstrap member only on a miss: no answer, not joined, no config,
`meta.removed`, or a page below the commit the caller has seen. Run from the repository root:

    python3 tests/m0carried/plant304.py          # every mutant
    python3 tests/m0carried/plant304.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

LK = 'crates/lookup/src/lib.rs'
LOOK = ['cargo', 'test', '-q', '-p', 'graftyard-lookup', '--lib', '--', 'sweep_of_idle_chains']
ONE = '        match st.filter(status_teaches) {'
LEADER = ('            Some(st) => {\n                learn_leader_from_follower(chain, &json!({ "meta": st["meta"] }));\n'
          '                first = Some(one);')
FIRST = '        if let Some(i) = first.as_ref().and_then(|f| order.iter().position(|t| t == f)) {'
REMOVED = '        && st.pointer("/meta/removed").and_then(Value::as_bool) != Some(true)'
FALLBACK = '            None => ask_all(chain, &bootstrap, &asked_status, io).await,'
BEHIND = '                    if page_commit(&bytes).is_some_and(|c| c < shown)'
MUTANTS = [
    ("main's rule: every bootstrap member's /status for every chain", LK, ONE,
     '        match st.filter(|_| false) {', LOOK),
    ("the leader the asked member names is not learned, so the leader is asked for the page", LK, LEADER,
     '            Some(st) => {\n                let _ = &st;\n                first = Some(one);', LOOK),
    ("the asked member is not put first, so a learner is woken beside it", LK, FIRST,
     '        if let Some(i) = first.as_ref().and_then(|f| order.iter().position(|t| t == f)).filter(|_| false) {',
     LOOK),
    ("a member that says it was removed teaches the group", LK, REMOVED,
     '        && st.pointer("/meta/removed").and_then(Value::as_bool) != Some(false)', LOOK),
    ("no fallback: a miss on the asked member asks no other /status", LK, FALLBACK,
     '            None => {}', LOOK),
    ("a page below the commit the caller has seen is taken from a member behind its group", LK, BEHIND,
     '                    if page_commit(&bytes).is_some_and(|c| c < shown.min(0))', LOOK),
]

if __name__ == '__main__':
    run(MUTANTS)
