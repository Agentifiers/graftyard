// One new head on an agent ref of m7w/bf62 (BF-62 on graft-m7w4): rewrites the ref's file and pushes it as m7w, so
// the edge writes a `PathSet` and the `Insights` consumer plans a job. Prints the new head.
//   node tests/m7/wp4/push.mjs <edge> <row dir> <agent: a1|a2|a3> <tag>
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [EDGE, OUT, x, tag] = process.argv.slice(2);
const seed = JSON.parse(readFileSync(`${OUT}/seed.json`, "utf8"));
const a = seed.agents[x];
const dir = mkdtempSync(join(tmpdir(), "m7w4-push-"));
writeFileSync(join(dir, ".cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${OUT}/m7w.pat")"\n`, { mode: 0o700 });
const wt = join(dir, "wt");
const git = (args, cwd = wt) => execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${dir}/.cred.sh`,
  "-c", "user.name=m7w", "-c", "user.email=m7w@bf62.example", ...args], { cwd, stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, GIT_TERMINAL_PROMPT: "0" } }).toString();
git(["clone", "-q", "--single-branch", "-b", a.ref.replace("refs/heads/", ""), `${EDGE}/${seed.name}.git`, wt], dir);
writeFileSync(join(wt, a.file), `${readFileSync(join(wt, a.file), "utf8")}// ${tag}\n`);
git(["commit", "-q", "-am", `${x}: ${tag}`]);
git(["push", "-q", "origin", `HEAD:${a.ref}`]);
console.log(JSON.stringify({ ref: a.ref, pr: a.pr, head: git(["rev-parse", "HEAD"]).trim(), at: new Date().toISOString() }));
