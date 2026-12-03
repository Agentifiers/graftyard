//! Install creates every `Tokens` and every `Names` shard's group ahead of time (`decisions/OPEN-QUESTIONS.md`, R20,
//! decided by the operator for `Tokens`; `decisions/DECISIONS.md`, "`signup-groups`", for `Names`). A code's row lands
//! on one of 3,072 `Tokens` shards by its hash, and a signup's login and account rows on two of 1,024 `Names` shards by
//! theirs; creating a group on the request path cost a device-code request a median 13.0 s
//! (`tests/m3/results/m3-hosted.md`, "Latency") and a signup two such waits (F215); most of it is each new member
//! measuring its peers on `/join`.
//!
//! One invocation cannot create 1,024 groups: each create is about ten subrequests, and an invocation may hold six
//! connections waiting at once (`research/cloudflare.md`, Workers limits). So `graftyard install` posts ranges of at
//! most `RANGE_MAX` shards, a few at once, after the genesis commits. `create` is idempotent (a probe that answers
//! returns at once), so a failed range is retried by running `install` again.
//!
//! `POST /api/graftyard/v1/release/{tokens,names}?from=F&count=N` carries the signed genesis as its body, the same
//! credential as the entries endpoint: the edge accepts it against its anchor and creates only if it is the genesis the
//! `Release` group holds, so the route fans out for nobody but the install's customer. Answers 200 when every shard in
//! the range leads, 503 with the failures otherwise, 422 for a body that is not the held genesis.

use futures_util::StreamExt;
use graftyard_identity::{NAME_SHARDS, TOKEN_SHARDS};
use graftyard_lookup::create;
use graftyard_release::accept_genesis;
use graftyard_types::{ChainId, NameShard, PlacementRecord, SystemChain, TokenShard};
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;

pub const TOKENS_PATH: &str = "/api/graftyard/v1/release/tokens";
pub const NAMES_PATH: &str = "/api/graftyard/v1/release/names";
/// The most shards one request creates.
pub const RANGE_MAX: u16 = 16;
/// Shards created at once inside one invocation: three `/join`s each, under the six-connection limit.
const AT_ONCE: usize = 2;

/// The sharded system chains install creates every group of.
#[derive(Clone, Copy)]
pub enum Family {
    Tokens,
    Names,
}

impl Family {
    pub fn of_path(path: &str) -> Option<Family> {
        match path {
            TOKENS_PATH => Some(Family::Tokens),
            NAMES_PATH => Some(Family::Names),
            _ => None,
        }
    }

    fn shards(self) -> u16 {
        match self {
            Family::Tokens => TOKEN_SHARDS,
            Family::Names => NAME_SHARDS,
        }
    }

    fn chain(self, s: u16) -> ChainId {
        match self {
            Family::Tokens => ChainId::Tokens(TokenShard(s)),
            Family::Names => ChainId::Names(NameShard(s)),
        }
    }

    fn system(self) -> SystemChain {
        match self {
            Family::Tokens => SystemChain::Tokens,
            Family::Names => SystemChain::Names,
        }
    }
}

fn answer(status: u16, v: Value) -> Result<Response> {
    Ok(Response::from_json(&v)?.with_status(status))
}

/// `from` and `count` from the query, `count` clamped to `RANGE_MAX` and the range to the shards that exist.
fn range(url: &Url, family: Family) -> std::result::Result<std::ops::Range<u16>, String> {
    let q = |k: &str| url.query_pairs().find(|(n, _)| n == k).and_then(|(_, v)| v.parse::<u16>().ok());
    let from = q("from").ok_or("from")?;
    let count = q("count").unwrap_or(RANGE_MAX).min(RANGE_MAX);
    let last = family.shards();
    if from >= last {
        return Err(format!("from {from} is past the last shard ({})", last - 1));
    }
    Ok(from..from.saturating_add(count).min(last))
}

/// Creates the groups of `family`'s `shards` from `record`, `AT_ONCE` at a time.
async fn create_range(
    c: &Ctx<'_>,
    family: Family,
    record: &PlacementRecord,
    shards: std::ops::Range<u16>,
) -> Result<Response> {
    let b = c.bindings();
    let (from, to) = (shards.start, shards.end);
    let results: Vec<(u16, std::result::Result<(), String>)> = futures_util::stream::iter(shards)
        .map(|s| {
            let b = &b;
            async move { (s, create(b, family.chain(s), record, &json!({})).await) }
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    let failed: Vec<Value> =
        results.iter().filter_map(|(s, r)| r.as_ref().err().map(|e| json!({ "shard": s, "error": e }))).collect();
    let status = if failed.is_empty() { 200 } else { 503 };
    answer(status, json!({ "from": from, "to": to, "created": results.len() - failed.len(), "failed": failed }))
}

pub async fn shards(c: &Ctx<'_>, req: &mut Request, family: Family) -> Result<Response> {
    if req.method() != Method::Post {
        return answer(405, json!({ "message": "POST the signed genesis" }));
    }
    let shards = match range(&req.url()?, family) {
        Ok(r) => r,
        Err(e) => return answer(422, json!({ "message": e })),
    };
    let Some(anchor) = c.anchor else { return answer(422, json!({ "message": "this edge has no trust anchor" })) };
    let bytes = req.bytes().await?;
    let genesis = match accept_genesis(&anchor, &bytes) {
        Ok(g) => g,
        Err(e) => return answer(422, json!({ "message": e.to_string(), "refusal": e.variant() })),
    };
    match graftyard_lookup::read_genesis(&c.bindings()).await {
        Ok(held) if held == bytes => {}
        Ok(_) => return answer(422, json!({ "message": "not the genesis the Release group holds" })),
        Err(e) => return answer(503, json!({ "message": e })),
    }
    let Some(record) = genesis.placement(family.system()).cloned() else {
        return answer(422, json!({ "message": "the genesis does not place this chain" }));
    };
    create_range(c, family, &record, shards).await
}

/// `/_bed/precreate?from=F&count=N[&family=names]`: the same ranges on a test install with no `Release` group, under
/// the `GRAFTYARD_GENESIS` stand-in's record.
#[cfg(feature = "test-faults")]
pub const BED_PATH: &str = "/_bed/precreate";

#[cfg(feature = "test-faults")]
pub async fn bed(c: &Ctx<'_>, req: &Request) -> Result<Response> {
    let token = c.env.secret("BED_TOKEN")?.to_string();
    if req.headers().get("x-bed-token")?.as_deref() != Some(token.as_str()) {
        return crate::text(c.rid, 404, "not found\n");
    }
    let url = req.url()?;
    let family = match url.query_pairs().find(|(k, _)| k == "family").map(|(_, v)| v.into_owned()).as_deref() {
        Some("names") => Family::Names,
        _ => Family::Tokens,
    };
    let shards = match range(&url, family) {
        Ok(r) => r,
        Err(e) => return answer(422, json!({ "message": e })),
    };
    let record = c.system_record(family.chain(0)).await.map_err(Error::RustError)?;
    create_range(c, family, &record, shards).await
}
