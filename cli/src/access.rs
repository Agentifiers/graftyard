//! `graftyard admin access`: the site-admin console's Cloudflare Access application (`design/DESIGN.md`, "Install
//! operations", First admin; `decisions/OPEN-QUESTIONS.md`, F233). One self-hosted application covers the edge's
//! admin API (`/api/graftyard/v1/admin/*`) and the console (`/stafftools`, `/stafftools/*`) on the install's host
//! only, with one inline allow policy naming the emails given. Access is a second wall: every admin route still checks
//! that the caller is a site admin and answers 404 otherwise (`workers/edge/src/admin.rs`).
//!
//! Idempotent: an application with the same name that is already as written is left alone, one that differs is
//! rewritten in place under its id, and a second run writes nothing. The result is read back. `--delete` removes it.
//! Install setup the operator runs with a token holding account Access: Apps and Policies edit; no request path makes
//! these calls.

use serde_json::{Value, json};

use crate::cf::Cf;
use crate::config::Res;

/// The application's name, by which a second run finds it.
pub fn name(host: &str) -> String {
    format!("Graftyard site admin ({host})")
}

/// The paths Access covers on `host`: the admin API's subtree, and the console's page and its subtree (an
/// application path `x/*` does not cover `x` itself [doc: https://developers.cloudflare.com/cloudflare-one/access-controls/policies/app-paths/]).
pub fn uris(host: &str) -> Vec<String> {
    ["/api/graftyard/v1/admin/*", "/stafftools", "/stafftools/*"].iter().map(|p| format!("{host}{p}")).collect()
}

/// The application as written: self-hosted, the paths above, one allow policy for exactly `emails`, out of the App
/// Launcher, its cookie HttpOnly.
pub fn app(host: &str, emails: &[String]) -> Value {
    let uris = uris(host);
    json!({
        "type": "self_hosted",
        "name": name(host),
        "domain": uris[0],
        "destinations": uris.iter().map(|u| json!({ "type": "public", "uri": u })).collect::<Vec<_>>(),
        "app_launcher_visible": false,
        "http_only_cookie_attribute": true,
        "session_duration": "24h",
        "policies": [{
            "name": "site admins",
            "decision": "allow",
            "include": emails.iter().map(|e| json!({ "email": { "email": e } })).collect::<Vec<_>>(),
        }],
    })
}

/// What `access` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Done {
    Created { aud: String },
    Kept { aud: String },
    Rewritten { aud: String },
    Deleted,
    Absent,
}

/// The URIs and policy emails Cloudflare holds for an application, sorted, to compare with the written one.
fn shape(v: &Value) -> (Vec<String>, Vec<String>, Value) {
    let mut uris: Vec<String> = v["destinations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["uri"].as_str().map(String::from))
        .collect();
    uris.sort();
    let policies = v["policies"].as_array().cloned().unwrap_or_default();
    let mut emails: Vec<String> = policies
        .iter()
        .filter(|p| p["decision"] == json!("allow"))
        .flat_map(|p| p["include"].as_array().cloned().unwrap_or_default())
        .filter_map(|i| i["email"]["email"].as_str().map(String::from))
        .collect();
    emails.sort();
    // Anything a policy lets through besides those emails (another rule, a bypass, a second policy) makes it differ.
    let extra = json!([
        policies.len(),
        policies.iter().map(|p| p["include"].as_array().map_or(0, Vec::len)).sum::<usize>(),
        v["type"],
    ]);
    (uris, emails, extra)
}

fn same(have: &Value, want: &Value) -> bool {
    shape(have) == shape(want)
}

pub fn access(cf: &Cf, host: &str, emails: &[String], delete: bool) -> Res<Done> {
    if host.contains('/') || host.contains(':') || host.is_empty() {
        return Err(format!("--host {host}: a bare hostname, such as git.example.com"));
    }
    if !delete && (emails.is_empty() || emails.iter().any(|e| !e.contains('@'))) {
        return Err("--email: at least one address, each with an @".into());
    }
    let mine = cf.access_apps()?.into_iter().find(|a| a["name"].as_str() == Some(name(host).as_str()));
    if delete {
        return match mine.as_ref().and_then(|a| a["id"].as_str()) {
            Some(id) => cf.delete_access_app(id).map(|_| Done::Deleted),
            None => Ok(Done::Absent),
        };
    }
    let want = app(host, emails);
    let (id, done) = match mine {
        Some(a) if same(&a, &want) => {
            let id = a["id"].as_str().ok_or("the application has no id")?.to_owned();
            (id, Done::Kept { aud: String::new() })
        }
        Some(a) => {
            let id = a["id"].as_str().ok_or("the application has no id")?.to_owned();
            cf.put_access_app(&id, &want)?;
            (id, Done::Rewritten { aud: String::new() })
        }
        None => {
            let r = cf.create_access_app(&want)?;
            (
                r["id"].as_str().ok_or("the created application has no id")?.to_owned(),
                Done::Created { aud: String::new() },
            )
        }
    };
    let back = cf.access_app(&id)?;
    if !same(&back, &want) {
        return Err(format!("read back: application {id} is not as written: {:?}", shape(&back)));
    }
    let aud = back["aud"].as_str().unwrap_or_default().to_owned();
    Ok(match done {
        Done::Created { .. } => Done::Created { aud },
        Done::Rewritten { .. } => Done::Rewritten { aud },
        _ => Done::Kept { aud },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::{Done, access, app, uris};
    use crate::cf::Cf;
    use crate::genesis::tests::serve;

    /// A stub account whose Access applications are `apps`: POST adds one with an id and an `aud`, PUT replaces it,
    /// DELETE removes it, as Cloudflare does; every request is logged as "METHOD path body".
    fn stub(
        apps: Vec<Value>,
        log: Arc<Mutex<Vec<String>>>,
    ) -> (Cf, std::sync::mpsc::Receiver<crate::genesis::tests::Seen>) {
        let apps = Arc::new(Mutex::new(apps));
        let (url, rx) = serve(16, move |s| {
            let mut it = s.line.split(' ');
            let (m, p) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
            log.lock().unwrap().push(format!("{m} {p} {}", String::from_utf8_lossy(&s.body)));
            let ok = |r: Value| (200, json!({ "success": true, "result": r }).to_string());
            let mut a = apps.lock().unwrap();
            let id = p.strip_prefix("/accounts/a/access/apps/").map(String::from);
            match (m, id) {
                ("GET", None) => ok(json!(*a)),
                ("POST", None) => {
                    let mut v: Value = serde_json::from_slice(&s.body).unwrap();
                    v["id"] = json!(format!("app{}", a.len()));
                    v["aud"] = json!("aud-1");
                    a.push(v.clone());
                    ok(v)
                }
                ("GET", Some(id)) => ok(a.iter().find(|x| x["id"] == json!(id)).cloned().unwrap_or(Value::Null)),
                ("PUT", Some(id)) => {
                    let mut v: Value = serde_json::from_slice(&s.body).unwrap();
                    v["id"] = json!(id);
                    v["aud"] = json!("aud-1");
                    for x in a.iter_mut().filter(|x| x["id"] == json!(id)) {
                        *x = v.clone();
                    }
                    ok(v)
                }
                ("DELETE", Some(id)) => {
                    a.retain(|x| x["id"] != json!(id));
                    ok(json!({ "id": id }))
                }
                _ => (404, json!({ "success": false, "errors": [{ "code": 7003, "message": p }] }).to_string()),
            }
        });
        (Cf::with(&url, "a", "t"), rx)
    }

    fn writes(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
        log.lock().unwrap().iter().filter(|l| !l.starts_with("GET")).cloned().collect()
    }

    /// The application covers exactly the admin API's subtree and the console on this host, and lets through only the
    /// emails given; a second run writes nothing.
    #[test]
    fn the_app_is_path_scoped_to_one_host_and_created_once() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (cf, _rx) = stub(vec![], log.clone());
        let emails = vec!["op@example.com".to_owned()];
        assert_eq!(access(&cf, "git.example", &emails, false).unwrap(), Done::Created { aud: "aud-1".into() });
        let w = writes(&log);
        assert_eq!(w.len(), 1, "{w:?}");
        let body: Value = serde_json::from_str(w[0].splitn(3, ' ').nth(2).unwrap()).unwrap();
        let got: Vec<&str> =
            body["destinations"].as_array().unwrap().iter().map(|d| d["uri"].as_str().unwrap()).collect();
        assert_eq!(got, ["git.example/api/graftyard/v1/admin/*", "git.example/stafftools", "git.example/stafftools/*"]);
        assert_eq!(body["policies"].as_array().unwrap().len(), 1);
        assert_eq!(body["policies"][0]["include"], json!([{ "email": { "email": "op@example.com" } }]));
        assert_eq!(body["type"], json!("self_hosted"));
        log.lock().unwrap().clear();
        assert_eq!(access(&cf, "git.example", &emails, false).unwrap(), Done::Kept { aud: "aud-1".into() });
        assert!(writes(&log).is_empty(), "{:?}", log.lock().unwrap());
    }

    /// An application of ours that lets in one more address, or covers the whole host, is rewritten in place; another
    /// host's application is never touched; `--delete` removes only ours.
    #[test]
    fn a_wider_app_is_narrowed_in_place_and_others_are_left_alone() {
        let emails = vec!["op@example.com".to_owned()];
        let mut wide = app("git.example", &["op@example.com".into(), "someone@example.com".into()]);
        wide["id"] = json!("app0");
        let mut whole = app("git.example", &emails);
        whole["destinations"] = json!([{ "type": "public", "uri": "git.example" }]);
        whole["id"] = json!("app0");
        let mut theirs = app("other.example", &emails);
        theirs["id"] = json!("theirs");
        for stale in [wide, whole] {
            let log = Arc::new(Mutex::new(Vec::new()));
            let (cf, _rx) = stub(vec![theirs.clone(), stale], log.clone());
            assert_eq!(access(&cf, "git.example", &emails, false).unwrap(), Done::Rewritten { aud: "aud-1".into() });
            let w = writes(&log);
            assert_eq!(w.len(), 1, "{w:?}");
            assert!(w[0].starts_with("PUT /accounts/a/access/apps/app0 "), "{w:?}");
            assert_eq!(access(&cf, "git.example", &emails, true).unwrap(), Done::Deleted);
            assert_eq!(access(&cf, "git.example", &emails, true).unwrap(), Done::Absent);
            assert!(writes(&log).iter().all(|l| !l.contains("theirs")), "{:?}", writes(&log));
        }
        assert_eq!(uris("h").len(), 3);
    }

    #[test]
    fn a_url_or_no_email_is_refused_before_any_call() {
        let cf = Cf::with("http://127.0.0.1:1", "a", "t");
        assert!(access(&cf, "https://git.example", &["op@example.com".into()], false).is_err());
        assert!(access(&cf, "git.example", &[], false).is_err());
    }
}
