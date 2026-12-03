//! `graftyard agents template` (`design/AGENT-LAYER.md`, "Enable agents", step 7; `research/agents.md` 4.15): the agent
//! ruleset template on one branch, the 3.22 rule "an approval from someone other than the last person to push".
//!
//! Graftyard serves no rulesets yet, only classic branch protection (`crates/api/src/protection.rs`), which carries the
//! same rule as `require_last_push_approval`. So the template reads the branch's protection, keeps every setting it
//! has, turns on the rule and at least one approval, and writes it back with the GHES `PUT`. Run twice, it writes the
//! same protection.
//!
//! Until a release records the last pusher (M7-WP11, BF-83), `merge::check` refuses every merge under this rule
//! (`RuleViolation::LastPushApproval`), so the command says so before it writes.

use serde_json::{Value, json};

use crate::config::Res;

/// The `PUT .../branches/{branch}/protection` body that keeps `current` (the `GET` answer, or `None` for an
/// unprotected branch) and adds the template: `require_last_push_approval`, with at least `approvals` approvals.
pub fn body(current: Option<&Value>, approvals: u8) -> Value {
    let on = |k: &str| current.and_then(|c| c[k]["enabled"].as_bool()).unwrap_or(false);
    let checks = match current.map(|c| &c["required_status_checks"]) {
        Some(c) if c.is_object() => {
            json!({ "strict": c["strict"], "contexts": c["contexts"], "checks": c["checks"] })
        }
        _ => Value::Null,
    };
    let r = current.map_or(&Value::Null, |c| &c["required_pull_request_reviews"]);
    let count = r["required_approving_review_count"].as_u64().unwrap_or(0).max(u64::from(approvals));
    let mut out = json!({
        "required_status_checks": checks,
        "enforce_admins": on("enforce_admins"),
        "required_pull_request_reviews": {
            "dismiss_stale_reviews": r["dismiss_stale_reviews"].as_bool().unwrap_or(false),
            "require_code_owner_reviews": r["require_code_owner_reviews"].as_bool().unwrap_or(false),
            "require_last_push_approval": true,
            "required_approving_review_count": count,
        },
        "restrictions": Value::Null,
    });
    for k in [
        "required_linear_history",
        "allow_force_pushes",
        "allow_deletions",
        "block_creations",
        "required_conversation_resolution",
        "lock_branch",
    ] {
        out[k] = json!(on(k));
    }
    out
}

/// Reads `repo`'s (`owner/name`) protection of `branch` on `edge` with the token in `token_file`, and writes the
/// template's.
pub fn apply(edge: &str, token_file: &std::path::Path, repo: &str, branch: &str, approvals: u8) -> Res<()> {
    let token = std::fs::read_to_string(token_file).map_err(|e| format!("{}: {e}", token_file.display()))?;
    let auth = format!("token {}", token.trim());
    let url = format!("{}/api/v3/repos/{repo}/branches/{branch}/protection", edge.trim_end_matches('/'));
    let get = ureq::get(&url).set("authorization", &auth).set("user-agent", "graftyard-cli").call();
    let current: Option<Value> = match get {
        Ok(r) => Some(r.into_json().map_err(|e| e.to_string())?),
        Err(ureq::Error::Status(404, _)) => None,
        Err(e) => return Err(format!("GET {url}: {e}")),
    };
    eprintln!(
        "note: until a release records the last pusher (BF-83), this rule refuses every merge on {repo} {branch}"
    );
    let put = ureq::put(&url).set("authorization", &auth).set("user-agent", "graftyard-cli");
    match put.send_json(body(current.as_ref(), approvals)) {
        Ok(r) => {
            let v: Value = r.into_json().map_err(|e| e.to_string())?;
            println!("{}", serde_json::to_string_pretty(&v["required_pull_request_reviews"]).unwrap_or_default());
            Ok(())
        }
        Err(ureq::Error::Status(s, r)) => Err(format!("PUT {url}: {s} {}", r.into_string().unwrap_or_default())),
        Err(e) => Err(format!("PUT {url}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unprotected branch gets one approval and the rule; a protected one keeps every setting and its higher count,
    /// and the body is one `protection::plan_put` takes (all four required keys, `restrictions` null).
    #[test]
    fn the_template_adds_the_rule_and_keeps_what_the_branch_had() {
        let fresh = body(None, 1);
        assert_eq!(fresh["required_pull_request_reviews"]["require_last_push_approval"], true);
        assert_eq!(fresh["required_pull_request_reviews"]["required_approving_review_count"], 1);
        assert_eq!(
            (fresh["required_status_checks"].clone(), fresh["enforce_admins"].clone()),
            (Value::Null, json!(false))
        );
        let got = json!({
            "required_status_checks": { "strict": true, "contexts": ["ci"], "checks": [{ "context": "ci", "app_id": 5 }] },
            "enforce_admins": { "enabled": true },
            "required_pull_request_reviews": {
                "dismiss_stale_reviews": true,
                "require_code_owner_reviews": false,
                "require_last_push_approval": false,
                "required_approving_review_count": 2,
            },
            "required_linear_history": { "enabled": true },
            "allow_force_pushes": { "enabled": false },
            "lock_branch": { "enabled": false },
        });
        let b = body(Some(&got), 1);
        assert_eq!(
            b["required_status_checks"],
            json!({ "strict": true, "contexts": ["ci"], "checks": got["required_status_checks"]["checks"] })
        );
        assert_eq!((b["enforce_admins"].clone(), b["required_linear_history"].clone()), (json!(true), json!(true)));
        let r = &b["required_pull_request_reviews"];
        assert_eq!(
            (r["dismiss_stale_reviews"].clone(), r["required_approving_review_count"].clone()),
            (json!(true), json!(2))
        );
        assert_eq!(r["require_last_push_approval"], true);
        for k in ["required_status_checks", "enforce_admins", "required_pull_request_reviews", "restrictions"] {
            assert!(b.get(k).is_some(), "{k}");
        }
        assert_eq!(body(Some(&b_as_get(&b)), 1), b, "applying it twice writes the same protection");
    }

    /// The `GET` form of a `PUT` body, as `protection::protected_branch` renders it.
    fn b_as_get(b: &Value) -> Value {
        let mut g = b.clone();
        for (k, v) in g.as_object_mut().unwrap().iter_mut() {
            if v.is_boolean() && k != "restrictions" {
                *v = json!({ "enabled": v.clone() });
            }
        }
        g
    }
}
