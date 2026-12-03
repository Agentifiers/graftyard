#!/usr/bin/env python3
"""M7-WP11's merge-rule facts (`containers/git/server/rules.go`'s `/rules`, `crates/api/src/hosted.rs`'s merge rows):
an earlier CODEOWNERS line wins over a later one, a line with no owner counts, any key in the keyring verifies a commit
whatever its committer, a later unsigned commit hides behind an earlier signed one, and a merge's rows leave out the
base's rules, so the edge never reads facts. Run from the repository root:

    python3 tests/m0carried/plant355.py          # every mutant
    python3 tests/m0carried/plant355.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RULES_GO = 'containers/git/server/rules.go'
HOSTED = 'crates/api/src/hosted.rs'
GO = ['sh', '-c', 'cd containers/git/server && go test -count=1 -run TestRules ./...']
ROWS = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', '--', 'a_merge_plans_from_its_rows']
MUTANTS = [
    ("the first matching CODEOWNERS line owns a path, so a later, narrower line's owners are skipped", RULES_GO,
     '\t\t\t\tlast[p] = n + 1\n', '\t\t\t\tif last[p] == 0 {\n\t\t\t\t\tlast[p] = n + 1\n\t\t\t\t}\n', GO),
    ("a line with no owner owns its paths, so a path the file disowns needs an owner nobody is", RULES_GO,
     'if seen[n] && len(lines[n-1].owners) > 0 {', 'if seen[n] {', GO),
    ("every committer's keys share one keyring, so one account's key verifies another's commits", RULES_GO,
     'env, err = signerEnv(filepath.Join(tmp, fmt.Sprintf("s%d", len(envs))), email, keys[email])',
     'env, err = signerEnv(filepath.Join(tmp, "s0"), email, keys[email])', GO),
    ("only the first commit is checked, so an unsigned commit after a signed one merges", RULES_GO,
     '\t\tif unsigned != "" {\n\t\t\tcontinue\n\t\t}\n', '\t\tif unsigned != "" || len(committers) > 1 {\n\t\t\tcontinue\n\t\t}\n', GO),
    ("a merge's rows leave out its base's rules, so the edge never asks for the facts the rules read", HOSTED,
     '                        c.extend(row(core, "rule", vec![Val::Int(r.id.0)]));', '                        let _ = r;',
     ROWS),
]

if __name__ == '__main__':
    run(MUTANTS)
