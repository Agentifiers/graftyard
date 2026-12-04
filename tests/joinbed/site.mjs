// joinbed's site entry (`run.sh`): the site script's own build (`workers/site`, test-faults), with every `/ping` a
// `Member` answers held PING_MS first, a stand-in for the round trip to its region, and logged as one `jbping` line
// (when it arrived, the site, the object's name). `/join1?chain=C&record=R&site=S` posts one `/join` to site S's
// bootstrap member of chain C under record R, through the member's own route as `graftyard_lookup::create` does, and
// answers how long it took with the member's answer. `/mk1?chain=C&record=R` creates C's group as
// `graftyard_lookup::create` does (F215): the three bootstrap joins at once with `background`, `/campaign` on the home
// until it leads, then `/place` with `background`, and answers each join's time.
import site, * as classes from "./out/index.js";

export const { Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export class Member extends classes.Member {
  constructor(state, env) {
    super(state, env);
    this.jbName = state.id.name ?? "?";
    this.jbSite = env.SITE_ID;
    this.jbMs = Number(env.PING_MS ?? 0);
  }
  async fetch(req) {
    if (new URL(req.url).pathname === "/ping") {
      console.log(`jbping ${Date.now()} ${this.jbSite} ${this.jbName}`);
      await sleep(this.jbMs);
    }
    return super.fetch(req);
  }
}

async function mk1(env, chain, record) {
  const stub = (s) => env[`MEMBER_${s}`].getByName(`${chain}#${record.generation}#f${s}`);
  const call = async (s, path, body) => {
    const r = await stub(s).fetch(`https://member${path}`, {
      method: body === undefined ? "GET" : "POST",
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const t = await r.text();
    let v = t;
    try { v = JSON.parse(t); } catch {}
    return { status: r.status, body: v };
  };
  const t0 = Date.now();
  const joins = await Promise.all(record.sites.map(async (s) => {
    const me = { site: s, kind: "full", slot: s, generation: record.generation, do_name: `${chain}#${record.generation}#f${s}` };
    const r = await call(s, "/join", { chain, me, record, background: true });
    return { site: s, status: r.status, ms: Date.now() - t0 };
  }));
  let role = null;
  for (let i = 0; i < 50 && role !== "leader"; i++) {
    await call(record.home, "/campaign", {});
    role = (await call(record.home, "/status")).body?.role ?? null;
    if (role !== "leader") await sleep(200);
  }
  const led = Date.now() - t0;
  const place = await call(record.home, "/place", { background: true });
  return { joins, role, led, place, t0 };
}

export default class extends site {
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/mk1") {
      const record = JSON.parse(url.searchParams.get("record"));
      return Response.json(await mk1(this.env, url.searchParams.get("chain"), record));
    }
    if (url.pathname !== "/join1") return super.fetch(req);
    const chain = url.searchParams.get("chain");
    const record = JSON.parse(url.searchParams.get("record"));
    const s = Number(url.searchParams.get("site"));
    const name = `${chain}#${record.generation}#f${s}`;
    const me = { site: s, kind: "full", slot: s, generation: record.generation, do_name: name };
    const t0 = Date.now();
    const r = await this.env[`MEMBER_${s}`].getByName(name).fetch("https://member/join", {
      method: "POST",
      body: JSON.stringify({ chain, me, record }),
    });
    const text = await r.text();
    let body = text;
    try { body = JSON.parse(text); } catch {}
    return Response.json({ status: r.status, ms: Date.now() - t0, t0, body });
  }
}
