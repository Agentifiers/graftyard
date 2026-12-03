// `graft-mcp`'s entry (`deploy.mjs`): the Rust Worker's handlers, which `worker-build` writes to its build folder, plus
// Code Mode's two JS pieces (`src/codemode.rs`), since `worker-build` exports no Rust `WorkerEntrypoint` with props and
// the Worker Loader takes JS modules (as `workers/controller/entry.mjs` adds `Outbound`):
//
// - `CodeModeCap`, the only binding an `execute` Worker gets. Its props hold the sealed access token, which the model
//   code never sees, and each `request()` runs this script's own Rust handler for `/_codemode/request` in the
//   entrypoint's context, which reads the token from `ctx.props`, checks the org's `code_mode` again, applies the
//   deny-list, and calls the edge (`codemode::request`). A request from outside has no props, so it gets 404.
// - `runCode`, which the Rust handler calls through `globalThis.graftCodeMode` to load one new Dynamic Worker per
//   call with `globalOutbound: null`, so its `fetch()` throws: `search` gets `spec` and no binding, `execute` gets
//   `codemode` and nothing else.
//
// The model's code becomes the body of an async function in its own module, as Cloudflare's Code Mode does (Workers
// refuse `eval` and `new Function`).
import { WorkerEntrypoint } from "cloudflare:workers";
import worker from "./build/index.js";

export * from "./build/index.js";

export class CodeModeCap extends WorkerEntrypoint {
  async request(method, path, body) {
    // The Rust handler reads the token from these props, which no request from outside carries.
    const r = await worker.prototype.fetch.call(this, new Request("https://graft-mcp/_codemode/request", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ method: String(method), path: String(path), body: body ?? null }),
    }));
    return r.json();
  }
}

const RUN = `export default { async fetch(req, env) {
  try { return Response.json({ ok: true, result: await run(env) }); }
  catch (e) { return Response.json({ ok: false, error: String(e && e.message || e) }); }
} };`;

globalThis.graftCodeMode = async (env, ctx, tool, code, bearer, spec) => {
  const modules = tool === "search"
    ? { "main.js": `import spec from "./spec.json"; import body from "./code.js";\nconst run = () => body(spec);\n${RUN}`,
        "spec.json": { json: JSON.parse(spec) },
        "code.js": `export default async function (spec) {\n${code}\n}` }
    : { "main.js": `import body from "./code.js";\nconst run = (env) => body(env.codemode);\n${RUN}`,
        "code.js": `export default async function (codemode) {\n${code}\n}` };
  const loaded = env.LOADER.load({
    compatibilityDate: "2026-10-01", mainModule: "main.js", modules, globalOutbound: null,
    env: tool === "search" ? {} : { codemode: ctx.exports.CodeModeCap({ props: { bearer } }) },
  });
  const r = await loaded.getEntrypoint().fetch(new Request("https://codemode/run"));
  return r.text();
};

export default worker;
