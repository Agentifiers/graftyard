#!/usr/bin/env python3
"""mcp-scope-at-edge: planted bugs in the host's `WriteScope` check (`crates/identity/src/tokens.rs`, `rest_need`,
`graphql_need`, `scope_allows`; `workers/edge/src/lib.rs`, `authenticate`; `decisions/DECISIONS.md`,
"`mcp-scope-at-edge`"). Plants one mutant at a time, runs the tests that guard it, and restores the file byte for
byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Never run it under `timeout`: a kill leaves the mutant in
place. The edge's own call is guarded by the wasm build and `tests/edgeboot/run.sh`, not here. Run from the
repository root:

    python3 tests/m0carried/plant341.py          # every mutant
    python3 tests/m0carried/plant341.py 0 3      # by number
"""
import os
import signal
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
TOK = 'crates/identity/src/tokens.rs'
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'access']
MCP = ['cargo', 'test', '-q', '-p', 'graftyard-mcp', '--test', 'wp2a', 'the_hosts_write_scope']

MUTANTS = [
    ("a Write token may merge over REST", TOK,
     '            (_, ["pulls", _, "reviews", ..] | ["pulls", _, "merge" | "auto-merge"] | ["merges"])',
     '            (_, ["pulls", _, "reviews", ..] | ["pulls", _, "auto-merge"] | ["merges"])', ID),
    ("a Write token may approve over REST", TOK,
     '            (_, ["pulls", _, "reviews", ..] | ["pulls", _, "merge" | "auto-merge"] | ["merges"])',
     '            (_, ["pulls", _, "merge" | "auto-merge"] | ["merges"])', ID),
    ("a Write token may move an existing ref", TOK,
     '            | ("PATCH", ["git", "refs", ..]) => WriteScope::WriteApproveMerge,',
     '            | ("PUT", ["git", "refs", ..]) => WriteScope::WriteApproveMerge,', ID),
    ("a Write token may merge over GraphQL", TOK,
     '            "mergePullRequest"\n            | "enablePullRequestAutoMerge"',
     '            "enablePullRequestAutoMerge"', ID),
    ("a review with no event counts as a comment", TOK,
     '                if !matches!(event, Some("COMMENT" | "REQUEST_CHANGES")) =>',
     '                if event == Some("APPROVE") =>', ID),
    ("a path in another case is judged as unknown, then allowed", TOK,
     "        let p = path.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();",
     "        let p = path.split(['?', '#']).next().unwrap_or_default().to_owned();", ID),
    ("a Read token may write", TOK,
     '        if read {\n            return Some(WriteScope::Read);',
     '        if true {\n            return Some(WriteScope::Read);', ID),
    ("every other route is open to a scoped token", TOK,
     '            _ => return None,\n        };\n        if read {',
     '            _ => return Some(WriteScope::Read),\n        };\n        if read {', ID),
    ("an unparsed GraphQL request passes", TOK,
     '    need.is_some_and(|n| n <= write)',
     '    need.is_none_or(|n| n <= write)', ID),
    ("GraphQL is judged as a REST path", TOK,
     '    let need = if graphql { gql } else { WriteScope::rest_need(method, path) };',
     '    let need = WriteScope::rest_need(method, path);', ID),
    ("GET /user is out of reach, so get_me breaks", TOK,
     '            ["api", "v3", "user"] => return read.then_some(WriteScope::Read),',
     '            ["api", "v3", "user"] => return None,', MCP),
    ("the agents routes are out of reach, so leases break", TOK,
     ' | ["api", "graftyard", "v1", "repos", _, _, tail @ ..] => tail,',
     ' => tail,', MCP),
]

def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    pick = [int(a) for a in sys.argv[1:]] or range(len(MUTANTS))
    caught = 0
    for i in pick:
        name, f, old, new, cmd = MUTANTS[i]
        p = os.path.join(ROOT, f)
        orig = open(p, 'rb').read()
        text = orig.decode()
        if text.count(old) != 1:
            print(f'{i} {name}: anchor found {text.count(old)} times')
            sys.exit(2)
        try:
            open(p, 'w').write(text.replace(old, new))
            r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=1800)
            out = r.stdout + r.stderr
            if r.returncode == 0:
                verdict = 'MISSED'
            elif 'error[E' in out or 'could not compile' in out:
                verdict = 'DID NOT COMPILE'
            else:
                verdict = 'CAUGHT'
                caught += 1
        finally:
            open(p, 'wb').write(orig)
        print(f'{i} {name}: {verdict}', flush=True)
    print(f'{caught} of {len(pick)} caught')
    sys.exit(0 if caught == len(pick) else 1)


if __name__ == '__main__':
    main()
