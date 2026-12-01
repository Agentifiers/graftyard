#!/usr/bin/env python3
"""F178 (`decisions/OPEN-QUESTIONS.md`): a clone-cache R2 read that fails is a miss or `chain_late`'s 503, never an
error the edge answers 500 (`crates/git/src/compose.rs`, `clone_lookup` and `chain_or_late`; `workers/edge/src/lib.rs`,
`clone_hit` and `upload_pack`). Each mutant gives one of the four reads (the manifest, the entry, a hit's chain check, a
composed miss's chain check) a wrong answer when it fails, or drops the log line that names it. Run from the
repository root:

    python3 tests/m0carried/plant313.py          # every mutant
    python3 tests/m0carried/plant313.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RS = 'crates/git/src/compose.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'shard', 'a_failed_clone_cache']
MUTANTS = [
    ("a manifest read that fails is Late, so a clone R2 could have served from the shard is refused", RS,
     '            failed(CacheRead::Manifest, e);\n            return Lookup::Miss;\n',
     '            failed(CacheRead::Manifest, e);\n            return Lookup::Late;\n', T),
    ("a manifest read that fails falls to the entry, a second read of the bucket that just failed", RS,
     '            failed(CacheRead::Manifest, e);\n            return Lookup::Miss;\n        }\n',
     '            failed(CacheRead::Manifest, e);\n        }\n', T),
    ("a chain check that fails is a declined chain, which falls to the entry instead of answering Late", RS,
     '        failed(CacheRead::Chain, e);\n        ChainCheck::Late\n',
     '        failed(CacheRead::Chain, e);\n        ChainCheck::Declined\n', T),
    ("an entry read that fails is Late, not a miss the shard answers", RS,
     '            failed(CacheRead::Entry, e);\n            Lookup::Miss\n',
     '            failed(CacheRead::Entry, e);\n            Lookup::Late\n', T),
    ("an entry read that fails is not logged, so the next one does not say which get failed", RS,
     '        Err(e) => {\n            failed(CacheRead::Entry, e);\n            Lookup::Miss\n',
     '        Err(_) => {\n            Lookup::Miss\n', T),
    ("a failed chain check is logged as the manifest's read", RS,
     '        failed(CacheRead::Chain, e);\n', '        failed(CacheRead::Manifest, e);\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
