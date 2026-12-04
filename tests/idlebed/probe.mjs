// The idle bed's probe (`run.sh`): one tier read straight to each follower of `repo:65536` by read-index, timed.
// KIND=write (default) is the narrow write read the edge sends for `POST issues/{n}/comments`
// (`workers/edge/src/api.rs`, `write_tier_rows`), whose answer calls `named_accounts`; KIND=access is the read gate's
// access rows alone, which does not. Before it each member's `/status` (role, boot). Prints one JSON line.
//   [KIND=access] node tests/idlebed/probe.mjs <front> <label>
const [F, label] = process.argv.slice(2);
const chain = "repo:65536";
const call = async (s, path, body) => {
  const t = Date.now();
  const r = await fetch(`${F}/m?site=${s}&chain=${chain}&path=${path}`, {
    method: body === undefined ? "GET" : "POST",
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(60_000),
  });
  const text = await r.text();
  let v = text;
  try { v = JSON.parse(text); } catch {}
  return { ms: Date.now() - t, status: r.status, v };
};
const st = await Promise.all([0, 1, 2].map((s) => call(s, "/status")));
const roles = st.map((r) => r.v?.role ?? r.status);
const boots = st.map((r) => String(r.v?.boot ?? "").slice(0, 6));
const spec = {
  at: { id: 65536, owner: "cw", owner_id: 7000001, name: "r" },
  milestones: false,
  write: { rest: { method: "POST", tail: ["issues", "4", "comments"], body: { body: "idle bed" } } },
};
const rows = process.env.KIND === "access" ? { access: true } : { access: true, write: spec };
const q = { q: { rows, ranges: true }, index: true };
const reads = [];
for (const s of [0, 1, 2]) {
  if (roles[s] === "leader") continue;
  const r = await call(s, "/read", q);
  const v = r.v?.value;
  reads.push({ site: s, ms: r.ms, status: r.status, write: v?.write ?? null,
    error: r.v?.error ? JSON.stringify(r.v.error).slice(0, 120) : (r.v?.overloaded ? "overloaded" : null) });
}
console.log(JSON.stringify({ label, kind: process.env.KIND ?? "write", at: new Date().toISOString(), roles, boots, reads }));
