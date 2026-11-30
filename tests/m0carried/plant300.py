#!/usr/bin/env python3
"""F165 (`decisions/DECISIONS.md`, "`miss-no-evidence`"): in a spread pass a miss (a 5xx, or no answer) is no
evidence (`graftyard_lookup::spread_verdict`), so a faulted member beside a follower naming the live leader sends a
read the leader serves to it, a dump `TierOff` and a leaderless pass `Elect`; an `overloaded` or `busy` answer is
still a shed, a pass of misses alone is shed, a miss beside unjoined members is never `Absent`, and a shed pass logs
a SHED line. Run from the repository root:

    python3 tests/m0carried/plant300.py          # every mutant
    python3 tests/m0carried/plant300.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

LK = 'crates/lookup/src/lib.rs'
LOOK = ['cargo', 'test', '-q', '-p', 'graftyard-lookup', '--lib', '--', 'faulted_members_miss',
        'shed_read_never_reaches', 'whole_tier_read_every_member', 'leaders_own_decline']
MISSED = '    let missed = |r: &Option<(u16, &Value)>| matches!(classify(*r, false), Answer::Missed(_));'
HEARD = '        .enumerate()\n        .filter(|(_, r)| !missed(r) && !unanswered(r))\n        .map(|(i, r)| (from.get(i).copied(), r))'
GATE = '    if !(heard.is_empty() && any_missed) && heard.iter().all(|(_, r)| declined(r)) {'
ABSENT = '            (false, false, false) if !any_missed => return Spread::Absent,'
LINE = '        if matches!(verdict, Spread::TierOff | Spread::Elect | Spread::Shed(_) | Spread::Unanswered(..)) {'
MUTANTS = [
    ("main's rule: a miss counts as a shed, so F165's faulted member sheds the live leader's read", LK, MISSED,
     '    let missed = |r: &Option<(u16, &Value)>| { let _ = r; false };', LOOK),
    ("an overloaded answer counts as a miss, so a real shed goes on to the leader", LK, MISSED,
     '    let missed = |r: &Option<(u16, &Value)>| matches!(classify(*r, false), Answer::Missed(_) | Answer::Overloaded(_));',
     LOOK),
    ("a busy answer counts as a miss", LK, MISSED,
     '    let missed = |r: &Option<(u16, &Value)>| matches!(classify(*r, false), Answer::Missed(_))'
     ' || matches!(classify(*r, false), Answer::Skip(w) if w == "busy");', LOOK),
    ("a pass of misses alone goes to the leader", LK, GATE,
     '    if heard.iter().all(|(_, r)| declined(r)) {', LOOK),
    ("a miss beside unjoined members is Absent, so the caller creates a group that may exist", LK, ABSENT,
     '            (false, false, false) => return Spread::Absent,', LOOK),
    ("the sites are renumbered after the misses are taken out, so an answer is matched to the wrong member", LK, HEARD,
     '        .filter(|r| !missed(r) && !unanswered(r))\n        .enumerate()\n        .map(|(i, r)| (from.get(i).copied(), r))',
     LOOK),
    ("a shed pass logs no spread line", LK, LINE,
     '        if matches!(verdict, Spread::TierOff | Spread::Elect | Spread::Unanswered(..)) {', LOOK),
]

if __name__ == '__main__':
    run(MUTANTS)
