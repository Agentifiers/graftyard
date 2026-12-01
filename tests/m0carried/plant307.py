#!/usr/bin/env python3
"""F173, the lookup half (`decisions/OPEN-QUESTIONS.md`, F173): a follower's `leaderUnanswered` answer is no evidence
about the group's load (`graftyard_lookup::spread_verdict`); a pass where every member heard said it is
`Spread::Unanswered`, which a write waits out once after LEADER_RESTART and, unanswered again, reports once and sheds,
and which a read-class request answers 503 `Retry-After: 3` at once (`spread_pass`, `api::read_failed`). Run from the
repository root:

    python3 tests/m0carried/plant307.py          # every mutant
    python3 tests/m0carried/plant307.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

LK = 'crates/lookup/src/lib.rs'
API = 'workers/edge/src/api.rs'
EDGE = 'workers/edge/src/lib.rs'
LOOK = ['cargo', 'test', '-q', '-p', 'graftyard-lookup', '--lib', '--', 'leader_that_answers_no_read_index',
        'faulted_members_miss', 'shed_read_never_reaches']
EDGET = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', '--', 'a_failed_read_is_503',
         'a_write_asks_a_shed_read_again']
CLASSIFY = ('        return if v.get(LEADER_UNANSWERED).is_some() { Answer::LeaderUnanswered(ms) } '
            'else { Answer::Overloaded(ms) };')
HEARD = '        .filter(|(_, r)| !missed(r) && !unanswered(r))'
RESTART = '                if !restarted && (io.now)() + restart <= restart_until {'
REPORT = ('                if let Some(about) = leader.and_then(|l| known_voters(chain).into_iter().find(|v| v.site == l)) {\n'
          '                    (io.report)(about, term).await;\n                }\n'
          '                Err((unanswered_why(chain, true), OVERLOAD_RETRY_MS))')
CONTINUE = '                    (io.wait)(restart).await;\n                    continue;'
RETRY3 = '        "3"\n    } else if e.contains(graftyard_lookup::OVERLOADED) {'
WRITE = '        (true, None) => graftyard_lookup::RESTART_RETRY_FOR,'
MUTANTS = [
    ("main's rule: leaderUnanswered is plain overloaded, so a leader restart sheds", LK, CLASSIFY,
     '        return Answer::Overloaded(ms);', LOOK),
    ("leaderUnanswered counts as a shed beside a decline, so the live leader's read is shed", LK, HEARD,
     '        .filter(|(_, r)| !missed(r))', LOOK),
    ("no wait: a write's unanswered pass is shed at once", LK, RESTART,
     '                if !restarted && (io.now)() + restart <= restart_until.min(0) {', LOOK),
    ("no report after the second unanswered pass", LK, REPORT,
     '                let _ = (leader, term);\n                Err((unanswered_why(chain, true), OVERLOAD_RETRY_MS))', LOOK),
    ("the retry loops: every unanswered pass waits again", LK, CONTINUE,
     '                    (io.wait)(restart).await;\n                    restarted = false;\n                    continue;', LOOK),
    ("a read-class unanswered pass gets a shed's Retry-After 1", API, RETRY3,
     '        "1"\n    } else if e.contains(graftyard_lookup::OVERLOADED) {', EDGET),
    ("a write keeps SHED_RETRY_FOR, under LEADER_RESTART plus a pass", EDGE, WRITE,
     '        (true, None) => graftyard_lookup::SHED_RETRY_FOR,', EDGET),
    ("F165: the restart window is one member call, not a whole pass (5 s), so a slow first pass skips the wait", LK,
     '    Duration::from_millis(PASS_MAX.as_millis() as u64 + LEADER_RESTART.as_millis() as u64);',
     '    Duration::from_millis(FOLLOWER_CALL.as_millis() as u64 + LEADER_RESTART.as_millis() as u64);', LOOK),
]

if __name__ == '__main__':
    run(MUTANTS)
