// f201bed's requests (`run.sh`): on coldwrite's seed (owner `cw`, repository `r`, the owner's PAT), two forks of `cw/r`
// into the owner's account through edge 1 (`POST /repos/cw/r/forks`, names `r-f0` and `r-f1`), each waited until its
// `GET` answers, then `GET /repos/cw/r` and `GET /repos/cw/r-f0` on each edge. The token is never printed.
//   node tests/f201bed/drive.mjs <front url> <bed dir>
// Edge 0 (the base build) must answer what graft-m4a measured on main (F201: `forks_count` 0, a fork `fork: false`
// with no `parent`); edge 1 (the head) the fork fields. Exits 1 on any other answer.
import { readFileSync } from "node:fs";

const [F, B] = process.argv.slice(2);
const seed = JSON.parse(readFileSync(`${B}/seed.json`, "utf8"));
const R = `${seed.login}/${seed.repo}`;

async function api(EDGE, method, path, body) {
  const r = await fetch(`${F}/api/v3/repos/${path}`, {
    method, body: body ? JSON.stringify(body) : undefined,
    headers: { authorization: `token ${seed.token}`, "content-type": "application/json", "user-agent": "curl/8.5.0", "x-cw-edge": EDGE },
  });
  const t = await r.text();
  let v = null;
  try { v = JSON.parse(t); } catch {}
  return { status: r.status, body: v };
}

let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };
const names = ["f0", "f1"].map((s) => `${seed.repo}-${s}`);
for (const name of names) {
  const f = await api("1", "POST", `${R}/forks`, { name });
  check(f.status === 202 && f.body?.fork === true && f.body?.parent?.full_name === R,
    `fork ${name}: ${f.status} fork ${f.body?.fork} parent ${f.body?.parent?.full_name}`);
}
for (const name of names) {
  let s = 0;
  for (let i = 0; i < 60 && s !== 200; i++) {
    s = (await api("1", "GET", `${seed.login}/${name}`)).status;
    if (s !== 200) await new Promise((r) => setTimeout(r, 1000));
  }
  check(s === 200, `${seed.login}/${name} answers GET (${s})`);
}
const want = { "0": { count: 0, fork: false, parent: undefined }, "1": { count: 2, fork: true, parent: R } };
for (const [EDGE, w] of Object.entries(want)) {
  const base = await api(EDGE, "GET", R);
  const one = await api(EDGE, "GET", `${seed.login}/${names[0]}`);
  check(base.status === 200 && base.body?.forks_count === w.count && base.body?.fork === false,
    `edge ${EDGE}: ${R} forks_count ${base.body?.forks_count} fork ${base.body?.fork} (want ${w.count}, false)`);
  check(one.status === 200 && one.body?.fork === w.fork && one.body?.parent?.full_name === w.parent,
    `edge ${EDGE}: ${names[0]} fork ${one.body?.fork} parent ${one.body?.parent?.full_name} (want ${w.fork}, ${w.parent})`);
}
console.log(`${bad} unexpected answers`);
process.exit(bad ? 1 : 0);
