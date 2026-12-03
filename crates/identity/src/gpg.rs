//! An account's GPG keys on its `Identity` chain, format 0x14.6 (`build/BUILD-PLAN.md`, M7-WP11; `design/SHARED.md`,
//! `rest:users`: "`Identity` entries and SSH and GPG keys"), which `POST /user/gpg_keys` adds and the signature rule
//! reads (`graftyard_git::merge`).
//!
//! A key is stored as the armored text the account uploaded, with its name, under its primary key's id. Everything
//! `GET /user/gpg_keys` renders is parsed from that text (`parse`), so the fold holds nothing the text does not. The
//! parser reads OpenPGP v4 packets (RFC 4880): the primary key, its user IDs, its subkeys, and the key flags, expiry,
//! and revocations its signatures carry. It does not check the self-signatures' cryptography [inference: GHES's
//! `gpg` checks them; a key whose self-signature is forged only lists flags or addresses its holder could have signed
//! anyway, and the signature rule verifies each commit against the key itself].

use std::collections::BTreeMap;

use base64::Engine as _;
use graftyard_raft::Enc;
use serde::{Deserialize, Serialize};
use sha1::Digest as _;

/// An account keeps at most this many GPG keys [guess].
pub const MAX_GPG_KEYS: usize = 100;
/// The armored text of one key, at most [guess: a 4096-bit RSA key with a few subkeys and user IDs is under 16 KB].
pub const MAX_ARMORED: usize = 64 << 10;

/// Format 0x14.6's event, `IdentityEvent::Gpg`. Wire tags: add variants at the end only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpgEvent {
    Added { key_id: u64, name: Box<str>, armored: Box<str> },
    Removed { key_id: u64 },
}

/// Format 0x14.6's op, `IdentityOp::Gpg`: by the account itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpgOp {
    Add { name: Box<str>, armored: Box<str> },
    Remove { key_id: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpgRow {
    pub name: Box<str>,
    pub armored: Box<str>,
}

/// Format 0x14.6's rows, a trailing part after `EmailRows`, so a fold with no GPG key keeps 0x14.5's bytes. Then
/// 0x14.7's `FactorRows` as a trailing part of its own, so a fold with no second factor keeps 0x14.6's bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpgRows {
    pub keys: BTreeMap<u64, GpgRow>,
    pub more: crate::factors::FactorRows,
}

crate::compat::tail_serde!(GpgRows {
    keys: BTreeMap<u64, GpgRow>,
} more: crate::factors::FactorRows);

impl GpgRows {
    pub(crate) fn write(&mut self, ev: &GpgEvent) {
        match ev {
            GpgEvent::Added { key_id, name, armored } => {
                self.keys.insert(*key_id, GpgRow { name: name.clone(), armored: armored.clone() });
            }
            GpgEvent::Removed { key_id } => {
                self.keys.remove(key_id);
            }
        }
    }

    /// A follower's check: an added key parses to the id it is stored under.
    pub(crate) fn check(&self, ev: &GpgEvent) -> Result<(), Box<str>> {
        match ev {
            GpgEvent::Added { key_id, armored, .. } if parse(armored).map(|k| k.primary.key_id) != Some(*key_id) => {
                Err("a GPG key stored under another key's id".into())
            }
            _ => Ok(()),
        }
    }
}

/// One public key or subkey as GHES's `gpg-key` renders it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicKey {
    /// The low 64 bits of the v4 fingerprint.
    pub key_id: u64,
    /// The key packet with a new-format header, which GHES's `public_key` is the base64 of.
    pub packet: Vec<u8>,
    pub created: u32,
    /// Seconds after `created`, from the newest self-signature that sets it.
    pub expires_after: Option<u32>,
    pub can_sign: bool,
    pub can_encrypt_comms: bool,
    pub can_encrypt_storage: bool,
    pub can_certify: bool,
    pub revoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpgKey {
    pub primary: PublicKey,
    /// The addresses of the user IDs, lowercased, in order, once each.
    pub emails: Vec<Box<str>>,
    pub subkeys: Vec<PublicKey>,
}

/// The binary packets of an ASCII-armored public key block, checked against its CRC-24 when it has one.
fn dearmor(text: &str) -> Option<Vec<u8>> {
    let mut lines = text.lines().map(str::trim).skip_while(|l| *l != "-----BEGIN PGP PUBLIC KEY BLOCK-----").skip(1);
    // Armor headers, then a blank line.
    let mut body = String::new();
    let mut crc = None;
    let mut in_headers = true;
    for l in lines.by_ref() {
        if l == "-----END PGP PUBLIC KEY BLOCK-----" {
            let data = base64::engine::general_purpose::STANDARD.decode(&body).ok()?;
            if let Some(c) = crc
                && crc24(&data) != c
            {
                return None;
            }
            return Some(data);
        }
        if in_headers {
            if l.is_empty() {
                in_headers = false;
                continue;
            }
            if l.contains(": ") {
                continue;
            }
            in_headers = false;
        }
        if let Some(c) = l.strip_prefix('=') {
            let b = base64::engine::general_purpose::STANDARD.decode(c).ok()?;
            crc = Some(u32::from_be_bytes([0, *b.first()?, *b.get(1)?, *b.get(2)?]));
        } else {
            body.push_str(l);
        }
    }
    None
}

fn crc24(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xB704CE;
    for b in data {
        crc ^= u32::from(*b) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x1000000 != 0 {
                crc ^= 0x1864CFB;
            }
        }
    }
    crc & 0xFFFFFF
}

/// The packets as (tag, body). A partial body length, which no key packet uses, fails.
fn packets(mut b: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while let Some((&h, rest)) = b.split_first() {
        if h & 0x80 == 0 {
            return None;
        }
        let (tag, len, rest) = if h & 0x40 != 0 {
            let (&o1, r) = rest.split_first()?;
            match o1 {
                0..=191 => (h & 0x3f, usize::from(o1), r),
                192..=223 => (h & 0x3f, ((usize::from(o1) - 192) << 8) + usize::from(*r.first()?) + 192, &r[1..]),
                255 => (h & 0x3f, u32::from_be_bytes(r.get(..4)?.try_into().ok()?) as usize, &r[4..]),
                _ => return None,
            }
        } else {
            let tag = (h >> 2) & 0x0f;
            match h & 3 {
                0 => (tag, usize::from(*rest.first()?), &rest[1..]),
                1 => (tag, usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?)), &rest[2..]),
                2 => (tag, u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize, &rest[4..]),
                _ => (tag, rest.len(), rest),
            }
        };
        out.push((tag, rest.get(..len)?));
        b = &rest[len..];
    }
    Some(out)
}

fn new_format(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut p = vec![0xC0 | tag];
    match body.len() {
        n @ 0..=191 => p.push(n as u8),
        n @ 192..=8383 => {
            let m = n - 192;
            p.extend_from_slice(&[(m >> 8) as u8 + 192, m as u8]);
        }
        n => {
            p.push(255);
            p.extend_from_slice(&(n as u32).to_be_bytes());
        }
    }
    p.extend_from_slice(body);
    p
}

/// A v4 key packet: its id and creation time. Algorithms that only encrypt cannot sign or certify, and the reverse.
fn key(tag: u8, body: &[u8]) -> Option<PublicKey> {
    if body.first() != Some(&4) || body.len() < 6 {
        return None;
    }
    let created = u32::from_be_bytes(body[1..5].try_into().ok()?);
    let algo = body[5];
    let mut h = sha1::Sha1::new();
    h.update([0x99]);
    h.update((u16::try_from(body.len()).ok()?).to_be_bytes());
    h.update(body);
    let fp: [u8; 20] = h.finalize().into();
    let key_id = u64::from_be_bytes(fp[12..].try_into().ok()?);
    // RSA 1-3, ElGamal 16, DSA 17, ECDH 18, ECDSA 19, EdDSA 22 (RFC 4880 9.1, RFC 6637).
    let sign = matches!(algo, 1 | 3 | 17 | 19 | 22);
    let encrypt = matches!(algo, 1 | 2 | 16 | 18);
    Some(PublicKey {
        key_id,
        packet: new_format(tag, body),
        created,
        expires_after: None,
        can_sign: sign,
        can_encrypt_comms: encrypt,
        can_encrypt_storage: encrypt,
        can_certify: sign && tag == 6,
        revoked: false,
    })
}

/// A v4 signature's type and its hashed key-flags and key-expiry subpackets.
fn signature(body: &[u8]) -> Option<(u8, Option<u8>, Option<u32>)> {
    if body.first() != Some(&4) || body.len() < 6 {
        return None;
    }
    let kind = body[1];
    let n = usize::from(u16::from_be_bytes(body[4..6].try_into().ok()?));
    let mut sub = body.get(6..6 + n)?;
    let (mut flags, mut expiry) = (None, None);
    while let Some((&o1, r)) = sub.split_first() {
        let (len, r) = match o1 {
            0..=191 => (usize::from(o1), r),
            192..=254 => (((usize::from(o1) - 192) << 8) + usize::from(*r.first()?) + 192, &r[1..]),
            255 => (u32::from_be_bytes(r.get(..4)?.try_into().ok()?) as usize, &r[4..]),
        };
        let p = r.get(..len)?;
        match p.split_first() {
            Some((t, d)) if t & 0x7f == 27 => flags = d.first().copied(),
            Some((t, d)) if t & 0x7f == 9 => expiry = Some(u32::from_be_bytes(d.get(..4)?.try_into().ok()?)),
            _ => {}
        }
        sub = &r[len..];
    }
    Some((kind, flags, expiry))
}

fn apply(k: &mut PublicKey, flags: Option<u8>, expiry: Option<u32>) {
    if let Some(f) = flags {
        k.can_certify = f & 0x01 != 0;
        k.can_sign = f & 0x02 != 0;
        k.can_encrypt_comms = f & 0x04 != 0;
        k.can_encrypt_storage = f & 0x08 != 0;
    }
    if expiry.is_some() {
        k.expires_after = expiry.filter(|e| *e != 0);
    }
}

/// The address in a user ID such as `Mona <mona@example.com>`, or a bare address, lowercased.
fn uid_email(uid: &[u8]) -> Option<Box<str>> {
    let s = std::str::from_utf8(uid).ok()?.trim();
    let a = match (s.rfind('<'), s.ends_with('>')) {
        (Some(i), true) => &s[i + 1..s.len() - 1],
        _ => s,
    };
    (a.contains('@') && !a.contains(char::is_whitespace)).then(|| a.to_ascii_lowercase().into())
}

/// An armored OpenPGP v4 public key: one primary key, then its user IDs, subkeys, and signatures. `None` for anything
/// else, which `POST /user/gpg_keys` answers 422.
pub fn parse(armored: &str) -> Option<GpgKey> {
    if armored.len() > MAX_ARMORED {
        return None;
    }
    let data = dearmor(armored)?;
    let ps = packets(&data)?;
    let mut it = ps.into_iter();
    let (tag, body) = it.next()?;
    if tag != 6 {
        return None;
    }
    let mut out = GpgKey { primary: key(6, body)?, emails: Vec::new(), subkeys: Vec::new() };
    for (tag, body) in it {
        match tag {
            13 => {
                if let Some(e) = uid_email(body)
                    && !out.emails.contains(&e)
                {
                    out.emails.push(e);
                }
            }
            14 => out.subkeys.push(key(14, body)?),
            2 => {
                let Some((kind, flags, expiry)) = signature(body) else { continue };
                match (kind, out.subkeys.last_mut()) {
                    (0x20, _) => out.primary.revoked = true,
                    (0x10..=0x13 | 0x1f, None) => apply(&mut out.primary, flags, expiry),
                    (0x18, Some(s)) => apply(s, flags, expiry),
                    (0x28, Some(s)) => s.revoked = true,
                    _ => {}
                }
            }
            // A trust packet, user attribute, or anything else a key block may carry.
            _ => {}
        }
    }
    Some(out)
}

pub(crate) fn encode_event(e: &mut Enc, ev: &GpgEvent) {
    match ev {
        GpgEvent::Added { key_id, name, armored } => {
            e.u8(0);
            e.u64(*key_id);
            e.str(name);
            e.str(armored);
        }
        GpgEvent::Removed { key_id } => {
            e.u8(1);
            e.u64(*key_id);
        }
    }
}

pub(crate) fn encode_op(e: &mut Enc, op: &GpgOp) {
    match op {
        GpgOp::Add { name, armored } => {
            e.u8(0);
            e.str(name);
            e.str(armored);
        }
        GpgOp::Remove { key_id } => {
            e.u8(1);
            e.u64(*key_id);
        }
    }
}
