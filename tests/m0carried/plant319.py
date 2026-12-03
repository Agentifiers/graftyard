#!/usr/bin/env python3
"""AM3-WP6, GraphQL agent assignment (`crates/api/src/gql.rs`, `suggested_actors`, `assignable_users`,
`assignable_bot`; `crates/api/src/graphql.rs`, `replaceActorsForAssignable` and `agent_assignment`): the bot listed
where `decide` would drop it, a reader listed as assignable, a replacement that only adds, and an `agentAssignment`
that half applies or assigns no agent. Run from the repository root:

    python3 tests/m0carried/plant319.py          # every mutant
    python3 tests/m0carried/plant319.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

G = 'crates/api/src/gql.rs'
P = 'crates/api/src/graphql.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', '--', 'suggested_actors', 'replace_actors']
MUTANTS = [
    ("the bot is listed without graftyard-workspace installed in-repo", G,
     '    graftyard_git::task::assignable_bot(install, owner, r.at.id)\n',
     '    graftyard_git::task::run_apps(install, owner, r.at.id, true).map(|(app, _)| app)\n', T),
    ("a reader is listed as assignable", G,
     '        graftyard_identity::permission(&p, &folds, &access) >= Some(RepoPermission::Write)\n',
     '        graftyard_identity::permission(&p, &folds, &access) >= Some(RepoPermission::Read)\n', T),
    ("replaceActorsForAssignable only adds, so the old assignees stay", P,
     '            let remove = r.assignees_of(n).into_iter().filter(|a| !want.contains(a)).collect();\n',
     '            let remove = SmallVec::new();\n', T),
    ("agentAssignment.customInstructions is accepted and silently dropped", P,
     '    if given("customInstructions").is_some_and(|v| v.as_str() != Some("")) {\n',
     '    if given("customInstructions").is_some_and(|_| false) {\n', T),
    ("agentAssignment.baseRef off the default branch is accepted", P,
     '    if given("baseRef").is_some_and(|v| !on_default(v)) {\n',
     '    if given("baseRef").is_some_and(|v| !on_default(v) && v.is_null()) {\n', T),
    ("an agentAssignment that assigns no agent is accepted", P,
     '        Some(app) if who.contains(&app.bot()) => Ok(()),\n', '        Some(_) => Ok(()),\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
