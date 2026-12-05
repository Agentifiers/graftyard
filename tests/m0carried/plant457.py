#!/usr/bin/env python3
"""F320 and F321 (`decisions/OPEN-QUESTIONS.md`). F320: a network's objects go to its root owner's record's content
sites, never a fork chain's owner's: the sweeper reads the root's record alone (`crates/git/src/sweep.rs`), a
promotion and a shard call stay on the network's Full sites (`crates/git/src/shard.rs`, `promote_sites` and
`shard_site`), and `restore apply` places each pack by its network (`cli/src/restore.rs`, `content_sites`). F321: a
bootstrap member joined with no committed config reads as no group (`crates/lookup/src/lib.rs`, `lookup`); its
end-to-end regression is `tests/f321bed/run.sh`. The edge's push tee and the site's promotion have none of their own:
their regression is the residency row's bucket line. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant457.py          # every mutant
    python3 tests/m0carried/plant457.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

SWEEP = 'crates/git/src/sweep.rs'
SHARD = 'crates/git/src/shard.rs'
RESTORE = 'cli/src/restore.rs'
LOOKUP = 'crates/lookup/src/lib.rs'
SWEEP_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'a_witness_sites_bucket_is_never_filled']
SHARD_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'shard', 'a_promotion_tries']
RESTORE_T = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'packs_are_copied']
LOOKUP_T = ['cargo', 'test', '-q', '-p', 'graftyard-lookup', '--lib', 'a_minority_join_with_no_config_reads_as_no_group']
MUTANTS = [
    ("the sweeper reads the fork chains' owner records too", SWEEP,
     '        match requests.owner_record(&[ChainId::Repo(network.root())]).await {\n',
     '        match requests.owner_record(&marked_chains(network, &views).into_iter().chain([ChainId::Repo(network.root())])'
     '.collect::<Vec<_>>()).await {\n', SWEEP_T),
    ("a promotion tries the leader's site even outside the network's content sites", SHARD,
     '    full.iter().copied().filter(|s| *s == me).chain(',
     '    std::iter::once(me).chain(', SHARD_T),
    ("a shard call goes to any site asked", SHARD,
     '    at.filter(|s| record.content_sites().contains(s)).unwrap_or(record.home)\n',
     '    at.unwrap_or(record.home)\n', SHARD_T),
    ("restore places a pack by the chain that names it", RESTORE,
     'content_sites(p, n.network))? {',
     'content_sites(p, match c { ChainId::Repo(r) => graftyard_types::NetworkId(r.0), _ => n.network }))? {', RESTORE_T),
    ("a bootstrap member with no config is a group", LOOKUP,
     '                    if matches!(step, Step::Bootstrap { .. }) && no_config(&v) {\n',
     '                    if false && no_config(&v) {\n', LOOKUP_T),
]

if __name__ == '__main__':
    run(MUTANTS)
