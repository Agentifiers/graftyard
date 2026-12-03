// The sealed-install guard (M7-WP1; `design/DESIGN.md`, "Install operations", Tools). Wrangler creates a customer
// install's scripts once; `graftyard seal` then sets `sealed = true` in install.toml's `[mode]` table, and from there
// only `graft-ops` creates versions, each through a signed intent. Every deploy tool that reads the trust anchor calls
// `refuseSealed` on it first, so a Wrangler deploy cannot give a sealed install's script a version outside a site day.
// A test install has no `[mode]` table and is never refused.

// Whether install.toml's text has `sealed = true` in its `[mode]` table.
export function sealed(text) {
  let table = null;
  for (const raw of text.split("\n")) {
    const line = raw.replace(/#.*$/, "").trim();
    const t = line.match(/^\[([^\]]+)\]$/);
    if (t) table = t[1].trim();
    else if (table === "mode" && /^sealed\s*=\s*true$/.test(line)) return true;
  }
  return false;
}

// Throws when the install.toml text is a sealed install's.
export function refuseSealed(text, tool) {
  if (sealed(text)) {
    throw new Error(`${tool}: this install is sealed (install.toml [mode] sealed = true); only graft-ops creates versions now, through a signed intent (graftyard release roll)`);
  }
}
