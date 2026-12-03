#!/usr/bin/env python3
"""AM3-WP6, the agent media type's `graftyard_agent` on a pull request and `graftyard_provenance` on a commit
(`crates/api/src/trust.rs`, `agent_field` and `with_provenance`; `crates/api/src/narrow.rs`, the member's recording of
a commit read). A commit's field must come from the member's narrow `provenance` rows, which whole tiers leave out.
Run from the repository root:

    python3 tests/m0carried/plant323.py          # every mutant
    python3 tests/m0carried/plant323.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

TR = 'crates/api/src/trust.rs'
NA = 'crates/api/src/narrow.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'coordination', 'provenance_maps_squash']
MUTANTS = [
    ("the member does not record the commit's provenance rows", NA,
     '                    crate::overlaps::provenance_json(&r, sha, None);\n',
     '                    let _ = sha;\n', T),
    ("the member records provenance rows for a plain commit read too", NA,
     '                if let Some(sha) = crate::rest::resolve(&r, reference)\n                    && *agent\n',
     '                if let Some(sha) = crate::rest::resolve(&r, reference)\n                    && (*agent || true)\n',
     T),
    ("graftyard_agent names the session's App wrongly", TR,
     '        "app_id": m.app.0.0,\n', '        "app_id": m.repo.0.0,\n', T),
    ("graftyard_agent leaves the session out", TR,
     '        "session": m.session.map(|s| s.text()),\n', '        "session": Value::Null,\n', T),
    ("the provenance body keeps the blame fields", TR,
     '            o.remove("lines");\n', '', T),
    ("graftyard_agent goes on every resource, not only pull requests", TR,
     '        if kind == Resource::PullRequest\n            && let Some(n)',
     '        if kind != Resource::PullRequest\n            && let Some(n)', T),
]

if __name__ == '__main__':
    run(MUTANTS)
