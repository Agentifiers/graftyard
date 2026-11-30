#!/usr/bin/env python3
"""F174's write probe (`decisions/OPEN-QUESTIONS.md`, F174): a member logs a storage write it awaited for SLOW_WRITE_MS
or more (`slow_write_line` in workers/site/src/host.rs), the flush's `sync()` and `arm_in`'s `set_alarm`, so d2 names
the write that held the leader's output gate. Plants one mutant at a time, runs the site's lib tests, and restores the
file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant310.py          # every mutant
    python3 tests/m0carried/plant310.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

H = 'workers/site/src/host.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'a_member_alarm_line_names_its_group']
MUTANTS = [
    ("a write of exactly the bound is not logged", H,
     '    (ms >= SLOW_WRITE_MS).then(', '    (ms > SLOW_WRITE_MS).then(', T),
    ("every write is logged, a quick one too", H,
     '    (ms >= SLOW_WRITE_MS).then(', '    (ms >= 0).then(', T),
    ("the line drops the write's ms", H,
     '{what} slow: {ms}ms; {detail}', '{what} slow; {detail}', T),
    ("the line does not name its group", H,
     'format!("member {do_name} {do_id} {what} slow', 'format!("member {do_id} {what} slow', T),
]

if __name__ == '__main__':
    run(MUTANTS)
