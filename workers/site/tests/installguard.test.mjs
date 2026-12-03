// The sealed-install guard (`workers/site/installguard.mjs`) over install.toml texts as `graftyard init` and
// `graftyard seal` write them. Run with `node --test 'workers/site/tests/*.test.mjs'`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { refuseSealed, sealed } from "../installguard.mjs";

const HEAD = `install = "01J0000000000000000000000A"
account = "acct"
zone = "git.acme.example"
customer_key = "${"a".repeat(64)}"
evaluation = false
`;
const mode = (s) => `${HEAD}
[mode]
kind = "self-hosted"
vault_account = "vault"
sealed = ${s}
`;

test("a sealed mode install is refused", () => {
  assert.equal(sealed(mode(true)), true);
  assert.throws(() => refuseSealed(mode(true), "deploy.mjs"), /sealed.*only graft-ops creates versions/);
});

test("an unsealed mode install and a test install deploy", () => {
  assert.equal(sealed(mode(false)), false);
  assert.equal(sealed(HEAD), false);
  refuseSealed(HEAD, "deploy.mjs");
});

test("only the [mode] table's sealed counts", () => {
  // A `sealed = true` key under another table, such as a site's, is not the install's seal.
  const other = `${HEAD}
[[sites]]
id = 0
sealed = true

[mode]
kind = "byoc"
vault_account = "vault"
`;
  assert.equal(sealed(other), false);
  // The mode table ahead of an array of tables still counts.
  assert.equal(sealed(`${mode(true)}\n[[sites]]\nid = 0\n`), true);
});
