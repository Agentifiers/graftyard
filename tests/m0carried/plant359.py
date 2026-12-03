#!/usr/bin/env python3
"""M7-WP12's pager and traffic points (`decisions/DECISIONS.md`, "`pager-from-ae`" and "`logs-sample`"): a page goes
once, oldest first; the query takes only a dataset name and needs a page, not a marker alone; PagerDuty dedups on the
page id and every URL is https; a 5xx counts bad and a 4xx does not; the learner query reads only reads with a region;
and a minute's SLO counts stream once the next minute starts. Plants one mutant at a time, runs `crates/release`'s
`pager` and `traffic` tests, and restores the file byte for byte. Run from the repository root:

    python3 tests/m0carried/plant359.py          # every mutant
    python3 tests/m0carried/plant359.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

PG = 'crates/release/src/pager.rs'
TR = 'crates/release/src/traffic.rs'
TEST = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', '--', 'pager::', 'traffic::']
MUTANTS = [
    ("a page marked sent goes again", PG,
     '        rows.into_iter().filter(|(p, sent)| !sent && !recent.contains(&p.id)).map(|(p, _)| p).collect();',
     '        rows.into_iter().filter(|(p, _)| !recent.contains(&p.id)).map(|(p, _)| p).collect();', TEST),
    ("the newest pages go first when a run is capped", PG,
     '    out.sort_by_key(|p| p.at);', '    out.sort_by_key(|p| std::cmp::Reverse(p.at));', TEST),
    ("a dataset name may carry SQL", PG,
     "    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')",
     '    !name.is_empty()', TEST),
    ("a sent marker alone reads as a page", PG,
     "         HAVING countIf(index1 != '{SENT}') > 0 ORDER BY at LIMIT 200 FORMAT JSON\"",
     "         ORDER BY at LIMIT 200 FORMAT JSON\"", TEST),
    ("PagerDuty opens an incident per send", PG,
     '                    "dedup_key": format!("graftyard-{install}-{}", page.id),',
     '                    "dedup_key": format!("graftyard-{install}-{}", page.at),', TEST),
    ("a plain-http destination is taken", PG,
     '        let https = |u: &str| u.starts_with("https://") && u.len() > "https://".len();',
     '        let https = |u: &str| u.len() > 8;', TEST),
    ("a refusal counts against the SLO", TR,
     '    status >= 500\n', '    status >= 400\n', TEST),
    ("the learner query counts writes", TR,
     "         FROM {dataset} WHERE blob2 = 'read' AND", "         FROM {dataset} WHERE blob2 != '' AND", TEST),
    ("west North America reads as enam", TR,
     '        "NA" if lon < -100.0 => Region::Wnam,', '        "NA" if lon < -200.0 => Region::Wnam,', TEST),
    ("a minute streams before it ends", TR,
     '        let done = if minute > self.minute {', '        let done = if minute >= self.minute {', TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
