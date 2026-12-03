#!/usr/bin/env python3
"""second-factors: planted bugs in M7-WP10's second factors (`crates/identity/src/factors.rs`, `webauthn.rs`,
`identity.rs`'s `decide` for 0x14.7, `apps.rs`'s `redirect_allowed`; `decisions/DECISIONS.md`, "`second-factors`").
Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Never run it under `timeout`: a kill leaves the mutant in place. The edge's half
(the second step, the OAuth pages, the org requirement and the gate) is `tests/signinbed`'s. Run from the repository
root:

    python3 tests/m0carried/plant348.py          # every mutant
    python3 tests/m0carried/plant348.py 0 3      # by number
"""
import os
import signal
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
FACTORS = 'crates/identity/src/factors.rs'
WEBAUTHN = 'crates/identity/src/webauthn.rs'
IDENTITY = 'crates/identity/src/identity.rs'
APPS = 'crates/identity/src/apps.rs'
INTEG = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'factors']
UNIT = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--lib']

MUTANTS = [
    ("a TOTP step is accepted twice", FACTORS,
     "        if hotp(seed, s) == want && s > last {",
     "        if hotp(seed, s) == want && s >= last {", UNIT + ['a_code_counts_once']),
    ("a spent recovery code is accepted again", FACTORS,
     "            (FactorKind::Recovery { .. }, Spend::Recovery(h)) if r.spent.contains(h) => Some(\"a spent recovery code\"),",
     "            (FactorKind::Recovery { .. }, Spend::Recovery(h)) if r.spent.contains(h) && false => Some(\"a spent recovery code\"),",
     INTEG),
    ("a WebAuthn counter may go backwards", FACTORS,
     "            (FactorKind::WebAuthn { .. }, Spend::Counter(c)) if u64::from(*c) <= r.last => {",
     "            (FactorKind::WebAuthn { .. }, Spend::Counter(c)) if u64::from(*c) < r.last => {", INTEG),
    ("a password signs in past a factor", IDENTITY,
     "                if *method == SignInMethod::Password && f.factors().enabled() {",
     "                if *method == SignInMethod::Password && f.factors().enabled() && false {", INTEG),
    ("UseFactor needs no attempt", IDENTITY,
     "            if !rows.attempts.contains_key(attempt) {\n                return Err(IdentityErr::NoFactor);",
     "            if false {\n                return Err(IdentityErr::NoFactor);", INTEG),
    ("a factor change needs no proof", IDENTITY,
     "        None if rows.enabled() => Err(IdentityErr::NeedFactor),",
     "        None if false => Err(IdentityErr::NeedFactor),", INTEG),
    ("the sole admin drops the last factor", IDENTITY,
     "                    if crate::sole_admin_of_requiring(a, account) {",
     "                    if crate::sole_admin_of_requiring(a, account) && false {", INTEG),
    ("an assertion's signature is not checked", WEBAUTHN,
     "    key.verify(&signed, &sig).map_err(|_| \"the signature does not verify\")?;",
     "    let _ = key.verify(&signed, &sig);", UNIT + ['webauthn']),
    ("an assertion for another origin passes", WEBAUTHN,
     "    if v[\"origin\"].as_str() != Some(e.origin) {",
     "    if v[\"origin\"].as_str().is_none() {", UNIT + ['webauthn']),
    ("a redirect to another host passes", APPS,
     "            && c.host == r.host\n",
     "            && (c.host == r.host || true)\n", UNIT + ['redirect']),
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
