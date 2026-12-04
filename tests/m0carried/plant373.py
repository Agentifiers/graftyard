#!/usr/bin/env python3
"""M7-WP3, `RateCounter`'s bound dropped (`crates/wire/src/rate.rs`, `Isolate` and `Counter`; `decisions/DECISIONS.md`,
"`rate-counter`"): an isolate that asks its counter only on a key's first request, so a slow answer leaves it admitting
without bound; a counter that adds each flush instead of keeping the larger count, so a resent flush counts twice; an
isolate that ignores the counter's total; one that admits freely while its counter is down; and a 304 that gives back
a count a flush already carried. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant373.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RATE = 'crates/wire/src/rate.rs'
WIRE = ['cargo', 'test', '-q', '-p', 'graftyard-wire', '--lib', 'rate']
MUTANTS = [
    ("an isolate asks its counter only on a key's first request", RATE,
     '        if !down && (!s.answered || s.own - s.acked >= r.flush_units()) {\n',
     '        if !down && !s.answered {\n', WIRE),
    ("a counter adds each flush, so a resent flush counts twice", RATE,
     '            if c.own > *own {\n                *own = c.own;\n',
     '            if c.own > 0 {\n                *own += c.own;\n', WIRE),
    ("an isolate ignores the counter's total", RATE,
     '            s.base = s.base.max(t.total);\n', '            let _ = t;\n', WIRE),
    ("an isolate admits freely while its counter is down", RATE,
     '                s.down_until = now_ms + DOWN_FOR_MS;\n', '                s.down_until = u64::MAX;\n', WIRE),
    ("a 304 gives back a count a flush already carried", RATE,
     '        if s.own > s.sent.max(s.acked) {\n', '        if s.own > 0 {\n', WIRE),
]

if __name__ == '__main__':
    run(MUTANTS)
