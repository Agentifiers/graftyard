// The evaluation bundle's egress (`graftyard evaluation bundle`; F250): the site Worker's `globalOutbound`. A request
// to `SHARD_ORIGIN`, the `shard-server` the bundle runs on loopback beside workerd (the site's `SHARD_URL`), goes to it
// through the `SHARD` external service; every other request goes out through this Worker's own outbound, the
// bundle's `internet` network, which allows public addresses only. So the site reaches its shard server and no other
// local address: a webhook aimed at loopback reaches neither graft-blob nor the shard server.
export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.origin === env.SHARD_ORIGIN) return env.SHARD.fetch(request);
    return fetch(request);
  },
};
