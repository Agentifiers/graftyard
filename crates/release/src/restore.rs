//! The restore manifest (`design/DESIGN.md`, "Install operations", Whole-install restore, step 2;
//! `decisions/DECISIONS.md`, "`restore-manifest`"): what the customer signs, offline, for a whole-install restore's
//! rows. It names the restored install, the cutoff, and for each chain its index at the cutoff and the SHA-256 of that
//! row's stored bytes, which `graftyard restore plan` read from the vault. The edge feeds a chain's rows to its new
//! members only under a manifest the anchor's customer key signed for that install and the held restore genesis's
//! cutoff, and never past the chain's index; the importer's `prev` check ties every row below to the one it names.
//!
//! It also names the chains held read-only because a pack their rows name could not be copied (step 3,
//! `decisions/DECISIONS.md`, "`restore-packs`"): their voters refuse every write until a later manifest no longer holds
//! them, so the customer's signature decides which chains open.
//!
//! Stored form: `b"graftyard/restore-manifest/2"`, the install's ULID (16 bytes, big-endian), the cutoff (u64), a
//! count (u32), each chain as its text form (u16 length, UTF-8), index (u64) and SHA-256 (32 bytes), a count (u32) of
//! held chains and each as its text form, then the customer key's Ed25519 signature (64 bytes) over everything before
//! it.

use ed25519_dalek::{SigningKey, VerifyingKey};
use graftyard_types::{ChainId, Digest, Index, Timestamp, Ulid};

use crate::{InstallId, KeyId};

pub const MANIFEST_DOMAIN: &[u8] = b"graftyard/restore-manifest/2";
/// The most chains one manifest names [guess: an install's chain count, with room].
const CHAINS_MAX: usize = 4_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreManifest {
    pub install: InstallId,
    pub cutoff: Timestamp,
    /// Each restored chain's index at the cutoff and the SHA-256 of that row's stored bytes, in chain order.
    pub chains: Vec<(ChainId, Index, Digest)>,
    /// The chains whose voters refuse writes: a pack their rows name was not copied to two regions.
    pub held: Vec<ChainId>,
}

impl RestoreManifest {
    /// The bytes the signature covers.
    pub fn signed_bytes(&self) -> Vec<u8> {
        let mut out = MANIFEST_DOMAIN.to_vec();
        out.extend_from_slice(&self.install.0.0.to_be_bytes());
        out.extend_from_slice(&self.cutoff.0.to_be_bytes());
        out.extend_from_slice(&(self.chains.len() as u32).to_be_bytes());
        for (c, i, d) in &self.chains {
            let c = c.to_string();
            out.extend_from_slice(&(c.len() as u16).to_be_bytes());
            out.extend_from_slice(c.as_bytes());
            out.extend_from_slice(&i.0.to_be_bytes());
            out.extend_from_slice(&d.0);
        }
        out.extend_from_slice(&(self.held.len() as u32).to_be_bytes());
        for c in &self.held {
            let c = c.to_string();
            out.extend_from_slice(&(c.len() as u16).to_be_bytes());
            out.extend_from_slice(c.as_bytes());
        }
        out
    }

    /// The stored form, signed with the customer key's seed.
    pub fn sign(&self, seed: &[u8; 32]) -> Vec<u8> {
        let mut out = self.signed_bytes();
        let sig = ed25519_dalek::Signer::sign(&SigningKey::from_bytes(seed), &out);
        out.extend_from_slice(&sig.to_bytes());
        out
    }

    /// Decodes a stored manifest and checks its signature under `customer`. Strict: trailing bytes are refused.
    pub fn verify(bytes: &[u8], customer: &KeyId) -> Result<RestoreManifest, String> {
        let body = bytes.len().checked_sub(64).map(|n| &bytes[..n]).ok_or("shorter than a signature")?;
        let sig = ed25519_dalek::Signature::from_bytes(bytes[body.len()..].try_into().expect("64 bytes"));
        let vk = VerifyingKey::from_bytes(&customer.0).map_err(|_| "not an Ed25519 key")?;
        vk.verify_strict(body, &sig).map_err(|_| "the customer key's signature does not verify")?;
        let mut r = Cursor(body.strip_prefix(MANIFEST_DOMAIN).ok_or("not a graftyard/restore-manifest/2")?);
        let install = InstallId(Ulid(u128::from_be_bytes(r.take(16)?.try_into().expect("16"))));
        let cutoff = Timestamp(r.u64()?);
        let n = r.u32()? as usize;
        if n > CHAINS_MAX {
            return Err(format!("{n} chains"));
        }
        let mut chains = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let c = r.chain()?;
            let i = Index(r.u64()?);
            let d = Digest(r.take(32)?.try_into().expect("32"));
            chains.push((c, i, d));
        }
        let h = r.u32()? as usize;
        if h > n {
            return Err(format!("{h} held chains of {n}"));
        }
        let held = (0..h).map(|_| r.chain()).collect::<Result<Vec<_>, String>>()?;
        if !r.0.is_empty() {
            return Err("trailing bytes".into());
        }
        Ok(RestoreManifest { install, cutoff, chains, held })
    }

    /// The index and row hash the manifest names for `chain`.
    pub fn chain(&self, chain: ChainId) -> Option<(Index, Digest)> {
        self.chains.iter().find(|(c, ..)| *c == chain).map(|(_, i, d)| (*i, *d))
    }

    /// Whether `chain`'s voters refuse writes under this manifest.
    pub fn held(&self, chain: ChainId) -> bool {
        self.held.contains(&chain)
    }
}

/// The manifest's reader: each take fails on a short body.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (a, b) = self.0.split_at_checked(n).ok_or("truncated")?;
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("4")))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().expect("8")))
    }
    fn chain(&mut self) -> Result<ChainId, String> {
        let len = u16::from_be_bytes(self.take(2)?.try_into().expect("2")) as usize;
        std::str::from_utf8(self.take(len)?)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "a chain id that does not parse".into())
    }
}

#[cfg(test)]
mod tests {
    use graftyard_types::{AccountId, DbId, RepoId, TokenShard};

    use super::*;
    use crate::public_key;

    #[test]
    fn a_manifest_verifies_only_under_its_key_and_unaltered() {
        let m = RestoreManifest {
            install: InstallId(Ulid(7 << 80)),
            cutoff: Timestamp(1_800_000_000_000),
            chains: vec![
                (ChainId::Tokens(TokenShard(3)), Index(9), Digest([1; 32])),
                (ChainId::Repo(RepoId(DbId(42))), Index(120), Digest([2; 32])),
                (ChainId::Identity(AccountId(DbId(5))), Index(1), Digest([3; 32])),
            ],
            held: vec![ChainId::Repo(RepoId(DbId(42)))],
        };
        let b = m.sign(&[9; 32]);
        assert_eq!(RestoreManifest::verify(&b, &public_key(&[9; 32])), Ok(m.clone()));
        assert_eq!(m.chain(ChainId::Repo(RepoId(DbId(42)))), Some((Index(120), Digest([2; 32]))));
        assert!(m.held(ChainId::Repo(RepoId(DbId(42)))) && !m.held(ChainId::Tokens(TokenShard(3))));
        // The held list is signed: one with the hold dropped is another manifest, refused under the same signature.
        let open = RestoreManifest { held: Vec::new(), ..m.clone() };
        let mut swapped = open.signed_bytes();
        swapped.extend_from_slice(&b[b.len() - 64..]);
        assert!(RestoreManifest::verify(&swapped, &public_key(&[9; 32])).is_err(), "the hold is under the signature");
        assert!(RestoreManifest::verify(&b, &public_key(&[8; 32])).is_err(), "another key");
        // Every byte matters: a changed index, a dropped chain, or a trailing byte.
        for at in [MANIFEST_DOMAIN.len() + 3, b.len() / 2, b.len() - 65] {
            let mut x = b.clone();
            x[at] ^= 1;
            assert!(RestoreManifest::verify(&x, &public_key(&[9; 32])).is_err(), "byte {at}");
        }
        let mut longer = m.signed_bytes();
        longer.push(0);
        let sig = ed25519_dalek::Signer::sign(&SigningKey::from_bytes(&[9; 32]), &longer);
        longer.extend_from_slice(&sig.to_bytes());
        assert_eq!(RestoreManifest::verify(&longer, &public_key(&[9; 32])), Err("trailing bytes".into()));
    }
}
