//! `graft-blob` against a filesystem that can crash between any two calls: whatever a crash loses, no `put` that
//! returned `Ok` loses its bytes, no key ever holds bytes that were not put whole, and a retried put succeeds.

use std::collections::BTreeMap;

use graftyard_lifeboat::blob::{self, BlobError, Fs, FsError, Scrubbed, sha256};

/// A disk with a page cache. File contents are durable after `fsync`; a name (a link, a rename, a removal) is durable
/// after `fsync_dir` of its directory, and may also reach the disk before it, as a journaling filesystem may commit
/// it at any time. A crash keeps what is durable and, in one of its two outcomes, every name too. `crash_at` crashes the call with that
/// number, before it runs, and every call after it fails.
#[derive(Clone, Default)]
struct Disk {
    /// Inode contents: volatile, and durable.
    data: BTreeMap<u64, (Vec<u8>, Option<Vec<u8>>)>,
    /// Names: volatile, and per directory the durable set.
    names: BTreeMap<String, u64>,
    durable_names: BTreeMap<String, u64>,
    next: u64,
    calls: usize,
    crash_at: Option<usize>,
    down: bool,
}

fn dir(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |(d, _)| d)
}

impl Disk {
    fn call(&mut self) -> Result<(), FsError> {
        self.calls += 1;
        if self.down || self.crash_at == Some(self.calls) {
            self.down = true;
            return Err(FsError::Io("crashed".into()));
        }
        Ok(())
    }

    /// The disk after a power loss: the durable names, or with `names` every name, each with its inode's durable
    /// contents (an inode never fsynced reads as empty, as a newly created file can).
    fn after_crash_with(&self, names: bool) -> Disk {
        let mut d = Disk { next: self.next, ..Default::default() };
        for (n, ino) in if names { &self.names } else { &self.durable_names } {
            let bytes = self.data.get(ino).and_then(|(_, durable)| durable.clone()).unwrap_or_default();
            d.data.insert(*ino, (bytes.clone(), Some(bytes)));
            d.names.insert(n.clone(), *ino);
            d.durable_names.insert(n.clone(), *ino);
        }
        d
    }

    fn after_crash(&self) -> Disk {
        self.after_crash_with(false)
    }
}

impl Fs for Disk {
    fn write(&mut self, path: &str, bytes: &[u8]) -> Result<(), FsError> {
        self.call()?;
        self.next += 1;
        self.data.insert(self.next, (bytes.to_vec(), None));
        self.names.insert(path.into(), self.next);
        Ok(())
    }
    fn fsync(&mut self, path: &str) -> Result<(), FsError> {
        self.call()?;
        let ino = self.names[path];
        let d = self.data.get_mut(&ino).unwrap();
        d.1 = Some(d.0.clone());
        Ok(())
    }
    fn link(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        self.call()?;
        if self.names.contains_key(to) {
            return Err(FsError::Exists);
        }
        let ino = self.names[from];
        self.names.insert(to.into(), ino);
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        self.call()?;
        let ino = self.names.remove(from).unwrap();
        self.names.insert(to.into(), ino);
        Ok(())
    }
    fn fsync_dir(&mut self, d: &str) -> Result<(), FsError> {
        self.call()?;
        self.durable_names.retain(|n, _| dir(n) != d);
        for (n, ino) in &self.names {
            if dir(n) == d {
                self.durable_names.insert(n.clone(), *ino);
            }
        }
        Ok(())
    }
    fn remove(&mut self, path: &str) -> Result<(), FsError> {
        self.call()?;
        self.names.remove(path);
        Ok(())
    }
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, FsError> {
        Ok(self.names.get(path).map(|ino| self.data[ino].0.clone()))
    }
    fn list(&self, d: &str) -> Result<Vec<String>, FsError> {
        Ok(self.names.keys().filter(|n| dir(n) == d).map(|n| n.rsplit_once('/').unwrap().1.to_string()).collect())
    }
}

const KEY: &str = "pack/5/0190aa";

/// A crash before each call of a put, in turn: the put never returns `Ok` without its bytes surviving, the key never
/// holds anything but the whole bytes, and once the host restarts a retried put of the same bytes succeeds.
#[test]
fn no_crash_point_leaves_an_ok_without_durable_bytes() {
    let bytes = b"PACK\x00\x00\x00\x02 the pack body".to_vec();
    let calls = {
        let mut d = Disk::default();
        blob::put(&mut d, KEY, &bytes, 1).unwrap();
        d.calls
    };
    assert!(calls >= 5);
    for (at, names) in (1..=calls + 1).flat_map(|at| [(at, false), (at, true)]) {
        let mut d = Disk { crash_at: Some(at), ..Default::default() };
        let r = blob::put(&mut d, KEY, &bytes, 1);
        let mut after = d.after_crash_with(names);
        let got = after.read(KEY).unwrap();
        if r.is_ok() {
            assert_eq!(got.as_deref(), Some(&bytes[..]), "crash at {at}: an Ok put lost its bytes");
        }
        assert!(got.is_none() || got.as_deref() == Some(&bytes[..]), "crash at {at}: the key holds partial bytes");
        blob::start(&mut after).unwrap();
        assert!(after.list(blob::TMP).unwrap().is_empty(), "crash at {at}: a temp file survived start");
        blob::put(&mut after, KEY, &bytes, 2).unwrap();
        let fin = after.after_crash();
        assert_eq!(fin.read(KEY).unwrap().as_deref(), Some(&bytes[..]), "crash at {at}: the retry is not durable");
    }
}

#[test]
fn a_key_is_never_overwritten_and_reads_are_checked() {
    let mut d = Disk::default();
    blob::put(&mut d, KEY, b"one", 1).unwrap();
    blob::put(&mut d, KEY, b"one", 2).unwrap();
    assert_eq!(blob::put(&mut d, KEY, b"two", 3), Err(BlobError::Conflict));
    assert_eq!(blob::get(&d, KEY, &sha256(b"one")).unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(blob::get(&d, KEY, &sha256(b"two")), Err(BlobError::Corrupt));
    assert_eq!(blob::get(&d, "pack/5/other", &sha256(b"one")), Ok(None));
}

#[test]
fn the_scrub_repairs_from_a_sibling_that_matches_and_reports_what_none_can() {
    let mut d = Disk::default();
    blob::put(&mut d, KEY, b"good", 1).unwrap();
    let want = sha256(b"good");
    assert_eq!(blob::scrub(&mut d, KEY, &want, &[], 2), Ok(Scrubbed::Ok));
    // Bit rot under the key.
    let ino = d.names[KEY];
    d.data.get_mut(&ino).unwrap().0 = b"gbod".to_vec();
    let bad = || Some(b"also bad".to_vec());
    let good = || Some(b"good".to_vec());
    assert_eq!(blob::scrub(&mut d, KEY, &want, &[&bad], 3), Ok(Scrubbed::Lost));
    assert_eq!(blob::scrub(&mut d, KEY, &want, &[&bad, &good], 4), Ok(Scrubbed::Repaired));
    assert_eq!(d.after_crash().read(KEY).unwrap().as_deref(), Some(&b"good"[..]), "the repair is durable");
    assert_eq!(blob::scrub(&mut d, "pack/5/gone", &want, &[&good], 5), Ok(Scrubbed::Restored));
}

/// F250's R2 store on the same disk: a crash before any call of an overwriting put, or of a multipart completion,
/// leaves the key serving either the old object or the new one whole, never a missing or unchecked body; an `Ok` always
/// survives; and once restarted, the same completion again succeeds.
#[test]
fn r2_writes_survive_a_crash_at_every_call() {
    use graftyard_lifeboat::r2::{OnlyIf, Store};
    let (old, new) = (b"old object".to_vec(), b"the new object, longer".to_vec());
    let any = OnlyIf::default();
    let read = |d: &mut Disk| {
        let mut s = Store::new(9);
        s.load(d, "b0").unwrap();
        match s.head("b0", "k") {
            Ok(_) => Some(s.get(d, "b0", "k", None, &any).expect("a listed object serves its checked bytes").1),
            Err(e) => {
                assert_eq!(e.code, 10007);
                None
            }
        }
    };
    // An overwriting put.
    let base = || {
        let mut d = Disk::default();
        Store::new(1).put(&mut d, "b0", "k", &old, vec![], None, &any, 1).unwrap();
        let mut a = d.after_crash();
        a.calls = 0;
        a
    };
    let calls = {
        let mut d = base();
        let mut s = Store::new(2);
        s.load(&mut d, "b0").unwrap();
        s.put(&mut d, "b0", "k", &new, vec![], None, &any, 2).unwrap();
        d.calls
    };
    for (at, names) in (1..=calls + 1).flat_map(|at| [(at, false), (at, true)]) {
        let mut d = base();
        let mut s = Store::new(2);
        s.load(&mut d, "b0").unwrap();
        d.crash_at = Some(d.calls + at);
        let r = s.put(&mut d, "b0", "k", &new, vec![], None, &any, 2);
        let mut after = d.after_crash_with(names);
        blob::start(&mut after).unwrap();
        let got = read(&mut after);
        assert!(got == Some(old.clone()) || got == Some(new.clone()), "put crash at {at}: {got:?}");
        if r.is_ok() {
            assert_eq!(got, Some(new.clone()), "put crash at {at}: an Ok put lost its bytes");
        }
    }
    // A completion of two parts.
    let staged = || {
        let mut d = Disk::default();
        let mut s = Store::new(1);
        let id = s.create_upload(&mut d, "b0", "k", vec![("sha256".into(), "x".into())]).unwrap();
        let p1 = s.upload_part(&mut d, "b0", "k", &id, 1, &new[..5]).unwrap();
        let p2 = s.upload_part(&mut d, "b0", "k", &id, 2, &new[5..]).unwrap();
        let mut a = d.after_crash();
        a.calls = 0;
        (a, id, vec![(1, p1), (2, p2)])
    };
    let calls = {
        let (mut d, id, parts) = staged();
        Store::new(2).complete(&mut d, "b0", "k", &id, &parts, 2).unwrap();
        d.calls
    };
    for (at, names) in (1..=calls + 1).flat_map(|at| [(at, false), (at, true)]) {
        let (mut d, id, parts) = staged();
        d.crash_at = Some(at);
        let mut s = Store::new(2);
        s.load(&mut d, "b0").unwrap();
        let r = s.complete(&mut d, "b0", "k", &id, &parts, 2);
        let mut after = d.after_crash_with(names);
        blob::start(&mut after).unwrap();
        let got = read(&mut after);
        assert!(got.is_none() || got == Some(new.clone()), "complete crash at {at}: {got:?}");
        if r.is_ok() {
            assert_eq!(got, Some(new.clone()), "complete crash at {at}: an Ok completion lost its object");
        }
        if got.is_none() {
            let mut s = Store::new(3);
            s.load(&mut after, "b0").unwrap();
            s.complete(&mut after, "b0", "k", &id, &parts, 3).expect("the upload is whole, so completing again works");
            assert_eq!(read(&mut after.after_crash()), Some(new.clone()), "complete crash at {at}: the retry");
        }
    }
}

/// R2's conditionals and listing as the site's code uses them: a create-only put refuses an existing key and an etag
/// match reads only the version it names; a delimited list folds keys under prefixes and pages by cursor.
#[test]
fn r2_conditionals_and_lists_answer_as_r2_does() {
    use graftyard_lifeboat::r2::{OnlyIf, Store};
    let mut d = Disk::default();
    let mut s = Store::new(1);
    s.load(&mut d, "b0").unwrap();
    let create = OnlyIf { matches: None, does_not_match: Some(vec!["*".into()]) };
    let any = OnlyIf::default();
    let m = s.put(&mut d, "b0", "pack/7/a", b"one", vec![], None, &create, 1).unwrap();
    assert_eq!(s.put(&mut d, "b0", "pack/7/a", b"two", vec![], None, &create, 2).unwrap_err().status, 412);
    let pinned = OnlyIf { matches: Some(vec![m.etag().to_owned()]), does_not_match: None };
    assert_eq!(s.get(&d, "b0", "pack/7/a", Some((Some(1), Some(1), None)), &pinned).unwrap().1, b"n");
    s.put(&mut d, "b0", "pack/7/a", b"three", vec![], None, &any, 3).unwrap();
    assert_eq!(s.get(&d, "b0", "pack/7/a", None, &pinned).unwrap_err().status, 412, "the etag named the old bytes");
    for k in ["pack/7/b", "pack/8/c", "pack/9", "packs/x"] {
        s.put(&mut d, "b0", k, b"x", vec![], None, &any, 4).unwrap();
    }
    let l = s.list("b0", "pack/", Some("/"), None, 1000);
    assert_eq!(l.prefixes, ["pack/7/", "pack/8/"]);
    assert_eq!(l.objects.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["pack/9"]);
    let (mut keys, mut after) = (Vec::new(), None::<String>);
    loop {
        let l = s.list("b0", "pack/", None, after.as_deref(), 2);
        keys.extend(l.objects.iter().map(|m| m.key.clone()));
        let Some(c) = l.cursor else { break };
        after = Some(
            String::from_utf8((0..c.len()).step_by(2).map(|i| u8::from_str_radix(&c[i..i + 2], 16).unwrap()).collect())
                .unwrap(),
        );
    }
    assert_eq!(keys, ["pack/7/a", "pack/7/b", "pack/8/c", "pack/9"]);
}
