//! A `Release` group's entries, replayed and checked against an install's anchor, from `/view` pages on stdin (a JSON
//! array of `{"count", "entries": [[hex, at], ...]}` from position 0). BF-46's hosted row reads it
//! (`tests/m5/bf46/view.mjs`). Prints one JSON object: `count`, the last digest, the current intent, every secret's
//! active slot with its switch time, and each entry from position `from` with its time, kind, signer prefixes, and a
//! short form. No entry holds a secret.
//!
//!   relview <install ulid> <customer key hex> <from position> < pages.json

use std::io::Read;

use graftyard_release::view::Replica;
use graftyard_release::{Anchor, ReleaseEntry, SignedEntry};
use graftyard_types::Timestamp;
use serde_json::{Value, json};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [install, customer, from] = a.as_slice() else { panic!("usage: relview <install> <customer key> <from>") };
    let anchor = Anchor::from_vars(install, customer).expect("anchor");
    let from: usize = from.parse().expect("from");
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).expect("stdin");
    let pages: Vec<Value> = serde_json::from_str(&s).expect("pages");
    let mut entries = Vec::new();
    for p in &pages {
        for e in p["entries"].as_array().into_iter().flatten() {
            entries.push((unhex(e[0].as_str().expect("hex")), Timestamp(e[1].as_u64().expect("at"))));
        }
    }
    let mut r = Replica::default();
    r.extend(&anchor, 0, &entries).expect("every entry checks");
    let f = &r.fold;
    let shown: Vec<Value> = entries
        .iter()
        .enumerate()
        .skip(from)
        .map(|(i, (b, at))| {
            let e = SignedEntry::decode(b).expect("decodes");
            let short = match &e.body {
                ReleaseEntry::Intent(i) => format!("{:?} id {}", i.intent, i.id.0),
                ReleaseEntry::IntentStep { step, .. } => format!("step {step}"),
                // B0-07 r2's judge (`tests/m5/b07r2/judge.py`) reads which site each mode names and which intent ended.
                ReleaseEntry::SiteMode(m) => format!("{m:?}"),
                ReleaseEntry::IntentDone { intent } => format!("IntentDone id {}", intent.0),
                b => b.kind().to_string(),
            };
            json!({ "index": i, "at": at.0, "kind": e.body.kind(), "sigs": e.sigs.iter().map(|(k, _)| k.hex()[..6].to_string()).collect::<Vec<_>>(), "entry": short })
        })
        .collect();
    let slots: serde_json::Map<String, Value> =
        f.slots.iter().map(|(s, (slot, at))| (format!("{s:?}"), json!({ "slot": slot, "switched": at.0 }))).collect();
    let current = f.current.as_deref().map(|c| {
        json!({ "intent": format!("{:?}", c.intent.intent), "state": format!("{:?}", c.state), "next": c.next, "since": c.since.0 })
    });
    let out = json!({
        "count": f.count,
        "prev": f.last.map(|d| d.hex()),
        "current": current,
        "drained": f.drained.keys().collect::<Vec<_>>(),
        "slots": slots,
        "site_release": f.site_release.iter().map(|(s, r)| (s.to_string(), json!(r.0.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()))).collect::<serde_json::Map<_, _>>(),
        "rolled": f.rolled.iter().map(|(s, r)| (format!("{s:?}"), json!(r.0.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()))).collect::<serde_json::Map<_, _>>(),
        "uploads": f.uploads.keys().map(|r| r.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()).collect::<Vec<_>>(),
        "enabled": f.enabled.len(),
        // BM-6: each site's last `SiteRelease`, and the enabled formats its upload's `reads` lacks (`ops`' spare check).
        "unread_enabled": f.site_release.iter().map(|(s, r)| (s.to_string(), json!(f.enabled.iter()
            .filter(|e| !f.uploads.get(&r.0).is_some_and(|u| u.reads.contains(e))).map(|e| e.to_string()).collect::<Vec<_>>()))).collect::<serde_json::Map<_, _>>(),
        "enabled_formats": f.enabled.iter().map(|e| e.to_string()).collect::<Vec<_>>(),
        // BM-6: each registered lifeboat host and its decoder key's prefix (`LifeboatAdd`, `LifeboatRemove`).
        "lifeboats": f.lifeboats.iter().map(|(h, k)| (h.to_string(), json!(k.hex()[..6].to_string()))).collect::<serde_json::Map<_, _>>(),
        // BM-5: the keys in force, and the latest signed genesis or `Keys` entry's bytes for `release entry --keys`.
        "keys": f.keys.as_ref().map(|k| json!({
            "generation": k.generation,
            "customer": k.customer.hex(),
            "vendor": k.vendor.map(|x| x.hex()),
            "release": k.release.hex(),
            "drain": k.drain.hex(),
            "executor": k.executor.hex(),
            "agents_executor": k.agents_executor.map(|x| x.hex()),
        })),
        // LF-7: the controller's pin, the version `graft-agents-front` sends every request to while it is set.
        "controller_pin": f.pointers.get(graftyard_release::Script::Controller).map(|v| v.to_string()),
        // BF-64: the signed evaluation flag, the sites, and each system chain's record, which `LeaveEvaluation` changes.
        "evaluation": f.genesis.as_ref().map(|g| g.evaluation),
        "sites": f.genesis.as_ref().map(|g| g.sites.iter().map(|s| s.id.0).collect::<Vec<_>>()),
        "placements": f.genesis.as_ref().map(|g| g.placements.iter().map(|(c, r)| (format!("{c:?}"), json!({
            "name": format!("{:?}", r.name), "sites": r.sites.iter().map(|s| s.0).collect::<Vec<_>>(), "home": r.home.0,
            "generation": r.generation, "moving_from": r.moving_from.as_ref().map(|m| format!("{:?}", m.name)),
        }))).collect::<serde_json::Map<_, _>>()),
        "keys_entry": entries.iter().rev().map(|(b, _)| b).find(|b| {
            matches!(SignedEntry::decode(b).map(|e| e.body), Ok(ReleaseEntry::Genesis(_) | ReleaseEntry::Keys(_)))
        }).map(|b| b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
        "entries": shown,
    });
    println!("{out}");
}
