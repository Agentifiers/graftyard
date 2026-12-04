//! A pack's version 2 `.idx`, as `git index-pack` writes it, built from the pack's bytes alone: every object inflated,
//! `OFS_DELTA` and `REF_DELTA` objects resolved against their bases in the same pack, each object named by the SHA-1
//! of its resolved content. An export's bare repository needs it beside the pack (`crate::migrations`), because git
//! reads no pack without its index, and the edge has no `git` to run. The whole pack and every resolved object are held
//! in memory, so the caller caps the pack's size (`crate::migrations::EXPORT_PACK_MAX`).

use std::collections::BTreeMap;

use flate2::{Crc, Decompress, FlushDecompress, Status};
use sha1::{Digest, Sha1};

const OFS_DELTA: u8 = 6;
const REF_DELTA: u8 = 7;

/// One object as the pack stores it.
struct Packed {
    offset: usize,
    crc: u32,
    kind: Kind,
}

enum Kind {
    Whole(u8, Vec<u8>),
    Ofs(usize, Vec<u8>),
    Ref([u8; 20], Vec<u8>),
}

fn type_name(t: u8) -> Result<&'static str, String> {
    Ok(match t {
        1 => "commit",
        2 => "tree",
        3 => "blob",
        4 => "tag",
        t => return Err(format!("object type {t} is not a base type")),
    })
}

/// The object's id: SHA-1 of `<type> <size>\0<content>`.
fn object_id(t: u8, data: &[u8]) -> Result<[u8; 20], String> {
    Ok(Sha1::new().chain_update(format!("{} {}\0", type_name(t)?, data.len())).chain_update(data).finalize().into())
}

/// Inflates the zlib stream at `input` to exactly `size` bytes; answers the bytes and how much input it took.
fn inflate(input: &[u8], size: usize) -> Result<(Vec<u8>, usize), String> {
    let mut d = Decompress::new(true);
    let mut out = Vec::with_capacity(size);
    loop {
        let before = (d.total_in(), d.total_out());
        let status = d
            .decompress_vec(&input[d.total_in() as usize..], &mut out, FlushDecompress::Finish)
            .map_err(|e| format!("an object's zlib stream: {e}"))?;
        if status == Status::StreamEnd {
            break;
        }
        if out.len() == out.capacity() {
            out.reserve(out.capacity().max(64));
        } else if (d.total_in(), d.total_out()) == before {
            return Err("an object's zlib stream ends early".into());
        }
    }
    if out.len() != size {
        return Err(format!("an object inflates to {} bytes, not its header's {size}", out.len()));
    }
    Ok((out, d.total_in() as usize))
}

fn varint(b: &[u8], at: &mut usize) -> Result<usize, String> {
    let (mut n, mut shift) = (0usize, 0);
    loop {
        let x = *b.get(*at).ok_or("a delta ends inside a size")?;
        *at += 1;
        n |= usize::from(x & 0x7f).checked_shl(shift).ok_or("a delta size overflows")?;
        shift += 7;
        if x & 0x80 == 0 {
            return Ok(n);
        }
    }
}

/// git's delta format: the base's size, the result's size, then copy and insert instructions.
fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, String> {
    let mut at = 0;
    if varint(delta, &mut at)? != base.len() {
        return Err("a delta names another base size".into());
    }
    let size = varint(delta, &mut at)?;
    let mut out = Vec::with_capacity(size);
    while at < delta.len() {
        let op = delta[at];
        at += 1;
        if op & 0x80 != 0 {
            let mut field = |bits: u8, n: usize| -> Result<usize, String> {
                let mut v = 0usize;
                for i in 0..n {
                    if bits & (1 << i) != 0 {
                        v |= usize::from(*delta.get(at).ok_or("a delta ends inside a copy")?) << (8 * i);
                        at += 1;
                    }
                }
                Ok(v)
            };
            let offset = field(op & 0x0f, 4)?;
            let len = match field((op >> 4) & 0x07, 3)? {
                0 => 0x10000,
                n => n,
            };
            out.extend_from_slice(base.get(offset..offset + len).ok_or("a delta copies past its base")?);
        } else if op != 0 {
            let n = usize::from(op);
            out.extend_from_slice(delta.get(at..at + n).ok_or("a delta ends inside an insert")?);
            at += n;
        } else {
            return Err("a delta holds the reserved instruction 0".into());
        }
    }
    if out.len() != size {
        return Err("a delta's result is not its stated size".into());
    }
    Ok(out)
}

fn parse(pack: &[u8]) -> Result<Vec<Packed>, String> {
    if pack.len() < 32 || &pack[..4] != b"PACK" || !matches!(pack[4..8], [0, 0, 0, 2 | 3]) {
        return Err("not a version 2 or 3 pack".into());
    }
    let body = pack.len() - 20;
    let sum: [u8; 20] = Sha1::digest(&pack[..body]).into();
    if sum[..] != pack[body..] {
        return Err("the pack's trailer is not its SHA-1".into());
    }
    let count = u32::from_be_bytes(pack[8..12].try_into().unwrap()) as usize;
    let mut out = Vec::with_capacity(count.min(1 << 20));
    let mut at = 12;
    for _ in 0..count {
        let offset = at;
        let byte = |at: &mut usize| -> Result<u8, String> {
            let b = *pack[..body].get(*at).ok_or("the pack ends inside an object header")?;
            *at += 1;
            Ok(b)
        };
        let first = byte(&mut at)?;
        let t = (first >> 4) & 7;
        let (mut size, mut more, mut shift) = (usize::from(first & 15), first & 0x80 != 0, 4);
        while more {
            let b = byte(&mut at)?;
            size |= usize::from(b & 0x7f).checked_shl(shift).ok_or("an object size overflows")?;
            (more, shift) = (b & 0x80 != 0, shift + 7);
        }
        let base = match t {
            OFS_DELTA => {
                let mut b = byte(&mut at)?;
                let mut back = usize::from(b & 0x7f);
                while b & 0x80 != 0 {
                    b = byte(&mut at)?;
                    back = ((back + 1) << 7) | usize::from(b & 0x7f);
                }
                Some(Err(offset
                    .checked_sub(back)
                    .filter(|_| back > 0)
                    .ok_or("an offset delta points before the pack")?))
            }
            REF_DELTA => {
                let id: [u8; 20] =
                    pack[..body].get(at..at + 20).ok_or("the pack ends inside a base id")?.try_into().unwrap();
                at += 20;
                Some(Ok(id))
            }
            _ => None,
        };
        let (data, used) = inflate(&pack[at..body], size)?;
        at += used;
        let mut crc = Crc::new();
        crc.update(&pack[offset..at]);
        let kind = match base {
            None => {
                type_name(t)?;
                Kind::Whole(t, data)
            }
            Some(Err(o)) => Kind::Ofs(o, data),
            Some(Ok(id)) => Kind::Ref(id, data),
        };
        out.push(Packed { offset, crc: crc.sum(), kind });
    }
    if at != body {
        return Err(format!("the pack has {} bytes after its {count} objects", body - at));
    }
    Ok(out)
}

/// A resolved object: its type, its content and its id.
type Resolved = (u8, Vec<u8>, [u8; 20]);

/// The `.idx` (version 2) for `pack`: every object's id, CRC-32 and offset. A thin pack (a base not in it) is refused.
pub fn index(pack: &[u8]) -> Result<Vec<u8>, String> {
    let objects = parse(pack)?;
    if pack.len() > 0x7fff_ffff {
        return Err("a pack over 2 GiB needs the large-offset table, which this index does not write".into());
    }
    let at_offset: BTreeMap<usize, usize> = objects.iter().enumerate().map(|(i, o)| (o.offset, i)).collect();
    let mut resolved: Vec<Option<Resolved>> = vec![None; objects.len()];
    let mut by_id: BTreeMap<[u8; 20], usize> = BTreeMap::new();
    // Passes until every object resolves: a delta resolves once its base has.
    let mut left = objects.len();
    while left > 0 {
        let mut progress = false;
        for (i, o) in objects.iter().enumerate() {
            if resolved[i].is_some() {
                continue;
            }
            let done = match &o.kind {
                Kind::Whole(t, data) => Some((*t, data.clone())),
                Kind::Ofs(base, delta) => {
                    let b = *at_offset.get(base).ok_or("an offset delta's base is not an object of the pack")?;
                    match &resolved[b] {
                        Some((t, data, _)) => Some((*t, apply_delta(data, delta)?)),
                        None => None,
                    }
                }
                Kind::Ref(id, delta) => match by_id.get(id).and_then(|b| resolved[*b].as_ref()) {
                    Some((t, data, _)) => Some((*t, apply_delta(data, delta)?)),
                    None => None,
                },
            };
            if let Some((t, data)) = done {
                let id = object_id(t, &data)?;
                by_id.insert(id, i);
                resolved[i] = Some((t, data, id));
                left -= 1;
                progress = true;
            }
        }
        if !progress {
            return Err(format!("{left} delta objects have no base in the pack (a thin pack)"));
        }
    }
    let mut rows: Vec<([u8; 20], u32, u32)> =
        objects.iter().zip(&resolved).map(|(o, r)| (r.as_ref().expect("resolved").2, o.crc, o.offset as u32)).collect();
    rows.sort_by_key(|r| r.0);
    if rows.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err("the pack holds an object twice".into());
    }
    let mut out = vec![0xff, b't', b'O', b'c', 0, 0, 0, 2];
    let mut fan = [0u32; 256];
    for r in &rows {
        fan[usize::from(r.0[0])] += 1;
    }
    let mut total = 0;
    for f in fan {
        total += f;
        out.extend(total.to_be_bytes());
    }
    rows.iter().for_each(|r| out.extend(r.0));
    rows.iter().for_each(|r| out.extend(r.1.to_be_bytes()));
    rows.iter().for_each(|r| out.extend(r.2.to_be_bytes()));
    out.extend(&pack[pack.len() - 20..]);
    let sum: [u8; 20] = Sha1::digest(&out).into();
    out.extend(sum);
    Ok(out)
}

/// The pack's file name stem, as git names it: `pack-` and the hex of its trailer.
pub fn pack_name(pack: &[u8]) -> String {
    let tail = &pack[pack.len().saturating_sub(20)..];
    format!("pack-{}", tail.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
        let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        o.stdout
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("graftyard-idx-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A repository whose history makes git delta one blob against another: a long file edited a line at a time, a
    /// tag, and a second branch.
    fn repo(name: &str) -> PathBuf {
        let d = scratch(name);
        git(&d, &["init", "-q", "-b", "main"]);
        let mut text: String = (0..400).map(|i| format!("line {i} of a file long enough to delta\n")).collect();
        for n in 0..6 {
            text = text.replacen(&format!("line {}", n * 50), &format!("LINE {n}"), 1);
            std::fs::write(d.join("f.txt"), &text).unwrap();
            git(&d, &["add", "f.txt"]);
            git(&d, &["-c", "user.name=a", "-c", "user.email=a@x", "commit", "-q", "-m", &format!("c{n}")]);
        }
        git(&d, &["-c", "user.name=a", "-c", "user.email=a@x", "tag", "-a", "v1", "-m", "v1"]);
        git(&d, &["branch", "side", "HEAD~2"]);
        d
    }

    /// The index matches `git index-pack`'s byte for byte, for offset deltas and for ref deltas.
    #[test]
    fn the_index_is_git_s_own_for_offset_and_ref_deltas() {
        let d = repo("deltas");
        for (case, flags) in [("ofs", vec!["--delta-base-offset"]), ("ref", vec![])] {
            let mut args = vec!["pack-objects", "--all", "--stdout", "-q", "--window=50"];
            args.extend(flags);
            let pack = git(&d, &args);
            let path = d.join(format!("{case}.pack"));
            std::fs::write(&path, &pack).unwrap();
            git(&d, &["index-pack", path.to_str().unwrap()]);
            let want = std::fs::read(d.join(format!("{case}.idx"))).unwrap();
            let got = index(&pack).unwrap();
            assert_eq!(got, want, "{case}: the index differs from git's");
            let deltas = String::from_utf8(git(&d, &["verify-pack", "-v", path.to_str().unwrap()])).unwrap();
            assert!(deltas.contains("chain length = 1"), "{case}: the pack holds deltas");
            assert_eq!(pack_name(&pack).len(), 45);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_damaged_or_thin_pack_is_refused() {
        let d = repo("bad");
        let pack = git(&d, &["pack-objects", "--all", "--stdout", "-q", "--delta-base-offset"]);
        let mut bad = pack.clone();
        bad[40] ^= 0xff;
        assert!(index(&bad).unwrap_err().contains("trailer"));
        assert!(index(b"PACK\0\0\0\x02").is_err());
        // A thin pack: the tip's objects with their bases left out.
        let tip = String::from_utf8(git(&d, &["rev-parse", "HEAD"])).unwrap();
        let input = format!("{}\n^{}~1\n", tip.trim(), tip.trim());
        let o = Command::new("git")
            .arg("-C")
            .arg(&d)
            .args(["pack-objects", "--revs", "--thin", "--stdout", "-q", "--delta-base-offset"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut c| {
                use std::io::Write;
                c.stdin.take().unwrap().write_all(input.as_bytes())?;
                c.wait_with_output()
            })
            .unwrap();
        assert!(index(&o.stdout).unwrap_err().contains("thin pack"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_delta_copies_and_inserts() {
        let base = b"0123456789";
        // Sizes 10 -> 7, copy 4 bytes from offset 2, insert "xyz".
        let delta = [10, 7, 0x80 | 0x01 | 0x10, 2, 4, 3, b'x', b'y', b'z'];
        assert_eq!(apply_delta(base, &delta).unwrap(), b"2345xyz");
        assert!(apply_delta(b"short", &delta).is_err());
        assert!(apply_delta(base, &[10, 7, 0x80 | 0x01 | 0x10, 8, 4]).is_err());
    }
}
