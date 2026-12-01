#!/usr/bin/env python3
"""F173, the site and raft half (`decisions/OPEN-QUESTIONS.md`, F173): a follower's read-index read that waited out
FOLLOWER_WAIT answered `overloaded` whether the leader never answered its batch or the follower was behind the index
the leader gave, so a leader restart shed reads. `Member::remote_read_state` tells the two apart, and the site answers
the first `leaderUnanswered` (`unanswered_reply`, `not_leader_reply`). A follower does not forget a leader it heard
within CALL_DEADLINE (F174, F67 rule 12), and a read sent to the leader waits for the resend out at CAMPAIGN_DEADLINE
(`no-boot-resume`). The lookup half is plant307's. Run from the
repository root:

    python3 tests/m0carried/plant306.py          # every mutant
    python3 tests/m0carried/plant306.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

I = 'crates/raft/src/member/install.rs'
M = 'workers/site/src/member.rs'
S = 'crates/raft/tests/common/sim.rs'
L = 'crates/lookup/src/lib.rs'
LEAD = ['cargo', 'test', '-q', '-p', 'graftyard-raft', '--test', 'leadership', 'a_read_index_read_says_whether']
LIVE = ['cargo', 'test', '-q', '-p', 'graftyard-raft', '--test', 'liveness', 'a_leader_restart_under_follower_reads']
SIM_LIVE = ['cargo', 'test', '-q', '-p', 'graftyard-raft', '--release', '--test', 'sim', 'live_network_elects_within']
ON_RI = '    pub(super) fn on_read_index(&mut self, from: SiteId, batch: u64) {\n'
RESUME = ['cargo', 'test', '-q', '-p', 'graftyard-raft', '--test', 'leadership', 'a_restarted_leader_resumes']
MOD = 'crates/raft/src/member/mod.rs'
IDLE = ['cargo', 'test', '-q', '-p', 'graftyard-raft', '--test', 'liveness', 'an_idle_leader_restored_with_no_request']
SITE = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'member::tests::a_']
FORGOT = ('            let mut v = graftyard_lookup::leader_unanswered_reply(OVERLOAD_RETRY_MS, Some(f.0.into()), '
          'nl.term.0, ')
MUTANTS = [
    ("a read the leader answered counts as unanswered (every late read is the leader's fault)", I,
     '            return RemoteRead::Applying(i);\n',
     '            let _ = i;\n            return RemoteRead::Unanswered;\n', LEAD),
    ("a read still queued, never sent, counts as gone", I,
     '        let queued = r.queued.iter().chain(r.inflight.iter().flat_map(|b| &b.2)).any(|q| q.0 == id);\n',
     '        let queued = r.inflight.iter().flat_map(|b| &b.2).any(|q| q.0 == id);\n', LEAD),
    ("the site answers every late read `leaderUnanswered`, a follower behind included", M,
     '    (state == raft::RemoteRead::Unanswered)\n', '    (state != raft::RemoteRead::Gone)\n', SITE),
    ("`leaderUnanswered` drops `overloaded`, so a lookup reading no key takes it as a value", L,
     '    let mut v = overloaded_reply(retry_after_ms);\n    v[LEADER_UNANSWERED]',
     '    let mut v = json!({});\n    v[LEADER_UNANSWERED]', SITE),
    ("a member that forgot its leader for an unanswered batch does not say so", M, FORGOT + 'wait);\n',
     '            let _ = wait;\n'
     '            let mut v = graftyard_lookup::overloaded_reply(OVERLOAD_RETRY_MS);\n', SITE),
    ("a restarted leader answers a follower's ReadIndex none instead of resuming its term", I,
     ON_RI + '        let id = ReadId(self.next_read);\n',
     ON_RI + '        if self.role != Role::Leader {\n'
     '            self.send(from, Message::ReadIndexRes { batch, index: None });\n            return;\n        }\n'
     '        let id = ReadId(self.next_read);\n', RESUME),
    ("the boot resume is back: a restore resumes `led_term` and appends with no request (the d2 incident)", MOD,
     '        let r = m.finish(());\n        Ok((m, r))\n',
     '        let _ = m.start_read();\n        let r = m.finish(());\n        Ok((m, r))\n', IDLE),
    ("the sim's edge sheds a `leaderUnanswered` read as before (the retry the row tests)", S,
     '        let Some(o) = self.ops[c].as_mut().filter(|o| !o.unanswered) else { return false };\n',
     '        let Some(o) = self.ops[c].as_mut().filter(|_| false) else { return false };\n', LIVE),
    ("a follower forgets a leader whose append it just heard, for reads its own stall or the restart held (F174)", I,
     '        let heard = now < after(self.appended_at, CALL_DEADLINE);\n',
     '        let heard = false;\n', LIVE),
    ("reads sent to the leader fail at CAMPAIGN_DEADLINE even while a resend is out (no resend wait, F173 2.7 s)", I,
     '            now >= after(at, if resent { CAMPAIGN_DEADLINE + CALL_DEADLINE } else { CAMPAIGN_DEADLINE })\n',
     '            now >= after(at, if resent { CAMPAIGN_DEADLINE } else { CAMPAIGN_DEADLINE })\n', LIVE),
    ("reads wait on a leader still appending, a half-hung one (live seed 7181 leaderless 32.2 s)", I,
     '        let silent = now >= after(self.appended_at, CAMPAIGN_DEADLINE);\n',
     '        let silent = true;\n', SIM_LIVE),
]

if __name__ == '__main__':
    run(MUTANTS)
