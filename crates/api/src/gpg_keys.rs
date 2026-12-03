//! GHES 3.22's `gpg-key` shape for `GET`, `POST /user/gpg_keys`, `GET /user/gpg_keys/{id}`, and `GET
//! /users/{username}/gpg_keys` (`build/BUILD-PLAN.md`, M7-WP11), from the armored text an account's `Identity` fold
//! keeps (`graftyard_identity::gpg`). A key's `id` is the high 6 bytes of its 64-bit key id as a number, as an SSH key's
//! is its fingerprint's [inference: GHES draws ids from a sequence; a key id is already unique per account and needs
//! no counter], so the same key always shows the same id; a subkey's is its own key id's. `key_id` is the 16 hex
//! digits gpg prints, uppercase, and `public_key` the base64 of the key packet, as GHES's example shows. An address is
//! `verified` when it is one of the account's verified addresses (`graftyard_identity::email`).

use graftyard_identity::gpg::{GpgKey, PublicKey};
use graftyard_types::Timestamp;
use serde_json::{Value, json};

pub fn gpg_id(key_id: u64) -> i64 {
    (key_id >> 16) as i64
}

fn time(created: u32, after: Option<u32>) -> (String, Value) {
    let at = |s: u64| graftyard_wire::time::iso(Timestamp(s * 1000));
    let expires = after.map_or(Value::Null, |a| Value::String(at(u64::from(created) + u64::from(a))));
    (at(u64::from(created)), expires)
}

fn key_json(k: &PublicKey, primary: Option<i64>, emails: Value, raw: Value) -> Value {
    let (created, expires) = time(k.created, k.expires_after);
    json!({
        "id": gpg_id(k.key_id),
        "primary_key_id": primary,
        "key_id": format!("{:016X}", k.key_id),
        "public_key": graftyard_git::pack::b64::encode(&k.packet),
        "emails": emails,
        "subkeys": [],
        "can_sign": k.can_sign,
        "can_encrypt_comms": k.can_encrypt_comms,
        "can_encrypt_storage": k.can_encrypt_storage,
        "can_certify": k.can_certify,
        "created_at": created,
        "expires_at": expires,
        "raw_key": raw,
        "revoked": k.revoked,
    })
}

/// One key as GHES renders it: `name` and `raw_key` on the primary, `primary_key_id` on each subkey.
pub fn gpg_key_json(key: &GpgKey, name: &str, armored: &str, verified: &[&str]) -> Value {
    let emails: Vec<Value> =
        key.emails.iter().map(|e| json!({ "email": e.as_ref(), "verified": verified.contains(&e.as_ref()) })).collect();
    let id = gpg_id(key.primary.key_id);
    let subkeys: Vec<Value> = key.subkeys.iter().map(|s| key_json(s, Some(id), json!([]), Value::Null)).collect();
    let mut v = key_json(&key.primary, None, Value::Array(emails), Value::String(armored.into()));
    v["subkeys"] = Value::Array(subkeys);
    v["name"] = if name.is_empty() { Value::Null } else { Value::String(name.into()) };
    v
}
