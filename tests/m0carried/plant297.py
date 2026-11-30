#!/usr/bin/env python3
"""F164, a cancel inside a heartbeat (`crates/git/src/taskbox.rs`, `arms`; `workers/controller/src/taskbox.rs`,
`TaskBox::arm`): the running alarm's re-arm at its end moves the alarm a `cancelled` delivery set for now back to a
`HEARTBEAT`, so the Sandbox runs 30 s past its cancel. The host's `arm` is the only `set_alarm` in the object, and its
proof on a real object is the next graft-m4a row's timing check. Run from the repository root:

    python3 tests/m0carried/plant297.py          # every mutant
    python3 tests/m0carried/plant297.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

B = 'crates/git/src/taskbox.rs'
T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'taskbox', 'a_cancel_inside_the_heartbeat']
MUTANTS = [
    ("every alarm is set as asked, an armed earlier one or not (F164 as found)", B,
     '    armed.is_none_or(|a| a > now + after.as_millis() as u64)\n', '    let _ = (armed, now, after);\n    true\n', T),
    ("an alarm armed at the same time is set again", B,
     '    armed.is_none_or(|a| a > now + after.as_millis() as u64)\n',
     '    armed.is_none_or(|a| a >= now + after.as_millis() as u64)\n', T),
    ("an armed alarm is only ever moved later", B,
     '    armed.is_none_or(|a| a > now + after.as_millis() as u64)\n',
     '    armed.is_none_or(|a| a < now + after.as_millis() as u64)\n', T),
    ("an armed alarm is never moved, even earlier", B,
     '    armed.is_none_or(|a| a > now + after.as_millis() as u64)\n', '    let _ = (now, after);\n    armed.is_none()\n', T),
]

if __name__ == '__main__':
    run(MUTANTS)
