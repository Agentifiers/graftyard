#!/usr/bin/env python3
"""AM3-WP3's hosted fork mode (`decisions/DECISIONS.md`, "`fork-mode-hosted`"): a hosted `createPullRequest` whose head
is a fork, by `headRepositoryId` or gh's `owner:branch`, plans that fork's repository and tip (`HostedDir::heads`); a
Graftyard-run task's own App holds its Shared lease on the base without push while the task is live
(`LeaseView::task_app`); and the `graftyard_task` delivery names the org's `agents_workspace` (`delivery_mode`). Plants
one mutant at a time, runs the tests that cover it, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant329.py          # every mutant
    python3 tests/m0carried/plant329.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

G = 'crates/api/src/graphql.rs'
H = 'crates/api/src/hosted.rs'
L = 'crates/git/src/lease.rs'
W = 'crates/api/src/webhooks.rs'
C = 'crates/git/src/controller.rs'
SURF = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', 'a_hosted_fork_head']
FORK = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'fork_mode', 'without_push']
TASK = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'task_api', 'the_graftyard_task_payload']
MUTANTS = [
    ("a fork head's tip is never read, as on main", H,
     '        self.heads.iter().find(|h| h.0.id == repo && h.1 == *name).map(|h| h.2)\n',
     '        let _ = (repo, name);\n        None\n', SURF),
    ("headRepositoryId resolves only the home repository, as on main", H,
     '            .or_else(|| self.heads.iter().find(|h| h.0.id == id).map(|h| h.0.clone()))\n', '', SURF),
    ("gh's owner:branch is read as one branch of the base", H,
     '        self.heads.iter().find(|h| h.0.owner.eq_ignore_ascii_case(login)).map(|h| h.0.clone())\n',
     '        let _ = login;\n        None\n', SURF),
    ("the addressed repository is read as a fork head", G,
     '        return (repo != home).then(|| ForkHead::Id { repo, branch: head.to_owned() });\n',
     '        let _ = home;\n        return Some(ForkHead::Id { repo, branch: head.to_owned() });\n', SURF),
    ("the task's App takes the lease without push, as on main", L,
     '            if !ctx.push && !(n.mode == LeaseMode::Shared && v.task_app(actor, session.as_ref())) {\n',
     '            if !ctx.push {\n', FORK),
    ("the task's App takes an Exclusive lease without push", L,
     '            if !ctx.push && !(n.mode == LeaseMode::Shared && v.task_app(actor, session.as_ref())) {\n',
     '            if !ctx.push && !v.task_app(actor, session.as_ref()) {\n', FORK),
    ("the task's Shared lease does not hold without push", L,
     '        let task_app = l.mode == LeaseMode::Shared && self.task_app(l.holder.actor, l.holder.session.as_ref());\n',
     '        let task_app = false;\n', FORK),
    ("a final task's App still holds its lease", L,
     '                && t.installation == installation\n'
     '                && crate::task::effective(&t, self.owner, self.repo, self.at).is_live()\n',
     '                && t.installation == installation\n', FORK),
    ("any App with the task's claim holds the lease", L,
     '                && t.app == app\n                && t.installation == installation\n', '', FORK),
    ("the delivery names no mode", W,
     '            if let Some(w) = r.dir.workspace() {\n', '            if let Some(w) = None::<graftyard_identity::WorkspaceMode> {\n',
     TASK),
    ("the site's directory reads no mode", H,
     '        self.authz.as_ref().map(|a| a.policy().agents_workspace)\n', '        None\n', TASK),
    ("the controller reads in_repo as fork", C,
     '        "in_repo" => Some(WorkspaceMode::InRepo),\n', '        "in_repo" => Some(WorkspaceMode::Fork),\n', TASK),
]

if __name__ == '__main__':
    run(MUTANTS)
