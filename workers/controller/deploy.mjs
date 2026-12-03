// Deploys `graft-controller` (`workers/controller`, `src/worker.rs` and `src/taskbox.rs`) to the agents account
// (design/AGENT-LAYER.md, Shape, "Controller"; build/BUILD-PLAN.md, AM3-WP1). Usage:
//   node workers/controller/deploy.mjs <name> --secret <store id>/<secret name> [--bad] [--test-faults]
//     [--upload-only] [--taskbox <taskbox.json>]
// - `WEBHOOK_SECRET` is the Secrets Store binding of `--secret`, the `graftyard-agent` webhook secret.
// - `VERSION` is the version metadata binding, the version report `graft-agents-front` checks against its
//   `ControllerPointer` pin (`x-graftyard-controller-version`), and the version a `TaskBox` runs.
// - No workers.dev route: only `graft-agents-front` reaches it, over its `fetch()` service binding.
// - `--taskbox` adds the `TaskBox` Durable Object (DECISIONS "`controller-taskbox`"): the class, its one
//   `durable_object`-policy container application, and from `<taskbox.json>` ({"agent_app_id", "workspace_app_id",
//   "store", "image", "host", "harness", "route_others", "agents_front", "secrets"}) the `sandbox` image (a registry image, or a Dockerfile path relative to the
//   repository root, which wrangler builds), the two App ids, the Secrets Store bindings
//   `AGENT_APP_KEY`, `WORKSPACE_APP_KEY`, and `MODEL_KEY` in `store`, and `AGENTS_FRONT`, the `fetch()` binding to
//   `graft-agents-front` with `props` `{"pointer": true}`. AM3-WP6: `"slots": {"AGENT_APP_KEY": [<slot 0 secret name>,
//   <slot 1 secret name>], "WORKSPACE_APP_KEY": [...]}` also binds both slots of each App key as `<NAME>_0` and
//   `<NAME>_1`; the slots `graft-agents-front`'s view names pick the one each App JWT is signed with, so a `Rotate`
//   ships no version, and a deploy with both slots must precede the first one. `agents_front` is optional: the two
//   scripts bind each other, so the first deploy of an install omits it, and the one after `graft-agents-front`
//   exists adds it. A
//   `graftyard_task` delivery starts a box from `host` (`GRAFTYARD_HOST`, the install's host), `harness` (`HARNESS`,
//   the Sandbox's command as an array), and the optional `route_others` (`ROUTE_OTHERS`, the route's model and
//   registry arms, `[]` without).
// - `--taskbox` also adds `OrgSlots` (`ORGSLOTS`, migration `v2`), one Durable Object per org holding its live task
//   leases, and from `<taskbox.json>`'s optional `org_concurrency` ({"default": n, "<org login>": n}) the variable
//   `ORG_CONCURRENCY`, the per-org caps; without it no org is capped.
// `STATUS_TOKEN` (the `/_controller/status` secret) is set separately with `wrangler secret put STATUS_TOKEN`, its
// value on stdin; no secret value passes through this script. `--bad` builds with the `test-bad` feature, LF-7's bad
// N+1, for test installs only. `--test-faults` builds with LM-3's kill-row routes (`Cargo.toml`), test installs only. `--upload-only` uploads a version without deploying it (`wrangler versions upload`), for
// a `ControllerRoll`, which the agents `graft-ops` deploys by percentage. Needs CLOUDFLARE_API_TOKEN and
// CLOUDFLARE_ACCOUNT_ID of the agents account (the runner account on test installs). This is the ops path: no request
// path runs it.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const [name, ...flags] = process.argv.slice(2);
const flag = (f) => { const i = flags.indexOf(f); return i >= 0 ? flags[i + 1] : undefined; };
const [storeId, secretName] = flag("--secret")?.split("/") ?? [];
if (!name || name.startsWith("--") || !storeId || !secretName) {
  throw new Error("usage: node workers/controller/deploy.mjs <name> --secret <store id>/<secret name> [--bad] [--test-faults] [--upload-only] [--taskbox <taskbox.json>]");
}

const out = join(here, "build");
const feats = [flags.includes("--bad") && "test-bad", flags.includes("--test-faults") && "test-faults"].filter(Boolean);
const features = feats.length ? ["--features", feats.join(",")] : [];
execFileSync("worker-build", ["--release", "--out-dir", out, ...features], { cwd: here, stdio: "inherit" });
const gen = join(here, ".gen");
mkdirSync(gen, { recursive: true });
const tbPath = flag("--taskbox");
const tb = tbPath ? JSON.parse(readFileSync(tbPath, "utf8")) : null;
if (tb && (!/^\d+$/.test(String(tb.agent_app_id)) || !/^\d+$/.test(String(tb.workspace_app_id)) || !tb.store || !tb.image
  || !tb.host || !Array.isArray(tb.harness))) {
  throw new Error(`${tbPath}: needs agent_app_id, workspace_app_id, store, image, host, and harness`);
}
const sandboxImage = tb && (/Dockerfile$/.test(tb.image) ? { dockerfile: resolve(here, "../..", tb.image) } : { image: tb.image });
const cfg = {
  name,
  // With the `TaskBox`, `entry.mjs` re-exports the Rust build and adds `Outbound`, the Sandbox's router.
  main: tb ? join(here, "entry.mjs") : join(out, "index.js"),
  compatibility_date: "2026-10-01",
  workers_dev: false,
  preview_urls: false,
  version_metadata: { binding: "VERSION" },
  secrets_store_secrets: [
    { binding: "WEBHOOK_SECRET", store_id: storeId, secret_name: secretName },
    // `secrets` maps a binding to its secret's name in `store` (`graftyard agents init` names them
    // `<prefix>AGENTS_APP_KEY_A` and `<prefix>WORKSPACE_APP_KEY_A`, OPEN-QUESTIONS A58); a binding it leaves out keeps
    // its own name, and one it maps to null is not bound (`MODEL_KEY` for a harness that calls no model).
    ...(tb ? ["AGENT_APP_KEY", "WORKSPACE_APP_KEY", "MODEL_KEY"]
      .map((n) => [n, tb.secrets && n in tb.secrets ? tb.secrets[n] : n]).filter(([, s]) => s)
      .map(([n, s]) => ({ binding: n, store_id: tb.store, secret_name: s })) : []),
    ...Object.entries(tb?.slots ?? {}).flatMap(([base, names]) => {
      if (!["AGENT_APP_KEY", "WORKSPACE_APP_KEY"].includes(base) || !Array.isArray(names) || names.length !== 2) {
        throw new Error(`${tbPath}: slots.${base} takes two secret names`);
      }
      return names.map((n, i) => ({ binding: `${base}_${i}`, store_id: tb.store, secret_name: n }));
    }),
  ],
  ...(tb ? {
    vars: { AGENT_APP_ID: String(tb.agent_app_id), WORKSPACE_APP_ID: String(tb.workspace_app_id),
      GRAFTYARD_HOST: tb.host, HARNESS: JSON.stringify(tb.harness),
      ROUTE_OTHERS: JSON.stringify(tb.route_others ?? []),
      ...(tb.org_concurrency ? { ORG_CONCURRENCY: JSON.stringify(tb.org_concurrency) } : {}) },
    ...(tb.agents_front ? { services: [{ binding: "AGENTS_FRONT", service: tb.agents_front, props: { pointer: true } }] } : {}),
    durable_objects: { bindings: [{ name: "TASKBOX", class_name: "TaskBox" },
      { name: "ORGSLOTS", class_name: "OrgSlots" }] },
    containers: [{ class_name: "TaskBox", scheduling_policy: "durable_object",
      images: { sandbox: sandboxImage } }],
    migrations: [{ tag: "v1", new_sqlite_classes: ["TaskBox"] }, { tag: "v2", new_sqlite_classes: ["OrgSlots"] }],
  } : {}),
  observability: { enabled: true },
};
writeFileSync(join(gen, `${name}.jsonc`), JSON.stringify(cfg, null, 2));
const cmd = flags.includes("--upload-only") ? ["versions", "upload"] : ["deploy"];
execFileSync("npx", ["--prefix", resolve(here, "../../tests/m0"), "wrangler", ...cmd, "-c", `${name}.jsonc`],
  { cwd: gen, stdio: "inherit" });
