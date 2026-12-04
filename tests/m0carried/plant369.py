#!/usr/bin/env python3
"""`restore-pages` (`decisions/DECISIONS.md`): `restore apply` posts a chain larger than its page size in pages, each
ending at a row the customer signed in the manifest (`crates/release/src/restore.rs`, `page_end` and `join_rows`), with
entry 1 and the last config row as every page's head; a voter takes a page only when it ends at a signed row and comes
on top of what it holds (`workers/site/src/lifeboat.rs`, `restore_rows` and `page_follows`); a rerun skips the pages
every voter holds and always sends the last (`cli/src/restore.rs`, `page_ends` and `post_chain`).
Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant369.py          # every mutant
    python3 tests/m0carried/plant369.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

C = 'cli/src/restore.rs'
M = 'crates/release/src/restore.rs'
L = 'workers/site/src/lifeboat.rs'
TC = ['cargo', 'test', '-q', '-p', 'graftyard', '--bin', 'graftyard', 'a_large_chain_goes_in_signed_pages']
TM = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'a_manifest_verifies_only']
TL = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'restore_rows_takes_only']
MUTANTS = [
    ("the page ends are outside the signature", M,
     '        out.extend_from_slice(&(self.pages.len() as u32).to_be_bytes());\n        for (c, p) in &self.pages {',
     '        out.extend_from_slice(&0u32.to_be_bytes());\n        for (c, p) in self.pages.iter().take(0) {', TM),
    ("a page may end at any index", M,
     '        p.ends.iter().find(|(i, _)| *i == index).map(|(_, d)| *d)',
     '        p.ends.first().map(|(_, d)| *d)', TM),
    ("a head row is taken unchecked", M,
     '            if self.page_end(chain, Index(*i)) != Some(Digest(sha2::Sha256::digest(row).into())) {\n                return Err(format!("the head\'s row {i}',
     '            if self.page_end(chain, Index(*i)).is_none() && row.is_empty() {\n                return Err(format!("the head\'s row {i}', TM),
    ("a voter takes a page past a gap", L,
     '    if from > held + 1 {', '    if from > held + 2 {', TL),
    ("the config row does not end a page of its own", C,
     '        if at == config && at != n {', '        if at == config && at == n {', TC),
    ("a rerun resends every page", C,
     '        let next = if k == 0 {', '        let next = if k == usize::MAX {', TC),
]

if __name__ == '__main__':
    run(MUTANTS)
