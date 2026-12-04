// connbed's caller (`run.sh`): `/?n=N&giveup=MS&abort=1` sends N calls to one `GitShard` object of the site script
// (`/load`, one container call each, which the stand-in holds) and gives each up after MS ms, as the edge's hedge or a
// gone client gives up a shard call. With `abort=1` it aborts the call, as the edge's `shard_call` does on drop;
// without, it leaves it running, as a dropped stub fetch did before F315's fix.
export default {
  async fetch(req, env) {
    const u = new URL(req.url);
    const n = Number(u.searchParams.get("n") ?? 20);
    const giveup = Number(u.searchParams.get("giveup") ?? 300);
    const abort = u.searchParams.get("abort") === "1";
    const stub = env.SHARD_0.getByName("connbed");
    const calls = [];
    for (let i = 0; i < n; i++) {
      const ac = new AbortController();
      const call = stub.fetch("https://shard/load", { signal: abort ? ac.signal : undefined }).catch(() => {});
      calls.push(Promise.race([call, new Promise((ok) => setTimeout(ok, giveup))]).then(() => abort && ac.abort()));
    }
    await Promise.all(calls);
    return new Response(`gave up ${n}`);
  },
};
