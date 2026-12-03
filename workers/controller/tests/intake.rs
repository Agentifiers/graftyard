//! The controller's webhook intake (`design/AGENT-LAYER.md`, journey A3 step 2): the signature before anything else,
//! a repeated delivery id dropped, and a bounded `Seen`.

use graftyard_controller::{Intake, SEEN_MAX, Seen, intake, verify};
use graftyard_identity::sealed::hmac_sha256;

const SECRET: &[u8] = b"webhook secret";

fn sign(body: &[u8]) -> String {
    let hex: String = hmac_sha256(SECRET, body).iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

fn headers(pairs: Vec<(&'static str, String)>) -> impl Fn(&str) -> Option<String> {
    move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone())
}

fn delivery(body: &[u8], id: &str) -> impl Fn(&str) -> Option<String> {
    headers(vec![
        ("x-hub-signature-256", sign(body)),
        ("x-github-event", "issues".into()),
        ("x-github-delivery", id.into()),
    ])
}

const BODY: &[u8] = br#"{"action":"assigned","issue":{"number":42}}"#;

#[test]
fn verify_accepts_only_the_exact_sha256_mac() {
    let good = sign(BODY);
    assert!(verify(SECRET, BODY, Some(&good)));
    assert!(!verify(SECRET, BODY, None));
    assert!(!verify(b"other secret", BODY, Some(&good)));
    assert!(!verify(SECRET, b"{}", Some(&good)));
    // A compare that zips without checking length would accept any prefix, the empty one included.
    assert!(!verify(SECRET, BODY, Some(&good[..good.len() - 1])));
    assert!(!verify(SECRET, BODY, Some(&good[..20])));
    assert!(!verify(SECRET, BODY, Some("sha256=")));
    assert!(!verify(SECRET, BODY, Some(&format!("{good}00"))));
    // Same hex under another scheme.
    assert!(!verify(SECRET, BODY, Some(&good.replacen("sha256=", "sha1=", 1))));
    let mut flipped = good.into_bytes();
    let last = flipped.len() - 1;
    flipped[last] = if flipped[last] == b'0' { b'1' } else { b'0' };
    assert!(!verify(SECRET, BODY, Some(std::str::from_utf8(&flipped).unwrap())));
}

#[test]
fn signature_is_checked_before_the_body_is_parsed() {
    let mut seen = Seen::default();
    let junk = b"not json at all";
    let h = headers(vec![
        ("x-hub-signature-256", "sha256=00".into()),
        ("x-github-event", "issues".into()),
        ("x-github-delivery", "d1".into()),
    ]);
    assert_eq!(intake(SECRET, &h, junk, &mut seen), Intake::Refused(401, "bad signature"));
    // Unsigned and missing the GitHub headers: still 401, not 400.
    assert_eq!(intake(SECRET, &headers(vec![]), junk, &mut seen), Intake::Refused(401, "bad signature"));
    // Signed but not JSON: now the parser speaks.
    assert!(matches!(intake(SECRET, &delivery(junk, "d1"), junk, &mut seen), Intake::Refused(400, _)));
}

#[test]
fn signed_but_malformed_is_400() {
    let mut seen = Seen::default();
    for pairs in [
        vec![("x-hub-signature-256", sign(BODY)), ("x-github-delivery", "d".into())],
        vec![("x-hub-signature-256", sign(BODY)), ("x-github-event", "issues".into())],
        vec![("x-hub-signature-256", sign(BODY)), ("x-github-event", "".into()), ("x-github-delivery", "d".into())],
    ] {
        assert!(matches!(intake(SECRET, &headers(pairs), BODY, &mut seen), Intake::Refused(400, _)));
    }
    for body in [&b"[1,2]"[..], b"\"s\"", b"null", b"{"] {
        assert!(matches!(intake(SECRET, &delivery(body, "d"), body, &mut seen), Intake::Refused(400, _)));
    }
}

#[test]
fn accepted_carries_event_action_and_delivery() {
    let mut seen = Seen::default();
    assert_eq!(
        intake(SECRET, &delivery(BODY, "d1"), BODY, &mut seen),
        Intake::Accepted { event: "issues".into(), action: Some("assigned".into()), delivery: "d1".into() }
    );
    let ping = br#"{"zen":"Keep it logically awesome."}"#;
    assert_eq!(
        intake(SECRET, &delivery(ping, "d2"), ping, &mut seen),
        Intake::Accepted { event: "issues".into(), action: None, delivery: "d2".into() }
    );
}

#[test]
fn a_repeated_delivery_id_is_dropped() {
    let mut seen = Seen::default();
    assert!(matches!(intake(SECRET, &delivery(BODY, "d1"), BODY, &mut seen), Intake::Accepted { .. }));
    assert_eq!(intake(SECRET, &delivery(BODY, "d1"), BODY, &mut seen), Intake::Duplicate);
    // A redelivery carries the same GUID with a possibly different body: still a duplicate.
    let other = br#"{"action":"unassigned"}"#;
    assert_eq!(intake(SECRET, &delivery(other, "d1"), other, &mut seen), Intake::Duplicate);
    assert!(matches!(intake(SECRET, &delivery(BODY, "d2"), BODY, &mut seen), Intake::Accepted { .. }));
}

#[test]
fn a_refused_delivery_is_not_remembered() {
    let mut seen = Seen::default();
    let bad = headers(vec![
        ("x-hub-signature-256", "sha256=00".into()),
        ("x-github-event", "issues".into()),
        ("x-github-delivery", "d1".into()),
    ]);
    assert!(matches!(intake(SECRET, &bad, BODY, &mut seen), Intake::Refused(401, _)));
    assert!(matches!(intake(SECRET, &delivery(BODY, "d1"), BODY, &mut seen), Intake::Accepted { .. }));
}

#[test]
fn seen_is_bounded_and_evicts_the_oldest() {
    let mut seen = Seen::default();
    for i in 0..=SEEN_MAX {
        let id = format!("d{i}");
        assert!(matches!(intake(SECRET, &delivery(BODY, &id), BODY, &mut seen), Intake::Accepted { .. }));
    }
    // SEEN_MAX + 1 ids pushed the first out; the newest SEEN_MAX are still dropped.
    assert_eq!(intake(SECRET, &delivery(BODY, &format!("d{SEEN_MAX}")), BODY, &mut seen), Intake::Duplicate);
    assert_eq!(intake(SECRET, &delivery(BODY, "d2"), BODY, &mut seen), Intake::Duplicate);
    assert!(matches!(intake(SECRET, &delivery(BODY, "d0"), BODY, &mut seen), Intake::Accepted { .. }));
}

/// F143: the create matches `graftyard-agent`'s bot by its App id and type, so a delivery whose host rendered the bot
/// without its App record (`ghost[bot]`, the App's id) still creates. Another App's bot, or a user whose account id
/// equals the App's, does not.
#[test]
fn the_agent_bot_is_matched_by_app_id_not_login() {
    use graftyard_controller::assigns_app_bot;
    use serde_json::json;
    const APP: i64 = 3_801_088;
    let assigned = |assignee| json!({ "action": "assigned", "issue": { "number": 1 }, "assignee": assignee });
    let bot = |login: &str, id: i64| json!({ "login": login, "id": id, "type": "Bot" });
    assert!(assigns_app_bot(&assigned(bot("graftyard-agent[bot]", APP)), APP));
    assert!(assigns_app_bot(&assigned(bot("ghost[bot]", APP)), APP));
    assert!(!assigns_app_bot(&assigned(bot("graftyard-agent[bot]", 3_801_089)), APP), "another App's bot");
    assert!(!assigns_app_bot(&assigned(json!({ "login": "alice", "id": APP, "type": "User" })), APP));
    assert!(!assigns_app_bot(&json!({ "action": "assigned", "issue": { "number": 1 } }), APP));
}

/// AM3-WP6: the controller holds no `Release` view and takes the App keys' active slots from `graft-agents-front`'s
/// pointer answer. A caught-up answer names them; no answer, a prefix's, one from a front before AM3-WP6 (no
/// `keySlots`), or a slot that is neither 0 nor 1 keeps the slots last held. The slot picks the binding: slot 1's
/// alone, or slot 0's then the unslotted one.
#[test]
fn am3_the_controller_keeps_the_last_key_slots_until_a_caught_up_front_names_new_ones() {
    use graftyard_controller::KeySlots;
    use serde_json::json;
    let start = KeySlots::default();
    assert_eq!((start.agent, start.workspace), (0, 0));
    assert_eq!(start.bindings("AGENT"), ["AGENT_APP_KEY_0", "AGENT_APP_KEY"]);
    assert_eq!(start.bindings("WORKSPACE"), ["WORKSPACE_APP_KEY_0", "WORKSPACE_APP_KEY"]);
    let switched = json!({ "caughtUp": true, "controller": null, "keySlots": { "agent": 0, "workspace": 1 } });
    let s = KeySlots::read(Some(&switched), start);
    assert_eq!(s, KeySlots { agent: 0, workspace: 1 });
    assert_eq!(
        (s.bindings("AGENT")[0].as_str(), s.bindings("WORKSPACE")),
        ("AGENT_APP_KEY_0", vec!["WORKSPACE_APP_KEY_1".into()])
    );
    let prefix = json!({ "caughtUp": false, "controller": null, "keySlots": { "agent": 0, "workspace": 0 } });
    let old_front = json!({ "caughtUp": true, "controller": null });
    let bad = json!({ "caughtUp": true, "keySlots": { "agent": 2, "workspace": 0 } });
    for (why, a) in
        [("unread", None), ("prefix", Some(&prefix)), ("old front", Some(&old_front)), ("slot 2", Some(&bad))]
    {
        assert_eq!(KeySlots::read(a, s), s, "{why}: the last slots stand");
    }
    let back = json!({ "caughtUp": true, "keySlots": { "agent": 1, "workspace": 0 } });
    assert_eq!(KeySlots::read(Some(&back), s), KeySlots { agent: 1, workspace: 0 });
    // The header graft-agents-front puts on a forwarded request carries the same object.
    assert_eq!(KeySlots::parse(&json!({ "agent": 1, "workspace": 1 })), Some(KeySlots { agent: 1, workspace: 1 }));
    assert_eq!(KeySlots::parse(&json!("1")), None);
}
