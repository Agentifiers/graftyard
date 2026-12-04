// capbed's site entry (`run.sh`): the site script's own build (`workers/site`, test-faults) and `/mk?chain=C&record=R`,
// which joins a chain's three bootstrap members under record R and campaigns until one leads, as coldwrite's does.
// Unlike coldwrite's, member calls are not held: the bed measures one tenant against another on the same machine.
import site, * as classes from "./out/index.js";

export const { Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const RAFT = new Set(["/raft", "/campaign", "/suspect", "/ping", "/rtt", "/join"]);

export const { Member, RateCounter } = classes;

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
    if (url.pathname === "/mk") {
      const record = JSON.parse(url.searchParams.get("record"));
      return Response.json(await mk(this.env, url.searchParams.get("chain"), record));
    }
    return super.fetch(req);
  }
}
