//! GHES 3.22's `rest:enterprise-admin` replies the edge sends for a site admin (`build/BUILD-PLAN.md`, M7-WP13;
//! `workers/edge/src/enterprise_admin.rs`): a created user is `simple-user` (`crate::wire::account_json`), a created
//! org `organization-simple`, a rename the 202 `{message, url}`, and an impersonation token `authorization`. The
//! suspend, unsuspend, delete and token-delete routes answer 204 with no body.

use graftyard_types::{AccountId, Timestamp};
use graftyard_wire::{Host, NodeId, NodeType};
use serde_json::{Value, json};

/// The `client_id` an impersonation token's `Tokens` row carries in `fields.client`, which marks it.
pub const IMPERSONATION_CLIENT: &str = "impersonation";

/// The title of an impersonation token in the user's credential list: the admin's login and id, so a later
/// `DELETE` finds the admin's tokens after a rename too.
pub fn impersonation_title(admin_login: &str, admin: AccountId) -> String {
    format!("impersonation by {admin_login} ({})", admin.0.0)
}

/// Whether a credential title is one `impersonation_title` gave for `admin`.
pub fn impersonated_by(title: &str, admin: AccountId) -> bool {
    title.starts_with("impersonation by ") && title.ends_with(&format!(" ({})", admin.0.0))
}

/// GitHub's `organization-simple` for an org this install just created.
pub fn organization_simple(h: &Host, id: AccountId, login: &str) -> Value {
    let (api, web) = (h.api(), h.web());
    json!({
        "login": login, "id": id.0.0, "node_id": NodeId::top(NodeType::Organization, id.0.0).encode(),
        "url": format!("{api}/orgs/{login}"), "repos_url": format!("{api}/orgs/{login}/repos"),
        "events_url": format!("{api}/orgs/{login}/events"), "hooks_url": format!("{api}/orgs/{login}/hooks"),
        "issues_url": format!("{api}/orgs/{login}/issues"),
        "members_url": format!("{api}/orgs/{login}/members{{/member}}"),
        "public_members_url": format!("{api}/orgs/{login}/public_members{{/member}}"),
        "avatar_url": format!("{web}/identicons/{login}.png"), "description": null,
    })
}

/// The 202 of a rename, as GHES words it; this install's rename has already committed when it answers.
pub fn rename_queued(h: &Host, org: bool, id: AccountId) -> Value {
    let (what, path) = if org { ("organization", "organizations") } else { ("user", "user") };
    json!({
        "message": format!("Job queued to rename {what}. It may take a few minutes to complete."),
        "url": format!("{}/{path}/{}", h.api(), id.0.0),
    })
}

/// GitHub's `authorization` for a new impersonation token. `scopes` is what the token stores, so what it can do: the
/// scopes asked once Tokens 0x11.6 is enabled, `repo` before that (M7-WP16; `decisions/OPEN-QUESTIONS.md`, F265). `hash` is
/// the token's stored hash, and the id its high 6 bytes, as a GPG key's is its key id's [inference: GHES draws ids
/// from a sequence].
pub fn authorization(
    h: &Host,
    token: &str,
    hash: &[u8; 32],
    note: &str,
    scopes: graftyard_identity::ScopeSet,
    user: Value,
    at: Timestamp,
) -> Value {
    let id = hash[..6].iter().fold(0i64, |n, b| (n << 8) | i64::from(*b));
    let at = graftyard_wire::iso(at);
    json!({
        "id": id, "url": format!("{}/authorizations/{id}", h.api()), "scopes": scopes.names(), "token": token,
        "token_last_eight": &token[token.len().saturating_sub(8)..],
        "hashed_token": hash.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        "app": { "client_id": IMPERSONATION_CLIENT, "name": "GitHub Site Administrator",
            "url": format!("{}/stafftools", h.web()) },
        "note": note, "note_url": null, "fingerprint": null, "user": user,
        "created_at": at, "updated_at": at, "expires_at": null,
    })
}
