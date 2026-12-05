// Every milestone in build/BUILD-PLAN.md, with its state and the results that close it. The
// Status page renders all of it; the home page's status section renders the strip and the milestones under way.
// Sources: the plan's milestone status tables and work-package notes, tests/RESULTS.md, tests/am1/results/merge-p99.md,
// narrow-reads-3.md (gates 17 to 19), tests/m4/results/m4-wp1-hosted.md, m4-wp2.md, m4-wp3.md, m4-wp5.md,
// tests/m5/results/m5-wp1.md to m5-wp6.md, tests/am1/results/b033-closing.md, b034-mt19.md, b029-m3fmf.md,
// tests/am2/results/am2-wp1.md, am2-wp3.md, am2-wp4.md, tests/am3/results/lm3-gate.md, lm3-kill.md, lm3-kill-real.md,
// lm3-inrepo.md, lf7.md, lf8.md, tests/m6/results/m6-wp2.md, bf53.md and bm6-lifeboat.md, tests/am4/results/am4-wp1.md,
// am4-wp2.md and lf18.md, and tests/m7/results/m7-wp1-smoke.md, m7-wp9-bf80.md, m7-wp10-bf82.md, m7-wp11-bf83.md, m7-wp11-f264.md,
// bf85.md, m7-wp3-bf66.md, bf84-rerun.md, m7-wp6-bf65.md, m7-wp7-restore.md, m7-wp7-restore-time.md, bf86-caps.md,
// m7-wp3-managed-row.md, m7-wp3-front-content-row.md, m7-wp7-lifeboat-restore.md, m7-wp4-bf62.md, m7-wp5-bf64.md, f280-residency-hosted.md, f280-residency-rerun.md, tests/am3/results/fork-hosted-plan.md
// and lf19.md. The plan wins wherever this file is shorter or older.
export const asOf = '4 December 2026';
const row = (id: string) => ` <span class="rid">${id}</span>`;

export type State = 'done' | 'now' | 'next';
export interface Milestone {
  id: string;
  code: string;
  name: string;
  state: State;
  when: string;
  lead: string;
  groups?: { title: string; items: string[] }[];
  after?: string;
}
export const label: Record<State, string> = { done: 'Closed', now: 'Under way', next: 'Planned' };

// Written in the plan's order; `milestones` below regroups them for the strip and the Status page alike.
const plan: Milestone[] = [
  {
    id: 'm0', code: 'M0', name: 'Measure the platform and the protocol', state: 'done', when: 'Closed 31 October',
    lead: 'Measured Cloudflare and the replication protocol on prototype code before any product code. Every number the design depends on was tested here, and no test hit its fail line.',
    groups: [{ title: 'Rerun since on the production Rust host', items: [
      'Commit at 100 commands/s: 6 of 6 runs under 600 ms, p99 244 to 377 ms' + row('B0-01'),
      'Group commit at 300 and 330 commands/s: 16 of 16 runs under 600 ms' + row('B0-02'),
      'A gray site during another site\'s deploy: 235 of 235 groups moved within 20 s, 0 failed writes' + row('B0-07'),
    ] }],
  },
  {
    id: 'm1', code: 'M1', name: 'Groups and git', state: 'done', when: 'Closed 4 November',
    lead: 'Replicated groups across three sites, and git push, clone and fetch over HTTPS with stock git. Packs are stored in R2 with a clone cache in front, plus basic accounts and tokens.',
    groups: [{ title: 'Gate', items: [
      '348 of 348 client checks on git 2.39.5, 2.51.0 and 2.56.0, with a site failing in half the runs' + row('BM-1'),
      'A 24-hour chaos run lost 0 of 904,294 acknowledged writes' + row('BM-1'),
    ] }],
  },
  {
    id: 'm2', code: 'M2', name: 'Issues, pull requests and merge', state: 'done', when: 'Closed 7 November',
    lead: 'Issues, pull requests, reviews, check runs, merge and the merge queue, LFS objects and release assets, with REST and GraphQL that match GHES 3.22.',
    groups: [{ title: 'Gate', items: [
      'gh 2.102.1, git and git-lfs 3.8.0 pass unmodified against the hosted edge',
      'A merge on a newly elected leader: p99 1.36 s in its region and 1.83 s from another continent' + row('BM-2'),
    ] }],
  },
  {
    id: 'm3', code: 'M3', name: 'Identity and authorization', state: 'done', when: 'Closed 9 November',
    lead: 'Fine-grained tokens, OAuth and device flows, GitHub Apps with installation tokens, single sign-on with OIDC, collaborators and invitations, repository transfers, and read replicas (learners) for busy repositories.',
    groups: [{ title: 'Gate', items: [
      '200 of 200 revoked tokens refused on the next push, over HTTPS' + row('BM-3'),
      'Terraform\'s own acceptance test for collaborators, 6 of 6 runs' + row('BF-34'),
    ] }],
    after: 'After Milestone 3, <code>git</code>, <code>gh</code>, Terraform and Octokit work against Graftyard unchanged, at human scale.',
  },
  {
    id: 'am1', code: 'AM1', name: 'Agent-scale safety and load', state: 'done', when: 'Closed 24 November',
    lead: 'What the host needs to carry hundreds of AI coding agents safely on one repository. Every feature is built, and the gate passed at 500 and at 5,000 agents on one repository, with people still merging beside them.',
    groups: [
      { title: 'New features', items: [
        '<b>Agent identity.</b> The host knows which commits and requests come from an agent, which vendor and kind of agent it is, and records provenance on each push.',
        '<b>Agent policy.</b> Protected paths an agent can\'t touch, a merge gate for agent changes, and per-org switches to turn agents on or off.',
        '<b>Tasks.</b> An API under <code>/api/graftyard/v1</code> to create and track agent tasks.',
        '<b>Leases.</b> An agent claims files or refs before it edits them, so two agents don\'t collide. Pushes outside the lease are refused.',
        '<b>Activity feed.</b> Agents long-poll for repository events instead of hammering the API.',
        '<b>Trust view.</b> An opt-in field that flags hidden characters and agent authors in issue and pull request text. Default GHES responses stay byte-identical.',
      ] },
      { title: 'Load handling for hundreds of agents on one repository', items: [
        '<b>Admission lanes.</b> Human and merge-queue commands always go first. Agents get a share, and past it they are refused cleanly with "retry after" instead of slowing people down.',
        '<b>Inline small packs and log archiving,</b> so one hot repository\'s log doesn\'t grow without bound.',
        '<b>Fan-out to more git cache shards</b> under heavy push load, and budgeted test merges.',
      ] },
      { title: 'The gate, on hosted test installs', items: [
        '500 agents pushing to one repository: commit p99 756 ms against 800 ms, merges p99 1,663 ms against 2 s, every API read served, and no leader change, on the median of three runs' + row('B0-29'),
        'A burst of 500 agent pushes in one second: 495 of 500 acknowledged within 5 s or refused cleanly, met at 90%' + row('B0-32'),
        '5,000 agents on one repository: 115 agent commands/s admitted against 110, human commits at p99 1,372 ms against 3.9 s, and no leader change, on the median of three runs' + row('B0-33'),
        'One 5 GB repository under that load with a warm site killed, then a hostile owner: every clone started within 5 s, human pushes p99 2.6 s against 3 s, the owner held to its share, and 0 Cloudflare API calls' + row('B0-34'),
        '500 open pull requests with the base moving 10 times a minute: Actions starts each run at p99 7.2 s against 10 s, with test merges inside their budget' + row('B0-35'),
        '1 MiB agent pushes on a repository led from another continent, then with every bucket failing: commit p99 1,834 ms against that case\'s 2 s bound, and 1,262 of 1,262 oversized pushes refused at once' + row('B0-31'),
        'The activity feed with the leader killed every 60 s: feed p99 2,954 ms between kills against 3 s, and no overlapping exclusive leases, met at 90%' + row('L0-12'),
        'Storage on a hot repository: its metadata moved to a child group under load, peaking at 7.74 GB against a 9.45 GB limit with no storage-full errors, met at 90%' + row('B0-30'),
        'Leases, refusals for six kinds of actor, the trust view on eight resources, and a byte-identical GHES default' + row('L0-11, L0-13, L0-16, LF-4, LF-12, LF-13'),
      ] },
    ],
    after: 'Three rows, B0-32, B0-33 and B0-34, are met on the lead\'s rulings, which the operator accepted by closing AM1. Clauses that need Graftyard\'s own agents move to AM3, and fleets this size on one repository stay off until metadata child groups pass (M7-WP4).',
  },
  {
    id: 'm4', code: 'M4', name: 'Webhooks, notifications, search, Actions and the web app', state: 'done', when: 'Closed 26 November',
    lead: 'Everything that reads the committed log: webhooks, notifications and search, the Actions engine and its runners, and the web app.',
    groups: [
      { title: 'Passing on a hosted test install', items: [
        'Webhooks: 12,325 of 12,325 deliveries arrived after a site was killed, none under a new GUID, and healthy hooks kept p99 1.07 s beside one timing out' + row('BF-57, BF-58'),
        'Notifications and search: an inbox rebuilt with read state kept, 10,000 stars listed, and EU documents kept in EU shards' + row('BF-5, BF-67, BF-68'),
        'Actions with an unmodified <code>actions/runner</code>: a killed runner\'s job fails at its lease end, required checks conclude after the commit path is killed, and secrets survive two key rotations while a fork pull request sees none' + row('BF-4, BF-56, BF-59'),
        'Merge queue workflows: a <code>merge_group</code> run on each queue ref built, and each ref deleted 10 s after its pull request landed or was ejected' + row('BF-37'),
        'A site killed during a 256-job matrix: runners polled the new leader\'s site 11.5 s later, and all 256 jobs ran exactly once' + row('BF-55'),
        'The web app under Playwright: every page renders with its first data in the HTML, and the live job log streams within 2 s and falls back when its relay dies' + row('BF-38, BF-61'),
        '2,500 runners polling one broker past its cap: 512 of 512 jobs succeeded, starting at p99 16.6 s against a 35 s line' + row('BF-54'),
        'Hosted runners on Cloudflare Sandboxes: 50 of 50 jobs from a cold start, never more than 20 at once under the per-owner cap, and no Sandbox left behind' + row('BF-60'),
        'The gate: an unmodified <code>actions/runner</code> ran a 2 by 4 matrix with a site taken down mid-run, and every leg finished exactly once' + row('BM-4'),
        'GitHub Actions parity: <code>actions/cache</code>, artifacts through the REST routes, the zip and <code>gh run download</code>, and OIDC tokens a cloud trust policy accepts' + row('BF-69, BF-70, BF-71, BF-75'),
        'Reusable workflows, <code>on: push</code>, the OIDC claims trust policies read, and an install on its own hostname' + row('BF-72, BF-73, BF-74, BF-78'),
        '<code>upload-artifact@v4</code> and <code>download-artifact@v4</code> through pinned forks: an unapproved pin fails as on GHES, with Graftyard\'s annotation on the check run, and passes once the pin map is approved' + row('BF-76'),
        'Each job\'s own <code>GITHUB_TOKEN</code> with its <code>permissions</code>, and a deleted repository\'s cache dropped' + row('BF-77'),
      ] },
    ],
  },
  {
    id: 'm5', code: 'M5', name: 'Release control and site days', state: 'done', when: 'Closed 25 November',
    lead: 'How a new version reaches an install: releases the customer signs, applied one site a day with the site drained first, and a pre-signed way back for every step.',
    groups: [
      { title: 'Passed on hosted test installs', items: [
        'The release group, its genesis and its keys: a genesis signed by another key is refused by the members themselves' + row('BF-41'),
        'The front door and pin-only pointers: 200,416 of 200,416 requests stayed pinned through a 601 s blackhole' + row('BF-8'),
        'The <code>graft-ops</code> executor runs every step: a rollback that can\'t read an enabled format is refused and pages, and with the Cloudflare API blocked a bad edge swaps back in 5.6 s' + row('BF-7, BF-43'),
        '<code>graft-ops</code> killed 134 times mid-rollout: every step committed once and in order, with one finish per intent' + row('BF-39'),
        'A whole release roll in order, with the vault upgraded under its own token and never an install token; the vault pulls every export endpoint, and a revoked export token is refused within 10 s' + row('BF-47, BF-49'),
        'The deploy, read and mint keys rotated under live traffic with no new script version, and 235 of 235 mints answered' + row('BF-46'),
        'Gate: a deliberately unreadable format sent to one site commits nothing, and its groups move to another site' + row('BM-5'),
        'Gate: with the vendor\'s token revoked mid-roll, the customer halts, removes the vendor key and aborts. Every site returns to the version it ran before, and a vendor-signed intent is refused' + row('BM-5'),
        'Gate: a bad <code>graft-ops</code> at 1% swaps back by its pre-signed pointer with the Cloudflare API blocked, after about 700 token mints, and returns to the last good version once unblocked' + row('BM-5'),
        'The SSH host keys, the MCP and Insights App keys, the MCP client secret and the secrets wrap key rotated under live traffic with no new script version: 0 failed SSH sessions in 47 rounds, 0 bad hook signatures, and 16 of 16 MCP logins through the switch' + row('BF-46'),
      ] },
    ],
  },
  {
    id: 'am2', code: 'AM2', name: 'graft-mcp, the remote MCP server', state: 'done', when: 'Closed 24 November',
    lead: 'An MCP server at <code>mcp.&lt;host&gt;</code> with its own sign-in and a consent page per client. Its tools cover coordination and provenance, and every text field comes through the trust view.',
    groups: [
      { title: 'The gate, on hosted test installs', items: [
        'Four MCP SDK clients, 30 of 30 calls each, with tool overhead p50 14 to 45 ms against 50 ms; 100 of 100 wrong-audience tokens refused, and a refreshed token keeps its scope' + row('L0-08, LF-6'),
        'A bad <code>graft-mcp</code> at 1% with the deploy token invalid: <code>graft-ops</code> pinned the last good version, and 119,218 of 119,218 sampled answers came from it' + row('LM-2'),
        'An approval through MCP, or by the agent\'s own requester, never satisfies the agent merge gate: 42 of 42 such merges refused' + row('L0-15'),
      ] },
    ],
    after: 'One known limit stays open: the swap-back is judged on too few requests at 1% (R47). Its fix, a held and judged 100% step, is built and gets its hosted read on the next MCP release.',
  },
  {
    id: 'am3', code: 'AM3', name: 'The controller and Graftyard-run agents', state: 'now', when: 'Controller rows on a test install',
    lead: 'Graftyard\'s own agents, off until an org turns them on. A controller in a separate account turns an assigned issue into a task, runs it in a Sandbox workspace whose network is closed by default, and keeps a session log for every run.',
    groups: [
      { title: 'Passed on a hosted test install', items: [
        'A Sandbox killed mid-task resumes: 10 of 10 tasks restarted in a new Sandbox from their last acknowledged push, at most 4.4 s of work lost and 20 of 20 late replays refused, with a real <code>claude</code> agent doing the work' + row('LM-3'),
        'A bad controller at 1% swaps back: its 5xx tripped the gate, and <code>graft-ops</code> pinned the last good version with the deploy token invalid' + row('LM-3'),
        'Containment: 0 of 800 escape attempts from a task\'s Sandbox got through the outbound router, and the controls still worked' + row('L0-02'),
        'Ceiling: 1,200 of 1,200 writes past a task\'s scope refused, with the App\'s shipped permissions and with widened ones' + row('L0-03'),
        'Agent CI: an agent\'s jobs start as a fork\'s would, and a job that reads secrets waits for a person\'s approval of its own head' + row('L0-04'),
        'Task rules with agents off and on, every create and cancel at the controller within 5 s; a pinned controller that held through a 10-minute release blackhole; 300 of 300 bad release entries refused; tokens scoped to the task' + row('L0-14, LF-7, LF-8, LF-9'),
        'Forks: <code>gh repo fork</code> into the base\'s network with no pack copied, a stopped fork create finished, a pull request from another network refused, and a fork\'s pull request merged at its reviewed head while a later push was not' + row('BF-79'),
        'Fork mode end to end: an assigned issue became a task in a workspace fork, with the lease on the base held by the agent and the draft pull request opened on the base from the fork' + row('LM-3 A3'),
        'In fork mode, no Sandbox starts until the workspace fork is ready, 500 of 500 pushes and mints outside a task\'s reach refused, and a pinned controller held tasks through a blocked deploy token' + row('F319, LF-9, F299'),
        'Assigning the agent through GraphQL, rotating its keys with no new script version, agent audit fields, a task with failing tests pushing nothing, per-org limits, and a third-party agent end to end' + row('LF-19'),
      ] },
      { title: 'Still to pass', items: [
        'The fork-mode session URL, read by a reviewer with no access to the fork. Built, not yet run hosted' + row('LF-10'),
        'The provenance row moves to Milestone 7\'s gate, where the vault restore it needs is now built' + row('L0-10'),
      ] },
    ],
  },
  {
    id: 'm6', code: 'M6', name: 'Region loss, SSH and the lifeboat', state: 'done', when: 'Closed 3 December',
    lead: 'Replacing a lost region\'s members with every account API token revoked, opt-in native SSH on port 22 through Cloudflare Spectrum, and the lifeboat: a read-only copy on the customer\'s own hosts that serves clones and reads when Cloudflare is down.',
    groups: [
      { title: 'Started early', items: [
        'Stock <code>git clone</code> and <code>git push</code> over SSH through Spectrum on a Pro zone, a removed key refused, and a session held 10 minutes' + row('B0-24d'),
        'SSH host keys rotated with clients learning the new set, and 20 of 20 SSH pushes from a suspended user refused' + row('BF-51, BF-52'),
        'The lifeboat: the main edge refuses its token, and it pulls the log and packs from followers with the R2 feed stopped' + row('BF-53'),
      ] },
      { title: 'The region-loss drill, 24 hours on a hosted test install (passed)', items: [
        'A site\'s members and containers failed for a day with every account API token revoked. <code>graft-ops</code> replaced them on the spare by itself: 3,169 of 3,169 groups moved, none left out, and no restore while the site was down' + row('BF-50'),
        'No script version created, and the spare read every enabled format' + row('BM-6'),
        'Every acknowledged write present: 36 of 36 register chains read back, and all 15 acknowledged pushes in a fresh clone, <code>fsck</code> clean' + row('BM-6'),
        'Groups return home: 3,169 of 3,169 back on their own sites after the fault lifted' + row('BM-6'),
        'With the main edge blocked, enrolled <code>gh pr list</code> worked against the lifeboat 5 of 5 times' + row('BM-6'),
      ] },
      { title: 'SSH through a day of front kills on a hosted test install (passed)', items: [
        '28,675 SSH sessions over 24 hours with a front killed every 10 minutes: 99.951% succeeded with the kills counted apart, and all 9,535 acknowledged pushes in the log' + row('B0-24a'),
      ] },
    ],
  },
  {
    id: 'am4', code: 'AM4', name: 'Insights, the predictor and Code Mode', state: 'now', when: 'Under way since 3 December',
    lead: 'Conflict prediction between agents\' branches before a pull request exists, insights behind an agents page, and Code Mode behind an org switch.',
    groups: [
      { title: 'Passed on a hosted test install', items: [
        'The predictor found 66 of 66 textual conflicts on current tips with 0 false ones, push to verdict p95 26.2 s' + row('L0-05'),
        'The predictor\'s site stayed under half its CPU, worst minute 47.9%, and ran 0 predictions while that site led' + row('L0-06'),
        'Code Mode behind the org switch: 0 of 600 approvals and merges served through it or a token scoped to it' + row('LF-18'),
        'The insights App with both keys in the install account and none in an agents account' + row('LF-11'),
        'Overlap verdicts on a seeded repository: a check run on the second agent\'s head 3.1 s after its push, before any pull request, agent and overlap labels, and the verdict on a path-filtered feed poll' + row('LM-4 A5'),
        'Verdicts kept through a metadata child group split under load: the overlap check run reached the new head, and the verdict held' + row('LF-17'),
      ] },
      { title: 'Still to pass', items: [
        'Provenance on the commit read, the last clause of the session-log line' + row('LM-4 A6'),
      ] },
    ],
  },
  {
    id: 'm7', code: 'M7', name: 'Breadth and modes', state: 'now', when: 'Under way since 3 December',
    lead: 'Self-hosted installs and installs in the customer\'s own Cloudflare account, managed cell accounts, metadata child groups for very large repositories, a single-site evaluation mode, import from GHES, whole-install restore, and email.',
    groups: [
            { title: 'Passed on a hosted test install', items: [
        'A self-hosted install from Terraform with no vendor key, and after sealing it every deploy tool refused it' + row('M7-WP1'),
        'Email: notifications threaded within 2.4 s, 5 of 5 replies posted as comments, forged and unverified replies posted nothing, and mail held through a 10-minute sending outage arrived once each' + row('BF-80'),
        'Signup, verify and password reset links by email, each link good once' + row('BF-81'),
        '<code>gh auth login</code> through real sign-in pages, web and device flows, with TOTP, a security key or a recovery code, every replay refused, and an org\'s two-factor requirement' + row('BF-82'),
        'Renovate opened its pull request through the git object API; raw file URLs; the CODEOWNERS, last-push and signed-commit merge rules with GPG and SSH keys' + row('BF-83'),
        'An admin console with audited site-admin access, and undelete of a repository, a user and an org with their history; a repository and a user still came back on day 89 and were refused on day 91' + row('BF-85'),
        'API rate limits held across 14 edge isolates on one key, each refusal a 403 with retry-after, for 20 ms at the median' + row('BF-66'),
        'Operations: deleted objects unreadable with the clone cache included, a learner placed from traffic counts, SLO points queryable, pages and a bucket health probe' + row('BF-84'),
        'Import from GHES: an archive imported with no webhook, run or notification fired, numbers, dates and authors kept, and every old id resolved' + row('BF-65'),
        'Restore from the vault to a chosen cutoff: 1,601 chains byte for byte, and a token revoked after the cutoff refused. A whole restore of 4,106 chains took 49 minutes 34 seconds' + row('BM-7'),
        'Restore from a lifeboat export after the source was torn down: 2,111 of 2,111 chains byte for byte, every write before the cutoff kept, tokens, keys, repositories and the org working, and a token revoked after the cutoff refused' + row('BM-7'),
        'Per-tenant caps: a capped account held to its limits while another account\'s pushes stayed at their baseline' + row('BF-86'),
        'Residency: every rule held, and a fork from another region pushing into an EU network left no object outside the network\'s own regions' + row('BF-86'),
        'Managed cell accounts behind a front: public rate limits with retry-after, each tenant\'s App key minting only for that tenant, a tenant whose stored keys were lost signing again 13.1 s after new ones were drawn, and a new account\'s content limit counted once at the front across two cells, refused at its 21st write' + row('M7-WP3'),
        'Metadata child groups under load: a split during 18,826 commands in 24 minutes, none refused with 503, no storage-full error, feed cursors kept and deliveries in order' + row('BF-62'),
      ] },
      { title: 'Still to pass', items: [
        'The last line of the metadata split, the half that moves to the child group, and feed cursors kept through an idle restart' + row('BF-62'),
        'Leaving single-site evaluation mode: the moves, writes and vendor refusal passed hosted; member registry rows still name the old site' + row('BF-64'),
        'SAML, SCIM and LDAP, deployment approvals and a container registry' + row('BF-86'),
        'S/MIME-signed commits, set aside for now' + row('BF-83'),
      ] },
      { title: 'Gate', items: ['A self-hosted install with no vendor key passes the gates of Milestones 1 to 6, and two restores into new accounts lose no entry up to their cutoff' + row('BM-7')] },
    ],
  },
];
// Closed first, then under way, then to come, each group in build order (Array.prototype.sort is stable), so the strip's
// segments and the Status page's sections always run in the same order.
const rank: Record<State, number> = { done: 0, now: 1, next: 2 };
export const milestones = [...plan].sort((a, b) => rank[a.state] - rank[b.state]);
export const count = (s: State) => milestones.filter((m) => m.state === s).length;
