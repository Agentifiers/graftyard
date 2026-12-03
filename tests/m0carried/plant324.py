#!/usr/bin/env python3
"""AM3-WP2a head 5 (`build/BUILD-PLAN.md`, AM3-WP2a; `decisions/DECISIONS.md`, "`fork-merge-head`"): the fork merge's
fresh fork head (`crates/git/src/merge.rs`, `MergeRequest::at_tip` and `Merge::decide`; REST's `sha` in
`crates/api/src/rest.rs`, `plan_rest_merge`), the shard's `x-graft-cursor` naming the call's own chain
(`workers/site/src/shard.rs`, `cursor_at`), `/ui/resolve` on a fork (`containers/git/server/ui.go`), the lifeboat's
fork chains, and F159's re-join (`crates/git/src/catchup.rs`, `join`). Run from the repository root:

    python3 tests/m0carried/plant324.py          # every mutant
    python3 tests/m0carried/plant324.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

MERGE = 'crates/git/src/merge.rs'
REST = 'crates/api/src/rest.rs'
SITESHARD = 'workers/site/src/shard.rs'
UIGO = 'containers/git/server/ui.go'
FORKMERGE = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'merge_queue', 'merge']
RESTSHA = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', 'a_fork_heads_rest_merge']
CURSOR = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'a_forks_cursor_header']
RESOLVE = ['go', '-C', 'containers/git/server', 'test', '-count=1', '-run', 'TestUIResolve', '.']
LBGIT = 'lifeboat/src/git.rs'
LBWORKER = 'workers/lifeboat/src/git.rs'
CATCHUP = 'crates/git/src/catchup.rs'
MAINGO = 'containers/git/server/main.go'
LBTESTS = ['cargo', 'test', '-q', '-p', 'graftyard-lifeboat', '--test', 'git']
LBWTESTS = ['cargo', 'test', '-q', '-p', 'graftyard-lifeboat-worker', '--lib']
F159 = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'catchup', 'a_fork']
PREFIX = ['go', '-C', 'containers/git/server', 'test', '-count=1', '-run', 'TestForkNamespaces', '.']
MUTANTS = [
    ("a fork merge lands the head the base chain recorded at open", MERGE,
     '        let head = if ph.head.repo == v.repo() { ph.head_sha } else { self.plan.head };\n',
     '        let head = ph.head_sha;\n', FORKMERGE),
    ("every merge trusts the plan's head, so a same-repository push after the plan is merged", MERGE,
     '        let head = if ph.head.repo == v.repo() { ph.head_sha } else { self.plan.head };\n',
     '        let head = self.plan.head;\n', FORKMERGE),
    ("a merge request never names its fork", MERGE,
     '    let fork = (ph.head.repo != repo).then(|| ph.head.clone());\n', '    let fork = None;\n', FORKMERGE),
    ("a fork head's request keeps the head recorded at open", MERGE,
     '            self.head = tip.ok_or(MergeError::HeadModified)?;\n',
     '            let _ = tip.ok_or(MergeError::HeadModified)?;\n', FORKMERGE),
    ("a fork head's `sha` is not checked against its fresh tip", MERGE,
     '            if sha.is_some_and(|s| s != self.head) {\n', '            if sha.is_some_and(|_| false) {\n',
     FORKMERGE),
    ("a same-repository request is moved to the tip as a fork's is", MERGE,
     '        if self.fork.is_some() {\n            self.head = tip', '        if true {\n            self.head = tip',
     FORKMERGE),
    ("REST checks a fork head's `sha` against the head recorded at open", REST,
     '    if req.fork.is_none() && sha.is_some_and(|s| s != req.head) {\n',
     '    if sha.is_some_and(|s| s != req.head) {\n', RESTSHA),
    ("REST checks no `sha` at all", REST,
     '    if req.fork.is_none() && sha.is_some_and(|s| s != req.head) {\n', '    if false {\n', RESTSHA),
    ("x-graft-cursor reads the first chain's index for every call", SITESHARD,
     '    CURSORS.with(|m| m.borrow().get(key).map(|cs| cs.iter().find(|(c, _)| *c == chain).map_or(0, |(_, i)| *i)))\n',
     '    let _ = chain;\n    CURSORS.with(|m| m.borrow().get(key).map(|cs| cs.first().map_or(0, |(_, i)| *i)))\n',
     CURSOR),
    ("a fork's resolve reads the root's branches", UIGO,
     '\t\tns = "refs/namespaces/" + refns + "/"\n', '\t\tns = ""\n', RESOLVE),
    ("a fork's resolve finds the fork's branch but reads the root's commit", UIGO,
     '\t\t\tkind, sha = "branch", commitOf(rp, ns+"refs/heads/"+prefix)\n',
     '\t\t\tkind, sha = "branch", commitOf(rp, "refs/heads/"+prefix)\n', RESOLVE),
    ("a fork's default branch is the root's HEAD", UIGO,
     '\tif head, err := git(rp, nil, nil, "symbolic-ref", "-q", ns+"HEAD"); err == nil {\n',
     '\tif head, err := git(rp, nil, nil, "symbolic-ref", "-q", "HEAD"); err == nil {\n', RESOLVE),
    # The lifeboat's fork chains.
    ("a lifeboat turn catches up the root chain alone", LBGIT,
     '        std::iter::once(chain_of(network)).chain(self.forks.keys().map(|r| ChainId::Repo(*r))).collect()\n',
     '        vec![chain_of(network)]\n', LBTESTS),
    ("a lifeboat fork's fetch is served from the root's refs", LBGIT,
     '        Some(f) => RefView::Fork(f),\n', '        Some(_) => RefView::Root,\n', LBTESTS),
    ("a lifeboat root's fetch lists its forks' namespaces", LBGIT,
     '        None => RefView::RootBeside(forks.to_vec()),\n', '        None => RefView::Root,\n', LBTESTS),
    ("a lifeboat fork is judged on its root's index", LBGIT,
     '                Some(fork) => match forks.get(&fork) {\n                    Some(at) => *at,\n',
     '                Some(fork) => match forks.get(&fork) {\n                    Some(_) => *root_at,\n', LBTESTS),
    ("a lifeboat network whose fork chain moved is not due", LBGIT,
     '                        || h.forks.iter().any(|(f, at)| g.forks.get(f).is_none_or(|s| s < at)))\n',
     '                        || h.forks.iter().any(|(f, at)| g.forks.get(f).is_none_or(|s| s < at) && false))\n',
     LBTESTS),
    ("a root-only lifeboat Net serializes an empty forks map", LBGIT,
     '    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]\n    pub forks: BTreeMap<RepoId, Index>,\n}\n',
     '    #[serde(default)]\n    pub forks: BTreeMap<RepoId, Index>,\n}\n', LBTESTS),
    ("the lifeboat catches up a halted fork's chain", LBWORKER,
     '        } else if !st.puller.halted.contains(c) && !st.puller.gone.contains(c) {\n',
     '        } else {\n', LBWTESTS),
    # F159: a fork's re-join deletes what its pages no longer list.
    ("a fork's re-join keeps a branch deleted while the disk lagged its archive", CATCHUP,
     '            stale.remove(n);\n        }\n', '            stale.remove(n);\n        }\n        stale.clear();\n', F159),
    ("a fork's re-join deletes every ref its namespace held", CATCHUP,
     '        for (n, _) in &refs {\n            stale.remove(n);\n        }\n', '', F159),
    ("GET /refs ignores prefix=", MAINGO,
     '\t\t\tif strings.HasPrefix(ref, prefix) {\n', '\t\t\tif true {\n', PREFIX),
]

if __name__ == '__main__':
    run(MUTANTS)
