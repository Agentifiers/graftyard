#!/usr/bin/env python3
"""F168, a lapsed shard's timeout (`crates/git/src/shard.rs`, `inactivity`, `LAPSED_KEY`): every writer of a git cache
shard's inactivity timeout (the start each catch-up piece makes, `ShardHost::up`; the object's restart with a running
container, `GitShard::new`; the alarm's renewal, `ShardHost::on_alarm`) set 6 h over a move's 10-minute lapse, so BM-6
left 75 warmed shards on the spare 21+ minutes after their moves. Each now sets `inactivity(mark, last_request)`. The
host's reads of the mark are wiring whose proof is the hosted cell (the spare's running shards 15 minutes after a
BM-6-shaped move). Run from the repository root:

    python3 tests/m0carried/plant299.py          # every mutant
    python3 tests/m0carried/plant299.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

S = 'crates/git/src/shard.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'shard', 'a_lapsed_shard_keeps']
F = '    let lapsing = lapsed.is_some_and(|l| last_request.is_none_or(|r| r.0 < l.0));\n'
MUTANTS = [
    ("every writer sets 6 h, marked or not (F168 as found)", S,
     '    if lapsing { PROMOTE_LAPSE } else { INACTIVITY }\n', '    let _ = lapsing;\n    INACTIVITY\n', T),
    ("a client request in the mark's millisecond does not bring 6 h back", S, F,
     '    let lapsing = lapsed.is_some_and(|l| last_request.is_none_or(|r| r.0 <= l.0));\n', T),
    ("a marked shard lapses even after a client reads it", S, F, '    let lapsing = lapsed.is_some();\n', T),
    ("any client request, even one before the mark, undoes the lapse", S, F,
     '    let lapsing = lapsed.is_some() && last_request.is_none();\n', T),
    ("the lapse and 6 h are swapped", S,
     '    if lapsing { PROMOTE_LAPSE } else { INACTIVITY }\n', '    if lapsing { INACTIVITY } else { PROMOTE_LAPSE }\n', T),
    ("a shard never marked lapses when no client read it", S, F,
     '    let lapsing = lapsed.is_none_or(|l| last_request.is_none_or(|r| r.0 < l.0));\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
