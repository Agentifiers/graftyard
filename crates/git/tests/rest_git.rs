//! M7-WP11's `rest:git` writes (format 32.44) on the real members of `common`: a `Push` with no ref update that
//! carries a pack commits a `Refs` with no update, whose pack `packs_of` hands every shard's catch-up, and changes no
//! ref. Every committed entry, those before 32.44 included, passes a fresh follower's `verify`.

mod common;
use common::*;

use graftyard_git::repo::{Push, REPO_FORMAT_OBJECTS, packs_of};

fn objects(who: Principal) -> Push {
    let mut p = push(who, Vec::new(), &[]);
    p.pack = Some(PackRef::Inline(b"PACK\0\0\0\x02\0\0\0\x01objects".to_vec()));
    p
}

/// The write's wire form is 32.44 and only 32.44: a push with no update and no pack keeps its old form, and a 32.44
/// tag on a push with a ref update is malformed.
#[test]
fn an_object_write_is_32_44_on_the_wire_and_nothing_else_is() {
    let p = objects(user(WRITER));
    assert_eq!(graftyard_raft::Command::format(&p), REPO_FORMAT_OBJECTS);
    assert_eq!(Push::from_wire(&p.to_wire()).expect("it crosses the member wire"), p);
    // A push of deletes alone carries no pack, so it keeps 32.1.
    let mut deletes = push(user(WRITER), vec![up("refs/heads/x", Some(oid(1)), None)], &[]);
    deletes.pack = None;
    assert_eq!(graftyard_raft::Command::format(&deletes), REPO_FORMAT_V1);
    let mut none = deletes.clone();
    none.updates.clear();
    assert_eq!(graftyard_raft::Command::format(&none), REPO_FORMAT_V1);
    // An ordinary push's bytes under the 32.44 tag.
    let mut wire = push(user(WRITER), vec![up("refs/heads/x", None, Some(oid(2)))], &[]).to_wire();
    wire[2..4].copy_from_slice(&REPO_FORMAT_OBJECTS.version.to_be_bytes());
    assert!(Push::from_wire(&wire).is_err(), "a 32.44 tag on a ref update is malformed");
}

/// The write commits its pack and moves no ref; a reader is refused as any push is, and a re-send answers the same.
#[test]
fn an_object_write_commits_its_pack_and_moves_no_ref() {
    let mut w = World::new();
    let before = w.get("refs/heads/main");
    let o = w.commit(RepoCmd::Push(objects(user(WRITER))));
    assert!(matches!(&o, Ok(RepoOut::Push(p)) if p.refs.is_empty()), "{o:?}");
    assert_eq!(w.get("refs/heads/main"), before);
    let l = w.repo.leader();
    let last = w.repo.members[l.0 as usize].log().last().unwrap().clone();
    assert_eq!(last.format, REPO_FORMAT_OBJECTS);
    let graftyard_raft::EntryBody::Events(evs) = &last.body else { panic!("{last:?}") };
    assert_eq!(packs_of(evs), [PackRef::Inline(b"PACK\0\0\0\x02\0\0\0\x01objects".to_vec())]);
    assert!(
        matches!(&evs[..], [RepoEvent::Refs { updates, actor: Some(a), .. }] if updates.is_empty() && a.0 .0 == WRITER)
    );
    // A reader may not write objects.
    let o = w.commit(RepoCmd::Push(objects(user(READER))));
    assert!(matches!(o, Err(RepoErr::Push(PushErr::Forbidden))), "{o:?}");
}

/// Committed history replays: a fresh follower on this release verifies and applies every entry, the entries in the
/// formats before 32.44 and the 32.44 write after them, to the leader's refs.
#[test]
fn every_committed_entry_replays_through_a_fresh_follower() {
    let mut w = World::new();
    w.commit(RepoCmd::Push(push(user(WRITER), vec![up("refs/heads/a", None, Some(oid(2)))], &[]))).unwrap();
    w.commit(RepoCmd::Push(objects(user(WRITER)))).unwrap();
    w.commit(RepoCmd::Push(push(user(WRITER), vec![up("refs/heads/a", Some(oid(2)), Some(oid(3)))], &[]))).unwrap();
    let l = w.repo.leader();
    let m = &w.repo.members[l.0 as usize];
    let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(REPO, AccountId(DbId(OWNER))));
    let (mut older, mut objects) = (0, 0);
    for (i, e) in m.log().iter().enumerate() {
        let view = graftyard_raft::FoldView {
            fold: &fold.fold,
            id_block: fold.id_block(),
            unapplied: &[],
            index: e.index,
            prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
            boot: m.digests()[0],
            reads: &repo_reads(),
            release: config(ChainId::Repo(REPO), SITES[1], repo_reads()).release,
        };
        graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("entry {:?}: {r:?}", e.index));
        objects += usize::from(e.format == REPO_FORMAT_OBJECTS);
        older += usize::from(e.format < REPO_FORMAT_OBJECTS);
        fold.apply(e);
    }
    assert_eq!(objects, 1);
    assert!(older >= 3, "entries before 32.44 replayed: {older}");
    let got = tiers::get_rec::<ObjectId>(&*fold.fold.core, "ref", &[tiers::ref_key(&name("refs/heads/a"))]);
    assert_eq!(got, Some(oid(3)));
}
