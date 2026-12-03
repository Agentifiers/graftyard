#!/usr/bin/env python3
"""M7-WP3, the ring link's checks dropped (`crates/release/src/ring.rs`; `decisions/DECISIONS.md`,
"`ring-key-switch`"): a call verified whatever `Keys.ring` lists, a time outside the skew accepted, a body or a target
host left out of the signed message, and a site table that names a key `Keys` does not list for it let through. Uses
plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant374.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RING = 'crates/release/src/ring.rs'
REL = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'ring::']
MUTANTS = [
    ("a key Keys.ring does not list is accepted", RING,
     '    if !listed(&key) {\n', '    if !listed(&key) && false {\n', REL),
    ("a time outside the skew is accepted", RING,
     '    if at.0.abs_diff(now.0) > SKEW_MS {\n', '    if at.0.abs_diff(now.0) > 10 * SKEW_MS {\n', REL),
    ("the body is not signed", RING,
     '    let digest: [u8; 32] = Sha256::digest(body).into();\n',
     '    let digest: [u8; 32] = Sha256::digest(&body[..0]).into();\n', REL),
    ("the target host is not signed", RING,
     '[&key.0[..], host.as_bytes(), &at.0.to_be_bytes()', '[&key.0[..], &host.as_bytes()[..0], &at.0.to_be_bytes()',
     REL),
    ("a site may switch to a key Keys.ring lists for another site", RING,
     '    keys.ring.iter().filter(|(s, _)| *s == site).map(|(_, k)| *k).collect()\n',
     '    keys.ring.iter().map(|(_, k)| *k).collect()\n', REL),
]

if __name__ == '__main__':
    run(MUTANTS)
