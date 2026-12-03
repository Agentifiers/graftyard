//! An account's email rows on its `Identity` chain, format 0x14.5 (`build/BUILD-PLAN.md`, M7-WP9; `design/SHARED.md`,
//! "Identity and tokens": plaintext addresses and their verification state stay on the owner's `Identity` chain, in
//! the residency domain).
//!
//! - **Addresses.** Each address the account added, lowercased, and when it was verified. Only a verified address
//!   receives notification mail, posts a reply by email, or accepts an invitation (`Invitee::Email`, through the
//!   `Names` claim the edge commits after verification, `NamesOp::ClaimEmail` under `email_digest`).
//! - **Delivery.** Whether notifications go to the web `Inbox`, to email, or both (GHES's "Notification settings").
//! - **Codes.** Signup verification and password reset codes, by hash (`crate::code_hash` of the code the link
//!   carries), each single-use and lapsing at `expires` with no command, as a `Tokens` code does. The leader's
//!   `decide` and every follower's `verify` compare `expires` with the entry's time, so a lapsed code is refused on
//!   replay the same way. A reset spends its code and sets the password in one entry.

use std::collections::BTreeMap;

use graftyard_raft::Enc;
use graftyard_types::{Digest, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::enc;
use crate::gpg::GpgRows;
pub use crate::identity::Secret;

/// How long a signup verification link lasts [guess: GitHub's lasts a day].
pub const VERIFY_TTL_MS: u64 = 24 * 3_600_000;
/// How long a password reset link lasts [guess: GitHub's lasts three hours; one hour is the common floor].
pub const RESET_TTL_MS: u64 = 3_600_000;
/// An account keeps at most this many addresses [guess].
pub const MAX_ADDRESSES: usize = 10;
/// At most this many unspent codes at once, so a caller cannot grow the fold without bound [guess].
pub const MAX_CODES: usize = 8;

/// An address as the account stores it: trimmed and lowercased, `local@domain`, at most 254 bytes (RFC 5321).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Address(Box<str>);

impl Address {
    pub fn parse(s: &str) -> Option<Address> {
        let s = s.trim().to_ascii_lowercase();
        let (local, domain) = s.rsplit_once('@')?;
        let ok = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_graphic() && !b"<>()[],;:\\\"@".contains(&b));
        (s.len() <= 254 && local.len() <= 64 && ok(local) && ok(domain) && domain.contains('.'))
            .then(|| Address(s.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The `Names` key of a verified address (`NameKey::Email`), which `Invitee::Email` names: the address itself never
/// leaves the residency domain.
pub fn email_digest(a: &Address) -> Digest {
    Digest(Sha256::new().chain_update(b"graftyard/names/email/").chain_update(a.0.as_bytes()).finalize().into())
}

/// Where notifications go (GHES's web and email notification settings).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delivery {
    #[default]
    Web,
    Email,
    Both,
}

impl Delivery {
    pub fn email(self) -> bool {
        matches!(self, Delivery::Email | Delivery::Both)
    }
    pub fn web(self) -> bool {
        matches!(self, Delivery::Web | Delivery::Both)
    }
}

/// What a code is for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeFor {
    /// Verifies this address of the account.
    Verify(Address),
    /// Resets the account's password.
    Reset,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailCode {
    pub code: CodeFor,
    pub expires: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressRow {
    /// When the address was verified, by the entry that spent its code.
    pub verified: Option<Timestamp>,
}

/// Format 0x14.5's event, `IdentityEvent::Email`. Wire tags: add variants at the end only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmailEvent {
    Added(Address),
    Removed(Address),
    CodeIssued {
        hash: [u8; 32],
        code: EmailCode,
    },
    /// The code is spent; a `Verify` code also verifies its address.
    CodeUsed {
        hash: [u8; 32],
    },
    Delivery(Delivery),
}

/// Format 0x14.5's rows, a trailing part after `McpRows`, so a fold with no address keeps 0x14.4's bytes. Then
/// 0x14.6's `GpgRows` as a trailing part of its own, so a fold with no GPG key keeps 0x14.5's bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmailRows {
    pub addresses: BTreeMap<Address, AddressRow>,
    pub delivery: Delivery,
    /// Unspent codes by hash, including lapsed ones until an entry's time drops them.
    pub codes: BTreeMap<[u8; 32], EmailCode>,
    pub more: GpgRows,
}

crate::compat::tail_serde!(EmailRows {
    addresses: BTreeMap<Address, AddressRow>,
    delivery: Delivery,
    codes: BTreeMap<[u8; 32], EmailCode>,
} more: GpgRows);

impl EmailRows {
    pub fn verified(&self) -> impl Iterator<Item = &Address> {
        self.addresses.iter().filter(|(_, r)| r.verified.is_some()).map(|(a, _)| a)
    }

    pub fn is_verified(&self, a: &Address) -> bool {
        self.addresses.get(a).is_some_and(|r| r.verified.is_some())
    }

    /// A live code at `now`.
    pub fn code(&self, hash: &[u8; 32], now: Timestamp) -> Option<&EmailCode> {
        self.codes.get(hash).filter(|c| c.expires > now)
    }

    pub(crate) fn write(&mut self, ev: &EmailEvent, at: Timestamp) {
        match ev {
            EmailEvent::Added(a) => {
                self.addresses.entry(a.clone()).or_insert(AddressRow { verified: None });
            }
            EmailEvent::Removed(a) => {
                self.addresses.remove(a);
                self.codes.retain(|_, c| c.code != CodeFor::Verify(a.clone()));
            }
            EmailEvent::CodeIssued { hash, code } => {
                if at.0 > 0 {
                    self.codes.retain(|_, c| c.expires > at);
                }
                self.codes.insert(*hash, code.clone());
            }
            EmailEvent::CodeUsed { hash } => {
                if let Some(EmailCode { code: CodeFor::Verify(a), .. }) = self.codes.remove(hash)
                    && let Some(r) = self.addresses.get_mut(&a)
                {
                    r.verified.get_or_insert(at);
                }
            }
            EmailEvent::Delivery(d) => self.delivery = *d,
        }
    }

    /// A follower's check of one event against the rows and the entry's time: a code spent must be live, and an
    /// address verified must be the account's.
    pub(crate) fn check(&self, ev: &EmailEvent, at: Timestamp) -> Result<(), Box<str>> {
        match ev {
            EmailEvent::CodeUsed { hash } => match self.code(hash, at) {
                None => Err("a code spent that is not live".into()),
                Some(EmailCode { code: CodeFor::Verify(a), .. }) if !self.addresses.contains_key(a) => {
                    Err("a code verifying an address the account does not have".into())
                }
                Some(_) => Ok(()),
            },
            EmailEvent::CodeIssued { code: EmailCode { code: CodeFor::Verify(a), .. }, .. }
                if !self.addresses.contains_key(a) =>
            {
                Err("a verify code for an address the account does not have".into())
            }
            _ => Ok(()),
        }
    }
}

/// Format 0x14.5's ops, `IdentityOp`'s trailing variants. Who may send each is in `crate::identity`'s `decide`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmailOp {
    /// Adds an unverified address: the account itself, or the operator at signup.
    Add(Address),
    /// The account itself.
    Remove(Address),
    /// The operator (the edge, before it sends the link): a code by its hash. A verify code needs the address on the
    /// account and unverified.
    Issue { hash: [u8; 32], code: EmailCode },
    /// The operator, when the link is opened: spends a live code. A reset carries the new password's hash, set in the
    /// same entry, so a reset link sets one password once.
    Use { hash: [u8; 32], password: Option<Secret<Box<str>>> },
    /// The account itself.
    SetDelivery(Delivery),
    /// The operator, for a one-click unsubscribe (RFC 8058) whose signed link the edge checked: the account's thread
    /// subscription is set off, as `SetRecord(Subscription { subscribed: false })` would set it.
    Unsubscribe(crate::identity::ThreadId),
}

pub(crate) fn encode_event(e: &mut Enc, ev: &EmailEvent) {
    match ev {
        EmailEvent::Added(a) => {
            e.u8(0);
            e.str(a.as_str());
        }
        EmailEvent::Removed(a) => {
            e.u8(1);
            e.str(a.as_str());
        }
        EmailEvent::CodeIssued { hash, code } => {
            e.u8(2);
            e.0.extend_from_slice(hash);
            encode_code(e, code);
        }
        EmailEvent::CodeUsed { hash } => {
            e.u8(3);
            e.0.extend_from_slice(hash);
        }
        EmailEvent::Delivery(d) => {
            e.u8(4);
            e.u8(*d as u8);
        }
    }
}

pub(crate) fn encode_op(e: &mut Enc, op: &EmailOp) {
    match op {
        EmailOp::Add(a) => {
            e.u8(0);
            e.str(a.as_str());
        }
        EmailOp::Remove(a) => {
            e.u8(1);
            e.str(a.as_str());
        }
        EmailOp::Issue { hash, code } => {
            e.u8(2);
            e.0.extend_from_slice(hash);
            encode_code(e, code);
        }
        EmailOp::Use { hash, password } => {
            e.u8(3);
            e.0.extend_from_slice(hash);
            e.option(password.as_ref(), |e, p| e.str(&p.0));
        }
        EmailOp::SetDelivery(d) => {
            e.u8(4);
            e.u8(*d as u8);
        }
        EmailOp::Unsubscribe(t) => {
            e.u8(5);
            enc::repo(e, t.repo);
            e.u32(t.number);
        }
    }
}

fn encode_code(e: &mut Enc, c: &EmailCode) {
    match &c.code {
        CodeFor::Verify(a) => {
            e.u8(0);
            e.str(a.as_str());
        }
        CodeFor::Reset => e.u8(1),
    }
    enc::at(e, c.expires);
}
