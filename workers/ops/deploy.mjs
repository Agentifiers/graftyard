// Deploys `graft-ops`'s minting Worker for a test install: no public route (`workers_dev` off), and the `MintWrapKey`
// secret bound from the account's Secrets Store as `MINT_WRAP_KEY`. The edge reaches it through its `OPS` service
// binding (`tests/m1/integ/deploy-edge.mjs --var` cannot add one; pass `--ops <name>` there). Usage:
//   node workers/ops/deploy.mjs <name> <secrets store id> <secret name> [<wrap key slot A secret name>
//     [<slot B secret name> <current slot>]]
// The fourth argument binds `SecretsWrapKey`'s slot A as `SECRETS_WRAP_KEY_A` (current slot 0), for `/wrap` and
// `/unwrap` (M4-WP1). The fifth binds slot B as `SECRETS_WRAP_KEY_B` and the sixth names the current slot, for the
// wrapping key's rotation (M4-WP3, BF-59): deploy with both slots and B current, rewrap, then deploy with B alone.
// `--executor <executor.json>` also binds the executor of signed intents (M5-WP3, `src/exec.rs`) and its 5-minute
// Cron Trigger. The file holds `{"sites": <sites.json path>, "anchor": <install.toml path>, "scripts": {"site/0":
// "<name>", ..., "edge": "<name>"}, "deploy_token": <secret name>, "executor_key": <secret name>, "drain_key": <secret
// name>, "releases": <release bucket>, "gate": "pending", "step_dwell_ms": n, "first_day_ms": n}`; the last three are
// optional, as is `"ring_key": <secret name>`, the seed it signs its calls to `Https` sites with, and the dwells are
// for test installs only. BF-39's `"test_faults": true` builds the test-faults Worker and
// takes `"ops_kill": n`, `"step_min_entries": n`, `"rotate_published_ms": n` (BF-46: `MintWrapKey`'s publish wait) and
// `"cron"`, each ignored without it, and M6-WP1's `"recover_ms": n` (`OPS_RECOVER_MS`, the recovery window). M6-WP1's
// `"workflows": "<name>"` binds the Workflows script (`workers/workflows/deploy.mjs`) as the service `WORKFLOWS`.
// BM-5's `"mint_fail": true` (test-faults) builds with `test-mint-fail`, so every mint of the version answers 503.
// M5-WP6's `Rotate`:
// `"slots": {"DEPLOY_TOKEN": [<slot 0 secret name>, <slot 1 secret name>], "READ_TOKEN": [...], "MINT_WRAP_KEY": [...]}`
// binds both slots of each as `<NAME>_0` and `<NAME>_1`, and the `Release` view names the active one
// (`src/exec.rs`, `slot_binding`), so a `Rotate` ships no new version. Without it the unslotted bindings stand for slot 0.
// R45's `"MCP_APP_KEY"`, `"MCP_CLIENT_SECRET"` and `"INSIGHTS_APP_KEY"` take the same two names: `graft-ops` reads the
// new slot only for its `Rotate` probe, which checks the App's record lists it. `SecretsWrapKey`'s slots stay the
// fourth and fifth arguments (`_A` is slot 0, `_B` slot 1); once a `Rotate` switches it, the view's slot, not the
// sixth argument, names the slot new values wrap under. BF-46-style `"ssh_announce_ms": n` (test-faults) lowers an
// `SshHostKeys` `Rotate`'s announce wait (`OPS_SSH_ANNOUNCE_MS`), and BF-70's `"oidc_published_ms": n` an
// `ActionsOidcKey` `Rotate`'s publish wait (`OPS_OIDC_PUBLISHED_MS`).
// AM3-WP1's agents account (`src/agents.rs`): `--agents <agents.json>` binds the agents `graft-ops` instead, with no
// minting route in use. The file holds `{"anchor": <install.toml path>, "host": "<install host>", "app_id": <graftyard-
// agent App id>, "app_key": <secret name>, "executor_key": <secret name>, "deploy_token": <secret name>, "scripts":
// {"agents-front": "<name>", "controller": "<name>"}, "releases": <agents release bucket>, "gate": ..., "step_dwell_ms":
// n, "first_day_ms": n, "cron": ...}`; the last four are optional and for test installs. `GRAFTYARD_HOST` is what makes
// a run the agents one. Its MINT_WRAP_KEY argument may name any secret of the store: nothing mints there. AM3-WP6's
// `Rotate` of the two agents App keys: `"workspace_app_id": <graftyard-workspace App id>` (`WORKSPACE_APP_ID`) and
// `"slots": {"AGENT_APP_KEY": [<slot 0 secret name>, <slot 1 secret name>], "WORKSPACE_APP_KEY": [...]}` bind both
// slots of each as `<NAME>_0` and `<NAME>_1`, as the install's `slots` does, and the view names the active one
// (`graftyard_release::agents::key_bindings`); without them `AGENT_APP_KEY` (`app_key`) stands for slot 0. Both slots
// must be bound by the deploy before the first `Rotate`: a switch to a slot this version does not bind fails its probe.
// F194: `"webhook_secret": <secret name>` binds `graftyard-agent`'s webhook secret (`AGENTS_WEBHOOK_SECRET_A`, the one
// `graft-controller` checks) as `WEBHOOK_SECRET`, which an `AgentsAppKey` `Rotate`'s last step sends to the install's
// `PATCH /app/hook/config`; without it that step fails and pages, and the rotation does not end.
// M7-WP12's crons (`src/crons.rs`): either file may hold `"pages": "<Analytics Engine dataset>"`, bound as `PAGES` and
// read by the pager, and `"pager_dest": <secret name>` (`graftyard alerts init` writes `PAGER_DEST`); the executor file
// also `"traffic": "<dataset>"`, the edge's `TRAFFIC` dataset that `place_learners` reads, and `"read_token": <secret
// name>` for an install without `"slots"`. The trigger is then every minute: the pager runs each time and the
// executor every `"exec_every_min"` (default 5) minutes, so one Cron Trigger serves both. With `"pages"`, the status
// reads (`decisions/DECISIONS.md`, `status-pull`): `"vault_status": {"url": "<vault Worker URL>", "token": <secret
// name>}` and `"runners_status": {...}` for `graft-runners`, bound as `VAULT_STATUS_URL` and `VAULT_STATUS_TOKEN`, and
// `RUNNERS_STATUS_URL` and `RUNNERS_STATUS_TOKEN`; each token is the one `vault init` / `runners init` set.
// Needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID. The secret itself is written by `wrangler secrets-store secret
// create` with its value on stdin, never here.

import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { refuseSealed } from "../site/installguard.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const args = process.argv.slice(2);
const ex = args.indexOf("--executor");
const executor = ex >= 0 ? JSON.parse(readFileSync(args.splice(ex, 2)[1], "utf8")) : null;
const ag = args.indexOf("--agents");
const agents = ag >= 0 ? JSON.parse(readFileSync(args.splice(ag, 2)[1], "utf8")) : null;
if (executor && agents) throw new Error("--executor and --agents are two different graft-ops");
const [name, storeId, secretName, wrapA, wrapB, current] = args;
if (!name || !storeId || !secretName) throw new Error("usage: deploy.mjs <name> <secrets store id> <secret name>");
const out = join(here, "build");
// `"test_faults": true` in the executor file: a test install's build, with BF-39's `ops_kill` and
// `step_min_entries` (`src/exec.rs`). A product build ignores both variables, and this script sets them only here.
const faults = executor?.test_faults === true;
const features = faults ? (executor.mint_fail ? "test-mint-fail" : "test-faults") : null;
execFileSync("worker-build", ["--release", "--out-dir", out, ...(features ? ["--features", features] : [])],
  { cwd: here, stdio: "inherit" });
const gen = join(here, ".gen");
mkdirSync(gen, { recursive: true });
const cfg = {
  name,
  main: join(out, "index.js"),
  compatibility_date: "2026-10-01",
  workers_dev: false,
  preview_urls: false,
  secrets_store_secrets: [
    { binding: "MINT_WRAP_KEY", store_id: storeId, secret_name: secretName },
    ...(wrapA && wrapA !== "-" ? [{ binding: "SECRETS_WRAP_KEY_A", store_id: storeId, secret_name: wrapA }] : []),
    ...(wrapB ? [{ binding: "SECRETS_WRAP_KEY_B", store_id: storeId, secret_name: wrapB }] : []),
  ],
  ...(wrapA ? { vars: { SECRETS_WRAP_KEY_CURRENT: current ?? "0" } } : {}),
  observability: { enabled: true },
  // The version that answers each mint, which the edge counts mint errors by (`MINT_ERROR_RATIO`).
  version_metadata: { binding: "VERSION" },
};
// The pager's bindings (`src/crons.rs`): the `pages` dataset as `PAGES` and its name, and the destination secret.
function ops(f) {
  if (!f.pages) return;
  if (!/^[A-Za-z0-9_]{1,64}$/.test(f.pages)) throw new Error(`pages: ${f.pages} is not a dataset name`);
  cfg.analytics_engine_datasets = [{ binding: "PAGES", dataset: f.pages }];
  cfg.vars.PAGES_DATASET = f.pages;
  if (f.pager_dest) cfg.secrets_store_secrets.push({ binding: "PAGER_DEST", store_id: storeId, secret_name: f.pager_dest });
  for (const [key, name] of [["vault_status", "VAULT"], ["runners_status", "RUNNERS"]]) {
    const st = f[key];
    if (!st) continue;
    if (!/^https:\/\//.test(st.url ?? "") || !st.token) throw new Error(`${key} takes an https url and a token secret name`);
    cfg.vars[`${name}_STATUS_URL`] = st.url;
    cfg.secrets_store_secrets.push({ binding: `${name}_STATUS_TOKEN`, store_id: storeId, secret_name: st.token });
  }
}
if (executor) {
  refuseSealed(readFileSync(executor.anchor, "utf8"), "workers/ops/deploy.mjs");
  const sites = JSON.parse(readFileSync(executor.sites, "utf8"));
  const anchor = Object.fromEntries(readFileSync(executor.anchor, "utf8").split("\n")
    .map((l) => l.match(/^(install|customer_key)\s*=\s*"([^"]*)"/)).filter(Boolean).map((m) => [m[1], m[2]]));
  cfg.secrets_store_secrets.push(
    { binding: "DEPLOY_TOKEN", store_id: storeId, secret_name: executor.deploy_token },
    { binding: "EXECUTOR_KEY", store_id: storeId, secret_name: executor.executor_key },
    ...(executor.drain_key ? [{ binding: "DRAIN_KEY", store_id: storeId, secret_name: executor.drain_key }] : []),
    ...(executor.read_token ? [{ binding: "READ_TOKEN", store_id: storeId, secret_name: executor.read_token }] : []),
    ...(executor.ring_key ? [{ binding: "RING_KEY", store_id: storeId, secret_name: executor.ring_key }] : []),
  );
  for (const [base, names] of Object.entries(executor.slots ?? {})) {
    const bases = ["DEPLOY_TOKEN", "READ_TOKEN", "MINT_WRAP_KEY", "MCP_APP_KEY", "MCP_CLIENT_SECRET", "INSIGHTS_APP_KEY"];
    if (!bases.includes(base) || names.length !== 2) {
      throw new Error(`slots: ${base} takes two secret names`);
    }
    names.forEach((n, i) => cfg.secrets_store_secrets.push({ binding: `${base}_${i}`, store_id: storeId, secret_name: n }));
  }
  cfg.durable_objects = {
    // An `Https` site lives in another account and is reached through `ring_key`'s `RING_KEY`, not a binding.
    bindings: sites.filter((s) => !s.link?.https).flatMap((s) => [["MEMBER", "Member"], ["REGISTRY", "Registry"]]
      .map(([b, cls]) => ({ name: `${b}_${s.id}`, class_name: cls, script_name: s.script }))),
  };
  if (executor.workflows) cfg.services = [{ binding: "WORKFLOWS", service: executor.workflows }];
  if (executor.releases) cfg.r2_buckets = [{ binding: "RELEASES", bucket_name: executor.releases }];
  cfg.vars = {
    ...(cfg.vars ?? {}),
    GRAFTYARD_SITES: JSON.stringify(sites),
    GRAFTYARD_INSTALL: anchor.install,
    GRAFTYARD_CUSTOMER_KEY: anchor.customer_key,
    CF_ACCOUNT: process.env.CLOUDFLARE_ACCOUNT_ID,
    OPS_SCRIPTS: JSON.stringify(executor.scripts),
    // M5-WP4: unset reads the real gate; a test install may force `pass`, `pending`, or `breach:<why>`.
    ...(executor.gate ? { GATE: executor.gate } : {}),
    ...(executor.step_dwell_ms != null ? { STEP_DWELL_MS: String(executor.step_dwell_ms) } : {}),
    ...(executor.first_day_ms != null ? { FIRST_DAY_MS: String(executor.first_day_ms) } : {}),
    ...(faults && executor.ops_kill != null ? { OPS_KILL: String(executor.ops_kill) } : {}),
    ...(faults && executor.step_min_entries != null ? { OPS_STEP_MIN_ENTRIES: String(executor.step_min_entries) } : {}),
    ...(faults && executor.rotate_published_ms != null ? { OPS_ROTATE_PUBLISHED_MS: String(executor.rotate_published_ms) } : {}),
    ...(faults && executor.recover_ms != null ? { OPS_RECOVER_MS: String(executor.recover_ms) } : {}),
    ...(faults && executor.ssh_announce_ms != null ? { OPS_SSH_ANNOUNCE_MS: String(executor.ssh_announce_ms) } : {}),
    // BF-84: the daily jobs (bucket location, `place_learners`) every n minutes on a test install.
    ...(faults && executor.daily_every_min != null ? { OPS_DAILY_EVERY_MIN: String(executor.daily_every_min) } : {}),
    ...(faults && executor.oidc_published_ms != null ? { OPS_OIDC_PUBLISHED_MS: String(executor.oidc_published_ms) } : {}),
  };
  if (executor.traffic) cfg.vars.TRAFFIC_DATASET = executor.traffic;
  ops(executor);
  // `"cron": "* * * * *"` for BF-39's kills on a test install; the design's cadence otherwise. With a pager the trigger
  // is every minute and the executor keeps its own cadence (`OPS_EXEC_EVERY_MIN`, 1 for BF-39's `* * * * *`).
  const cron = faults && executor.cron ? executor.cron : "*/5 * * * *";
  if (executor.pages) {
    cfg.vars.OPS_EXEC_EVERY_MIN = String(executor.exec_every_min ?? (cron === "* * * * *" ? 1 : 5));
    cfg.triggers = { crons: ["* * * * *"] };
  } else {
    cfg.triggers = { crons: [cron] };
  }
}
if (agents) {
  const anchor = Object.fromEntries(readFileSync(agents.anchor, "utf8").split("\n")
    .map((l) => l.match(/^(install|customer_key)\s*=\s*"([^"]*)"/)).filter(Boolean).map((m) => [m[1], m[2]]));
  if (!/^\d+$/.test(String(agents.app_id))) throw new Error("agents.app_id is the App's numeric id");
  cfg.secrets_store_secrets.push(
    { binding: "DEPLOY_TOKEN", store_id: storeId, secret_name: agents.deploy_token },
    { binding: "AGENTS_EXECUTOR_KEY", store_id: storeId, secret_name: agents.executor_key },
    { binding: "AGENT_APP_KEY", store_id: storeId, secret_name: agents.app_key },
    ...(agents.webhook_secret
      ? [{ binding: "WEBHOOK_SECRET", store_id: storeId, secret_name: agents.webhook_secret }]
      : []),
  );
  for (const [base, names] of Object.entries(agents.slots ?? {})) {
    if (!["AGENT_APP_KEY", "WORKSPACE_APP_KEY"].includes(base) || !Array.isArray(names) || names.length !== 2) {
      throw new Error(`agents.slots: ${base} takes two secret names`);
    }
    names.forEach((n, i) =>
      cfg.secrets_store_secrets.push({ binding: `${base}_${i}`, store_id: storeId, secret_name: n }));
  }
  if (agents.workspace_app_id != null && !/^\d+$/.test(String(agents.workspace_app_id))) {
    throw new Error("agents.workspace_app_id is the App's numeric id");
  }
  if (agents.releases) cfg.r2_buckets = [{ binding: "RELEASES", bucket_name: agents.releases }];
  cfg.vars = {
    ...(cfg.vars ?? {}),
    GRAFTYARD_INSTALL: anchor.install,
    GRAFTYARD_CUSTOMER_KEY: anchor.customer_key,
    GRAFTYARD_HOST: agents.host,
    AGENT_APP_ID: String(agents.app_id),
    ...(agents.workspace_app_id != null ? { WORKSPACE_APP_ID: String(agents.workspace_app_id) } : {}),
    CF_ACCOUNT: process.env.CLOUDFLARE_ACCOUNT_ID,
    OPS_SCRIPTS: JSON.stringify(agents.scripts),
    ...(agents.gate ? { GATE: agents.gate } : {}),
    ...(agents.step_dwell_ms != null ? { STEP_DWELL_MS: String(agents.step_dwell_ms) } : {}),
    ...(agents.first_day_ms != null ? { FIRST_DAY_MS: String(agents.first_day_ms) } : {}),
  };
  ops(agents);
  if (agents.pages) {
    cfg.vars.OPS_EXEC_EVERY_MIN = String(agents.exec_every_min ?? (agents.cron === "* * * * *" ? 1 : 5));
    cfg.triggers = { crons: ["* * * * *"] };
  } else {
    cfg.triggers = { crons: [agents.cron ?? "*/5 * * * *"] };
  }
}
writeFileSync(join(gen, `${name}.jsonc`), JSON.stringify(cfg, null, 2));
execFileSync("npx", ["--prefix", resolve(here, "../../tests/m0"), "wrangler", "deploy", "-c", `${name}.jsonc`], { cwd: gen, stdio: "inherit" });
