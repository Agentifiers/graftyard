//! Prints access tokens sealed as `graft-mcp` seals them, for `tests/codemodebed/run.sh`: the seal key's 64 hex
//! characters in, `{"write": ..., "read": ...}` out, both for `acme/mono` with audience `https://mcp.bed.example/`
//! and the upstream `ghu_codemodebedupstream`. Test beds only: a real install never prints a token.

use graftyard_mcp::{McpToken, Sealed, Sealer, ToolsetMask, Url, WriteScope};

fn main() {
    let key = std::env::args().nth(1).and_then(|k| Sealer::key_from_hex(&k)).expect("usage: seal <64 hex characters>");
    let sealer = Sealer::new(vec![key]).expect("one key");
    let tok = |write: WriteScope, n: u8| {
        let t = McpToken {
            aud: Url("https://mcp.bed.example/".into()),
            sub: 7,
            client: Url("https://client.example/oauth/client.json".into()),
            grant: "7.1".into(),
            repos: vec!["acme/mono".into()],
            tools: ToolsetMask::DEFAULT,
            write,
            upstream: "ghu_codemodebedupstream".into(),
            exp: u64::MAX,
        };
        sealer.seal(Sealed::Access, &t, [n; 12])
    };
    let out = serde_json::json!({ "write": tok(WriteScope::Write, 1), "read": tok(WriteScope::Read, 2) });
    println!("{out}");
}
