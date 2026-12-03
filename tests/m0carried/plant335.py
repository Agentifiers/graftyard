#!/usr/bin/env python3
"""AM4-WP1, the conflict predictor (`crates/git/src/predict.rs`, `containers/git/server/predict.go`): each mutant breaks
one rule M0-WP16 measured or the design states, and the named tests must fail. Merging tip against tip, or calling a
side that conflicts with base a conflict, gave false conflicts on linux; ordering by recency before shared paths missed
conflicts at the cap; a paused job must run nothing; a planned-only overlap has nothing for merge-tree to see. Run from
the repository root:

    python3 tests/m0carried/plant335.py          # every mutant
    python3 tests/m0carried/plant335.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

GO = 'containers/git/server/predict.go'
RS = 'crates/git/src/predict.rs'
GO_T = ['sh', '-c', 'cd containers/git/server && go test -count=1 -timeout 60s -run TestPredict$ .']
RS_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'predict']
MUTANTS = [
    ("each other ref is merged with the head's tip, not with the head as the queue lands it on base", GO,
     '_, files, err := predictTree(&m, &mu, rp, env, landedHead, o)',
     '_, files, err := predictTree(&m, &mu, rp, env, req.Head, o)', GO_T),
    ("an other ref that conflicts with base itself is merged anyway, not reported stale", GO,
     '\t\t\tif !lands {\n\t\t\t\tout[i] = predictVerdict{Verdict: "stale"}\n\t\t\t\treturn\n\t\t\t}\n',
     '', GO_T),
    ("a head that conflicts with base is predicted against the other refs on its own tip", GO,
     '\tif conflict != nil {\n\t\t// The head conflicts with base itself',
     '\tif false {\n\t\t// The head conflicts with base itself', GO_T),
    ("a pair waits for a slot past the job's deadline instead of reporting stale", GO,
     '\t\tleft := time.Until(deadline)\n\t\tif left <= 0 {\n\t\t\treturn false\n\t\t}\n',
     '\t\tleft := time.Until(deadline) + time.Hour\n', GO_T),
    ("the order puts the most recent push before the most shared paths", RS,
     '(a.class, std::cmp::Reverse(a.shared), std::cmp::Reverse(a.pushed_at), &a.refname).cmp(&(\n'
     '            b.class,\n            std::cmp::Reverse(b.shared),\n            std::cmp::Reverse(b.pushed_at),',
     '(a.class, std::cmp::Reverse(a.pushed_at), std::cmp::Reverse(a.shared), &a.refname).cmp(&(\n'
     '            b.class,\n            std::cmp::Reverse(b.pushed_at),\n            std::cmp::Reverse(b.shared),', RS_T),
    ("approved, queued, and human-requested pull requests lose their place at the front", RS,
     '(a.class, std::cmp::Reverse(a.shared)', '(b.class, std::cmp::Reverse(a.shared)', RS_T),
    ("a paused job still runs its pairs", RS,
     '} else if paused || run.len() >= PREDICT_PAIRS {', '} else if run.len() >= PREDICT_PAIRS {', RS_T),
    ("a planned-only overlap takes a merge-tree slot", RS,
     '            let v = if !o.pushed {\n                Some(Verdict::PathOverlap)\n            } else if',
     '            let v = if false {\n                Some(Verdict::PathOverlap)\n            } else if', RS_T),
    ("the predictor runs on the network's home, the first warm site", RS,
     '    (second != home).then_some(second)\n', '    (second != home).then_some(home)\n', RS_T),
    ("the predictor never pauses on its own site's leadership", RS,
     '    predictor.is_none_or(|p| p == leader)\n', '    predictor.is_none()\n', RS_T),
]

if __name__ == '__main__':
    run(MUTANTS)
