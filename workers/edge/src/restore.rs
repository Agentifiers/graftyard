//! `POST /api/graftyard/v1/release/restore` (`design/DESIGN.md`, "Install operations", Whole-install restore, step 2;
//! `decisions/DECISIONS.md`, "`restore-manifest`"): one restored chain's committed rows from entry 1, as stored, and the
//! restore manifest the customer signed, with no token, because the manifest's signature is the credential, as a
//! signed entry's is on the entries endpoint.
//!
//! The body is JSON: `{"chain", "manifest": hex, "rows": [hex], "owner"?}`. The edge checks the manifest against its
//! anchor and the held restore genesis's cutoff (`crate::lifeboat`'s site half checks the same before it stores), then
//! sends the body to each voter the rows' last config names, at its own object name, each of which joins from entry 1's
//! record and takes the rows through the importer. With every voter fed, it waits out the importer's promise and asks
//! the record's home voter to campaign, as `create` asks a new group's. A rerun is idempotent: a member that holds the
//! rows skips them, and a group that leads answers the probe.
//!
//! A chain too large for one body comes in pages (`decisions/DECISIONS.md`, "`restore-pages`"): `"from"` names the
//! page's first index, `"head"` carries entry 1 and the chain's last config row, which the manifest signed, so every
//! page reaches the same voters, and the page's last row is one the manifest signed as a page end. The edge feeds a
//! page below the chain's index to the voters and answers 202 with what each holds; each voter's importer resumes from
//! its last row, and a voter starts no campaign until it holds the index. The page that ends at the index is the
//! chain's last, and the call then goes on as for a chain posted whole.
//!
//! Step 4 rides on the same call (`decisions/DECISIONS.md`, "`restore-reapply`"): `"reapply"` lists, as JSON text, the
//! revocation-class commands to commit on the chain after its rows, which the edge takes only when their digest is the
//! one the manifest signed for the chain. Once a voter leads, it commits each as the operator under a request id drawn
//! from that digest (`reapply_rid`), so a rerun joins each committed row instead of committing it again.
//!
//! Step 5 too (`decisions/DECISIONS.md`, "`restore-open`"): every restored voter keeps its write gate closed, refusing
//! all but those re-apply commands, until `"open"`, the customer's open statement over this manifest, comes with a
//! later call. Then, once the chain leads and every re-apply command has an outcome, the edge sends it to each voter's
//! `/restore_open`, which checks it and that the voter holds the manifest's index, and answers `"opened": true` when
//! every voter opened. A chain the manifest holds for a missing pack stays closed, `"opened": false`.
//!
//! Answers 200 `{"chain", "index", "voters": [..], "leader", "held", "reapplied": [..], "opened"}` once a voter leads and every
//! re-apply command has an outcome (`ok` or `refused`, such as a token already revoked), `held` when the manifest holds
//! the chain read-only for a missing pack (`decisions/DECISIONS.md`, "`restore-packs`"); 202 with the same and no
//! leader when every voter holds the rows but no election finished inside the call (run it again); 422 for a manifest,
//! rows or re-apply commands the check refuses; 503 when a voter did not take the rows or a command reached no outcome.

use graftyard_lookup::{Bindings, post_within};
use graftyard_release::restore::{RestoreManifest, reapply_digest, reapply_rid};
use graftyard_types::{AccountId, ChainId, RequestId};
use serde::Deserialize;
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;

pub const RESTORE_PATH: &str = "/api/graftyard/v1/release/restore";
/// How long one voter's `/restore` may take: one join and up to a few thousand rows through the importer [guess].
const FEED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

fn answer(status: u16, v: Value) -> Result<Response> {
    Ok(Response::from_json(&v)?.with_status(status))
}

#[derive(Deserialize)]
struct Body {
    chain: ChainId,
    manifest: String,
    rows: Vec<String>,
    #[serde(default)]
    owner: Option<AccountId>,
    /// Step 4's commands for this chain, each its JSON text, in commit order.
    #[serde(default)]
    reapply: Vec<String>,
    /// Step 5's open statement, hex (`graftyard_release::restore::sign_open`).
    #[serde(default)]
    open: Option<String>,
    /// A page's first index: 1 for a chain posted whole or its first page.
    #[serde(default = "first")]
    from: u64,
    /// A paged chain's entry 1 and last config row, hex (`RestoreManifest::join_rows`).
    #[serde(default)]
    head: Vec<String>,
}

fn first() -> u64 {
    1
}

pub async fn restore(c: &Ctx<'_>, req: &mut Request) -> Result<Response> {
    if req.method() != Method::Post {
        return answer(405, json!({ "message": "POST a chain's rows and the restore manifest" }));
    }
    let Some(anchor) = c.anchor else { return answer(422, json!({ "message": "this edge has no trust anchor" })) };
    let bytes = req.bytes().await?;
    let body: Body = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(e) => return answer(422, json!({ "message": format!("body: {e}") })),
    };
    let b = c.bindings();
    let cutoff = match graftyard_lookup::genesis(&b, &anchor).await {
        Ok(g) => match g.restore {
            Some(r) => r.cutoff,
            None => return answer(422, json!({ "message": "this install's genesis is no restore genesis" })),
        },
        Err(e) => return answer(503, json!({ "message": e })),
    };
    let manifest = match graftyard_lookup::unhex(&body.manifest)
        .ok_or_else(|| "the manifest is not hex".to_string())
        .and_then(|m| RestoreManifest::verify(&m, &anchor.customer))
    {
        Ok(m) if m.install == anchor.install && m.cutoff == cutoff => m,
        Ok(_) => return answer(422, json!({ "message": "the manifest is for another install or cutoff" })),
        Err(e) => return answer(422, json!({ "message": e })),
    };
    // A repository's family needs its owner, which the CLI reads from the restored `Names` rows (`RepoOwner`).
    if matches!(body.chain, ChainId::Repo(_) | ChainId::RepoMeta(_) | ChainId::Network(_)) && body.owner.is_none() {
        return answer(422, json!({ "message": format!("{} is restored with its owner", body.chain) }));
    }
    let Some((index, _)) = manifest.chain(body.chain) else {
        return answer(422, json!({ "message": format!("the manifest names no {}", body.chain) }));
    };
    let texts: Vec<Vec<u8>> = body.reapply.iter().map(|c| c.as_bytes().to_vec()).collect();
    if !manifest.reapplies(body.chain, &texts) {
        return answer(
            422,
            json!({ "message": format!("the re-apply commands are not the ones the manifest signed for {}", body.chain) }),
        );
    }
    let cmds: Vec<Value> = match body.reapply.iter().map(|c| serde_json::from_str(c)).collect() {
        Ok(v) => v,
        Err(e) => return answer(422, json!({ "message": format!("a re-apply command: {e}") })),
    };
    let hexes = |v: &[String]| -> Option<Vec<Vec<u8>>> { v.iter().map(|r| graftyard_lookup::unhex(r)).collect() };
    let (Some(rows), Some(head)) = (hexes(&body.rows), hexes(&body.head)) else {
        return answer(422, json!({ "message": "a row is not hex" }));
    };
    let Some(end) = (body.from + rows.len() as u64).checked_sub(1).filter(|e| *e >= body.from && body.from >= 1) else {
        return answer(422, json!({ "message": "no rows, or rows from 0" }));
    };
    if end > index.0 {
        return answer(422, json!({ "message": format!("the rows run past the manifest's index {}", index.0) }));
    }
    let join = match manifest.join_rows(body.chain, body.from, &rows, &head) {
        Ok(j) => j,
        Err(e) => return answer(422, json!({ "message": e })),
    };
    let (record, voters) = match graftyard_raft::import::restore_voters(body.chain, &join) {
        Ok(v) => v,
        Err(e) => return answer(422, json!({ "message": e })),
    };
    let fed = feed(&b, &voters, &bytes).await;
    let names: Vec<Value> = voters.iter().map(|m| json!({ "site": m.site.0, "member": m.do_name })).collect();
    // A voter past the page's end holds it: one past the index has elected and committed its term's `Noop` (or more)
    // since an earlier run.
    let failed: Vec<&Value> = fed.iter().filter(|v| v["held"].as_u64().is_none_or(|h| h < end)).collect();
    if !failed.is_empty() {
        let status = if fed.iter().any(|v| v["status"] == json!(422)) { 422 } else { 503 };
        return answer(status, json!({ "chain": body.chain, "index": index.0, "voters": names, "fed": fed }));
    }
    // A page below the index: every voter holds it, and the next page follows.
    if end < index.0 {
        return answer(202, json!({ "chain": body.chain, "index": index.0, "page": end, "voters": names, "fed": fed }));
    }
    let leader = elect(&b, &record, &voters).await;
    let held = manifest.held(body.chain);
    let digest = reapply_digest(&texts);
    let mut reapplied = Vec::new();
    if leader.is_some() {
        for (k, cmd) in cmds.into_iter().enumerate() {
            let rid = RequestId(reapply_rid(cutoff, &digest, k)).to_string();
            // The manifest goes with each command: a voter whose gate is closed takes nothing it did not sign.
            let restore = json!({ "manifest": body.manifest, "reapply": body.reapply, "k": k });
            let call = json!({ "rid": rid, "cmd": cmd, "restore": restore });
            reapplied.push(match graftyard_lookup::commit_body(&b, body.chain, &record, call).await {
                Ok(done) => done,
                Err(e) => json!({ "error": e }),
            });
        }
    }
    let missed = reapplied.iter().any(|d| d.get("ok").is_none() && d.get("refused").is_none());
    let mut status = match (leader, missed) {
        (None, _) => 202,
        (Some(_), true) => 503,
        (Some(_), false) => 200,
    };
    let mut opened = Value::Null;
    if let (200, Some(open), false) = (status, &body.open, held) {
        let req = json!({ "manifest": body.manifest, "open": open }).to_string();
        let calls =
            voters.iter().map(|m| post_within(&b, m.site, &m.do_name, "/restore_open", req.as_bytes(), FEED_FOR));
        let answers: Vec<Option<(u16, Value)>> = futures_util::future::join_all(calls).await;
        let all = answers.iter().all(|a| matches!(a, Some((200, v)) if v["gated"] == json!(false)));
        if !all {
            status = 503;
        }
        opened = if all {
            json!(true)
        } else {
            json!({ "refused": answers.into_iter().map(|a| json!(a)).collect::<Vec<_>>() })
        };
    } else if body.open.is_some() && held {
        opened = json!(false);
    }
    answer(
        status,
        json!({ "chain": body.chain, "index": index.0, "voters": names, "leader": leader, "held": held, "reapplied": reapplied, "opened": opened }),
    )
}

/// Sends the body to every voter at once. Each answer is the member's `{"held", "halt"}`, or the status and text it
/// answered.
async fn feed(b: &Bindings<'_>, voters: &[graftyard_types::Member], body: &[u8]) -> Vec<Value> {
    let calls = voters.iter().map(|m| async move {
        match post_within(b, m.site, &m.do_name, "/restore", body, FEED_FOR).await {
            Some((200, v)) => json!({ "site": m.site.0, "held": v["held"], "halt": v["halt"] }),
            Some((s, v)) => json!({ "site": m.site.0, "status": s, "answer": v }),
            None => json!({ "site": m.site.0, "status": null, "answer": "no answer" }),
        }
    });
    futures_util::future::join_all(calls).await
}

/// Asks the home voter, then each other, to campaign once the importer's promise lapsed, until one of them answers
/// `leader` or `ELECT_FOR` passes. The leader's site, if one leads.
async fn elect(
    b: &Bindings<'_>,
    record: &graftyard_types::PlacementRecord,
    voters: &[graftyard_types::Member],
) -> Option<u8> {
    let order: Vec<&graftyard_types::Member> = voters
        .iter()
        .filter(|m| m.site == record.home)
        .chain(voters.iter().filter(|m| m.site != record.home))
        .collect();
    let end = graftyard_lookup::now_ms() + ELECT_FOR_MS;
    while graftyard_lookup::now_ms() < end {
        // Each voter's own `/status`, not a lookup: a lookup's cached config may name none of the fed voters yet.
        for m in &order {
            if role(b, m).await.as_deref() == Some("leader") {
                return Some(m.site.0);
            }
        }
        for m in &order {
            let _ = post_within(b, m.site, &m.do_name, "/campaign", b"{}", std::time::Duration::from_secs(2)).await;
        }
        Delay::from(std::time::Duration::from_millis(500)).await;
    }
    None
}

/// A voter's role from its `/status`, or `None` when it did not answer within the lookup's `CALL`.
async fn role(b: &Bindings<'_>, m: &graftyard_types::Member) -> Option<String> {
    let call = async {
        let mut r = b.member(m.site, &m.do_name).ok()?.fetch_with_str("https://member/status").await.ok()?;
        r.json::<Value>().await.ok()?.get("role").and_then(Value::as_str).map(String::from)
    };
    graftyard_lookup::within(graftyard_lookup::CALL, call).await.flatten()
}

/// How long one call waits for its election: the importer's promise (`ELECTION_AFTER`) and a vote [inference].
const ELECT_FOR_MS: u64 = graftyard_raft::ELECTION_AFTER.as_millis() as u64 + 10_000;
