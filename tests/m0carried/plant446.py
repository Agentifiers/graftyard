#!/usr/bin/env python3
"""F254 pieces 2 to 4 (`crates/api/src/raw.rs`, `workers/edge/src/api.rs`, `crates/git/src/migrations.rs`;
`decisions/DECISIONS.md`, "`import-files`"): an imported attachment is served at `/<owner>/<repo>/files/<sha256>/<name>`
only once 32.59 is enabled and only to a reader the repository's read gate allows, and a REST export writes a file's
bytes only from a copy whose SHA-256 and size are its `BlobRef`'s. Plant 446, one mutant at a time; runs the tests that
should catch each and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant446.py          # every native mutant
    python3 tests/m0carried/plant446.py 0 2      # by number

The read gate is caught only by `tests/importbed/run.sh` (its anonymous `/files/` read of the private repository; it
builds the site and the edge, about 20 minutes): `python3 tests/m0carried/plant446.py 2` runs it, and `BED=1` with no
numbers runs every mutant.

Run on branch `m7-f254-plant` (2026-12-04): 0 and 1 caught natively, 2 of 2; 2 caught by importbed (an anonymous read
of the private repository's `/files/` answered 200 for both attachments, where the check wants 404).
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RAW = 'crates/api/src/raw.rs'
API = 'workers/edge/src/api.rs'
MIG = 'crates/git/src/migrations.rs'
RAW_T = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--lib', 'raw']
MIG_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'migrations']
BED = ['bash', 'tests/importbed/run.sh']

MUTANTS = [
    ("/files/ serves an attachment before 32.59 is enabled", RAW,
     '    if !enabled.contains(&graftyard_git::import::REPO_FORMAT_IMPORT_BLOBS) {\n        return None;\n    }\n',
     '    let _ = enabled;\n', RAW_T),
    ("the export takes a file's bytes from the first bucket without checking them against its BlobRef", MIG,
     '        match store.read(repo, &blob).await {\n',
     '        let (site, b) = store.buckets[0];\n'
     '        let key = crate::key::R2Key::Blob { repo, oid: blob.oid }.to_string();\n'
     '        match b.get(&key).await.map(|g| g.map(|bytes| crate::blob::Fetched { bytes, site })) {\n', MIG_T),
    # Last, so a run with no numbers leaves it out: only the bed catches it.
    ("/files/ skips the read gate, so anyone reads a private repository's attachment", API,
     '    let rd = match read(c, owner, name, who.as_ref()).await? {\n'
     '        Ok(r) => r,\n        Err(x) if x.status == 404 => return Ok(raw::not_found()),\n',
     '    let _ = &who;\n    let rd = match read_as_host(c, owner, name).await? {\n'
     '        Ok(r) => r,\n        Err(x) if x.status == 404 => return Ok(raw::not_found()),\n', BED),
]

if __name__ == '__main__':
    if len(sys.argv) == 1 and not os.environ.get('BED'):
        sys.argv += [str(i) for i in range(len(MUTANTS) - 1)]
    run(MUTANTS)
