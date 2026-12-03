#!/usr/bin/env python3
"""codemode-own-lane: planted bugs in Code Mode (`workers/mcp/src/codemode.rs`, `flow.rs`) and in the `code_mode`
switch (`crates/identity/src/authz.rs`, `SetCodeMode`; `decisions/DECISIONS.md`, "`codemode-own-lane`"). Plants one
mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints CAUGHT, MISSED,
or DID NOT COMPILE. Never run it under `timeout`: a kill leaves the mutant in place. Run from the repository root:

    python3 tests/m0carried/plant340.py          # every mutant
    python3 tests/m0carried/plant340.py 0 3      # by number
"""
import os
import signal
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
CM = 'workers/mcp/src/codemode.rs'
FLOW = 'workers/mcp/src/flow.rs'
AUTHZ = 'crates/identity/src/authz.rs'
MCP = ['cargo', 'test', '-q', '-p', 'graftyard-mcp', '--test', 'wp2a']
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'agents']

MUTANTS = [
    ("/codemode skips the org gate", FLOW,
     '    if let Err((status, error, desc)) = crate::codemode::gate(e, &t).await {',
     '    if let Err((status, error, desc)) = Ok::<(), (u16, &str, &str)>(()) {', MCP),
    ("a user's repositories get Code Mode", CM,
     '        Policy::NotAnOrg => Err((403, "code_mode_off", "Code Mode is only for an organization\'s repositories")),',
     '        Policy::NotAnOrg => Ok(()),', MCP),
    ("the org read is cached for ten minutes", CM,
     'pub const POLICY_TTL_MS: u64 = 60_000;',
     'pub const POLICY_TTL_MS: u64 = 600_000;', MCP),
    ("a Write grant may merge", CM,
     '        ["pulls", n, "merge"] if num(n) => Some("merge needs the write_approve_merge grant"),',
     '        ["pulls", n, "merge"] if num(n) && false => Some("merge needs the write_approve_merge grant"),', MCP),
    ("a Write grant may approve", CM,
     '    let approve = event.as_deref() == Some("APPROVE");',
     '    let approve = event.as_deref() == Some("approve");', MCP),
    ("a Write grant may move an existing ref", CM,
     '        ["git", "refs", ..] if method == "PATCH" => {',
     '        ["git", "refs", ..] if method == "PUT" => {', MCP),
    ("a Read grant may write", CM,
     '        WriteScope::Read => return Some("this grant is read-only".into()),',
     '        WriteScope::Read => {}', MCP),
    ("another repository of the owner passes", CM,
     '    if !tok.repos.iter().any(|g| g.eq_ignore_ascii_case(&full)) {',
     '    if !tok.repos.iter().any(|g| g.split(\'/\').next() == Some(o)) {', MCP),
    ("an unnormalized path passes", CM,
     '    if p.contains("..") || p.contains("//") || p.contains(\'\\\\\') || path.contains(\'#\') {',
     '    if p.contains("//") || p.contains(\'\\\\\') || path.contains(\'#\') {', MCP),
    ("request() skips the trust view", CM,
     '            json!({ "status": status, "body": trusted(v) })',
     '            json!({ "status": status, "body": v })', MCP),
    ("SetCodeMode writes on a user account", AUTHZ,
     '            AuthzOp::SetCodeMode { on } => {\n                org_only(s)?;',
     '            AuthzOp::SetCodeMode { on } => {', ID),
    ("SetCodeMode writes a repeat", AUTHZ,
     '                if s.policy().code_mode == *on {',
     '                if false {', ID),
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
