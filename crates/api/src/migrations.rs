//! GHES 3.22's `rest:migrations` replies (`graftyard_git::migrations`; `workers/edge/src/migrations.rs`): an export is
//! `migration`, a list of them `[migration]`, an export's repositories `[minimal-repository]`, the archive a 302 to a
//! one-minute URL, and `lock_repositories: true` the 422 GHES answers for a feature the install lacks (F283).

use graftyard_git::migrations::Status;
use graftyard_wire::{FieldError, Host, NodeId, NodeType, Reply, iso, validation_error};
use serde_json::{Value, json};

pub const DOC_ORG: &str = "rest/migrations/orgs";
pub const DOC_USER: &str = "rest/migrations/users";

/// The path of an export under its owner: `/orgs/{org}/migrations/{id}` or `/user/migrations/{id}`.
pub fn path(org: Option<&str>, id: i64) -> String {
    match org {
        Some(o) => format!("/orgs/{o}/migrations/{id}"),
        None => format!("/user/migrations/{id}"),
    }
}

/// GitHub's `migration` [inference: a migration's node id is GHES's `Migration` type, which no handler resolves].
/// `owner` is the owner's `simple-user`. `exclude: ["repositories"]` leaves the list empty, as GHES does.
pub fn migration(h: &Host, s: &Status, org: Option<&str>, owner: Value, exclude_repos: bool) -> Value {
    let url = format!("{}{}", h.api(), path(org, s.id));
    let mut v = json!({
        "id": s.id, "node_id": graftyard_wire::ids::legacy("Migration", s.id), "owner": owner, "guid": &s.guid,
        "state": s.state.name(), "lock_repositories": false,
        "exclude_metadata": s.options.exclude_metadata, "exclude_git_data": s.options.exclude_git_data,
        "exclude_attachments": s.options.exclude_attachments, "exclude_releases": s.options.exclude_releases,
        "exclude_owner_projects": s.options.exclude_owner_projects, "org_metadata_only": s.options.org_metadata_only,
        "repositories": if exclude_repos { Vec::new() } else { s.repositories.clone() },
        "url": url, "created_at": iso(s.created_at), "updated_at": iso(s.updated_at),
    });
    if !s.options.exclude.is_empty() {
        v["exclude"] = json!(s.options.exclude);
    }
    if s.downloadable() {
        v["archive_url"] = json!(format!("{url}/archive"));
    }
    v
}

/// One page of a list at `url` (an owner's exports, or an export's repositories), with the `link` header GHES's
/// description gives these routes, so `octokit.paginate` reaches every item. The query's other parameters, such as
/// `exclude`, stay on each link.
pub fn page(url: &str, query: &str, items: &[Value]) -> Reply {
    let p = graftyard_wire::Page::parse(query);
    let got: Vec<Value> = items.iter().skip(p.skip()).take(p.per_page).cloned().collect();
    let keep: Vec<(&str, &str)> = query.split('&').filter_map(|kv| kv.split_once('=')).collect();
    let last = items.len().div_ceil(p.per_page).max(1);
    let reply = Reply::json(200, Value::Array(got));
    match graftyard_wire::link_at(url, &keep, p, items.len() > p.end(), Some(last)) {
        Some(l) => reply.with("link", l),
        None => reply,
    }
}

/// 422 for `lock_repositories: true`: GHES's answer for a migration option the install cannot honor [inference: the
/// `validation-error` shape GHES gives every refused option], with the field named.
pub fn lacks(field: &'static str, org: bool) -> Reply {
    let doc = if org { DOC_ORG } else { DOC_USER };
    let errors = [FieldError { resource: "Migration", field, code: "unprocessable" }];
    let mut body = validation_error(
        "Validation Failed: locking repositories during an export is not available on this instance",
        &format!("{doc}#start-{}", if org { "an-organization-migration" } else { "a-user-migration" }),
        &errors,
    );
    if let Some(m) = body.as_object_mut() {
        m.remove("status");
    }
    Reply::json(422, body)
}

/// 422 for any other refused body.
pub fn invalid(message: &str, org: bool) -> Reply {
    let doc = if org { DOC_ORG } else { DOC_USER };
    Reply::json(
        422,
        json!({ "message": "Validation Failed", "documentation_url": format!("https://docs.github.com/enterprise-server@3.22/{doc}"),
            "errors": [{ "resource": "Migration", "code": "invalid", "message": message }] }),
    )
}

/// The archive's 302 to `location`, a URL that works for one minute.
pub fn archive_redirect(location: String) -> Reply {
    Reply::empty(302).with("location", location)
}

/// The node id a repository in `repositories` names, for tests that check it.
pub fn repo_node(id: i64) -> String {
    NodeId::top(NodeType::Repository, id).encode()
}
