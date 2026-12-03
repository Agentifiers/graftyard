#!/usr/bin/env python3
"""M7-WP12's bucket readiness probe (`decisions/DECISIONS.md`, "`bucket-probe`"): a verdict flips only after
`PROBE_STRIKES` rounds in a row, a stale red reads ready, a red bucket leaves placement only while the rest span two
regions, and a round fails on a refused put or a wrong read. Plants one mutant at a time, runs
`crates/git/src/probe.rs`'s tests, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant358.py          # every mutant
    python3 tests/m0carried/plant358.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

P = 'crates/git/src/probe.rs'
TEST = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'probe::']
MUTANTS = [
    ("one failed round flips the verdict", P,
     '        if streak >= PROBE_STRIKES {', '        if streak >= 1 {', TEST),
    ("a success between failures does not reset the count", P,
     '            return Readiness { failed: self.failed, streak: 0, at: now, since: self.since, why };',
     '            return Readiness { failed: self.failed, streak: self.streak, at: now, since: self.since, why };', TEST),
    ("a stale red verdict still reads red", P,
     '        self.failed && now.saturating_sub(self.at) <= PROBE_STALE_MS',
     '        self.failed', TEST),
    ("a red bucket always leaves placement", P,
     '    if meets(sites, &ready, copies) { ready } else { placement.to_vec() }',
     '    ready', TEST),
    ("two buckets in one region count as two regions", P,
     '    regions.dedup();\n', '\n', TEST),
    ("a read of other bytes passes the round", P,
     '        Some(b) if b == body => Ok(()),', '        Some(_) => Ok(()),', TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
