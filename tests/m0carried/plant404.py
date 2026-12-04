#!/usr/bin/env python3
"""`push-caps` (M7-WP14, `decisions/DECISIONS.md`, "`push-caps`"): planted bugs in the edge's per-account and
per-network push caps (`crates/wire/src/rate.rs`, `PushCaps`, `Leases`, `CapHit`, `Resource::PushBytes`;
`workers/edge/src/lib.rs`, `capped`): a byte window that asks its counter too rarely, leases that never lapse, a
retried hold refused at the cap, a refusal that does not name the pusher, an admission at the cap, and a pushed-bytes
count that misses the body.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant404.py          # every mutant
    python3 tests/m0carried/plant404.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
WIRE = 'crates/wire/src/rate.rs'
ED = 'workers/edge/src/lib.rs'
WIRE_T = (['cargo', 'test', '-q', '-p', 'graftyard-wire', '--lib', 'rate::'], '.')
ED_T = (['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', '--', 'a_streamed_body_counts_its_head_against_the_cap'], '.')

MUTANTS = [
    ("a push byte window asks its counter only after 64 MiB unanswered", WIRE,
     "            Resource::PushBytes => PUSH_FLUSH_BYTES,\n",
     "            Resource::PushBytes => PUSH_FLUSH_BYTES * 64,\n", WIRE_T),
    ("a push lease never lapses", WIRE,
     "        self.live.retain(|_, until| *until > now_ms);\n", "", WIRE_T),
    ("a retried hold is refused once the cap is held", WIRE,
     "        if !self.live.contains_key(id) && self.live.len() >= max as usize {\n",
     "        if self.live.len() >= max as usize {\n", WIRE_T),
    ("the refusal does not name the pusher", WIRE,
     'format!("Pushed by {pusher}. Retry after {retry_s} s, or ask an admin to raise the cap."),',
     'format!("Retry after {retry_s} s, or ask an admin to raise the cap."),', WIRE_T),
    ("a window at its limit admits one more", WIRE,
     "        if used >= limit {\n            return Admit::No(Window { limit, used, reset });\n",
     "        if used > limit {\n            return Admit::No(Window { limit, used, reset });\n", WIRE_T),
    ("the pushed-bytes count stops at the head", ED,
     "        n += c.len() as u64;\n        seen.set(n);\n", "        n += c.len() as u64;\n", ED_T),
]

def main():
    pick = [int(a) for a in sys.argv[1:]] or range(len(MUTANTS))
    caught = 0
    for i in pick:
        name, f, old, new, (cmd, cwd) = MUTANTS[i]
        p = os.path.join(ROOT, f)
        orig = open(p, 'rb').read()
        text = orig.decode()
        if text.count(old) != 1:
            print(f'{i} {name}: anchor found {text.count(old)} times')
            sys.exit(2)
        try:
            open(p, 'w').write(text.replace(old, new))
            r = subprocess.run(cmd, cwd=os.path.join(ROOT, cwd), capture_output=True, text=True, timeout=1800)
            out = r.stdout + r.stderr
            if r.returncode == 0:
                verdict = 'MISSED'
            elif 'error[E' in out or 'could not compile' in out or '[build failed]' in out:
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
