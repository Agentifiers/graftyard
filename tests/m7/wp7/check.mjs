// M7-WP7's hosted restore row (`tests/m7/results/m7-wp7-restore.md`): the destination after `graftyard restore
// apply`, through its public routes only, against what `seed.mjs a` and `seed.mjs b` wrote on the source.
//   node tests/m7/wp7/check.mjs <dst edge> <seed out dir>
// Set A must be there and set B must not: the keep PATs answer 200 and m7ra's late PAT 401 (revoked after the cutoff,
// re-applied); the org answers by name; `own` and `orgrepo` are at set A's last heads (not b1's) and `after` is 404;
// m7ra's SSH keys list `keep` and not `late` (removed after the cutoff, re-applied); `big`, when seeded, is at its last
// head and clones `fsck --strict` clean; and `own` takes a new push over HTTPS. Prints one line per check and exits 1 on any failure. Tokens go in headers and a credential helper only.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [EDGE, OUT] = process.argv.slice(2);
const state = JSON.parse(readFileSync(`${OUT}/seed.json`));
const pat = (login, name) => readFileSync(`${OUT}/${login}-${name}.pat`, "utf8").trim();
let bad = 0;
const judge = (ok, what) => { bad += !ok; console.log(`${new Date().toISOString()} ${ok ? "PASS" : "FAIL"} ${what}`); };

async function api(method, path, token) {
  const r = await fetch(`${EDGE}${path}`, {
    method, headers: { accept: "application/vnd.github+json", "user-agent": "graftyard-m7r", authorization: `token ${token}` },
    signal: AbortSignal.timeout(120_000),
  });
  const t = await r.text();
  let b = null; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 200); }
  return { status: r.status, body: b };
}

/** `git ls-remote` of `full`'s main over HTTPS as `login`'s keep PAT, through a credential helper. */
function git(args, cwd, token) {
  const d = mkdtempSync(join(tmpdir(), "m7r-chk-"));
  writeFileSync(join(d, "tok"), token, { mode: 0o600 });
  writeFileSync(join(d, "cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${d}/tok")"\n`, { mode: 0o700 });
  return execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${d}/cred.sh`, "-c", "user.name=m7r",
    "-c", "user.email=m7r@x", ...args], { cwd: cwd ?? d, env: { ...process.env, GIT_TERMINAL_PROMPT: "0" },
    stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 }).toString();
}

for (const login of ["m7ra", "m7rb"]) {
  const r = await api("GET", "/api/v3/user", pat(login, "keep"));
  judge(r.status === 200 && r.body?.login === login && r.body?.id === state.users[login].id,
    `${login} keep PAT: GET /user ${r.status} login ${r.body?.login} id ${r.body?.id}`);
}
const late = await api("GET", "/api/v3/user", pat("m7ra", "late"));
judge(late.status === 401, `m7ra late PAT (revoked after the cutoff): GET /user ${late.status}`);
const lateB = await api("GET", "/api/v3/user", pat("m7rb", "late"));
judge(lateB.status === 200, `m7rb late PAT (never revoked): GET /user ${lateB.status}`);

const org = await api("GET", `/api/v3/orgs/${state.org.login}`, pat("m7ra", "keep"));
judge(org.status === 200 && org.body?.id === state.org.id, `GET /orgs/${state.org.login}: ${org.status} id ${org.body?.id}`);
const mem = await api("GET", `/api/v3/orgs/${state.org.login}/memberships/m7ra`, pat("m7ra", "keep"));
judge(mem.status === 200 && mem.body?.role === "admin", `m7ra's membership in ${state.org.login}: ${mem.status} ${mem.body?.role}`);

const keys = await api("GET", "/api/v3/user/keys", pat("m7ra", "keep"));
const ids = (Array.isArray(keys.body) ? keys.body : []).map((k) => k.id);
judge(keys.status === 200 && ids.includes(state.keys.keep) && !ids.includes(state.keys.late),
  `m7ra's SSH keys: ${keys.status} [${ids.join(", ")}]: keep ${state.keys.keep} listed, late ${state.keys.late} not`);

// Set A's last head on each repository: `own` without b1 (pushed after the cutoff), `orgrepo` as pushed, and `big`
// (restored in pages) at its last push, when the seed made it.
const heads = [["own", state.repos.own.heads[1]], ["orgrepo", state.repos.orgrepo.heads[0]]];
if (state.repos.big) heads.push(["big", state.repos.big.heads.at(-1)]);
for (const [name, head] of heads) {
  const full = state.repos[name].full;
  const r = await api("GET", `/api/v3/repos/${full}`, pat("m7ra", "keep"));
  judge(r.status === 200 && r.body?.id === state.repos[name].id, `GET /repos/${full}: ${r.status} id ${r.body?.id}`);
  let got = "";
  try { got = git(["ls-remote", `${EDGE}/${full}.git`, "refs/heads/main"], null, pat("m7ra", "keep")).split("\t")[0]; } catch (e) { got = `error ${e.stderr}`; }
  judge(got === head, `${full} main over HTTPS: ${got.slice(0, 80)} (set A's ${head})`);
}
if (state.repos.big) {
  const d = mkdtempSync(join(tmpdir(), "m7r-big-"));
  try {
    git(["clone", "-q", `${EDGE}/${state.repos.big.full}.git`, join(d, "wt")], d, pat("m7ra", "keep"));
    git(["fsck", "--strict"], join(d, "wt"), pat("m7ra", "keep"));
    const n = git(["ls-tree", "--name-only", "HEAD"], join(d, "wt"), "").trim().split("\n").filter((f) => f.startsWith("big")).length;
    judge(n === state.repos.big.heads.length, `${state.repos.big.full} clone, fsck --strict clean: ${n} big files`);
  } catch (e) {
    judge(false, `${state.repos.big.full} clone: ${String(e.stderr ?? e).slice(0, 300)}`);
  }
}
const after = await api("GET", `/api/v3/repos/m7ra/after`, pat("m7ra", "keep"));
judge(after.status === 404, `m7ra/after (created after the cutoff): ${after.status}`);

// A clone with every object set A's pushes made, then a new push that the edge acknowledges and serves back.
const full = state.repos.own.full;
const d = mkdtempSync(join(tmpdir(), "m7r-own-"));
try {
  git(["clone", "-q", `${EDGE}/${full}.git`, join(d, "wt")], d, pat("m7ra", "keep"));
  git(["fsck", "--strict"], join(d, "wt"), pat("m7ra", "keep"));
  const files = git(["ls-tree", "--name-only", "HEAD"], join(d, "wt"), pat("m7ra", "keep")).trim().split("\n");
  judge(files.includes("a2.txt") && !files.includes("b1.txt"), `${full} clone, fsck --strict clean: files [${files.join(", ")}]`);
  writeFileSync(join(d, "wt", "restored.txt"), `restored ${new Date().toISOString()}\n`);
  git(["add", "restored.txt"], join(d, "wt"), "");
  git(["commit", "-q", "-m", "m7r after restore"], join(d, "wt"), "");
  git(["push", "-q", "origin", "HEAD:refs/heads/main"], join(d, "wt"), pat("m7ra", "keep"));
  const mine = git(["rev-parse", "HEAD"], join(d, "wt"), "").trim();
  const served = git(["ls-remote", `${EDGE}/${full}.git`, "refs/heads/main"], null, pat("m7ra", "keep")).split("\t")[0];
  judge(served === mine, `${full} takes a push after the restore: main ${served} (pushed ${mine})`);
} catch (e) {
  judge(false, `${full} clone and push: ${String(e.stderr ?? e).slice(0, 300)}`);
}
console.log(bad ? `${bad} checks failed` : "every check passed");
process.exit(bad ? 1 : 0);
