// The idle bed's cold trial (`README.md`): reset both followers, wake the group with git advertisements until each
// new boot names the leader, then time each follower's first `write: true` narrow write read of the boot.
//   node tests/idlebed/cold.mjs <front> <token from seed.json> <label>
const [F, T, label] = process.argv.slice(2);
const spec = { at: { id: 65536, owner: "cw", owner_id: 7000001, name: "r" }, milestones: false,
  write: { rest: { method: "POST", tail: ["issues", "4", "comments"], body: { body: "x" } } } };
const call = (s, path, body) => fetch(`${F}/m?site=${s}&chain=repo:65536&path=${path}`, { method: body ? "POST" : "GET", body });
const adv = () => fetch(`${F}/cw/r.git/info/refs?service=git-upload-pack`, { headers: { authorization: "Basic " + Buffer.from("x:" + T).toString("base64"), "x-cw-edge": "0" } }).then((r) => r.text());
for (const s of [1, 2]) await call(s, "/reset", "{}").then((r) => r.text());
await new Promise((r) => setTimeout(r, 1500));
// Wake each new boot with a cheap call that builds nothing, and wait until it names the leader, so the timed read is
// the first narrow write read of the boot, not a walk for a leader (F302's leaderless follower).
const known = async (s) => (await (await call(s, "/status")).json()).leader != null;
const { request } = await import("node:http");
const u = new URL(F);
const write = () => new Promise((ok) => {
  const r = request({ host: u.hostname, port: u.port, method: "POST", path: "/api/v3/repos/cw/r/issues", timeout: 60_000,
    headers: { host: "cw.example", authorization: `token ${T}`, "x-cw-edge": "0", "user-agent": "idlebed", accept: "application/vnd.github+json", "content-type": "application/json" } },
    (res) => { res.resume(); res.on("end", () => ok(res.statusCode)); });
  r.on("error", () => ok(0)); r.end(JSON.stringify({ title: "wake", body: "b" }));
});
const t0 = Date.now();
let learned = -1;
for (let i = 0; i < 120; i++) {
  await adv();
  if ((await known(1)) && (await known(2))) { learned = Date.now() - t0; break; }
  await new Promise((r) => setTimeout(r, 250));
}
const boots = [];
for (const s of [0, 1, 2]) boots.push(String((await (await call(s, "/status")).json()).boot ?? "").slice(0, 6));
const out = [];
for (const s of [1, 2]) {
  let tries = 0;
  for (;;) {
    tries++;
    await adv();
    const t = Date.now();
    const v = await (await call(s, "/read", JSON.stringify({ q: { rows: { access: true, write: spec }, ranges: true }, index: true }))).json();
    const ms = Date.now() - t;
    if (v?.value?.write === true) { out.push({ s, ms, tries }); break; }
    if (tries >= 10) { out.push({ s, ms, tries, err: Object.keys(v?.error ?? {}).join(",") }); break; }
    await new Promise((r) => setTimeout(r, 300));
  }
}
console.log(JSON.stringify({ label, boots, learnedMs: learned, out }));
