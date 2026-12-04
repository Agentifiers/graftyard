// F276 bed's site entry (`run.sh`): tests/coldwrite/site.mjs (the site script's own build, member calls held CALL_MS,
// `/mk`) plus `/m?site=S&chain=C&path=P`, one raw call to member `C#1#fS`, and `/f276throw?n=N`, which arms the import
// `glue.mjs` INJECT names to throw N times in this script's isolate (site 0's: the front sends both to SITE0).
import site, * as classes from "./out/index.js";

export const { Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const RAFT = new Set(["/raft", "/campaign", "/suspect", "/ping", "/rtt", "/join"]);

export class Member extends classes.Member {
  constructor(state, env) {
    super(state, env);
    this.cwName = state.id.name ?? "?";
    this.cwSite = env.SITE_ID;
    this.cwMs = Number(env.CALL_MS ?? 0);
  }
  async fetch(req) {
    const path = new URL(req.url).pathname;
    if (RAFT.has(path) || req.headers.get("x-cw-direct") === "1") return super.fetch(req);
    const t0 = Date.now();
    if (this.cwMs > 0) await sleep(this.cwMs);
    const r = await super.fetch(req);
    console.log(`cwcall ${t0} ${Date.now() - t0} ${this.cwSite} ${this.cwName} ${path} ${req.headers.get("x-graft-sent-by") ?? "-"} ${r.status}`);
    return r;
  }
}

async function mk(env, chain, record) {
  const stub = (s) => env[`MEMBER_${s}`].getByName(`${chain}#${record.generation}#f${s}`);
  const call = async (s, path, body) => {
    const r = await stub(s).fetch(`https://member${path}`, {
      method: body === undefined ? "GET" : "POST",
      headers: { "x-cw-direct": "1" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const t = await r.text();
    let v = t;
    try { v = JSON.parse(t); } catch {}
    return { status: r.status, body: v };
  };
  const joins = [];
  for (const s of record.sites) {
    const me = { site: s, kind: "full", slot: s, generation: record.generation, do_name: `${chain}#${record.generation}#f${s}` };
    joins.push((await call(s, "/join", { chain, me, record })).status);
  }
  let role = null;
  for (let i = 0; i < 50 && role !== "leader"; i++) {
    await call(record.home, "/campaign", {});
    role = (await call(record.home, "/status")).body?.role ?? null;
    if (role !== "leader") await sleep(200);
  }
  return { chain, joins, role };
}

export default class extends site {
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/f276throw") {
      const was = globalThis.__f276_throw;
      if (url.searchParams.has("n")) globalThis.__f276_throw = Number(url.searchParams.get("n"));
      return new Response(`was ${was}\n`);
    }
    if (url.pathname === "/m") {
      // F276 bed: one raw call to member `chain#1#f<site>`.
      const s = url.searchParams.get("site"), chain = url.searchParams.get("chain");
      const stub = this.env[`MEMBER_${s}`].getByName(`${chain}#1#f${s}`);
      const body = req.method === "POST" ? await req.text() : undefined;
      return stub.fetch(`https://member${url.searchParams.get("path")}`, { method: req.method, headers: { "x-cw-direct": "1" }, body });
    }
    if (url.pathname === "/mk") {
      const record = JSON.parse(url.searchParams.get("record"));
      return Response.json(await mk(this.env, url.searchParams.get("chain"), record));
    }
    return super.fetch(req);
  }
}
