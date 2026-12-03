//! Second factors on an account's `Identity` chain, format 0x14.7 (`build/BUILD-PLAN.md`, M7-WP10; `design/SHARED.md`,
//! "Identity and tokens": "Sign-in checks the password hash and second factor in the `Identity` fold").
//!
//! - **Factors.** A TOTP seed (RFC 6238, SHA-1, 30 s, 6 digits, as every authenticator app reads an `otpauth://`
//!   URI), a WebAuthn credential's P-256 public key, and the recovery codes, each by its id. TOTP seeds and WebAuthn
//!   public keys are verifiers the edge checks; `decide` sees only that the factor exists, except where replay
//!   matters: a TOTP step and a WebAuthn signature counter only move forward, and a recovery code is spent once.
//! - **Spends.** `UseFactor` is the sign-in's own entry: the edge verified the code or the assertion, and the leader
//!   refuses a step or counter at or behind the last one and a recovery code already spent, then starts the session in
//!   the same entry. So a code that signed in once never signs in again, on the leader and on every follower's
//!   `verify` alike.
//! - **Holds.** An org whose policy requires two factors and whose admins this account is one of: the account may not
//!   remove its last factor while it is that org's only admin. The leader reads each held org's `Authz` fold as a
//!   dependency, so a hold whose org dropped the requirement, or gained a second admin, no longer binds.
//!
//! The rows are a trailing part after 0x14.5's email rows, written only by 0x14.7's events, so a fold with no factor
//! keeps the earlier bytes.

use std::collections::{BTreeMap, BTreeSet};

use graftyard_raft::Enc;
use graftyard_types::{AccountId, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::enc;
use crate::identity::Secret;

/// Recovery codes a set holds, as GitHub issues them.
pub const RECOVERY_CODES: usize = 16;
/// WebAuthn keys an account keeps at most [guess: GitHub caps security keys per account at a small number].
pub const MAX_KEYS: usize = 10;
/// The TOTP time step, in seconds (RFC 6238's default, which every authenticator app uses).
pub const TOTP_STEP_SECS: u64 = 30;
/// Steps either side of now a TOTP code is accepted in, for clock drift [guess: GitHub accepts one step either side].
pub const TOTP_SKEW_STEPS: u64 = 1;
/// A half-signed-in attempt (password checked, factor not yet) lives this long [guess: GitHub's 2FA page lasts about
/// five minutes].
pub const ATTEMPT_TTL_MS: u64 = 5 * 60_000;

/// What a factor is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactorKind {
    /// A TOTP seed: the 20 random bytes the `otpauth://` URI carries in base32.
    Totp { seed: Secret<Box<[u8]>> },
    /// A WebAuthn credential: its id, and its COSE P-256 public key as an uncompressed SEC1 point (65 bytes).
    WebAuthn { credential: Box<[u8]>, public: Box<[u8]>, name: Box<str> },
    /// A set of recovery codes, each the SHA-256 of the code text (`recovery_hash`).
    Recovery { codes: Box<[[u8; 32]]> },
}

impl FactorKind {
    fn tag(&self) -> u8 {
        match self {
            FactorKind::Totp { .. } => 0,
            FactorKind::WebAuthn { .. } => 1,
            FactorKind::Recovery { .. } => 2,
        }
    }
}

/// What a sign-in's `UseFactor` spends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Spend {
    /// The TOTP time step the code matched.
    Step(u64),
    /// The authenticator's signature counter in the assertion. A key that keeps no counter sends 0 every time, which
    /// WebAuthn allows (Level 3, §6.1.1), so 0 never refuses.
    Counter(u32),
    /// The recovery code, by its hash.
    Recovery([u8; 32]),
}

/// One factor as the fold keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactorRow {
    pub kind: FactorKind,
    pub added: Timestamp,
    /// The last TOTP step or WebAuthn counter spent.
    pub last: u64,
    /// The recovery codes spent, by hash.
    pub spent: BTreeSet<[u8; 32]>,
}

impl FactorRow {
    /// Whether this factor can still sign in: a recovery set with no unspent code cannot.
    pub fn usable(&self) -> bool {
        match &self.kind {
            FactorKind::Recovery { codes } => codes.iter().any(|c| !self.spent.contains(c)),
            _ => true,
        }
    }
}

/// Format 0x14.7's events, `IdentityEvent::Factor`. Wire tags: add variants at the end only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactorEvent {
    Added {
        id: u32,
        kind: FactorKind,
    },
    Removed {
        id: u32,
    },
    Spent {
        id: u32,
        spend: Spend,
    },
    /// A hold for an org that requires two factors, which this account administers.
    Held {
        org: AccountId,
    },
    Released {
        org: AccountId,
    },
    /// A sign-in whose password checked and whose second factor is owed: the SHA-256 of the attempt's secret, which
    /// only the browser holds, and when it started. The edge refuses one older than `ATTEMPT_TTL_MS`; `UseFactor`
    /// spends it, so one attempt starts one session.
    Attempt {
        hash: [u8; 32],
        started: Timestamp,
    },
    AttemptUsed {
        hash: [u8; 32],
    },
    /// A wrong code or assertion on the attempt: the `MAX_FAILURES`th drops it, so a stolen password buys a handful
    /// of guesses at the second factor, not a million.
    AttemptFailed {
        hash: [u8; 32],
    },
}

/// Wrong second factors one attempt takes before it is dropped [guess: GitHub locks the 2FA page after a few].
pub const MAX_FAILURES: u8 = 5;

/// Pending attempts an account keeps at most; a new one past this drops the oldest [guess].
pub const MAX_ATTEMPTS: usize = 8;

/// Format 0x14.7's rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactorRows {
    pub factors: BTreeMap<u32, FactorRow>,
    pub holds: BTreeSet<AccountId>,
    /// Each pending attempt's start and wrong factors so far.
    pub attempts: BTreeMap<[u8; 32], (Timestamp, u8)>,
}

impl FactorRows {
    /// Whether the account has a second factor: a TOTP seed or a WebAuthn key. A recovery set alone is not one, as
    /// on GitHub, where recovery codes come with the first factor and stay only while one is configured.
    pub fn enabled(&self) -> bool {
        self.factors.values().any(|r| !matches!(r.kind, FactorKind::Recovery { .. }))
    }

    pub fn totp(&self) -> Option<(u32, &FactorRow)> {
        self.factors.iter().find(|(_, r)| matches!(r.kind, FactorKind::Totp { .. })).map(|(i, r)| (*i, r))
    }

    pub fn recovery(&self) -> Option<(u32, &FactorRow)> {
        self.factors.iter().find(|(_, r)| matches!(r.kind, FactorKind::Recovery { .. })).map(|(i, r)| (*i, r))
    }

    /// The WebAuthn key with this credential id.
    pub fn key(&self, credential: &[u8]) -> Option<(u32, &FactorRow)> {
        self.factors
            .iter()
            .find(|(_, r)| matches!(&r.kind, FactorKind::WebAuthn { credential: c, .. } if **c == *credential))
            .map(|(i, r)| (*i, r))
    }

    pub fn next_id(&self) -> u32 {
        self.factors.keys().next_back().map_or(1, |i| i + 1)
    }

    pub(crate) fn write(&mut self, ev: &FactorEvent, at: Timestamp) {
        match ev {
            FactorEvent::Added { id, kind } => {
                let row = FactorRow { kind: kind.clone(), added: at, last: 0, spent: BTreeSet::new() };
                self.factors.insert(*id, row);
            }
            FactorEvent::Removed { id } => {
                self.factors.remove(id);
            }
            FactorEvent::Spent { id, spend } => {
                if let Some(r) = self.factors.get_mut(id) {
                    match spend {
                        Spend::Step(s) => r.last = *s,
                        Spend::Counter(c) => r.last = u64::from(*c),
                        Spend::Recovery(h) => {
                            r.spent.insert(*h);
                        }
                    }
                }
            }
            FactorEvent::Held { org } => {
                self.holds.insert(*org);
            }
            FactorEvent::Released { org } => {
                self.holds.remove(org);
            }
            FactorEvent::Attempt { hash, started } => {
                if self.attempts.len() >= MAX_ATTEMPTS
                    && let Some(old) = self.attempts.iter().min_by_key(|(h, (t, _))| (*t, **h)).map(|(h, _)| *h)
                {
                    self.attempts.remove(&old);
                }
                self.attempts.insert(*hash, (*started, 0));
            }
            FactorEvent::AttemptUsed { hash } => {
                self.attempts.remove(hash);
            }
            FactorEvent::AttemptFailed { hash } => {
                if let Some((_, n)) = self.attempts.get_mut(hash) {
                    *n += 1;
                    if *n >= MAX_FAILURES {
                        self.attempts.remove(hash);
                    }
                }
            }
        }
    }

    /// What a typed code proves on these rows at `now_ms`: the TOTP step it matches after the last one spent, or the
    /// unspent recovery code it is. `None` for neither, which the edge counts as a wrong code.
    pub fn spend_of_code(&self, code: &str, now_ms: u64) -> Option<(u32, Spend)> {
        if let Some((id, r)) = self.totp()
            && let FactorKind::Totp { seed } = &r.kind
            && let Some(s) = totp_step(&seed.0, code, now_ms, r.last)
        {
            return Some((id, Spend::Step(s)));
        }
        let (id, _) = self.recovery()?;
        let spend = Spend::Recovery(recovery_hash(code));
        self.refuse_spend(id, &spend).is_none().then_some((id, spend))
    }

    /// Why a spend may not apply on these rows, or `None`: the same rule `decide` uses, which every follower's
    /// `verify` runs again, so a replayed code is refused on replay too.
    pub fn refuse_spend(&self, id: u32, spend: &Spend) -> Option<&'static str> {
        let Some(r) = self.factors.get(&id) else { return Some("no such factor") };
        match (&r.kind, spend) {
            (FactorKind::Totp { .. }, Spend::Step(s)) if *s <= r.last => Some("a TOTP step at or behind the last"),
            (FactorKind::Totp { .. }, Spend::Step(_)) => None,
            // A counter of 0 is a key that keeps none: it never refuses, and it never moves `last`.
            (FactorKind::WebAuthn { .. }, Spend::Counter(0)) if r.last == 0 => None,
            (FactorKind::WebAuthn { .. }, Spend::Counter(c)) if u64::from(*c) <= r.last => {
                Some("a WebAuthn counter at or behind the last")
            }
            (FactorKind::WebAuthn { .. }, Spend::Counter(_)) => None,
            (FactorKind::Recovery { codes }, Spend::Recovery(h)) if !codes.contains(h) => Some("not a code of the set"),
            (FactorKind::Recovery { .. }, Spend::Recovery(h)) if r.spent.contains(h) => Some("a spent recovery code"),
            (FactorKind::Recovery { .. }, Spend::Recovery(_)) => None,
            _ => Some("a spend of another kind of factor"),
        }
    }
}

/// The hash a recovery code is kept by: the code's text, lowercased and without its dash.
pub fn recovery_hash(code: &str) -> [u8; 32] {
    let norm: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect();
    Sha256::new().chain_update(b"graftyard/recovery/").chain_update(norm.as_bytes()).finalize().into()
}

/// A recovery code's text from 6 random bytes: 10 lowercase hex digits as `xxxxx-xxxxx`, GitHub's shape.
pub fn recovery_text(bytes: [u8; 5]) -> String {
    let h: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}", &h[..5], &h[5..])
}

// ---- TOTP (RFC 6238 over RFC 4226), SHA-1 ----

fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    // RFC 3174. Only TOTP uses it, as authenticator apps require.
    let mut msg: Vec<u8> = parts.concat();
    let bits = (msg.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().expect("4"));
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

fn hmac_sha1(key: &[u8], body: &[u8]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&sha1(&[key]));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let inner = sha1(&[&k.map(|x| x ^ 0x36), body]);
    sha1(&[&k.map(|x| x ^ 0x5c), &inner])
}

/// RFC 4226's HOTP value at `counter`, as 6 digits.
pub fn hotp(seed: &[u8], counter: u64) -> u32 {
    let mac = hmac_sha1(seed, &counter.to_be_bytes());
    let off = (mac[19] & 0x0f) as usize;
    let bin = u32::from_be_bytes(mac[off..off + 4].try_into().expect("4")) & 0x7fff_ffff;
    bin % 1_000_000
}

/// The TOTP step `code` matches at `now_ms`, within `TOTP_SKEW_STEPS` either side, or `None`. Only a step after
/// `last` counts, so a code is accepted once.
pub fn totp_step(seed: &[u8], code: &str, now_ms: u64, last: u64) -> Option<u64> {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let want: u32 = code.parse().ok()?;
    let now = now_ms / 1000 / TOTP_STEP_SECS;
    let mut hit = None;
    for s in now.saturating_sub(TOTP_SKEW_STEPS)..=now + TOTP_SKEW_STEPS {
        // Every step is computed, so the time taken does not say which step matched.
        if hotp(seed, s) == want && s > last {
            hit = hit.or(Some(s));
        }
    }
    hit
}

/// RFC 4648 base32 without padding, as `otpauth://` URIs carry a seed.
pub fn base32(b: &[u8]) -> String {
    const A: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &x in b {
        buf = (buf << 8) | u32::from(x);
        bits += 8;
        while bits >= 5 {
            out.push(A[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(A[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn unbase32(s: &str) -> Option<Vec<u8>> {
    let (mut buf, mut bits, mut out) = (0u32, 0u32, Vec::new());
    for c in s.bytes().filter(|c| *c != b' ' && *c != b'=') {
        let v = match c.to_ascii_uppercase() {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        buf = (buf << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

// ---- canonical encodings ----

pub(crate) fn factor_event(e: &mut Enc, ev: &FactorEvent) {
    match ev {
        FactorEvent::Added { id, kind } => {
            e.u8(0);
            e.u32(*id);
            factor_kind(e, kind);
        }
        FactorEvent::Removed { id } => {
            e.u8(1);
            e.u32(*id);
        }
        FactorEvent::Spent { id, spend } => {
            e.u8(2);
            e.u32(*id);
            spend_enc(e, spend);
        }
        FactorEvent::Held { org } => {
            e.u8(3);
            enc::account(e, *org);
        }
        FactorEvent::Released { org } => {
            e.u8(4);
            enc::account(e, *org);
        }
        FactorEvent::Attempt { hash, started } => {
            e.u8(5);
            e.0.extend_from_slice(hash);
            enc::at(e, *started);
        }
        FactorEvent::AttemptUsed { hash } => {
            e.u8(6);
            e.0.extend_from_slice(hash);
        }
        FactorEvent::AttemptFailed { hash } => {
            e.u8(7);
            e.0.extend_from_slice(hash);
        }
    }
}

pub(crate) fn factor_kind(e: &mut Enc, k: &FactorKind) {
    e.u8(k.tag());
    match k {
        FactorKind::Totp { seed } => e.bytes(&seed.0),
        FactorKind::WebAuthn { credential, public, name } => {
            e.bytes(credential);
            e.bytes(public);
            e.str(name);
        }
        FactorKind::Recovery { codes } => {
            e.count(codes.len());
            for c in codes.iter() {
                e.0.extend_from_slice(c);
            }
        }
    }
}

pub(crate) fn spend_enc(e: &mut Enc, s: &Spend) {
    match s {
        Spend::Step(x) => {
            e.u8(0);
            e.u64(*x);
        }
        Spend::Counter(c) => {
            e.u8(1);
            e.u32(*c);
        }
        Spend::Recovery(h) => {
            e.u8(2);
            e.0.extend_from_slice(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238's SHA-1 vectors (Appendix B), which use 8 digits; the last 6 of each are what a 6-digit code reads.
    #[test]
    fn totp_matches_rfc_6238() {
        let seed = b"12345678901234567890";
        for (t, want) in [(59u64, 94287082u32), (1111111109, 7081804), (1111111111, 14050471), (1234567890, 89005924)] {
            assert_eq!(hotp(seed, t / 30), want % 1_000_000, "t={t}");
        }
        // RFC 4226's HOTP vectors 0 and 9.
        assert_eq!(hotp(seed, 0), 755224);
        assert_eq!(hotp(seed, 9), 520489);
    }

    #[test]
    fn a_code_counts_once_and_only_near_now() {
        let seed = b"12345678901234567890";
        let now = 1_111_111_109_000;
        let code = format!("{:06}", hotp(seed, now / 30_000));
        let step = totp_step(seed, &code, now, 0).unwrap();
        assert_eq!(totp_step(seed, &code, now, step), None, "the same step again");
        assert_eq!(totp_step(seed, &code, now + 90_000, 0), None, "three steps later");
        assert!(totp_step(seed, &code, now + 30_000, 0).is_some(), "one step of drift");
        assert_eq!(totp_step(seed, "12345", now, 0), None);
    }

    #[test]
    fn base32_round_trips_and_matches_rfc_4648() {
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(unbase32("MZXW6YTBOI").unwrap(), b"foobar");
        let seed = [7u8; 20];
        assert_eq!(unbase32(&base32(&seed)).unwrap(), seed);
    }

    #[test]
    fn recovery_codes_ignore_case_and_dash() {
        assert_eq!(recovery_hash("ab12c-de34f"), recovery_hash("AB12CDE34F"));
        assert_ne!(recovery_hash("ab12c-de34f"), recovery_hash("ab12c-de340"));
        assert_eq!(recovery_text([0xab, 0x12, 0xcd, 0xe3, 0x4f]), "ab12c-de34f");
    }

    /// A typed code is the TOTP step it matches, or an unspent recovery code; a spent one or a stale step is neither.
    #[test]
    fn a_typed_code_is_a_step_or_a_recovery_code() {
        let seed = b"12345678901234567890";
        let now = 1_111_111_109_000;
        let mut rows = FactorRows::default();
        rows.write(
            &FactorEvent::Added { id: 1, kind: FactorKind::Totp { seed: seed.to_vec().into_boxed_slice().into() } },
            Timestamp(0),
        );
        let codes: Box<[[u8; 32]]> = vec![recovery_hash("aaaaa-11111"), recovery_hash("bbbbb-22222")].into();
        rows.write(&FactorEvent::Added { id: 2, kind: FactorKind::Recovery { codes } }, Timestamp(0));
        let totp = format!("{:06}", hotp(seed, now / 30_000));
        let (id, spend) = rows.spend_of_code(&totp, now).unwrap();
        assert_eq!((id, spend), (1, Spend::Step(now / 30_000)));
        rows.write(&FactorEvent::Spent { id, spend }, Timestamp(0));
        assert_eq!(rows.spend_of_code(&totp, now), None, "the same step again");
        assert_eq!(rows.spend_of_code("BBBBB22222", now), Some((2, Spend::Recovery(recovery_hash("bbbbb-22222")))));
        rows.write(&FactorEvent::Spent { id: 2, spend: Spend::Recovery(recovery_hash("bbbbb-22222")) }, Timestamp(0));
        assert_eq!(rows.spend_of_code("bbbbb-22222", now), None, "a spent recovery code");
        assert_eq!(rows.spend_of_code("ccccc-33333", now), None);
    }
}
