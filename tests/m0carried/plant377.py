#!/usr/bin/env python3
"""M7-WP3, F284's ring guard (`decisions/DECISIONS.md`, "`cell-pointers`", ring calls only on a public route): a site
script's public route serving a non-ring path, either for every site or for a site whose own link is `Binding`, as
graft-m4a's are. The guard has no native test: each mutant runs `tests/ringbed/run.sh` (local workerd, about 12 minutes
with its site build; `PREBUILT` is not passed, since the mutant must be built). Run from the repository root:

    python3 tests/m0carried/plant377.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

LIB = 'workers/site/src/lib.rs'
BED = ['bash', 'tests/ringbed/run.sh']
MUTANTS = [
    ("a public route serves the site script's internal paths", LIB,
     '    if req.url()?.host_str() != Some("site") {\n        return Response::error("not found", 404);\n    }\n',
     '', BED),
    ("only a site whose own link is Https guards its public route", LIB,
     '    if req.url()?.host_str() != Some("site") {\n',
     '    if SiteEnv::read(&env).is_ok_and(|s| s.sites.get(s.id).is_some_and(|me| matches!(me.link,'
     ' graftyard_types::SiteLink::Https { .. })))\n        && req.url()?.host_str() != Some("site")\n    {\n', BED),
]

if __name__ == '__main__':
    run(MUTANTS)
