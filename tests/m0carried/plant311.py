#!/usr/bin/env python3
"""AM3-WP3's fork mode (`decisions/DECISIONS.md`, "`fork-mode`"): a fork push under a task claim judges its task, the
policy and the leases on the base's rows (`IdentityDep::Repo`, repository format 32.39), a Graftyard-run create takes
`agents_workspace: Fork` only in 32.39, and a task token may name the fork for `graftyard-workspace` only. Plants one
mutant at a time, runs `crates/git/tests/fork_mode.rs`, and restores the file byte for byte. Run from the repository
root:

    python3 tests/m0carried/plant311.py          # every mutant
    python3 tests/m0carried/plant311.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

R = 'crates/git/src/repo.rs'
T = 'crates/git/src/task.rs'
C = 'crates/git/src/issue_ops/call.rs'
I = 'crates/git/src/issue_ops.rs'
TEST = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'fork_mode']
MUTANTS = [
    ("a fork push decides on the fork's own rows, as before 32.39", R,
     '        let (rows, owner, repo): (&dyn Read, _, _) = match self.base(s, deps)? {',
     '        let (rows, owner, repo): (&dyn Read, _, _) = match None::<(&graftyard_identity::BaseRows, &dyn AuthzRead)> {',
     TEST),
    ("the base's owner is not checked against its settings", R,
     '        let Some(rows) = rows.filter(|r| get_rec::<RepoSettings>(*r, "settings", &[]).map(|x| x.owner) == Some(owner))',
     '        let Some(rows) = rows.filter(|_| true)', TEST),
    ("rows of another repository answer for the base", R,
     '            IdentityDep::Repo(r) if *c == chain && r.repo == base => Some(r),',
     '            IdentityDep::Repo(r) => Some(r),', TEST),
    ("deps does not read the base's chain", R,
     '            for c in [ChainId::Repo(base), ChainId::Authz(owner)] {',
     '            for c in [ChainId::Authz(owner)] {', TEST),
    ("the lease check reads the fork's own rows", R,
     '            (Some(owner), Some(repo)) => Some(crate::lease::LeaseView { core: rows, owner, repo, at: s.at() }),',
     '            (Some(owner), Some(repo)) => Some(crate::lease::LeaseView { core: s.core(), owner, repo, at: s.at() }),',
     TEST),
    ("the task's liveness is read on the fork's rows", R,
     '                    && let Some(row) = crate::task::live_run_task(rows, owner, install, repo, s.at(), a.app, t)',
     '                    && let Some(row) = crate::task::live_run_task(s.core(), owner, install, repo, s.at(), a.app, t)',
     TEST),
    ("32.39 drops base_owner on the wire", R,
     '        let base_owner = if format == REPO_FORMAT_FORK_MODE {\n            Some(AccountId(graftyard_types::DbId(d.u64()? as i64)))',
     '        let base_owner = if format == REPO_FORMAT_FORK_MODE {\n            d.u64()?;\n            None::<AccountId>.or(Some(AccountId(graftyard_types::DbId(0))))',
     TEST),
    ("a fork-mode create is taken in any format", T,
     '            if policy.agents_workspace != graftyard_identity::WorkspaceMode::InRepo && !ctx.fork_mode {',
     '            if policy.agents_workspace != graftyard_identity::WorkspaceMode::InRepo && false {', TEST),
    ("fork mode still needs graftyard-workspace on the base", T,
     '    if !fork {\n        installed(workspace)?;\n    }',
     '    installed(workspace)?;', TEST),
    ("in-repo mode no longer needs graftyard-workspace on the base", T,
     '    if !fork {\n        installed(workspace)?;\n    }',
     '    let _ = (fork, workspace);', TEST),
    ("a 32.39 create reads no install rows", C,
     '            || f == crate::repo::REPO_FORMAT_FORK_MODE\n    }',
     '    }', TEST),
    ("the create's mark ignores the org's mode", I,
     '                let fork = fork_mode && authz_fold(deps, owner).is_some_and(fork_policy);',
     '                let fork = fork_mode;', TEST),
    ("any App may name the fork in a task token", T,
     '    let fork = fork.filter(|_| is_workspace(install, app));',
     '    let fork = fork.filter(|_| true);', TEST),
    ("no App may name the fork in a task token", T,
     '    let fork = fork.filter(|_| is_workspace(install, app));',
     '    let fork = fork.filter(|_| false);', TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
