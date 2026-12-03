# M6-WP2, the SSH front through a Spectrum Worker application

This file records M6-WP2's hosted rows on `graft-m3f` (`tests/am1/results/install-m3f.md`, the 2026-11-20 04:20Z site day), on branch `ssh-spectrum-worker` (main `f413f2ac` plus native SSH). The design is `design/DESIGN.md`, Shape, "SSH front", and `decisions/DECISIONS.md`, "SSH goes through a Spectrum Worker application to the SSH front (2026-11-19)". Raw logs are in `tests/m6/raw/b024d/`; the drivers are `tests/m6/hosted/ssh-e2e.sh` and `tests/m6/hosted/bf52-ssh-suspend.sh`.

Status: **B0-24d passes** (all four parts). **BF-51 passes**: its client half on 2026-11-20, and its per-replica half in B0-24a d5, where a strict client with one pinned key reached all three fronts with no host-key error ("BF-51 per replica", below). **BF-52 passes** both halves hosted: suspension on 2026-11-20 and revocation with 1,000 queued commands on 2026-11-30. **B0-24a on the Spectrum ingress is NOT MET:** stopped at $10 after 17.13 h; kills apart 99.858% against 99.9%; no lost push (6,766/6,766) ("B0-24a on the Spectrum ingress: results", below). **B0-24a d4 is NOT MET, stopped early** by the lead after 2.08 h: kills apart 99.84%, no lost push (819/819); its four banner timeouts are F177 ("B0-24a d4", below). **B0-24a d5 is NOT MET** at 99.79% kills apart after 5.63 h, no lost push (2,204/2,204); 9 of its 14 failures are the harness's SSH dialer, and with it fixed the row reads 99.92% [inference] ("B0-24a d5", below). By the lead's two-fails rule no further B0-24a row runs until the operator rules on the gate. **B0-24a d6 is MET by the FRAME rule** (2026-12-02/03, the operator's $20 row): d6b ran its full 24 h with 143 kills at **99.951%** kills apart, **no lost push (9,535/9,535)**, 99.777% as written; its 14 counted failures are F182 (5), F180 (3), F173 (1) and other (5), at $15.83 ("B0-24a d6", below). Both rows' background classes are likely the client orb's dead source-port band, harness and not product [inference] ("The F177 echo probe", below); a rerun with the band reserved and ports logged scores it.

## B0-24d, part 1: the Durable Object and container hops (2026-11-20 01:41Z)

A throwaway Worker, `graft-sshprobe` (deleted afterwards), passed a `fetch` to a Durable Object, which opened `ctx.container.getTcpPort(22).connect(...)` to a socat echo in its container and wrote N bytes (`hops.json`).

| Run | Open | Echo | Result |
|---|---|---|---|
| 64 KiB, cold start | 198 ms | 2,047 ms | 0 bytes back (the container was still starting) |
| 1 MiB | 23 ms | 18 ms | byte-exact |
| 4 MiB, three runs | 20 to 137 ms | 839 to 991 ms | byte-exact |
| 64 KiB, cold after destroy | 17 ms | 223 ms | 0 bytes back |

A cold container accepts the TCP open before its process listens. That is why `SshFront` waits for the SSH banner, retrying every 500 ms for up to 45 s (`workers/site/ssh.mjs`, `open`), before it forwards any client byte [measured].

## B0-24d, part 2: end to end through Spectrum (2026-11-20 04:36Z to 04:55Z)

**Setup.**
- Site day and edge day from `ssh-spectrum-worker`, with `--ssh`, image `sshfront`, and host-key slots A and B in the install's Secrets Store. Sites a/b/c are `56a05191` / `3ab5c062` / `a4b629fc`.
- The edge is `7cb336fc`, then `44921364` with the colo fix below.
- `graftyard ssh spectrum` created a Spectrum TCP app on port 22, Worker origin `graft-m3f-edge`, hostname `sshtest.graftyard.dev`, on the Pro zone `graftyard.dev` at 04:36:56Z.
- The client was stock OpenSSH and stock git from the orb, with no `cloudflared`.

**First run (`e2e-m3fssh1-colo-panic.log`).** The clone was refused with "Permission denied (publickey)" after 26 s. The edge's key route panicked in `worker::Cf::colo`, because a service-binding request carries no `cf` object. The fix reads `cf.colo` through `Reflect` and falls back to none (`workers/edge/src/ssh.rs`, `colo`). The SSH handshake, host key, and banner path all worked in this run.

**Second run (`e2e-m3fssh2.log`, edge `44921364`).**

| Step | Result |
|---|---|
| Key add (`POST /user/keys`) | 201 |
| Repository create | 201, `m3-member/ssh-m3fssh2` (repo:3932161) |
| `git clone git@sshtest.graftyard.dev:m3-member/ssh-m3fssh2.git` | rc 0, 5.6 s; host key ED25519 `SHA256:TMEOnX…` (slot A) |
| Commit and `git push` | rc 0, 9.5 s; main read back over HTTPS matches the pushed commit |
| Fetch | rc 0, 2.7 s |
| Second push (main and a new branch), then branch delete | both rc 0 |
| Session held on one connection: v2 advertisement, then one `ls-refs` every 60 s | 633 s, 11 of 11 answered, ssh exit 0 |
| Key delete (`DELETE /user/keys/{id}`) | 204 |
| Clone, then push, with the deleted key | both rc 128 "Permission denied (publickey)"; main unchanged |

**Verdict: pass [measured].** All four parts of the row pass: stock clone, push, a key refused after its removal, and a session held 10 minutes or more. Pushes went through the edge's receive-pack path to the repository group as format 32.26 with `CredentialKey::SshKey`. The first raw TCP banner after the deploy took 6.3 s, a cold container. Warm clones took 2.7 to 5.6 s.

## BF-51: host-key rotation (2026-11-20 04:50Z)

A client with a registered key and `UpdateHostKeys=yes` connected with slot A's ED25519 key in `known_hosts`. After one session, `known_hosts` held 6 keys: slot A's and slot B's ED25519, ECDSA P-256, and RSA. These match the six fingerprints that `GET /api/graftyard/v1/meta/ssh` lists. `graft-sshd` announced both slots with `hostkeys-00@openssh.com` and answered the client's `hostkeys-prove-00@openssh.com`. **Pass on the client half [measured].**

Every front reads the same two Secrets Store secrets, so the fingerprints are the same on every replica by construction [inference]. Each front was not dialled separately, because the edge chooses the site.

## BF-52: suspension over SSH (2026-11-20 04:56Z to 05:01Z, `bf52-ssh-suspend.log`)

The driver used a new member account and repository (`m6-ssh-suspend/bf52-1795150613`, repo:3997696, account 7290061) with an SSH key, and suspended the account through the test bed's identity route.

- Push before the suspension: ok.
- Suspended: 20 of 20 SSH pushes refused with "Bad credentials", with no ref moved, and none accepted.
- Push after the unsuspension: ok.

**Pass on the suspension half [measured].** The revocation half (1,000 queued commands, every command decided after the revocation gets 401) is in `crates/git/tests/push.rs`, the `bf52_*` tests, and was not run hosted.

## Spend and teardown

- **Spend.** $0.17 on `graft-m3f` from the site day's start, 04:21:12Z to 05:12:43Z (`PREFIX=graft-m3f tests/fanout/acctcost.py`), under the $5 stop. That covers containers, Durable Object rows, and requests. The Spectrum app's own billing line was not read [unverified]. The traffic was a few MiB, inside Pro's 5 GB allowance.
- **Spectrum app.** Deleted with `graftyard ssh spectrum --delete`. Afterwards the zone lists 0 Spectrum apps and no `sshtest` DNS record. `ssh.graftyard.dev`, `ssh-m0.graftyard.dev`, and the Oracle VM were not touched.
- **Repositories.** repo:3932160, 3932161, and 3997696 were retired and purged: 58 objects, then 0 on the second pass. The first pass refused 3997696 on a registry TLS timeout, and a rerun purged it. `joined.mjs` reports none joined of 3.
- **Containers.** The teardown sweep killed the three git shard containers. The three `SshFront` containers (`ssh#0`, `ssh#1`, `ssh#2`) were still running at 05:12Z. The Containers API refuses an instance delete (`NOT_ENABLED`), so they were left to their inactivity timeout. Site a's stopped at 05:17:28Z and sites b's and c's at 06:16:40Z and 06:17:02Z, later than the 1 h expected ("Idle stop" below).
- **Left in place.** The secrets `SSH_HOST_KEY_A` and `SSH_HOST_KEY_B` stay in the install's Secrets Store, so a later site day with `--ssh` serves the same host keys.

## Idle stop: why two fronts ran 1 h 15 min past their last session (2026-11-20)

The fronts were left to stop on their own after the teardown. `IDLE_MS`, the container's inactivity timeout, is 1 h, so all three should have stopped by about 06:02Z. Instead:

| Front | Last `connect()` began | Its wall time | It ended | Container stopped | Stop after that end |
|---|---|---|---|---|---|
| site a, `ssh#0` | 05:01:59Z | 904,404 ms | 05:17:03Z | 05:17:28Z | 25 s |
| site b, `ssh#1` | 05:01:41Z | 900,691 ms | 05:16:42Z | 06:16:40Z | 3,598 s |
| site c, `ssh#2` | 05:01:58Z | 904,936 ms | 05:17:03Z | 06:17:02Z | 3,599 s |

The begin times and wall times are from Workers Logs, entrypoint `SshFront`, event type `connect`. The stop times are each instance's `status.updated_at` in the Containers API. Every earlier `connect()` on these objects ended within seconds of its session (the 632,712 ms one on site b is the 633 s held session), so only the last invocation on each object ran about 900 s past its socket [measured].

**Cause.** `up()` left a `monitor()` pending to arm a restart alarm when the container stopped. A pending `monitor()` "prevents eviction until the container exits or for up to 15 minutes, whichever comes first" [doc: https://developers.cloudflare.com/containers/api/durable-object-container/, `monitor`]. That is the 900 s on each last invocation. The inactivity timeout runs only once the object is inactive [doc, same page, `setInactivityTimeout`], so b and c stopped 1 h after the hold ended, to within 2 s. Site a stopped 25 s after its hold. Its object had been reset since its container started (an object that restarts "starts without" a timeout, same page), so the platform stopped its container "shortly after" the object went inactive [inference].

**Fix** (`decisions/DECISIONS.md`, "An SSH front holds nothing past its session"). `SshFront` keeps no alarm and calls no `monitor()`. A stopped container is started again by the next session, which already waits for the banner. A test models the stop as the latest of the session's end, a pending `monitor()`'s 15 minutes, and a pending alarm, plus the inactivity timeout (`workers/site/tests/ssh.test.mjs`, "a front's container stops within IDLE_MS of its last session's end"). It reports 75 minutes on the code before the change and 60 after. Not yet hosted: it ships on the next `graft-m3f` site day.

## Cutover: `ssh.graftyard.dev` moves to the Spectrum Worker app, and the Oracle VM retires (2026-11-20)

The operator approved it on 2026-11-20: "Yes you can take out the oracle vm and go pure cloudflare for ssh" (`FRAME.md`, "Operator decision, 2026-11-20, SSH on Cloudflare only"). The orchestrator chose `graft-m3f` as the install behind the hostname.

**Before.**
- `graftyard.dev` (Pro) held two DNS records:
  - `ssh.graftyard.dev`: A to the VM's ephemeral IP, DNS only, TTL 300, comment `graft-ssh-proxy (deploy/oci-ssh)`;
  - `ssh-m0.graftyard.dev`: a proxied CNAME to Tunnel `graft-m0-ssh`, whose ingress was `ssh://localhost:22`, with one private-network route on virtual network `graft-m0-ssh-vnet` (M0-WP7).
- The zone had no Worker routes, custom domains or Spectrum apps, and no Graftyard install served it.
- The Tunnel had 0 connectors, because the M0 bed was stopped. So the hostname served nothing: `ssh -v` connected, then got `kex_exchange_identification: read: Connection reset by peer` before any banner.
- The VM path never terminated SSH. Clients that reached the bed saw its Ed25519 key, `SHA256:GCDfbpG3KG4ODrXC4LI4nA1yUYacmDBWuzGJA1xH4u4` (`tests/m0/results/m0-wp7.md`).
- The rollback copies are kept outside the repository on the building orb: the A record, the `ssh-m0` record, the Tunnel's configuration, its route, and the virtual networks.

**Deploy.**
- Site day m3fcut from main `e5590f36` plus the SSH-off guard, started 06:58:36Z.
- It took three tries. The first two failed on site a with wrangler 4.153.0's "Container application settings were not fully applied"; the third (`--skip-build`) ran both phases and exited 0 at 07:13:15Z.
- Sites a/b/c are `a266ac23` / `0af66f09` / `8631a3b6`, with the shard image `sha256:076a16ee…` and sshfront `sha256:fc6eda91…` reused.
- Edge day: `c736b6e8` at 07:15:49Z, with `--ssh` and FORMATS through 32.26.

**Cutover.**
1. 07:16:05Z: deleted the A record.
2. 07:16:07Z: `graftyard ssh spectrum --hostname ssh.graftyard.dev --edge graft-m3f-edge` created app `1c5b8da1…` (`tcp/22`, `traffic_type: worker`, origin the edge's tag).
3. From 07:17:15Z, `ssh-keyscan` returned the ED25519 key `SHA256:TMEOnXhyIwFeNgR39+c4dKwYPTRbXGjPtP2AM3twOoU`.

**Verification** (`tests/m6/raw/cutover/e2e-m3fcut.log`; stock OpenSSH and git, no `cloudflared`):

| Step | Result |
|---|---|
| `git clone git@ssh.graftyard.dev:m3-member/ssh-m3fcut.git` | rc 0, 8.7 s |
| Host key | ED25519 `SHA256:TMEOnX…`, slot A. It is one of the six fingerprints `GET /api/graftyard/v1/meta/ssh` lists (both slots' ED25519, ECDSA, and RSA) |
| Commit and `git push` | rc 0, 9.3 s; main read back over HTTPS matches the pushed commit `284be970` |
| Fetch, a second push with a new branch, and the branch delete | all rc 0 |
| A session held 60 s with `ls-refs` | 1 of 1 answered |
| Key deleted, then clone and push | both refused "Permission denied (publickey)", main unchanged |

**The host key changed.**
- Clients that once reached `ssh.graftyard.dev` through the VM saw the M0 bed's key, `SHA256:GCDfbpG3KG4ODrXC4LI4nA1yUYacmDBWuzGJA1xH4u4`. They now see `graft-sshd`'s slot-A ED25519 key, `SHA256:TMEOnXhyIwFeNgR39+c4dKwYPTRbXGjPtP2AM3twOoU`.
- OpenSSH warns "REMOTE HOST IDENTIFICATION HAS CHANGED" for anyone with the old entry. Fix it with `ssh-keygen -R ssh.graftyard.dev` and check the new key against `/api/graftyard/v1/meta/ssh`.
- The operator accepted the change.

**Retired, after the verification passed.**
- **Oracle:** `deploy/oci-ssh/teardown.sh` with the 1Password `Oracle` API key.
  - Instance `graft-ssh-proxy` TERMINATED (07:20 to 07:22Z), boot volume TERMINATED; subnet, internet gateway and VCN deleted; no reserved public IP existed.
  - The $1 budget `graftyard-oci-1usd` is kept, as the runbook says, and so is the tenancy.
  - The script's first run exited silently: its `oci()` wrapper hides stderr under `set -e`. The terminate was then issued by hand, and the script rerun with stderr shown finished the network.
- **Cloudflare:**
  - The `ssh-m0.graftyard.dev` record deleted.
  - Tunnel `graft-m0-ssh` deleted. The first delete was refused (1023, private network routes), so its route went first, then the tunnel, then its virtual network `graft-m0-ssh-vnet`.
  - The account now has 0 tunnels, 0 routes, and only the default virtual network.
- **1Password:** the SSH Key item `graftyard-ssh-proxy` is kept. The 1Password CLI refuses to edit SSH Key items ("SSH Key item editing in the CLI is not yet supported"), so a Secure Note, "graftyard-ssh-proxy RETIRED 2026-11-20", tagged `graftyard` and `retired`, marks it. The vault had no other retire convention.
- **Orb:** `~/.oci` removed.

**After.**
- The zone holds one record, the Spectrum app's own `ssh.graftyard.dev`, and one Spectrum app.
- Cloudflare is the only product in any serving path.
- **`ssh.graftyard.dev` now depends on `graft-m3f`.** Every later m3f site day and edge day must pass `--ssh`. Both deploy scripts list the account's Spectrum apps and refuse without it while an app's origin is the install (`workers/site/sshguard.mjs`); `--ssh-off` turns SSH off on purpose. Against the live app, both scripts refused a deploy without `--ssh`: "a deploy without --ssh turns native SSH off for ssh.graftyard.dev (origin graft-m3f-edge)".

**Spend.** $0.03 on `graft-m3f` from 06:58:36Z to 07:31:28Z (`acctcost.py`, `prefix_usd`), under the $5 stop. Oracle billed nothing: the VM was Always Free.

**Cleanup.**
- The test repository `m3-member/ssh-m3fcut` (repo:3932162) was retired (`retirenets.mjs`: 4 names, all not joined) and purged (28 objects, then 0 on the second pass).
- The three `SshFront` containers are left as they are. `ssh.graftyard.dev` is a live hostname now, and with the idle fix each stops 1 h after its last session.

## B0-24a on the Spectrum ingress: plan (2026-11-26)

The plan for `build/BUILD-PLAN.md`, M6-WP2's last row: three SSH fronts, one killed every 10 minutes for a day, with sessions through Spectrum and the edge's `connect()`, and with writes. **Pass:** at least 99.9% of sessions succeed and no acknowledged push is lost. **Fail:** under 99%, or a lost acknowledged push. It also runs BF-52's revocation half. Nothing here has run. Nothing is deployed until the lead's GO.

### What the gate can reach with clean kills

A `destroy()` kill ends every session in flight on the killed front. The edge picks the first front to try by `now_ms % 3` (`workers/edge/src/ssh.rs`, `order`), so each front carries a third of the sessions in flight. With sessions starting at rate r and lasting d seconds on average, one kill costs r·d/3 sessions. 144 kills cost 144·r·d/3 out of r·86,400 sessions, so the failure rate from kills alone is **d / 1,800 s, whatever the load** [inference].

| Mean session time d | Failure rate from kills alone | Success before any background failure |
| --- | --- | --- |
| 1.5 s | 0.083% | 99.92% |
| 1.8 s | 0.100% | 99.90%, the pass line |
| 3 s | 0.167% | 99.83% |
| 5 s | 0.278% | 99.72% |

B0-24d's warm clones took 2.7 to 5.6 s end to end. B0-24a's cloudflared run had p50s of 2.6 to 3.0 s and lost 69 in-flight sessions over 143 kills (`tests/m0/results/m0-wp7.md`, "The run of record"). So the row is likely to land between the lines on the kills alone [inference]. The design gives the client no retry. The install docs only say that a failed session, a push included, is safe to retry. The lead decides whether to run the gate as written, knowing this, or to have the operator read it the way B0-24a's analysis did, with the failures in flight at a kill counted apart from the rest. The driver records every number both readings need.

### How a front is killed without a site day per kill

The deployed sites (`graft-m3f-site-a` `5b742740`, site day 2026-11-24 23:14Z) cannot kill a front from outside:
- `SshFront` answers only `GET /status` (`workers/site/entry.mjs`), and the Registry's `/ssh_front` only reads it (`workers/site/src/registry.rs`).
- The Containers API lists and reads instances but has no delete (`NOT_ENABLED` on 2026-11-20, above, "Spend and teardown").
- Changing the container application would be a container config change. That ships only through a site day (`AGENTS.md`, "Invariants never to break").

So the row ships one small change, test installs only, on **one** site day at its start. After that, every kill is an ordinary call and creates no script version:
- **`SshFront` `POST /kill`** (`workers/site/entry.mjs`): `ctx.container.destroy("b024a kill")`, the same clean kill B0-24a used. It answers `{at, running, open}`, where `open` is the number of sessions this object had in flight at that moment.
  - The object counts its open `connect()` calls. `GET /status` reports the same count.
  - It answers only when the site's `SSH_KILL` variable is `1`. `workers/site/deploy.mjs` sets that variable only with `--test-faults`.
- **Registry `POST /ssh_front_kill`** (`workers/site/src/registry.rs`), under `#[cfg(feature = "test-faults")]`. It forwards to this site's `ssh#<site>`, as `/ssh_front` does.
- **The tools edge's `/ssh_kill {site}`** (`tests/m1/wp7/edge.ts`). It binds `REGISTRY_<n>` already and is deployed by its own script, so this is no site day. The product edge does not change.
- **Tests:** a node test in `workers/site/tests/` for the kill, the open count and the variable gate, and a plant for each.

The front comes back the way it does after an idle stop: the next session routed to it starts the container and waits up to `BANNER_WAIT_MS` (45 s) for the banner before it forwards a byte (`workers/site/ssh.mjs`, `open`). A cold start took 2 to 6 s in B0-24d. The killer probes the killed front's `/status` every 500 ms. Restart time is measured from the kill's `at` to the first banner.

### The driver

A new resumable Node driver in `tests/m6/hosted/`, run as a supervised orb service, as B0-24a's `wp7-load` was. Its structure (load loop, killer, report) comes from `tests/m0/run/wp7.ts`, and its key, repository and client setup from `tests/m6/hosted/ssh-e2e.sh`.
- **Setup:**
  - A new ed25519 key added to `m3-member` with `POST /user/keys`.
  - A repository `m3-member/b024a-<tag>` with a README.
  - The hostname is `ssh.graftyard.dev`, the live Spectrum app, so no Spectrum app is made or changed.
- **The client:** stock OpenSSH and stock git, with `ConnectTimeout 30`, `ServerAliveInterval 15`, `BatchMode`, and a pinned `known_hosts` holding slot A's ED25519 key. Each session runs in its own process group and is killed whole at 90 s.
- **Load:** the same mix as B0-24a, so the two compare directly. Two workers each run one session every 6 s, rotating clone, fetch and push. That is about 20 sessions a minute and about 28,800 a day.
  - A push commits a new file on `main`'s tip and pushes it to `refs/heads/b024a/<n>`. `main` never moves, so clone and fetch keep reading the same tip.
- **A session succeeds** when git exits 0. For a push, the remote's report must also name the ref as updated, and the push then counts as **acknowledged**.
- **Writes are checked against the log, not the refs:**
  - An acknowledgement checker tails the repository leader's `/log` every minute (the test route `tests/am1/hosted/lib.mjs` `logFrom` reads). Each entry's `refs` list gives `[name, new]`.
  - Every acknowledged (ref, commit) must appear in a committed entry. A push the client saw fail is looked up there too and reported, as B0-24a found five.
  - A deleter removes verified branches over HTTPS in batches of 50 every 5 minutes. That keeps the ref count near 100, so clone and `ls-refs` times, and with them d, do not grow over the day. Its pushes are not SSH sessions and do not count.
- **Kills:** one every 10 minutes, round robin over sites 0, 1 and 2, 144 in the day. Each kill row records `at`, `open`, the restart time, the first success after the kill on any front, and the orb's clock offset.
- **Readings, fixed before the run:**
  - sessions and success rate, by operation;
  - failures in three classes: in flight on the killed front (the `open` counts), started inside the 2 minutes after a kill, and the background outside every kill window, with the background's own rate;
  - the measured mean session time d, and the d / 1,800 s floor computed from it;
  - acknowledged pushes found in the log (it must be all of them), and failed pushes found anyway;
  - p50, p99 and max session time by operation, and restart and first-success times by kill.
- **Orb pauses:** time the orb was paused is left out of every count and reported. After a pause the next kill is one period away, not a burst of missed ones.

### BF-52's revocation half in the same row

It fits. It runs once, on its own repository, before the 24-hour load starts, so it does not touch the session count. It has the same shape as BF-15 and BF-27 hosted (`tests/m1/results/m1-wp7.md`, BF-15):
1. A key is added. A real SSH push with it is accepted, which is the control.
2. A new bin in `tests/m3/hosted/tools` builds 1,000 format-32.26 pushes. Each has its own request id, its own `refs/heads/q<i>` and the key's fingerprint principal, encoded with `graftyard_git`'s own encoder (`Push::to_wire`).
3. The tools edge's `/commit_many` sends them to the repository's leader with `hold_deps_ms` 8,000, so the first entry holds its dependency read and the other 999 queue behind it.
4. Two seconds into the hold, `DELETE /user/keys/{id}` removes the key.
5. **Pass:** each of the 1,000 outcomes is 401 and no ref moved. A real SSH push and clone with the key then fail with "Permission denied (publickey)".

The queued commands go through the test route, not 1,000 SSH sessions at once. The credential they carry is the SSH key's, and the leader's re-read of the key's `Tokens` row is what refuses them. That is the claim BF-52 makes. One thing to check in the smoke step: whether the tools edge's `/commit_many` finds a repository chain's leader as it found the `Authz` leader for BF-15. If it does not, the bin sends to the leader that `/leader` names.

### Order of work

1. At $0 after the GO: the kill route, the open count, the tools-edge route, the driver, the BF-52 bin, their tests and plants. These go out on one branch for review and merge.
2. **Site day and edge day** on `graft-m3f` from merged main, as `tests/am1/results/install-m3f.md`, "Site day", gives them:
   - with `--test-faults` and `--ssh`, since `ssh.graftyard.dev` depends on this install;
   - with `SHARD_INSTANCE=standard-1` for the row (see the cost below);
   - followed by the tools edge from main.
   This site day also puts main's `idle-stall` (`decisions/DECISIONS.md`) on m3f.
3. **Smoke, about 15 minutes:** 50 sessions, one kill on each site, and a check that `open`, the restart and the log tail all read.
4. BF-52's revocation half, about 10 minutes.
5. The 24-hour load.
6. The report into this file, then teardown.

### Teardown

1. Stop the driver service.
2. `DELETE /user/keys/{id}` for the row's keys.
3. Retire and purge the row's repositories with `tests/fanout/retirenets.mjs` and `purge.py`.
4. Stop shards with `INSTALL=graft-m3f python3 tests/fanout/teardown.py --sweep`. It must name no running shard.
5. Kill each `SshFront` once more with the row's route. Each front stays stopped until `ssh.graftyard.dev`'s next session, so no front bills past the row.
6. The next m3f site day goes back to the install's own `--vars` (`standard-4`).
7. Remove the copied install state (`~/.graft-m3f`) and the tools-token link.
8. Add the row's line to `tests/am1/results/install-m3f.md`.

The Spectrum app, the host-key slots and the Secrets Store are not touched.

### Cost estimate and stops

The prices are the bill's overage rates (`research/cloudflare.md`, Containers and Durable Objects). The day is 86,400 s.

| Item | Basis | Estimate |
| --- | --- | --- |
| Three `SshFront` containers, `basic` (1 GiB, 4 GB disk), up all day | memory 3 × 1 × 86,400 × $0.0000025 = $0.65; disk 3 × 4 × 86,400 × $0.00000007 = $0.07; CPU about 0.1 vCPU-s a session [guess], 28,800 × 0.1 × $0.00002 = $0.06 | $0.78 |
| The network's git cache shard, 1 or 2 containers (warm on two sites) at `standard-1` (4 GiB, 8 GB) | memory 4 × 86,400 × $0.0000025 = $0.86; disk 8 × 86,400 × $0.00000007 = $0.05, each; push CPU 9,600 × 0.2 vCPU-s (DESIGN's push receive) = $0.04 | $0.95 to $1.85 |
| Durable Object rows written | about 10,000 entries × 3 voters × 20 rows [guess] | $0.60 |
| Durable Object duration and requests | members and fronts active about half the day [guess]; about 30 calls a session | $0.75 |
| Workers (edge, front, tools edge) | about 1 M requests and their CPU | $0.40 |
| Spectrum data | about 1.5 GB, inside Pro's 5 GB a month [unverified for Worker apps, K1] | $0 |
| Site day, edge day, smoke, BF-52's half | builds, about 15 minutes of sessions, 1,000 queued commands | $0.15 |
| **Row total** | | **about $3.6 to $4.5** |

At the install's own `standard-4` the shard line is $2.71 per container-day, and the row comes to **about $5.4 to $8.1**, close to the $10 cap. That is why the plan asks for `standard-1` on the row's site day. The shard's size does not bear on SSH reliability for a small repository [inference]. graft-m3f's idle spend was $1.50 on 2026-11-25 (`acctcost.py`, `prefix_usd`). The row's reading counts whatever idle spend falls in its window.

**Stops**, read with `PREFIX=graft-m3f python3 tests/fanout/acctcost.py`:
- every 10 minutes by the driver;
- every hour by the thread's follow schedule.

| Stop | Limit | What happens |
| --- | --- | --- |
| The row, from the site day's start | $10 (`FRAME.md`, the standing queue's per-row cap) | The load stops |
| graft-m3f per UTC day | $40 | The load stops; the row spans two UTC days, and each is checked |
| The account per day | $200 | The load stops |

A row stopped early is reported as stopped, with its hours and readings so far, not as a pass or a fail.

### Window

**Proposed: the site day at 2026-11-30 01:00Z, load from about 01:45Z to 2026-12-01 01:45Z.** This does not overlap the BM-6 drill on `graft-m6a` (00:05Z 2026-11-27 to 2026-11-29).
- **Why not overlap:**
  - BM-6 passes only if "no script version is created". Its checks read `graft-m6a`'s scripts. Still, a site day and the tools edge on `graft-m3f` would create versions in the same account during the drill.
  - The two rows would also share the account's day: the drill at most $20 a day, this row at most $10.
  - Neither would breach a cap, but keeping them apart keeps the drill's readings clean.
- **If the lead wants it sooner:** the row can run inside the drill. Separate installs keep separate caps, and the account takes at most $30 a day from the two of them. The only change is that the drill's "no script version" line must then be read for `graft-m6a` alone.

### The lead's GO and the $0 code (2026-11-26)

The lead merged the plan as main `4942da0f` and gave a staged GO:
- **Reading:** the verdict is the gate as written, 99.9% and 99% on every session, as on 11-01. The three failure classes and the measured d are evidence. A reading between the lines goes into `decisions/OPEN-QUESTIONS.md` with the d / 1,800 s ceiling and the design change that would lift it, such as a front that drains its sessions before it exits on a planned stop. The gate stays.
- **Instance:** m3f's own `standard-4`, not `standard-1`. A smaller shard lengthens d, and d sets the ceiling. The row stop stays $10, read every 10 minutes.
- **Window:** as proposed. The site day is 2026-11-30 01:00Z, and the load runs from 01:45Z to 2026-12-01 01:45Z.
- **Order:** site day and edge day from the main that holds the code, the smoke, BF-52, the 24 hours, then teardown. If the smoke shows anything off, the row stops for the lead before BF-52.

What the code is, for review:
- **The kill:** `workers/site/ssh.mjs` `kill`, served as `SshFront` `POST /kill` (`workers/site/entry.mjs`). It answers only when the version's `SSH_KILL` is `1`, and any other version answers 404. `workers/site/deploy.mjs` sets the variable only with `--test-faults` and `--ssh`, and refuses it through `--vars` or `--var`.
- **The open count:** `connect` counts a session from its banner to its end. A session still waiting for its banner is not counted, because a kill does not end it: it retries and starts the container again. `GET /status` reports the count as `open`, and graft-ops' probe ignores the field.
- **The routes:** the Registry's `POST /ssh_front_kill`, under `test-faults`. The tools edge's `/ssh_kill` and `/ssh_status` (`tests/m1/wp7/edge.ts`) reach each site's Registry object `ssh`, as graft-ops reaches `/ssh_front`. The tools edge's `/commit_many` also takes `leader` and `rids`, because it has no record source for a repository chain. That settles the smoke step's open check by design: the driver names the leader that `statuses` reads.
- **The driver** is `tests/m6/hosted/b024a.mjs`, with commands `setup`, `load`, `report`, `bf52`, `kill` and `drop-key`. The smoke is `load --hours 0.25 --kill-every-min 4`: about 300 sessions and one kill on each site. A cost read that fails three times in a row is also a stop.
- **The reading** is `tests/m6/hosted/b024a-judge.mjs`, which is pure, with `b024a.test.mjs`.
  - The test `/log` lists only the first 8 ref updates of an entry (`workers/site/src/family.rs`, `log_fields`). The driver records any entry that has a new value past that limit, and a missing push is then read by hand before it counts as lost.
  - BF-52's no-ref-moved check uses `ls-remote` over HTTPS for the same reason.
- **BF-52's pushes** come from `tests/m3/hosted/tools` bin `bf52queue`, which uses graft-sshd's fingerprint (SHA-256 of the key blob, checked against `ssh-keygen -lf`) and `Push::to_wire`. A queue control of 10 pushes with no hold and no revocation must be acknowledged first, so the 1,000 401s are the key's.
- **Plant:** `tests/m0carried/plant283.py`, 11 mutants, all caught.

## B0-24a on the Spectrum ingress: results (2026-11-30, `graft-m3f`)

**Verdict: NOT MET.** Stopped at $10 after 17.13 h; kills apart 99.858% against 99.9%; no lost push (6,766/6,766).

The lead's ruling (2026-12-01) gives no 90% credit. `FRAME.md`'s 90% rule is for long-tail targets, not a success rate. The gate reads on every session not in the kill class (`FRAME.md`, "Operator decision, 2026-11-30, B0-24a counts sessions cut by a kill separately", main `06d7c21d`). F170, shed, stall and other sessions all count against it.

| Reading | Value |
| --- | --- |
| Window | load 2026-11-30 06:47:34Z to 23:55:05Z, 17.13 h; stopped by the row's $10 stop at $10.06 |
| Sessions | 20,375; 20,310 succeeded |
| As written | 99.681% (the judge's verdict: between the lines) |
| **Gate: kills apart** | **99.858%** (36 kill-class sessions apart) |
| Kills and F170 apart | 99.946% |
| Pushes | 6,766 acknowledged, all 6,766 in the group log; 1 failed push found in the log anyway |
| Kills | 102, one every 10 min, round robin; 0 kill errors; every kill read the front running with banner `SSH-2.0-graftyard_2` |
| Restart after a kill | p50 6.1 s, p95 19.6 s, max 43.4 s |
| Session time by operation (p50 / p99 / max) | clone 3.70 / 6.65 / 12.2 s; fetch 2.90 / 4.70 / 8.95 s; push 3.77 / 6.33 / 16.8 s |
| Mean session time d | 3.54 s |
| Kill floor d / 1,800 s | 0.197%, so at most 99.80% as written from kills alone |

Raw files, scrubbed, are in `tests/m6/raw/b024a/`:
- `day/summary.json`, `kills.jsonl`, `cost.jsonl`, `state.json` and `intervention.jsonl`;
- `day/sessions.jsonl.gz`;
- `day/classify-final.jsonl`, the classifier's whole-row run, and `day/classify.js.txt`, the classifier itself;
- `day/sshd-lines.json.gz`, graft-sshd's pack, close and keepalive lines from the three sshfront apps;
- `smoke/` and `bf52/`.

### Order of the day

- **Site day d1** from main `a8631a1e`, done at 06:25:21Z (`day-d1.log`). It ran test-faults with `--ssh`, so `SSH_KILL=1` on every site, and built new gitshard and sshfront images.
- **Smoke:** 284 sessions and 3 kills. 2 failures, both in flight at a kill; 95 pushes acknowledged, all in the log.
- **BF-52's revocation half:** pass. The control SSH push and the 10-push queue control were acknowledged. After the key delete at 06:46:03.684Z, all 1,000 queued pushes answered 401 and no ref moved. SSH clone and push with the key were then refused.
- **The load:** 06:47:34Z to the $10 stop.

### Classes

The scratch classifier (`classify.js.txt`) classes each failure by its trace, not its time (the lead, 2026-11-30 12:1xZ).

| Class | Rule | Sessions |
| --- | --- | --- |
| kill | on the killed front (the front its trace reached), a kill-shaped error, ended within 1 s of the kill; each kill takes at most its `open` such sessions, closest first | 36 |
| f170 | waited more than 10 s on one front with no banner | 18: #4587 #4736 #5576 #5578 #6529 #6530 #6796 #6797 #7343 #7430 #14459 #14635 #14636 #15407 #15901 #16088 #16357 #17656 |
| shed | the edge answered "every member asked shed the read" | 5: #11081 (16:06:24); #15912 #15927 #15928 #15957 (20:09:51 to 20:12:21) |
| stall (F175) | the front's graft-sshd connection closed after more than 10 s, the client waited more than 8 s, and its own pack line exited 0 after more than 8 s, or it had no pack line | 5: #7266 #11072 #11275 #11276 #17187 |
| other | anything else | 1: #11428 |

**Attribution of the 29 failures outside the kill class** (the lead's ruling):

| Count | Class | Status |
| --- | --- | --- |
| 18 | F170 | Fixed on main since `e5761d56`; d1's image predates it |
| 5 | shed | F173 and rule 12, now on main, plus F174's leader move |
| 5 | F175 stalls | Open; d2 carries the per-hop counter |
| 1 | other | #11428 |

**Counterfactual, a computed figure and not a verdict:** with the F170 and shed failures removed, 6 failures remain outside the kill class. That is (20,375 − 36 − 6) / (20,375 − 36) = 99.971% of the sessions the gate reads. A rerun from current main is the path to MET.

**Evidence on the kill class:**
- The kill floor is d = 3.54 s, so d / 1,800 s gives 99.80%.
- The 102 kills' `open` counts sum to 41, against 36 kill-class sessions.
- Kills 2, 28 and 37 had sessions open but no failed session in the kill class. Kill 28's two were #5576 and #5578, already waiting on a silent front (F170).
- Kills 33, 45 and 48 had a measured clock offset more than 250 ms from the median of their neighbours' (1,583, 2,470 and 1,047 ms against 1,158, 1,444 and 1,432 ms), so they were timed with that median (the lead, 2026-11-30 15:0xZ).

**Classifier changes during the row.** Both are accepted by the lead and are in `classify.js.txt`:
- **Clock offset per session.** Each session is put on Cloudflare's clock with the smoothed offset of its nearest kill, not one row-wide median. The orb's clock drifted from 0.3 s at 06:57Z to 1.7 s at 16:47Z, and later to 2.7 s, and the median had matched #198 and #11895 to neighbours' traces.
  - #11895 is kill 60's own cut session: trace `df6a6514`, site c, ended 0.13 s from the kill. It is not a separate trace route.
  - #198 is kill 1's, on site a.
- **Harness timeout counts as a remote close.** A harness session timeout (90 s, the driver kills git's process group) counts as the stall rule's remote close. #17187 is a clone stalled for its whole 90 s, which the lead ruled a stall. Without this change it stayed "other".

### The 16:05 to 16:24Z window

There was no deploy in the window. graft-m2b's Member namespaces wrote 295,183 rows in the 16:05 five-minute bucket, and its Durable Object requests were 7,344 at 16:00 and 5,617 at 16:05, against about 1,190 per bucket otherwise. That burst overlaps the window: #11072 and #11081 fall inside it; the 16:16 and 16:23 failures do not. This is an inference, not a cause.

**F171 [measured]:** the export feed's sweep woke idle members.
- **What it did:** each round of the sweep (`workers/site/export_feed.rs` `round`, then `graftyard_lookup::log_rows`, then `learn_voters`) asked `/status` of every bootstrap member on all three sites.
- **Scale in 16:04 to 16:21Z:**
  - one call on each of about 3,220 Member objects per site, about 180 to 590 ms of CPU each (each one an idle-member wake);
  - about 182 s of `/status` CPU on site a, 192 s on b and 85 s on c, nearly all of b's and c's Member CPU.
- **Recurrence:** sweeps came every 35 to 50 minutes, 29 of them by 16:50Z, covering 34% of the row's time.
- **Association with failures:**
  - 11 of the first 16 failures outside the kill class fell inside a sweep, against 5.5 expected (binomial P = 0.005). That includes 7 of 10 F170s and all four in 16:05 to 16:21.
  - Four later F170-shaped failures (18:56 to 19:44Z) fell outside every sweep, so 11 of 20.
  - Session latency inside and outside sweeps is the same: p50 3.49 vs 3.53 s, p95 5.39 vs 5.44 s.
  - So this is association, not cause.
- **Status:** LM-1's fix is on main (`93fb1eb3`).

**F172 and #11081:**
- **What happened:** #11081 is "shed: the leader restarted (cause unknown), and both followers' reads waited out FOLLOWER_WAIT".
  - Repo 3932166's leader object on site a booted again at 16:06:31.389Z with no logged error.
  - Meanwhile the followers' `/read` calls on site b (`5e6e57e3`) and site c (`d73d7f74`), in trace `93b08e2f`, each ran exactly 1,000 ms (FOLLOWER_WAIT) and answered `overloaded`, so `spread_verdict` shed the read.
  - That is our shed, not the platform's "Durable Object is overloaded": no Member invocation ended in an exception or an overloaded outcome in 16:06:20 to 33Z.
  - The archive scan ran only after the boot.
- **The followers were not slow:**
  - Their `/stats` show read grants p50 84 ms on b and 173 ms on c, p99 under 300 ms, and followerLate 0.
  - The 2 to 3 s `/read` and `/raft` walls in Workers Logs are the ticker: wall time counts the member's work for `ACTIVE_FOR_MS`, 3 s, after the reply. CPU per `/read` is 11 ms or less.
  - Member latency here is read from `/stats`, never from Workers Logs walls.
- **The other finding:** the leader's alarm rescanned the stored log (2..=3806, 2.2 MB, growing about 40 KB every 10 min) on every alarm. AM2's fix is on main (`08dc91aa`).

### The 20:09 to 20:12Z sheds

#15912, #15927, #15928 and #15957 are the same shape as #11081, on repo 3932166, around a leadership move:
- Replies to site a's git shard named site b as the leader in term 3.
- Site b's member (`5e6e57e3`) logged `TransferStarted { to: SiteId(0), why: Home }` at 20:11:27.
- From 20:10:59 to 20:11:17, the site a shard's local reads on site a's member got no answer within 2 s, and the last answered `busy` with `forgot {site: 1, term: 3}`.

The lead attributes these sheds to F173 and rule 12 (on main) and F174's leader move. In the same minutes graft-sshd logged three pack lines of 8.8 to 16 s on site a and one of 9.3 s on site c, on sessions that succeeded.

### F175: SSH stalls

The SSH stall class is F175 (`decisions/OPEN-QUESTIONS.md`). Stalls count against the gate.

**Sessions:**
- #7266, a clone at 12:53:16Z on site b;
- #11072, a push at 16:05:53Z on site b;
- #11275 and #11276, a fetch and a push at 16:16:09Z, both on site c's container;
- #17187, a clone at 21:14:24Z on site c.

**Cause [inference]:** a Cloudflare socket hop between the client and graft-sshd stopped carrying the client's bytes, then closed.

**Evidence,** per session, from SshOutbound, SshFront, edge and graft-sshd lines:
- The key lookup reached graft-sshd within about 1 s of the session's start. For every session but #11276, the ref advertisement did too (`GET info/refs`, 200, 0.5 to 1.1 s), and for #17187 also its first `POST git-upload-pack`.
- Then no further request reached graft-sshd for 10 to 88 s. #11276's command never reached it, so it has no pack line.
- Then within about 100 ms:
  - graft-sshd's pack read EOF and exited 0 (the 11.0 to 14.6 s pack lines, and #17187's "exit 0 in 1m28.563s", 30 ms after the harness killed git);
  - its connection closed;
  - SshFront's and the edge's `connect()` ended `ok` (about 600 of about 6,400 per site do; the rest end `canceled`);
  - the client saw "closed by remote host".
- #11275 and #11276 stopped and closed together. While #17187 stalled, the same container served 7 other sessions normally.

**Keepalives kept arriving while git data did not.** graft-sshd closes a connection after 4 missed keepalives at 15 s, that is 60 s. It never closed #17187's 90 s connection, so its keepalive requests were answered while the client's git bytes did not reach it. That points at one direction or one channel of a hop, not a dead socket.

**Ruled out:**
- a member or git-shard stall behind any of them (AM2 checked every member and shard object of repo 3932166, 06:47 to 21:15Z: F174's leader stalls overlap only #11081);
- a console line from SshFront, SshOutbound or the edge;
- a kill;
- every timeout on the path:
  - graft-sshd's 30 s login grace and its 15 s × 4 keepalive;
  - SshFront's `BANNER_WAIT_MS`, 45 s on d1's site code;
  - the client's 15 s `ServerAliveInterval`.

The logs do not say which hop stopped: the edge's `connect()` socket, its RPC socket to SshFront, or SshFront's container TCP port. F175's per-hop byte counter (`ssh-hops`, plant309, on main since `1b6d4bb9`) ships on d2's site day, and d2 classes each stall by it.

**graft-sshd over the whole row**, from all three apps' Workers Logs (no query truncated):
- 9 pack lines over 8 s and 11 connections over 10 s, none without a pack line.
- By hour and site (pack over 8 s / close over 10 s):

| Hour (UTC) | a | b | c |
| --- | --- | --- | --- |
| 12 | 0/0 | 1/1 | 0/0 |
| 15 | 0/0 | 0/0 | 0/1 |
| 16 | 0/0 | 1/2 | 1/2 |
| 17 | 0/0 | 0/0 | 1/1 |
| 20 | 3/2 | 0/0 | 1/1 |
| 21 | 0/0 | 0/0 | 1/1 |
| other hours | 0/0 | 0/0 | 0/0 |

- d1's image predates both EOF lines (`upload-pack: EOF before a request` and `receive-pack: EOF before commands`), so this row has no count of either.

**#11428 stays other.** Its client was cut at 1.7 s, while graft-sshd held its side 76 s with no pack line until "closing a connection after 4 missed keepalives". An SshFront close does not reach the container's connection. This is minor, and nothing is built for it.

**Site b's front at 21:38Z** showed no running instance. That was kill 89, not an outage: destroyed at 21:37:34.8Z, restarted in 1.2 s, and graft-sshd serving again at 21:37:37.8Z.

### The harness intervention, and F168

At 07:55Z, six idle `standard-4` gitshard containers were torn down through a scratch Worker: three on network 3932164 (the smoke's) and three on 3932165 (BF-52's). No `graft-m3f-*` version changed (`day/intervention.jsonl`). This is F168's second hosted case of shards staying up 6 h after a site day (`decisions/OPEN-QUESTIONS.md`, F168; AM2's fix, plant299).

### Teardown (2026-12-01)

1. **The load service** stopped at 23:55Z, and no orb service of this thread runs.
2. **The row's keys:** the day's and the smoke's dropped (`DELETE /user/keys`, 204 each); BF-52's was deleted by its own run.
3. **The network's three git shards** (`git#0..2#net:3932166`) were torn down at 00:07:25 to 27Z through a scratch Worker named outside `graft-m3f-`, as at 07:55Z. Each answered 200, and the Worker was deleted at 00:07:28Z. The site versions before and after were the same: a `5ad390b0`, b `40ea198b`, c `02ff60db`.
4. **Each site's front** was destroyed with the tools edge's `/ssh_kill` at 00:07:43Z.
5. **Checks:** no `graft-m3f` gitshard or sshfront container was running at 00:08:22Z, nor at 00:09:40Z.
6. The row's repositories stay for d2's comparison and the lead's purge.

## B0-24a d2, the stop row, and the m3f incident (2026-12-01, `graft-m3f`)

**Verdict: VOID.** The lead stopped d2 when a loop in d2's site code was burning the install. Nothing is judged from it.

### d2 so far

| Reading | Value |
| --- | --- |
| Site day | from main `61df3690`, 00:15:10Z to 00:38:35Z (`day-d2.log`); site, edge and tools-edge exits 0; versions: site a `d3188a1f`, b `3f1477fe`, c `d7895313`; edge `445e1564`; tools edge `24d37d3e`; sshfront image tail `4a032077dcb3`; `SSH_KILL=1` on every site; crons `[]` |
| Row | repo:3932167 (`m3-member/b024a-12010040`); load from 00:41:26Z with `--kill-mode stop` every 10 min; the lead stopped it at 01:04:05Z |
| Sessions | 442, 0 failed (clone 147, fetch 148, push 147) |
| Session time (p50 / p99 / max) | clone 3.87 / 6.69 / 15.1 s; fetch 2.90 / 5.45 / 6.92 s; push 3.89 / 5.06 / 5.50 s |
| Stops | 2 (site 0 at 00:51:29Z, site 1 at 01:01:29Z), both with 0 sessions open; the next front answered in 18.0 s and 7.1 s (`d2/kills.jsonl`) |
| Front gone to replaced (`d2/fronts.jsonl`) | site 0: `running:false` at 00:51:27.5Z, running again at 00:51:45.5Z; site 1: 01:01:28.0Z, then 01:01:34.0Z |
| Pushes | 147 acknowledged, 147 in the group log. The driver's report lists #443 as lost only because its checker stopped first: #443 was acknowledged at 01:03:58Z and is entry 160 of repo:3932167's log (01:04:01Z), read from site 2's member at 01:28Z |
| ssh-hops lines (F175's counter) | 454 (a 153, b 164, c 137); 436 end with `upEnd` "This WritableStream has been closed.", 10 with `closed`, and 8 with "Can't read from request stream because client disconnected."; `downEnd` is always `closed`; ms p50 3.6 s, p99 5.9 s, max 7.5 s |
| Spend | the row's own reading was $2.09 at 01:01:52Z; graft-m3f spent $3.33 by 01:13Z, and nothing from 01:15Z |

Raw files, scrubbed, are in `tests/m6/raw/b024a/d2/` and `day-d2.log`.

### The $2 watcher

It fired. At 01:01:50.4Z it read the row's $2.08 from `cost.jsonl` (01:01:44Z), sent SIGTERM to the load's two processes and wrote `{costStop: 2.08}` to `fronts.jsonl`. The orb service supervisor ran the load under a restart policy: `amp-svc-b024a-stop` "Deactivated successfully" at 01:01:50Z, then "Scheduled restart job, restart counter is at 1" and started again at 01:01:52Z. The driver resumed from `state.json` ("load start/resume: n=402 kills=2", `d2/load.out`). The watcher stops only once, so it did not stop the load again. The lead stopped both services at 01:04:05Z.

The lag made it worse: cost lags spend by minutes, so $2.08 at 01:01:44Z was already $2.78 at 01:06:56Z. The next row's watcher therefore (a) writes `stopped` into the driver's `state.json` before SIGTERM, so a restarted driver reads "already stopped" and exits, and (b) stops on the install's Durable Object requests per minute as well as on cost.

### The incident: a resume loop on idle groups

**Timeline (UTC)**
- 00:16–00:35: d2's site rollout. Member rows written per 5-minute bucket per site go from 650 (00:30) to 12.7k (00:35), before any load.
- 00:41:26: d2's load starts. Rows written per bucket per site: 27k at 00:40, 39k at 00:45, 49k at 00:50, 58k at 00:55, 62k at 01:00. Site a's Registry wrote 39–56k per bucket.
- 01:04:05: load stopped; the burn did not change (Member DO requests about 61–66k a minute through 01:10). graft-m3f spent $2.78 by 01:06:56, about $6.7/h with no load.
- 01:10:55: the lead rolled the three site scripts back to d1's versions (a `5ad390b0`, b `40ea198b`, c `02ff60db`, 100% each) through the deployments API, with no new code. DO requests per minute: 14.7k at 01:11, 265 at 01:12. Site a's alarm tail ended by 01:13 (381 alarms at 01:12, 0 after). The export feed planned 580, 400 and 168 entries, then reported "idle" from 01:13:00. From 01:15, rows written were 0 on every site's Member and 24–40 on site a's Registry, and spend was $0.00.

**Cause: F173's boot resume** (`Host::restore` → `Member::resume`, `workers/site/src/host.rs`, in d2 and not in d1). AM2 reached the same reading independently from the raft log.

1. **A woken leader resumes and writes.** At restore, a member whose `led_term` equals its term calls `m.resume`. That goes through `lead_or_resume` to `become_leader(true)`, which appends two `Noop` entries. On idle repo:3932163, AM2 read noop pairs 31–32 through 41–42 in term 2, every few minutes, with no client.
2. **The write keeps it awake.** Applying the noops arms `Family::fold_alarm_ms(leading)`: 61 s for the Names, Tokens and audit families, 50 ms for a repository leader. Each alarm finds the member leading, so it ticks:
	- `apply_site_modes` → `view::refresh_beside`: a `/view` on site a's Release member, plus `/site_modes`, `/site_fault` and `/gate` on all three sites' Registries;
	- a `/raft` heartbeat to the b and c followers;
	- `report_commit` → `/export_report`.

	Between alarms the object is evicted. The next alarm restores it, and it resumes again. In d1 a restored member stays a follower, its alarm reaches `keep_led`, and `needs_leader` is false, so it arms nothing and sleeps.
	- Object `ea123d70` (site a) got one `/status` at 00:48:41, then 36 alarms about 61 s apart until 01:10:23, and no other request.
	- Object `b4888ead` logged its restore at 00:38:15 ("release: version tag … this member runs as the oldest release"), got `/status` at 00:38:19, then alarms about 61 s apart until 01:10:23.
	- From 01:07 to 01:09, site a's Member alarms reached about 1,900 objects in 2 min, with wall time p50 4.3 s and max 11 s. Sites b and c had 0 alarms: followers do not resume. They received about 1,100 objects a minute of `/raft`, all from site 0.
3. **The export feed recruits more groups.** Each resume's noops move the chain's commit. The leader reports it, and the next feed round plans the chain (up to 200 a round, a round every 10–12 s). The round's `graftyard_lookup::log_rows` asks one `/status` per chain, to the cached leader or else the first bootstrap member, which is site a's. That wakes the member, which resumes in turn.
	- Every trace that carries site a's `/status` starts at a `graft-m3f-prsync-a` queue message: the feed's next-round message.
	- One trace holds 200, 200 or 174 `/status`, the round's "planned=200 read=200". Every round logged `probed=2/2`, so the sweep added nothing.
	- `/status` into site a per minute: 6 at 00:20, 201 at 00:30, 395 at 00:50, 779 at 01:05.

	d1's feed has the same read path (it asked all three bootstrap members). It reads only chains whose commit moved, though, and in d1 an idle chain's commit never moves.

	`/raft` and `/view` add cost per looping group but recruit none. `/raft` wakes followers that do not resume, and `/view` goes only to site a's Release members.

**Fix (operator-approved):** remove the restore-time resume and keep F173's ReadIndex resume and F174's rule 12 (AM2, `f173-no-boot-resume`). Noop-only commits not triggering `report_commit` goes to LM-1's report-guard work. No site day on graft-m3f until that fix is on main, and the loop must be gone for 15 min before any row runs.

### Teardown

- The load and watcher services were stopped at 01:04:05Z.
- The network's three git shards (`git#0..2#net:3932167`) were torn down at 01:04:44–45Z, 200 each, through a scratch Worker named outside `graft-m3f-`, deleted at 01:04:47Z (`d2/teardown.jsonl`).
- Each site's front was destroyed with `/ssh_kill`. No gitshard or sshfront container was running at 01:05:20Z.
- The row's key was dropped at 01:30Z (204).
- The repositories stay, by the lead's order.

## B0-24a d3, the stop row rerun after the boot-resume fix (2026-12-01, `graft-m3f`)

**Stop row: PASS.** 1,255 sessions, 0 failed; 6 planned stops, 0 sessions failed at any of them; 418 pushes acknowledged, 418 in the group log. **Destroy control:** 256 sessions, 1 failed, in flight at the second SIGKILL. That is the kill floor the plan expected.

### Site day, the loop gate, and the roll-forward

- **Site day d3** from main `3e960e32` (the boot-resume fix, AM2's `e79fd2f9`, and the driver stop fix `6d5a1374`), `--test-faults --ssh` as for d2 (`day-d3.log`). Site, edge and tools-edge exits were all 0.
  - Sites: a `1f11c6ca`, b `f03401fa`, c `f204ad9d`, rolled 02:53:04–02:53:23Z. Edge `f7e61176`, tools edge `528f4ac9`.
  - The images are d2's: gitshard `c8cd9817…`, sshfront tail `4a032077dcb3`. `SSH_KILL=1` on every site; crons `[]`.
- **The first gate failed on one reading, so the sites were rolled back to d1's versions at 03:10:31Z** (a `5ad390b0`, b `40ea198b`, c `02ff60db`), by the lead's standing order (`d3/gate-first.json`, 02:54–03:09Z).
  - Alarms under 20/min held (0 in every minute). No minute was over 2,000 (max 921). ea123d70 and b4888ead had no alarm after their first wake.
  - "Not rising" failed: the median of the first 5 minutes was 54, of the last 5 minutes 813.
- **Why "not rising" failed: the export feed's sweep, not a loop.** From 03:02 the feed's rounds probed about 50 chains each, up from 2. Each probed chain costs a `/status`, a `/log_rows` and a `/site_fault` on site a, with no alarm, no `/raft` and no `/view`.
  - These sweep phases come about every 47 min and last about 15 min: 01:26–01:42Z (max 1,899/min), 02:15–02:29Z (1,568, on d1's versions, ending on its own), and 03:02–03:16Z (967, on the fix).
  - Each one's probed counts round by round are the same sequence (66/66, 45/48, 49/50 …).
  - **Correction to the d2 section above:** what it calls the feed's catch-up at 01:26–01:42Z was this sweep phase. It planned chains only because the loop had moved their commits.
- **The lead's amended gate:** readings 1, 2 and 4 are kept and judged every minute. "Not rising" is replaced by "every run of minutes over 300/min ends, back under 100/min, within 20 min", because a loop never ends and the sweep does. A window that catches a sweep phase extends until the phase ends.
  - The script (`m3f-loopgate.py`, scratch) was checked on two past windows before use. The loop window, 00:33–01:10Z, fails all four readings: one run still open after 37 min, max 68,503/min. d1's sweep, 02:10–02:35Z, holds: one run, 02:15–02:30, max 1,568.
- **Roll-forward** to the fix's versions at 03:12:29–30Z through the deployments API, annotated "roll forward to the no-boot-resume site day d3".
- **Amended gate, 03:13–03:28Z: holds** (`d3/gate-amended.json`).
  - Site a's Member alarms were 0 in every minute.
  - The busiest minute was 898.
  - One run over 300/min, 03:13–03:16Z (max 898). It was the tail of the 03:02 sweep phase, 14 min in all.
  - ea123d70 and b4888ead had no events.

### The row

The row is repo:3932168 (`m3-member/b024a-12010329`):
- Setup at 03:29:31Z, then load from 03:29:31.989Z for 1.05 h with `--kill-mode stop` every 10 min, until 04:35:19Z.
- Then the destroy control on the same repository, 04:35:19Z to 04:50:43Z, with 2 kills.

The watcher ran as its own service. It would stop on $2 of row cost, or on Durable Object requests (a 5-min median over 5,000 or any minute over 10,000). It never fired.

| Reading | Stop row | Destroy control |
| --- | --- | --- |
| Sessions | 1,255, 0 failed | 256, 1 failed (in flight at kill 2) |
| Session time p50 / p99 / max | clone 3.76 / 5.94 / 6.15 s; fetch 2.98 / 5.26 / 6.30 s; push 3.90 / 5.70 / 14.4 s | clone 3.95 / 8.58 s; fetch 3.10 / 6.93 s; push 4.00 / 7.94 s |
| Pushes | 418 acknowledged, 418 in the log | 85 acknowledged, 85 in the log |
| Kills | 6 planned stops; sessions open at the kill: 0, 0, 0, 0, 1, 1 | 2 destroys; open 0 and 1 |
| Banner timeouts (F170 on clients) | 0 | 0 |
| DO requests per minute (watcher) | highest 5-min median 2,133, highest minute 2,355 | — |
| Row cost | $0.52 at 04:29:55Z | $0.66 at 04:45:32Z (from the row's start) |

graft-m3f's spend from 03:29:31Z to the end of teardown was $0.80 (`acctcost.py`).

The control's failure is #235, a fetch that started at 04:47:18.187Z. It ended with "Connection closed by … port 22" 0.02 s after the SIGKILL of site 1's front (04:47:19.488Z on the orb's clock).

**Each stop, from graft-sshd's own container log lines** (`d3/stops-from-container-logs.json`; the kill's time is the tools edge's `at`):

| Stop | Site | Open | Drain started | Container gone | Replacement graft-sshd up | Front banner again (driver) |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | a | 0 | 0.0 s | 0.0 s, exit 0 | 3.2 s | 3.8 s |
| 2 | b | 0 | 0.0 s | 0.0 s, exit 0 | 0.6 s | 1.0 s |
| 3 | c | 0 | 0.0 s | 0.0 s, exit 0 | 3.5 s | 4.2 s |
| 4 | a | 0 | 0.0 s | 0.0 s, exit 0 | 3.7 s | 4.5 s |
| 5 | b | 1 | 0.0 s | 0.0 s, exit 0 | 3.8 s | 4.3 s |
| 6 | c | 1 | 0.1 s | 2.1 s, exit 0 | 3.1 s | 3.9 s |

Each stop logged "draining: listener closed, waiting up to 1m0s", then "drained: every connection ended" and "Container exited (code: 0)". So every stopped container was gone within 65 s, the slowest in 2.1 s.

The watcher's 2-s `/ssh_status` samples (`d3/fronts.jsonl`) caught no `running:false` for stops 2 and 6. Those two containers were down for 0.6 s and about 1 s, between samples. The readings for them come from the container logs above. The Containers instances API keeps only each application's current instance, so it has no reading of an earlier one.

**ssh-hops (F175's per-hop counter).** d3's site build logs it on every SSH session. A filter on `source.kind` in the Workers Logs query matches nothing, so the counts here come from reading every `cf-worker` line of the three sites in 2-min chunks, none capped (`d3/ssh-hops.json.gz`).

| Reading | Stop row | Destroy control |
| --- | --- | --- |
| Lines | 1,265 (a 447, b 401, c 417) | 266 |
| upEnd "This WritableStream has been closed." | 1,228; all four byte counts balanced on 1,228 of 1,228 | 255; balanced on 254 of 255 (the 255th is below) |
| upEnd `closed` | 27 | 8 |
| upEnd "Can't read from request stream because client disconnected." | 10 | 3 |
| ms p50 / p99 / max | 3.7 / 6.0 / 45.5 s | 3.8 / 7.1 / 8.7 s |

- "WritableStream has been closed" is the normal end: the edge's side closed after the client closed its own, with every byte the client sent reaching the container and every byte the container sent reaching the client. The 1,228 balanced lines confirm it.
- The control's one unbalanced line is site b at 04:47:22.671Z, 1.1 s, `edgeIn` 3,454 against `portOut` 3,226 bytes. That is #235's session, cut by the SIGKILL.
- The 45.5-s line (site b, 04:18:57 to 04:19:43Z) ends "client disconnected". Its bytes stopped moving 4.2 s in, and no session failed. It is a client whose connection was not closed for about 41 s after git finished. Session #983 (a push started at 04:18:53Z, 4.8 s, acknowledged) is the nearest in time; the line itself names no session.

**graft-sshd's EOF lines** (from the three sshfront applications' container logs, 2,474 lines in the stop row and 518 in the control, no query capped):
- `upload-pack: EOF before a request`: 0 in the stop row, 0 in the control.
- `receive-pack: EOF before commands`: 0 in the stop row, 0 in the control.

### Outside SSH connects

From 01:16 to 01:33Z, and again at 05:04:27Z, graft-m3f-edge logged connects on ssh.graftyard.dev that were not this row and not the lead's watchdog, which never opens TCP there. None completed an SSH session. Each one starts the front it reaches, which then runs for `IDLE_MS` (1 h), at about $0.14/h per front at worst. No action was taken; a front found up with no row planned is destroyed.

### Teardown

- **Services.** Row and watcher were stopped at 05:00Z.
- **Shards.** `git#0..2#net:3932168` got `POST /teardown` at 05:03:19Z through the scratch Worker `b024a-d3-teardown-scratch`, named outside `graft-m3f-`. All three answered 200 `{"torn_down":true}`. The Worker was deleted at 05:03:21Z (`d3/teardown.jsonl`).
- **Fronts.** `/ssh_kill` on all three at 05:03:33–35Z. An outside connect restarted site b's front at 05:04:25Z, and it was destroyed at 05:05:33Z.
- **Key.** Dropped, answered 204.
- **Check.** At 05:06:02Z no graft-m3f container was running: every sshfront and gitshard instance was `failed` or `stopped`.
- **Kept.** The site versions stay on the fix: a `1f11c6ca`, b `f03401fa`, c `f204ad9d`. The repositories stay.

## B0-24a d4, the 24 h row from main `0b7e0a02` (2026-12-01, `graft-m3f`)

**Verdict: NOT MET, stopped early.** The lead stopped the row at 08:41:18Z, after 2.08 h. At the background rate it showed, it could not reach 99.9%, and it was the second B0-24a row in a row to fail with banner timeouts in its background class. The readings are the row as stopped. They are not a 24 h result.

### Site day, the loop gate, and the roll-forward

- **Site day d4** from main `0b7e0a02` (d3's results, AM2's follower-resend fix `f468163a`, and the driver stop fix `6d5a1374`), `--test-faults --ssh` (`day-d4.log`). Site, edge and tools-edge exits were all 0.
  - Sites: a `9b7c3dbe`, b `95a7c2b2`, c `c740474c`, rolled 05:52:43–05:53:03Z. Edge `2afd1dc7`, tools edge `92f5119e`.
  - The images are d3's: gitshard `c8cd9817…`, sshfront tail `4a032077dcb3`. `SSH_KILL=1` on every site; crons `[]` on all five scripts; `meta/ssh` slot A; every `ssh_status` 200.
  - Outside connects had left three fronts up. All three were destroyed at 05:57:26–28Z, before the gate.
- **The first gate, 05:54–06:10Z, failed on one reading.** Site a's Member alarms were 98, 184 and 72 at 06:00–06:02Z, and 0 in every other minute. Every other reading held:
  - no minute was at 2,000 or more (max 1,290);
  - both runs over 300/min ended: 06:00–06:02Z (the alarms), and 06:05–06:16Z (the export feed's sweep phase, with about 340 Member objects on site a, `/log_rows` and `/status`, `probed=66/66`);
  - ea123d70 and b4888ead were quiet.
- **Rollback** to d3's versions (a `1f11c6ca`, b `f03401fa`, c `f204ad9d`) at 06:12:50–51Z, by the GO's standing order.
- **The cause, [inference]: the site cron fired after the site day had cleared it.** The lead ruled that an F row follows if it happens again on a later site day.
  - The site day cleared the crons on all five scripts. It read `crons []` at 05:56:48Z, and the schedules API still read `[]` at 06:12Z and 06:19Z.
  - Workers Logs still shows `scheduled` events for `*/15 * * * *` in the 06:00 slot: site b at 06:00:15Z and 06:00:43Z, site a at 06:01:26Z and 06:02:02Z (two events), and none on site c.
  - On site a that cron ran the sweep (`GET /sweep` at 06:00:11Z, its report at 06:01:26Z), then `fold_audit::run`. The fold audit's 24 h refold was due on d3's four kept repositories: `fold audit refold` on repo:3932165, 3932166, 3932167 and 3932168 at 06:01:57–06:02:03Z. Those refolds are the alarms, on 9 Member objects.
  - The events are observed. That the schedules clear took effect late is an inference: the cron's own state was not read.
- **Roll-forward** to d4's versions at 06:19:40–41Z (the lead's ruling (a)).
- **The rerun gate, 06:20–06:35Z, held.**
  - Site a's Member alarms were 0 every minute, and requests were 19–55/min.
  - No run went over 300/min, and ea123d70 and b4888ead were quiet.
  - No `scheduled` event fired on any of the five scripts from 06:19 to 06:36Z, so the 06:30 slot the lead named was empty.

### The row

The row was repo:3932169 (`m3-member/b024a-12010636`), loaded from 06:36:54.501Z. It ran a destroy kill every 10 min, round robin, with `--row-from` 05:33:54Z (the site day's start), so the $10 row stop counted the day. The watcher ran as its own service: $10, or Durable Object requests over a 5,000 five-minute median or 10,000 in any minute. It never fired. The driver was stopped by SIGTERM at 08:41:18Z on the lead's order and stored `stopped`.

| Reading | d4 |
| --- | --- |
| Sessions | 2,464, 7 failed |
| Kills | 12, 0 kill errors; sessions open at the kills: 4 in all; restart p50 11.4 s, max 35.8 s |
| Failures in flight at a kill | 3: #594 (kill 3, site c), #1784 (kill 9, site c), #2376 (kill 12, site c), each ended 0.00–0.03 s after its kill |
| Failures outside every kill | 4, all banner timeouts at the client's 30 s: #870 and #871 (07:20:40Z), #2050 and #2051 (08:20:09Z) |
| **Gate: kills apart** | **99.84%** ((2,464 − 3 − 4) / (2,464 − 3)) against 99.9% |
| Session time p50 / p99 / max | clone 3.82 / 5.69 / 8.70 s; fetch 3.03 / 4.18 / 5.80 s; push 3.85 / 5.14 / 7.71 s |
| Pushes | 819 acknowledged, 819 in the group log |
| DO requests per minute (watcher) | 5-min median about 1,000 at load; highest minute 2,106 |
| Row cost | $1.12 at 08:37:42Z (driver); graft-m3f $1.18 from 05:33:54Z to 08:45Z (`acctcost.py`, `prefix_usd`) |

- **The acknowledged-push check.** The SIGTERM ended the driver's log checker before its last pass. Its last pass had read to index 847 at about 08:40:18Z, so the first report listed six pushes acknowledged after that (#2447 to #2462) as lost.
  - After teardown the group had no leader. The log was read from each member with `LOG_SITE`: sites a and c hold all six, committed at indexes 848–854; site b answered no entries.
  - Those entries were appended to `d4/logged.jsonl` (each marked `readAfterStop`), and the report reads 819 of 819.
- **The background class is F177**, not the F170 the first reading named. The echo probe below traced F177 to a dead band of source ports upstream of this client orb; d4's driver logged no source ports, so tying these four to it is [inference]:
  - **Which front:** #870 and #871 reached site b's front; #2050 reached site a's; #2051 reached site b's. Each edge `connect()` trace holds exactly one `SshFront` event.
  - **Its state:** each front was warm. It had been running since its restart at 07:17Z (b) and 08:17:01Z (a). The watcher's 2-s samples show no `running:false` near the failures. graft-sshd's container lines show it serving other sessions seconds before and after.
  - **The bytes** (`d4/ssh-hops.json.gz`, every `cf-worker` line of the three sites in 2-min chunks, 2,509 hops lines, none capped):
    - graft-sshd's 21-byte banner and its 800-byte key exchange (`edgeOut` 821) were written into the edge's socket within 60–153 ms;
    - the client's 22-byte version line came up (`edgeIn` 22), and nothing more;
    - the session ended "Can't read from request stream because client disconnected." at 55.4–55.8 s.
  - **Reading:** OpenSSH sends its key exchange only after it reads the server's version, so the client never received bytes the edge had written. The edge writes the banner and awaits that write before it starts the pipes [inference: below the Worker].
  - **F170's bounds never fired.** There is no `ssh: site N's front …` line and no `SshFront: no SSH banner` line in the row: the banner came in under 0.2 s.
  - **Both workers at once:** the second pair hit two different fronts, so what the two sessions shared was the client-to-edge path, not a front.
  - **The kill:** "4 min after a site-0 kill" is not the cause [inference]. #870 and #871 never touched site a, and with a kill every 10 min, every session is within 10 min of one. d1's 18 F170-class sessions fell 1.1 to 9.7 min after their kills.
  - **d1's shape:** the same. Each was an edge `connect()` canceled at 40–56 s, with a warm front's session canceled at about 55 s (for example 11:27, 12:15, 12:29 and 19:05Z on 2026-11-30). d1's image had no `ssh-hops` to show the bytes.
  - **Stop and destroy kills:** d3's stop row had 0 of these in 1,255 sessions over 1.05 h. At d4's rate of about 1 pair per hour, that has a probability of about 0.35 by chance, so it says nothing about the kill mode. These sessions were on fronts that were not being killed.
  - **Sweep phases:** both pairs fell in or at the edge of export sweep minutes (07:21Z, 08:18–08:30Z), as 11 of d1's first 16 failures did. That is a weak association and it is not tested.
- **Sessions that sent only a version line.** 12 hops lines show a client that sent 22 bytes or fewer:
  - the four failures above;
  - six of 0 bytes ending `closed` within 4 s, clients that closed before sending anything;
  - two long ones of 0 bytes at 08:32:57Z (70.8 s) and 08:36:15Z (44.1 s), and one at 06:42:59Z (285 s). None matches a driver session, so these were outside connects to `ssh.graftyard.dev`.

### Teardown

- **Driver and services.** SIGTERM at 08:41:18Z; `b024a-d4row` and `b024a-d4watch` stopped; both schedules cleared.
- **Shards.** `git#0..2#net:3932169` got `POST /teardown` through the scratch Worker `b024a-d4-teardown-scratch`, named outside `graft-m3f-`, at 08:42Z. All three answered 200 `{"torn_down":true}`, and the Worker was deleted.
- **Fronts.** `/ssh_kill` on all three at 08:42:32–34Z.
- **Key.** Dropped, answered 204.
- **Check.** At 08:43:24Z no graft-m3f container was running.
- **Later.** Outside connects started all three fronts again (edge `connect()` at 08:50:52, 09:05:43 and 09:24:18Z). They were destroyed at 09:33:54–56Z on the lead's watchdog, and 0 were running at 09:34:22Z.
- **Kept.** The site versions stay on d4's (a `9b7c3dbe`, b `95a7c2b2`, c `c740474c`). The repositories stay.

## The F177 echo probe (2026-12-01, `graft-m3f`)

The lead's GO, with a $2 stop. It used no new product, no Spectrum plan change, no new site or edge version, and the same client orb as d4's driver. Scratch files only; the counts below are from them.

- **Shape.** For 3 h, 09:54:10Z to 12:54:11Z, it ran two paths, each with 2 workers opening a fresh connection about every second.
  - **Spectrum path:** a TCP connection to `ssh.graftyard.dev:22`, through the Spectrum app, the edge's `connect()`, an `SshFront` and graft-sshd. The client sent OpenSSH's version line at once and read until the banner and key exchange (821 bytes) arrived.
  - **Control path:** a TLS WebSocket echo to a scratch Worker on workers.dev, through Cloudflare's HTTP edge and not Spectrum.
- **Spectrum path: 16,522 sessions, 6 failed**, every one in d4's shape: connect ok, then no byte in 30 s.
  - The failures came in pairs: 10:34:24.075Z and 10:34:24.909Z, 10:40:25.997Z and 10:40:27.286Z, 12:52:32.600Z and 12:52:33.443Z.
  - Each failed session's `ssh-hops` line reads `edgeOut` 821, `edgeIn` 22, ending "client disconnected" at about 55 s.
  - Sessions that worked: p50 327 ms, p99 434 ms, max 1.18 s.
- **Control path: 18,742 sessions, 15 failed**, each a TLS handshake timeout at 10 s, mostly in pairs: 10:00:52/53, 10:33:52/56, 10:34:15/16, 11:31:49/50, 11:45:45/46, 12:26:00/02, 12:34:47 and 12:46:01/03Z.
  - This run logged no source port on the control path.
- **The source ports [measured].** All 6 failed Spectrum sessions used local ports 51002–51016, and none of the 16,516 that worked used a port from 51001 to 51020.
- **The hand-bound port test.** After the probe, I bound each source port by hand:
  - ports 51001–51020 opened TCP and then got no reply byte, from `ssh.graftyard.dev:22`, from `github.com:22` (not Cloudflare) and from `cloudflare.com:443`;
  - ports 51000 and 51021 and up answered everywhere.
  - The orb has no NAT or filter rule on those ports, so the drop is upstream of it [inference about where].
- **Reading.** F177 is a dead band of source ports in the client orb's network, not the product and not Spectrum. A session fails whenever the kernel picks one of those 20 ports. Pairs happen because the two workers open about 1 s apart and get neighbouring ports. d1's and d4's background classes fit it [inference: neither logged ports]; their NOT MET verdicts stand as recorded.
- **Harness change.** B0-24a's driver and the SSH scripts now reserve 51001-51020 before they connect, and log each SSH connection's source port (`decisions/OPEN-QUESTIONS.md`, F177).
- **Cost.** graft-m3f `prefix_usd` $0.20, 09:54:10Z to 13:05Z (`acctcost.py`).
- **Teardown.**
  - Probe services stopped; scratch Worker deleted (its URL answers 404).
  - Fronts destroyed. Outside connects and then the port test itself restarted them, so they were destroyed again.
  - 0 sshfronts running at 13:12:07Z.

## The F177 confirmation probe and the port survey (2026-12-01)

- **The confirmation probe** ran on the lead's GO from 13:15:15Z to 14:20:08Z, in the echo probe's shape, with 51001-51020 reserved and the source port logged on both paths. Its guard stopped it at the first failure.
  - Spectrum path: 5,993 sessions, 0 failed. Control path: 6,784 sessions, 1 failed. No session used a port from 51001 to 51020.
  - The failure was worker 1 at 14:19:56.832Z, source port **49955**, whose TCP connect timed out at 10 s.
  - Bound by hand straight after, 49955 timed out against the echo Worker, `github.com:22` and `cloudflare.com:443`. Ports 49953, 49954, 49956 and 49957 worked.
  - Cost: graft-m3f `prefix_usd` $0.12, 13:15Z to 15:17Z.
- **The survey [measured].** On the lead's GO, at $0, every source port of the orb's ephemeral range, 32768 to 60999, was bound by hand and tested against `github.com:22` (an SSH banner byte) and `cloudflare.com:443` (a TLS handshake), with a 3 s timeout and 24 ports at a time. It ran twice, 31 minutes apart: pass 1 from 15:20:55Z to 15:24:28Z, and pass 2 from 15:55:02Z to 15:58:36Z, which resolved `github.com` to a different address. A port counts as dead only when it fails both destinations in both passes.
  - **22 ports are dead, and the two passes agree exactly:** 49152, 49955, and the band 51001-51020.
  - **No port failed only one destination,** in either pass.
  - **Two shapes:**
    - 49152 and the band open TCP and then get no reply byte, which is d4's and the echo probe's shape.
    - 49955 never completes its TCP connect.
  - **11 ports could not be bound in either pass, because the orb's own sockets held them,** so they were not tested: 34007, 36074, 36746, 39840, 45338, 45392, 48510, and 58321 to 58324. The kernel never hands out a held port, so a session cannot pick one while it is held.
  - Every other port answered both destinations in both passes.
- **Harness change.** `DEAD_PORTS` in `tests/m6/hosted/b024a.mjs` and the list in `ssh-ports.sh` now hold the whole dead set, `49152,49955,51001-51020`, in the kernel's syntax. The load and the SSH scripts reserve all of it or stop. `b024a.test.mjs` fails when the band is held without the two single ports, or when the two lists differ.

## B0-24a d5, the 24 h row with the whole dead port set reserved (2026-12-01, `graft-m3f`)

**Verdict: NOT MET.** The load ran 5.63 h, from 17:57:42.308Z to 23:35:32.362Z, when it was stopped by hand with SIGTERM. Kills apart it reads **99.79%** (6,615 of 6,629) against 99.9%. **No acknowledged push was lost: 2,204 of 2,204.** The row is recorded whole, not cut at its 18:09Z stop (the lead's ruling).

**Most of the failures were the harness [verified].** 9 of the 14 are sessions in flight at a kill that hung 45 to 62 s instead of closing. The cause was the SSH dialer `b024a-dial.mjs`, which was new in d5. If those 9 had closed at their kills as d1–d4's did, the row reads 5 failures in 6,620 = **99.92%** [inference: it was not run with the fixed dialer]. Two of those five, #800 and #1671, are the same dialer's address-family fault, which the same fix removes. That would leave 3 in 6,618 = 99.95% [inference].

### Site day and the edge deploy

- **Site day d5** (`day-d5.log`), main `a03c926a` (the F177 survey's dead set, `49152,49955,51001-51020`), `--test-faults --ssh`, 17:08:51Z to 17:30:46Z.
  - Sites: a `9c5b6898`, b `d47f2500`, c `a7a64e09`. Tools edge `1f309117`. Images: gitshard `7212e29a…`, sshfront tail `4a032077dcb3`. `SSH_KILL=1` on every site; crons `[]` on all five scripts; `meta/ssh` slot A; every `ssh_status` 200.
  - **The edge's deploy failed halfway.** `wrangler deploy` uploaded version `3640e71b` (POST `/versions` 200 at 17:30:21Z), and its POST `/deployments` answered 500, code 10013. The same version was deployed at 100% through the deployments API at 17:39:36Z.
- **The loop gate, 17:40–17:55Z, held.**

### The row

The row was repo:3932170 (`m3-member/b024a-12011756`), with a destroy kill every 10 min, round robin, and `--row-from` 17:08:51Z, so the stops counted the site day. The port watcher ran beside it (the lead's amended stop rule) with the DO-request watcher.

| Reading | d5 |
| --- | --- |
| Sessions | 6,629, 14 failed |
| Kills | 33, 0 kill errors; sessions open at the kills: 52 in all; restart p50 6,992 ms, max 59,994 ms |
| Session time p50 / p99 | clone 3,885 / 5,578 ms (2,204 of 2,209 ok); fetch 3,050 / 4,191 ms (2,207 of 2,210); push 3,991 / 5,737 ms (2,204 of 2,210) |
| **Gate: kills apart** | **99.79%** (6,615 / 6,629); the 9 in flight at a kill hung past the kill window, so none is counted apart |
| Pushes | 2,204 acknowledged, 2,204 in the group log; 1 failed push found in it |
| Source ports | 0 of 6,629 sessions used a port of the dead set [measured, `ports` on each session] |
| DO requests per minute (watcher) | highest 5-min median 1,438; highest minute 2,064 |
| Row cost | $3.02, graft-m3f `prefix_usd` from 17:08:51Z (`acctcost.py`); the driver's last read was $2.96 at 23:29:43Z |

- **Kill timing.** Kills are timed from the driver's `kills.jsonl` (`at` less `orbClockOffsetMs`) or the tools edge's `/ssh_kill`, never from the SshFront `/kill` event: Workers Logs stamps an invocation at its end, and a front's kill invocation can stay open up to about 15 min.
- **The acknowledged-push check.** The SIGTERM ended the driver's log checker before its last pass, so the first report listed four pushes (#6620, #6623, #6626, #6629) as lost. Read after the stop with `LOG_SITE` 0 and 2, both members hold all four, committed at indexes 2286–2289. Those entries are appended to `d5/logged.jsonl`, each marked `readAfterStop`, and the report reads 2,204 of 2,204.
- **The watcher's miss (harness).** The port watcher fired at 18:09:00.630Z on #195 (port 55790, which answers `github.com:22`), wrote `portstop.json`, and signalled no process. It found the driver with `pgrep` on `load <absolute dir>`, and the driver ran with a relative one. The load ran on 5.4 h. The fix is below.

### The failures

| Sessions | Class | Cause |
| --- | --- | --- |
| #195, #1185, #1775, #2165, #4139, #4717, #5308, #6488, #6489 | In flight at a kill, hung 45 to 62 s | **Harness [verified]**: the dialer did not pass the server's close to OpenSSH |
| #800, #1671 | 0.58 s, no source port | **Harness [strong inference]**: the dialer's happy-eyeballs on the orb's unreachable IPv6 route |
| #4280 | Push refused "Permission denied (publickey)" at 24 s, front c | **Product**: graft-sshd's key lookup ran out its 20 s budget (F179) |
| #6199 | Fetch, 46 s connect timeout, front c | **Product event, harness hang**: site c's front was reset |
| #2625 | Clone, 90 s session timeout, front b | **Product [inference; the cause is unread]**: an SSH stall in F175's shape (F180) |

- **The 9 in flight at a kill: the dialer, not the edge [verified].**
  - `b024a-dial.mjs`, the `ProxyCommand` that logs each connection's source port, piped the socket into `process.stdout`. Node never closes `process.stdout`, so a server's FIN reached no one, and OpenSSH waited on its own timers.
  - Real OpenSSH against a local server that sends its banner and a FIN after 1 s: direct, 1,016 ms, "Connection closed"; through the old dialer, 45,068 ms, "Connection to UNKNOWN port 65535 timed out"; through the fixed dialer, 1,058 ms.
  - d5's errors have that shape: 7 "Timeout, server … not responding", 3 "UNKNOWN port 65535 timed out", 2 "Connection closed by UNKNOWN".
  - **The edge is not the cause.** In a local workerd bed, d4's edge build (`2afd1dc7`) and d5's (`3640e71b`) close the client the same way after a container RST and after a FIN. Side observation, the same on both builds [measured locally]: an idle client after a container RST is not closed within 25 s. That is not a regression, and nothing is built for it.
- **#800 and #1671: the dialer's address family [strong inference].** Each session's error reads `b024a-dial: ssh.graftyard.dev:22: ` with an empty message. `ssh.graftyard.dev` resolves to IPv4 and IPv6. Node's `autoSelectFamily` (on by default, 500 ms per attempt) on the orb gives an empty AggregateError, ETIMEDOUT on v4 and ENETUNREACH on v6, when the v4 connect is slow. OpenSSH dials one address and waits.
- **#4280: graft-sshd's key lookup gave up (F179).** graft-sshd logged "key lookup gave up: … context deadline exceeded" at 21:36:05Z (its `lookupBudget` is 20 s, at `lookupTry` 5 s a try). The edge's `/_graftyard/ssh/key` lookups between 21:35:42Z and 21:36:08Z took 3.2 to 16.5 s, all 200, waiting on Member reads, `suspect` calls and raft on sites a and b. **It does not recur in d1–d4** [measured]: no session of d1–d4 failed "Permission denied (publickey)", and graft-sshd's "key lookup" lines across all three apps from 2026-11-30 06:00Z to d5's end are this one alone. The same query returns graft-sshd's lines in d1's and d4's windows, so it finds what is there.
- **#6199: site c's front was reset.** Site c's front logged "Durable Object connection closed because the object was reset." at 23:12:51Z, and the edge `connect()` was canceled after 45,875 ms. The client's 46 s hang is the dialer: with the fix the session would still have failed, but fast.
- **#2625: an F175 stall on front b.** SshFront's `connect()` lasted 89.9 s and graft-sshd logged `git-upload-pack … 0 in 1m28.481s` at the close, with other sessions on the same container served normally before and after. Its `ssh-hops` line reads `edgeIn` 4,270 = `portOut` 4,270 (last at 76,272 ms) and `portIn` 5,845 = `edgeOut` 5,845, so the front passed every byte each side gave it [measured]. **It recurs:** d1's #17187 has the same shape (a clone at the 90 s session timeout, upload-pack `exit 0 in 1m28.563s`). d2, d3 and d4 have no failure over 80 s. It is F180 (`decisions/OPEN-QUESTIONS.md`), the first such stall with `ssh-hops` deployed.

### BF-51 per replica [measured]

The driver's client runs `StrictHostKeyChecking=yes`, `BatchMode=yes` and `UserKnownHostsFile` set to the row's own file. That file holds one line, slot A's ed25519 key, and there is no global known_hosts. No session of the 6,629 failed on a host key. Connections that carried more than 3,000 client bytes, so past the key exchange and authentication, were 2,174 of 2,227 on front a, 2,222 of 2,262 on b, and 2,228 of 2,276 on c. Every replica presented the same host key. With the client half on 2026-11-20, **BF-51 passes**.

### Harness fixes after d5

- **The dialer** (`b024a-dial.mjs`) writes to a stream of its own over fd 1, which it ends on the server's FIN, and dials with `autoSelectFamily: false`. `b024a.test.mjs` runs real OpenSSH through it against a server that closes cleanly, and fails on the old dialer (no "Connection closed by" within its bound).
- **The stop.** The driver reads `portstop.json` itself before each session and in every sleep, stores `stopped` and exits. The port watcher is in the repo (`b024a-portwatch.mjs`) and finds the driver with `driverPids`, which resolves the driver's own `load <dir>` against that process's working directory and matches only the node process. `b024a.test.mjs` starts a real driver with a relative directory from another working directory, finds it, writes `portstop.json` and checks it exits with `stopped` stored. The test fails without the driver's read, with the worker's sleeps not cut short, or with a match on the argument as given.

### Teardown

- **Driver and services.** SIGTERM at 23:35:32.362Z; the row's services stopped; every schedule cleared.
- **Shards.** `git#0..2#net:3932170` torn down through a scratch Worker named outside `graft-m3f-`, which was then deleted.
- **Fronts.** Destroyed. **Key.** Dropped, answered 204.
- **Later.** An outside connect restarted site c's front. It stays, by the lead's earlier ruling.
- **Kept.** The site and edge versions stay on d5's. The repositories stay.

## B0-24a d6, the 24 h row from main `5e418c4b` (2026-12-02, `graft-m3f`)

**Verdict: MET by the FRAME rule (d6b).** With the kill class apart, d6b reads **99.951%** (28,611 of the 28,625 sessions outside its 50 kill-class failures) against 99.9%, over 24 h with 143 kills. **No acknowledged push was lost: 9,535 of 9,535** in the group log. As written (every failure counted) it reads 99.777%, between 99% and 99.9%, and the judge calls it `between`. The site and edge day went clean; the first two loop gates failed on the site cron firing after the crons were cleared (F181), and the third held.

### Site and edge day

- **Pre-day versions** (`d6/preday.jsonl`): sites a `9c5b6898`, b `d47f2500`, c `a7a64e09`; edge `3640e71b`; tools edge `1f309117`; crons `[]` on all three sites.
- **The day** (`day-d6.log`), main `5e418c4b`, `--test-faults --ssh`, 02:06:37Z to 02:27:36Z. The only product change since d5's `a03c926a` is F178 (`crates/git` compose and host, and the edge). The sites link `crates/git`, so they shipped; `containers/` is unchanged, so d5's image digests were reused (gitshard `7212e29a…`, sshfront tail `4a032077dcb3`).
  - Sites a `0776ec15`, b `759e829a`, c `ac7dd203`, rolled 02:24:04–02:24:24Z. Edge `5f0df03f` at 02:27:20Z (its deploy went through first time). Tools edge `f68c6c5e`.
  - Crons `[]` on all five scripts; `SSH_KILL=1` on every site; `meta/ssh` slot A; every `ssh_status` 200.

### The loop gates

| Window | Holds | Highest minute | Site a `Member` alarms | Runs over 300/min |
| --- | --- | --- | --- | --- |
| 02:28–02:43Z (`d6/gate-first.json`) | no: alarms and a minute over 2,000 | 2,860 at 02:31 | 304, 239, 98 at 02:31–02:33 | 02:31–02:37, max 2,860 |
| 02:37–02:52Z, rerun on the lead's order (`d6/gate-rerun.json`) | no: alarms | 789 at 02:47 | 28, 97, 19 at 02:46–02:48 | 02:46–02:50, max 789 |

- **Both are the site cron (F181) [measured, `d6/scheduled-events.txt`].** The schedules API read `[]` on all three sites at 02:27Z, 02:45Z and 03:04Z.
  - The 02:30 slot fired on every site on the day's versions: site a from 02:30:57Z for 316,727 ms wall (1,047 ms CPU), running its sweep (02:32:33Z), fold audit (02:36:12Z) and export feed (02:36:14Z); site b from 02:30:54Z for 71,138 ms; site c from 02:31:00Z for 67,154 ms.
  - Site a fired again from 02:46:27Z for 189,250 ms (1,149 ms CPU) with the 02:30 slot's `scheduledTime` (02:30:55Z), not the 02:45 slot's; sweep at 02:47:36Z, fold audit at 02:49:35Z. Sites b and c did not, and no site fired at 03:00.
  - Outside those runs the install sat at 15 to 47 DO requests a minute (02:37–02:45Z and 02:50–03:04Z), with 0 site-a alarms.
- **No rollback.** The lead ruled the first failure the cron after the clear, which d5's GO allows; the rerun failed on the same cron's second delivery.

### d6a and d6b

- **The third gate, 03:00–03:15Z, held** (`d6/gate-third.json`): 0 site-a alarms, 15–48 requests a minute, no run over 300/min. No cron fired on any site from 02:49:35Z through 03:18:54Z (`d6/scheduled-events.txt`).
- **d6a**, repo:3932171, 03:19:48.521Z to 04:42:00.903Z, stopped on the lead's order to restart the driver with `--row-cap 20` (the operator's $20 row cap). 1,636 sessions, 3 failed, all in flight at a kill; 543 of 543 acknowledged pushes in the log, read after the stop on sites 0 and 2 (site 1's member answered only to index 14).
- **d6b**, repo:3932172 (`m3-member/b024a-12020443`), 04:43:39.326Z to 2026-12-03T04:43:40.195Z, `--row-from 02:06:37Z --row-cap 20`; ran to its 24 h end, no stop fired (results below).
- **Live shapes corrected.** The port watcher hand-binds a failed session's source port; when the bind fails with errno 98 ("Address already in use", the port still held locally) it reads the port as dead, shapes the failure f177 and reserves the port. d6b's #3885 (port 49098) and #4830 (port 53602) were shaped that way. Corrected: **#3885 is the F180 stall shape** (a clone into the 90 s session timeout), and **#4251, #4320 and #4830 are "other"**. #4320 is F182. The two extra reservations are harmless; the watcher stays as it is for the row and the probe is fixed after it.
- **d6a's shards torn down at 11:03:50–11:03:56Z**, on the lead's order: `INSTALL=graft-m3f KEEP_NETS=3932172 tests/fanout/teardown.py 3932171 3932171`, through the bed kill. `git#0..2#net:3932171` answered 200 each; `git#0..2#net:3932172` were kept. At 11:04:4xZ the Containers API listed each site's `net:3932171` instance as `failed` (stopped) and one running gitshard per site, d6b's, started 04:43:42–04:43:45Z. d6b's 31 sessions from #7561, across the teardown, all succeeded. The row read $6.27 at 11:02Z; three idle shards had run it at about $0.87/h against about $0.54/h for d6b's alone.
- **Why d6a's shards stayed up [measured, Workers Logs]: the shard's own renewal alarm, as designed.** After 04:42:10Z (the last catch-ups and upload-packs of d6a) no request reached any of the three `net:3932171` shard objects; no prsync warm, cron, or log-tail read did. Each object's only events were its alarm, hourly at 04:42:4x, 05:42:4x … 10:42:4x. That alarm (`ShardHost::on_alarm`, `graftyard_git::shard::renewal`) re-arms the container's 6 h inactivity timeout (`INACTIVITY`) every `RENEW_EVERY` (1 h) until `WARM_FOR` (24 h) after the shard's last client request, so a finished repository's shard runs about 24 h, then up to 6 h more: d6a's would have stopped near 2026-12-03 10:42Z. **Cost line for M6:** one network's three shards billed about $0.33/h idle on graft-m3f here, about $10 over a finished repository's `WARM_FOR` plus `INACTIVITY`; a row that changes repository mid-run tears the old network's shards down by hand.
- **F182 is a class [measured].** Besides #4320's reordered `ls-refs` answer, d6b's #13533 (16:03:55Z, front a, "bad line length character: !?") broke a pack answer's pkt framing on a stock clone-cache fill from site a's shard, every hop 200 and balanced, graft-sshd exit 0. #4830 (08:46:32Z, front a, "early EOF / invalid index-pack output") shows the same path and outcome and is in the class by [inference]. Two more after 16:45Z, #15618 and #28587, carried a ref line in the wrong place ("The 14 counted failures", below). The rows are in `decisions/OPEN-QUESTIONS.md`, F182.
- **#8506 is F173's shape.** A fetch at 11:50:33Z answered "the repository lookup failed; retry (authz:…: the leader answered no member's read index: overloaded (unanswered))" at 5.4 s: an `authz` read whose follower read-index batch the leader left unanswered, which a follower answers `overloaded`, F173's `Unanswered` state. Unlike #11081 no leader restart shows: no Member invocation on the three sites ended other than ok from 11:50:30 to 11:50:58Z, and no boot line [measured]. It counts against the gate and is not a new row.

### The row (d6b, with d6a beside it)

| Reading | d6b | d6a |
| --- | --- | --- |
| Span | 24.0 h, 04:43:39Z to 04:43:40Z next day, ended on time | 1.37 h, stopped by the lead for the restart |
| Sessions | 28,675, 64 failed | 1,636, 3 failed |
| Kills | 143, 0 kill errors; 506 sessions open at the kills; restart p50 7,647 ms, max 46,269 ms | 8; restart p50 6,365 ms |
| Session time p50 / p99 | clone 4,018 / 5,981 ms (9,532 of 9,558 ok); fetch 3,145 / 4,557 ms (9,544 of 9,559); push 4,179 / 5,631 ms (9,535 of 9,558) | clone 3,980 / 5,542; fetch 3,017 / 4,146; push 4,215 / 5,314 ms |
| **Gate: FRAME rule, kills apart** | **99.951%**: 50 kill class, 14 counted | **100%**: 3 kill class, 0 counted |
| As written (judge) | 99.777%, `between`; time classes 50 in flight, 1 after a kill, 13 background | 99.817%, `between` |
| Pushes | **9,535 acknowledged, 9,535 in the log**; 2 failed pushes found in it (#12638, #23087, both "closed by remote host" after the write committed) | 543 of 543 |
| Source ports | 0 of 28,675 sessions used a port of the dead set | — |
| DO requests per minute (watcher) | highest 5-min median 1,427; highest minute 2,044 | — |
| Row cost | **$15.83**, graft-m3f `prefix_usd` from 02:06:37Z to 05:05:42Z on 3 Dec (`acctcost.py`), d6a and the site day included; the driver's last read $15.66 at 04:41:26Z | in d6b's figure |

- **The kill class** is the scratch classifier's (`classify.js.txt`) by trace, with each kill on the median of three offsets and capped at its `open` (`d6b/classify.json`): 50 sessions, each on the killed front with a kill-shaped error, ending −0.01 to +0.12 s from its kill. Only kill 78's offset was smoothed (raw 9,059 ms, median 8,173 ms).
- **The push check after the end.** Members 0 and 2 hold every acknowledged push (log through index 9,861, 9,538 refs); member 1 answers only to index 16, as in d6a. The driver's own last pass had already logged all 9,535, so nothing was appended.

### The 14 counted failures

| Sessions | Class | Shape |
| --- | --- | --- |
| #4320, #15618, #28587 | **F182, ref lines out of place** [measured] | A clone's `ls-refs` or pack answer carried an `<oid> refs/heads/…` line where it doesn't belong; every hop 200 and balanced, graft-sshd exit 0 |
| #13533, #4830 | **F182, pack framing** (#13533 [measured], #4830 [inference]) | A pack answer's pkt framing broken mid-stream on a stock fill from site a's shard |
| #3885, #8616, #17484 | **F180 stall** | A clone into the 90 s session timeout, the front's hops balanced (#17484: front b, 89,906 ms; graft-sshd b `upload-pack … 0 in 1m28.356s`) |
| #8506 | **F173** | "leader answered no member's read index: overloaded (unanswered)", no leader restart |
| #12535, #19102 | **other: connect timeout across a kill** | A 45.6–45.8 s connect timeout that spanned a kill and ended 32.7–33.0 s after it; not kill-shaped, so counted |
| #18093 | **other: front reset** | Front b's `upEnd` read "Durable Object connection closed because the object was reset", 38.9 s before kill 91 (site a) |
| #4251, #12638 | **other: closed by remote host** | Kill-shaped errors 230 s and 318 s from any kill; #12638 is a push that committed (log index 4,350) |

- **The watcher's f177 labels are the errno-98 mislabel.** It shaped #3885, #4830, #8506, #8616, #12535, #13533, #15618, #17484 and #19102 f177; none used a dead-set port, and each class above replaces its label.
- **No row of B0-24a has had a host-key failure**: none of d6b's 64.

### Teardown

- **Load and services.** The driver ended on its own at 04:43:40.195Z (`load exit 0`); the watcher's service had exited with it. Both services stopped at 05:03Z and the end-report schedule cleared.
- **Shards.** `INSTALL=graft-m3f tests/fanout/teardown.py 3932172 3932172`: `git#0..2#net:3932172` answered 200 each.
- **Fronts.** `/ssh_kill` on all three at 05:04:17–19Z (open 3, 2, 0). **Key.** Dropped, 204.
- **Checked at 05:05:30Z:** the Containers API listed 0 running instances on all six graft-m3f applications (three gitshard, three sshfront).
- **Kept.** The site and edge versions stay on d6's. The repositories stay.
