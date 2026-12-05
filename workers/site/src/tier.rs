//! A fold tier in the member's own SQLite (`design/SHARED.md`, "Folds"; `design/DESIGN.md`, Stack, Durable Objects:
//! "folds (SQLite and FTS5)").
//!
//! - Tables. Each table of a tier's `Schema` is a SQLite table `<t>_<name>` (`t` is `c` for Core, `m` for Metadata)
//!   with its key columns as real columns under a composite primary key, `written`, and `v`, the row's columns in
//!   postcard. A table with no key holds one row. Beside them, per tier: the meta row (`<t>__fold`), one `snap_undo`
//!   table per schema table (`<t>_<name>__undo`), and `<t>__digest`, the tier's digest after each recent entry. The
//!   DDL comes from the schema (`ddl`), so a schema change is a new table set, never an `ALTER`.
//! - Writes. `apply` writes through a `TierSql` handle, which buffers them. `seal` turns the buffer into statements
//!   for the input's one transaction (`host::SqlStore`, `Write::Apply`), so a tier's rows land with the `raft_state`
//!   row that says they applied, or not at all. Reads see the buffer and every sealed batch until the transaction
//!   ran (`flushed`).
//! - Read memo. A stored row or prefix read once is kept (`Memo`) and answered from memory until `flushed`, `clear`,
//!   a change of `loaded`, or any transaction the isolate starts (`crate::txn::generation`) drops it. Its invariant:
//!   a stored row differs from its memoized value only while the row is in this handle's open or sealed buffers,
//!   which every read merges on top. Every writer of a tier's tables either goes through a clone of this handle and
//!   `flushed`, or runs a transaction, or writes the tier while it is unloaded (`decisions/DECISIONS.md`,
//!   "`read-memo`", lists them). A refused read is never kept, and nothing is kept while the tier is unloaded. A
//!   leader's entry read 471 fold rows on B0-33's mix and only 142 distinct ones, and each hosted read costs 0.13 to
//!   0.58 ms (`tests/am1/results/b033-applyprice.md`).
//! - Storage loss. `Store`'s reads cannot fail, so a read SQLite refuses ("Network connection lost" when the object
//!   has moved) marks the tier `lost` and answers no row, logged with its cause. The host checks `lost` before any
//!   input's writes or outputs, or any reply, leave, and resets the object as it does on a failed write
//!   (`host::Host::fail`). It never panics: a panic rebuilds the wasm instance, which resets every member in the
//!   isolate (F47).
//! - Search. The metadata tier keeps two FTS5 tables over issue and pull request titles and bodies, and comment bodies
//!   (`m_issue_fts`, `m_comment_fts`). `seal` writes them in the same transaction, from the rows it writes, so search
//!   has no lag behind the fold. They are derived: not in `fold_digest`, not in a snapshot.
//! - Named accounts. Each tier keeps the accounts its rows name (`graftyard_api::hosted::NamedIndex`) in memory and
//!   in `<t>__named` beside its tables (`NamedKeep`), so a new boot reads a few rows instead of scanning the tier.
//!   Derived too: not in `fold_digest`, not in a snapshot, and built again from the rows whenever its mark is missing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use graftyard_api::hosted::{NAMED_VERSION, NamedIndex, named_change, names};
use graftyard_fold::{DIGESTS, Key, META, Schema, Store, Stored, TierStore, Val, undo_table};
use graftyard_types::{AccountId, DbId, Index, Tier};
use worker::{SqlStorage, SqlStorageValue};

use crate::family::Stmt;

type Rows = BTreeMap<(String, Key), Option<Stored>>;

/// Rows one tier's read memo keeps at most [guess]: a B0-33 entry read 142 distinct (query, args) pairs, about a
/// thousand rows with its lease and pull request prefixes.
pub const MEMO_ROWS: usize = 4_096;
/// Bytes every read memo of the isolate keeps together, as `buffered` counts them [guess]. An isolate holds many
/// members against one 128 MB limit (`tests/am1/results/lm1-memory.md`), so the memos' share is fixed per isolate.
pub const MEMO_ISOLATE_BYTES: usize = 8 << 20;

thread_local!(static MEMO_TOTAL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// Stored answers read since the tier's tables last changed outside its buffers: `sql_get`'s by (table, key) and
/// `sql_prefix`'s by (table, prefix), each without the buffered writes, which every read merges on top.
#[derive(Default)]
struct Memo {
    /// `crate::txn::generation()` when the memo started.
    generation: u64,
    gets: HashMap<(String, Key), Option<Stored>>,
    prefixes: HashMap<(String, Key), Vec<(Key, Stored)>>,
    rows: usize,
    bytes: usize,
}

fn val_bytes(v: &Val) -> usize {
    match v {
        Val::Null => 1,
        Val::Int(_) => 8,
        Val::Text(t) => t.len(),
        Val::Blob(b) => b.len(),
    }
}

fn row_bytes(k: &Key, s: &Stored) -> usize {
    8 + k.iter().map(val_bytes).sum::<usize>() + s.cols.iter().map(val_bytes).sum::<usize>()
}

impl Memo {
    fn fresh() -> Memo {
        let mut m = Memo::default();
        m.generation = crate::txn::generation();
        m
    }

    /// Whether `rows` more rows of `bytes` fit this memo's rows and the isolate's bytes, counting them if so.
    fn room(&mut self, rows: usize, bytes: usize) -> bool {
        let total = MEMO_TOTAL.with(std::cell::Cell::get);
        if self.rows + rows > MEMO_ROWS || total + bytes > MEMO_ISOLATE_BYTES {
            return false;
        }
        MEMO_TOTAL.with(|t| t.set(total + bytes));
        self.rows += rows;
        self.bytes += bytes;
        true
    }
}

/// A dropped memo gives its bytes back to the isolate's share.
impl Drop for Memo {
    fn drop(&mut self) {
        MEMO_TOTAL.with(|t| t.set(t.get().saturating_sub(self.bytes)));
    }
}

/// The bytes every read memo of the isolate holds (`/stats` `memSplit`).
pub fn memo_isolate_bytes() -> usize {
    MEMO_TOTAL.with(std::cell::Cell::get)
}

/// How a sealed row is indexed for search: the statements that bring the FTS5 tables in line with it.
pub type Fts = fn(table: &str, key: &Key, row: Option<&Stored>) -> Vec<Stmt>;

struct Inner {
    sql: SqlStorage,
    tier: Tier,
    /// The tables' name prefix: `""` for the member's fold, `SCRATCH` for a load's tables (`sql_name_in`).
    prefix: &'static str,
    /// Key arity of every table this tier writes, by fold name.
    arity: HashMap<String, usize>,
    open: Rows,
    /// Whether `apply` writes this tier: false while a metadata tier loads (`crate::snap::load_meta`).
    loaded: bool,
    /// Batches sealed into statements whose transaction has not run, oldest first.
    sealed: Vec<Rows>,
    fts: Option<Fts>,
    /// A read SQLite refused, with its cause: everything read since may be missing rows. Reads borrow `Inner`
    /// shared, so this has its own cell.
    lost: RefCell<Option<String>>,
    /// Test installs: the next stored read runs against a table that does not exist, so SQLite refuses it.
    #[cfg(feature = "test-faults")]
    fail_read: std::cell::Cell<bool>,
    /// Test installs (L0-16): every read of this tier, stored or buffered, while it is held unloaded.
    #[cfg(feature = "test-faults")]
    reads: std::cell::Cell<u64>,
    #[cfg(feature = "test-faults")]
    held_unloaded: bool,
    /// The accounts this tier's rows name, kept by `apply` once built or read (`named`), and its stored copy.
    named: NamedKeep,
    /// The read memo (`Memo`). Reads borrow `Inner` shared, so it has its own cell.
    memo: RefCell<Memo>,
    /// Test installs and the leaderprof bed: whether reads use the memo (`set_memo`).
    #[cfg(feature = "test-faults")]
    memo_on: bool,
    /// Test installs: stored reads that ran in SQLite, and those the memo answered (`/stats` `foldReads`).
    #[cfg(feature = "test-faults")]
    counts: std::cell::Cell<(u64, u64)>,
}

/// A handle on one tier's tables. Clones share the tables and the write buffer, so the fold, the snapshot writer, and
/// the host see one tier.
#[derive(Clone)]
pub struct TierSql(Rc<RefCell<Inner>>);

impl std::fmt::Debug for TierSql {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TierSql({:?})", self.0.borrow().tier)
    }
}

fn prefix(t: Tier) -> &'static str {
    match t {
        Tier::Core => "c",
        Tier::Metadata => "m",
    }
}

/// The SQL name of a fold table: `<t>_<name>`, with `~` (the undo suffix) as `__`.
pub fn sql_name(t: Tier, table: &str) -> String {
    sql_name_in("", t, table)
}

/// The prefix of the tables a snapshot install or a fold audit loads into (`crate::load`): `i` before the member's
/// own names, so a load never touches the fold the member serves from until the install swaps them.
pub const SCRATCH: &str = "i";

/// A fold table's name under a prefix.
pub fn sql_name_in(pre: &str, t: Tier, table: &str) -> String {
    format!("{pre}{}_{}", prefix(t), table.replace('~', "__"))
}

/// The metadata tier's FTS5 tables under a prefix: issues, then comments.
fn fts_names(pre: &str) -> (String, String) {
    (format!("{pre}m_issue_fts"), format!("{pre}m_comment_fts"))
}

/// The table that holds a tier's stored `NamedIndex` under a prefix (`NamedKeep`): `<pre><t>__named`, one row per
/// account a row names, with how many name it, and the mark row.
fn named_table(pre: &str, t: Tier) -> String {
    sql_name_in(pre, t, "_named")
}

/// The key of the row that says the stored counts follow the tier's durable rows, under this release's meaning of
/// them; its count is the tier's `applied` when they were last stored. No account has a negative id, and a copy kept
/// under another `NAMED_VERSION` has its mark under another key.
const NAMED_MARK: i64 = -NAMED_VERSION;

/// A tier's `NamedIndex` and the copy stored beside its tables (`named_table`), which a new boot reads instead of
/// scanning the tier: at about 422 MB that scan took 1.5 s of each follower's first write read after a boot
/// (`decisions/DECISIONS.md`, "`named-stored`"). The stored counts are those of the tier's durable rows while the
/// mark row is there and names the tier's `applied`:
/// - `seal` writes the counts `apply` moved since the last seal, and the mark at the index they reached, in the same
///   transaction as the rows, while the index is kept; while it is not, a batch that writes any row of a naming table
///   deletes the mark in that transaction. A release that keeps no copy (a swap-back) moves `applied` past the mark.
/// - an index built from the rows is written whole (`built`): at once when no write of the tier is buffered, so it
///   holds only durable rows, else with the next seal, which commits with or after every row it counted.
/// - a handle that opens over a marked copy keeps the index from its first entry (`open`).
///
/// Tables changed other than through a handle's `apply` replace or drop the copy with them (`swap_in`, `drop_live`),
/// and a handle that restores rows without the index (a split child's) deletes the mark by the rule above.
#[derive(Default)]
pub struct NamedKeep {
    index: NamedIndex,
    /// Accounts whose count `apply` moved since the last seal.
    moved: BTreeSet<AccountId>,
    /// Whether a row of a naming table was buffered since the last seal.
    dirty: bool,
    /// Whether the next seal writes the whole index (`built` with writes buffered).
    whole: bool,
    /// The index the stored mark names, as far as this handle knows.
    stored_at: Option<Index>,
    /// `wrote` calls on naming tables whose `put` or `delete` has not come yet. A naming row buffered with none is
    /// written other than by `apply` (a snapshot's restore), so the index no longer follows the rows.
    announced: u32,
}

impl NamedKeep {
    /// Over the stored copy's rows, (account or `NAMED_MARK`, count), of a tier standing at `applied`: kept from
    /// here if the mark is there and names `applied`.
    pub fn open(rows: impl IntoIterator<Item = (i64, i64)>, applied: Index) -> NamedKeep {
        let (mut mark, mut counts) = (false, Vec::new());
        for (k, n) in rows {
            match k {
                NAMED_MARK => mark = u64::try_from(n).is_ok_and(|n| n == applied.0),
                k if k > 0 && n > 0 => counts.push((AccountId(DbId(k)), n as u32)),
                _ => {}
            }
        }
        if !mark {
            return NamedKeep::default();
        }
        NamedKeep { index: NamedIndex::from_counts(applied, counts), stored_at: Some(applied), ..NamedKeep::default() }
    }

    /// A row of `table` was buffered (`Store::put`, `Store::delete`).
    pub fn touched(&mut self, table: &str) {
        if !names(table) {
            return;
        }
        self.dirty = true;
        match self.announced.checked_sub(1) {
            Some(n) => self.announced = n,
            None => {
                self.index = NamedIndex::default();
                self.moved.clear();
                self.whole = false;
            }
        }
    }

    /// `Store::wrote`.
    pub fn wrote(&mut self, table: &str, key: &[Val], old: Option<&Stored>, new: Option<&Stored>) {
        self.announced += u32::from(names(table));
        if self.index.kept()
            && let Some((from, to)) = named_change(table, key, old, new)
        {
            self.index.moved(from, to);
            self.moved.extend(from.into_iter().chain(to));
        }
    }

    /// `Store::applied`.
    pub fn applied(&mut self, index: Index) {
        self.index.applied(index);
    }

    pub fn index(&self) -> &NamedIndex {
        &self.index
    }

    /// The statements that bring the stored copy in `t` in line with this seal's rows.
    pub fn seal(&mut self, t: &str, stmts: &mut Vec<Stmt>) {
        let (dirty, moved, whole) =
            (std::mem::take(&mut self.dirty), std::mem::take(&mut self.moved), std::mem::take(&mut self.whole));
        let Some(at) = self.index.at() else {
            if dirty {
                stmts.push((leak(format!("DELETE FROM \"{t}\" WHERE k = ?")), vec![NAMED_MARK.into()]));
                self.stored_at = None;
            }
            return;
        };
        if whole {
            stmts.extend(self.whole(t));
            return;
        }
        for a in moved {
            stmts.push(match self.index.count(a) {
                0 => (leak(format!("DELETE FROM \"{t}\" WHERE k = ?")), vec![a.0.0.into()]),
                n => (
                    leak(format!(
                        "INSERT INTO \"{t}\" (k, n) VALUES (?, ?) ON CONFLICT (k) DO UPDATE SET n = excluded.n"
                    )),
                    vec![a.0.0.into(), i64::from(n).into()],
                ),
            });
        }
        if self.stored_at != Some(at) {
            stmts.push(self.mark(t, at));
        }
    }

    /// The mark at `at`.
    fn mark(&mut self, t: &str, at: Index) -> Stmt {
        self.stored_at = Some(at);
        let q = leak(format!("INSERT INTO \"{t}\" (k, n) VALUES (?, ?) ON CONFLICT (k) DO UPDATE SET n = excluded.n"));
        (q, vec![NAMED_MARK.into(), (at.0 as i64).into()])
    }

    /// An index built from the rows of the tier, buffered writes included. With `now` (no write of the tier is
    /// buffered or sealed), the statements that store it, to run at once; otherwise the next seal stores it.
    pub fn built(&mut self, index: NamedIndex, t: &str, now: bool) -> Vec<Stmt> {
        self.index = index;
        self.moved.clear();
        self.whole = !now;
        if now { self.whole(t) } else { Vec::new() }
    }

    /// The whole copy: every row dropped, then each count, then the mark at the index they stand at.
    fn whole(&mut self, t: &str) -> Vec<Stmt> {
        let Some(at) = self.index.at() else { return Vec::new() };
        let put = leak(format!("INSERT INTO \"{t}\" (k, n) VALUES (?, ?)"));
        let mut out = vec![(leak(format!("DELETE FROM \"{t}\"")), vec![])];
        out.extend(self.index.counts().map(|(a, n)| (put, vec![a.0.0.into(), i64::from(n).into()])));
        out.push(self.mark(t, at));
        out
    }
}

/// Statements are `&'static str`; a tier has a fixed set of tables, so each distinct statement is leaked once.
fn leak(s: String) -> &'static str {
    thread_local!(static SEEN: RefCell<HashMap<String, &'static str>> = RefCell::new(HashMap::new()));
    SEEN.with(|m| *m.borrow_mut().entry(s.clone()).or_insert_with(|| Box::leak(s.into_boxed_str())))
}

fn cols(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("k{i}")).collect()
}

/// The tables of a tier and of its bookkeeping, with their key arity.
fn tables(schema: &Schema) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for t in schema.tables {
        out.push((t.name.to_owned(), t.key.len()));
        out.push((undo_table(t.name), t.key.len()));
    }
    out.push((META.to_owned(), 0));
    out.push((DIGESTS.to_owned(), 1));
    out
}

/// The DDL of a tier: one table per schema table and per undo table, the meta row, the digest ring, and the stored
/// named accounts (`NamedKeep`); and for the metadata tier its FTS5 tables.
pub fn ddl(schema: &Schema, pre: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (name, n) in tables(schema) {
        out.push(create(&sql_name_in(pre, schema.tier, &name), n));
    }
    out.push(format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" (k INTEGER PRIMARY KEY, n INTEGER NOT NULL)",
        named_table(pre, schema.tier)
    ));
    if schema.tier == Tier::Metadata {
        let (issue, comment) = fts_names(pre);
        out.push(format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS {issue} USING fts5(title, body, content='', contentless_delete=1)"
        ));
        out.push(format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS {comment} USING fts5(body, content='', contentless_delete=1)"
        ));
    }
    out
}

/// The member's own tables of a tier, its stored named accounts, and for the metadata tier its FTS5 tables: what an
/// installing split parent drops (`crate::load`).
pub fn live_tables(schema: &Schema) -> Vec<String> {
    let mut out: Vec<String> = tables(schema).into_iter().map(|(name, _)| sql_name(schema.tier, &name)).collect();
    out.push(named_table("", schema.tier));
    if schema.tier == Tier::Metadata {
        let (issue, comment) = fts_names("");
        out.extend([issue, comment]);
    }
    out
}

/// One of `live_tables`, dropped and made again empty in the metadata tier's shape.
pub fn drop_live(table: &str) -> Vec<&'static str> {
    let schema = graftyard_git::tiers::METADATA;
    let make = ddl(&schema, "")
        .into_iter()
        .find(|q| q.contains(&format!("\"{table}\" ")) || q.contains(&format!(" {table} ")));
    std::iter::once(leak(format!("DROP TABLE IF EXISTS \"{table}\""))).chain(make.map(leak)).collect()
}

/// Drops a load's scratch tables of a tier, one statement each.
pub fn drop_scratch(schema: &Schema) -> Vec<String> {
    let mut out: Vec<String> = tables(schema)
        .into_iter()
        .map(|(name, _)| format!("DROP TABLE IF EXISTS \"{}\"", sql_name_in(SCRATCH, schema.tier, &name)))
        .collect();
    out.push(format!("DROP TABLE IF EXISTS \"{}\"", named_table(SCRATCH, schema.tier)));
    if schema.tier == Tier::Metadata {
        let (issue, comment) = fts_names(SCRATCH);
        out.push(format!("DROP TABLE IF EXISTS {issue}"));
        out.push(format!("DROP TABLE IF EXISTS {comment}"));
    }
    out
}

/// The statements that make a load's scratch tables the member's fold: each of the tier's tables, its stored named
/// accounts, and the metadata tier's FTS5 tables, dropped and replaced by its scratch twin. They run inside the install's transaction
/// (`host::SqlStore`, `Write::Install`).
pub fn swap_in(schema: &Schema) -> Vec<&'static str> {
    let mut pairs: Vec<(String, String)> = tables(schema)
        .into_iter()
        .map(|(name, _)| (sql_name(schema.tier, &name), sql_name_in(SCRATCH, schema.tier, &name)))
        .collect();
    // The loaded tier's own copy, which no load writes but a mark's delete: the member's copy counted other rows.
    pairs.push((named_table("", schema.tier), named_table(SCRATCH, schema.tier)));
    if schema.tier == Tier::Metadata {
        let (live, scratch) = (fts_names(""), fts_names(SCRATCH));
        pairs.push((live.0, scratch.0));
        pairs.push((live.1, scratch.1));
    }
    let mut out = Vec::new();
    for (live, scratch) in pairs {
        out.push(leak(format!("DROP TABLE IF EXISTS \"{live}\"")));
        out.push(leak(format!("ALTER TABLE \"{scratch}\" RENAME TO \"{live}\"")));
    }
    out
}

fn create(t: &str, n: usize) -> String {
    if n == 0 {
        return format!(
            "CREATE TABLE IF NOT EXISTS \"{t}\" (one INTEGER PRIMARY KEY CHECK (one = 0), written INTEGER NOT NULL, v BLOB NOT NULL)"
        );
    }
    let k = cols(n).join(", ");
    format!("CREATE TABLE IF NOT EXISTS \"{t}\" ({k}, written INTEGER NOT NULL, v BLOB NOT NULL, PRIMARY KEY ({k}))")
}

/// `CREATE TABLE IF NOT EXISTS` keeps a table whose key the schema has since changed: M2-WP2 gave `check_run`,
/// `check_suite`, and `status` new keys after the BF-20 members were seeded, and the snapshot alarm's first scan of
/// `m_check_run` failed with `no such column: k1`, panicked, and reset every member in the isolate
/// (`tests/m2/results/m2-wp1.md`, "2026-11-04"). An empty table of the old shape is made again in the new one; a table
/// that holds rows of the old shape refuses the restore, since its rows need a refold, not a rename.
pub fn reshape(sql: &SqlStorage, schema: &Schema) -> worker::Result<Vec<String>> {
    let mut made = Vec::new();
    for (name, n) in tables(schema) {
        let t = sql_name(schema.tier, &name);
        // Each cursor is read to its end before the next statement: an open one holds the table, and `DROP TABLE`
        // under it fails with SQLITE_LOCKED.
        let have: Vec<String> = sql
            .exec(&format!("SELECT name FROM pragma_table_info('{t}') ORDER BY cid"), None)?
            .raw()
            .map(|r| crate::host::text(&r?[0]).map(str::to_owned))
            .collect::<worker::Result<_>>()?;
        if have == columns(n) {
            continue;
        }
        // A table this release adds, or a member's first restore: nothing to keep. Reading it would fail with "no
        // such table" and refuse the restore of every member of the family (M2-WP5's first deploy did that).
        if have.is_empty() {
            sql.exec(&create(&t, n), None)?;
            made.push(t);
            continue;
        }
        let rows: Vec<_> = sql.exec(&format!("SELECT 1 FROM \"{t}\" LIMIT 1"), None)?.raw().collect();
        if !rows.is_empty() {
            return Err(worker::Error::RustError(format!("fold table {t} holds rows keyed {have:?}, not {n} columns")));
        }
        sql.exec(&format!("DROP TABLE \"{t}\""), None)?;
        sql.exec(&create(&t, n), None)?;
        made.push(t);
    }
    Ok(made)
}

/// The columns `create` gives a table with an `n`-column key, in order.
fn columns(n: usize) -> Vec<String> {
    let key = if n == 0 { vec!["one".into()] } else { cols(n) };
    key.into_iter().chain(["written".into(), "v".into()]).collect()
}

pub fn to_sql(v: &Val) -> SqlStorageValue {
    match v {
        Val::Null => SqlStorageValue::Null,
        Val::Int(i) => SqlStorageValue::Integer(*i),
        Val::Text(s) => SqlStorageValue::String(s.to_string()),
        Val::Blob(b) => SqlStorageValue::Blob(b.to_vec()),
    }
}

fn from_sql(v: SqlStorageValue) -> Val {
    match v {
        SqlStorageValue::Null => Val::Null,
        SqlStorageValue::Boolean(b) => Val::Int(i64::from(b)),
        SqlStorageValue::Integer(i) => Val::Int(i),
        SqlStorageValue::Float(f) => Val::Int(f as i64),
        SqlStorageValue::String(s) => Val::Text(s.into()),
        SqlStorageValue::Blob(b) => Val::Blob(b.into()),
    }
}

/// A stored row's index and columns. `Err` names what did not decode, such as a row written under another layout of
/// the columns; the caller treats it as a refused read (`Inner::refused`), never a panic.
fn row_of(written: SqlStorageValue, v: SqlStorageValue) -> Result<Stored, String> {
    let written = match written {
        SqlStorageValue::Integer(i) => Index(i as u64),
        SqlStorageValue::Float(f) => Index(f as u64),
        other => return Err(format!("index is {other:?}")),
    };
    let cols = match v {
        SqlStorageValue::Blob(b) => postcard::from_bytes(&b).map_err(|e| format!("columns: {e}"))?,
        other => return Err(format!("columns are {other:?}")),
    };
    Ok(Stored { written, cols })
}

impl TierSql {
    /// A handle on `schema`'s tables in `sql`, which `ddl` has created.
    pub fn new(sql: SqlStorage, schema: &Schema, fts: Option<Fts>) -> TierSql {
        Self::new_in(sql, schema, fts, "")
    }

    /// A handle on the tables under `pre`.
    pub fn new_in(sql: SqlStorage, schema: &Schema, fts: Option<Fts>, pre: &'static str) -> TierSql {
        let arity = tables(schema).into_iter().collect();
        let t = TierSql(Rc::new(RefCell::new(Inner {
            sql,
            tier: schema.tier,
            prefix: pre,
            arity,
            open: BTreeMap::new(),
            loaded: true,
            sealed: Vec::new(),
            fts,
            lost: RefCell::new(None),
            #[cfg(feature = "test-faults")]
            fail_read: std::cell::Cell::new(false),
            #[cfg(feature = "test-faults")]
            reads: std::cell::Cell::new(0),
            #[cfg(feature = "test-faults")]
            held_unloaded: false,
            named: NamedKeep::default(),
            memo: RefCell::new(Memo::fresh()),
            #[cfg(feature = "test-faults")]
            memo_on: true,
            #[cfg(feature = "test-faults")]
            counts: std::cell::Cell::new((0, 0)),
        })));
        let named = t.0.borrow().stored_named();
        if let Some(rows) = named
            && let Ok(m) = graftyard_fold::try_meta(&t)
        {
            t.0.borrow_mut().named = NamedKeep::open(rows, m.applied);
        }
        t
    }

    /// The rows the read memo holds and their bytes (`/stats` `memSplit`).
    pub fn memo_size(&self) -> (usize, usize) {
        let i = self.0.borrow();
        let m = i.memo();
        (m.rows, m.bytes)
    }

    /// Test installs and the leaderprof bed: reads use the memo or not, which drops it.
    #[cfg(feature = "test-faults")]
    pub fn set_memo(&self, on: bool) {
        let mut i = self.0.borrow_mut();
        i.memo_on = on;
        *i.memo.borrow_mut() = Memo::fresh();
    }

    /// Test installs: (stored reads SQLite ran, stored reads the memo answered) since the handle opened.
    #[cfg(feature = "test-faults")]
    pub fn read_counts(&self) -> (u64, u64) {
        self.0.borrow().counts.get()
    }

    /// The accounts this tier's rows name (`graftyard_api::hosted::accounts`, this tier's half). Read from the copy
    /// stored beside the tier when the handle opens (`NamedKeep`), else built from the rows the first time after that
    /// or after the tier changed other than by `apply` (an install, a metadata load from another index), then kept by
    /// `apply` (`Store::wrote`), so a narrow read at a later state reads no row for it.
    pub fn named(&self) -> Vec<AccountId> {
        let applied = graftyard_fold::meta(self).applied;
        if !self.0.borrow().named.index().current(applied) {
            let tier = self.0.borrow().tier;
            let built = NamedIndex::build(self, tier, applied);
            let mut i = self.0.borrow_mut();
            let (t, now) = (named_table(i.prefix, i.tier), i.open.is_empty() && i.sealed.is_empty());
            let stmts = i.named.built(built, &t, now);
            // Statement by statement, the mark last: a copy cut short has no mark and is built again. A refused
            // write stores nothing the next boot trusts, and the index in memory is the rows' either way.
            for (q, a) in stmts {
                if let Err(e) = i.sql.exec(q, a) {
                    worker::console_error!("storing {t}: {e}");
                    break;
                }
            }
        }
        self.0.borrow().named.index().accounts().collect()
    }

    /// The cause of a read SQLite refused, if one was: the member must not use what it read since.
    pub fn lost(&self) -> Option<String> {
        self.0.borrow().lost.borrow().clone()
    }

    /// Test installs: the next read of a stored row fails in SQLite.
    #[cfg(feature = "test-faults")]
    pub fn fail_next_read(&self) {
        self.0.borrow().fail_read.set(true);
    }

    /// Test installs (L0-16): hold the tier unloaded (`loaded()` false, and `set_loaded` ignored so the alarm's load
    /// does not bring it back) and count every read of it from now, or release it. A released tier stays unloaded:
    /// `apply` skipped it while held, so the alarm's metadata load replays what it missed before it serves again.
    /// Answers the reads counted.
    #[cfg(feature = "test-faults")]
    pub fn hold_unloaded(&self, hold: bool) -> u64 {
        let mut i = self.0.borrow_mut();
        *i.memo.borrow_mut() = Memo::fresh();
        i.held_unloaded = hold;
        i.loaded = false;
        if hold {
            i.reads.set(0);
        }
        i.reads.get()
    }

    #[cfg(feature = "test-faults")]
    pub fn reads_while_held(&self) -> Option<u64> {
        let i = self.0.borrow();
        i.held_unloaded.then(|| i.reads.get())
    }

    /// The buffered writes as statements for the input's transaction. They stay readable until `flushed`.
    pub fn seal(&self, stmts: &mut Vec<Stmt>) {
        let mut inner = self.0.borrow_mut();
        let open = std::mem::take(&mut inner.open);
        let t = named_table(inner.prefix, inner.tier);
        inner.named.seal(&t, stmts);
        if open.is_empty() {
            return;
        }
        for ((table, key), row) in &open {
            stmts.push(inner.write_stmt(table, key, row.as_ref()));
            if let Some(f) = inner.fts {
                stmts.extend(f(table, key, row.as_ref()));
            }
        }
        inner.sealed.push(open);
    }

    /// The rows held in memory, buffered and sealed but not yet flushed, and roughly their bytes: keys and columns
    /// at their encoded lengths, 8 per integer (`/stats` `memSplit`).
    pub fn buffered(&self) -> (usize, usize) {
        let i = self.0.borrow();
        let val = val_bytes;
        let rows = std::iter::once(&i.open).chain(&i.sealed).flat_map(|r| r.iter());
        rows.fold((0, 0), |(n, b), ((t, k), row)| {
            let cols = row.as_ref().map_or(0, |s| 8 + s.cols.iter().map(val).sum::<usize>());
            (n + 1, b + t.len() + k.iter().map(val).sum::<usize>() + cols)
        })
    }

    /// The stored `snap_undo` copies of every table of the tier, in one statement (`crate::snap`'s live check bound).
    /// A refused read is lost storage, as any other.
    pub fn undo_rows(&self, schema: &Schema) -> u64 {
        let inner = self.0.borrow();
        let parts: Vec<String> = schema
            .tables
            .iter()
            .map(|t| format!("(SELECT COUNT(*) FROM \"{}\")", inner.name(&undo_table(t.name))))
            .collect();
        let q = format!("SELECT {}", if parts.is_empty() { "0".into() } else { parts.join(" + ") });
        let n = inner.sql.exec(&inner.query(q), None).and_then(|c| c.raw().next().transpose());
        match n {
            Ok(Some(r)) => match r.first() {
                Some(SqlStorageValue::Integer(n)) => *n as u64,
                _ => 0,
            },
            Ok(None) => 0,
            Err(e) => {
                inner.refused("counting snap_undo", schema.tables.first().map_or("", |t| t.name), e);
                0
            }
        }
    }

    /// Every sealed batch's transaction has run.
    pub fn flushed(&self) {
        let mut i = self.0.borrow_mut();
        i.sealed.clear();
        *i.memo.borrow_mut() = Memo::fresh();
    }

    pub fn set_loaded(&self, loaded: bool) {
        let mut i = self.0.borrow_mut();
        #[cfg(feature = "test-faults")]
        if i.held_unloaded {
            return;
        }
        *i.memo.borrow_mut() = Memo::fresh();
        i.loaded = loaded;
    }
}

impl Inner {
    /// The stored named accounts' rows (`NamedKeep::open`), or none when they cannot be read: a member whose tables
    /// predate them, or a refused read, builds the index from the rows instead.
    fn stored_named(&self) -> Option<Vec<(i64, i64)>> {
        let q = format!("SELECT k, n FROM \"{}\"", named_table(self.prefix, self.tier));
        let rows = self.sql.exec(&q, None).and_then(|c| c.raw().collect::<worker::Result<Vec<_>>>()).ok()?;
        let int = |v: &SqlStorageValue| match v {
            SqlStorageValue::Integer(i) => Some(*i),
            _ => None,
        };
        rows.iter().map(|r| Some((int(r.first()?)?, int(r.get(1)?)?))).collect()
    }

    /// A refused read: logged with its cause and kept for the host (`TierSql::lost`). The caller answers no rows.
    fn refused(&self, what: &str, table: &str, e: impl std::fmt::Display) {
        let why = format!("{what} of {}: {e}", self.name(table));
        worker::console_error!("fold storage lost: {why}");
        self.lost.borrow_mut().get_or_insert(why);
    }

    /// The query a stored read runs: on test installs, once after `fail_next_read`, one SQLite refuses.
    fn query(&self, q: String) -> String {
        #[cfg(feature = "test-faults")]
        if self.held_unloaded {
            self.reads.set(self.reads.get() + 1);
        }
        #[cfg(feature = "test-faults")]
        if self.fail_read.replace(false) {
            return "SELECT written, v FROM graftyard_no_such_table".into();
        }
        q
    }

    fn arity(&self, table: &str) -> usize {
        *self.arity.get(table).unwrap_or_else(|| panic!("table {table} is not in the {:?} tier", self.tier))
    }

    fn name(&self, table: &str) -> String {
        sql_name_in(self.prefix, self.tier, table)
    }

    fn write_stmt(&self, table: &str, key: &Key, row: Option<&Stored>) -> Stmt {
        let n = self.arity(table);
        let t = self.name(table);
        let mut args: Vec<SqlStorageValue> = key.iter().map(to_sql).collect();
        match row {
            Some(r) => {
                let q = if n == 0 {
                    format!("INSERT OR REPLACE INTO \"{t}\" (one, written, v) VALUES (0, ?, ?)")
                } else {
                    let k = cols(n).join(", ");
                    let marks = vec!["?"; n].join(", ");
                    format!("INSERT OR REPLACE INTO \"{t}\" ({k}, written, v) VALUES ({marks}, ?, ?)")
                };
                args.push(SqlStorageValue::Integer(r.written.0 as i64));
                args.push(SqlStorageValue::Blob(postcard::to_allocvec(&r.cols).expect("a row encodes")));
                (leak(q), args)
            }
            None => (leak(format!("DELETE FROM \"{t}\"{}", where_eq(n))), args),
        }
    }

    /// The newest buffered or sealed value of a row: `Some(None)` for a buffered delete, `None` for no buffered write.
    fn pending(&self, table: &str, key: &[Val]) -> Option<Option<Stored>> {
        let k = (table.to_owned(), key.to_vec());
        if let Some(v) = self.open.get(&k) {
            return Some(v.clone());
        }
        self.sealed.iter().rev().find_map(|b| b.get(&k).cloned())
    }

    /// Whether a stored read may be answered from, or kept in, the memo: the tier is loaded, no read was refused,
    /// and on a test install the memo is on and no planted read failure is pending.
    fn memo_ok(&self) -> bool {
        #[cfg(feature = "test-faults")]
        if !self.memo_on || self.fail_read.get() {
            return false;
        }
        self.loaded && self.lost.borrow().is_none()
    }

    /// The memo, dropped first if any transaction started since it did (`crate::txn::generation`).
    fn memo(&self) -> std::cell::RefMut<'_, Memo> {
        let mut m = self.memo.borrow_mut();
        if m.generation != crate::txn::generation() {
            *m = Memo::fresh();
        }
        m
    }

    #[cfg(feature = "test-faults")]
    fn count(&self, hit: bool) {
        let (sql, memo) = self.counts.get();
        self.counts.set(if hit { (sql, memo + 1) } else { (sql + 1, memo) });
    }

    /// `stored_get`, answered from the memo when it holds the row.
    fn sql_get(&self, table: &str, key: &[Val]) -> Option<Stored> {
        let k = (table.to_owned(), key.to_vec());
        if self.memo_ok()
            && let Some(v) = self.memo().gets.get(&k).cloned()
        {
            #[cfg(feature = "test-faults")]
            self.count(true);
            return v;
        }
        #[cfg(feature = "test-faults")]
        self.count(false);
        let v = self.stored_get(table, key);
        // Kept only if this read was not refused: `lost` is set before a refused read answers.
        if self.memo_ok() {
            let mut m = self.memo();
            let bytes = v.as_ref().map_or(8, |s| row_bytes(&k.1, s));
            if m.room(1, bytes) {
                m.gets.insert(k, v.clone());
            }
        }
        v
    }

    /// `stored_prefix`, answered from the memo when it holds the prefix.
    fn sql_prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Stored)> {
        let k = (table.to_owned(), prefix.to_vec());
        if self.memo_ok()
            && let Some(v) = self.memo().prefixes.get(&k).cloned()
        {
            #[cfg(feature = "test-faults")]
            self.count(true);
            return v;
        }
        #[cfg(feature = "test-faults")]
        self.count(false);
        let v = self.stored_prefix(table, prefix);
        if self.memo_ok() {
            let mut m = self.memo();
            let bytes = v.iter().map(|(k, s)| row_bytes(k, s)).sum::<usize>();
            if m.room(v.len().max(1), bytes) {
                m.prefixes.insert(k, v.clone());
            }
        }
        v
    }

    fn stored_get(&self, table: &str, key: &[Val]) -> Option<Stored> {
        let n = self.arity(table);
        assert_eq!(key.len(), n, "a {table} key has {n} columns");
        let q = format!("SELECT written, v FROM \"{}\"{}", self.name(table), where_eq(n));
        let cursor = match self.sql.exec(&self.query(q), key.iter().map(to_sql).collect::<Vec<_>>()) {
            Ok(c) => c,
            Err(e) => {
                self.refused("a fold read", table, e);
                return None;
            }
        };
        // Read to the end: a cursor stopped after its row holds the table, and a fold audit's closing `DROP TABLE` of
        // its scratch tables then fails with SQLITE_LOCKED (as the log cursor did, d6e350d).
        let mut r = match cursor.raw().collect::<worker::Result<Vec<_>>>() {
            Ok(mut rows) => rows.pop()?,
            Err(e) => {
                self.refused("a fold row", table, e);
                return None;
            }
        };
        let v = r.pop().expect("v");
        let w = r.pop().expect("written");
        match row_of(w, v) {
            Ok(s) => Some(s),
            Err(e) => {
                self.refused("a fold row", table, e);
                None
            }
        }
    }

    /// The stored rows whose first `prefix.len()` key columns equal `prefix`, in key order: one indexed range of the
    /// primary key, so it reads no row past the prefix (`Store::prefix`).
    fn stored_prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Stored)> {
        let n = self.arity(table);
        let m = prefix.len().min(n);
        if n == 0 {
            return if prefix.is_empty() {
                self.stored_get(table, &[]).map(|r| (Vec::new(), r)).into_iter().collect()
            } else {
                Vec::new()
            };
        }
        let k = cols(n);
        let q = format!(
            "SELECT {}, written, v FROM \"{}\"{} ORDER BY {}",
            k.join(", "),
            self.name(table),
            prefix_eq(m),
            k.join(", ")
        );
        let args: Vec<SqlStorageValue> = prefix[..m].iter().map(to_sql).collect();
        let mut out = Vec::new();
        let rows = match self.sql.exec(&self.query(q), args) {
            Ok(r) => r,
            Err(e) => {
                self.refused("a fold prefix read", table, e);
                return out;
            }
        };
        for r in rows.raw() {
            let mut r = match r {
                Ok(r) => r,
                Err(e) => {
                    self.refused("a fold row", table, e);
                    return out;
                }
            };
            let v = r.pop().expect("v");
            let w = r.pop().expect("written");
            let key: Key = r.into_iter().map(from_sql).collect();
            if !key.starts_with(prefix) {
                continue;
            }
            match row_of(w, v) {
                Ok(s) => out.push((key, s)),
                Err(e) => {
                    self.refused("a fold row", table, e);
                    return out;
                }
            }
        }
        out
    }

    fn sql_scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Stored)> {
        let n = self.arity(table);
        let t = self.name(table);
        if n == 0 {
            if !from.is_empty() {
                return Vec::new();
            }
            return self.sql_get(table, &[]).map(|r| (Vec::new(), r)).into_iter().take(limit).collect();
        }
        let k = cols(n);
        let m = from.len().min(n);
        let cond = match m {
            0 => String::new(),
            _ => format!(" WHERE ({}) >= ({})", k[..m].join(", "), vec!["?"; m].join(", ")),
        };
        let q = format!("SELECT {}, written, v FROM \"{t}\"{cond} ORDER BY {} LIMIT ?", k.join(", "), k.join(", "));
        let mut args: Vec<SqlStorageValue> = from[..m].iter().map(to_sql).collect();
        args.push(SqlStorageValue::Integer(limit as i64));
        let mut out = Vec::new();
        let rows = match self.sql.exec(&self.query(q), args) {
            Ok(r) => r,
            Err(e) => {
                self.refused("a fold scan", table, e);
                return out;
            }
        };
        for r in rows.raw() {
            let mut r = match r {
                Ok(r) => r,
                Err(e) => {
                    self.refused("a fold row", table, e);
                    return out;
                }
            };
            let v = r.pop().expect("v");
            let w = r.pop().expect("written");
            let key: Key = r.into_iter().map(from_sql).collect();
            // A `from` longer than the key's prefix compared on: drop rows below it.
            if from.len() > m || key.as_slice() >= from {
                match row_of(w, v) {
                    Ok(s) => out.push((key, s)),
                    Err(e) => {
                        self.refused("a fold row", table, e);
                        return out;
                    }
                }
            }
        }
        out
    }
}

/// `WHERE k0 = ? AND ...` over a key's first `m` columns, `=` so SQLite takes the primary key's range (a fold key
/// holds no NULL); nothing for `m == 0`.
fn prefix_eq(m: usize) -> String {
    if m == 0 {
        return String::new();
    }
    format!(" WHERE {}", cols(m).iter().map(|c| format!("{c} = ?")).collect::<Vec<_>>().join(" AND "))
}

fn where_eq(n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    format!(" WHERE {}", cols(n).iter().map(|c| format!("{c} IS ?")).collect::<Vec<_>>().join(" AND "))
}

impl Store for TierSql {
    fn get(&self, table: &str, key: &[Val]) -> Option<Stored> {
        let inner = self.0.borrow();
        match inner.pending(table, key) {
            Some(v) => v,
            None => inner.sql_get(table, key),
        }
    }

    fn put(&mut self, table: &str, key: Key, row: Stored) {
        let mut inner = self.0.borrow_mut();
        assert_eq!(key.len(), inner.arity(table), "a {table} key's columns");
        assert!(!key.contains(&Val::Null), "a fold key holds no NULL");
        inner.named.touched(table);
        inner.open.insert((table.to_owned(), key), Some(row));
    }

    fn delete(&mut self, table: &str, key: &[Val]) {
        let mut inner = self.0.borrow_mut();
        inner.named.touched(table);
        inner.open.insert((table.to_owned(), key.to_vec()), None);
    }

    fn wrote(&mut self, table: &str, key: &[Val], old: Option<&Stored>, new: Option<&Stored>) {
        self.0.borrow_mut().named.wrote(table, key, old, new);
    }

    fn applied(&mut self, index: Index) {
        self.0.borrow_mut().named.applied(index);
    }

    /// The table's rows with every buffered write on top: enough stored rows that buffered deletes cannot leave fewer
    /// than `limit`, merged in key order.
    fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Stored)> {
        let inner = self.0.borrow();
        let lo = (table.to_owned(), from.to_vec());
        // Each batch's rows from `from`, newest batch last so it wins, up to `limit` of its own visible rows: a later
        // row of that batch sorts after `limit` visible ones (`graftyard_fold::Overlay::scan`).
        let mut mine: BTreeMap<Key, Option<Stored>> = BTreeMap::new();
        for b in inner.sealed.iter().chain(std::iter::once(&inner.open)) {
            let mut visible = 0;
            for ((_, k), v) in b.range(lo.clone()..).take_while(|((t, _), _)| t == table) {
                if visible == limit {
                    break;
                }
                visible += usize::from(v.is_some());
                mine.insert(k.clone(), v.clone());
            }
        }
        let deletes = mine.values().filter(|v| v.is_none()).count();
        let mut merged: BTreeMap<Key, Stored> = inner.sql_scan(table, from, limit + deletes).into_iter().collect();
        for (k, v) in mine {
            match v {
                Some(v) => merged.insert(k, v),
                None => merged.remove(&k),
            };
        }
        merged.into_iter().take(limit).collect()
    }

    /// The stored rows under `prefix` with every buffered write under it on top, oldest batch first so the newest
    /// wins: no row past the prefix is read, stored or buffered.
    fn prefix(&self, table: &str, prefix: &[Val]) -> Vec<(Key, Stored)> {
        let inner = self.0.borrow();
        let mut merged: BTreeMap<Key, Stored> = inner.sql_prefix(table, prefix).into_iter().collect();
        let lo = (table.to_owned(), prefix.to_vec());
        for b in inner.sealed.iter().chain(std::iter::once(&inner.open)) {
            for ((_, k), v) in b.range(lo.clone()..).take_while(|((t, k), _)| t == table && k.starts_with(prefix)) {
                match v {
                    Some(v) => merged.insert(k.clone(), v.clone()),
                    None => merged.remove(k),
                };
            }
        }
        merged.into_iter().collect()
    }

    /// One `DELETE` for the stored rows, run at once: only `end_snapshot` clears, and only undo tables, which no
    /// transaction of the member's writes touches but `apply`'s copies, buffered here and dropped too.
    fn clear(&mut self, table: &str) {
        let mut inner = self.0.borrow_mut();
        *inner.memo.borrow_mut() = Memo::fresh();
        inner.open.retain(|(t, _), _| t != table);
        for b in &mut inner.sealed {
            b.retain(|(t, _), _| t != table);
        }
        let q = format!("DELETE FROM \"{}\"", inner.name(table));
        if let Err(e) = inner.sql.exec(&q, None) {
            inner.refused("clearing", table, e);
        }
    }
}

impl TierStore for TierSql {
    fn clone_box(&self) -> Box<dyn TierStore> {
        Box::new(self.clone())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn loaded(&self) -> bool {
        self.0.borrow().loaded
    }
}

/// The handle behind a tier of a fold built over `TierSql`.
pub fn handle(t: &dyn TierStore) -> &TierSql {
    t.as_any().downcast_ref::<TierSql>().expect("a site member's tier is a TierSql")
}

/// The SQL tables of a repository chain's two tiers, created if missing, and a handle on each.
pub fn repo_tiers(sql: &SqlStorage) -> (TierSql, TierSql) {
    for schema in [graftyard_git::tiers::CORE, graftyard_git::tiers::METADATA] {
        for q in ddl(&schema, "") {
            sql.exec(&q, None).expect("fold tier schema");
        }
    }
    let core = TierSql::new(sql.clone(), &graftyard_git::tiers::CORE, None);
    let meta = TierSql::new(sql.clone(), &graftyard_git::tiers::METADATA, Some(search));
    (core, meta)
}

/// A load's scratch tiers (`SCRATCH`), created if missing; with `fts`, the metadata tier's search rows go to its
/// scratch FTS5 tables, as an install needs and an audit does not.
pub fn scratch_tiers(sql: &SqlStorage, fts: bool) -> worker::Result<(TierSql, TierSql)> {
    for schema in [graftyard_git::tiers::CORE, graftyard_git::tiers::METADATA] {
        for q in ddl(&schema, SCRATCH) {
            sql.exec(&q, None)?;
        }
    }
    let core = TierSql::new_in(sql.clone(), &graftyard_git::tiers::CORE, None, SCRATCH);
    let meta = TierSql::new_in(sql.clone(), &graftyard_git::tiers::METADATA, fts.then_some(search_scratch), SCRATCH);
    Ok((core, meta))
}

fn search(table: &str, key: &Key, row: Option<&Stored>) -> Vec<Stmt> {
    search_in("", table, key, row)
}

fn search_scratch(table: &str, key: &Key, row: Option<&Stored>) -> Vec<Stmt> {
    search_in(SCRATCH, table, key, row)
}

/// The FTS5 rows for a metadata row: an issue's or pull request's title and body under its number, a comment's body
/// under its id. A contentless table deletes by rowid, so each write replaces the rowid's entry. A split parent's
/// slimmed text (`graftyard_git::split::SLIMMED`) is indexed on the metadata child, which holds it, not here.
fn search_in(pre: &str, table: &str, key: &Key, row: Option<&Stored>) -> Vec<Stmt> {
    let (issue, comment) = fts_names(pre);
    let (fts, id) = match (table, key.first()) {
        ("issue", Some(Val::Int(n))) => (issue, *n),
        ("comment", Some(Val::Int(n))) => (comment, *n),
        _ => return Vec::new(),
    };
    let rec = |r: &Stored| match r.cols.first() {
        Some(Val::Blob(b)) => Some(b.clone()),
        _ => None,
    };
    let mut out: Vec<Stmt> =
        vec![(leak(format!("DELETE FROM {fts} WHERE rowid = ?")), vec![SqlStorageValue::Integer(id)])];
    let Some(b) = row.and_then(rec) else { return out };
    if table == "issue" {
        let r: graftyard_git::tiers::IssueRow = postcard::from_bytes(&b).expect("an issue row");
        let body = if &*r.body == graftyard_git::split::SLIMMED { "" } else { &r.body };
        out.push((
            leak(format!("INSERT INTO {fts} (rowid, title, body) VALUES (?, ?, ?)")),
            vec![SqlStorageValue::Integer(id), r.title.to_string().into(), body.into()],
        ));
    } else {
        let r: graftyard_git::tiers::CommentRow = postcard::from_bytes(&b).expect("a comment row");
        if &*r.body == graftyard_git::split::SLIMMED {
            return out;
        }
        out.push((
            leak(format!("INSERT INTO {fts} (rowid, body) VALUES (?, ?)")),
            vec![SqlStorageValue::Integer(id), r.body.to_string().into()],
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use graftyard_fold::{Schema, TableDef};
    use graftyard_types::Tier;

    use worker::SqlStorageValue;

    use super::{NamedKeep, Stmt, columns, create, ddl, named_table, row_of, tables};

    /// The metadata tables `2ba89d5` created on the BF-20 members, before M2-WP2 rekeyed three of them.
    const SEEDED: Schema = Schema {
        tier: Tier::Metadata,
        tables: &[
            TableDef { name: "check_run", key: &["run"] },
            TableDef { name: "check_suite", key: &["suite"] },
            TableDef { name: "status", key: &["sha", "context", "id"] },
            TableDef { name: "comment", key: &["id"] },
        ],
    };

    /// `CREATE TABLE IF NOT EXISTS` with this release's DDL keeps a table created under an older key, so restore
    /// compares each table's columns with the shape `create` makes: the rekeyed tables differ, an unchanged one does
    /// not.
    #[test]
    fn a_table_created_under_an_older_key_is_told_apart_from_this_releases_shape() {
        let now = graftyard_git::tiers::METADATA;
        let arity = |s: &Schema, name: &str| tables(s).into_iter().find(|(t, _)| t == name).map(|(_, n)| n);
        let mut differ = Vec::new();
        for t in SEEDED.tables {
            let (old, new) = (arity(&SEEDED, t.name).unwrap(), arity(&now, t.name).unwrap());
            if columns(old) != columns(new) {
                differ.push(t.name);
            }
        }
        assert_eq!(differ, ["check_run", "check_suite", "status"]);
        assert_eq!(columns(2), ["k0", "k1", "written", "v"]);
        assert_eq!(columns(0), ["one", "written", "v"]);
        assert!(
            create("m_check_run", 2)
                .contains("(k0, k1, written INTEGER NOT NULL, v BLOB NOT NULL, PRIMARY KEY (k0, k1))")
        );
    }
    /// A stored row that does not decode is an error for the caller to treat as lost storage, never a panic.
    #[test]
    fn a_row_that_does_not_decode_is_an_error() {
        let cols = postcard::to_allocvec(&vec![graftyard_fold::Val::Int(7)]).expect("encodes");
        let ok = row_of(SqlStorageValue::Integer(3), SqlStorageValue::Blob(cols.clone())).expect("decodes");
        assert_eq!(ok.written.0, 3);
        assert!(row_of(SqlStorageValue::String("x".into()), SqlStorageValue::Blob(cols)).is_err());
        assert!(row_of(SqlStorageValue::Integer(3), SqlStorageValue::Integer(4)).is_err());
        assert!(row_of(SqlStorageValue::Integer(3), SqlStorageValue::Blob(vec![0xff; 3])).is_err());
    }

    /// One stored-copy table in rusqlite, from the tier's own DDL, and the member's statements run against it.
    struct Disk(rusqlite::Connection);

    impl Disk {
        fn new() -> Disk {
            let db = rusqlite::Connection::open_in_memory().unwrap();
            let t = named_table("", Tier::Metadata);
            let make = ddl(&graftyard_git::tiers::METADATA, "").into_iter().find(|q| q.contains(&t)).unwrap();
            db.execute(&make, []).unwrap();
            Disk(db)
        }
        fn run(&self, stmts: Vec<Stmt>) {
            for (q, a) in stmts {
                let a: Vec<rusqlite::types::Value> = a
                    .into_iter()
                    .map(|v| match v {
                        SqlStorageValue::Integer(i) => rusqlite::types::Value::Integer(i),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                self.0.execute(q, rusqlite::params_from_iter(a)).unwrap();
            }
        }
        fn rows(&self) -> Vec<(i64, i64)> {
            let q = format!("SELECT k, n FROM \"{}\"", named_table("", Tier::Metadata));
            let mut st = self.0.prepare(&q).unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
        }
    }

    /// A metadata tier as a member keeps it: its rows, the handle's `NamedKeep`, and the table beside it.
    struct Member {
        rows: graftyard_fold::MemStore,
        keep: NamedKeep,
        applied: graftyard_types::Index,
    }

    fn comment(author: i64) -> graftyard_fold::Stored {
        let r = graftyard_git::tiers::CommentRow {
            on: graftyard_git::issues::CommentTarget::Issue(graftyard_git::issues::IssueNumber(1)),
            author: Some(graftyard_types::AccountId(graftyard_types::DbId(author))),
            body: "b".into(),
            reply_to: None,
            resolved: false,
            created: graftyard_types::Timestamp(1),
            updated: graftyard_types::Timestamp(1),
        };
        graftyard_fold::Stored {
            written: graftyard_types::Index(1),
            cols: vec![graftyard_fold::Val::Blob(postcard::to_allocvec(&r).unwrap().into())],
        }
    }

    impl Member {
        /// A boot over the stored copy.
        fn boot(rows: graftyard_fold::MemStore, disk: &Disk, applied: graftyard_types::Index) -> Member {
            Member { rows, keep: NamedKeep::open(disk.rows(), applied), applied }
        }
        /// One entry as `apply` writes it: each row told to `wrote` before its `put` or `delete`, then `applied`.
        fn entry(&mut self, writes: &[(i64, Option<i64>)]) {
            use graftyard_fold::Store;
            for (k, author) in writes {
                let key = vec![graftyard_fold::Val::Int(*k)];
                let (old, new) = (self.rows.get("comment", &key), author.map(comment));
                self.keep.wrote("comment", &key, old.as_ref(), new.as_ref());
                self.keep.touched("comment");
                match new {
                    Some(r) => self.rows.put("comment", key, r),
                    None => self.rows.delete("comment", &key),
                }
            }
            self.applied = graftyard_types::Index(self.applied.0 + 1);
            self.keep.applied(self.applied);
        }
        /// A row written other than by `apply`, as a snapshot's restore writes: no `wrote`.
        fn restore(&mut self, k: i64, author: i64) {
            use graftyard_fold::Store;
            self.keep.touched("comment");
            self.rows.put("comment", vec![graftyard_fold::Val::Int(k)], comment(author));
        }
        fn seal(&mut self, disk: &Disk) {
            let mut stmts = Vec::new();
            self.keep.seal(&named_table("", Tier::Metadata), &mut stmts);
            disk.run(stmts);
        }
        /// `TierSql::named` with no write buffered: built from the rows and stored at once if not current.
        fn named(&mut self, disk: &Disk) -> std::collections::BTreeSet<i64> {
            if !self.keep.index().current(self.applied) {
                let built = graftyard_api::hosted::NamedIndex::build(&self.rows, Tier::Metadata, self.applied);
                disk.run(self.keep.built(built, &named_table("", Tier::Metadata), true));
            }
            self.keep.index().accounts().map(|a| a.0.0).collect()
        }
        fn scan(&self) -> graftyard_api::hosted::NamedIndex {
            graftyard_api::hosted::NamedIndex::build(&self.rows, Tier::Metadata, self.applied)
        }
    }

    /// The stored named accounts a boot reads stand for the tier's rows: kept through entries and boots, they equal
    /// a scan of the rows; a write that lands while the index is not kept, or a row written without `apply`, takes
    /// the mark away in its own seal, so the next boot builds it again from the rows instead of trusting the copy.
    #[test]
    fn a_boot_reads_the_stored_named_accounts_only_while_they_follow_the_rows() {
        use graftyard_types::Index;
        let disk = Disk::new();
        let mut m = Member::boot(graftyard_fold::MemStore::default(), &disk, Index(0));
        // Comments by 5, 5, and 7: the first boot builds the index from the rows and stores it.
        m.entry(&[(1, Some(5)), (2, Some(5)), (3, Some(7))]);
        m.seal(&disk);
        assert_eq!(m.named(&disk), [5, 7].into());
        // Kept by apply: 7's only comment goes to 9, one of 5's is deleted. Each seal stores only what moved.
        m.entry(&[(3, Some(9)), (2, None)]);
        m.seal(&disk);
        assert_eq!(disk.rows().len(), 3, "accounts 5 and 9 and the mark: {:?}", disk.rows());
        // A new boot reads the copy and builds nothing: current at once, with 5 counted once and 7 gone.
        let mut b = Member::boot(m.rows.clone(), &disk, m.applied);
        assert!(b.keep.index().current(b.applied), "read from the stored copy");
        assert_eq!(*b.keep.index(), b.scan());
        assert_eq!(b.keep.index().count(graftyard_types::AccountId(graftyard_types::DbId(5))), 1);
        // The next boot's entries follow on from the copy: 5's last comment goes, 11 comments twice.
        b.entry(&[(1, None), (4, Some(11)), (5, Some(11))]);
        b.seal(&disk);
        let c = Member::boot(b.rows.clone(), &disk, b.applied);
        assert_eq!(*c.keep.index(), c.scan(), "read again after a boot that kept it");
        assert_eq!(c.keep.index().accounts().map(|a| a.0.0).collect::<Vec<_>>(), [9, 11]);
        // A write between storing and the next boot, on a boot that never built the index: its seal takes the mark
        // away, so the boot after it builds from the rows rather than serving 13 as unnamed.
        let mut d = Member::boot(c.rows.clone(), &disk, c.applied);
        d.keep = NamedKeep::default();
        d.entry(&[(6, Some(13))]);
        d.seal(&disk);
        let mut e = Member::boot(d.rows.clone(), &disk, d.applied);
        assert!(!e.keep.index().current(e.applied), "no mark: not trusted");
        assert_eq!(e.named(&disk), [9, 11, 13].into());
        // A row a restore writes (no `wrote`) while the index is kept: the index stops following, the mark goes.
        let mut f = Member::boot(e.rows.clone(), &disk, e.applied);
        assert!(f.keep.index().current(f.applied));
        f.restore(7, 15);
        f.seal(&disk);
        assert!(!f.keep.index().current(f.applied), "a restored row stops the index");
        let mut g = Member::boot(f.rows.clone(), &disk, f.applied);
        assert!(!g.keep.index().current(g.applied));
        assert_eq!(g.named(&disk), [9, 11, 13, 15].into());
        // Each seal while kept stores only what moved, and the mark at the index reached: one count and the mark.
        let mut h = Member::boot(g.rows.clone(), &disk, g.applied);
        assert!(h.keep.index().current(h.applied));
        let mut stmts = Vec::new();
        h.entry(&[(8, Some(9))]);
        h.keep.seal(&named_table("", Tier::Metadata), &mut stmts);
        assert_eq!(stmts.len(), 2, "{stmts:?}");
        disk.run(stmts);
        // A release that keeps no copy (a swap-back) applies an entry and leaves the copy and its mark as they were:
        // the tier stands past the mark, so the next boot builds from the rows and does not miss 17.
        let (mut rows, applied) = (h.rows.clone(), Index(h.applied.0 + 1));
        graftyard_fold::Store::put(&mut rows, "comment", vec![graftyard_fold::Val::Int(9)], comment(17));
        let mut i = Member::boot(rows, &disk, applied);
        assert!(!i.keep.index().current(i.applied), "the mark names an earlier index");
        assert!(i.named(&disk).contains(&17));
        // A copy kept under another version has its mark under another key, and is not read.
        let t = named_table("", Tier::Metadata);
        disk.0.execute(&format!("UPDATE \"{t}\" SET k = -99 WHERE k = -1"), []).unwrap();
        assert!(!Member::boot(i.rows.clone(), &disk, i.applied).keep.index().current(i.applied));
    }
}
