#!/usr/bin/env python3
"""F273 (`decisions/OPEN-QUESTIONS.md`): a fork pull request's head names the fork on REST and GraphQL. The render asks
the directory for the head's repository (`HostedDir::repo`, which records `repos_asked`), the edge reads it into
`HostedDir::repos` (`workers/edge/src/ui.rs`, `read_repos`), and `webhooks::pull_request_simple` renders `head` from
it with `repos::network_repository`. The edge's read has no native test; graft-m4a's next fork row reruns A3 fork.
Run from the repository root:

    python3 tests/m0carried/plant400.py          # every mutant
    python3 tests/m0carried/plant400.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

HOOKS = 'crates/api/src/webhooks.rs'
HOSTED = 'crates/api/src/hosted.rs'
REPOS = 'crates/api/src/repos.rs'
SURFACES = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', 'a_fork_pull_requests_head']
MUTANTS = [
    ("a fork's head renders the base as main did (fh2's draft #2)", HOOKS,
     '    let head_side = if pull.head.repo == r.at.id {\n',
     '    let head_side = if true {\n', SURFACES),
    ("the directory never answers a repository the edge read for a render", HOSTED,
     '            .or_else(|| self.repos.borrow().iter().find(|h| h.0.id == id).map(|h| h.0.clone()));\n',
     '            ;\n', SURFACES),
    ("a repository the directory lacks is never asked for, so the edge never reads it", HOSTED,
     '            if !asked.contains(&id) {\n                asked.push(id);\n',
     '            if false {\n                asked.push(id);\n', SURFACES),
    ("the fork's label names the base's owner", HOOKS,
     '"label": format!("{}:{}", at.owner, branch(b)),',
     '"label": format!("{o}:{}", branch(b)),', SURFACES),
    ("the fork renders `fork: false`", REPOS,
     '    let fork = at.id != root;\n', '    let fork = at.id == root;\n', SURFACES),
    ("the fork's owner reads as a user, not its org", HOSTED,
     '            || self.repos.borrow().iter().any(|(r, org)| *org && r.owner_id == id)\n', '', SURFACES),
    ("the fork does not cross the binding, so the leader's render names a deleted fork", HOSTED,
     '    #[serde(default, skip_serializing_if = "none_read")]\n    pub repos:',
     '    #[serde(skip)]\n    pub repos:', SURFACES),
]

if __name__ == '__main__':
    run(MUTANTS)
