#!/usr/bin/env python3
"""F319 (`decisions/OPEN-QUESTIONS.md`, the lead's ruling (b)): a fork-mode box starts no Sandbox until its workspace
token is minted. A 503 with `retry-after` waits that long, counts no try, and past `TOKEN_WAIT` (2 minutes) from the
box's store fails the task with the base's reason (`crates/git/src/taskbox.rs`, `TaskBox::first_start`,
`TokenAnswer::of`, `TOKEN_WAIT`). Plants one mutant at a time, runs the test that guards it, and restores the file byte
for byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant452.py          # every mutant
    python3 tests/m0carried/plant452.py 0        # by number

Mutant 0 starts the Sandbox on a 503 as main did (fh7's bug); 1 counts the wait as a failed try; 2 waits a HEARTBEAT,
not `retry-after`; 3 and 4 move the bound; 5 never fails the task past it; 6 counts the bound from the first 503, not
the store; 7 reads a 503 without `retry-after` as a wait.
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
TB = 'crates/git/src/taskbox.rs'
T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'taskbox',
      'a_fork_mode_box_starts_its_first_sandbox_only_after_its_workspace_token_is_minted'], '.')
WAIT = "                    return Ok(FirstStart::Wait(retry_after));\n"

MUTANTS = [
    ("a 503 starts the Sandbox anyway", TB,
     WAIT, "                    return self.start(version, now).map(FirstStart::Started);\n", T),
    ("a 503 counts a failed try", TB,
     WAIT, "                    self.unstarted(&why);\n                    return Ok(FirstStart::Wait(retry_after));\n", T),
    ("the wait is a HEARTBEAT, not retry-after", TB,
     WAIT, "                    return Ok(FirstStart::Wait(HEARTBEAT));\n", T),
    ("the bound is 60 s", TB,
     "pub const TOKEN_WAIT: Duration = Duration::from_secs(120);\n",
     "pub const TOKEN_WAIT: Duration = Duration::from_secs(60);\n", T),
    ("the bound holds at 120 s", TB,
     "                if now.saturating_sub(since) < TOKEN_WAIT.as_millis() as u64 {\n",
     "                if now.saturating_sub(since) <= TOKEN_WAIT.as_millis() as u64 {\n", T),
    ("no bound: a 503 waits for ever", TB,
     "                if now.saturating_sub(since) < TOKEN_WAIT.as_millis() as u64 {\n",
     "                if true || now.saturating_sub(since) < TOKEN_WAIT.as_millis() as u64 {\n", T),
    ("the bound counts from the first 503, not the store", TB,
     "        b.stored = Some(now);\n", "", T),
    ("a 503 with no retry-after waits too", TB,
     "            (503, Some(s)) => TokenAnswer::Unready",
     "            (503, s) => TokenAnswer::Unready", T),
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
            out_text = text.replace(old, new)
            if i == 7:
                # The wait then needs a number: `retry-after` absent reads as 5 s.
                out_text = out_text.replace("retry_after: Duration::from_secs(s),",
                                            "retry_after: Duration::from_secs(s.unwrap_or(5)),")
            open(p, 'w').write(out_text)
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
