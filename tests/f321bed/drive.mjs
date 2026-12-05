// f321bed's requests (`run.sh`): on coldwrite's seed (owner `cw`, repository `r`, whose group no push has created
// yet), the repository's bootstrap members on sites 0 and 1 refuse their first `/join`, so the first read's `create`
// joins site 2's member alone. Then `GET /repos/cw/r` on edge 0 (the base build) until BASE_FOR ms pass, and on edge 1
// (the head build) until it answers 200. The base must stay at 5xx on every try (main's loop: the lone member reads as
// a group with no config and `create` never runs again); the head must answer 200 on its first try, within one
// LOOKUP_FOR (20 s), with the refused members joined then. The token is never printed.
//   node tests/f321bed/drive.mjs <front url> <bed dir> <dev log>
import { readFileSync } from "node:fs";

const [F, B, LOG] = process.argv.slice(2);
const BASE_FOR = Number(process.env.BASE_FOR ?? 50000);
const seed = JSON.parse(readFileSync(`${B}/seed.json`, "utf8"));
const R = `${seed.login}/${seed.repo}`;
const chain = `repo:${seed.id}`;

async function get(EDGE) {
  const t0 = Date.now();
  const r = await fetch(`${F}/api/v3/repos/${R}`, {
    headers: { authorization: `token ${seed.token}`, "user-agent": "curl/8.5.0", "x-cw-edge": EDGE },
  });
  const t = await r.text();
  return { status: r.status, ms: Date.now() - t0, text: t.slice(0, 160).replace(/\s+/g, " ") };
}

let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };
const log = () => readFileSync(LOG, "utf8");
const lines = (tag) => log().split("\n").filter((l) => l.includes(`${tag} `) && l.includes(`${chain}#1#`));

await fetch(`${F}/refuse?chain=${chain}&sites=0,1&n=1`);
const first = await get("0");
console.log(`edge 0 first read: ${first.status} in ${first.ms} ms: ${first.text}`);
check(lines("f321refused").length === 2 && lines("f321join").some((l) => l.endsWith("#f2")),
  `the first create's joins: refused ${lines("f321refused").map((l) => l.split(" ").pop())}, joined ${lines("f321join").map((l) => l.split(" ").pop())}`);
const base = [first];
const end = Date.now() + BASE_FOR;
while (Date.now() < end) base.push(await get("0"));
check(base.every((r) => r.status >= 500),
  `edge 0 (base): ${base.length} reads over ${BASE_FOR} ms, statuses ${[...new Set(base.map((r) => r.status))]}, each ${base.map((r) => r.ms).join(",")} ms`);
const joinsBefore = lines("f321join").length;
const head = await get("1");
console.log(`edge 1 first read: ${head.status} in ${head.ms} ms: ${head.text}`);
check(head.status === 200 && head.ms < 20000, `edge 1 (head): the first read answers ${head.status} in ${head.ms} ms (< LOOKUP_FOR 20000)`);
const joined = lines("f321join").slice(joinsBefore).map((l) => l.split(" ").pop());
check(joined.some((n) => n.endsWith("#f0")) && joined.some((n) => n.endsWith("#f1")), `the head's create joined ${joined}`);
const again = await get("0");
check(again.status === 200, `edge 0 then reads the healed group: ${again.status} in ${again.ms} ms`);
console.log(`${bad} unexpected answers`);
process.exit(bad ? 1 : 0);
