//! `graftyard leave-evaluation` (`design/DESIGN.md`, Shape, `Intent::LeaveEvaluation`; \"Deployment modes\",
//! Evaluation): builds the intent that moves a Cloudflare `Solo` install to `Tri` from the group's committed entries
//! and `install.toml`, signs it with the customer key only, checks it with the group's own `decide`, and posts it or
//! writes it out.
//!
//! The body is the sites `install.toml` holds that the genesis does not (`graftyard sites add` created them), one
//! multi-site record per system chain at the generation above the one it replaces, and the same record, at generation
//! 1, as `default`, which the owners' step writes over every `Solo` owner record. The record is `genesis`'s
//! (`system_record`): the first three active sites, `Tri` for enam, weur and apac, checked with `Placement::new`
//! against the recorded latency rows. Its home is the first of them, the evaluation site, so no group's leadership
//! moves until it has grown.

use std::fs;
use std::path::Path;

use graftyard_release::{Intent, IntentId, LEAVE_RULES_FROM, LeaveEvaluation, public_key};
use graftyard_types::{SiteId, Timestamp, Ulid};

use crate::config::{InstallToml, Res, now, random, read_private_key};
use crate::genesis::{Answer, post_entry, system_record};

pub struct Args<'a> {
    /// The group's entries: a member's `/view` answers from position 0, as `release roll` reads them.
    pub entries: &'a Path,
    pub key: &'a Path,
    pub sites: Option<&'a [SiteId]>,
    pub ttl_s: u64,
    pub out: Option<&'a Path>,
    pub edge: Option<&'a str>,
}

pub fn leave_evaluation(config: &Path, a: Args) -> Res<()> {
    let mut t = InstallToml::load(config)?;
    let r = crate::release::replay(&t, a.entries)?;
    let g = r.fold.genesis.as_ref().expect("replay holds a genesis");
    if !g.evaluation {
        return Err("the group's evaluation flag is clear: this install is not on Solo".into());
    }
    let seed = read_private_key(a.key)?;
    let keys = r.fold.keys.as_ref().expect("an installed group holds Keys");
    let signer = public_key(&seed);
    if Some(signer) == keys.vendor {
        return Err("that is the vendor key: only the customer key signs a LeaveEvaluation".into());
    }
    if signer != keys.customer {
        return Err(format!("{} is not the customer key {}", signer.hex(), keys.customer.hex()));
    }
    let sites: smallvec::SmallVec<[_; 6]> =
        t.sites.iter().filter(|s| !g.sites.iter().any(|x| x.id == s.id)).cloned().collect();
    if sites.is_empty() {
        return Err(
            "install.toml holds no site the genesis lacks: run graftyard sites add for the new sites first".into()
        );
    }
    let new_ids: Vec<u8> = sites.iter().map(|s| s.id.0).collect();
    let default = system_record(&t, a.sites, false)?;
    let placements = g
        .placements
        .iter()
        .map(|(c, old)| (*c, graftyard_types::PlacementRecord { generation: old.generation + 1, ..default.clone() }))
        .collect();
    let intent = Intent::LeaveEvaluation(Box::new(LeaveEvaluation { sites, placements, default: default.clone() }));
    let id = IntentId(Ulid::new(now(), random()));
    let e = graftyard_release::ops::sign_intent(&r.fold, intent, &[], &seed, id, now(), a.ttl_s * 1000);
    let bytes = e.encode();
    // The group's own check, at the first time its body rules apply if that is later and the intent is still valid
    // then, so nothing is posted that a member would refuse once they do.
    let at = Timestamp(now().0.max(LEAVE_RULES_FROM.0).min(now().0 + a.ttl_s * 1000));
    r.fold.decide(&t.anchor()?, at, &bytes).map_err(|e| format!("the group would refuse it ({}): {e}", e.variant()))?;
    eprintln!(
        "leave-evaluation: intent {} to {:?} on {:?}, home {}, adding sites {:?}",
        id.0,
        default.name,
        default.sites.iter().map(|s| s.0).collect::<Vec<_>>(),
        default.home.0,
        new_ids
    );
    if let Some(out) = a.out {
        fs::write(out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
        println!(
            "{}",
            serde_json::json!({ "intent": id.0.to_string(), "record": default, "wrote": out.display().to_string() })
        );
        return Ok(());
    }
    let edge = a.edge.map(String::from).unwrap_or_else(|| format!("https://{}", t.zone));
    let line = match post_entry(&edge, &bytes)? {
        Answer::Created { index, digest } => {
            // The install is no longer an evaluation one: `placement set` refuses `Solo` from now, as the group does.
            t.evaluation = false;
            t.save(config)?;
            serde_json::json!({ "status": 201, "index": index, "digest": digest })
        }
        Answer::Stale { prev, index } => serde_json::json!({ "status": 409, "prev": prev, "index": index }),
        Answer::Refused { status, message, refusal } => {
            serde_json::json!({ "status": status, "refusal": refusal, "message": message })
        }
    };
    println!("{}", serde_json::json!({ "intent": id.0.to_string(), "record": default, "answer": line }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use graftyard_release::{ReleaseEntry, ReleaseFold, SignedEntry};
    use graftyard_types::{PlacementName, SystemChain};
    use serde_json::json;

    use super::*;
    use crate::genesis::tests::{install_toml, key_file, scratch, serve};
    use crate::genesis::{GenesisArgs, genesis, sign};

    const CUSTOMER: [u8; 32] = [7; 32];
    const VENDOR: [u8; 32] = [4; 32];

    /// F249: an evaluation install's genesis on site 0 alone, committed; then `sites add` records sites 1 and 2.
    /// `leave-evaluation` refuses the vendor key and any other key that is not the customer's, and refuses before the
    /// new sites exist. With the customer key it signs a body the group accepts, at a time its body rules apply: the
    /// view then holds sites 0 to 2, every system chain on `Tri` at generation 2 with its `Solo` record in
    /// `moving_from`, and the flag clear. Posted, the edge's 201 clears `evaluation` in install.toml.
    #[test]
    fn leave_evaluation_signs_what_the_group_accepts_with_the_customer_key_only() {
        let dir = scratch();
        let config = install_toml(&dir, &CUSTOMER);
        let mut t = InstallToml::load(&config).unwrap();
        let all = t.sites.clone();
        t.evaluation = true;
        t.sites.truncate(1);
        t.save(&config).unwrap();
        let unsigned = dir.join("genesis.unsigned");
        let release = key_file(&dir, "release.pub", &[3; 32], true);
        let vendor_pub = key_file(&dir, "vendor.pub", &VENDOR, true);
        let args = GenesisArgs {
            out: &unsigned,
            release_key: &release,
            vendor_key: Some(&vendor_pub),
            sites: None,
            offline_keys: true,
            restore: None,
        };
        genesis(&config, args).unwrap();
        let ckey = key_file(&dir, "customer.key", &CUSTOMER, false);
        let signed = dir.join("genesis.signed");
        sign(&unsigned, &signed, &ckey, None).unwrap();
        let anchor = t.anchor().unwrap();
        let mut fold = ReleaseFold::default();
        let gat = Timestamp(now().0 - 60_000);
        let gbytes = fs::read(&signed).unwrap();
        let ev = fold.decide(&anchor, gat, &gbytes).unwrap();
        fold.apply(&ev, gat);
        assert!(fold.genesis.as_ref().unwrap().evaluation);
        let entries = dir.join("view.json");
        let view = json!({ "count": 1, "entries": [[crate::config::hex(&gbytes), gat.0]], "pending": [] });
        fs::write(&entries, serde_json::to_vec(&view).unwrap()).unwrap();
        let out = dir.join("leave.signed");
        let run = |key: &Path, out: Option<&Path>, edge: Option<&str>| {
            leave_evaluation(&config, Args { entries: &entries, key, sites: None, ttl_s: 86_400, out, edge })
        };

        let r = run(&ckey, Some(&out), None);
        assert!(r.as_ref().is_err_and(|e| e.contains("sites add")), "{r:?}");
        let mut t = InstallToml::load(&config).unwrap();
        t.sites = all[..3].to_vec();
        t.save(&config).unwrap();
        let vkey = key_file(&dir, "vendor.key", &VENDOR, false);
        let r = run(&vkey, Some(&out), None);
        assert!(r.as_ref().is_err_and(|e| e.contains("vendor key")), "{r:?}");
        let r = run(&key_file(&dir, "other.key", &[9; 32], false), Some(&out), None);
        assert!(r.as_ref().is_err_and(|e| e.contains("not the customer key")), "{r:?}");
        assert!(!out.exists(), "nothing written for a refused key");

        run(&ckey, Some(&out), None).unwrap();
        let bytes = fs::read(&out).unwrap();
        let e = SignedEntry::decode(&bytes).unwrap();
        assert_eq!(e.sigs.iter().map(|(k, _)| *k).collect::<Vec<_>>(), [public_key(&CUSTOMER)]);
        let ReleaseEntry::Intent(i) = &e.body else { panic!("not an intent") };
        let Intent::LeaveEvaluation(l) = &i.intent else { panic!("not a LeaveEvaluation") };
        assert_eq!(l.default.name, PlacementName::Tri);
        let at = Timestamp(now().0.max(LEAVE_RULES_FROM.0));
        let ev = fold.decide(&anchor, at, &bytes).expect("the group accepts what the customer signed");
        let mut after = fold.clone();
        after.apply(&ev, at);
        let g = after.genesis.as_ref().unwrap();
        assert!(!g.evaluation);
        assert_eq!(g.sites.iter().map(|s| s.id.0).collect::<Vec<_>>(), [0, 1, 2]);
        for c in [SystemChain::Release, SystemChain::Names, SystemChain::Tokens, SystemChain::Ids] {
            let r = g.placement(c).unwrap();
            assert_eq!(
                (r.name, r.sites.as_slice(), r.home, r.generation),
                (PlacementName::Tri, &l.default.sites[..], SiteId(0), 2)
            );
            assert_eq!(r.moving_from.as_ref().map(|m| m.name), Some(PlacementName::Solo), "{c:?}");
        }

        // Posted to an edge that runs the group: 201, and install.toml is no longer an evaluation install.
        let (url, seen) = serve(1, move |s| match fold.decide(&anchor, at, &s.body) {
            Ok(ev) => (201, json!({ "index": 5, "digest": ev.digest().hex() }).to_string()),
            Err(e) => (422, json!({ "message": e.to_string(), "refusal": e.variant() }).to_string()),
        });
        run(&ckey, None, Some(&url)).unwrap();
        assert!(SignedEntry::decode(&seen.recv().unwrap().body).is_ok());
        assert!(!InstallToml::load(&config).unwrap().evaluation);
        fs::remove_dir_all(&dir).unwrap();
    }
}
