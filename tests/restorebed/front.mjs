// restorebed's front (`run.sh`): the one address the CLI and the driver reach an install at. `/call`, `/raw` and
// `/bucket` go to site 0's driver (`driver.mjs`); `/_s3/<bucket>/<key>` is R2's S3 API over the site buckets, as
// `graftyard restore apply` writes them with a site-bucket token (`PUT` create-only, `HEAD`); everything else goes to
// the edge, as graft-front passes requests on.
//
// The S3 stand-in checks what R2 checks: each request's SigV4 signature, recomputed here from the bed's key pair and
// independently of `lifeboat/src/feed.rs` (403 if it differs), the payload's `x-amz-content-sha256` and
// `x-amz-checksum-sha256` against the body (400 `BadDigest`), and `If-None-Match: *` (412 when the key exists). It
// stores `x-amz-meta-*` as custom metadata and the body's SHA-256 as the object's checksum, as R2 does for a single put.
const enc = new TextEncoder();
const hexOf = (b) => [...new Uint8Array(b)].map((x) => x.toString(16).padStart(2, "0")).join("");
const sha = async (s) => hexOf(await crypto.subtle.digest("SHA-256", typeof s === "string" ? enc.encode(s) : s));
async function hmac(key, msg) {
  const k = await crypto.subtle.importKey("raw", key, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return new Uint8Array(await crypto.subtle.sign("HMAC", k, enc.encode(msg)));
}
const uri = (s, path) =>
  [...enc.encode(s)].map((b) => {
    const c = String.fromCharCode(b);
    if (/[A-Za-z0-9\-_.~]/.test(c) || (path && c === "/")) return c;
    return "%" + b.toString(16).toUpperCase().padStart(2, "0");
  }).join("");

// SigV4 as AWS documents it: true if `req` is signed by S3_KEY_ID/S3_SECRET over its signed headers and `payload`.
async function signed(req, url, env, payload) {
  const auth = req.headers.get("authorization") ?? "";
  const m = auth.match(/^AWS4-HMAC-SHA256 Credential=([^/]+)\/(\d{8})\/([^/]+)\/s3\/aws4_request, SignedHeaders=([^,]+), Signature=([0-9a-f]{64})$/);
  if (!m || m[1] !== env.S3_KEY_ID) return false;
  const [, , day, region, names, sig] = m;
  const list = names.split(";");
  if (!list.includes("host") || !list.includes("x-amz-content-sha256") || !list.includes("x-amz-date")) return false;
  if ([...list].sort().join(";") !== names) return false;
  const date = req.headers.get("x-amz-date") ?? "";
  if (req.headers.get("x-amz-content-sha256") !== payload || !date.startsWith(day)) return false;
  const lines = list.map((k) => `${k}:${(req.headers.get(k) ?? "").trim()}`);
  const q = [...url.searchParams].map(([k, v]) => `${uri(k, false)}=${uri(v, false)}`).sort().join("&");
  const canonical = [req.method, uri(decodeURIComponent(url.pathname), true), q, ...lines, "", names, payload].join("\n");
  const toSign = `AWS4-HMAC-SHA256\n${date}\n${day}/${region}/s3/aws4_request\n${await sha(canonical)}`;
  let k = await hmac(enc.encode(`AWS4${env.S3_SECRET}`), day);
  for (const p of [region, "s3", "aws4_request"]) k = await hmac(k, p);
  return hexOf(await hmac(k, toSign)) === sig;
}

const counts = { put: 0, exists: 0, head: 0, refused: 0, bad_digest: 0 };

async function s3(req, url, env) {
  const [, , bucket, ...rest] = url.pathname.split("/");
  const b = env[JSON.parse(env.S3_BUCKETS)[bucket]];
  const key = decodeURIComponent(rest.join("/"));
  if (!b || !key) return new Response("<Error><Code>NoSuchBucket</Code></Error>", { status: 404 });
  const body = req.method === "PUT" ? await req.arrayBuffer() : new ArrayBuffer(0);
  const sum = await sha(body);
  if (!(await signed(req, url, env, sum))) { counts.refused++; return new Response("<Error><Code>SignatureDoesNotMatch</Code></Error>", { status: 403 }); }
  if (req.method === "HEAD") {
    counts.head++;
    const o = await b.head(key);
    return o ? new Response(null, { headers: { "content-length": String(o.size) } }) : new Response(null, { status: 404 });
  }
  if (req.method !== "PUT") return new Response("<Error><Code>NotImplemented</Code></Error>", { status: 501 });
  const b64 = req.headers.get("x-amz-checksum-sha256");
  const bin = new Uint8Array(await crypto.subtle.digest("SHA-256", body));
  if (b64 !== null && b64 !== btoa(String.fromCharCode(...bin))) { counts.bad_digest++; return new Response("<Error><Code>BadDigest</Code></Error>", { status: 400 }); }
  const meta = {};
  for (const [k, v] of req.headers) if (k.startsWith("x-amz-meta-")) meta[k.slice(11)] = v;
  const onlyIf = req.headers.get("if-none-match") === "*" ? { etagDoesNotMatch: "*" } : undefined;
  const put = await b.put(key, body, { sha256: sum, customMetadata: meta, onlyIf });
  if (put === null) { counts.exists++; return new Response("<Error><Code>PreconditionFailed</Code></Error>", { status: 412 }); }
  counts.put++;
  return new Response(null, { status: 200 });
}

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const path = url.pathname;
    if (path.startsWith("/_s3/")) return s3(req, url, env);
    if (path === "/_s3stats") return Response.json(counts);
    if (path === "/call" || path === "/raw" || path === "/bucket") return env.SITE.fetch(req);
    // The edge serves its REST API only on its `HOST` (`graftyard_wire::Host`), as graft-front passes it on.
    if (path.startsWith("/api/v3/")) {
      url.hostname = "restorebed.example";
      req = new Request(url, req);
    }
    const r = await env.EDGE.fetch(req);
    return new Response(r.body, { status: r.status, headers: r.headers });
  },
};
