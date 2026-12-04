#!/usr/bin/env python3
"""`restore-packs` (`decisions/DECISIONS.md`): `restore apply` copies each pack the restored rows name from the vault
into the site buckets only as the row's `PackRef` names it, marks it only where two regions hold it, and holds every
chain it could not place (`cli/src/restore.rs`, `copy_pack`); the hold is under the customer's signature
(`crates/release/src/restore.rs`) and a voter's hold is set only on its first rows (`workers/site/src/lifeboat.rs`,
`restore_hold`); the put signs its payload's SHA-256 (`lifeboat/src/feed.rs`).
Run from the repository root:

    python3 tests/m0carried/plant391.py          # every mutant
    python3 tests/m0carried/plant391.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

C = 'cli/src/restore.rs'
M = 'crates/release/src/restore.rs'
L = 'workers/site/src/lifeboat.rs'
F = 'lifeboat/src/feed.rs'
TC = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'packs_are_copied']
TM = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'a_manifest_verifies_only']
TL = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'a_restore_hold_is_set']
TF = ['cargo', 'test', '-q', '-p', 'graftyard-lifeboat', '--lib', 'a_put_signs_its_payload']
MUTANTS = [
    ("vault bytes that are not the row's PackRef are copied", C,
     '    if body.len() as u64 != n.bytes || Digest(Sha256::digest(&body).into()) != n.checksum {',
     '    if body.len() as u64 != n.bytes {', TC),
    ("a pack one region holds counts as placed", C,
     '    let sites = match durable_sites(&results, Copies::TwoRegions) {',
     '    let sites = match durable_sites(&results, Copies::Solo) {', TC),
    ("the marker names the chain's last row, not the row that names the pack", C,
     '    let m = Marker { chain, index: n.index, checksum: n.checksum, bytes: n.bytes };',
     '    let m = Marker { chain, index: Index(n.index.0 + 1), checksum: n.checksum, bytes: n.bytes };', TC),
    ("the held list is outside the signature", M,
     '        out.extend_from_slice(&(self.held.len() as u32).to_be_bytes());\n        for c in &self.held {',
     '        out.extend_from_slice(&0u32.to_be_bytes());\n        for c in self.held.iter().take(0) {', TM),
    ("a replayed held manifest holds a chain a later one opened", L,
     '        (true, false) => None,', '        (true, false) => Some(true),', TL),
    ("the put does not sign its payload's SHA-256", F,
     '        self.sign("PUT", Some(key), &[], headers, body_sha256, now_ms)',
     '        self.sign("PUT", Some(key), &[], headers, EMPTY_SHA256, now_ms)', TF),
]

if __name__ == '__main__':
    run(MUTANTS)
