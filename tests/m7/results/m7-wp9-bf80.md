# M7-WP9 BF-80 and BF-81 (mailbox-free half) on graft-m7e (2026-12-03)

The row ran on a fresh test install, graft-m7e, built from main `4df767fd` under the lead's GO (T-01a17bda). It used one
test zone with Email Sending on `mail.` and Email Routing on `reply.` and `mail.`. The stops were $3 on the `graft-m7e`
prefix, under 100 messages in total, and sending only to our own addresses. The driver is `tests/m7/hosted/bf80.mjs`.
Accounts sign up with `sink+<name>@mail.<zone>` addresses. Email Routing hands mail for those addresses to a scratch
Worker, which stores each message whole in the install's release bucket, so the row reads links and headers without a
mailbox. Replies go out through Cloudflare's SMTP from those same addresses, so they pass DMARC for the onboarded
domain. All times are UTC.

**Result: BF-80 passed, after three fixes made during the row (below). BF-81's mailbox-free half passed; its three-client
rendering waits for the operator's addresses (F213), and its org invitation by email is not built.**

| Gate line | Result |
| --- | --- |
| One message per event within 60 s, per watcher who asked for email | 6 events (PR #1 opened, review, comment, merge; issue #2 opened, comment), 10 messages. Each arrived 0.4 to 2.4 s after its API call returned. Recipients: ann as author, bob on the merge (`state_change`), cat as subscribed |
| Threaded per issue or PR, with `List-Unsubscribe` | Every repository notice (39 of 39) carries `In-Reply-To` and `References` set to `<owner/repo/N@host>`, `List-Unsubscribe` with `List-Unsubscribe-Post: List-Unsubscribe=One-Click`, and `Reply-To: reply+<token>@reply.<zone>` |
| Each valid reply posts one comment as its sender | 5 of 5 valid replies (cat, ann, bob on #1; cat, ann on #2) each posted exactly one comment as their sender, 6 to 9 s after the SMTP submission. Those comments' own notices went out as usual |
| Unverified and forged replies post nothing | dan (never verified): dropped `Unverified`. eve with ann's token (a forwarded notice): dropped `Unverified`. ann with a forged token tag: dropped `BadToken`. eve with a forged `Authentication-Results: mx.cloudflare.net; ... dmarc=pass`: dropped `Unverified`, because Cloudflare's own header comes first (F263 for the case not tested) |
| No push or merge waits on mail during the block | Sending blocked 10 min 16 s (subdomain deleted). 100 pushes: mean 2.78 s, max 4.72 s. 20 merges: mean 0.93 s, max 1.28 s, all merged. Every round logged `held` with `E_SENDER_DOMAIN_NOT_AVAILABLE` |
| Every queued message sent within 10 minutes of the unblock, none twice | First block: the 20 held notices went out 5 min 27 s after the unblock, but only because a `git fetch` woke the leader (fix 3). Retest after fix 3, with no request to the install after 16:27:39: the 20 held notices arrived 1 min 31 s to 1 min 38 s after the unblock (16:32:04 to 16:32:11). Held rounds went on for about 80 s after the unblock, until the onboarded subdomain took sends again. No duplicates in either run: 59 repository notices, 59 distinct `notice_key`s |
| BF-81: usable only after verification | Sign-in answered 403 before verify for ann, bob and cat, then 200 after |
| BF-81: the reset link works once and expires | Reset requested for ann (202); the mail arrived 3.5 s later. First use 204, second use 410. The old password then answered 401 and the new one 200. Expiry (`RESET_TTL_MS`, 1 h) is checked by the native tests, not waited out hosted |
| BF-81: verify link single use | 200, then 410 on reuse, for each account |

## Fixes made during the row

1. **Signup committed only its first command on each chain** (`workers/edge/src/ident.rs`, `workers/edge/src/mail.rs`).
   Signup commits three commands on the login's `Names` shard and four on the account's `Identity`, all under the
   request's one id. A leader takes an id it already holds as a retry of that request, so only the first command
   committed. The account's `Placement` was never written, and the first signups (m7e-ann, bob, cat) answered 404
   after 30 s. Each command now gets its own id (`commit_system_as`, `commit_owner_as`). Signup then answered 201, in
   56 to 64 s each (F215).
2. **Every real reply was dropped as `Unauthenticated`** (`crates/git/src/email.rs`, `Inbound::parse`). The parser
   wanted a result that was exactly `dmarc=pass`, but Cloudflare writes `dmarc=pass header.from=<domain>
   policy.dmarc=reject` (`tests/m7/raw/bf80/forged-header-probe.txt`). It now matches each result's first token.
   `crates/git/tests/email.rs` uses Cloudflare's real shape: 2 tests fail without the fix, and 12 of 12 pass with it.
   A reply that met a 5xx from the repository was dropped; it now fails, so the sender retries (Cloudflare documents a
   thrown `email()` as a temporary 4xx). ann's #2 reply met that 503 once and posted when sent again.
3. **Held mail waited for a request after the unblock** (`workers/site/src/email.rs`, `leader_due`). In the first block
   the repository's leader went idle once the merges stopped. Its held round stopped re-arming 60 s after the last
   request (`Host::alarm` re-arms only a leader that served in the last minute), and no member led. The sink stayed at 26
   messages from the unblock at 15:35:36 until a `git fetch` at 15:40:54; all 20 notices arrived at 15:41:03 to 15:41:09.
   The consumer now arms its next round from inside the alarm, and the group reports leader-only work (`needs_leader`)
   while the `Email` cursor is behind, so `keep_led` elects a leader with no request. The first half alone (site day 2)
   did not hold: the retest's held rounds stopped again 60 s after its last merge.

## Steps

| Step | Time | Result |
| --- | --- | --- |
| Install | 14:07 to 14:42 | 15-minute gate passed in 4 min 46 s at $0.00. Genesis committed at `Release` index 3; all 384 `Tokens` ranges created, 0 failed. Edge `FORMATS_ENABLED`: m4a's 55 formats plus 32.41 and 20.5 |
| Zone setup | 14:14 | Sending on `mail.`; Routing on `reply.` (rule `reply@` to the edge, subaddressing on) and on `mail.` (rule `sink@` to the scratch Worker) |
| Forged-header probes | 14:20 to 14:30 | Cloudflare's MX writes its own `Authentication-Results` above any the sender wrote. Its SMTP refuses a header `From` that is not the envelope's onboarded domain (550 5.6.0 / 5.7.1), and `send_raw` answers 10202 (`tests/m7/raw/bf80/forged-header-probe.txt`) |
| Signup, verify, delivery | 15:03 to 15:07 | After fix 1. m7f-ann, bob, cat verified and set delivery to `Email`; m7f-dan left unverified |
| Repository, members, events | 15:07 to 15:09 | `m7f-ann/bf80`; bob (push) and cat (read) accepted invitations; cat watches |
| Replies, run 1 | 15:12 | All 9 dropped `Unauthenticated` (fix 2 not yet in) |
| Replies, run 2 | 15:17 | After fix 2: 4 of 5 valid replies posted; ann's #2 dropped on a 503; the 4 bad replies dropped as above |
| ann's #2 again | 15:23 | After the 5xx-retry change: posted |
| Block 1 | 15:25:20 to 15:35:36 | cat unwatched first (message cap). 100 pushes and 20 merges; held rounds every 2 s while the leader served |
| Block 2 | 16:00:35 to 16:30:33 | After site day 2 (the arm-from-alarm half of fix 3). 20 pushes (mean 3.53 s, max 6.97 s) and 20 merges (mean 1.05 s, max 1.42 s, all merged). The held rounds stopped again at 16:05:47, 60 s after the last merge |
| Site day 3 | 16:15 to 16:26 | Fix 3 in full, while block 2's mail was still held. A `git fetch` at 16:27:39 woke the group, and after that no request reached the install. Held rounds went on past 16:28:39 (every 2 s, still at 16:31:50) |
| Unblock 2 | 16:30:33 | The 20 held notices arrived from 16:32:04 to 16:32:11, each once |
| Reset (BF-81) | 16:33 to 16:34 | As in the table above |
| Teardown | 16:35 to 16:40 | Below |

## Messages and cost

87 messages in total: 67 delivered to the sink (3 probes, 4 verify mails, 1 reset mail, and 59 repository notices) and 20
replies sent in. The other probe submissions were refused at SMTP and sent nothing. All went to our own addresses on the
test zone. Spend for the `graft-m7e` prefix, read with `tests/fanout/acctcost.py` from 14:07:43, peaked at $1.77 at
16:35, before teardown: containers $1.68 and Durable Object rows $1.18 account-wide, with other installs in the same
window. It read $0.23 at 16:40, after teardown, because the meter prices only applications that still exist
[measured].

## Teardown

In order: the three routing rules; the `mail.` sending onboarding; Email Routing's DNS on `reply.` and `mail.` and at the
apex, which took the locked `cf2024-1._domainkey` record and the apex SPF record with it (`DELETE
zones/<zone>/email/routing/dns`); the unlocked `_dmarc.mail` record; subaddressing, set back off. Then the install:
`terraform state rm cloudflare_zone.install`, the three queue consumers, the five scripts (site a, b and c, the edge,
the scratch sink), the three `GitShard` container applications, the five buckets emptied (252 objects), and `terraform
destroy` (13 resources). After that, the account listed no script, bucket, queue or container application named
`graft-m7e`. The zone read-back after teardown (`tests/m7/raw/bf80/zone-after.txt`) is identical to the one before
setup (`tests/m7/raw/bf80/zone-before.txt`), apart from its timestamp line.

## Not done here

- BF-81's three clients: every template sent to a Gmail, an Outlook.com and an iCloud mailbox, read in each client in
  light and dark (F213). It waits for the operator's addresses.
- BF-81's org invitation by email: there is no org invite route that takes an address yet (M7-WP9's "Left").
- The forged-header case from a domain with no DMARC policy, sent from a host with port 25 egress (F263).
