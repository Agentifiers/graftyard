//! The rows a fold tier is made of, and the store that holds them (`design/SHARED.md`, "Folds";
//! `design/DESIGN.md`, Shape, "Reused with the additions below").
//!
//! A tier is a set of tables. A row is a primary key and columns of SQLite's storage classes, so a Durable Object host
//! keeps each table as a SQLite table with real columns its list queries index, and tests keep it in a `MemStore`.
//! `Val`'s derived order is SQLite's for these classes (NULL, then integers, then text by BINARY collation, then blobs
//! by `memcmp`), so a scan returns rows in the order a SQLite primary key does.

use std::collections::BTreeMap;

use graftyard_types::Index;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Val {
    Null,
    Int(i64),
    Text(Box<str>),
    Blob(Box<[u8]>),
}

/// A primary key. A shorter key used as a scan's start sorts before every longer key it prefixes, as SQLite orders
/// `(a) >= (a, NULL)`, so scanning from a prefix starts at the prefix's first row.
pub type Key = Vec<Val>;

/// A row as stored: the index of the entry that last wrote it, and its columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    pub written: Index,
    pub cols: Vec<Val>,
}

/// One table of a tier: its name and its key columns, for the host's DDL. Besides its key a row has the index that
/// wrote it and its columns; the chain's tables store one column, the row's record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableDef {
    pub name: &'static str,
    pub key: &'static [&'static str],
}

/// The tables of one tier, in the order `fold_digest` and snapshots visit them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schema {
    pub tier: graftyard_types::Tier,
    pub tables: &'static [TableDef],
}

/// What a host implements: rows by table name and key. `scan` returns at most `limit` rows with key `>= from`, in
/// key order. Table names outside the schema (`META`, `undo_table`) hold the tier's own bookkeeping.
pub trait Store {
    fn get(&self, table: &str, key: &[Val]) -> Option<Stored>;
    fn put(&mut self, table: &str, key: Key, row: Stored);
    fn delete(&mut self, table: &str, key: &[Val]);
    fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Stored)>;
    /// Every row whose key starts with `prefix`, in key order, and no row past it. A store that can bound its read to
    /// the prefix does (`MemStore`, the site's `TierSql`): `scan` alone reads a whole batch from `prefix`, and a
    /// `pull_by_head` lookup for a branch with no pull request read up to 256 other pull requests' rows, four times a
    /// push (`tests/am1/results/b033-profile.md`; `decisions/DECISIONS.md`, "`exact-prefix`").
    fn prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Stored)> {
        prefix_by_scan(prefix, |from, n| self.scan(table, from, n))
    }
    /// Told of each row `apply` (`crate::tier::Writer`) or `seed` changes, with its old and new value, before the
    /// change: a host keeps a derived index of the tier this way without reading the row again.
    fn wrote(&mut self, _table: &str, _key: &[Val], _old: Option<&Stored>, _new: Option<&Stored>) {}
    /// Told that `apply` finished entry `index`, after its rows and meta row: a derived index kept by `wrote` now
    /// stands at `index` if it stood at `index - 1`.
    fn applied(&mut self, _index: Index) {}
    /// Deletes every row of `table`.
    fn clear(&mut self, table: &str) {
        loop {
            let rows = self.scan(table, &[], 512);
            if rows.is_empty() {
                return;
            }
            for (k, _) in rows {
                self.delete(table, &k);
            }
        }
    }
}

/// A store a fold value owns: a `MemStore`, or a host's handle on its own tables, which clones as another handle on the
/// same tables. A fold that holds `Box<dyn TierStore>` so runs unchanged in tests and on a Durable Object.
pub trait TierStore: Store + std::fmt::Debug {
    fn clone_box(&self) -> Box<dyn TierStore>;
    /// The concrete store, for a host that reads its own tables beside the trait (a search index).
    fn as_any(&self) -> &dyn std::any::Any;
    /// Whether the tier has caught up and `apply` writes it. A host's metadata tier loads lazily: until it has, a
    /// fold applies the core tier alone, and a command that reads the metadata tier is refused.
    fn loaded(&self) -> bool {
        true
    }
}

/// A boxed tier is a store, so `&Box<dyn TierStore>` reads as `&dyn Read`.
impl Store for Box<dyn TierStore> {
    fn get(&self, table: &str, key: &[Val]) -> Option<Stored> {
        (**self).get(table, key)
    }
    fn put(&mut self, table: &str, key: Key, row: Stored) {
        (**self).put(table, key, row)
    }
    fn delete(&mut self, table: &str, key: &[Val]) {
        (**self).delete(table, key)
    }
    fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Stored)> {
        (**self).scan(table, from, limit)
    }
    fn prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Stored)> {
        (**self).prefix(table, prefix)
    }
    fn wrote(&mut self, table: &str, key: &[Val], old: Option<&Stored>, new: Option<&Stored>) {
        (**self).wrote(table, key, old, new)
    }
    fn applied(&mut self, index: Index) {
        (**self).applied(index)
    }
    fn clear(&mut self, table: &str) {
        (**self).clear(table)
    }
}

impl Clone for Box<dyn TierStore> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

impl TierStore for MemStore {
    fn clone_box(&self) -> Box<dyn TierStore> {
        Box::new(self.clone())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The in-memory store tests use. One made by `MemStore::of` holds only its schema's tables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemStore(pub BTreeMap<String, BTreeMap<Key, Stored>>, Option<Schema>);

impl MemStore {
    /// A store of one tier: any table outside `schema`, its undo tables, `META` and `DIGESTS` panics, as a site
    /// member's `TierSql` does. A store that answered such a read with no rows hid F203 natively: a base's `dep` read
    /// listed a metadata table in its core tier and panicked only hosted (`decisions/OPEN-QUESTIONS.md`, F203).
    pub fn of(schema: Schema) -> MemStore {
        MemStore(BTreeMap::new(), Some(schema))
    }

    fn check(&self, table: &str) {
        let Some(s) = &self.1 else { return };
        let base = table.strip_suffix("~undo").unwrap_or(table);
        if table != META && table != crate::tier::DIGESTS && !s.tables.iter().any(|t| t.name == base) {
            panic!("table {table} is not in the {:?} tier", s.tier);
        }
    }
}

impl Store for MemStore {
    fn get(&self, table: &str, key: &[Val]) -> Option<Stored> {
        self.check(table);
        self.0.get(table)?.get(key).cloned()
    }
    fn put(&mut self, table: &str, key: Key, row: Stored) {
        self.check(table);
        self.0.entry(table.to_owned()).or_default().insert(key, row);
    }
    fn delete(&mut self, table: &str, key: &[Val]) {
        self.check(table);
        if let Some(t) = self.0.get_mut(table) {
            t.remove(key);
        }
    }
    fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Stored)> {
        self.check(table);
        let Some(t) = self.0.get(table) else { return Vec::new() };
        t.range(from.to_vec()..).take(limit).map(|(k, v)| (k.clone(), v.clone())).collect()
    }
    fn prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Stored)> {
        self.check(table);
        let Some(t) = self.0.get(table) else { return Vec::new() };
        t.range(prefix.to_vec()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// `prefix` over a store that can only `scan`: batches from `prefix` until a key leaves it. Each batch past the first
/// starts at the last key read, which it reads again and skips.
pub fn prefix_by_scan<V>(prefix: &[Val], mut scan: impl FnMut(&[Val], usize) -> Vec<(Key, V)>) -> Vec<(Key, V)> {
    let mut out: Vec<(Key, V)> = Vec::new();
    let mut from = prefix.to_vec();
    loop {
        let batch = scan(&from, 256);
        let full = batch.len() == 256;
        for (k, v) in batch {
            if !k.starts_with(prefix) {
                return out;
            }
            if out.last().is_some_and(|(l, _)| *l == k) {
                continue;
            }
            from = k.clone();
            out.push((k, v));
        }
        if !full {
            return out;
        }
    }
}

/// The tier's own row: `applied`, the digest of entry `applied`, its `at`, the row-hash accumulator, and the running
/// snapshot's `to`.
pub const META: &str = "_fold";

/// The `snap_undo` rows of `table` (`design/DESIGN.md`, Shape, Packs).
pub fn undo_table(table: &str) -> String {
    format!("{table}~undo")
}

/// Reads over a tier, or over a tier with an entry's earlier events on top.
pub trait Read {
    fn get(&self, table: &str, key: &[Val]) -> Option<Vec<Val>>;
    fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Vec<Val>)>;

    /// Every row whose key starts with `prefix`, in key order. A view over a store forwards to the store's own
    /// `Store::prefix`, which reads no row past the prefix; this default reads whole batches with `scan`.
    fn prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Vec<Val>)> {
        prefix_by_scan(prefix, |from, n| self.scan(table, from, n))
    }
}

/// Writes. `apply` and a `decide` scratch view run the same write code through this trait, so they never diverge.
pub trait Rows: Read {
    fn put(&mut self, table: &str, key: Key, cols: Vec<Val>);
    fn delete(&mut self, table: &str, key: &[Val]);
    /// The index of the entry that last wrote the row, where the store keeps it: `apply`'s writer does, a `decide`
    /// scratch view does not.
    fn written(&self, _table: &str, _key: &[Val]) -> Option<graftyard_types::Index> {
        None
    }
}

/// A tier with uncommitted writes on top: the scratch view `decide` and `verify` run on, then drop.
pub struct Overlay<'a, R: Read + ?Sized> {
    base: &'a R,
    over: BTreeMap<(String, Key), Option<Vec<Val>>>,
}

impl<'a, R: Read + ?Sized> Overlay<'a, R> {
    pub fn new(base: &'a R) -> Self {
        Overlay { base, over: BTreeMap::new() }
    }
}

impl<R: Read + ?Sized> Read for Overlay<'_, R> {
    fn get(&self, table: &str, key: &[Val]) -> Option<Vec<Val>> {
        match self.over.get(&(table.to_owned(), key.to_vec())) {
            Some(v) => v.clone(),
            None => self.base.get(table, key),
        }
    }

    /// Fetches enough base rows that the overlay's deletes cannot leave fewer than `limit`, so any row past the last
    /// fetched base row sorts after `limit` visible ones and is cut. Overlay rows are taken until `limit` of them are
    /// visible: any later one sorts after `limit` visible rows. Without that bound each scan copied the whole overlay
    /// past `from`, and a 2,000-push entry's `decide` took 0.4 s natively in name-conflict scans (BF-20).
    fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Vec<Val>)> {
        let lo = (table.to_owned(), from.to_vec());
        let mut visible = 0;
        let mine: Vec<(&Key, &Option<Vec<Val>>)> = self
            .over
            .range(lo..)
            .take_while(|((t, _), v)| {
                let more = t == table && visible < limit;
                visible += usize::from(more && v.is_some());
                more
            })
            .map(|((_, k), v)| (k, v))
            .collect();
        let deletes = mine.iter().filter(|(_, v)| v.is_none()).count();
        let mut merged: BTreeMap<Key, Vec<Val>> = self.base.scan(table, from, limit + deletes).into_iter().collect();
        for (k, v) in mine {
            match v {
                Some(v) => merged.insert(k.clone(), v.clone()),
                None => merged.remove(k),
            };
        }
        merged.into_iter().take(limit).collect()
    }

    /// The base's rows under `prefix` with the overlay's writes under it merged in: neither side reads past it.
    fn prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Vec<Val>)> {
        let mut merged: BTreeMap<Key, Vec<Val>> = self.base.prefix(table, prefix).into_iter().collect();
        let lo = (table.to_owned(), prefix.to_vec());
        for ((_, k), v) in self.over.range(lo..).take_while(|((t, k), _)| t == table && k.starts_with(prefix)) {
            match v {
                Some(v) => merged.insert(k.clone(), v.clone()),
                None => merged.remove(k),
            };
        }
        merged.into_iter().collect()
    }
}

impl<R: Read + ?Sized> Rows for Overlay<'_, R> {
    fn put(&mut self, table: &str, key: Key, cols: Vec<Val>) {
        self.over.insert((table.to_owned(), key), Some(cols));
    }
    fn delete(&mut self, table: &str, key: &[Val]) {
        self.over.insert((table.to_owned(), key.to_vec()), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A schema store serves its tables, their undo tables and the tier's bookkeeping, and panics on any other table,
    /// as a site member's `TierSql` does (F203).
    #[test]
    fn a_schema_store_refuses_a_table_outside_its_tier() {
        const S: Schema = Schema { tier: graftyard_types::Tier::Core, tables: &[TableDef { name: "t", key: &["k"] }] };
        let mut s = MemStore::of(S);
        let row = Stored { written: Index(1), cols: vec![] };
        for t in ["t", "t~undo", META, crate::tier::DIGESTS] {
            s.put(t, vec![Val::Int(1)], row.clone());
            assert_eq!(Store::prefix(&s, t, &[]).len(), 1, "{t}");
        }
        let other = std::panic::catch_unwind(|| Store::prefix(&MemStore::of(S), "other", &[]));
        assert!(other.is_err(), "a table outside the tier answered");
        assert!(
            Store::prefix(&MemStore::default(), "other", &[]).is_empty(),
            "a store with no schema answers any table"
        );
    }

    /// An overlay's scan is the base with the overlay's writes merged in, from `from`, cut at `limit`, whatever mix of
    /// puts and deletes either side holds.
    #[test]
    fn an_overlay_scan_is_the_merged_rows_cut_at_limit() {
        let mut x: u64 = 7;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..300 {
            let mut base = MemStore::default();
            for _ in 0..next(20) {
                let k = next(40) as i64;
                base.put("t", vec![Val::Int(k)], Stored { written: Index(1), cols: vec![Val::Int(k)] });
            }
            let mut o = Overlay::new(&base as &dyn Read);
            let mut want: BTreeMap<Key, Vec<Val>> = Read::scan(&base, "t", &[], 100).into_iter().collect();
            for _ in 0..next(30) {
                let k = vec![Val::Int(next(40) as i64)];
                if next(3) == 0 {
                    o.delete("t", &k);
                    want.remove(&k);
                } else {
                    let v = vec![Val::Int(-(next(9) as i64))];
                    o.put("t", k.clone(), v.clone());
                    want.insert(k, v);
                }
            }
            let from = vec![Val::Int(next(45) as i64)];
            let limit = 1 + next(10) as usize;
            let got = o.scan("t", &from, limit);
            let expect: Vec<(Key, Vec<Val>)> =
                want.range(from.clone()..).take(limit).map(|(k, v)| (k.clone(), v.clone())).collect();
            assert_eq!(got, expect, "from {from:?} limit {limit}");
        }
    }

    /// `prefix` on a store and on an overlay over it answers exactly the rows `prefix_by_scan` finds, for two-column
    /// keys whose first column repeats, under any mix of the overlay's puts and deletes, including writes just outside
    /// the prefix.
    #[test]
    fn prefix_is_the_scanned_rows_under_the_prefix() {
        let mut x: u64 = 11;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let key = |a: u64, b: u64| vec![Val::Int(a as i64), Val::Int(b as i64)];
        for _ in 0..500 {
            let mut base = MemStore::default();
            for _ in 0..next(40) {
                let k = key(next(6), next(20));
                base.put("t", k.clone(), Stored { written: Index(1), cols: k });
            }
            let mut o = Overlay::new(&base as &dyn Read);
            for _ in 0..next(20) {
                let k = key(next(6), next(20));
                if next(3) == 0 {
                    o.delete("t", &k);
                } else {
                    o.put("t", k, vec![Val::Int(-1)]);
                }
            }
            let p = match next(3) {
                0 => vec![],
                1 => vec![Val::Int(next(6) as i64)],
                _ => key(next(6), next(20)),
            };
            let scan_base = prefix_by_scan(&p, |f, n| Read::scan(&base, "t", f, n));
            assert_eq!(Read::prefix(&base, "t", &p), scan_base, "store, prefix {p:?}");
            let scan_over = prefix_by_scan(&p, |f, n| o.scan("t", f, n));
            assert_eq!(o.prefix("t", &p), scan_over, "overlay, prefix {p:?}");
        }
    }
}
