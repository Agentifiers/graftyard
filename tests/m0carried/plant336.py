#!/usr/bin/env python3
"""AM4-WP2, the insights consumer's rows (`crates/git/src/insights.rs`, `crates/git/src/issue_ops.rs`,
`crates/git/src/taskbox.rs`): each mutant breaks one rule LF-14, LF-15, LF-16 or F146 states, and the named tests must
fail. A row for a moved head, a second entry for an unchanged result, a job from anything but the entry that wrote the
row, another App's row, a cluster named by its highest number, a stale `overlap:` label left on, a check run the
controller cannot map to its task, and a verdict delivered twice. Run from the repository root:

    python3 tests/m0carried/plant336.py          # every mutant
    python3 tests/m0carried/plant336.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

INS = 'crates/git/src/insights.rs'
OPS = 'crates/git/src/issue_ops.rs'
TB = 'crates/git/src/taskbox.rs'
INS_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'insights']
TB_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'taskbox']
MUTANTS = [
    ("a row for a head that is no longer the ref's tip is written (LF-14's 409)", INS,
     '    if v.ref_value(&r.refname) != Some(r.head) {\n        return Err(IssueErr::HeadMoved);',
     '    if v.ref_value(&r.refname).is_none() {\n        return Err(IssueErr::HeadMoved);', INS_T),
    ("an unchanged result commits a second entry (LF-14's repeat)", INS,
     '    if old.as_ref() == Some(&row) {\n        return Ok((SmallVec::new(), IssueOut::Done));',
     '    if false {\n        return Ok((SmallVec::new(), IssueOut::Done));', INS_T),
    ("a check run goes out again for an unchanged check on the same head", INS,
     '        let same = old.as_ref().is_some_and(|o| o.head == row.head && o.checks[i] == row.checks[i]);',
     '        let same = old.as_ref().is_some_and(|o| o.head == row.head && o.checks[i] == row.checks[i] && false);',
     INS_T),
    ("an entry that writes a PathSet row gives no job (LF-15)", INS,
     '            RepoEvent::PathSet(p) => push(&p.refname, Some(p.head)),\n',
     '            RepoEvent::PathSet(_) => {}\n', INS_T),
    ("a closed pull request's ref gets no delete job, so its row and labels never move", INS,
     '                {\n                    push(&ph.head.branch, None)\n                }',
     '                {\n                    let _ = ph;\n                }', INS_T),
    ("any App's installation commits a row, not only the install's graftyard-insights", OPS,
     '                if !ours {\n                    return Err(IssueErr::Forbidden);\n                }\n                crate::insights::decide',
     '                if !ours && false {\n                    return Err(IssueErr::Forbidden);\n                }\n                crate::insights::decide',
     INS_T),
    ("a cluster is named by its highest pull request number (LF-16)", INS,
     '            *l = (*l).min(pr);', '            *l = (*l).max(pr);', INS_T),
    ("an `overlap:` label the row no longer names stays on (LF-16)", INS,
     "named(id).is_some_and(|s| s.starts_with(OVERLAP_LABEL) && !want.iter().any(|w| w.to_lowercase() == s))",
     "named(id).is_some_and(|s| s.starts_with(OVERLAP_LABEL) && false)", INS_T),
    ("a check run carries no external_id, so graft-controller cannot find its task (F146)", INS,
     '            external_id: Some(row.refname.display().into()),', '            external_id: None,', INS_T),
    ("the same check on the same head reaches the running harness twice (F146)", TB,
     '        if self.task.state.is_final() || self.verdicts.iter().any(|w| w.name == v.name && w.head_sha == v.head_sha) {',
     '        if self.task.state.is_final() {', TB_T),
    ("a delivery from a check other than graftyard-insights' two is passed to the harness (F146)", TB,
     '    if ![crate::insights::CHECK_OVERLAP, crate::insights::CHECK_PROVENANCE].contains(&name) {\n        return None;\n    }',
     '    let _ = name;', TB_T),
]

if __name__ == '__main__':
    run(MUTANTS)
