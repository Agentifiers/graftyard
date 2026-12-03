//! The merge rules' facts (M7-WP11, `graftyard_git::merge::RuleFacts`): what the code-owner and signature rules of a
//! pull request's base read, which only the git cache and the identity chains know. The git cache's `/rules` reads
//! the base's `CODEOWNERS` against the changed paths and verifies each commit base..head against the keys passed for
//! its committer; the edge resolves each owner to accounts and each committer address to the keys of the account
//! that verified it. A plan carries facts only once `FormatsEnable` enabled `REPO_FORMAT_RULES` and only for a base
//! whose rule needs code owners or signatures, so every other merge keeps its command's bytes.

use std::collections::BTreeMap;

use graftyard_git::merge::{MergeRequest, REPO_FORMAT_RULES, RuleFacts, rules_over};
use graftyard_identity::{NameKey, RepoPermission, name_shard};
use graftyard_types::{AccountId, ChainId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker::Method;

use crate::Ctx;
use crate::api::Read;

#[derive(Default, Serialize)]
struct Keys {
    gpg: Vec<String>,
    ssh: Vec<String>,
    smime: Vec<String>,
}

#[derive(Deserialize)]
struct Owned {
    owners: Vec<String>,
}

#[derive(Deserialize)]
struct Answer {
    owners: Vec<Owned>,
    signed: bool,
    committers: Vec<String>,
}

/// Whether the base's rules need facts: a code-owner review or signed commits, on an install that enabled them.
fn needed(c: &Ctx<'_>, rd: &Read, req: &MergeRequest) -> bool {
    c.cfg.enabled.contains(&REPO_FORMAT_RULES)
        && rules_over(&rd.core, &req.base)
            .into_iter()
            .filter_map(|r| r.protection)
            .any(|p| p.signatures || p.reviews.is_some_and(|v| v.code_owners))
}

/// The plan's facts, or `None` when the base needs none; `Err` when the git cache or an identity chain did not answer,
/// which the caller renders as it renders a git cache failure.
pub(crate) async fn facts(c: &Ctx<'_>, rd: &Read, req: &MergeRequest) -> Result<Option<RuleFacts>, String> {
    if !needed(c, rd, req) {
        return Ok(None);
    }
    // The committers first, then their keys: the git cache names the committer addresses, and the second call passes
    // the keys of the accounts that verified them.
    let first = call(c, rd, req, &BTreeMap::new()).await?;
    let mut keys = BTreeMap::new();
    for email in &first.committers {
        if let Some(k) = keys_of(c, email).await? {
            keys.insert(email.clone(), k);
        }
    }
    let a = if keys.is_empty() { first } else { call(c, rd, req, &keys).await? };
    let mut owners = Vec::new();
    for line in &a.owners {
        let mut set = Vec::new();
        for o in &line.owners {
            set.extend(owner(c, rd, o).await?);
        }
        set.sort();
        set.dedup();
        // A line whose owners are no account with write access owns nothing [inference: GHES's docs require code
        // owners to have write access, and its CODEOWNERS check flags such a line as an error].
        if !set.is_empty() {
            owners.push(set);
        }
    }
    Ok(Some(RuleFacts { owners, signed: a.signed }))
}

async fn call(c: &Ctx<'_>, rd: &Read, req: &MergeRequest, keys: &BTreeMap<String, Keys>) -> Result<Answer, String> {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    s.append_pair("repo", &rd.repo.id.0.0.to_string());
    if rd.repo.network().root() != rd.repo.id {
        s.append_pair("net", &rd.repo.network().0.0.to_string());
    }
    let url = format!("https://shard/rules?{}", s.finish());
    let body = serde_json::to_vec(&json!({ "base": req.base_old.hex(), "head": req.head.hex(), "keys": keys }))
        .map_err(|e| e.to_string())?;
    let mut r = crate::shard_read(c, &rd.repo, &url, Method::Post, "version=2", Some(&body))
        .await
        .map_err(|e| e.to_string())?;
    let text = r.text().await.map_err(|e| e.to_string())?;
    if r.status_code() != 200 {
        return Err(format!("/rules: {} {text}", r.status_code()));
    }
    serde_json::from_str(&text).map_err(|e| format!("/rules: {e}"))
}

/// The keys of the account whose verified address `email` is: its GPG keys whose user IDs name the address, and its
/// SSH keys. S/MIME certificates are not stored yet (`decisions/OPEN-QUESTIONS.md`, F227).
async fn keys_of(c: &Ctx<'_>, email: &str) -> Result<Option<Keys>, String> {
    let Some(addr) = graftyard_identity::email::Address::parse(email) else { return Ok(None) };
    let d = graftyard_identity::email::email_digest(&addr);
    let v = crate::system_read(c, ChainId::Names(name_shard(&NameKey::Email(d))), json!({ "email": d.hex() })).await?;
    let Some(account) = v["email"].as_i64().map(|a| AccountId(graftyard_types::DbId(a))) else { return Ok(None) };
    let Some(record) = crate::placement(c, account).await? else { return Ok(None) };
    let read = |q: Value| {
        let body = json!({ "q": q }).to_string();
        let record = record.clone();
        async move {
            match graftyard_lookup::call_opt(
                &c.bindings(),
                ChainId::Identity(account),
                &record,
                "/read",
                body.as_bytes(),
            )
            .await?
            {
                Some((v, _, _)) => Ok::<Value, String>(v["value"].clone()),
                None => Ok(Value::Null),
            }
        }
    };
    let (g, i) = futures_util::future::join(read(json!({ "gpg": true })), read(json!({}))).await;
    let (g, i) = (g?, i?);
    // The address must still be one the account verified: a released address's `Names` row is gone, but read both.
    let verified = g["verified"].as_array().into_iter().flatten().any(|v| v.as_str() == Some(addr.as_str()));
    if !verified {
        return Ok(None);
    }
    let mut k = Keys::default();
    for key in g["keys"].as_array().into_iter().flatten() {
        let Some(armored) = key["armored"].as_str() else { continue };
        if graftyard_identity::gpg::parse(armored).is_some_and(|p| p.emails.iter().any(|e| **e == *addr.as_str())) {
            k.gpg.push(armored.to_owned());
        }
    }
    k.ssh
        .extend(i["credentials"].as_array().into_iter().flatten().filter_map(|c| c["key"].as_str().map(str::to_owned)));
    Ok(Some(k))
}

/// The accounts with write access one `CODEOWNERS` owner names: `@login`, `@org/team` (the owner's team, its members),
/// or a verified address.
async fn owner(c: &Ctx<'_>, rd: &Read, o: &str) -> Result<Vec<AccountId>, String> {
    let writes = |a: &AccountId| crate::collab::permission(rd, *a) >= Some(RepoPermission::Write);
    let found = match o.strip_prefix('@') {
        Some(team) if team.contains('/') => {
            let (org, slug) = team.split_once('/').unwrap_or_default();
            match &rd.dir.authz {
                Some(a) if org.eq_ignore_ascii_case(&rd.at.owner) => crate::collab::team_by_slug(a, slug)
                    .map(|(_, t)| t.members.iter().map(|u| u.0).collect())
                    .unwrap_or_default(),
                _ => Vec::new(),
            }
        }
        Some(login) => crate::account_of(c, login).await?.into_iter().collect(),
        None => {
            let Some(addr) = graftyard_identity::email::Address::parse(o) else { return Ok(Vec::new()) };
            let d = graftyard_identity::email::email_digest(&addr);
            let v = crate::system_read(c, ChainId::Names(name_shard(&NameKey::Email(d))), json!({ "email": d.hex() }))
                .await?;
            v["email"].as_i64().map(|a| AccountId(graftyard_types::DbId(a))).into_iter().collect()
        }
    };
    Ok(found.into_iter().filter(writes).collect())
}
