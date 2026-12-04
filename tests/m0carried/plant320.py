#!/usr/bin/env python3
"""AM3-WP6, `Rotate` of `AgentsAppKey` and `WorkspaceAppKey` (LF-19's rotation clause): the agents account's `graft-ops`
probes the new slot then switches (`crates/release/src/group.rs` `rotate_steps`; `crates/release/src/ops.rs` `next`
and `rotate_next`), and `AgentsAppKey`'s then sets `graftyard-agent`'s webhook secret again (F194,
`workers/ops/src/lib.rs` `app_hook_set`), the install's refuses both by name, and every holder reads the active slot
(`crates/release/src/agents.rs` `key_bindings` and `AppKeyCache`; `workers/controller/src/lib.rs` `KeySlots`). Plants
one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Never run it under `timeout`:
a kill leaves the mutant in place. Run from the repository root:

    python3 tests/m0carried/plant320.py          # every mutant
    python3 tests/m0carried/plant320.py 0 3      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

GROUP = 'crates/release/src/group.rs'
OPS = 'crates/release/src/ops.rs'
AGENTS = 'crates/release/src/agents.rs'
CTL = 'workers/controller/src/lib.rs'
REL = ['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', '--', 'am3', 'bf46']
CTLT = ['cargo', 'test', '-q', '-p', 'graftyard-controller', '--test', 'intake', 'am3']
STEPS = '        SecretName::AgentsAppKey => Ok(&[Probe, Switch, Hook]),\n'
OPSLIB = 'workers/ops/src/lib.rs'
OPST = ['cargo', 'test', '-q', '-p', 'graftyard-ops', '--lib', 'f194']
NEXT = '    if let Intent::Rotate { secret, slot } = c.intent.intent {\n        return rotate_next('

MUTANTS = [
    ("an agents App key switches with no probe", GROUP, STEPS,
     '        SecretName::AgentsAppKey => Ok(&[Switch, Hook]),\n', REL),
    ("F194: graftyard-agent's rotation ends at the switch with its webhook secret cleared", GROUP, STEPS,
     '        SecretName::AgentsAppKey => Ok(&[Probe, Switch]),\n', REL),
    ("F194: the hook step passes on a 200 that shows no secret", OPSLIB,
     '        200 if body.get("secret").is_some() => Ok(()),\n', '        200 => Ok(()),\n', OPST),
    ("the agents graft-ops still pages every Rotate it runs", OPS, NEXT,
     '    if let (Account::Agents, Intent::Rotate { secret, .. }) = (w.account, &c.intent.intent) {\n'
     '        return paging("agents rotate", format!("intent {}: the agents graft-ops does not rotate {secret:?}", c.intent.id.0)'
     ');\n    }\n' + NEXT, REL),
    ("the install's graft-ops runs an agents App key's Rotate", OPS,
     '    if w.account == Account::Install && crate::group::agents_intent(&c.intent.intent) {\n',
     '    if false && w.account == Account::Install && crate::group::agents_intent(&c.intent.intent) {\n', REL),
    ("a holder reads slot 0's binding whatever the view's slot", AGENTS,
     '    let mut out = vec![format!("{base}_{slot}")];\n', '    let mut out = vec![format!("{base}_0")];\n', REL),
    ("a holder keeps its cached key across a switch", AGENTS,
     '            self.set(view_slot);\n', '            let _ = view_slot;\n', REL),
    ("the controller keeps slot 0 whatever the front's view says", CTL,
     '            .unwrap_or(held)\n', '            .map_or(held, |_| held)\n', CTLT),
]

if __name__ == '__main__':
    run(MUTANTS)
