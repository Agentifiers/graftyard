#!/usr/bin/env python3
"""AM3-WP6's audit fields (`crates/git/src/audit.rs`, `actor`; `crates/git/src/repo.rs`, `Push::decide`): a push
under repository format 32.40 writes `RepoEvent::Audit` with GHES 3.22's `actor_is_agent`, `agent_session_id`,
`actor_is_bot` and `programmatic_access_type`. Each mutant breaks one decisive line: the bot flag from the token's
App instead of the actor, the `X-Graftyard-Agent-Session` bit ignored, the session taken from the token's claim
before `decide` verified it live, a classic PAT mapped to the fine-grained text, an installation token given no
access type, and an `Audit` written for a push that applied nothing. Run from the repository root:

    python3 tests/m0carried/plant322.py          # every mutant
    python3 tests/m0carried/plant322.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

A = 'crates/git/src/audit.rs'
R = 'crates/git/src/repo.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'task_gates', 'audit']
MUTANTS = [
    ("a user-to-server token's App makes its push a bot's", A,
     '        actor_is_bot: matches!(p.actor.actor, Actor::App { .. }),\n',
     '        actor_is_bot: app.is_some(),\n', T),
    ("the X-Graftyard-Agent-Session bit is ignored", A,
     '&p.provenance, mark.session_header);\n', '&p.provenance, false);\n', T),
    ("the session is the token's claim, not the task decide found live", R,
     '                (a.task, d)\n', '                (crate::task::claim(&self.actor).cloned(), d)\n', T),
    ("a classic PAT is written as a fine-grained one", A,
     '            TokenKind::Pat => Some(AccessType::PersonalAccessTokenClassic),\n',
     '            TokenKind::Pat => Some(AccessType::FineGrained),\n', T),
    ("an installation token has no programmatic_access_type", A,
     '        Credential::Stateless(_) => Some(AccessType::ServerToServer),\n',
     '        Credential::Stateless(_) => None,\n', T),
    ("a push that applied no ref still writes Audit", R,
     '            && let Some(i) = events.iter().position(|e| matches!(e, RepoEvent::Refs { .. }))\n',
     '            && let Some(i) = events.iter().position(|e| matches!(e, RepoEvent::Refs { .. })).or(Some(0))\n',
     T),
]

if __name__ == '__main__':
    run(MUTANTS)
