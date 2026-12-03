//! M7-WP11's GPG keys on real `Identity` members (format 0x14.6, `graftyard_identity::gpg`). The parser is checked
//! against what gpg 2.4 itself printed for the two fixtures (`gpg --list-keys --with-colons`), and a key the account
//! adds is on every member's fold, refused twice, and gone after its removal.

mod common;

use common::world::{FreshLeader, OPS, World};
use common::{A, B, C};
use graftyard_identity::gpg::{GpgOp, parse};
use graftyard_identity::{AccountKind, IdentityCmd, IdentityErr, IdentityOp, Login, NameKey, NamesOp, NamesOut};
use graftyard_raft::CommitError;
use graftyard_types::{AccountId, CredentialShard, Timestamp};

const MONA: &str = include_str!("fixtures/gpg-mona.asc");
const DEVON: &str = include_str!("fixtures/gpg-devon.asc");

fn signup(w: &mut World, login: &str) -> AccountId {
    let login = Login::parse(login).unwrap();
    let claim = NamesOp::ClaimLogin { login: login.clone(), kind: AccountKind::User, account: None };
    let NamesOut::Account(a) = w.names_on(NameKey::Login(login.key()), claim).unwrap().out else { panic!() };
    for s in graftyard_identity::edge::after_signup(a, &login, AccountKind::User, Timestamp(1), &common::record()) {
        w.step(s);
    }
    a
}

fn gpg(w: &mut World, a: AccountId, cred: CredentialShard, op: GpgOp) -> Result<(), IdentityErr> {
    match w.identity_cmd(a, IdentityCmd { cred, op: IdentityOp::Gpg(op) }) {
        Ok(_) => Ok(()),
        Err(CommitError::Refused { err, .. }) => Err(err),
        Err(e) => panic!("{e:?}"),
    }
}

/// gpg's own reading: `pub:u:255:22:67963F9E586A0DDA:1796295225:::u:::scESC`, two user IDs, and `sub:...:18:
/// FDB8AA77BCBE15D3:1796295226:1859367226:...:e` (a two-year encryption subkey); and for Devon an RSA key that signs
/// and certifies (`scSC`) with a revoked signing subkey (`sub:r:...:D189892793C9F7BE`).
#[test]
fn a_key_parses_as_gpg_reads_it() {
    let k = parse(MONA).unwrap();
    assert_eq!(k.primary.key_id, 0x67963F9E586A0DDA);
    assert_eq!(k.primary.created, 1796295225);
    assert_eq!(k.primary.expires_after, None);
    let p = &k.primary;
    assert!(p.can_sign && p.can_certify && !p.can_encrypt_comms && !p.can_encrypt_storage && !p.revoked);
    // Both user IDs, lowercased, once each, whichever order gpg wrote them.
    let mut emails: Vec<&str> = k.emails.iter().map(|e| e.as_ref()).collect();
    emails.sort();
    assert_eq!(emails, ["mona@example.com", "mona@work.example"]);
    let [s] = k.subkeys.as_slice() else { panic!("{:?}", k.subkeys) };
    assert_eq!((s.key_id, s.created), (0xFDB8AA77BCBE15D3, 1796295226));
    assert_eq!(s.expires_after, Some(1859367226 - 1796295226));
    assert!(!s.can_sign && !s.can_certify && s.can_encrypt_comms && s.can_encrypt_storage && !s.revoked);

    let d = parse(DEVON).unwrap();
    assert_eq!(d.primary.key_id, 0xEB5D300FFCCB431B);
    assert!(d.primary.can_sign && d.primary.can_certify && !d.primary.revoked);
    let [s] = d.subkeys.as_slice() else { panic!() };
    assert_eq!(s.key_id, 0xD189892793C9F7BE);
    assert!(s.revoked && s.can_sign && !s.can_encrypt_comms);
    assert_eq!(d.emails, [Box::<str>::from("devon@example.com")]);

    // A corrupted body fails its CRC; an SSH key or a bare string is not a key.
    let i = MONA.find("\n\n").unwrap() + 10;
    let mut bad = MONA.to_owned();
    bad.replace_range(i..i + 1, if &MONA[i..i + 1] == "A" { "B" } else { "A" });
    assert!(parse(&bad).is_none());
    assert!(parse("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA").is_none() && parse("").is_none());
}

#[test]
fn an_added_key_is_on_every_member_once_and_the_account_s_own() {
    let mut w = World::default();
    let a = signup(&mut w, "mona");
    let b = signup(&mut w, "devon");
    let own = |x: AccountId| CredentialShard { account: Some(x), key: None };
    let add = |armored: &str| GpgOp::Add { name: "laptop".into(), armored: armored.into() };
    // Another account and the operator may not add one.
    assert_eq!(gpg(&mut w, a, own(b), add(MONA)), Err(IdentityErr::Forbidden));
    assert_eq!(gpg(&mut w, a, OPS, add(MONA)), Err(IdentityErr::Forbidden));
    assert_eq!(gpg(&mut w, a, own(a), add("not a key")), Err(IdentityErr::BadGpgKey));
    gpg(&mut w, a, own(a), add(MONA)).unwrap();
    assert_eq!(gpg(&mut w, a, own(a), add(MONA)), Err(IdentityErr::BadGpgKey), "a key listed twice");
    gpg(&mut w, a, own(a), add(DEVON)).unwrap();
    let g = w.identity(a);
    let folds: Vec<_> = [A, B, C].iter().map(|s| g.m(*s).group_fold().fold.clone()).collect();
    assert!(folds.iter().all(|f| f.gpg() == folds[0].gpg()), "members disagree on the GPG rows");
    let ids: Vec<u64> = folds[0].gpg().keys.keys().copied().collect();
    assert_eq!(ids, [0x67963F9E586A0DDA, 0xEB5D300FFCCB431B]);
    assert_eq!(&*folds[0].gpg().keys[&0x67963F9E586A0DDA].armored, MONA);
    assert_eq!(gpg(&mut w, a, own(a), GpgOp::Remove { key_id: 1 }), Err(IdentityErr::NoGpgKey));
    gpg(&mut w, a, own(a), GpgOp::Remove { key_id: 0x67963F9E586A0DDA }).unwrap();
    let f = w.identity(a).fresh_leader();
    assert_eq!(f.gpg().keys.keys().copied().collect::<Vec<_>>(), [0xEB5D300FFCCB431B]);
}

/// Email rows with no GPG key keep 0x14.5's bytes, the derived struct's (its three fields in order), so a release
/// that reads only 0x14.5 reads them; with a key they read back whole.
#[test]
fn email_rows_without_a_gpg_key_keep_their_0x14_5_bytes() {
    use graftyard_identity::email::{Address, EmailOp};
    let mut w = World::default();
    let a = signup(&mut w, "mona");
    let own = CredentialShard { account: Some(a), key: None };
    let op = IdentityOp::Email(EmailOp::Add(Address::parse("mona@example.com").unwrap()));
    w.identity_cmd(a, IdentityCmd { cred: own, op }).unwrap();
    let rows = w.identity(a).fresh_leader().email().clone();
    let old = postcard::to_allocvec(&(&rows.addresses, &rows.delivery, &rows.codes)).unwrap();
    assert_eq!(postcard::to_allocvec(&rows).unwrap(), old);
    gpg(&mut w, a, own, GpgOp::Add { name: "".into(), armored: MONA.into() }).unwrap();
    let f = w.identity(a).fresh_leader();
    let bytes = postcard::to_allocvec(&f).unwrap();
    assert_eq!(postcard::from_bytes::<graftyard_identity::IdentityFold>(&bytes).unwrap(), f);
}
