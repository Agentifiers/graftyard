//! Member calls between account-separated sites (`design/DESIGN.md`, Shape, "Account-separated sites (option)" and
//! `SiteLink::Https`; "Install operations", Rotation runbook).
//!
//! A caller that holds no binding to a site whose link is `Https` posts the call to `https://{ring_host}{RING_PATH}`
//! with three headers:
//!
//! - `X-Graftyard-Ring-Key: <64 hex>`, the caller's ring public key, which `Keys.ring` must list;
//! - `X-Graftyard-Ring-At: <ms>`, the request's time;
//! - `X-Graftyard-Ring-Sig: <base64url signature>`, Ed25519 over `DOMAIN`, the caller, the target's ring host, the
//!   time, the method, the path with its query, and the SHA-256 of the body, each length-prefixed, so a call signed for
//!   one site, object, path or body is no call to another.
//!
//! A caller is named by its key, not by a site id, because the target's table may number the caller's site
//! differently: a managed front lists each cell's sites in its own table as `Https` sites, and the cell lists the
//! front's. A site script signs with its own site's key (`RING_KEY`, a Secrets Store binding); an account's scripts
//! that are no site (the edge, `graft-ops`, the Workflows script) bind the key of a site in their own account.
//!
//! The target site's Worker accepts a key the `Release` view's latest `Keys.ring` lists, so a new key verifies as soon
//! as the view holds the `Keys` that adds it, before any site switches to it, and accepts a time within `SKEW` of its own. Then it forwards the call to its own binding. A replay inside the
//! skew repeats a member call, which a member already tolerates from a retried binding call (Raft drops a stale
//! message, and a command carries its `rid`).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use graftyard_types::{Site, SiteId, SiteLink, Timestamp};
use sha2::{Digest as _, Sha256};

use crate::{KeyId, Keys};

pub const KEY_HEADER: &str = "x-graftyard-ring-key";
pub const AT_HEADER: &str = "x-graftyard-ring-at";
pub const SIG_HEADER: &str = "x-graftyard-ring-sig";
/// What every ring signature starts with, so it is never a signature over a `Release` entry or a lifeboat request.
pub const DOMAIN: &[u8] = b"graftyard/ring/request/v1";
/// The site Worker's ring route: `{RING_PATH}/{class}/{object name, percent-encoded}{the member path}`.
pub const RING_PATH: &str = "/_graftyard/ring";
/// The classes a ring call may reach: what `Bindings` names on another site.
pub const CLASSES: [&str; 5] = ["MEMBER", "REGISTRY", "SEARCH", "BROKER", "LOGRELAY"];

/// What a ring call reaches on its site: an object of one class by name, made under a DO jurisdiction when one is
/// given, and the path and query the object sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub class: String,
    pub jurisdiction: Option<String>,
    pub name: String,
    pub path: String,
}

impl Target {
    /// The ring route's path and query: `{RING_PATH}/{class}[.{jurisdiction}]/{name, percent-encoded}{path}`.
    pub fn route(&self) -> String {
        let mut out = format!("{RING_PATH}/{}", self.class);
        if let Some(j) = &self.jurisdiction {
            out.push('.');
            out.push_str(j);
        }
        out.push('/');
        for b in self.name.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out.push_str(&self.path);
        out
    }

    /// The target a ring route names, or `None` for a path that is not one, a class outside `CLASSES`, or a name
    /// that does not decode.
    pub fn parse(path_and_query: &str) -> Option<Target> {
        let rest = path_and_query.strip_prefix(RING_PATH)?.strip_prefix('/')?;
        let (class, rest) = rest.split_once('/')?;
        let (class, jurisdiction) = match class.split_once('.') {
            Some((c, j)) if j == "eu" || j == "us" => (c, Some(j.to_string())),
            Some(_) => return None,
            None => (class, None),
        };
        if !CLASSES.contains(&class) {
            return None;
        }
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (enc, path) = rest.split_at(end);
        let mut name = Vec::with_capacity(enc.len());
        let mut bytes = enc.bytes();
        while let Some(b) = bytes.next() {
            if b == b'%' {
                let h = [bytes.next()?, bytes.next()?];
                name.push(u8::from_str_radix(std::str::from_utf8(&h).ok()?, 16).ok()?);
            } else {
                name.push(b);
            }
        }
        let name = String::from_utf8(name).ok().filter(|n| !n.is_empty())?;
        let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
        Some(Target { class: class.to_string(), jurisdiction, name, path })
    }
}

/// How far a ring call's time may be from the target's clock, as B0-17's link allowed [measured, `tests/m0/src/link.ts`].
pub const SKEW_MS: u64 = 30_000;

/// One signed call's headers, as sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub key: KeyId,
    pub at: Timestamp,
    pub sig: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RingAuthError {
    #[error("a ring header is missing or malformed")]
    Shape,
    #[error("Keys.ring does not list the caller's key")]
    Unknown,
    #[error("the call's time is outside the clock skew")]
    Skew,
    #[error("bad signature")]
    Signature,
}

fn message(key: &KeyId, host: &str, at: Timestamp, method: &str, path_and_query: &str, body: &[u8]) -> Vec<u8> {
    let digest: [u8; 32] = Sha256::digest(body).into();
    let mut m = Vec::with_capacity(128 + host.len() + path_and_query.len());
    m.extend_from_slice(DOMAIN);
    let parts =
        [&key.0[..], host.as_bytes(), &at.0.to_be_bytes(), method.as_bytes(), path_and_query.as_bytes(), &digest];
    for part in parts {
        m.extend_from_slice(&(part.len() as u32).to_be_bytes());
        m.extend_from_slice(part);
    }
    m
}

/// The headers of a call to the site Worker at `host` (its `ring_host`), signed with the caller's ring seed.
pub fn sign(seed: &[u8; 32], host: &str, at: Timestamp, method: &str, path_and_query: &str, body: &[u8]) -> Signed {
    let sk = SigningKey::from_bytes(seed);
    let key = KeyId(sk.verifying_key().to_bytes());
    let sig = sk.sign(&message(&key, host, at, method, path_and_query, body));
    Signed { key, at, sig: B64.encode(sig.to_bytes()) }
}

/// Checks a call's ring headers on the site Worker at `host`, the request's own host, at `now`: a key `listed` accepts
/// (`Keys.ring`), the time within `SKEW_MS`, and the signature under that key. Returns the key.
#[allow(clippy::too_many_arguments)]
pub fn verify(
    key: Option<&str>,
    at: Option<&str>,
    sig: Option<&str>,
    host: &str,
    method: &str,
    path_and_query: &str,
    body: &[u8],
    now: Timestamp,
    listed: impl Fn(&KeyId) -> bool,
) -> Result<KeyId, RingAuthError> {
    checked(key, at, sig, now, listed, |key, at| message(key, host, at, method, path_and_query, body))
}

/// The checks both kinds of call take, in order: the headers' shape, a key `listed` accepts, the time within
/// `SKEW_MS` of `now`, and the signature under that key over the message `signed` builds from the key and the time.
fn checked(
    key: Option<&str>,
    at: Option<&str>,
    sig: Option<&str>,
    now: Timestamp,
    listed: impl Fn(&KeyId) -> bool,
    signed: impl Fn(&KeyId, Timestamp) -> Vec<u8>,
) -> Result<KeyId, RingAuthError> {
    let (Some(key), Some(at), Some(sig)) = (key, at, sig) else { return Err(RingAuthError::Shape) };
    let key = KeyId::parse_hex(key).ok_or(RingAuthError::Shape)?;
    let at = Timestamp(at.parse().map_err(|_| RingAuthError::Shape)?);
    let sig: [u8; 64] = B64.decode(sig).ok().and_then(|b| b.try_into().ok()).ok_or(RingAuthError::Shape)?;
    if !listed(&key) {
        return Err(RingAuthError::Unknown);
    }
    if at.0.abs_diff(now.0) > SKEW_MS {
        return Err(RingAuthError::Skew);
    }
    let vk = VerifyingKey::from_bytes(&key.0).map_err(|_| RingAuthError::Signature)?;
    vk.verify_strict(&signed(&key, at), &ed25519_dalek::Signature::from_bytes(&sig))
        .map_err(|_| RingAuthError::Signature)?;
    Ok(key)
}

/// What every front-to-cell signature starts with (`design/DESIGN.md`, Shape, "Managed cells"), so no ring call's
/// signature is one, nor the reverse.
pub const CELL_DOMAIN: &[u8] = b"graftyard/cell/request/v1";
/// The header of a front-to-cell call that names the host the client addressed: the install's host or one of its
/// isolation subdomains, which the cell's edge serves the request as.
pub const AUTHORITY_HEADER: &str = "x-graftyard-cell-authority";
/// The header of a front-to-cell call that carries the client's address, which the cell's edge reads in place of its
/// own `cf-connecting-ip` (the front's).
pub const CLIENT_HEADER: &str = "x-graftyard-cell-client";

/// What a front-to-cell call says beside its route: the host the client addressed and the client's address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellCall<'a> {
    pub method: &'a str,
    pub authority: &'a str,
    pub path_and_query: &'a str,
    pub client: &'a str,
}

fn cell_message(key: &KeyId, host: &str, at: Timestamp, call: &CellCall<'_>) -> Vec<u8> {
    let mut m = Vec::with_capacity(160 + host.len() + call.authority.len() + call.path_and_query.len());
    m.extend_from_slice(CELL_DOMAIN);
    let parts = [
        &key.0[..],
        host.as_bytes(),
        &at.0.to_be_bytes(),
        call.method.as_bytes(),
        call.authority.as_bytes(),
        call.path_and_query.as_bytes(),
        call.client.as_bytes(),
    ];
    for part in parts {
        m.extend_from_slice(&(part.len() as u32).to_be_bytes());
        m.extend_from_slice(part);
    }
    m
}

/// The front edge's call to a cell's edge at `host`, signed with the front's ring seed: the ring headers over
/// `CELL_DOMAIN`, the cell edge's host, the time, and the call. The body is not signed: a push streams through the
/// front unread, and the client's own credential, which the cell checks, is what authorizes it; the signature proves
/// that the front sent the call, for this cell, as this client's.
pub fn sign_cell(seed: &[u8; 32], host: &str, at: Timestamp, call: &CellCall<'_>) -> Signed {
    let sk = SigningKey::from_bytes(seed);
    let key = KeyId(sk.verifying_key().to_bytes());
    let sig = sk.sign(&cell_message(&key, host, at, call));
    Signed { key, at, sig: B64.encode(sig.to_bytes()) }
}

/// Checks a front-to-cell call on the cell's edge at `host`, as `verify` checks a ring call.
pub fn verify_cell(
    key: Option<&str>,
    at: Option<&str>,
    sig: Option<&str>,
    host: &str,
    call: &CellCall<'_>,
    now: Timestamp,
    listed: impl Fn(&KeyId) -> bool,
) -> Result<KeyId, RingAuthError> {
    checked(key, at, sig, now, listed, |key, at| cell_message(key, host, at, call))
}

/// Every key `keys.ring` lists for `site`: one, or two while a rotation is under way.
pub fn ring_keys(keys: &Keys, site: SiteId) -> Vec<KeyId> {
    keys.ring.iter().filter(|(s, _)| *s == site).map(|(_, k)| *k).collect()
}

/// The key-before-switch rule (`decisions/DECISIONS.md`, "`ring-key-switch`"): every `Https` site in `sites` names a
/// key that `keys.ring` lists for it, so no site signs with a key its peers' views do not hold yet. `graftyard sites
/// add --link https` and `graft-ops`'s upload of a site script refuse a table that breaks it.
pub fn switch_check(sites: &[Site], keys: &Keys) -> Result<(), String> {
    for s in sites {
        if let SiteLink::Https { key, .. } = &s.link
            && !ring_keys(keys, s.id).contains(&KeyId(*key))
        {
            return Err(format!(
                "site {} ({}) switches to ring key {}, which the latest Keys (generation {}) does not list for it: \
                 sign a Keys entry adding [{}, \"{}\"] to ring first",
                s.id.0,
                s.script,
                KeyId(*key).hex(),
                keys.generation,
                s.id.0,
                KeyId(*key).hex()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public_key;
    use graftyard_types::Region;
    use smallvec::smallvec;

    const A: [u8; 32] = [7; 32];
    const B: [u8; 32] = [9; 32];
    const NOW: Timestamp = Timestamp(1_800_000_000_000);
    const PATH: &str = "/_graftyard/ring/MEMBER/repo%3A5%231%23f2/raft";

    fn check(
        s: &Signed,
        me: &str,
        method: &str,
        path: &str,
        body: &[u8],
        now: Timestamp,
    ) -> Result<KeyId, RingAuthError> {
        let listed = |k: &KeyId| [public_key(&[1; 32]), public_key(&A)].contains(k);
        verify(Some(&s.key.hex()), Some(&s.at.0.to_string()), Some(&s.sig), me, method, path, body, now, listed)
    }

    #[test]
    fn a_call_verifies_only_as_signed_for_its_site_within_the_skew() {
        let s = sign(&A, "ring-2.example", NOW, "POST", PATH, b"entries");
        assert_eq!(check(&s, "ring-2.example", "POST", PATH, b"entries", NOW), Ok(public_key(&A)));
        assert_eq!(
            check(&s, "ring-2.example", "POST", PATH, b"entries", Timestamp(NOW.0 + SKEW_MS)),
            Ok(public_key(&A))
        );
        assert_eq!(
            check(&s, "ring-2.example", "POST", PATH, b"entries", Timestamp(NOW.0 + SKEW_MS + 1)),
            Err(RingAuthError::Skew)
        );
        assert_eq!(
            check(&s, "ring-2.example", "POST", PATH, b"entries", Timestamp(NOW.0 - SKEW_MS - 1)),
            Err(RingAuthError::Skew)
        );
        // Another target host, body, path, or method is another message.
        assert_eq!(check(&s, "ring-0.example", "POST", PATH, b"entries", NOW), Err(RingAuthError::Signature));
        assert_eq!(check(&s, "ring-2.example", "POST", PATH, b"entrieS", NOW), Err(RingAuthError::Signature));
        assert_eq!(
            check(&s, "ring-2.example", "POST", &PATH.replace("f2", "f0"), b"entries", NOW),
            Err(RingAuthError::Signature)
        );
        assert_eq!(check(&s, "ring-2.example", "GET", PATH, b"entries", NOW), Err(RingAuthError::Signature));
    }

    #[test]
    fn a_target_round_trips_through_its_route() {
        let t = Target { class: "MEMBER".into(), jurisdiction: None, name: "repo:5#1#f2".into(), path: "/raft".into() };
        assert_eq!(t.route(), "/_graftyard/ring/MEMBER/repo%3A5%231%23f2/raft");
        assert_eq!(Target::parse(&t.route()), Some(t));
        let q = Target {
            class: "SEARCH".into(),
            jurisdiction: Some("eu".into()),
            name: "search/a b?c%".into(),
            path: "/q?x=1&y=/z".into(),
        };
        assert_eq!(Target::parse(&q.route()), Some(q));
        let bare = Target { class: "REGISTRY".into(), jurisdiction: None, name: "errors".into(), path: "?n=1".into() };
        assert_eq!(Target::parse(&bare.route()).map(|t| t.path), Some("/?n=1".into()));
        // Only the bindable classes, and only names that decode.
        assert_eq!(Target::parse("/_graftyard/ring/SHARD/x/y"), None);
        assert_eq!(Target::parse("/_graftyard/ring/MEMBER.xx/x/y"), None);
        assert_eq!(Target::parse("/_graftyard/ring/MEMBER/%zz/y"), None);
        assert_eq!(Target::parse("/_graftyard/ringMEMBER/x/y"), None);
    }

    #[test]
    fn an_unlisted_caller_or_key_is_refused() {
        // A key Keys.ring does not list is refused before its signature is read.
        let unlisted = sign(&B, "ring-2.example", NOW, "POST", PATH, b"");
        assert_eq!(check(&unlisted, "ring-2.example", "POST", PATH, b"", NOW), Err(RingAuthError::Unknown));
        // A listed key named with another key's signature.
        let forged = Signed { key: public_key(&A), ..unlisted };
        assert_eq!(check(&forged, "ring-2.example", "POST", PATH, b"", NOW), Err(RingAuthError::Signature));
        let s = sign(&A, "ring-2.example", NOW, "POST", PATH, b"");
        assert_eq!(
            verify(Some(&s.key.hex()), None, Some(&s.sig), "ring-2.example", "POST", PATH, b"", NOW, |_| true),
            Err(RingAuthError::Shape)
        );
    }

    #[test]
    fn a_cell_call_verifies_only_for_its_cell_client_and_route_and_never_as_a_ring_call() {
        let call = CellCall {
            method: "GET",
            authority: "front.example",
            path_and_query: "/api/v3/repositories/9/labels?page=2",
            client: "192.0.2.7",
        };
        let s = sign_cell(&A, "cell-1.example", NOW, &call);
        let listed = |k: &KeyId| *k == public_key(&A);
        let check = |host: &str, c: &CellCall<'_>, now: Timestamp| {
            verify_cell(Some(&s.key.hex()), Some(&s.at.0.to_string()), Some(&s.sig), host, c, now, listed)
        };
        assert_eq!(check("cell-1.example", &call, NOW), Ok(public_key(&A)));
        assert_eq!(check("cell-1.example", &call, Timestamp(NOW.0 + SKEW_MS + 1)), Err(RingAuthError::Skew));
        // Another cell, client, authority, route, or method is another call.
        assert_eq!(check("cell-2.example", &call, NOW), Err(RingAuthError::Signature));
        assert_eq!(
            check("cell-1.example", &CellCall { client: "192.0.2.8", ..call }, NOW),
            Err(RingAuthError::Signature)
        );
        let raw = CellCall { authority: "raw.front.example", ..call };
        assert_eq!(check("cell-1.example", &raw, NOW), Err(RingAuthError::Signature));
        let page3 = CellCall { path_and_query: "/api/v3/repositories/9/labels?page=3", ..call };
        assert_eq!(check("cell-1.example", &page3, NOW), Err(RingAuthError::Signature));
        assert_eq!(check("cell-1.example", &CellCall { method: "DELETE", ..call }, NOW), Err(RingAuthError::Signature));
        // A ring call's signature is no cell call's, and a cell call's no ring call's.
        let ring = sign(&A, "cell-1.example", NOW, "GET", call.path_and_query, b"");
        let as_cell = verify_cell(
            Some(&ring.key.hex()),
            Some(&NOW.0.to_string()),
            Some(&ring.sig),
            "cell-1.example",
            &call,
            NOW,
            listed,
        );
        assert_eq!(as_cell, Err(RingAuthError::Signature));
        let as_ring = verify(
            Some(&s.key.hex()),
            Some(&NOW.0.to_string()),
            Some(&s.sig),
            "cell-1.example",
            "GET",
            call.path_and_query,
            b"",
            NOW,
            listed,
        );
        assert_eq!(as_ring, Err(RingAuthError::Signature));
        // A key the cell does not list.
        let other = sign_cell(&B, "cell-1.example", NOW, &call);
        let r = verify_cell(
            Some(&other.key.hex()),
            Some(&NOW.0.to_string()),
            Some(&other.sig),
            "cell-1.example",
            &call,
            NOW,
            listed,
        );
        assert_eq!(r, Err(RingAuthError::Unknown));
    }

    fn site(id: u8, link: SiteLink) -> Site {
        Site {
            id: SiteId(id),
            script: format!("graft-site-{id}"),
            account: format!("acct-{id}"),
            region: Region::Enam,
            jurisdiction: None,
            bucket: String::new(),
            release: None,
            link,
            spare: false,
        }
    }

    #[test]
    fn a_site_switches_only_to_a_key_keys_already_lists_for_it() {
        let keys = Keys {
            generation: 3,
            customer: public_key(&[1; 32]),
            vendor: None,
            release: public_key(&[2; 32]),
            drain: public_key(&[3; 32]),
            executor: public_key(&[4; 32]),
            agents_executor: None,
            ring: smallvec![(SiteId(1), public_key(&A))],
        };
        let https = |key: [u8; 32]| SiteLink::Https { ring_host: "ring-1.example".into(), key: public_key(&key).0 };
        let binding = SiteLink::Binding { member_class: "Member".into() };
        assert_eq!(switch_check(&[site(0, binding.clone()), site(1, https(A))], &keys), Ok(()));
        // A new key not yet in Keys, and a listed key claimed by another site, are both refused.
        let e = switch_check(&[site(0, binding), site(1, https(B))], &keys).unwrap_err();
        assert!(e.contains(&format!("[1, \"{}\"]", public_key(&B).hex())), "{e}");
        assert!(switch_check(&[site(2, https(A))], &keys).is_err());
        // graft-ops' upload carries the deployed version's table: it checks that table against the view's Keys.
        let version = |sites: &[Site]| {
            let text = serde_json::to_string(sites).unwrap();
            serde_json::json!({ "resources": { "bindings": [
                { "type": "plain_text", "name": "GRAFTYARD_SITES", "text": text },
            ] } })
        };
        assert_eq!(crate::ops::ring_check_upload(&version(&[site(1, https(A))]), &keys), Ok(()));
        assert!(crate::ops::ring_check_upload(&version(&[site(1, https(B))]), &keys).is_err());
        assert_eq!(crate::ops::ring_check_upload(&serde_json::json!({ "resources": {} }), &keys), Ok(()));
    }
}
