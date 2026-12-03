#!/usr/bin/env python3
"""M7-WP12's `graft-ops` schedule and bucket location check (`workers/ops/src/lib.rs`, `jobs` and
`location_mismatch`): the minute trigger runs the pager every minute, the executor on its own minutes, and the daily
jobs once a day; a bucket's location is compared in any case. Plants one mutant at a time, runs `graftyard-ops`'s lib
tests, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant360.py          # every mutant
    python3 tests/m0carried/plant360.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

L = 'workers/ops/src/lib.rs'
TEST = ['cargo', 'test', '-q', '-p', 'graftyard-ops', '--lib']
MUTANTS = [
    ("the executor runs every minute on the minute trigger", L,
     '        exec: !every_minute || minute.is_multiple_of(exec_every),', '        exec: true,', TEST),
    ("an older five-minute trigger skips the executor", L,
     '        exec: !every_minute || minute.is_multiple_of(exec_every),',
     '        exec: minute.is_multiple_of(exec_every),', TEST),
    ("the daily jobs run every minute", L,
     '        daily: minute % (24 * 60) == DAILY_AT_MIN,', '        daily: minute >= DAILY_AT_MIN,', TEST),
    ("a location in upper case is a mismatch", L,
     '    (!got.eq_ignore_ascii_case(want.hint()))', '    (got != want.hint())', TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
