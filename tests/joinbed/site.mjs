// joinbed's site entry (`run.sh`): the site script's own build (`workers/site`, test-faults), with every `/ping` a
// `Member` answers held PING_MS first, a stand-in for the round trip to its region, and logged as one `jbping` line
// (when it arrived, the site, the object's name). `/join1?chain=C&record=R&site=S` posts one `/join` to site S's
// bootstrap member of chain C under record R, through the member's own route as `graftyard_lookup::create` does, and
// answers how long it took with the member's answer.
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

export default class extends site {
  async fetch(req) {
    const url = new URL(req.url);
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
