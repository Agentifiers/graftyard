#!/usr/bin/env python3
"""F195 (`decisions/DECISIONS.md`, "`fork-merge-checks`"): a fork merge appends, in its own entry, the conclusions on the
fork's planned tip of each required check the base chain never recorded, read from the metadata tier's check runs and
statuses (`crates/git/src/merge.rs`, `fork_checks` and `Merge::decide`). F202: a member's `IssueCall` reads a
cross-repository head's `Names` shard (`crates/git/src/issue_ops/call.rs`, `deps`). F201's route has no native test;
its regression is `tests/f201bed/run.sh`. Run from the repository root:

    python3 tests/m0carried/plant325.py          # every mutant
    python3 tests/m0carried/plant325.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

MERGE = 'crates/git/src/merge.rs'
ISSUES = 'crates/git/src/issues.rs'
CALL = 'crates/git/src/issue_ops/call.rs'
FORKCHECKS = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'fork_checks']
MUTANTS = [
    ("a fork merge appends nothing, so a check on the fork's tip is never counted", MERGE,
     '            events.extend(fork_checks(v, meta, &rules, &head)?);\n',
     '            let _ = fork_checks(v, meta, &rules, &head)?;\n', FORKCHECKS),
    ("the appended rows are judged but not written, so the merge's entry carries no `RequiredCheck`", MERGE,
     '        events.push(ev);\n        Ok((events, MergeOut',
     '        let events: SmallVec<[RepoEvent; 4]> = smallvec![ev];\n        Ok((events, MergeOut', FORKCHECKS),
    ("the conclusions are read on the head recorded at open, not the planned tip", MERGE,
     '            events.extend(fork_checks(v, meta, &rules, &head)?);\n',
     '            events.extend(fork_checks(v, meta, &rules, &ph.head_sha)?);\n', FORKCHECKS),
    ("a run's oldest version wins over its re-run", MERGE,
     '            Some((_, old)) if old.superseded_by(&row) => *old = row,\n',
     '            Some((_, old)) if row.superseded_by(old) => *old = row,\n', FORKCHECKS),
    ("a queued or running check counts its last conclusion", MERGE,
     'conclusion: if done { u.conclusion } else { None } },\n',
     'conclusion: u.conclusion.or(Some(crate::issues::CheckConclusion::Success)) },\n', FORKCHECKS),
    ("a failed status counts as a pass", ISSUES,
     '            StatusState::Error | StatusState::Failure => Some(CheckConclusion::Failure),\n',
     '            StatusState::Error | StatusState::Failure => Some(CheckConclusion::Success),\n', FORKCHECKS),
    ("a merge whose metadata tier is loading judges an empty tier", MERGE,
     '    if !meta {\n        return Err(MergeError::Store',
     '    if false {\n        return Err(MergeError::Store', FORKCHECKS),
    ("statuses are never read", MERGE,
     '        if wants(&st.context, None) {\n', '        if wants(&st.context, None) && false {\n', FORKCHECKS),
    # F202.
    ("a member's issue command never reads a fork head's Names shard", CALL,
     '        super::with_head_names(&mut d, &self.op, fold.tiers().repo);\n', '', FORKCHECKS),
]

if __name__ == '__main__':
    run(MUTANTS)
