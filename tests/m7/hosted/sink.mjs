// The scratch sink for M7-WP9's hosted rows (tests/m7/results/m7-wp9-bf80.md, m7-wp9-bf81.md): Email Routing hands
// mail for `sink@<SINK_DOMAIN>` (and, with subaddressing on, `sink+<name>@`) to this Worker, which stores each message
// whole in the bucket bound as `SINK` under `mail/<arrival>-<8 hex>-<to>`, so a row reads links and headers with no
// mailbox. Deployed once per row, with a config file outside the repository, and deleted at teardown:
//   {"name": "<install>-sink", "main": "<repo>/tests/m7/hosted/sink.mjs", "compatibility_date": "2026-11-01",
//    "workers_dev": false, "r2_buckets": [{"binding": "SINK", "bucket_name": "<bucket>"}]}
//   npx --prefix tests/m0 wrangler deploy -c <config.json>
export default {
  async email(message, env) {
    const raw = await new Response(message.raw).arrayBuffer();
    const tag = crypto.randomUUID().slice(0, 8);
    await env.SINK.put(`mail/${new Date().toISOString()}-${tag}-${message.to}`, raw);
  },
};
