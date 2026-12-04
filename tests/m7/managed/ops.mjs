// The managed row's `graft-ops` stand-in (`tests/m7/results/m7-wp3-managed-row-plan.md`), bound to the cell's edge as
// `OPS`, hosted (`graft-cell-ops`) and in the rehearsal (`bed.sh`): `/mint` answers a fake token for the grant it was
// sent, as tenantbed's does. The row checks who may mint, not the token, and a real cell `graft-ops` would need a
// `MintWrapKey` and a `PutVerifyingKey` on the front's `Tokens`. No public route: only the cell's edge binds it.
export default {
  async fetch(req) {
    if (new URL(req.url).pathname !== "/mint") return new Response("{}", { status: 404 });
    const g = await req.json();
    return Response.json({ token: `ghs_row_${g.installation}_${Date.now()}`, expires_at: Date.now() + 3600000, jti: "row" });
  },
};
