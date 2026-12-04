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
//! And it names, for each chain with any, the digest of the revocation-class commands step 4 re-applies on it after
//! its rows (`reapply_digest`; `decisions/DECISIONS.md`, "`restore-reapply`"), so the edge commits only the commands the
//! customer signed for.
//!
//! And, for a chain posted in several pages (`decisions/DECISIONS.md`, "`restore-pages`"), the index of its last config
//! row and the index and SHA-256 of each page's last row below the chain's own, so a voter takes each page only when
//! it ends in a row the customer signed, as it takes a whole chain, and every page joins the same voters: each carries
//! entry 1 and that config row, both signed page ends.
//!
//! Stored form: `b"graftyard/restore-manifest/4"`, the install's ULID (16 bytes, big-endian), the cutoff (u64), a
//! count (u32), each chain as its text form (u16 length, UTF-8), index (u64) and SHA-256 (32 bytes), a count (u32) of
//! held chains and each as its text form, a count (u32) of chains with commands to re-apply and each as its text form
//! and the commands' digest (32 bytes), a count (u32) of paged chains and each as its text form, its last config row's
//! index (u64), a count (u32) of its page ends and each as index (u64) and SHA-256 (32 bytes), then the customer key's
//! Ed25519 signature (64 bytes) over everything before it.

use ed25519_dalek::{SigningKey, VerifyingKey};
use graftyard_types::{ChainId, Digest, Index, Timestamp, Ulid};

use crate::{InstallId, KeyId};

pub const MANIFEST_DOMAIN: &[u8] = b"graftyard/restore-manifest/4";
/// The domain of the statement that opens writes (step 5): the customer signs it once every chain answered at its index.
pub const OPEN_DOMAIN: &[u8] = b"graftyard/restore-open/1";
/// The domain of a chain's re-apply digest.
pub const REAPPLY_DOMAIN: &[u8] = b"graftyard/restore-reapply/1";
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
    /// Each chain with revocation-class commands to re-apply after its rows, and their `reapply_digest`.
    pub reapply: Vec<(ChainId, Digest)>,
    /// Each chain posted in more than one page. A chain posted whole is not listed.
    pub pages: Vec<(ChainId, Pages)>,
}

/// A paged chain's signed rows below its index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pages {
    /// The chain's last config row at the cutoff, whose voters every page joins: 1, one of `ends`, or the chain's index.
    pub config: Index,
    /// The index and row SHA-256 of every page's last row below the chain's index, ascending: 1 and `config` among them.
    pub ends: Vec<(Index, Digest)>,
}

/// The request id of a chain's `k`th re-apply command: the cutoff's time, then 80 bits of its commands' digest and `k`,
/// so a rerun of the same commands joins each one's committed row instead of committing it again.
pub fn reapply_rid(cutoff: Timestamp, digest: &Digest, k: usize) -> Ulid {
    use sha2::Digest as _;
    let h =
        sha2::Sha256::new().chain_update(REAPPLY_DOMAIN).chain_update(digest.0).chain_update((k as u64).to_be_bytes());
    Ulid::new(cutoff, h.finalize()[..10].try_into().expect("10 bytes"))
}

/// The bytes the open statement signs: the install, the cutoff, and the SHA-256 of the signed manifest it opens, so it
/// opens only the chains that took their rows under that manifest.
pub fn open_bytes(install: InstallId, cutoff: Timestamp, manifest: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    let mut out = OPEN_DOMAIN.to_vec();
    out.extend_from_slice(&install.0.0.to_be_bytes());
    out.extend_from_slice(&cutoff.0.to_be_bytes());
    out.extend_from_slice(&sha2::Sha256::digest(manifest));
    out
}

/// The open statement's signature under the customer key's seed.
pub fn sign_open(seed: &[u8; 32], install: InstallId, cutoff: Timestamp, manifest: &[u8]) -> Vec<u8> {
    ed25519_dalek::Signer::sign(&SigningKey::from_bytes(seed), &open_bytes(install, cutoff, manifest))
        .to_bytes()
        .to_vec()
}

/// Checks an open statement's signature under `customer` for this install, cutoff and signed manifest.
pub fn verify_open(
    sig: &[u8],
    customer: &KeyId,
    install: InstallId,
    cutoff: Timestamp,
    manifest: &[u8],
) -> Result<(), String> {
    let sig = ed25519_dalek::Signature::from_bytes(sig.try_into().map_err(|_| "not a 64-byte signature")?);
    let vk = VerifyingKey::from_bytes(&customer.0).map_err(|_| "not an Ed25519 key")?;
    vk.verify_strict(&open_bytes(install, cutoff, manifest), &sig)
        .map_err(|_| "the customer key's open statement does not verify for this manifest".into())
}

/// The digest the manifest signs over one chain's re-apply commands, each its stored bytes, in commit order.
pub fn reapply_digest(cmds: &[Vec<u8>]) -> Digest {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(REAPPLY_DOMAIN);
    h.update((cmds.len() as u32).to_be_bytes());
    for c in cmds {
        h.update((c.len() as u32).to_be_bytes());
        h.update(c);
    }
    Digest(h.finalize().into())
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
        out.extend_from_slice(&(self.reapply.len() as u32).to_be_bytes());
        for (c, d) in &self.reapply {
            let c = c.to_string();
            out.extend_from_slice(&(c.len() as u16).to_be_bytes());
            out.extend_from_slice(c.as_bytes());
            out.extend_from_slice(&d.0);
        }
        out.extend_from_slice(&(self.pages.len() as u32).to_be_bytes());
        for (c, p) in &self.pages {
            let c = c.to_string();
            out.extend_from_slice(&(c.len() as u16).to_be_bytes());
            out.extend_from_slice(c.as_bytes());
            out.extend_from_slice(&p.config.0.to_be_bytes());
            out.extend_from_slice(&(p.ends.len() as u32).to_be_bytes());
            for (i, d) in &p.ends {
                out.extend_from_slice(&i.0.to_be_bytes());
                out.extend_from_slice(&d.0);
            }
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
        let mut r = Cursor(body.strip_prefix(MANIFEST_DOMAIN).ok_or("not a graftyard/restore-manifest/4")?);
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
        let k = r.u32()? as usize;
        if k > n {
            return Err(format!("{k} chains to re-apply on of {n}"));
        }
        let mut reapply = Vec::with_capacity(k.min(1024));
        for _ in 0..k {
            let c = r.chain()?;
            reapply.push((c, Digest(r.take(32)?.try_into().expect("32"))));
        }
        let p = r.u32()? as usize;
        if p > n {
            return Err(format!("{p} paged chains of {n}"));
        }
        let mut pages = Vec::with_capacity(p.min(1024));
        for _ in 0..p {
            let c = r.chain()?;
            let config = Index(r.u64()?);
            let e = r.u32()? as usize;
            // Each page end takes 40 bytes, so a count past what is left is refused before anything is allocated.
            if e > r.0.len() / 40 {
                return Err(format!("{e} page ends for {c}"));
            }
            let ends = (0..e)
                .map(|_| Ok((Index(r.u64()?), Digest(r.take(32)?.try_into().expect("32")))))
                .collect::<Result<Vec<_>, String>>()?;
            pages.push((c, Pages { config, ends }));
        }
        if !r.0.is_empty() {
            return Err("trailing bytes".into());
        }
        Ok(RestoreManifest { install, cutoff, chains, held, reapply, pages })
    }

    /// The index and row hash the manifest names for `chain`.
    pub fn chain(&self, chain: ChainId) -> Option<(Index, Digest)> {
        self.chains.iter().find(|(c, ..)| *c == chain).map(|(_, i, d)| (*i, *d))
    }

    /// The row SHA-256 the manifest names for `chain` at `index` when a page may end there: the chain's own index, or one
    /// of its signed page ends.
    pub fn page_end(&self, chain: ChainId, index: Index) -> Option<Digest> {
        let (last, d) = self.chain(chain)?;
        if index == last {
            return Some(d);
        }
        let p = self.pages.iter().find(|(c, _)| *c == chain).map(|(_, p)| p)?;
        p.ends.iter().find(|(i, _)| *i == index).map(|(_, d)| *d)
    }

    /// The rows a voter of `chain` joins from for a page of `rows` from index `from` (`graftyard_raft::import::
    /// restore_voters` reads entry 1 and the last config among them). A chain posted whole joins from its rows, which
    /// start at entry 1, with no `head`. A paged chain's every page carries `head`: entry 1 and, when it is another
    /// row, its last config row at `Pages::config`, each the row the manifest signed there, so every page joins the
    /// same voters.
    pub fn join_rows<'r>(
        &self,
        chain: ChainId,
        from: u64,
        rows: &'r [Vec<u8>],
        head: &'r [Vec<u8>],
    ) -> Result<Vec<&'r [u8]>, String> {
        use sha2::Digest as _;
        let Some((_, p)) = self.pages.iter().find(|(c, _)| *c == chain) else {
            return if from == 1 && head.is_empty() {
                Ok(rows.iter().map(Vec::as_slice).collect())
            } else {
                Err(format!("{chain} is not paged under this manifest: post it whole from entry 1"))
            };
        };
        let at: Vec<u64> = if p.config == Index(1) { vec![1] } else { vec![1, p.config.0] };
        if head.len() != at.len() {
            return Err(format!("{chain}'s head is not entry 1 and its config row {}", p.config.0));
        }
        for (i, row) in at.iter().zip(head) {
            if self.page_end(chain, Index(*i)) != Some(Digest(sha2::Sha256::digest(row).into())) {
                return Err(format!("the head's row {i} is not the one the manifest signed for {chain}"));
            }
        }
        Ok(head.iter().map(Vec::as_slice).collect())
    }

    /// Whether `chain`'s voters refuse writes under this manifest.
    pub fn held(&self, chain: ChainId) -> bool {
        self.held.contains(&chain)
    }

    /// Whether `cmds`, each its stored bytes, are the commands the manifest signed for re-applying on `chain`: none for
    /// a chain it names none for.
    pub fn reapplies(&self, chain: ChainId, cmds: &[Vec<u8>]) -> bool {
        match self.reapply.iter().find(|(c, _)| *c == chain) {
            Some((_, d)) => *d == reapply_digest(cmds),
            None => cmds.is_empty(),
        }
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
            reapply: vec![(ChainId::Tokens(TokenShard(3)), reapply_digest(&[b"a".to_vec(), b"bc".to_vec()]))],
            pages: vec![(
                ChainId::Repo(RepoId(DbId(42))),
                Pages { config: Index(40), ends: vec![(Index(40), Digest([4; 32])), (Index(80), Digest([5; 32]))] },
            )],
        };
        let b = m.sign(&[9; 32]);
        assert_eq!(RestoreManifest::verify(&b, &public_key(&[9; 32])), Ok(m.clone()));
        assert_eq!(m.chain(ChainId::Repo(RepoId(DbId(42)))), Some((Index(120), Digest([2; 32]))));
        assert!(m.held(ChainId::Repo(RepoId(DbId(42)))) && !m.held(ChainId::Tokens(TokenShard(3))));
        // A page ends only at a signed row: the chain's own index, or one of its page ends.
        let r42 = ChainId::Repo(RepoId(DbId(42)));
        assert_eq!(m.page_end(r42, Index(80)), Some(Digest([5; 32])));
        assert_eq!(m.page_end(r42, Index(120)), Some(Digest([2; 32])));
        assert_eq!(m.page_end(r42, Index(81)), None);
        assert_eq!(m.page_end(ChainId::Tokens(TokenShard(3)), Index(9)), Some(Digest([1; 32])));
        assert_eq!(m.page_end(ChainId::Tokens(TokenShard(3)), Index(4)), None, "a chain posted whole has no page ends");
        let unpaged = RestoreManifest { pages: Vec::new(), ..m.clone() };
        let mut swapped = unpaged.signed_bytes();
        swapped.extend_from_slice(&b[b.len() - 64..]);
        assert!(RestoreManifest::verify(&swapped, &public_key(&[9; 32])).is_err(), "the page ends are signed");
        // A page's join rows: a whole chain's own rows from entry 1; a paged chain's head of entry 1 and its config
        // row, both signed, on every page.
        let sum = |b: &[u8]| Digest(<sha2::Sha256 as sha2::Digest>::digest(b).into());
        let paged = RestoreManifest {
            pages: vec![(
                r42,
                Pages { config: Index(40), ends: vec![(Index(1), sum(b"one")), (Index(40), sum(b"cfg"))] },
            )],
            ..m.clone()
        };
        let page = [b"x".to_vec()];
        let head = [b"one".to_vec(), b"cfg".to_vec()];
        let t3 = ChainId::Tokens(TokenShard(3));
        assert_eq!(m.join_rows(t3, 1, &page, &[]), Ok(vec![&b"x"[..]]), "a chain posted whole");
        assert!(m.join_rows(t3, 2, &page, &[]).is_err(), "a whole chain posted from past entry 1");
        assert_eq!(paged.join_rows(r42, 41, &page, &head), Ok(vec![&b"one"[..], &b"cfg"[..]]));
        assert_eq!(paged.join_rows(r42, 1, &page, &head), Ok(vec![&b"one"[..], &b"cfg"[..]]), "the first page too");
        assert!(paged.join_rows(r42, 41, &page, &[]).is_err(), "a page with no head");
        assert!(paged.join_rows(r42, 41, &page, &head[..1]).is_err(), "a head without the config row");
        assert!(paged.join_rows(r42, 41, &page, &[b"two".to_vec(), head[1].clone()]).is_err(), "entry 1 unsigned");
        assert!(paged.join_rows(r42, 41, &page, &[head[0].clone(), b"old".to_vec()]).is_err(), "another config");
        // The commands signed for, in order and split as signed; a chain the manifest names none for takes none.
        let t3 = ChainId::Tokens(TokenShard(3));
        assert!(m.reapplies(t3, &[b"a".to_vec(), b"bc".to_vec()]));
        assert!(!m.reapplies(t3, &[b"ab".to_vec(), b"c".to_vec()]), "the same bytes split another way");
        assert!(!m.reapplies(t3, &[b"bc".to_vec(), b"a".to_vec()]), "another order");
        assert!(!m.reapplies(t3, &[b"a".to_vec()]), "one dropped");
        assert!(m.reapplies(ChainId::Repo(RepoId(DbId(42))), &[]));
        assert!(!m.reapplies(ChainId::Repo(RepoId(DbId(42))), &[b"a".to_vec()]), "a command signed for no chain");
        let unsigned = RestoreManifest { reapply: Vec::new(), ..m.clone() };
        let mut swapped = unsigned.signed_bytes();
        swapped.extend_from_slice(&b[b.len() - 64..]);
        assert!(RestoreManifest::verify(&swapped, &public_key(&[9; 32])).is_err(), "the re-apply list is signed");
        // One command, one request id: the same in every run, another for another command or other commands.
        let d = reapply_digest(&[b"a".to_vec(), b"bc".to_vec()]);
        let rid = reapply_rid(m.cutoff, &d, 0);
        assert_eq!((rid, rid.time()), (reapply_rid(m.cutoff, &d, 0), m.cutoff));
        assert_ne!(rid, reapply_rid(m.cutoff, &d, 1));
        assert_ne!(rid, reapply_rid(m.cutoff, &reapply_digest(&[b"a".to_vec()]), 0));
        // The open statement opens only under this key, install, cutoff and signed manifest.
        let o = sign_open(&[9; 32], m.install, m.cutoff, &b);
        assert_eq!(verify_open(&o, &public_key(&[9; 32]), m.install, m.cutoff, &b), Ok(()));
        assert!(verify_open(&o, &public_key(&[8; 32]), m.install, m.cutoff, &b).is_err(), "another key");
        assert!(verify_open(&o, &public_key(&[9; 32]), InstallId(Ulid(8 << 80)), m.cutoff, &b).is_err());
        assert!(verify_open(&o, &public_key(&[9; 32]), m.install, Timestamp(m.cutoff.0 + 1), &b).is_err());
        let other = RestoreManifest { held: Vec::new(), ..m.clone() }.sign(&[9; 32]);
        assert!(verify_open(&o, &public_key(&[9; 32]), m.install, m.cutoff, &other).is_err(), "another manifest");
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
