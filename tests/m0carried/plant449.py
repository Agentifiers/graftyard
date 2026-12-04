#!/usr/bin/env python3
"""F318, design alarms through the pager (`decisions/DECISIONS.md`, "`alarm-pages`"): one page per isolate per key
(`crates/release/src/pager.rs`, `Once`), and the keys and lines of the site's sweep alarms (`crates/git/src/sweep.rs`,
`Alarm::page`), Raft refusals (`workers/site/src/host.rs`, `alarm_page`), fold audit mismatches
(`workers/site/src/fold_audit.rs`) and graft-front's version alarms (`crates/release/src/view.rs`, `front_alarm`). The
call sites are wasm only: wasm clippy and both edgeboots build them, no plant reaches them. Uses plant121's `run`. Run
from the repository root:

    python3 tests/m0carried/plant449.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

PAGER = 'crates/release/src/pager.rs'
VIEW = 'crates/release/src/view.rs'
SWEEP = 'crates/git/src/sweep.rs'
HOST = 'workers/site/src/host.rs'
AUDIT = 'workers/site/src/fold_audit.rs'
REL = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib']
GIT = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'sweep']
SITE = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib']
MUTANTS = [
    ("an isolate pages a key it already paged", PAGER,
     '            if self.0.contains(&key) {\n                continue;\n            }\n',
     '            if false && self.0.contains(&key) {\n                continue;\n            }\n', REL),
    ("at the cap the isolate stops paging instead of forgetting", PAGER,
     '            if self.0.len() >= ONCE_MAX {\n                self.0.clear();\n            }\n',
     '            if self.0.len() >= ONCE_MAX {\n                continue;\n            }\n', REL),
    ("a failed lookup pages", SWEEP,
     '            _ => return None,\n        };\n        Some((key, format!("PAGE site {} sweep',
     '            _ => (format!("sweep {self:?}"), format!("{self:?}")),\n        };\n        Some((key, format!("PAGE site {} sweep', GIT),
    ("a bad copy is keyed without its site, so a second bad copy of the pack stays quiet", SWEEP,
     '(format!("sweep bad {} {id}", at.0),', '(format!("sweep lost {id}"),', GIT),
    ("a refusal is keyed by its entry, so a follower refusing every append pages each time", HOST,
     '            format!("refused {group} {}", site.0),', '            format!("refused {group} {} {}", site.0, refusal.index.0),',
     SITE),
    ("a step-down pages", HOST,
     '        _ => None,\n    }\n}\n\n/// F109: a member alarm that ran',
     '        a => Some((format!("{a:?}"), format!("PAGE {a:?}"))),\n    }\n}\n\n/// F109: a member alarm that ran', SITE),
    ("a fold audit mismatch is keyed by chain alone, so a new index stays quiet", AUDIT,
     '        format!("fold audit {chain} {index}"),', '        format!("fold audit {chain}"),', SITE),
    ("graft-front keys a mismatch without the version that ran", VIEW,
     '            format!("front {script} pin {p} ran {ran_or}"),', '            format!("front {script} pin {p}"),', REL),
    ("graft-front pages an unpinned answer that carried a version", VIEW,
     '        None if ran.is_none() => {', '        None => {', REL),
]

if __name__ == '__main__':
    run(MUTANTS)
