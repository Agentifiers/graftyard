// Builds the site script once and deploys it as every site of an install, each binding every site's member and
// registry classes with `script_name` (design/DESIGN.md, Shape, "Members reach each other through Durable Object
// bindings"). A class must exist before another script binds it, so a site that is new to the install is first deployed
// binding only its own classes. Usage:
//   node workers/site/deploy.mjs <sites.json> [--genesis <genesis.json>] [--skip-build] [--test-faults] [--vars <vars.json>]
//                                [--image <digest-pinned image>] [--image-prev <image>] [--anchor <install.toml>] [--roll-shards <edge url>]
//                                [--ops <graft-ops script>] [--var K=V ...] [--only <site id>] [--down <site id>]
//                                [--audit-stream <Basin Pipelines stream id>] [--run-key <store id>/<secret name>]
//                                [--ssh <store id> --ssh-image <digest-pinned image> --edge <edge script>] [--ssh-off]
//                                [--export-bucket <bucket>] [--insights <store id>[/<secret name>] --edge-origin <https origin>]
//                                [--email <secrets.json>]
//                                [--ring-key <store id>/<secret name>] [--keys <signed genesis or Keys entry>]
//                                [--ring-public] [--pages <Analytics Engine dataset>]
// `--test-faults` builds with the `test-faults` feature, for test installs only, and with `--ssh` sets `SSH_KILL=1`,
// which lets the SSH front answer B0-24a's `POST /kill` (`ssh.mjs`, `kill`); `--vars` adds variables to every site
// (the 24-hour run's GRAFTYARD_FAULTS and GRAFTYARD_REQUEST_RETENTION_S, and `GRAFTYARD_HOST`, the API host webhook
// payloads name). `--ops` binds the install's `graft-ops` as `OPS`, which `HookSequencer` unwraps hook secrets with.
// `--audit-stream <id>` binds that Basin Pipelines stream as `AUDIT_STREAM`, which the `Audit` consumer sends each
// scanned identity entry's rows to before it moves its cursor (workers/site/src/audit.rs).
// `--run-key <store id>/<secret name>` binds that Secrets Store secret as `RUN_SERVICE_KEY`, the run-service key the
// Actions leaders sign runner and job tokens with (decisions/DECISIONS.md, "M4-WP3: the run service's signing key").
// `--export-bucket <bucket>` turns the change feed on (design/DESIGN.md, Shape, "Lifeboat feed"): every site gets
// `GRAFTYARD_EXPORT=1`, so its leaders report commit indexes, and the install's first site binds the bucket as `EXPORT`
// and runs the rounds (workers/site/src/export_feed.rs). The bucket is created in that site's region if missing, with
// the 7-day lifecycle rule `expire7` on `export/`.
// `--pages <dataset>` binds the install's `pages` Analytics Engine dataset as `PAGES`, so the site's design alarms (a
// lost or bad pack copy, a fold audit mismatch, a short archive, a follower that cannot follow) page through
// graft-ops' pager (src/host.rs `alarm_page`, F318). A binding change, so on a sealed install it ships on a site day.
// `--email <secrets.json>` turns mail on (M7-WP9, `src/email.rs`): every site binds Email Sending as `EMAIL` and gets
// the file's secrets (`EMAIL_REPLY_KEY`, which the edge holds too). `GRAFTYARD_EMAIL`, `GRAFTYARD_MAIL_FROM` and
// `GRAFTYARD_REPLY_DOMAIN` go in with `--var`.
// `--var K=V` adds one more variable to every site deployed. `--only <id>` deploys that site alone (its phase 2
// config), leaving the others' versions and members untouched. `--down <id>` sets `GRAFTYARD_SITE_DOWN=1` on that
// site, which stops every class it hosts as if the site were lost (workers/site/src/lib.rs, `site_down`); the next
// deploy without it brings the site back.
// `--ssh <store id>` turns the SSH front on (design/DESIGN.md, Shape, "SSH front"): the script's entry becomes
// `entry.mjs`, which adds the JS classes `SshFront` and `SshOutbound` (`ssh.mjs`); `SshFront` (migration v6) gets the
// `sshfront` container from `--ssh-image` (or, without it, an image built from containers/ssh); the Secrets Store
// secrets `SSH_HOST_KEY_A` and `SSH_HOST_KEY_B` of that store are bound by the same names, which
// deploy/ssh-front/hostkeys.mjs writes; and `--edge <script>` binds the edge as `EDGE` with props `{"ssh": true}`, the
// only way a front's request reaches the edge as one. The slot key exchange serves is the `Release` view's
// (`Rotate { SshHostKeys, slot }`), which `SshOutbound` reads through the script's own `SITE` binding, so a rotation
// is no site day: write the idle slot with hostkeys.mjs, then the customer's `Rotate`, whose graft-ops probes every
// site's `/ssh_slots`, waits `SSH_ANNOUNCE_FOR` (30 days) while every graft-sshd announces both slots, then switches.
// A run without `--ssh` lists the account's Spectrum apps first and refuses while one has this install as its Worker
// origin, since the new versions would turn SSH off on that hostname; `--ssh-off` turns it off on purpose
// (`sshguard.mjs`).
// `--oidc <store id>` binds that store's `ACTIONS_OIDC_KEY_A` and `ACTIONS_OIDC_KEY_B` by the same names: both slots of
// `ActionsOidcKey`, the RSA-2048 PKCS#8 key Actions ID tokens are signed under (src/actions/oidc.rs), which
// deploy/actions-oidc/oidckey.mjs writes. The slot signed under is the `Release` view's, so a rotation is no site day:
// write the idle slot, then the customer's `Rotate`.
// `--insights <store id>[/<secret name>]` turns the `Insights` consumer on (AM4-WP2, src/insights.rs): every site gets
// `GRAFTYARD_INSIGHTS=1` and `GRAFTYARD_EDGE_ORIGIN` from `--edge-origin`, the origin it posts `InsightVerdict` rows
// and mints installation tokens at, and binds that store's secret (default `INSIGHTS_APP_KEY_A`; with apps init's
// `--secret-prefix`, the prefixed name apps.json records) as `INSIGHTS_APP_KEY_A`: the `graftyard-insights` App key
// `graftyard apps init` stored in the install account. Pass it only once `FormatsEnable` enabled 32.48.
// `--ring-key <store id>/<secret name>` binds that Secrets Store secret as `RING_KEY`, the Ed25519 seed (hex) this
// account's site signs its ring calls with (design/DESIGN.md, Shape, "Account-separated sites (option)";
// src/ring.rs). A sites table with any `Https` site needs `--keys <latest signed genesis or Keys entry>`: the run
// refuses unless that `Keys.ring` lists every `Https` site's key (`graftyard sites ring-check`, the key-before-switch
// rule, decisions/DECISIONS.md "`ring-key-switch`"). The install account's sites bind each other as before and never
// bind an `Https` site, whose script lives in its own account: it is deployed only with `--only <its id>` and that
// account's credentials, and gets its public route, `ring_host` (`workers_dev` when it ends in `.workers.dev`, else a
// custom domain). Its first `--only` run creates the script without its own `SITE` binding and prints a NOTE saying so;
// run it once more to add it.
// `--genesis` (test-faults installs only) names the system chains' records, which each site reads from
// GRAFTYARD_GENESIS in place of the `Release` view; a product install reads them from the genesis its `Release`
// group accepted, and needs `--anchor` (the trust anchor `graftyard init` wrote: GRAFTYARD_INSTALL and
// GRAFTYARD_CUSTOMER_KEY). Every site binds every site's bucket (`BUCKET_<n>`, created if missing) and hosts the
// git cache shard class `GitShard` on Cloudflare Containers, with `--image` (a digest-pinned image in the account's
// registry) or, without it, an image built from containers/git.
// Needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID. Every run creates a new version of each site script, which
// resets its members: outside a fresh install, that is a site day (AGENTS.md, invariants).

import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { refuseSshOff } from "./sshguard.mjs";
import { refuseSealed } from "./installguard.mjs";
import { migrations } from "./migrations.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const [sitesPath, ...flags] = process.argv.slice(2);
if (!sitesPath) throw new Error("usage: node workers/site/deploy.mjs <sites.json> [--genesis <genesis.json>] [--skip-build] [--test-faults] [--vars <vars.json>]");
const sites = JSON.parse(readFileSync(sitesPath, "utf8"));
const ringHost = (s) => s.link?.https?.ring_host ?? null;
// The install account's own sites: each binds the others. An `Https` site binds only itself.
const local = sites.filter((s) => !ringHost(s));
// Without `--ssh`, refuse while a Spectrum app points at this install, unless `--ssh-off` (sshguard.mjs).
await refuseSshOff(flags, { siteScripts: sites.map((s) => s.script) });
const gi = flags.indexOf("--genesis");
const genesis = gi >= 0 ? JSON.parse(readFileSync(flags[gi + 1], "utf8")).placements : null;
const vi = flags.indexOf("--vars");
// Keys starting with `_` are comments.
const extraVars = Object.fromEntries([
  ...Object.entries(vi >= 0 ? JSON.parse(readFileSync(flags[vi + 1], "utf8")) : {}).filter(([k]) => !k.startsWith("_")),
  ...flags.flatMap((f, i) => (f === "--var" ? [flags[i + 1].split(/=(.*)/s).slice(0, 2)] : [])),
]);
const idFlag = (name) => (flags.indexOf(name) >= 0 ? Number(flags[flags.indexOf(name) + 1]) : null);
const only = idFlag("--only");
const down = idFlag("--down");
const ii = flags.indexOf("--image");
const image = ii >= 0 ? flags[ii + 1] : null;
// `--image-prev <digest-pinned image>`: the previous release's git image as `git_prev`, which a shard starts until its
// site's `ContainerDay` covers it (M5-WP4, `src/shard.rs`, `image`). Without it a shard asked for `git_prev` starts `git`.
const imagePrev = flags.indexOf("--image-prev") >= 0 ? flags[flags.indexOf("--image-prev") + 1] : null;
const si = flags.indexOf("--audit-stream");
const auditStream = si >= 0 ? flags[si + 1] : null;
if (sites.some(ringHost)) {
  const keysFile = flags.indexOf("--keys") >= 0 ? flags[flags.indexOf("--keys") + 1] : null;
  if (!keysFile) throw new Error("an Https site in the table needs --keys <latest signed genesis or Keys entry>");
  execFileSync("cargo", ["run", "-q", "-p", "graftyard", "--", "sites", "ring-check", "--sites", resolve(sitesPath),
    "--keys", resolve(keysFile)], { cwd: resolve(here, "../.."), stdio: "inherit" });
}
const ringKey = flags.indexOf("--ring-key") >= 0 ? flags[flags.indexOf("--ring-key") + 1].split("/") : null;
const rki = flags.indexOf("--run-key");
const runKey = rki >= 0 ? flags[rki + 1].split("/") : null;
const flagValue = (name) => (flags.indexOf(name) >= 0 ? flags[flags.indexOf(name) + 1] : null);
const sshStore = flagValue("--ssh");
const oidcStore = flagValue("--oidc");
const sshImage = flagValue("--ssh-image");
const edgeScript = flagValue("--edge");
if (sshStore && !edgeScript) throw new Error("--ssh needs --edge <edge script>, which the SSH front's git requests go to");
const exportBucket = flagValue("--export-bucket");
const [insightsStore, insightsSecret = "INSIGHTS_APP_KEY_A"] = (flagValue("--insights") ?? "").split("/").map((x) => x || undefined);
const edgeOrigin = flagValue("--edge-origin");
if (insightsStore && !/^https:\/\/[^/]+$/.test(edgeOrigin ?? "")) throw new Error("--insights needs --edge-origin <https origin>, with no path");
const pages = flagValue("--pages");
if (pages && !/^[A-Za-z0-9_]{1,64}$/.test(pages)) throw new Error(`--pages ${pages}: not a dataset name`);
const emailSecrets = flagValue("--email") ? resolve(flagValue("--email")) : null;
const feedSite = Math.min(...local.map((s) => s.id));
const oi = flags.indexOf("--ops");
const ops = oi >= 0 ? flags[oi + 1] : null;
const ai = flags.indexOf("--anchor");
if (ai >= 0) refuseSealed(readFileSync(flags[ai + 1], "utf8"), "workers/site/deploy.mjs");
const anchor = ai >= 0 ? Object.fromEntries(
  readFileSync(flags[ai + 1], "utf8").split("\n").map((l) => l.match(/^(install|customer_key)\s*=\s*"([^"]*)"/)).filter(Boolean).map((m) => [m[1], m[2]]),
) : null;
if (genesis && !flags.includes("--test-faults")) throw new Error("--genesis is a test-faults shortcut; a product install reads the Release view");
if ("SSH_KILL" in extraVars) throw new Error("SSH_KILL is set by --test-faults with --ssh only");
const COMPAT_DATE = "2026-10-01";
// The site's two Cron Triggers, as `src/lib.rs` names them (`SWEEP_CRON`, `AUDIT_CRON`): the pack sweeper, and the fold
// audit in its own invocation (F295). The handler runs the job its trigger's expression names.
const SITE_CRONS = ["*/15 * * * *", "7,22,37,52 * * * *"];
const gen = join(here, ".gen");
mkdirSync(gen, { recursive: true });

if (!flags.includes("--skip-build")) {
  const features = flags.includes("--test-faults") ? ["--features", "test-faults"] : [];
  execFileSync("worker-build", ["--release", ...features], { cwd: here, stdio: "inherit" });
}

// Every deploy uploads `--email`'s secrets with the version (wrangler adds them; it never deletes one).
const deploy = (cfg) => wrangler(["deploy", "-c", cfg, ...(emailSecrets ? ["--secrets-file", emailSecrets] : [])]);
const wrangler = (args) =>
  execFileSync("npx", ["--prefix", resolve(here, "../../tests/m0"), "wrangler", ...args], { cwd: gen, stdio: "inherit" });

// A site binds every site's `GitShard` class, its own first: Cloudflare attaches the container config to the first
// binding of the class, which must be the script's own. Another site's binding is how the archive alarm promotes on
// that site's shard while its own rehydrates (workers/site/src/archive.rs, `SiteHost::promote`).
// `HookSequencer` (v3), `SearchShard` and `Inbox` (v4), `LogRelay` and `RunnerBroker` (v5), and `RateCounter` (v7) are new to scripts that
// exist, so phase 1 binds only a site's own; phase 2, once every site has the class, binds every site's.
const NEW_CLASSES = ["HOOKSEQ", "SEARCH", "INBOX", "LOGRELAY", "BROKER", "RATE"];
function bindings(self, targets, phase1 = false) {
  targets = targets.filter((s) => s.id === self.id || (!ringHost(self) && !ringHost(s)));
  const order = [...targets.filter((s) => s.id === self.id), ...targets.filter((s) => s.id !== self.id)];
  return [["MEMBER", "Member"], ["REGISTRY", "Registry"], ["SHARD", "GitShard"], ["HOOKSEQ", "HookSequencer"],
    ["SEARCH", "SearchShard"], ["INBOX", "Inbox"], ["LOGRELAY", "LogRelay"], ["BROKER", "RunnerBroker"],
    ["RATE", "RateCounter"],
    // A site binds only its own SSH front: the edge picks the site, and the front never calls another's.
    ...(sshStore ? [["SSHFRONT", "SshFront"]] : [])].flatMap(([b, cls]) =>
    order.filter((s) => !(phase1 && NEW_CLASSES.includes(b) && s.id !== self.id) && !(b === "SSHFRONT" && s.id !== self.id)).map((s) => ({
      name: `${b}_${s.id}`,
      class_name: cls,
      ...(s.id === self.id ? {} : { script_name: s.script }),
    })),
  );
}

// `own`: the script exists, so it can bind itself; a site new to the install gets its `SITE` binding in phase 2.
function config(site, targets, own = true, phase1 = false) {
  return {
    name: site.script,
    // With SSH on, `entry.mjs` re-exports the Rust build and adds the SSH front's JS classes.
    main: sshStore ? "../entry.mjs" : "../build/index.js",
    compatibility_date: COMPAT_DATE,
    // `enable_request_signal`: a shard object's container calls end when their caller goes away (F315,
    // `ShardHost::send`); without it a given-up validate held its container connection. A flag change is a new
    // version, so it ships only through a site day. `global_fetch_strictly_public`: the consumer fetches the edge,
    // which on a test install is a Worker on the same account's workers.dev: without it that fetch answers
    // Cloudflare's error 1042, as graft-mcp's CIMD fetch did (DECISIONS, m3fa2's finding).
    compatibility_flags: ["enable_request_signal", ...(insightsStore ? ["global_fetch_strictly_public"] : [])],
    // An `Https` site's Worker is public at its `ring_host`, where it serves only signed ring calls (src/ring.rs).
    // `--ring-public` turns on a `Binding` site's `workers.dev` route too, for another account's ring calls to its
    // members: a managed front's sites, which a cell's members reach for `Names` and `Tokens` (F284). The handler
    // answers 404 to every other public path (src/lib.rs, `fetch`).
    workers_dev: !!ringHost(site)?.endsWith(".workers.dev") || flags.includes("--ring-public"),
    ...(ringHost(site) && !ringHost(site).endsWith(".workers.dev")
      ? { routes: [{ pattern: ringHost(site), custom_domain: true }] } : {}),
    preview_urls: false,
    vars: {
      SITE_ID: String(site.id),
      GRAFTYARD_SITES: JSON.stringify(sites),
      ...(genesis ? { GRAFTYARD_GENESIS: JSON.stringify(genesis) } : {}),
      ...(anchor ? { GRAFTYARD_INSTALL: anchor.install, GRAFTYARD_CUSTOMER_KEY: anchor.customer_key } : {}),
      ...Object.fromEntries(Object.entries(extraVars).map(([k, v]) => [k, typeof v === "string" ? v : JSON.stringify(v)])),
      ...(site.id === down ? { GRAFTYARD_SITE_DOWN: "1" } : {}),
      ...(exportBucket ? { GRAFTYARD_EXPORT: "1" } : {}),
      ...(insightsStore ? { GRAFTYARD_INSIGHTS: "1", GRAFTYARD_EDGE_ORIGIN: edgeOrigin } : {}),
      // B0-24a's front kill (`ssh.mjs`, `kill`): a test install's SSH fronts only.
      ...(sshStore && flags.includes("--test-faults") ? { SSH_KILL: "1" } : {}),
    },
    durable_objects: { bindings: bindings(site, targets, phase1) },
    // The version id each member's gate counters are kept under (M5-WP4, `src/gatecount.rs`).
    version_metadata: { binding: "VERSION" },
    // The script's own fetch handler, which runs each `PrSync` first attempt in a new invocation (prsync.rs, `in_band`),
    // and `--ops <name>`'s `graft-ops`, which unwraps hook secrets for `HookSequencer` (hookseq.rs).
    services: [
      ...(own ? [{ binding: "SITE", service: site.script }] : []),
      ...(ops ? [{ binding: "OPS", service: ops }] : []),
      ...(edgeScript && sshStore ? [{ binding: "EDGE", service: edgeScript, props: { ssh: true } }] : []),
    ],
    r2_buckets: (ringHost(site) ? [site] : local).map((s) => ({ binding: `BUCKET_${s.id}`, bucket_name: s.bucket }))
      .concat(exportBucket && site.id === feedSite ? [{ binding: "EXPORT", bucket_name: exportBucket }] : []),
    ...((runKey || ringKey || sshStore || oidcStore || insightsStore) ? { secrets_store_secrets: [
      ...(runKey ? [{ binding: "RUN_SERVICE_KEY", store_id: runKey[0], secret_name: runKey[1] }] : []),
      ...(ringKey ? [{ binding: "RING_KEY", store_id: ringKey[0], secret_name: ringKey[1] }] : []),
      ...(sshStore ? ["SSH_HOST_KEY_A", "SSH_HOST_KEY_B"].map((n) => ({ binding: n, store_id: sshStore, secret_name: n })) : []),
      ...(oidcStore ? ["ACTIONS_OIDC_KEY_A", "ACTIONS_OIDC_KEY_B"].map((n) => ({ binding: n, store_id: oidcStore, secret_name: n })) : []),
      ...(insightsStore ? [{ binding: "INSIGHTS_APP_KEY_A", store_id: insightsStore, secret_name: insightsSecret }] : []),
    ] } : {}),
    ...(emailSecrets ? { send_email: [{ name: "EMAIL" }] } : {}),
    ...(pages ? { analytics_engine_datasets: [{ binding: "PAGES", dataset: pages }] } : {}),
    ...(auditStream ? { pipelines: [{ binding: "AUDIT_STREAM", stream: auditStream }] } : {}),
    containers: [{
      class_name: "GitShard",
      scheduling_policy: "durable_object",
      images: {
        git: image ? { image } : { dockerfile: resolve(here, "../../containers/git/Dockerfile") },
        ...(imagePrev ? { git_prev: { image: imagePrev } } : {}),
      },
    },
    // The SSH front's one container per site, `graft-sshd` (containers/ssh), started by its `SshFront` object.
    ...(sshStore ? [{
      class_name: "SshFront",
      scheduling_policy: "durable_object",
      images: { ssh: sshImage ? { image: sshImage } : { dockerfile: resolve(here, "../../containers/ssh/Dockerfile") } },
    }] : [])],
    // One queue per site (design/DESIGN.md, Scale, fan-out): its repository leaders produce `PrSync` batches, and this
    // script consumes them (workers/site/src/prsync.rs). Batches of one message wait at most 0 s, so a head push's
    // batch is handled at once [guess]; Queues retries a failed message 10 times, 2 s apart.
    queues: {
      producers: [{ binding: "PRSYNC", queue: queueOf(site) }],
      consumers: [{ queue: queueOf(site), max_batch_size: 10, max_batch_timeout: 0, max_retries: 10, retry_delay: 2 }],
    },
    limits: { cpu_ms: 300000 },
    // The pack sweeper (workers/site/src/sweep.rs), each site for the networks it is home for, and the fold audit.
    triggers: { crons: SITE_CRONS },
    // Per script: its applied tag and whether it already defines `SshFront` pick the list (`migrations.mjs`).
    migrations: migrations(tags[site.script], !!sshStore, sshClass.has(site.script)),
    observability: { enabled: true },
  };
}

// A Cloudflare API GET. The token reaches curl on stdin (`-H @-`), never argv, which `ps` shows.
const cfApi = (path) => execFileSync("curl", ["-sf", "-H", "@-",
  `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/${path}`],
  { input: `Authorization: Bearer ${process.env.CLOUDFLARE_API_TOKEN}\n` });

// Every site's bucket, in its site's location.
const buckets = JSON.parse(
  cfApi("r2/buckets?per_page=1000"),
).result.buckets.map((b) => b.name);
// The sites this run deploys, in this account.
const deployed = only !== null ? sites.filter((s) => s.id === only) : local;
for (const s of deployed.filter((s) => !buckets.includes(s.bucket))) {
  wrangler(["r2", "bucket", "create", s.bucket, "--location", s.region]);
}
if (exportBucket && !buckets.includes(exportBucket)) {
  wrangler(["r2", "bucket", "create", exportBucket, "--location", sites.find((s) => s.id === feedSite).region]);
  // Only the batches expire: `export-state` is rewritten only by a round that moved, so an install idle for 7 days
  // would otherwise lose its cursors.
  wrangler(["r2", "bucket", "lifecycle", "add", exportBucket, "expire7", "export/", "--expire-days", "7", "--force"]);
}

const scripts = JSON.parse(cfApi("workers/scripts")).result;
const listed = scripts.map((s) => s.id);
// Each script's applied migration tag, and the scripts that define `SshFront`, for `migrations`.
const tags = Object.fromEntries(scripts.map((s) => [s.id, s.migration_tag ?? undefined]));
const sshClass = new Set(JSON.parse(cfApi("workers/durable_objects/namespaces?per_page=1000")).result
  .filter((n) => n.class === "SshFront").map((n) => n.script));

// Each site's queue, created if missing (`graft-m1-site-a` has `graft-m1-prsync-a`).
const queueOf = (s) => s.script.replace(/-site-/, "-prsync-");
const queues = JSON.parse(
  cfApi("queues?per_page=100"),
).result.map((q) => q.queue_name);
for (const s of deployed.filter((s) => !queues.includes(queueOf(s)))) wrangler(["queues", "create", queueOf(s)]);

if (only !== null) {
  const site = sites.find((s) => s.id === only);
  // An `Https` site's script may be new: it lives in its own account and binds only itself.
  if (!site || (!ringHost(site) && !listed.includes(site.script))) throw new Error(`--only ${only}: no deployed site with that id`);
  writeFileSync(join(gen, `${site.script}.jsonc`), JSON.stringify(config(site, sites, listed.includes(site.script)), null, 2));
  deploy(`${site.script}.jsonc`);
  if (!listed.includes(site.script)) {
    console.log(`NOTE: ${site.script} was created without its own SITE binding, which a script can name only once it `
      + `exists. Run the same \`--only ${only}\` deploy again to add it (PrSync first attempts, archive promotion and `
      + `the SSH slot read need it).`);
  }
  process.exit(0);
}

// Phase 1: every site gets its own classes (a new site binds only itself; an existing one keeps its member and
// registry bindings to the sites that exist).
for (const site of local) {
  const targets = listed.includes(site.script) ? local.filter((s) => s === site || listed.includes(s.script)) : [site];
  writeFileSync(join(gen, `${site.script}.jsonc`), JSON.stringify(config(site, targets, listed.includes(site.script), true), null, 2));
  deploy(`${site.script}.jsonc`);
}
for (const site of local) {
  writeFileSync(join(gen, `${site.script}.jsonc`), JSON.stringify(config(site, sites), null, 2));
  deploy(`${site.script}.jsonc`);
}

// `--roll-shards <edge url>` (test installs only): a new version restarts no running shard container, and
// `durable_object` containers take part in no Cloudflare rollout, so a shard moves to a new image only when its object
// restarts the container. In a product install that is the site's `ContainerDay` (design/DESIGN.md, "Git cache shards
// (derived)"), not built yet. Here every running instance whose image is not `--image` is torn down and caught up
// again through the test edge's `/_bed/kill` and `/_bed/catchup`, so it starts on the new image. Needs BED_TOKEN_FILE.
const ri = flags.indexOf("--roll-shards");
if (ri >= 0) {
  const edge = flags[ri + 1];
  if (!flags.includes("--test-faults") || !image) throw new Error("--roll-shards needs --test-faults and --image");
  const bed = readFileSync(process.env.BED_TOKEN_FILE, "utf8").trim();
  const api = (path) => JSON.parse(cfApi(`containers/${path}`)).result;
  const apps = api("applications");
  // KEEP_NETS (comma-separated network ids): a held network's shards keep running on their image, as
  // tests/fanout/teardown.py's KEEP_NETS leaves them (mt10's 1048603, held 24 h for a cost measurement).
  const keep = new Set((process.env.KEEP_NETS ?? "").split(",").filter(Boolean));
  for (const site of sites) {
    const app = apps.find((a) => a.name === `${site.script}-gitshard`);
    if (!app) continue;
    for (const i of api(`applications/${app.id}/instances?per_page=1000`).instances) {
      const m = i.name.match(/^git#(\d+)#net:(\d+)$/);
      if (!m || i.status.state !== "running" || i.image === image) continue;
      if (keep.has(m[2])) {
        console.log(`roll ${i.name}: kept (KEEP_NETS)`);
        continue;
      }
      const q = `repo=${m[2]}&shard=${m[1]}`;
      // A slow catchup (repo:65536's rehydrate took 140 s, and over 300 s while another ran) is reported and the roll
      // goes on, so one repository does not leave every later instance on the old image.
      const call = (route) => {
        try {
          return execFileSync("curl", ["-s", "-m", "600", "-X", "POST", "-H", "@-", "-o", "/dev/null", "-w", "%{http_code}",
            `${edge}/_bed/${route}?${q}`], { input: `x-bed-token: ${bed}\n` }).toString();
        } catch (e) {
          return `fail(${e.status})`;
        }
      };
      console.log(`roll ${i.name} from ${i.image.slice(-12)}: kill ${call("kill")}, catchup ${call("catchup")}`);
    }
  }
}
