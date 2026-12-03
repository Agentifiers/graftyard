//! `GET` and `POST /user/gpg_keys`, `GET` and `DELETE /user/gpg_keys/{id}`, and `GET /users/{username}/gpg_keys`
//! (`build/BUILD-PLAN.md`, M7-WP11; GHES 3.22's `gpg-key` shape, `graftyard_api::gpg_keys`). The keys are the account's
//! `Identity` fold read through `fresh` (`{"gpg": true}`), and a write is `IdentityOp::Gpg` (format 0x14.6), whose
//! leader parses the armored text and refuses a key it cannot read or already lists. Every route answers 404, as
//! before, until `FormatsEnable` enabled 0x14.6, so a client that does not opt in sees no change.

use graftyard_identity::IDENTITY_FORMAT_V6;
use graftyard_identity::gpg::parse;
use graftyard_types::{AccountId, ChainId};
use graftyard_wire::Reply;
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;
use crate::ident::commit_owner;

const DOC_LIST: &str = "rest/users/gpg-keys#list-gpg-keys-for-the-authenticated-user";
const DOC_ADD: &str = "rest/users/gpg-keys#create-a-gpg-key-for-the-authenticated-user";
const DOC_GET: &str = "rest/users/gpg-keys#get-a-gpg-key-for-the-authenticated-user";
const DOC_DELETE: &str = "rest/users/gpg-keys#delete-a-gpg-key-for-the-authenticated-user";

/// One stored key, as the fold read returns it.
struct Stored {
    key_id: u64,
    name: String,
    armored: String,
}

/// The keys on `account`'s fold and its verified addresses, read through `fresh`.
async fn read(c: &Ctx<'_>, account: AccountId) -> std::result::Result<(Vec<Stored>, Vec<String>), Reply> {
    let Some(record) = crate::placement(c, account).await.map_err(|e| crate::api::unavailable(&e))? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let body = json!({ "q": { "gpg": true } }).to_string();
    let chain = ChainId::Identity(account);
    let v = match graftyard_lookup::call_opt(&c.bindings(), chain, &record, "/read", body.as_bytes()).await {
        Ok(Some((v, _, _))) => v["value"].clone(),
        Ok(None) => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(crate::api::unavailable(&e)),
    };
    let verified = v["verified"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned));
    let stored = v["keys"].as_array().into_iter().flatten().filter_map(|k| {
        Some(Stored {
            key_id: k["key_id"].as_str()?.parse().ok()?,
            name: k["name"].as_str()?.to_owned(),
            armored: k["armored"].as_str()?.to_owned(),
        })
    });
    Ok((stored.collect(), verified.collect()))
}

/// Every key on `account`'s fold that parses, rendered, with its key id.
async fn keys(c: &Ctx<'_>, account: AccountId) -> std::result::Result<Vec<(u64, Value)>, Reply> {
    let (stored, verified) = read(c, account).await?;
    let verified: Vec<&str> = verified.iter().map(String::as_str).collect();
    Ok(stored
        .into_iter()
        .filter_map(|s| {
            let key = parse(&s.armored)?;
            Some((s.key_id, graftyard_api::gpg_keys::gpg_key_json(&key, &s.name, &s.armored, &verified)))
        })
        .collect())
}

/// The caller's account, or the reply to send: 404 before 0x14.6, then 401 and 403 as `/user/keys` answers.
async fn me(c: &Ctx<'_>, req: &Request, doc: &str) -> Result<std::result::Result<(AccountId, Value), Reply>> {
    if !c.cfg.enabled.contains(&IDENTITY_FORMAT_V6) {
        return Ok(Err(Reply::not_found()));
    }
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Err(Reply::error(401, "Requires authentication", doc)));
    };
    let graftyard_identity::Actor::User(u) = who.actor else {
        return Ok(Err(Reply::error(403, "Resource not accessible by integration", doc)));
    };
    Ok(Ok((u.0, serde_json::to_value(who.credential_shard()).unwrap_or(Value::Null))))
}

/// The `/user/gpg_keys` and `/users/{username}/gpg_keys` routes, or `None` for any other path.
pub async fn route(c: &Ctx<'_>, req: &mut Request, segs: &[&str]) -> Result<Option<Reply>> {
    let m = req.method();
    Ok(Some(match (m, segs) {
        (Method::Get, ["user", "gpg_keys"]) => match me(c, req, DOC_LIST).await? {
            Err(r) => r,
            Ok((a, _)) => match keys(c, a).await {
                Ok(k) => Reply::json(200, Value::Array(k.into_iter().map(|(_, v)| v).collect())),
                Err(r) => r,
            },
        },
        (Method::Get, ["user", "gpg_keys", id]) => match me(c, req, DOC_GET).await? {
            Err(r) => r,
            Ok((a, _)) => match find(c, a, id).await {
                Ok(Some((_, v))) => Reply::json(200, v),
                Ok(None) => Reply::error(404, "Not Found", DOC_GET),
                Err(r) => r,
            },
        },
        (Method::Post, ["user", "gpg_keys"]) => match me(c, req, DOC_ADD).await? {
            Err(r) => r,
            Ok((a, cred)) => add(c, req, a, cred).await?,
        },
        (Method::Delete, ["user", "gpg_keys", id]) => match me(c, req, DOC_DELETE).await? {
            Err(r) => r,
            Ok((a, cred)) => match find(c, a, id).await {
                Ok(Some((key_id, _))) => {
                    let op = json!({ "cred": cred, "op": { "Gpg": { "Remove": { "key_id": key_id } } } });
                    match commit_owner(c, ChainId::Identity(a), a, op).await {
                        Ok(d) if d.get("ok").is_some() => Reply::empty(204),
                        Ok(d) if d.pointer("/refused/err").and_then(Value::as_str) == Some("NoGpgKey") => {
                            Reply::error(404, "Not Found", DOC_DELETE)
                        }
                        Ok(d) => crate::api::unavailable(&format!("the key's removal was refused: {}", d["refused"])),
                        Err(x) => x,
                    }
                }
                Ok(None) => Reply::error(404, "Not Found", DOC_DELETE),
                Err(r) => r,
            },
        },
        (Method::Get, ["users", login, "gpg_keys"]) if c.cfg.enabled.contains(&IDENTITY_FORMAT_V6) => {
            match crate::ident::account_of(c, login).await.map_err(Error::RustError)? {
                Some((a, _)) => match keys(c, a).await {
                    Ok(k) => Reply::json(200, Value::Array(k.into_iter().map(|(_, v)| v).collect())),
                    Err(r) => r,
                },
                None => Reply::not_found(),
            }
        }
        _ => return Ok(None),
    }))
}

async fn find(c: &Ctx<'_>, a: AccountId, id: &str) -> std::result::Result<Option<(u64, Value)>, Reply> {
    let Ok(id) = id.parse::<i64>() else { return Ok(None) };
    Ok(keys(c, a).await?.into_iter().find(|(k, _)| graftyard_api::gpg_keys::gpg_id(*k) == id))
}

fn invalid(message: &str) -> Reply {
    let e = graftyard_wire::FieldError { resource: "GpgKey", field: "armored_public_key", code: "custom" };
    Reply::json(422, graftyard_wire::validation_error(message, DOC_ADD, &[e]))
}

/// `POST /user/gpg_keys` with `{name, armored_public_key}`: 201 with the key once its entry committed.
async fn add(c: &Ctx<'_>, req: &mut Request, a: AccountId, cred: Value) -> Result<Reply> {
    let body: Value = req.json().await.unwrap_or(Value::Null);
    let armored = body["armored_public_key"].as_str().unwrap_or_default().to_owned();
    let name = body["name"].as_str().unwrap_or_default().to_owned();
    let Some(key) = parse(&armored) else {
        return Ok(invalid("We got an error doing that."));
    };
    let op = json!({ "cred": cred, "op": { "Gpg": { "Add": { "name": name, "armored": armored } } } });
    match commit_owner(c, ChainId::Identity(a), a, op).await {
        Ok(d) if d.get("ok").is_some() => {}
        Ok(d) if d.pointer("/refused/err").and_then(Value::as_str) == Some("BadGpgKey") => {
            return Ok(invalid("key_id already exists"));
        }
        Ok(d) => return Ok(crate::api::unavailable(&format!("the key was refused: {}", d["refused"]))),
        Err(x) => return Ok(x),
    }
    let verified = read(c, a).await.map(|(_, v)| v).unwrap_or_default();
    let refs: Vec<&str> = verified.iter().map(String::as_str).collect();
    Ok(Reply::json(201, graftyard_api::gpg_keys::gpg_key_json(&key, &name, &armored, &refs)))
}
