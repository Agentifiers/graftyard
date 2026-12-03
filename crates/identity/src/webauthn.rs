//! WebAuthn security keys for second factors (format 0x14.7, `crate::factors`): a registration's attested P-256 key
//! and an assertion's ES256 signature, checked by the edge before it commits `AddFactor` or `UseFactor`.
//!
//! Only what Graftyard asks browsers for is accepted: ES256 (COSE alg -7) keys, `attestation: "none"`, so the
//! attestation statement is not verified (GitHub does not require attestation either [inference]), and user presence
//! on every ceremony. Pure: the caller passes the challenge it issued, its origin, and its RP id (the bare host).

use p256::ecdsa::signature::Verifier as _;
use p256::ecdsa::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// A registered key: its credential id and its public key as an uncompressed SEC1 point (65 bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registered {
    pub credential: Vec<u8>,
    pub public: Vec<u8>,
}

/// What a ceremony must match: the challenge the edge issued, the page's origin, and the RP id.
#[derive(Clone, Copy, Debug)]
pub struct Expect<'a> {
    pub challenge: &'a [u8],
    pub origin: &'a str,
    pub rp_id: &'a str,
}

/// `authenticatorData` flags (WebAuthn Level 3, §6.1).
const UP: u8 = 0x01;
const AT: u8 = 0x40;

/// RFC 4648 §5 base64url without padding, as `clientDataJSON` carries the challenge.
pub fn b64url(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn unb64url(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

fn client_data(json: &[u8], kind: &str, e: &Expect<'_>) -> Result<(), &'static str> {
    let v: Value = serde_json::from_slice(json).map_err(|_| "clientDataJSON is not JSON")?;
    if v["type"].as_str() != Some(kind) {
        return Err("clientDataJSON has the wrong type");
    }
    if v["challenge"].as_str().and_then(unb64url).as_deref() != Some(e.challenge) {
        return Err("clientDataJSON names another challenge");
    }
    if v["origin"].as_str() != Some(e.origin) {
        return Err("clientDataJSON names another origin");
    }
    Ok(())
}

/// The authenticator data's RP id hash, flags and counter, after checking the hash and user presence.
fn auth_data(a: &[u8], e: &Expect<'_>) -> Result<(u8, u32), &'static str> {
    if a.len() < 37 {
        return Err("authenticatorData is short");
    }
    if a[..32] != Sha256::digest(e.rp_id.as_bytes())[..] {
        return Err("authenticatorData names another RP id");
    }
    if a[32] & UP == 0 {
        return Err("the user was not present");
    }
    Ok((a[32], u32::from_be_bytes(a[33..37].try_into().expect("4"))))
}

/// A registration (`navigator.credentials.create`): the attested credential's id and P-256 key.
pub fn register(
    attestation_object: &[u8],
    client_data_json: &[u8],
    e: &Expect<'_>,
) -> Result<Registered, &'static str> {
    client_data(client_data_json, "webauthn.create", e)?;
    let mut r = Cbor(attestation_object);
    let mut auth = None;
    for _ in 0..r.map()? {
        match r.text()? {
            "authData" => auth = Some(r.bytes()?),
            _ => r.skip()?,
        }
    }
    let a = auth.ok_or("no authData")?;
    let (flags, _) = auth_data(a, e)?;
    if flags & AT == 0 || a.len() < 55 {
        return Err("no attested credential");
    }
    let n = usize::from(u16::from_be_bytes([a[53], a[54]]));
    let credential = a.get(55..55 + n).ok_or("credential id is short")?.to_vec();
    let mut k = Cbor(&a[55 + n..]);
    let (mut kty, mut alg, mut crv, mut x, mut y) = (None, None, None, None, None);
    for _ in 0..k.map()? {
        match k.int()? {
            1 => kty = Some(k.int()?),
            3 => alg = Some(k.int()?),
            -1 => crv = Some(k.int()?),
            -2 => x = Some(k.bytes()?),
            -3 => y = Some(k.bytes()?),
            _ => k.skip()?,
        }
    }
    if (kty, alg, crv) != (Some(2), Some(-7), Some(1)) {
        return Err("only ES256 P-256 keys are accepted");
    }
    let (Some(x), Some(y)) = (x, y) else { return Err("the key has no point") };
    if x.len() != 32 || y.len() != 32 {
        return Err("the key's point is not P-256");
    }
    let public = [&[4u8][..], x, y].concat();
    VerifyingKey::from_sec1_bytes(&public).map_err(|_| "the key's point is not on P-256")?;
    if credential.is_empty() || credential.len() > 1023 {
        return Err("credential id length");
    }
    Ok(Registered { credential, public })
}

/// An assertion (`navigator.credentials.get`) by the key `public`: its signature counter once the signature over
/// `authenticatorData || SHA-256(clientDataJSON)` checks.
pub fn assert(
    public: &[u8],
    authenticator_data: &[u8],
    client_data_json: &[u8],
    signature_der: &[u8],
    e: &Expect<'_>,
) -> Result<u32, &'static str> {
    client_data(client_data_json, "webauthn.get", e)?;
    let (_, counter) = auth_data(authenticator_data, e)?;
    let key = VerifyingKey::from_sec1_bytes(public).map_err(|_| "the stored key is not P-256")?;
    let sig = Signature::from_der(signature_der).map_err(|_| "the signature is not DER")?;
    let signed = [authenticator_data, &Sha256::digest(client_data_json)[..]].concat();
    key.verify(&signed, &sig).map_err(|_| "the signature does not verify")?;
    Ok(counter)
}

// ---- the CBOR subset a WebAuthn attestation object uses (RFC 8949: definite lengths only) ----

struct Cbor<'a>(&'a [u8]);

impl<'a> Cbor<'a> {
    fn head(&mut self) -> Result<(u8, u64), &'static str> {
        let (&b, rest) = self.0.split_first().ok_or("CBOR ends early")?;
        let (major, info) = (b >> 5, b & 0x1f);
        let (n, len) = match info {
            0..=23 => (u64::from(info), 0),
            24 => (u64::from(*rest.first().ok_or("CBOR ends early")?), 1),
            25 => (u64::from(u16::from_be_bytes(rest.get(..2).ok_or("CBOR ends early")?.try_into().expect("2"))), 2),
            26 => (u64::from(u32::from_be_bytes(rest.get(..4).ok_or("CBOR ends early")?.try_into().expect("4"))), 4),
            27 => (u64::from_be_bytes(rest.get(..8).ok_or("CBOR ends early")?.try_into().expect("8")), 8),
            _ => return Err("indefinite CBOR lengths are not accepted"),
        };
        self.0 = &rest[len..];
        Ok((major, n))
    }
    fn take(&mut self, n: u64) -> Result<&'a [u8], &'static str> {
        let n = usize::try_from(n).map_err(|_| "CBOR length")?;
        let s = self.0.get(..n).ok_or("CBOR ends early")?;
        self.0 = &self.0[n..];
        Ok(s)
    }
    fn map(&mut self) -> Result<u64, &'static str> {
        match self.head()? {
            (5, n) if n <= 64 => Ok(n),
            _ => Err("expected a CBOR map"),
        }
    }
    fn text(&mut self) -> Result<&'a str, &'static str> {
        match self.head()? {
            (3, n) => std::str::from_utf8(self.take(n)?).map_err(|_| "CBOR text is not UTF-8"),
            _ => Err("expected CBOR text"),
        }
    }
    fn bytes(&mut self) -> Result<&'a [u8], &'static str> {
        match self.head()? {
            (2, n) => self.take(n),
            _ => Err("expected CBOR bytes"),
        }
    }
    fn int(&mut self) -> Result<i64, &'static str> {
        match self.head()? {
            (0, n) => i64::try_from(n).map_err(|_| "CBOR integer"),
            (1, n) => i64::try_from(n).map(|n| -1 - n).map_err(|_| "CBOR integer"),
            _ => Err("expected a CBOR integer"),
        }
    }
    fn skip(&mut self) -> Result<(), &'static str> {
        self.skip_depth(0)
    }
    fn skip_depth(&mut self, depth: u8) -> Result<(), &'static str> {
        if depth > 8 {
            return Err("CBOR nests too deep");
        }
        match self.head()? {
            (0 | 1 | 7, _) => Ok(()),
            (2 | 3, n) => self.take(n).map(|_| ()),
            (4, n) => (0..n.min(256)).try_for_each(|_| self.skip_depth(depth + 1)),
            (5, n) => (0..n.min(256) * 2).try_for_each(|_| self.skip_depth(depth + 1)),
            (6, _) => self.skip_depth(depth + 1),
            _ => Err("CBOR major type"),
        }
    }
}

#[cfg(test)]
mod tests {
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::Signer as _;

    use super::*;

    const RP: &str = "graftyard.test";
    const ORIGIN: &str = "https://graftyard.test";

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32].into()).unwrap()
    }

    fn cd(kind: &str, challenge: &[u8], origin: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "type": kind, "challenge": b64url(challenge), "origin": origin }))
            .unwrap()
    }

    fn auth(rp: &str, flags: u8, counter: u32, attested: &[u8]) -> Vec<u8> {
        [&Sha256::digest(rp.as_bytes())[..], &[flags], &counter.to_be_bytes(), attested].concat()
    }

    /// An attestation object as a browser builds it with `attestation: "none"`.
    fn attestation(cred: &[u8], k: &SigningKey, rp: &str) -> Vec<u8> {
        let point = k.verifying_key().to_encoded_point(false);
        let (x, y) = (point.x().unwrap(), point.y().unwrap());
        // COSE_Key {1: 2, 3: -7, -1: 1, -2: x, -3: y}
        let cose =
            [&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20][..], x, &[0x22, 0x58, 0x20], y].concat();
        let attested = [&[0u8; 16][..], &(cred.len() as u16).to_be_bytes(), cred, &cose].concat();
        let a = auth(rp, UP | AT, 0, &attested);
        let mut o = vec![0xa3, 0x63];
        o.extend_from_slice(b"fmt");
        o.extend_from_slice(&[0x64]);
        o.extend_from_slice(b"none");
        o.extend_from_slice(&[0x67]);
        o.extend_from_slice(b"attStmt");
        o.push(0xa0);
        o.extend_from_slice(&[0x68]);
        o.extend_from_slice(b"authData");
        o.extend_from_slice(&[0x59, (a.len() >> 8) as u8, a.len() as u8]);
        o.extend_from_slice(&a);
        o
    }

    fn sign(k: &SigningKey, a: &[u8], c: &[u8]) -> Vec<u8> {
        let s: Signature = k.sign(&[a, &Sha256::digest(c)[..]].concat());
        s.to_der().as_bytes().to_vec()
    }

    #[test]
    fn a_registered_key_signs_in_and_nothing_else_does() {
        let k = key();
        let e = Expect { challenge: b"reg-challenge", origin: ORIGIN, rp_id: RP };
        let r =
            register(&attestation(b"cred-1", &k, RP), &cd("webauthn.create", b"reg-challenge", ORIGIN), &e).unwrap();
        assert_eq!(r.credential, b"cred-1");
        assert_eq!(r.public.len(), 65);
        // Wrong RP id, wrong challenge, a get used to register.
        assert!(
            register(&attestation(b"c", &k, "evil.test"), &cd("webauthn.create", b"reg-challenge", ORIGIN), &e)
                .is_err()
        );
        assert!(register(&attestation(b"c", &k, RP), &cd("webauthn.create", b"other", ORIGIN), &e).is_err());
        assert!(register(&attestation(b"c", &k, RP), &cd("webauthn.get", b"reg-challenge", ORIGIN), &e).is_err());

        let e = Expect { challenge: b"sign-in", origin: ORIGIN, rp_id: RP };
        let a = auth(RP, UP, 41, &[]);
        let c = cd("webauthn.get", b"sign-in", ORIGIN);
        assert_eq!(assert(&r.public, &a, &c, &sign(&k, &a, &c), &e), Ok(41));
        // Another key's signature, another origin, a tampered counter, and no user presence are refused.
        let other = SigningKey::from_bytes(&[9u8; 32].into()).unwrap();
        assert!(assert(&r.public, &a, &c, &sign(&other, &a, &c), &e).is_err());
        let c2 = cd("webauthn.get", b"sign-in", "https://evil.test");
        assert!(assert(&r.public, &a, &c2, &sign(&k, &a, &c2), &e).is_err());
        let a2 = auth(RP, UP, 42, &[]);
        assert!(assert(&r.public, &a2, &c, &sign(&k, &a, &c), &e).is_err());
        let a3 = auth(RP, 0, 43, &[]);
        assert!(assert(&r.public, &a3, &c, &sign(&k, &a3, &c), &e).is_err());
    }

    #[test]
    fn cbor_refuses_truncated_and_indefinite_input() {
        let k = key();
        let full = attestation(b"cred", &k, RP);
        let e = Expect { challenge: b"x", origin: ORIGIN, rp_id: RP };
        let c = cd("webauthn.create", b"x", ORIGIN);
        for n in [0, 1, 10, full.len() - 1] {
            assert!(register(&full[..n], &c, &e).is_err(), "truncated at {n}");
        }
        assert!(register(&[0xbf, 0xff], &c, &e).is_err());
    }
}
