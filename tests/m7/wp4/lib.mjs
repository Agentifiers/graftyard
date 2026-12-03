// Shared by BF-62's hosted drivers on graft-m7w4 (`tests/m7/results/m7-wp4-bf62.md`): raw member calls through the
// install's own tools edge (tests/m1/wp7/edge.ts), the edge's API under m7w's PAT, and `scan`, which refuses a log
// line holding a token. Self-contained: no other install's files. Environment: M7W4 (the install's dir, default
// ~/.graft-m7w4), GRAFT_EDGE, GRAFT_TOOLS_EDGE.
import { appendFileSync, readFileSync } from "node:fs";

const W = process.env.M7W4 ?? `${process.env.HOME}/.graft-m7w4`;
export const EDGE = process.env.GRAFT_EDGE;
export const TOOLS = process.env.GRAFT_TOOLS_EDGE;
const TOOLS_TOKEN = readFileSync(`${W}/tools.token`, "utf8").trim();
export const ROW = `${W}/row`;
export const PAT = readFileSync(`${ROW}/m7w.pat`, "utf8").trim();
export const seed = JSON.parse(readFileSync(`${ROW}/seed.json`, "utf8"));
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const secrets = [TOOLS_TOKEN, PAT, readFileSync(`${W}/bed.token`, "utf8").trim()];
export function scan(line) {
  if (secrets.some((s) => line.includes(s)) || /gh[pousr]_[A-Za-z0-9]{36}/.test(line)) throw new Error("a secret reached a log line");
  return line;
}
export const log = (m) => console.log(scan(`${new Date().toISOString()} ${m}`));
export const row = (file, v) => appendFileSync(file, scan(JSON.stringify(v)) + "\n");

async function post(url, body, headers, timeout) {
  for (let i = 0; ; i++) {
    try {
      const r = await fetch(url, { method: "POST", body: JSON.stringify(body), headers: { "content-type": "application/json", ...headers }, signal: AbortSignal.timeout(timeout) });
      const t = await r.text();
      if (!r.ok) throw new Error(`${r.status} ${t.slice(0, 200)}`);
      return JSON.parse(t);
    } catch (e) {
      if (i >= 3) throw e;
      await sleep(1500 * (i + 1));
    }
  }
}
/** One raw call to a member of `chain` on `site` (first generation's object unless `doName`): `{status, v}`. */
export const member = (chain, site, path, body, deadline = 30_000, doName = undefined) =>
  post(`${TOOLS}/member`, { chain, site, path, body, deadline, gen: 1, do_name: doName }, { authorization: `Bearer ${TOOLS_TOKEN}` }, deadline + 30_000);
/** Each site's current voter object of `chain`, from the newest committed config any first-generation member
 * reports: a voter replaced since the group was made has a later generation's name (`repo:<r>#5#f1`). */
const VOTERS = new Map();
export async function voters(chain, fresh = false) {
  const c = VOTERS.get(chain);
  if (c && !fresh && Date.now() - c.at < 60_000) return c.names;
  const sts = await Promise.all([0, 1, 2].map((s) => member(chain, s, "/status", undefined, 15_000).then((r) => r.v, () => null)));
  const newest = sts.filter((st) => st?.config?.config?.normal?.voters).sort((a, b) => b.config.index - a.config.index)[0];
  const names = newest ? Object.fromEntries(newest.config.config.normal.voters.map((v) => [v.site, v.do_name])) : {};
  VOTERS.set(chain, { at: Date.now(), names });
  return names;
}
/** `member` on the site's current voter. */
export async function voter(chain, site, path, body, deadline = 30_000) {
  const names = await voters(chain);
  try { return await member(chain, site, path, body, deadline, names[site]); }
  catch (e) { VOTERS.delete(chain); throw e; }
}
export async function statuses(chain) {
  return Promise.all([0, 1, 2].map((s) => voter(chain, s, "/status", undefined, 15_000).then((r) => ({ site: s, ...r.v }), (e) => ({ site: s, error: String(e).slice(0, 100) }))));
}
export async function leaderOf(chain) {
  for (let i = 0; i < 30; i++) {
    const l = (await statuses(chain)).filter((s) => s.role === "leader").sort((a, b) => b.term - a.term)[0];
    if (l) return l.site;
    await sleep(1000);
  }
  throw new Error(`no leader for ${chain}`);
}
/** The edge's API as m7w: `{status, body, ms}`; `path` starts with /api/. */
export async function api(method, path, body, extra = {}) {
  const t0 = Date.now();
  try {
    const r = await fetch(`${EDGE}${path}`, { method, headers: { authorization: `token ${PAT}`, accept: "application/vnd.github+json",
      "user-agent": "graftyard-m7w4", ...(body ? { "content-type": "application/json" } : {}), ...extra },
      body: body && JSON.stringify(body), signal: AbortSignal.timeout(120_000) });
    const t = await r.text();
    let b; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 300); }
    return { status: r.status, body: b, ms: Date.now() - t0 };
  } catch (e) {
    return { status: 0, body: String(e).slice(0, 200), ms: Date.now() - t0 };
  }
}
