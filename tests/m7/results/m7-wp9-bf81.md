# M7-WP9 BF-81 on graft-m7e (2026-12-04)

The row ran under the lead's GO (T-01a17bda), with a $3 stop. It ran on graft-m7e, rebuilt from scratch from main
`bf11433c` plus branch `m7-email` (the sign-in notice fix below). The install was self-hosted, with three sites
(`graft-m7e-site-{a,b,c}` in enam, weur and apac), and was torn down afterwards. The edge was deployed with
`--test-faults` for `/_bed/identity`, because no public route creates an org. It was also deployed with `--web`
(the web app's product build, `VITE_MOCK_API=false`). Its `FORMATS_ENABLED` was BF-80's 57 formats plus Identity
0x14.7 and Authz 0x12.19 (written 20.7 and 18.19), for second factors (F124). Mail used BF-80's setup on the test zone:
Email Sending on `mail.`, and Email Routing on `reply.` and `mail.`. Accounts sign up with `sink+<name>@mail.<zone>`.
The scratch sink Worker (`tests/m7/hosted/sink.mjs`) stores each message whole, so the row reads links and headers
with no mailbox. The driver is `tests/m7/hosted/bf80.mjs` (BF-81's steps: `timed`, `lapse`, `notice`, `factor`,
`org`, `invite`). All times are UTC. Raw: `tests/m7/raw/bf81/`.

**Result: BF-81 PASS.** The mail-client reads were dropped by the operator (FRAME, 2026-12-04; F213 closed), so the
template check is the Chromium render. F215's timed signup came down from 56 to 64 s to 15.1 to 19.2 s (median 15.6 s). That is
just over its 15 s target, and F215 stays open: the serial cost is now the new account's `Identity` and `Authz` group
creation, about 7 s. F215 is not a BF-81 gate line.

| Gate line | Result |
| --- | --- |
| The account is usable only after verification | ann, bob and jo: sign-in answered 403 ("Confirm your email address first") after signup, then 200 after the verify link. The verify mail arrived 1 to 4 s after the 201. Each verify link answered 200, then 410 on reuse |
| The reset link works once | ann asked for a reset (202); the mail arrived 4.1 s later. First use 204, second use 410. Afterwards the old password answered 401 and the new one 200 |
| The reset link expires | bob's reset link, requested at 01:39:40 and left unspent for 61 minutes (`RESET_TTL_MS` is 1 hour), answered **410** at 02:40:49, and the old password still signed in (200), so the lapsed link set nothing |
| The sign-in notice | bob signed in with a password from a client with no device cookie: 200, `__Host-gy_device` set, and "A new sign-in to m7g-bob" arrived 8.6 s later. The same client again with its cookie: 200, no new cookie, and no notice in the next 60 s. Before this row, a password sign-in on an account with no second factor sent no notice (fix below) |
| The invitation is accepted by the user who verifies that address | ann (org admin of `m7g-org`) invited `sink+jo@`, an address no account had yet: 201, and "m7g-ann invited you to join m7g-org" arrived 4.1 s later, linking `/orgs/m7g-org/invitation`. bob (signed in, with his own verified address) got 404 on `GET` and on `PATCH /user/memberships/orgs/m7g-org`. jo signed up with that address: sign-in was 403 until verify. After verify, jo's membership read `pending`, and the accept answered 200 `active`. ann then saw jo as an active member, and no invitation was left. bob's accept after that was still 404 |
| The second-factor notice (FACTOR, M7-WP10's wiring) | ann added TOTP (200): "Two-factor authentication changed on your account", "an authenticator app added", arrived 3.6 s later. She removed it with a recovery code (200): the same subject, "an authenticator app removed", 3.8 s later |
| Every template on brand in both schemes, no broken layout or missing image | `bash web/emails/shots.sh`: 15 templates × light and dark, 30 screenshots, each inspected. Every one has the logo band, the site palette and Geist, and no unfilled placeholder or broken layout. The logo the mails load (`/assets/email-logo-v1.png`) was served by the hosted edge (200, `image/png`, the committed file's bytes). The invitation mail as sent was rendered with its logo loaded from the edge, on brand |
| Its plain-text part carries the same links | Every `href` in each template's HTML part is in its text part (`node emails/build.mjs --check` now fails otherwise), and the same held for the five kinds of mail actually sent on this row (verify, reset, sign-in, factor, invitation): 2 to 3 links each, none missing |

## Fix made for the row

**A password sign-in sent no sign-in notice** (`workers/edge/src/ui.rs`, `sign_in`). M7-WP10 wired the notice and the
device cookie into the second step (`signin::two_factor`) only. A password sign-in on an account with no second factor,
which is most accounts, never sent one. `sign_in` now calls `notify_sign_in` as the second step does. `tests/invitebed`
step 9 covers it: a sign-in from a new client mails "A new sign-in to ijo" and sets the device cookie, and the same
client again mails nothing. It fails without the fix. The driver's own `signin` sends no device cookie, so on this row
every driver sign-in mailed a notice too (`mails.tsv`). The notice step counts only a notice after its own sign-in.

## F215: the timed signup

Every `Tokens` and `Names` group was precreated before the timing: install's `Tokens` loop, plus `precreate.mjs`
with `FAMILY=names` for the 1,024 `Names` shards (128 ranges, 0 failed, 9 min 44 s). Install's own `Names` pass then
reported all 1,024 created.

| Signup | When | 201 after (driver) | Wall time (client) |
| --- | --- | --- | --- |
| m7g-kim | 02:00:29 | 15.9 s | 17.9 s |
| m7g-lee | 02:00:47 | 15.3 s | 16.3 s |
| m7g-max | 02:01:04 | 15.1 s | 16.2 s |
| m7g-nia | 02:09:36 | 19.2 s | 21.2 s |
| m7g-ola | 02:09:57 | 15.3 s | 16.3 s |
| m7g-pia | 02:10:14 | 16.7 s | 17.9 s |

| m7g-quin (traced) | 02:18:22 | 17.3 s | 19.7 s |

kim, lee and max signed up while install's `Tokens` loop was still creating groups; nia, ola, pia and quin signed up
after it ended. Both sets took about the same time: 15.1 to 19.2 s for the first six, median 15.6 s. BF-80's four
signups took 56.7 to 63.9 s, so this is about a quarter, but still above F215's 15 s target. F215 stays open.

**The serial cost now** (quin's signup, `tests/m7/raw/bf81/f215-trace.txt`: one Workers Logs query per script and path,
so no query hit the 500-event cap; times are the logs' own):

| Part | Logs time | About |
| --- | --- | --- |
| Edge reads and the `Release` gate before the first commit | 26.4 to 29.4 | 3 s |
| `Names` commits on precreated shards: the login claim, then `SetAccountLogin`, `PutAccount`, `InitPlacement` | 29.4 to 31.3 | 2 s |
| Reads until the owner chains' registry rows are looked up | 31.3 to 33.0 | 1.5 s |
| **`Identity` and `Authz` created together**: registry claims from 33.7, the members' `/join` 37.1 to 40.2, `/campaign` 39.4 and 40.4, `/place` 40.5 and 41.7 | 33.7 to 41.7 | **7 s** |
| Address, password and verify commits on `Identity` | 41.4 to 41.8 | under 1 s |

No `Names` group was created, so the precreate did its job. The one group creation left, `Identity` and `Authz`
together, is the largest serial part. Within it, 2.5 s passes between the last registry claim and the first `/join`
arriving, and the members' `/join`s arrive over the next 3.1 s (the log marks each one's arrival, not its RTT
measurement's end). The next F215 fix aims there (OPEN-QUESTIONS F215).

## Steps

| Step | Time | Result |
| --- | --- | --- |
| Zone read-back before | 01:16 | No email DNS records, Routing unconfigured, no rules, no sending subdomain (`zone-before.txt`), as before BF-80 |
| Terraform apply | 01:18:22 | 1 imported, 13 added. The row's spend window starts here |
| `init`, `sites add` a, b, c | 01:19 to 01:30:52 | Each exit 0 (rtt 0 to 1 103 ms, 0 to 2 226 ms) |
| Site day (`--email`) | 01:31 to 01:32 | The first attempt met a Cloudflare API timeout. The rerun deployed all three sites with `EMAIL`, `GRAFTYARD_EMAIL`, `GRAFTYARD_MAIL_FROM`, `GRAFTYARD_REPLY_DOMAIN` and `EMAIL_REPLY_KEY` |
| Genesis, edge, `install --genesis` | 01:32 to 01:34 | Edge `/api/v3/meta` 200, `/_bed/identity` with a wrong token 404. Genesis committed at `Release` index 3 |
| Zone setup, sink | 01:34 to 01:35 | Sending on `mail.`; Routing DNS on `reply.` and `mail.`; rules `reply@reply.` to the edge and `sink@mail.` to `graft-m7e-sink`; subaddressing on |
| Shots | 01:35 | 30 screenshots, below |
| Verify, reset, sign-in notice, FACTOR | 01:37 to 01:43 | The table above |
| Lapse (background) | 01:39:40 to 02:40:49 | bob's reset link, spent after 61 min |
| Org and invitation | 01:44 to 01:45 | `m7g-org` seeded through `/_bed/identity` with ann as its admin (no public route creates an org; BF-82's seed does the same), then the invitation flow |
| `Names` precreate, install's end | 01:50 to 02:04:50 | `Names` 128 of 128 ranges; install reported all 3,072 `Tokens` and 1,024 `Names` groups created, exit 0 |
| Timed signups | 02:00 to 02:10 | The F215 table. The edge was redeployed with `--genesis-signed` at 02:05 |
| Teardown | 02:41 to 02:43 | Below |

## Screenshots

`bash web/emails/shots.sh` in Chromium at 2x, light then dark, with the sample values `build.mjs --preview` fills in.
They are attached to the report to the lead. They are not committed: the script regenerates them from `web/emails/`.

## Messages and cost

23 messages, all to `sink+*@mail.<zone>` on the test zone (`mails.tsv`; quin's verify mail was sent but not read back before teardown): 10 verify, 2 reset, 8 sign-in notices, 2
FACTOR, and 1 invitation. Spend for the `graft-m7e-` prefix, read with `tests/fanout/acctcost.py` from 01:18:22, peaked at **$1.52** at 02:41:00, just before teardown, under the row's $3 stop. It read $0 at 02:43:42, after teardown, because the meter prices only applications that still exist (as on BF-80). The account-wide figure in the same window, $3.07 at 02:41, includes other installs; graft-m7ev's names start `graft-m7ev-`, so they are not in the prefix.

## Teardown

In order: the zone's mail setup (the two routing rules, the `mail.` sending subdomain, Email Routing's DNS, the unlocked
`_dmarc.mail` record, subaddressing set back off). Then the install: `terraform state rm cloudflare_zone.install`, the
three `PrSync` queue consumers, the five scripts (site a, b and c, the edge, the sink), the three `GitShard` container
applications, the five buckets emptied (60 objects), and `terraform destroy` (13 resources).

One teardown step changed from BF-80's. A single `DELETE zones/<zone>/email/routing/dns` disabled Routing but left its
locked records (the MX records on `reply.` and `mail.`, the apex DKIM record, and three SPF records). One `DELETE` per
subdomain, with `{"name": "<subdomain>"}`, removed them all.

After that, the account listed no script, bucket, queue or container application starting `graft-m7e-`, and the zone
had no DNS record at all. The zone read-back after teardown (`zone-after.txt`) is identical to the one before setup
(`zone-before.txt`), apart from its timestamp line.
