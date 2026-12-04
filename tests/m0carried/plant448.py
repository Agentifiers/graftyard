#!/usr/bin/env python3
"""F317 (`decisions/OPEN-QUESTIONS.md`): a `*2w` owner's content never reaches its Witness site's bucket.
`PlacementRecord::content_sites` (`crates/types/src/placement.rs`) names the Full sites; the sweeper's fill
(`crates/git/src/sweep.rs`, `decide`'s `committed`), the warm and chain sites (`crates/git/src/shard.rs`,
`chain_buckets`), and `restore apply`'s pack copy (`cli/src/restore.rs`, `copy_pack`) take only those. The edge's push
tee and the site's detach copy read the same `content_sites` and have no native test of their own: their regression is
the residency row's bucket line. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant448.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

TYPES = 'crates/types/src/placement.rs'
SWEEP = 'crates/git/src/sweep.rs'
SHARD = 'crates/git/src/shard.rs'
RESTORE = 'cli/src/restore.rs'
SWEEP_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'a_witness_sites_bucket_is_never_filled']
SHARD_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'shard', 'a_witness_site_is_never']
RESTORE_T = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'packs_are_copied']
MUTANTS = [
    ("a Witness counts as a content site", TYPES,
     '        self.sites.iter().zip(self.name.kinds()).filter(|(_, k)| **k == MemberKind::Full).map(|(s, _)| *s).collect()\n',
     '        self.sites.iter().copied().collect()\n', SHARD_T),
    ("the sweeper fills every bucket of the network, a Witness site's too", SWEEP,
     '            None if content(*site) => {\n',
     '            None if true => {\n', SWEEP_T),
    ("an owner record the sweep could not read fills every bucket", SWEEP,
     '                content = Some(SiteSet::EMPTY);\n',
     '                content = None;\n', SWEEP_T),
    ("chain buckets range over the record's sites, the Witness included", SHARD,
     '    let [a, b] = warm_sites(network, record.home, &record.content_sites());\n    if a == b',
     '    let [a, b] = warm_sites(network, record.home, &record.sites);\n    if a == b', SHARD_T),
    ("restore copies a pack into every site bucket", RESTORE,
     '        .filter(|(s, ..)| content.is_none_or(|c| c.contains(*s)))\n',
     '        .filter(|_| true)\n', RESTORE_T),
]

if __name__ == '__main__':
    run(MUTANTS)
