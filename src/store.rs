use crate::call_result::CallResult;
use crate::callblob::RawCall;
use crate::graph::PathLink;
use crate::model::StrCc as _;
use crate::model::{EdgeKind, FastMap, FileRecord, GraphEdge, Language, ParsedFile, Symbol, SymbolKind};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) mod bindblob;
mod all_callers;
mod skipped;
mod sync;
pub(crate) use sync::ChangeSet;
pub(crate) mod interface;
pub(crate) mod readagg;
pub(crate) mod resblob;
use interface::Fingerprints;
pub(crate) use interface::kotlin_from_name;

const SCHEMA_VERSION: &str = "158";

/// Decode one file's calls and their results into `out`.
fn decode_calls(file_id: i64, calls: &[u8], results: Option<&[u8]>, out: &mut Vec<RawCall>) -> Result<()> {
    let first = out.len();
    crate::callblob::decode(&unpack_blob(calls)?, file_id, out)?;
    let results = unpack_blob(results.unwrap_or(&[]))?;
    for (i, call) in out[first..].iter_mut().enumerate() {
        call.result = crate::call_result::at(&results, i);
    }
    Ok(())
}

/// A place where a function calls another one.
pub(crate) struct FunctionCall {
    pub from: i64,
    pub line: usize,
    pub to: i64,
    /// See `is_sure_call`.
    pub sure: bool,
    pub has_overloads: bool,
}

/// Methods that run when their type is built: a call names the type instead.
pub(crate) fn is_constructor_name(name: &str) -> bool {
    matches!(name, "__init__" | "constructor" | "init" | "initialize" | "__construct")
}

/// What the constructor of a type is called. Not in Python and Ruby: a class there has a body that runs, and `__init__` is
/// a method like the others.
pub(crate) fn constructor_name(type_name: &str, language: Language) -> Option<&str> {
    match language {
        Language::Java | Language::Kotlin | Language::CSharp | Language::C | Language::Cpp => Some(type_name),
        Language::JavaScript | Language::TypeScript | Language::Tsx => Some("constructor"),
        Language::Php => Some("__construct"),
        Language::Swift => Some("init"),
        _ => None,
    }
}

/// Every row whose source lies in `files` (SQL placeholders), through `idx_edges_src_file`.
pub(crate) fn edges_from_files(alias: &str, files: &str) -> String {
    format!("{alias}src_file_id IN ({files})")
}

/// Every row whose destination lies in `files` (SQL placeholders, written twice: use numbered
/// ones, see `numbered_ph`). `idx_edges_dst_file` holds the rows without a destination symbol and
/// every import; any other row lies in its destination symbol's file and is found through
/// `idx_edges_dst_sym`. The two lookups are separate subqueries because, as one `OR`, SQLite
/// reads the symbol-less side through `idx_edges_dst_sym` and walks every such row in the repo.
pub(crate) fn edges_into_files(alias: &str, files: &str) -> String {
    into_files(alias, files, None)
}

/// `edges_into_files` limited to the edge kinds `kinds` (a SQL list of kind codes).
pub(crate) fn edges_into_files_of(alias: &str, files: &str, kinds: &str) -> String {
    into_files(alias, files, Some(kinds))
}

fn into_files(alias: &str, files: &str, kinds: Option<&str>) -> String {
    let imports = EdgeKind::Imports.as_code();
    if kinds.is_some_and(|k| k.trim() == imports.to_string()) {
        return format!(
            "({alias}dst_file_id IN ({files}) AND ({alias}dst_symbol_id IS NULL OR {alias}kind = {imports}) \
             AND {alias}kind = {imports})"
        );
    }
    let (kx, ky) = match kinds {
        Some(k) => (format!(" AND ex.kind IN ({k})"), format!(" AND ey.kind IN ({k})")),
        None => (String::new(), String::new()),
    };
    format!(
        "{alias}rowid IN (SELECT ex.rowid FROM edges ex \
         WHERE ex.dst_symbol_id IN (SELECT id FROM symbols WHERE file_id IN ({files})) \
         AND ex.kind != {imports}{kx} \
         UNION ALL SELECT ey.rowid FROM edges ey INDEXED BY idx_edges_dst_file \
         WHERE (ey.dst_symbol_id IS NULL OR ey.kind = {imports}) AND ey.dst_file_id IN ({files}){ky})"
    )
}

/// `?1,?2,...,?n`: placeholders a query can repeat while binding each value once.
pub(crate) fn numbered_ph(n: usize) -> String {
    (1..=n).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",")
}

/// Delete a file's edges that the symbol cascade does not reach (rows without a symbol id).
fn delete_symbolless_file_edges(tx: &rusqlite::Transaction<'_>, file_id: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM edges WHERE src_symbol_id IS NULL AND src_file_id = ?1")?
        .execute(params![file_id])?;
    tx.prepare_cached(
        "DELETE FROM edges INDEXED BY idx_edges_dst_file WHERE dst_symbol_id IS NULL AND dst_file_id = ?1",
    )?
    .execute(params![file_id])?;
    Ok(())
}
const BULK_BATCH_ROWS: usize = 64;

// The high byte is reserved for compressed per-file records. Fingerprints are
// computed over the logical bytes before compression, so sync sees the same inputs.
const PACKED_BLOB: u8 = 0xff;
const MAX_PACKED_INPUT: usize = 64 * 1024 * 1024;

fn pack_blob(bytes: Vec<u8>) -> Vec<u8> {
    if !(512..=MAX_PACKED_INPUT).contains(&bytes.len()) {
        return bytes;
    }
    // Compress into a reused per-thread buffer and copy the result into an exact-size
    // allocation: bulk ingest keeps every resolver blob alive until resolution, so
    // the worst-case LZ4 bound must never become the retained capacity.
    thread_local! {
        static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let max = lz4_flex::block::get_maximum_output_size(bytes.len());
    SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        if scratch.len() < max {
            scratch.resize(max, 0);
        }
        let packed = match lz4_flex::block::compress_into(&bytes, &mut scratch[..max]) {
            Ok(n) if n + 5 < bytes.len() => {
                let mut packed = Vec::with_capacity(n + 5);
                packed.push(PACKED_BLOB);
                packed.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                packed.extend_from_slice(&scratch[..n]);
                packed
            }
            _ => bytes,
        };
        // Do not let one huge file pin a large buffer on every worker thread.
        if scratch.len() > 1 << 20 {
            *scratch = Vec::new();
        }
        packed
    })
}

fn unpack_blob(bytes: &[u8]) -> Result<Cow<'_, [u8]>> {
    if bytes.first() != Some(&PACKED_BLOB) {
        return Ok(Cow::Borrowed(bytes));
    }
    let size = u32::from_le_bytes(bytes.get(1..5).context("truncated blob")?.try_into()?) as usize;
    anyhow::ensure!((512..=MAX_PACKED_INPUT).contains(&size), "invalid blob length");
    let mut raw = vec![0; size];
    let n = lz4_flex::block::decompress_into(&bytes[5..], &mut raw)?;
    anyhow::ensure!(n == size, "truncated compressed blob");
    Ok(Cow::Owned(raw))
}

fn multi_insert_sql(prefix: &str, cols: usize, rows: usize) -> String {
    let mut sql = String::with_capacity(prefix.len() + rows * (cols * 2 + 3));
    sql.push_str(prefix);
    sql.push_str(" VALUES ");
    for r in 0..rows {
        if r > 0 {
            sql.push(',');
        }
        sql.push('(');
        for c in 0..cols {
            if c > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push(')');
    }
    sql
}

/// Exact per-kind edge counts for `stats`, maintained by row triggers on edge writes/deletes
/// (including `ON DELETE CASCADE` from files/symbols). Bulk writers suspend the triggers inside
/// their transaction and write the counts they tally. Scoped writes leave the triggers
/// active so that only genuinely added and removed rows contribute deltas.
const EDGE_KIND_TRIGGERS_SQL: &str = "
    CREATE TRIGGER IF NOT EXISTS trg_edges_kind_ai AFTER INSERT ON edges BEGIN
        INSERT INTO edge_kind_counts (kind, n) VALUES (new.kind, 1)
        ON CONFLICT(kind) DO UPDATE SET n = n + 1;
        INSERT INTO edge_kind_counts (kind, n) SELECT 7, 1 WHERE new.test_mirror = 1
        ON CONFLICT(kind) DO UPDATE SET n = n + 1;
    END;
    CREATE TRIGGER IF NOT EXISTS trg_edges_kind_ad AFTER DELETE ON edges BEGIN
        UPDATE edge_kind_counts SET n = n - 1 WHERE kind = old.kind;
        UPDATE edge_kind_counts SET n = n - 1 WHERE kind = 7 AND old.test_mirror = 1;
    END;
    CREATE TRIGGER IF NOT EXISTS trg_edges_kind_au AFTER UPDATE OF kind ON edges BEGIN
        UPDATE edge_kind_counts SET n = n - 1 WHERE kind = old.kind;
        INSERT INTO edge_kind_counts (kind, n) VALUES (new.kind, 1)
        ON CONFLICT(kind) DO UPDATE SET n = n + 1;
    END;
";
const DROP_EDGE_KIND_TRIGGERS_SQL: &str = "
    DROP TRIGGER IF EXISTS trg_edges_kind_ai;
    DROP TRIGGER IF EXISTS trg_edges_kind_ad;
    DROP TRIGGER IF EXISTS trg_edges_kind_au;
";

fn write_edge_kind_counts(
    tx: &rusqlite::Transaction<'_>,
    counts: &[usize; 8],
) -> Result<()> {
    tx.execute("DELETE FROM edge_kind_counts", [])?;
    let mut stmt = tx.prepare("INSERT INTO edge_kind_counts (kind, n) VALUES (?1, ?2)")?;
    for (code, &n) in counts.iter().enumerate() {
        if n > 0 {
            stmt.execute(params![code as i64, n as i64])?;
        }
    }
    Ok(())
}

struct EdgeDetailCache {
    bulk: bool,
    ids: HashMap<String, i64>,
    next_id: i64,
}

impl EdgeDetailCache {
    fn new_bulk(tx: &rusqlite::Transaction<'_>) -> Result<Self> {
        tx.execute("DELETE FROM edge_details", [])?;
        tx.execute("INSERT INTO edge_details (id, text) VALUES (0, '')", [])?;
        Ok(Self {
            bulk: true,
            ids: HashMap::new(),
            next_id: 1,
        })
    }

    fn new_incremental() -> Self {
        Self {
            bulk: false,
            ids: HashMap::new(),
            next_id: 0,
        }
    }

    fn get_or_insert(&mut self, tx: &rusqlite::Transaction<'_>, text: &str) -> Result<i64> {
        if text.is_empty() {
            return Ok(0);
        }
        if let Some(&id) = self.ids.get(text) {
            return Ok(id);
        }
        let id = if self.bulk {
            let id = self.next_id;
            self.next_id += 1;
            let mut ins =
                tx.prepare_cached("INSERT INTO edge_details (id, text) VALUES (?1, ?2)")?;
            ins.execute(params![id, text])?;
            id
        } else {
            let mut ins =
                tx.prepare_cached("INSERT OR IGNORE INTO edge_details (text) VALUES (?1)")?;
            ins.execute(params![text])?;
            let mut sel = tx.prepare_cached("SELECT id FROM edge_details WHERE text = ?1")?;
            sel.query_row(params![text], |r| r.get::<_, i64>(0))?
        };
        self.ids.insert(text.to_string(), id);
        Ok(id)
    }
}

struct DetailArena {
    buf: String,
    spans: Vec<(u32, u32)>,
}

impl DetailArena {
    fn load(conn: &Connection) -> Result<Self> {
        let max_id: i64 = conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM edge_details",
            [],
            |r| r.get(0),
        )?;
        let len = (max_id as usize) + 1;
        let mut spans = vec![(0u32, 0u32); len];
        let mut buf = String::new();
        let mut stmt = conn.prepare("SELECT id, text FROM edge_details")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id = r.get::<_, i64>(0)? as usize;
            let text = r.get_ref(1)?.as_str()?;
            if !text.is_empty() && id < spans.len() {
                let start = buf.len() as u32;
                buf.push_str(text);
                let end = buf.len() as u32;
                spans[id] = (start, end);
            }
        }
        Ok(Self { buf, spans })
    }

    #[inline]
    fn get_cow(&self, id: usize) -> Cow<'static, str> {
        let Some(&(start, end)) = self.spans.get(id) else {
            return Cow::Borrowed("");
        };
        if start == end {
            return Cow::Borrowed("");
        }
        crate::model::intern_edge_detail(&self.buf[start as usize..end as usize])
    }
}

// A scoped replacement is a multiset difference. Retain one row id per
// occurrence, including parallel edges with identical content.
#[derive(Hash, PartialEq, Eq)]
struct EdgeKey {
    src: i64,
    dst: i64,
    src_symbol: Option<i64>,
    dst_symbol: Option<i64>,
    kind: EdgeKind,
    weight: u64,
    line: Option<i64>,
    detail: Cow<'static, str>,
    test_mirror: bool,
}

#[derive(Default)]
struct EdgeDiff {
    remaining: HashMap<EdgeKey, Vec<i64>>,
}

impl EdgeDiff {
    fn load(
        &mut self,
        tx: &rusqlite::Transaction<'_>,
        condition: &str,
        ids: &[i64],
        seen: &mut std::collections::HashSet<i64>,
    ) -> Result<()> {
        let sql = format!(
            "SELECT e.id, e.src_file_id, e.dst_file_id, e.src_symbol_id, e.dst_symbol_id, e.kind,
                    e.weight, e.line, d.text, e.test_mirror
             FROM edges e
             JOIN edge_details d ON d.id = e.detail_id
             WHERE {condition}"
        );
        let mut stmt = tx.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(ids))?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            // A route may be selected by both source and destination.
            if !seen.insert(id) {
                continue;
            }
            let key = EdgeKey {
                src: row.get(1)?,
                dst: row.get(2)?,
                src_symbol: row.get(3)?,
                dst_symbol: row.get(4)?,
                kind: EdgeKind::from_code(row.get(5)?),
                weight: row.get::<_, f64>(6)?.to_bits(),
                line: row.get(7)?,
                detail: crate::model::intern_edge_detail(row.get_ref(8)?.as_str()?),
                test_mirror: row.get::<_, i64>(9)? != 0,
            };
            self.remaining.entry(key).or_default().push(id);
        }
        Ok(())
    }

    fn keep(&mut self, edge: &ResolvedEdge, test_mirror: bool) -> bool {
        let key = EdgeKey {
            test_mirror,
            src: edge.src_file_id,
            dst: edge.dst_file_id,
            src_symbol: edge.src_symbol_id,
            dst_symbol: edge.dst_symbol_id,
            kind: edge.kind,
            weight: edge.weight.to_bits(),
            line: edge.line.map(|line| line as i64),
            detail: edge.detail.clone(),
        };
        self.remaining.get_mut(&key).and_then(Vec::pop).is_some()
    }
}

pub const SYM_FLAG_TYPE_CHECKING: u16 = 1 << 0;
pub const SYM_FLAG_PROPERTY: u16 = 1 << 1;
pub const SYM_FLAG_SETTER: u16 = 1 << 2;
pub const SYM_FLAG_EXPORT_DEFAULT: u16 = 1 << 3;
pub const SYM_FLAG_PUB_VIS: u16 = 1 << 4;
/// Kotlin's use of that bit: a function that says `override`.
pub const SYM_FLAG_KT_OVERRIDE: u16 = SYM_FLAG_PUB_VIS;
/// And of a Kotlin class: the constructor in its header is private.
pub const SYM_FLAG_KT_PRIVATE_CONSTRUCTOR: u16 = SYM_FLAG_PUB_VIS;
pub const SYM_FLAG_RUST_SELF_PARAM: u16 = 1 << 5;
/// Kotlin's use of that bit: an extension of a builtin type (`fun String.toPath()`), whose owner is
/// the class it is declared in, if any.
pub const SYM_FLAG_KT_EXT_BUILTIN: u16 = SYM_FLAG_RUST_SELF_PARAM;
pub const SYM_FLAG_NESTED_LOCAL: u16 = 1 << 6;
pub const SYM_FLAG_ESCAPING: u16 = 1 << 7;
/// TS ambient declaration (`declare ...`, incl. members of `declare global {}` / `declare module`).
pub const SYM_FLAG_AMBIENT: u16 = 1 << 8;
pub const SYM_FLAG_TEST_NESTED: u16 = 1 << 9;
pub const SYM_FLAG_HAS_ARITY: u16 = 1 << 10;
pub const SYM_FLAG_KT_EXPECT: u16 = 1 << 11;
pub const SYM_FLAG_KT_ACTUAL: u16 = 1 << 12;
/// Resolver blob only: a Swift parameter list follows the symbol (`swift_args`).
pub const SYM_FLAG_SWIFT_PARAMS: u16 = 1 << 13;
/// Kotlin extension function (`fun Route.get(...)`).
pub const SYM_FLAG_KT_EXT: u16 = 1 << 14;
/// A method declared `static` (`public static <E> ImmutableSet<E> of()`).
pub const SYM_FLAG_STATIC: u16 = 1 << 15;

/// Lightweight symbol representation for `resolver.rs` (omits `doc`, duplicated `file_path`,
/// and full `signature` strings — cuts resolver symbol memory by ~70%).
pub struct ResolverSymbol {
    pub id: i64,
    pub file_id: i64,
    pub names: SymNames,
    pub kind: SymbolKind,
    pub start_line: u32,
    pub end_line: u32,
    pub exported: bool,
    pub is_test: bool,
    pub flags: u16,
    pub arity_min: u8,
    pub arity_max: u8,
    /// The language lets no other file use it (`interface::closed_to_other_files`).
    pub file_private: bool,
    /// One declaration of a C# `partial` class.
    pub is_partial: bool,
    /// How many type parameters a C# type or method has: `Policy<TResult>` is another class than `Policy`.
    /// With `NAMES_ITS_TYPES` when a call of the method has to name them.
    pub type_params: u8,
}

/// In `ResolverSymbol::type_params`: no parameter shows the type (`T Get<T>(Guid id)`).
pub(crate) const NAMES_ITS_TYPES: u8 = 0x80;

impl AsRef<ResolverSymbol> for ResolverSymbol {
    fn as_ref(&self) -> &ResolverSymbol {
        self
    }
}

/// A symbol's qualified name and short name in one allocation. The short name is a suffix of the
/// qualified name for nearly every symbol (Dify: all but one of 192k), so it is kept as an offset
/// into it; otherwise it follows the qualified name in the same buffer. The resolver holds every
/// symbol for the whole run, so one block instead of two per symbol is a large share of its heap.
pub struct SymNames {
    buf: Box<str>,
    qn_len: u32,
    /// Start of the short name. Equal to `qn_len` when the name is stored after the qualified name
    /// (or is empty), then it runs to the end of `buf`.
    name_off: u32,
}

impl SymNames {
    pub fn new(name: &str, qualified_name: &str) -> Self {
        let qn_len = u32::try_from(qualified_name.len()).expect("qualified name over 4 GiB");
        if qualified_name.ends_with(name) {
            // A valid UTF-8 suffix starts on a char boundary.
            return SymNames {
                buf: qualified_name.into(),
                qn_len,
                name_off: qn_len - name.len() as u32,
            };
        }
        let mut buf = String::with_capacity(qualified_name.len() + name.len());
        buf.push_str(qualified_name);
        buf.push_str(name);
        SymNames { buf: buf.into_boxed_str(), qn_len, name_off: qn_len }
    }

    #[inline]
    pub fn qualified_name(&self) -> &str {
        // SAFETY: `new` puts a whole string at `..qn_len`, so it ends on a char boundary.
        unsafe { self.buf.get_unchecked(..self.qn_len as usize) }
    }

    #[inline]
    pub fn name(&self) -> &str {
        let end = if self.name_off == self.qn_len { self.buf.len() } else { self.qn_len as usize };
        // SAFETY: `new` makes `name_off..end` a suffix of the qualified name or the appended name.
        unsafe { self.buf.get_unchecked(self.name_off as usize..end) }
    }
}

/// A function or method return type for the resolver: the symbol's names packed as in
/// [`SymNames`] plus the type, two allocations instead of three and no second copy of the short
/// name. Kept for the whole resolve, one per function or method with a known return type.
pub struct FnReturn {
    pub file_id: i64,
    names: SymNames,
    rty: Box<str>,
}

impl FnReturn {
    pub fn new(file_id: i64, name: &str, qualified_name: &str, return_type: &str) -> Self {
        FnReturn { file_id, names: SymNames::new(name, qualified_name), rty: return_type.into() }
    }
    #[inline]
    pub fn name(&self) -> &str {
        self.names.name()
    }
    #[inline]
    pub fn qualified_name(&self) -> &str {
        self.names.qualified_name()
    }
    #[inline]
    pub fn return_type(&self) -> &str {
        &self.rty
    }
}

impl PartialEq for FnReturn {
    fn eq(&self, o: &Self) -> bool {
        self.file_id == o.file_id
            && self.name() == o.name()
            && self.qualified_name() == o.qualified_name()
            && self.rty == o.rty
    }
}

impl std::fmt::Debug for FnReturn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FnReturn")
            .field("file_id", &self.file_id)
            .field("name", &self.name())
            .field("qualified_name", &self.qualified_name())
            .field("return_type", &self.return_type())
            .finish()
    }
}

impl ResolverSymbol {
    #[inline]
    pub fn name(&self) -> &str {
        self.names.name()
    }
    #[inline]
    pub fn qualified_name(&self) -> &str {
        self.names.qualified_name()
    }
    /// Whether the line is one of the symbol's.
    #[inline]
    pub fn spans(&self, line: usize) -> bool {
        self.start_line as usize <= line && line <= self.end_line as usize
    }
    #[inline]
    pub fn is_type_checking(&self) -> bool {
        (self.flags & SYM_FLAG_TYPE_CHECKING) != 0
    }
    #[inline]
    pub fn is_property(&self) -> bool {
        (self.flags & SYM_FLAG_PROPERTY) != 0
    }
    #[inline]
    pub fn is_setter(&self) -> bool {
        (self.flags & SYM_FLAG_SETTER) != 0
    }
    #[inline]
    pub fn is_export_default(&self) -> bool {
        (self.flags & SYM_FLAG_EXPORT_DEFAULT) != 0
    }
    #[inline]
    pub fn is_ambient(&self) -> bool {
        (self.flags & SYM_FLAG_AMBIENT) != 0
    }
    #[inline]
    pub fn is_pub_vis(&self) -> bool {
        (self.flags & SYM_FLAG_PUB_VIS) != 0
    }
    #[inline]
    pub fn has_rust_self_param(&self) -> bool {
        !self.is_kt_ext() && (self.flags & SYM_FLAG_RUST_SELF_PARAM) != 0
    }
    #[inline]
    pub fn is_nested_local(&self) -> bool {
        (self.flags & SYM_FLAG_NESTED_LOCAL) != 0
    }
    #[inline]
    pub fn is_escaping_nested(&self) -> bool {
        (self.flags & SYM_FLAG_ESCAPING) != 0
    }
    #[inline]
    pub fn is_test_nested(&self) -> bool {
        (self.flags & SYM_FLAG_TEST_NESTED) != 0
    }
    #[inline]
    pub fn is_kt_expect(&self) -> bool {
        (self.flags & SYM_FLAG_KT_EXPECT) != 0
    }
    #[inline]
    pub fn is_kt_actual(&self) -> bool {
        (self.flags & SYM_FLAG_KT_ACTUAL) != 0
    }
    /// Only of a Kotlin symbol.
    #[inline]
    pub fn is_kt_override(&self) -> bool {
        (self.flags & SYM_FLAG_KT_OVERRIDE) != 0
    }
    #[inline]
    pub fn is_kt_ext(&self) -> bool {
        (self.flags & SYM_FLAG_KT_EXT) != 0
    }
    #[inline]
    pub fn is_kt_builtin_ext(&self) -> bool {
        self.is_kt_ext() && (self.flags & SYM_FLAG_KT_EXT_BUILTIN) != 0
    }
    #[inline]
    pub fn is_static(&self) -> bool {
        (self.flags & SYM_FLAG_STATIC) != 0
    }
    #[inline]
    pub fn matches_arity(&self, argc: u8) -> bool {
        (self.flags & SYM_FLAG_HAS_ARITY) == 0 || self.kind == SymbolKind::Class || self.takes(argc)
    }
    /// The same, where a Kotlin class stands for the constructor in its header.
    #[inline]
    pub fn takes(&self, argc: u8) -> bool {
        (self.flags & SYM_FLAG_HAS_ARITY) == 0 || argc >= self.arity_min && argc <= self.arity_max
    }
    pub(crate) fn type_param_count(&self) -> u8 {
        self.type_params & !NAMES_ITS_TYPES
    }
    /// Whether a C# call that names this many types can mean the method.
    pub(crate) fn takes_types(&self, named: u8) -> bool {
        if named > 0 { self.type_param_count() == named } else { self.type_params & NAMES_ITS_TYPES == 0 }
    }
    /// `constructor(..)` in a class. Only of a Kotlin symbol.
    pub fn is_kt_constructor(&self) -> bool {
        let class = self.qualified_name().rsplit_once_cc().map_or("", |(class, _)| class);
        self.kind == SymbolKind::Method && !self.is_kt_ext() && class.rsplit_cc().next() == Some(self.name())
    }
    /// Whether two declarations of one name can be versions of each other for two platforms.
    pub fn same_params(&self, other: &Self) -> bool {
        self.kind == other.kind && (self.kind == SymbolKind::Class || self.arity_max == other.arity_max)
    }
}

/// Zero-allocation-detail edge emitted by `resolver.rs` when streaming straight into SQLite.
pub struct ResolvedEdge {
    pub src_file_id: i64,
    pub dst_file_id: i64,
    pub src_symbol_id: Option<i64>,
    pub dst_symbol_id: Option<i64>,
    pub kind: EdgeKind,
    pub weight: f64,
    pub line: Option<usize>,
    pub detail: Cow<'static, str>,
}

// SQLite integers store common hundredths in one byte. Keep arbitrary weights
// as REAL whenever conversion would change even one bit.
fn stored_weight(w: f64) -> rusqlite::types::Value {
    let code = (w * 100.0).round() as i64;
    if (code as f64 / 100.0).to_bits() == w.to_bits() {
        rusqlite::types::Value::Integer(code)
    } else {
        rusqlite::types::Value::Real(w)
    }
}

type EncodedEdgeRow = (i64, i64, Option<i64>, Option<i64>, i64, f64, Option<i64>, i64, i64);

const EDGE_INSERT_PREFIX: &str =
    "INSERT INTO edges (src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight_code, line, detail_id, test_mirror)";

/// A test's call into non-test code is resolved as two edges: the `calls` (or, for a static class
/// reference, `references`) edge and a `test_of` twin with the same ends and line. The twin is not
/// stored; its parent row carries `test_mirror = 1` and readers rebuild it with `test_mirror_of`.
const TEST_MIRROR_CALL: (EdgeKind, f64, &str) = (EdgeKind::Calls, 0.92, "test_call");
const TEST_MIRROR_STATIC: (EdgeKind, f64, &str) = (EdgeKind::References, 0.90, "test_static_class_ref");

/// The parent kind of a foldable `test_of` twin.
fn test_mirror_parent_kind(e: &ResolvedEdge) -> Option<EdgeKind> {
    if e.kind != EdgeKind::TestOf || e.dst_symbol_id.is_none() {
        return None;
    }
    [TEST_MIRROR_CALL, TEST_MIRROR_STATIC]
        .into_iter()
        .find(|(_, w, d)| e.weight == *w && e.detail.as_ref() == *d)
        .map(|(k, _, _)| k)
}

/// Row order of an edge query: the order the old full file indexes gave.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeOrder {
    Any,
    BySrcFile,
    ByDstFileKind,
}

/// The `test_of` twin a `test_mirror` row stands for.
pub(crate) fn test_mirror_of(parent: &GraphEdge) -> GraphEdge {
    let (_, weight, detail) = if parent.kind == EdgeKind::Calls {
        TEST_MIRROR_CALL
    } else {
        TEST_MIRROR_STATIC
    };
    GraphEdge {
        src_file_id: parent.src_file_id,
        dst_file_id: parent.dst_file_id,
        src_symbol_id: parent.src_symbol_id,
        dst_symbol_id: parent.dst_symbol_id,
        kind: EdgeKind::TestOf,
        weight,
        line: parent.line,
        detail: Cow::Borrowed(detail),
    }
}

/// Pair each foldable twin with its parent: `marks[i]` is 1 for a parent that carries its twin,
/// 2 for a twin left out, else 0. Edges arrive grouped by ends (`dedup_resolved_edges` order), so
/// both sit in one run of equal `(files, symbols)`; a twin without a parent there stays a row.
fn fold_test_mirrors(edges: &[ResolvedEdge], marks: &mut Vec<u8>) {
    marks.clear();
    marks.resize(edges.len(), 0);
    let ends = |e: &ResolvedEdge| (e.src_file_id, e.dst_file_id, e.src_symbol_id, e.dst_symbol_id);
    let mut start = 0;
    while start < edges.len() {
        let k = ends(&edges[start]);
        let mut end = start + 1;
        while end < edges.len() && ends(&edges[end]) == k {
            end += 1;
        }
        if end - start >= 2 {
            for m in start..end {
                let Some(pk) = test_mirror_parent_kind(&edges[m]) else {
                    continue;
                };
                let line = edges[m].line;
                if let Some(p) = (start..end)
                    .find(|&p| marks[p] == 0 && edges[p].kind == pk && edges[p].line == line)
                {
                    marks[p] = 1;
                    marks[m] = 2;
                }
            }
        }
        start = end;
    }
}

pub struct EdgeBatchWriter<'conn> {
    tx: rusqlite::Transaction<'conn>,
    kind_counts: [usize; 8],
    diff: Option<EdgeDiff>,
    details: EdgeDetailCache,
    buf: Vec<EncodedEdgeRow>,
    batch_sql: String,
    bulk_agg: Option<readagg::BulkAggAccumulator>,
    dirty_syms: std::collections::HashSet<i64>,
    dirty_srcs: std::collections::HashSet<i64>,
    /// Reused `fold_test_mirrors` marks.
    marks: Vec<u8>,
}

impl<'conn> EdgeBatchWriter<'conn> {
    fn new(
        tx: rusqlite::Transaction<'conn>,
        diff: Option<EdgeDiff>,
        details: EdgeDetailCache,
        precomputed_agg: Option<readagg::BulkAggAccumulator>,
    ) -> Result<Self> {
        let bulk_agg = if diff.is_none() {
            match precomputed_agg {
                Some(agg) => Some(agg),
                None => Some(readagg::BulkAggAccumulator::new_from_tx(&tx)?),
            }
        } else {
            None
        };
        let batch_sql = if diff.is_none() {
            multi_insert_sql(EDGE_INSERT_PREFIX, 9, BULK_BATCH_ROWS)
        } else {
            String::new()
        };
        Ok(Self {
            tx,
            kind_counts: [0; 8],
            diff,
            details,
            buf: Vec::with_capacity(if batch_sql.is_empty() { 0 } else { BULK_BATCH_ROWS }),
            batch_sql,
            bulk_agg,
            dirty_syms: std::collections::HashSet::new(),
            dirty_srcs: std::collections::HashSet::new(),
            marks: Vec::new(),
        })
    }

    fn flush_full_batch(&mut self) -> Result<()> {
        debug_assert_eq!(self.buf.len(), BULK_BATCH_ROWS);
        let mut stmt = self.tx.prepare_cached(&self.batch_sql)?;
        for (i, r) in self.buf.iter().enumerate() {
            let base = i * 9;
            stmt.raw_bind_parameter(base + 1, r.0)?;
            stmt.raw_bind_parameter(base + 2, r.1)?;
            stmt.raw_bind_parameter(base + 3, r.2)?;
            stmt.raw_bind_parameter(base + 4, r.3)?;
            stmt.raw_bind_parameter(base + 5, r.4)?;
            stmt.raw_bind_parameter(base + 6, stored_weight(r.5))?;
            stmt.raw_bind_parameter(base + 7, r.6)?;
            stmt.raw_bind_parameter(base + 8, r.7)?;
            stmt.raw_bind_parameter(base + 9, r.8)?;
        }
        stmt.raw_execute()?;
        self.buf.clear();
        Ok(())
    }

    fn flush_remaining(&mut self) -> Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let mut stmt = self.tx.prepare_cached(
            "INSERT INTO edges (src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight_code, line, detail_id, test_mirror)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for r in self.buf.drain(..) {
            stmt.execute(params![r.0, r.1, r.2, r.3, r.4, stored_weight(r.5), r.6, r.7, r.8])?;
        }
        Ok(())
    }

    /// The results of a file's calls (see `call_result`), in place of the stored ones.
    pub(crate) fn write_call_results(&mut self, file_id: i64, results: Vec<u8>) -> Result<()> {
        self.tx
            .prepare_cached("INSERT OR REPLACE INTO call_results (file_id, blob) VALUES (?1, ?2)")?
            .execute(params![file_id, pack_blob(results)])?;
        Ok(())
    }

    pub fn write_edges(&mut self, edges: &[ResolvedEdge]) -> Result<()> {
        if edges.is_empty() {
            return Ok(());
        }
        let mut marks = std::mem::take(&mut self.marks);
        fold_test_mirrors(edges, &mut marks);
        let res = self.write_marked_edges(edges, &marks);
        self.marks = marks;
        res
    }

    fn write_marked_edges(&mut self, edges: &[ResolvedEdge], marks: &[u8]) -> Result<()> {
        if self.diff.is_some() {
            let mut pending: Vec<EncodedEdgeRow> = Vec::new();
            for (e, &mark) in edges.iter().zip(marks) {
                if mark == 2 || self.diff.as_mut().unwrap().keep(e, mark == 1) {
                    continue;
                }
                let detail_id = self.details.get_or_insert(&self.tx, e.detail.as_ref())?;
                pending.push((
                    e.src_file_id,
                    e.dst_file_id,
                    e.src_symbol_id,
                    e.dst_symbol_id,
                    e.kind.as_code(),
                    e.weight,
                    e.line.map(|l| l as i64),
                    detail_id,
                    i64::from(mark == 1),
                ));
            }
            if !pending.is_empty() {
                let mut stmt = self.tx.prepare_cached(
                    "INSERT INTO edges (src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight_code, line, detail_id, test_mirror)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )?;
                for r in pending {
                    stmt.execute(params![r.0, r.1, r.2, r.3, r.4, stored_weight(r.5), r.6, r.7, r.8])?;
                    if let Some(dst_sid) = r.3 {
                        self.dirty_syms.insert(dst_sid);
                    }
                    if r.0 != r.1 {
                        self.dirty_srcs.insert(r.0);
                    }
                }
            }
            return Ok(());
        }
        for (e, &mark) in edges.iter().zip(marks) {
            let code = e.kind.as_code();
            // Counts and read aggregates see the twin as the edge it stands for.
            self.kind_counts[code as usize] += 1;
            if let Some(ref mut agg) = self.bulk_agg {
                agg.observe(e);
            }
            if mark == 2 {
                continue;
            }
            let detail_id = self.details.get_or_insert(&self.tx, e.detail.as_ref())?;
            self.buf.push((
                e.src_file_id,
                e.dst_file_id,
                e.src_symbol_id,
                e.dst_symbol_id,
                code,
                e.weight,
                e.line.map(|l| l as i64),
                detail_id,
                i64::from(mark == 1),
            ));
            if self.buf.len() == BULK_BATCH_ROWS {
                self.flush_full_batch()?;
            }
        }
        Ok(())
    }

    fn finish_diff(mut self) -> Result<()> {
        self.flush_remaining()?;
        let diff = self.diff.expect("incremental writer");
        {
            let mut delete = self.tx.prepare_cached("DELETE FROM edges WHERE id = ?1")?;
            for (key, ids) in diff.remaining {
                if ids.is_empty() {
                    continue;
                }
                if let Some(dst_sid) = key.dst_symbol {
                    self.dirty_syms.insert(dst_sid);
                }
                if key.src != key.dst {
                    self.dirty_srcs.insert(key.src);
                }
                for id in ids {
                    delete.execute([id])?;
                }
            }
        }
        readagg::recompute_symbol_caller_stats(&self.tx, &self.dirty_syms)?;
        readagg::recompute_file_edge_agg(&self.tx, &self.dirty_srcs)?;
        bump_graph_gen_in_tx(&self.tx)?;
        self.tx.commit()?;
        Ok(())
    }

    pub fn replace_all_barrel_exports(
        &mut self,
        stars: &[(i64, i64)],
        named: &[((i64, String), (i64, String))],
        rust_reexp: &[((i64, String), i64)],
    ) -> Result<()> {
        self.tx.execute("DELETE FROM barrel_exports", [])?;
        self.insert_barrel_exports(stars, named, rust_reexp)?;
        self.tx.execute(
            "INSERT INTO meta (key, value) VALUES ('barrel_exports_ready', '1')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )?;
        Ok(())
    }

    pub fn replace_scoped_barrel_exports(
        &mut self,
        target_fids: &[i64],
        stars: &[(i64, i64)],
        named: &[((i64, String), (i64, String))],
        rust_reexp: &[((i64, String), i64)],
    ) -> Result<()> {
        for chunk in target_fids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!("DELETE FROM barrel_exports WHERE src_file_id IN ({})", ph);
            self.tx
                .execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
        }
        self.insert_barrel_exports(stars, named, rust_reexp)?;
        Ok(())
    }

    fn insert_barrel_exports(
        &mut self,
        stars: &[(i64, i64)],
        named: &[((i64, String), (i64, String))],
        rust_reexp: &[((i64, String), i64)],
    ) -> Result<()> {
        if stars.is_empty() && named.is_empty() && rust_reexp.is_empty() {
            return Ok(());
        }
        let mut stmt = self.tx.prepare_cached(
            "INSERT INTO barrel_exports (src_file_id, kind, exported_as, dst_file_id, dst_name)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for &(src, dst) in stars {
            stmt.execute(params![src, 0i64, Option::<&str>::None, dst, Option::<&str>::None])?;
        }
        for ((src, exp_as), (dst, dst_name)) in named {
            stmt.execute(params![src, 1i64, Some(exp_as.as_str()), dst, Some(dst_name.as_str())])?;
        }
        for ((src, exp_as), dst) in rust_reexp {
            stmt.execute(params![src, 2i64, Some(exp_as.as_str()), dst, Option::<&str>::None])?;
        }
        Ok(())
    }
}

use std::sync::Arc;

pub struct PreparedParsedFile {
    pub(crate) fingerprints: Fingerprints,
    pub parsed: ParsedFile,
    pub path_tokens: Arc<str>,
    pub file_content_tokens: String,
    pub sym_tokens: Vec<(String, String, String)>,
    pub call_blob: Vec<u8>,
    pub n_calls: usize,
    pub call_names: Vec<String>,
    pub py_prop_sets: Vec<(String, String)>,
    pub binding_blob: Vec<u8>,
    pub resolver_blob: Vec<u8>,
}

pub fn prepare_parsed_file(mut pf: ParsedFile) -> PreparedParsedFile {
    let path_tokens: Arc<str> = Arc::from(split_code_tokens(&pf.rel_path));
    let file_content_tokens = prepare_file_content_tokens(&pf.file_fts_text);
    // W1: free raw full-file text on the parse worker thread.
    pf.file_fts_text = String::new();
    let sym_tokens: Vec<(String, String, String)> = pf
        .symbols
        .iter_mut()
        .map(|s| {
            let tokens = if crate::model::is_nested_sig(&s.signature) {
                (String::new(), String::new(), String::new())
            } else {
                let mut name_q = String::with_capacity(
                    (s.name.len() + s.qualified_name.len() + 2) * 3 / 2,
                );
                split_code_tokens_into(&s.name, &mut name_q);
                split_code_tokens_into(&s.qualified_name, &mut name_q);
                (
                    name_q,
                    split_code_tokens(&s.signature),
                    split_code_tokens(&s.body_snippet),
                )
            };
            // W1: free raw body snippets on the parse worker thread.
            s.body_snippet = String::new();
            tokens
        })
        .collect();
    let n_calls = pf.calls.len();
    let call_blob = crate::callblob::encode(&pf.calls);
    let mut name_set: crate::model::FastSet<&str> =
        crate::model::FastSet::with_capacity_and_hasher(pf.calls.len().min(256), Default::default());
    let mut py_prop_sets: Vec<(String, String)> = Vec::new();
    for c in &pf.calls {
        name_set.insert(c.callee_name.as_str());
        if matches!(
            c.receiver.as_deref(),
            Some("@prop_set:self") | Some("@prop_set:cls") | Some("@prop_set:this")
        ) {
            py_prop_sets.push((c.caller_qualified_name.clone(), c.callee_name.clone()));
        }
    }
    let mut call_names: Vec<String> = name_set.into_iter().map(|s| s.to_string()).collect();
    call_names.sort_unstable();
    // W1: free ParsedCall structs on the parse worker thread.
    pf.calls = Vec::new();
    // W4: encode function-scoped bindings into one per-file blob before stripping non-crossfile rows.
    let binding_blob = bindblob::encode(&pf.local_bindings);
    // S2 + R-b: precompute flags, return types, S2 resolver blob, and S0 fingerprints on the worker.
    let (resolver_blob, fingerprints) =
        resblob::encode_with_fingerprints(&pf, &py_prop_sets, &binding_blob, &call_blob);
    pf.local_bindings
        .retain(|(scope, _, _)| bindblob::is_crossfile_scope(scope));
    PreparedParsedFile {
        fingerprints,
        parsed: pf,
        path_tokens,
        file_content_tokens,
        sym_tokens,
        call_blob: pack_blob(call_blob),
        n_calls,
        call_names,
        py_prop_sets,
        binding_blob: pack_blob(binding_blob),
        resolver_blob: pack_blob(resolver_blob),
    }
}

struct FtsFileBatch {
    file_id: i64,
    path_tokens: Arc<str>,
    file_content_tokens: String,
    symbols: Vec<(i64, String, String, String, String)>,
}

// Rebuilds can move the edges table beyond 256 MiB. Let broad scans
// read up to 1 GiB directly from the file without private page copies.
const SCAN_MAPPING: &str = "PRAGMA mmap_size = 1073741824;";

/// Which exported, non-test names `file_symbol_summary_for_arch` keeps per file.
#[derive(Clone, Copy)]
pub(crate) enum ExportedNames {
    /// The first `n` in symbol id order.
    FirstN(usize),
    /// The `n` lexicographically smallest distinct names, kept sorted. Louvain cluster labels
    /// rank names by (file PageRank, name) and take `CLUSTER_TOP_SYMBOLS` distinct ones, so a
    /// file can never contribute a name beyond its own smallest `CLUSTER_TOP_SYMBOLS`.
    SmallestDistinct(usize),
}

/// One `symbols` row borrowed from SQLite (see `GraphStore::for_each_symbol_lite`).
pub struct SymbolLiteRow<'a> {
    pub id: i64,
    pub file_id: i64,
    pub file_path: &'a str,
    pub name: &'a str,
    pub qualified_name: &'a str,
    pub kind: SymbolKind,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: &'a str,
    pub exported: bool,
    pub is_test: bool,
}

/// Which exported symbols an audit of unused code has.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ExportedCode {
    None,
    /// Those that nothing uses, without those that only tests use.
    Unused,
    All,
}

pub struct GraphStore {
    conn: Connection,
    pub db_path: PathBuf,
    pub fts_db_path: PathBuf,
    last_bulk_symbols: usize,
    last_bulk_resolver_blobs: Vec<(FileRecord, i64, Vec<u8>)>,
    last_bulk_heading_docs: crate::model::FastMap<i64, String>,
    bulk_ingest_indexes_deferred: bool,
    pending_ingest_indexes: Option<std::thread::JoinHandle<Result<()>>>,
    pending_fts_gen: Option<String>,
}

impl Drop for GraphStore {
    fn drop(&mut self) {
        if let Some(h) = self.pending_ingest_indexes.take() {
            let _ = h.join();
        }
    }
}

pub fn resolve_fts_db_path(repo_root: &Path) -> PathBuf {
    resolve_db_path(repo_root).with_file_name("index-fts.db")
}

fn fts_db_path_for(db_path: &Path) -> PathBuf {
    db_path.with_file_name("index-fts.db")
}

fn bump_graph_gen_in_tx(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let cur: i64 = tx
        .query_row("SELECT value FROM meta WHERE key = 'graph_gen'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let next = cur.saturating_add(1);
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('graph_gen', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![next.to_string()],
    )?;
    // `get_cmd_cache` validates `graph_gen`, so stale entries are ignored immediately
    // and pruned lazily on `put_cmd_cache` instead of loading cache pages during `sync`.
    Ok(())
}

fn new_fts_generation() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut h = blake3::Hasher::new();
    h.update(&nanos.to_le_bytes());
    h.update(&pid.to_le_bytes());
    h.update(&seq.to_le_bytes());
    h.finalize().to_hex().to_string()
}

// Allow WAL space reuse up to 256 MiB between transactions within a live process while
// letting SQLite remove `-wal` and `-shm` sidecars on last connection close (avoiding
// 64 KB of lingering `-shm` files on tiny/unparsed repos and up to 256 MiB of idle WALs).
fn persist_wal(conn: &Connection, schema: &std::ffi::CStr) -> Result<()> {
    let pragma = if schema == c"main" {
        "PRAGMA main.journal_size_limit = 268435456"
    } else {
        "PRAGMA fts.journal_size_limit = 268435456"
    };
    conn.query_row(pragma, [], |_| Ok(()))?;
    Ok(())
}

fn create_fts_schema_standalone(fts_path: &Path) -> Result<()> {
    let conn = Connection::open(fts_path)
        .with_context(|| format!("opening FTS SQLite db {}", fts_path.display()))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        CREATE TABLE IF NOT EXISTS fts_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
        CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
            name_text,
            path_text,
            sig_text,
            doc_text,
            body_text,
            tokenize = 'porter unicode61',
            content = '',
            contentless_delete = 1
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
            path_text,
            content_text,
            tokenize = 'porter unicode61',
            content = '',
            contentless_delete = 1
        );
        ",
    )?;
    persist_wal(&conn, c"main")
}

fn create_fts_schema_attached(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS fts.fts_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
        CREATE VIRTUAL TABLE IF NOT EXISTS fts.symbols_fts USING fts5(
            name_text,
            path_text,
            sig_text,
            doc_text,
            body_text,
            tokenize = 'porter unicode61',
            content = '',
            contentless_delete = 1
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS fts.files_fts USING fts5(
            path_text,
            content_text,
            tokenize = 'porter unicode61',
            content = '',
            contentless_delete = 1
        );
        ",
    )?;
    Ok(())
}

pub fn is_global_storage() -> bool {
    std::env::var("RIPGRAPH_STORAGE")
        .map(|v| v.eq_ignore_ascii_case("global"))
        .unwrap_or(false)
}

/// Resolve the SQLite index path for `repo_root`:
/// - Local default: `<repo_root>/.ripgraph/index.db`
/// - Global mode (`--global` or `RIPGRAPH_STORAGE=global`): `~/.ripgraph/repos/<hash16>/index.db`
pub fn resolve_db_path(repo_root: &Path) -> PathBuf {
    if is_global_storage() {
        let canon = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        let norm = canon.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        let hash = blake3::hash(norm.as_bytes()).to_hex();
        let short = &hash.as_str()[..16];
        crate::laya::ripgraph_home_dir()
            .join("repos")
            .join(short)
            .join("index.db")
    } else {
        repo_root.join(".ripgraph").join("index.db")
    }
}

/// Silently ensure `.ripgraph/` is listed in `.git/info/exclude` (never dirtying `.gitignore`
/// and keeping `git status` clean, including inside git worktrees).
/// Returns `Ok(true)` if `info/exclude` was updated.
pub fn ensure_git_info_exclude(repo_root: &Path) -> Result<bool> {
    let Some(common_git) = crate::git::resolve_git_common_dir(repo_root) else {
        return Ok(false);
    };
    let info_dir = common_git.join("info");
    fs::create_dir_all(&info_dir)?;
    let exclude_path = info_dir.join("exclude");
    let existing = fs::read_to_string(&exclude_path).unwrap_or_default();
    if existing
        .lines()
        .any(|l| l.trim() == ".ripgraph" || l.trim() == ".ripgraph/")
    {
        return Ok(false);
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str("# ripgraph local code graph index\n.ripgraph/\n");
    fs::write(&exclude_path, updated)?;
    Ok(true)
}

// Configure the sorter before opening the edge transaction. SQLite cannot
// switch temp_store inside a transaction once the TEMP database is open.
struct IndexSort<'a>(&'a mut Connection);

impl<'a> IndexSort<'a> {
    fn new(conn: &'a mut Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA threads = 0; PRAGMA temp_store = FILE;")?;
        Ok(Self(conn))
    }
}

impl Drop for IndexSort<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("PRAGMA temp_store = MEMORY;");
    }
}

struct FkOffGuard<'a> {
    conn: &'a mut Connection,
    active: bool,
}

impl<'a> FkOffGuard<'a> {
    fn new(conn: &'a mut Connection, disable: bool) -> Result<Self> {
        if disable {
            conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        }
        Ok(Self {
            conn,
            active: disable,
        })
    }
}

impl Drop for FkOffGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.conn.execute_batch("PRAGMA foreign_keys = ON;");
        }
    }
}

const INGEST_INDEXES_SQL: &str = "
    CREATE INDEX IF NOT EXISTS idx_call_names_name ON call_names(callee_name);
    CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbols(file_id);
    CREATE INDEX IF NOT EXISTS idx_symbols_name_nocase ON symbols(name COLLATE NOCASE);
    CREATE INDEX IF NOT EXISTS idx_symbols_qname_nocase ON symbols(qualified_name COLLATE NOCASE);
    CREATE INDEX IF NOT EXISTS idx_imports_file ON imports(file_id);
    CREATE INDEX IF NOT EXISTS idx_literals_file ON literals(file_id);
    CREATE INDEX IF NOT EXISTS idx_literals_val ON literals(value);
    CREATE INDEX IF NOT EXISTS idx_py_prop_sets_file ON py_prop_sets(file_id);
    CREATE INDEX IF NOT EXISTS idx_bindings_file ON bindings(file_id);
    CREATE INDEX IF NOT EXISTS idx_field_types_file ON field_types(file_id);
    CREATE INDEX IF NOT EXISTS idx_supertypes_file ON supertypes(file_id);
    CREATE INDEX IF NOT EXISTS idx_barrel_exports_src ON barrel_exports(src_file_id);
";

impl GraphStore {
    pub fn open(repo_root: &Path) -> Result<Self> {
        Self::open_with_mapping(repo_root, true)
    }

    /// Read-only main-DB handle without attaching `fts` (used by `stats` so it reads from
    /// shared OS mmap without mapping or parsing the separate FTS database).
    pub(crate) fn open_readonly_main(repo_root: &Path) -> Result<Self> {
        let db_path = resolve_db_path(repo_root);
        let fts_db_path = fts_db_path_for(&db_path);
        let conn = Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening read-only SQLite db {}", db_path.display()))?;
        conn.execute_batch(
            "
            PRAGMA query_only = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16384;
            ",
        )?;
        conn.execute_batch(SCAN_MAPPING)?;
        Ok(Self {
            conn,
            db_path,
            fts_db_path,
            last_bulk_symbols: 0,
            last_bulk_resolver_blobs: Vec::new(),
            last_bulk_heading_docs: crate::model::FastMap::default(),
            bulk_ingest_indexes_deferred: false,
            pending_ingest_indexes: None,
            pending_fts_gen: None,
        })
    }

    pub(crate) fn schema_is_current(&self) -> bool {
        self.get_meta("schema_version")
            .ok()
            .flatten()
            .as_deref()
            == Some(SCHEMA_VERSION)
    }

    pub(crate) fn open_for_lookup(repo_root: &Path) -> Result<Self> {
        // A single indexed lookup touches few pages. On Windows even an
        // untouched mapping consumes private commit for its page tables.
        Self::open_with_mapping(repo_root, false)
    }

    /// Lightweight read-only open for single-target `--no-sync` lookups (e.g. `impact`) that do
    /// not touch FTS or write to SQLite: avoids `ATTACH fts`, `PRAGMA journal_mode = WAL`, and
    /// creating/unlinking WAL/SHM sidecars on close. Returns `Ok(None)` if the DB is absent,
    /// outdated, or empty so the caller falls back to `ensure_synced_with`.
    pub(crate) fn try_open_readonly_for_lookup(repo_root: &Path) -> Result<Option<Self>> {
        let db_path = resolve_db_path(repo_root);
        if !db_path.exists() {
            return Ok(None);
        }
        let Ok(conn) = Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            return Ok(None);
        };
        let _ = conn.execute_batch(
            "
            PRAGMA query_only = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16384;
            PRAGMA mmap_size = 0;
            ",
        );
        let store = Self {
            conn,
            fts_db_path: fts_db_path_for(&db_path),
            db_path,
            last_bulk_symbols: 0,
            last_bulk_resolver_blobs: Vec::new(),
            last_bulk_heading_docs: crate::model::FastMap::default(),
            bulk_ingest_indexes_deferred: false,
            pending_ingest_indexes: None,
            pending_fts_gen: None,
        };
        if !store.schema_is_current() {
            return Ok(None);
        }
        let has_files: bool = store
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM files)", [], |r| r.get(0))
            .unwrap_or(false);
        if !has_files {
            return Ok(None);
        }
        Ok(Some(store))
    }

    /// W9: bulk fresh/forced index opens with mmap_size = 0 so Windows does not
    /// map database views during append-heavy writes.
    pub(crate) fn open_for_bulk(repo_root: &Path) -> Result<Self> {
        Self::open_with_mapping(repo_root, false)
    }

    fn open_with_mapping(repo_root: &Path, map: bool) -> Result<Self> {
        let db_path = resolve_db_path(repo_root);
        let fts_db_path = fts_db_path_for(&db_path);
        if let Some(dir) = db_path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        if !is_global_storage() {
            let _ = ensure_git_info_exclude(repo_root);
        }
        let fts_existed = fts_db_path.exists();
        if !fts_existed {
            create_fts_schema_standalone(&fts_db_path)?;
        }
        let conn = Connection::open(&db_path)
            .with_context(|| format!("opening SQLite db {}", db_path.display()))?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -65536;
            ",
        )?;
        if map {
            conn.execute_batch(SCAN_MAPPING)?;
        }
        conn.execute(
            "ATTACH DATABASE ?1 AS fts",
            params![fts_db_path.to_string_lossy().as_ref()],
        )?;

        persist_wal(&conn, c"main")?;
        persist_wal(&conn, c"fts")?;
        let mut store = Self {
            conn,
            db_path,
            fts_db_path,
            last_bulk_symbols: 0,
            last_bulk_resolver_blobs: Vec::new(),
            last_bulk_heading_docs: crate::model::FastMap::default(),
            bulk_ingest_indexes_deferred: false,
            pending_ingest_indexes: None,
            pending_fts_gen: None,
        };
        store.init_schema(fts_existed)?;
        Ok(store)
    }

    fn attach_fts(&self) -> Result<()> {
        self.conn.execute(
            "ATTACH DATABASE ?1 AS fts",
            params![self.fts_db_path.to_string_lossy().as_ref()],
        )?;
        persist_wal(&self.conn, c"fts")
    }

    fn detach_fts(&self) {
        let _ = self.conn.execute("DETACH DATABASE fts", []);
    }

    fn get_fts_meta(&self, key: &str) -> Result<Option<String>> {
        let res = self
            .conn
            .query_row(
                "SELECT value FROM fts.fts_meta WHERE key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .optional();
        match res {
            Ok(v) => Ok(v),
            Err(_) => Ok(None),
        }
    }

    fn set_fts_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO fts.fts_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Open a lightweight read-only WAL snapshot connection to the same SQLite database so
    /// streamed edge resolution can read `file_calls`/`file_bindings` slices while the primary
    /// connection holds an open bulk write transaction on `edges`.
    pub fn open_readonly(&self) -> Result<Self> {
        self.open_readonly_with_options(true, -32768)
    }

    /// W9: read-only resolver connection for bulk full-repo indexing (16 MiB cache;
    /// writer and FTS connections use mmap_size = 0 while reader keeps fast mapped reads).
    pub(crate) fn open_readonly_bulk(&self) -> Result<Self> {
        self.open_readonly_with_options(true, -16384)
    }

    fn open_readonly_with_options(&self, map: bool, cache_size: i64) -> Result<Self> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening read-only SQLite db {}", self.db_path.display()))?;
        conn.execute_batch(&format!(
            "
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = {cache_size};
            "
        ))?;
        if map {
            conn.execute_batch(SCAN_MAPPING)?;
        } else {
            conn.execute_batch("PRAGMA mmap_size = 0;")?;
        }
        Ok(Self {
            conn,
            db_path: self.db_path.clone(),
            fts_db_path: self.fts_db_path.clone(),
            last_bulk_symbols: 0,
            last_bulk_resolver_blobs: Vec::new(),
            last_bulk_heading_docs: crate::model::FastMap::default(),
            bulk_ingest_indexes_deferred: false,
            pending_ingest_indexes: None,
            pending_fts_gen: None,
        })
    }

    /// R-a: open an independent read-only WAL connection from `db_path` for Layer 2 prefetching.
    pub(crate) fn open_readonly_from_path(db_path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening read-only SQLite db {}", db_path.display()))?;
        conn.execute_batch(
            "
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16384;
            ",
        )?;
        conn.execute_batch(SCAN_MAPPING)?;
        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
            fts_db_path: fts_db_path_for(db_path),
            last_bulk_symbols: 0,
            last_bulk_resolver_blobs: Vec::new(),
            last_bulk_heading_docs: crate::model::FastMap::default(),
            bulk_ingest_indexes_deferred: false,
            pending_ingest_indexes: None,
            pending_fts_gen: None,
        })
    }

    /// Q4 / Q5: open an independent read-only WAL connection with `fts` attached (for parallel FTS queries).
    pub(crate) fn open_readonly_with_fts(db_path: &Path) -> Result<Self> {
        let fts_db_path = fts_db_path_for(db_path);
        let conn = Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening read-only SQLite db {}", db_path.display()))?;
        conn.execute_batch(
            "
            PRAGMA query_only = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -2048;
            ",
        )?;
        conn.execute_batch(SCAN_MAPPING)?;
        conn.execute(
            "ATTACH DATABASE ?1 AS fts",
            params![fts_db_path.to_string_lossy().as_ref()],
        )?;
        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
            fts_db_path,
            last_bulk_symbols: 0,
            last_bulk_resolver_blobs: Vec::new(),
            last_bulk_heading_docs: crate::model::FastMap::default(),
            bulk_ingest_indexes_deferred: false,
            pending_ingest_indexes: None,
            pending_fts_gen: None,
        })
    }

    /// W6: run a non-blocking PASSIVE WAL checkpoint on an independent connection
    /// so committed ingest frames flush to the main DB while the resolver runs.
    pub(crate) fn checkpoint_passive_on_path(db_path: &Path) -> Result<()> {
        let conn = Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening checkpoint connection {}", db_path.display()))?;
        conn.execute_batch(
            "
            PRAGMA mmap_size = 0;
            PRAGMA cache_size = -4096;
            PRAGMA busy_timeout = 0;
            PRAGMA wal_checkpoint(PASSIVE);
            ",
        )?;
        Ok(())
    }

    /// W6 + W9: configure bulk mode (`synchronous=OFF`, `wal_autocheckpoint=0`,
    /// `mmap_size=0`, 4 MiB page cache) during fresh/forced bulk indexing, restoring
    /// normal durability and autocheckpoint afterward.
    pub fn set_bulk_mode(&mut self, enabled: bool) -> Result<()> {
        if enabled {
            // Bulk inserts append to rowid tables (secondary indexes are deferred), so a small
            // cache writes as fast as a large one; 4 MiB instead of 16 MiB measured the same
            // ingest time and a lower parse-phase peak.
            self.conn.execute_batch(
                "
                PRAGMA synchronous = OFF;
                PRAGMA wal_autocheckpoint = 0;
                PRAGMA mmap_size = 0;
                PRAGMA cache_size = -4096;
                ",
            )?;
        } else {
            self.conn.execute_batch(
                "
                PRAGMA synchronous = NORMAL;
                PRAGMA wal_autocheckpoint = 1000;
                ",
            )?;
        }
        Ok(())
    }

    fn reset_fts_db(&mut self) -> Result<()> {
        self.detach_fts();
        let wal = PathBuf::from(format!("{}-wal", self.fts_db_path.display()));
        let shm = PathBuf::from(format!("{}-shm", self.fts_db_path.display()));
        let removed_main = fs::remove_file(&self.fts_db_path).is_ok();
        let _ = fs::remove_file(&wal);
        let _ = fs::remove_file(&shm);
        if removed_main || !self.fts_db_path.exists() {
            create_fts_schema_standalone(&self.fts_db_path)?;
            self.attach_fts()?;
        } else {
            // Fallback if another handle kept index-fts.db open on Windows
            self.attach_fts()?;
            self.conn.execute_batch(
                "
                DROP TABLE IF EXISTS fts.symbols_fts;
                DROP TABLE IF EXISTS fts.files_fts;
                DROP TABLE IF EXISTS fts.fts_meta;
                ",
            )?;
            create_fts_schema_attached(&self.conn)?;
        }
        Ok(())
    }

    fn drop_data_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA foreign_keys = OFF;
            DROP TABLE IF EXISTS main.cmd_cache;
            DROP TABLE IF EXISTS main.file_edge_agg;
            DROP TABLE IF EXISTS main.symbol_caller_stats;
            DROP TABLE IF EXISTS main.resolver_inputs;
            DROP TABLE IF EXISTS main.dir_stats;
            DROP TABLE IF EXISTS main.skipped_names;
            DROP TABLE IF EXISTS main.skipped_files;
            DROP TABLE IF EXISTS main.edges;
            DROP TABLE IF EXISTS main.edge_details;
            DROP TABLE IF EXISTS main.edge_kind_counts;
            DROP TABLE IF EXISTS main.barrel_exports;
            DROP TABLE IF EXISTS main.supertypes;
            DROP TABLE IF EXISTS main.literals;
            DROP TABLE IF EXISTS main.field_types;
            DROP TABLE IF EXISTS main.file_bindings;
            DROP TABLE IF EXISTS main.bindings;
            DROP TABLE IF EXISTS main.py_prop_sets;
            DROP TABLE IF EXISTS main.call_names;
            DROP TABLE IF EXISTS main.file_calls;
            DROP TABLE IF EXISTS main.call_results;
            DROP TABLE IF EXISTS main.calls_raw;
            DROP TABLE IF EXISTS main.imports;
            DROP TABLE IF EXISTS main.symbols_fts;
            DROP TABLE IF EXISTS main.files_fts;
            DROP TABLE IF EXISTS main.symbols;
            DROP TABLE IF EXISTS main.files;
            DELETE FROM meta WHERE key IN ('git_head', 'cochange_pairs', 'cochange_limit', 'config_fingerprint', 'config_files', 'config_file_stats', 'edge_kind_counts', 'dirty_tree_fp', 'dirty_files_list', 'fts_generation', 'barrel_exports_ready', 'graph_gen', 'index_inputs');
            PRAGMA foreign_keys = ON;
            ",
        )?;
        Ok(())
    }

    /// Fast bulk wipe used by `index --force` so re-indexing over an existing database never runs
    /// per-file `ON DELETE CASCADE` scans across tens of thousands of files.
    pub fn clear_all_data(&mut self) -> Result<()> {
        self.drop_data_tables()?;
        self.create_data_tables()?;
        self.reset_fts_db()?;
        let gen = new_fts_generation();
        self.set_fts_meta("fts_generation", &gen)?;
        self.set_meta("fts_generation", &gen)?;
        Ok(())
    }

    /// Drop secondary ingestion indexes before bulk full-repo writes so SQLite avoids random
    /// B-tree updates across hundreds of thousands of rows; pair with `create_ingest_indexes()`.
    pub fn drop_ingest_indexes(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "
            DROP INDEX IF EXISTS idx_symbols_file;
            DROP INDEX IF EXISTS idx_symbols_name;
            DROP INDEX IF EXISTS idx_symbols_name_nocase;
            DROP INDEX IF EXISTS idx_symbols_qname;
            DROP INDEX IF EXISTS idx_symbols_qname_nocase;
            DROP INDEX IF EXISTS idx_imports_file;
            DROP INDEX IF EXISTS idx_call_names_name;
            DROP INDEX IF EXISTS idx_call_names_file;
            DROP INDEX IF EXISTS idx_py_prop_sets_file;
            DROP INDEX IF EXISTS idx_calls_callee;
            DROP INDEX IF EXISTS idx_calls_file;
            DROP INDEX IF EXISTS idx_bindings_file_scope;
            DROP INDEX IF EXISTS idx_bindings_file;
            DROP INDEX IF EXISTS idx_field_types_file;
            DROP INDEX IF EXISTS idx_field_types_name;
            DROP INDEX IF EXISTS idx_supertypes_file;
            DROP INDEX IF EXISTS idx_literals_file;
            DROP INDEX IF EXISTS idx_literals_val;
            ",
        )?;
        self.bulk_ingest_indexes_deferred = true;
        Ok(())
    }

    /// Recreate secondary ingestion indexes in one sequential pass after bulk full-repo writes.
    pub fn create_ingest_indexes(&mut self) -> Result<()> {
        self.bulk_ingest_indexes_deferred = false;
        if let Some(handle) = self.pending_ingest_indexes.take() {
            match handle.join() {
                Ok(res) => res?,
                Err(_) => anyhow::bail!("ingest index builder thread panicked"),
            }
        } else {
            let sort = IndexSort::new(&mut self.conn)?;
            sort.0.execute_batch(INGEST_INDEXES_SQL)?;
        }
        if let Some(gen) = self.pending_fts_gen.take() {
            self.set_meta("fts_generation", &gen)?;
        }
        Ok(())
    }

    pub(crate) fn take_pending_ingest_indexes(
        &mut self,
    ) -> Option<std::thread::JoinHandle<Result<()>>> {
        self.bulk_ingest_indexes_deferred = false;
        self.pending_ingest_indexes.take()
    }

    /// W7: build deferred ingestion indexes on an independent writer connection while
    /// FTS finishes committing and the resolver decodes S2 blobs and builds maps.
    pub(crate) fn create_ingest_indexes_on_path(db_path: &Path) -> Result<()> {
        let mut conn = Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening index builder connection {}", db_path.display()))?;
        // 16 MiB also bounds each index sorter's in-memory run (it spills to temp files beyond
        // that). The build overlaps resolver loading, whose peak a 64 MiB cache raised by ~48 MB
        // on Dify without making the build finish sooner.
        conn.execute_batch(
            "
            PRAGMA synchronous = OFF;
            PRAGMA wal_autocheckpoint = 0;
            PRAGMA mmap_size = 0;
            PRAGMA cache_size = -16384;
            PRAGMA busy_timeout = 5000;
            ",
        )?;
        let sort = IndexSort::new(&mut conn)?;
        sort.0.execute_batch(INGEST_INDEXES_SQL)?;
        Ok(())
    }

    fn init_schema(&mut self, fts_existed: bool) -> Result<()> {
        if let Ok(Some(ver)) = self.get_meta("schema_version") {
            if ver == SCHEMA_VERSION {
                if fts_existed {
                    let main_gen = self.get_meta("fts_generation").ok().flatten();
                    let fts_gen = self.get_fts_meta("fts_generation").ok().flatten();
                    if main_gen.is_some() && main_gen == fts_gen {
                        return Ok(());
                    }
                }
                // FTS file missing or generation mismatch (e.g. crash mid-bulk-build):
                // clear files so `ensure_synced` automatically triggers a clean full rebuild.
                self.clear_all_data()?;
                return Ok(());
            }
        }
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;",
        )?;

        let cur_ver = self.get_meta("schema_version")?;
        if cur_ver.as_deref() != Some(SCHEMA_VERSION) {
            self.clear_all_data()?;
            self.set_meta("schema_version", SCHEMA_VERSION)?;
        }
        Ok(())
    }

    fn create_data_tables(&mut self) -> Result<()> {
        let sort = IndexSort::new(&mut self.conn)?;
        sort.0.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS files (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL UNIQUE,
                language TEXT NOT NULL,
                hash TEXT NOT NULL,
                mtime INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL DEFAULT 0,
                size INTEGER NOT NULL DEFAULT 0,
                line_count INTEGER NOT NULL,
                is_test INTEGER NOT NULL DEFAULT 0,
                is_module INTEGER NOT NULL DEFAULT 0,
                has_parse_error INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS symbols (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                qualified_name TEXT NOT NULL,
                kind TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                signature TEXT NOT NULL,
                doc TEXT NOT NULL DEFAULT '',
                exported INTEGER NOT NULL DEFAULT 0,
                is_test INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS imports (
                id INTEGER PRIMARY KEY,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                raw_module TEXT NOT NULL,
                imported_name TEXT,
                alias TEXT,
                line INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS file_calls (
                file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
                n_calls INTEGER NOT NULL,
                blob BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS call_results (
                file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
                blob BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS call_names (
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                callee_name TEXT NOT NULL,
                PRIMARY KEY (file_id, callee_name)
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS py_prop_sets (
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                caller_qname TEXT NOT NULL,
                callee_name TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS bindings (
                id INTEGER PRIMARY KEY,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                scope_qname TEXT NOT NULL DEFAULT '<module>',
                var_name TEXT NOT NULL,
                type_hint TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS file_bindings (
                file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
                blob BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS field_types (
                id INTEGER PRIMARY KEY,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                owner_type TEXT NOT NULL,
                field_name TEXT NOT NULL,
                field_type TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS literals (
                id INTEGER PRIMARY KEY,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                value TEXT NOT NULL,
                line INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS supertypes (
                id INTEGER PRIMARY KEY,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                symbol_qname TEXT NOT NULL,
                supertype_name TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS edge_details (
                id INTEGER PRIMARY KEY,
                text TEXT NOT NULL UNIQUE
            );
            INSERT OR IGNORE INTO edge_details (id, text) VALUES (0, '');

            CREATE TABLE IF NOT EXISTS edges (
                id INTEGER PRIMARY KEY,
                src_file_id INTEGER NOT NULL,
                dst_file_id INTEGER NOT NULL,
                src_symbol_id INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
                dst_symbol_id INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
                kind INTEGER NOT NULL,
                weight_code NOT NULL,
                weight REAL GENERATED ALWAYS AS (
                    CASE WHEN typeof(weight_code) = 'integer'
                         THEN weight_code / 100.0 ELSE weight_code END
                ) VIRTUAL,
                line INTEGER,
                detail_id INTEGER NOT NULL DEFAULT 0,
                -- 1: this `calls` / `references` row from test code also stands for its `test_of`
                -- twin (same ends and line), which is not stored; see `test_mirror_of`.
                test_mirror INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbols(file_id);
            CREATE INDEX IF NOT EXISTS idx_symbols_name_nocase ON symbols(name COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_symbols_qname_nocase ON symbols(qualified_name COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_imports_file ON imports(file_id);
            CREATE INDEX IF NOT EXISTS idx_call_names_name ON call_names(callee_name);
            CREATE INDEX IF NOT EXISTS idx_py_prop_sets_file ON py_prop_sets(file_id);
            CREATE INDEX IF NOT EXISTS idx_bindings_file ON bindings(file_id);
            CREATE INDEX IF NOT EXISTS idx_field_types_file ON field_types(file_id);
            CREATE INDEX IF NOT EXISTS idx_supertypes_file ON supertypes(file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_src_file ON edges(src_file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_file ON edges(dst_file_id, kind) WHERE dst_symbol_id IS NULL OR kind = 3;
            CREATE INDEX IF NOT EXISTS idx_edges_src_sym ON edges(src_symbol_id, kind);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_sym ON edges(dst_symbol_id, kind);
            CREATE INDEX IF NOT EXISTS idx_edges_kind_rare ON edges(kind) WHERE kind = 1 OR kind = 4 OR kind = 6;
            CREATE INDEX IF NOT EXISTS idx_literals_file ON literals(file_id);
            CREATE INDEX IF NOT EXISTS idx_literals_val ON literals(value);

            CREATE TABLE IF NOT EXISTS barrel_exports (
                src_file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                kind INTEGER NOT NULL,
                exported_as TEXT,
                dst_file_id INTEGER NOT NULL,
                dst_name TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_barrel_exports_src ON barrel_exports(src_file_id);

            CREATE TABLE IF NOT EXISTS file_roles (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                role TEXT NOT NULL,
                confidence REAL NOT NULL
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS dir_stats (
                dir_rel TEXT PRIMARY KEY,
                mtime_ns INTEGER NOT NULL
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS skipped_files (
                id INTEGER PRIMARY KEY,
                path TEXT NOT NULL UNIQUE,
                language TEXT NOT NULL,
                reason TEXT NOT NULL,
                size INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS skipped_names (
                name INTEGER NOT NULL,
                file INTEGER NOT NULL,
                PRIMARY KEY (name, file)
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS cmd_cache (
                key TEXT PRIMARY KEY,
                graph_gen INTEGER NOT NULL,
                payload BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS edge_kind_counts (
                kind INTEGER PRIMARY KEY,
                n INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS symbol_caller_stats (
                symbol_id INTEGER PRIMARY KEY REFERENCES symbols(id) ON DELETE CASCADE,
                prod_direct INTEGER NOT NULL,
                prod_import INTEGER NOT NULL,
                test_direct INTEGER NOT NULL,
                test_import INTEGER NOT NULL,
                prod_in_deg INTEGER NOT NULL,
                total_in_deg INTEGER NOT NULL,
                prod_weak INTEGER NOT NULL,
                test_weak INTEGER NOT NULL,
                prod_subclasses INTEGER NOT NULL,
                test_subclasses INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS file_edge_agg (
                src_file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
                blob BLOB NOT NULL
            );
            ",
        )?;
        sort.0.execute_batch(EDGE_KIND_TRIGGERS_SQL)?;

        Ok(())
    }

    /// A touch or checkout can change timestamps while preserving content.
    /// Guard the update against a concurrent replacement of the indexed row.
    pub(crate) fn refresh_unchanged_stat(
        &self, path: &str, hash: &str, ns: i64, size: i64,
    ) -> Result<()> {
        self.conn.prepare_cached(
            "UPDATE files SET mtime = ?3 / 1000000000, mtime_ns = ?3, size = ?4
             WHERE path = ?1 AND hash = ?2 AND (mtime_ns != ?3 OR size != ?4)",
        )?.execute(params![path, hash, ns, size])?;
        Ok(())
    }

    pub(crate) fn index_file_stats(&self) -> Result<HashMap<String, (String, i64, i64)>> {
        let mut stmt = self.conn.prepare("SELECT path, hash, mtime_ns, size FROM files")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn existing_file_hashes(&self) -> Result<HashMap<String, (i64, String, i64)>> {
        let mut stmt = self.conn.prepare("SELECT id, path, hash, mtime FROM files")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                (
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ),
            ))
        })?;
        let mut map = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            map.insert(k, v);
        }
        Ok(map)
    }

    /// Point-lookup variant of `existing_file_hashes` for incremental `sync` of a bounded path set.
    pub(crate) fn existing_file_hashes_for_paths<'a, I>(
        &self,
        paths: I,
    ) -> Result<HashMap<String, (i64, String, i64)>>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut stmt = self
            .conn
            .prepare("SELECT id, hash, mtime FROM files WHERE path = ?1")?;
        let mut map = HashMap::new();
        for p in paths {
            if map.contains_key(p) {
                continue;
            }
            if let Some(row) = stmt
                .query_row(params![p], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .optional()?
            {
                map.insert(p.to_string(), row);
            }
        }
        Ok(map)
    }

    pub(crate) fn remove_files_by_paths(&mut self, paths: &[String]) -> Result<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut removed = 0usize;
        let mut dirty_syms: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut dirty_srcs: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for path in paths {
            let id_opt: Option<i64> = tx
                .query_row(
                    "SELECT id FROM files WHERE path = ?1",
                    params![path],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = id_opt {
                {
                    let mut st = tx.prepare_cached(
                        "SELECT DISTINCT dst_symbol_id FROM edges WHERE src_file_id = ?1 AND dst_symbol_id IS NOT NULL",
                    )?;
                    let mut rows = st.query(params![id])?;
                    while let Some(r) = rows.next()? {
                        dirty_syms.insert(r.get(0)?);
                    }
                }
                {
                    let mut st = tx.prepare_cached(
                        &format!(
                            "SELECT DISTINCT e.src_file_id FROM edges e WHERE {} AND e.src_file_id != ?1",
                            edges_into_files("e.", "?1")
                        ),
                    )?;
                    let mut rows = st.query(params![id])?;
                    while let Some(r) = rows.next()? {
                        dirty_srcs.insert(r.get(0)?);
                    }
                }
                tx.execute(
                    "DELETE FROM fts.symbols_fts WHERE rowid IN (SELECT id FROM symbols WHERE file_id = ?1)",
                    params![id],
                )?;
                tx.execute("DELETE FROM fts.files_fts WHERE rowid = ?1", params![id])?;
                delete_symbolless_file_edges(&tx, id)?;
                tx.execute("DELETE FROM files WHERE id = ?1", params![id])?;
                removed += 1;
            }
        }
        if removed > 0 {
            readagg::recompute_symbol_caller_stats(&tx, &dirty_syms)?;
            readagg::recompute_file_edge_agg(&tx, &dirty_srcs)?;
            bump_graph_gen_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(removed)
    }

    pub fn remove_missing_files(
        &mut self,
        keep_paths: &std::collections::HashSet<String>,
    ) -> Result<usize> {
        let existing = self.existing_file_hashes()?;
        let mut removed = 0usize;
        let mut dirty_syms: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut dirty_srcs: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let tx = self.conn.transaction()?;
        for (path, (id, _, _)) in existing {
            if !keep_paths.contains(&path) {
                {
                    let mut st = tx.prepare_cached(
                        "SELECT DISTINCT dst_symbol_id FROM edges WHERE src_file_id = ?1 AND dst_symbol_id IS NOT NULL",
                    )?;
                    let mut rows = st.query(params![id])?;
                    while let Some(r) = rows.next()? {
                        dirty_syms.insert(r.get(0)?);
                    }
                }
                {
                    let mut st = tx.prepare_cached(
                        &format!(
                            "SELECT DISTINCT e.src_file_id FROM edges e WHERE {} AND e.src_file_id != ?1",
                            edges_into_files("e.", "?1")
                        ),
                    )?;
                    let mut rows = st.query(params![id])?;
                    while let Some(r) = rows.next()? {
                        dirty_srcs.insert(r.get(0)?);
                    }
                }
                tx.execute(
                    "DELETE FROM fts.symbols_fts WHERE rowid IN (SELECT id FROM symbols WHERE file_id = ?1)",
                    params![id],
                )?;
                tx.execute("DELETE FROM fts.files_fts WHERE rowid = ?1", params![id])?;
                delete_symbolless_file_edges(&tx, id)?;
                tx.execute("DELETE FROM files WHERE id = ?1", params![id])?;
                removed += 1;
            }
        }
        if removed > 0 {
            readagg::recompute_symbol_caller_stats(&tx, &dirty_syms)?;
            readagg::recompute_file_edge_agg(&tx, &dirty_srcs)?;
            bump_graph_gen_in_tx(&tx)?;
        }
        tx.commit()?;
        Ok(removed)
    }

    pub fn upsert_parsed_files(&mut self, parsed_files: &[ParsedFile]) -> Result<()> {
        let prepared: Vec<PreparedParsedFile> = parsed_files
            .iter()
            .cloned()
            .map(prepare_parsed_file)
            .collect();
        let mut no_timer = crate::StageTimer::disabled();
        self.upsert_prepared_stream(false, prepared, &mut no_timer)?;
        Ok(())
    }

    pub(crate) fn write_changes(
        &mut self,
        files: &[PreparedParsedFile],
        timer: &mut crate::StageTimer,
    ) -> Result<usize> {
        self.upsert_prepared_impl(files.iter(), timer)
    }

    pub fn upsert_prepared_files(&mut self, prepared_files: &[PreparedParsedFile]) -> Result<()> {
        let mut no_timer = crate::StageTimer::disabled();
        self.upsert_prepared_impl(prepared_files.iter(), &mut no_timer)?;
        Ok(())
    }

    /// Stream an iterator of `PreparedParsedFile`s into ONE SQLite transaction with all statements
    /// prepared once outside the loop. When `is_bulk_empty` is true (fresh/`--force` index), skips
    /// per-file `SELECT id FROM files` checks completely; when false, updates existing `files` rows
    /// IN PLACE so `file_id` (and `co_change` edges) stay stable across incremental syncs!
    pub fn upsert_prepared_stream<I>(
        &mut self,
        is_bulk_empty: bool,
        prepared_iter: I,
        timer: &mut crate::StageTimer,
    ) -> Result<usize>
    where
        I: IntoIterator<Item = PreparedParsedFile>,
    {
        if is_bulk_empty {
            return self.upsert_prepared_bulk_parallel_fts(prepared_iter, timer);
        }
        self.upsert_prepared_impl(prepared_iter, timer)
    }

    fn upsert_prepared_impl<I, B>(
        &mut self,
        prepared_iter: I,
        timer: &mut crate::StageTimer,
    ) -> Result<usize>
    where
        I: IntoIterator<Item = B>,
        B: std::borrow::Borrow<PreparedParsedFile>,
    {
        let mut count = 0usize;
        let timed = timer.enabled();
        let tx = self.conn.transaction()?;
        {
            let mut save_inputs = interface::writer(&tx)?;
            let mut find_file_stmt = tx.prepare("SELECT id, is_test FROM files WHERE path = ?1")?;
            let mut dirty_syms: std::collections::HashSet<i64> = std::collections::HashSet::new();
            let mut dirty_srcs: std::collections::HashSet<i64> = std::collections::HashSet::new();
            let mut del_sym_fts_stmt = tx.prepare(
                "DELETE FROM fts.symbols_fts WHERE rowid IN (SELECT id FROM symbols WHERE file_id = ?1)",
            )?;
            let mut del_file_fts_stmt = tx.prepare("DELETE FROM fts.files_fts WHERE rowid = ?1")?;
            let mut del_syms_stmt = tx.prepare("DELETE FROM symbols WHERE file_id = ?1")?;
            let mut del_imps_stmt = tx.prepare("DELETE FROM imports WHERE file_id = ?1")?;
            let mut del_file_calls_stmt = tx.prepare("DELETE FROM file_calls WHERE file_id = ?1")?;
            let mut del_call_names_stmt = tx.prepare("DELETE FROM call_names WHERE file_id = ?1")?;
            let mut del_py_props_stmt = tx.prepare("DELETE FROM py_prop_sets WHERE file_id = ?1")?;
            let mut del_binds_stmt = tx.prepare("DELETE FROM bindings WHERE file_id = ?1")?;
            let mut del_file_binds_stmt = tx.prepare("DELETE FROM file_bindings WHERE file_id = ?1")?;
            let mut del_ft_stmt = tx.prepare("DELETE FROM field_types WHERE file_id = ?1")?;
            let mut del_lit_stmt = tx.prepare("DELETE FROM literals WHERE file_id = ?1")?;
            let mut del_sup_stmt = tx.prepare("DELETE FROM supertypes WHERE file_id = ?1")?;
            let mut upd_file_stmt = tx.prepare(
                "UPDATE files SET language = ?2, hash = ?3, mtime = ?4, mtime_ns = ?5, size = ?6, line_count = ?7, is_test = ?8, is_module = ?9, has_parse_error = ?10 WHERE id = ?1",
            )?;
            let mut ins_file_stmt = tx.prepare(
                "INSERT INTO files (path, language, hash, mtime, mtime_ns, size, line_count, is_test, is_module, has_parse_error) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            let mut file_fts_stmt = tx.prepare(
                "INSERT INTO fts.files_fts (rowid, path_text, content_text) VALUES (?1, ?2, ?3)",
            )?;
            let mut sym_stmt = tx.prepare(
                "INSERT INTO symbols (file_id, name, qualified_name, kind, start_line, end_line, signature, doc, exported, is_test)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            let mut fts_stmt = tx.prepare(
                "INSERT INTO fts.symbols_fts (rowid, name_text, path_text, sig_text, doc_text, body_text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let mut sup_stmt = tx.prepare(
                "INSERT INTO supertypes (file_id, symbol_qname, supertype_name) VALUES (?1, ?2, ?3)",
            )?;
            let mut imp_stmt = tx.prepare(
                "INSERT INTO imports (file_id, raw_module, imported_name, alias, line) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut file_calls_stmt = tx.prepare(
                "INSERT INTO file_calls (file_id, n_calls, blob) VALUES (?1, ?2, ?3)",
            )?;
            let mut call_names_stmt =
                tx.prepare("INSERT INTO call_names (file_id, callee_name) VALUES (?1, ?2)")?;
            let mut py_props_stmt = tx.prepare(
                "INSERT INTO py_prop_sets (file_id, caller_qname, callee_name) VALUES (?1, ?2, ?3)",
            )?;
            let mut bind_stmt = tx.prepare(
                "INSERT INTO bindings (file_id, scope_qname, var_name, type_hint) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut file_binds_stmt = tx.prepare(
                "INSERT INTO file_bindings (file_id, blob) VALUES (?1, ?2)",
            )?;
            let mut ft_stmt = tx.prepare(
                "INSERT INTO field_types (file_id, owner_type, field_name, field_type) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut lit_stmt =
                tx.prepare("INSERT INTO literals (file_id, value, line) VALUES (?1, ?2, ?3)")?;

            let mut iter = prepared_iter.into_iter();
            loop {
                let next_item = if timed {
                    let tw = std::time::Instant::now();
                    let item = iter.next();
                    crate::WRITER_WAIT_NS.fetch_add(
                        tw.elapsed().as_nanos() as u64,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    item
                } else {
                    iter.next()
                };
                let Some(item) = next_item else {
                    break;
                };
                let prep = item.borrow();
                count += 1;
                let pf = &prep.parsed;
                let old_file: Option<(i64, i64)> = find_file_stmt
                    .query_row(params![pf.rel_path], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                let mut old_symbols = Vec::new();
                let file_id = if let Some((id, old_is_test)) = old_file {
                    if interface::matches(&tx, id, &prep.fingerprints)?.is_some() {
                        old_symbols = interface::symbol_ids(&tx, id, pf)?;
                    }
                    del_sym_fts_stmt.execute(params![id])?;
                    del_file_fts_stmt.execute(params![id])?;
                    if old_symbols.is_empty() {
                        // Collect affected targets & sources BEFORE symbol deletion cascades to edges.
                        {
                            let mut st = tx.prepare_cached(
                                "SELECT DISTINCT e.dst_symbol_id
                                 FROM edges e
                                 JOIN symbols s ON s.id = e.src_symbol_id
                                 WHERE s.file_id = ?1 AND e.dst_symbol_id IS NOT NULL",
                            )?;
                            let mut rows = st.query(params![id])?;
                            while let Some(r) = rows.next()? {
                                dirty_syms.insert(r.get(0)?);
                            }
                        }
                        {
                            let mut st = tx.prepare_cached(
                                "SELECT DISTINCT e.src_file_id
                                 FROM edges e
                                 JOIN symbols s ON s.id = e.dst_symbol_id
                                 WHERE s.file_id = ?1",
                            )?;
                            let mut rows = st.query(params![id])?;
                            while let Some(r) = rows.next()? {
                                dirty_srcs.insert(r.get(0)?);
                            }
                        }
                        if (old_is_test != 0) != pf.is_test {
                            let mut st = tx.prepare_cached(
                                "SELECT DISTINCT dst_symbol_id FROM edges WHERE src_file_id = ?1 AND dst_symbol_id IS NOT NULL",
                            )?;
                            let mut rows = st.query(params![id])?;
                            while let Some(r) = rows.next()? {
                                dirty_syms.insert(r.get(0)?);
                            }
                        }
                        del_syms_stmt.execute(params![id])?;
                    }
                    del_imps_stmt.execute(params![id])?;
                    del_file_calls_stmt.execute(params![id])?;
                    del_call_names_stmt.execute(params![id])?;
                    del_py_props_stmt.execute(params![id])?;
                    del_binds_stmt.execute(params![id])?;
                    del_file_binds_stmt.execute(params![id])?;
                    del_ft_stmt.execute(params![id])?;
                    del_lit_stmt.execute(params![id])?;
                    del_sup_stmt.execute(params![id])?;
                    upd_file_stmt.execute(params![
                        id,
                        pf.language.as_str(),
                        pf.hash,
                        pf.mtime,
                        pf.mtime_ns,
                        pf.file_size,
                        pf.line_count as i64,
                        if pf.is_test { 1 } else { 0 },
                        if pf.is_es_module { 1 } else { 0 },
                        if pf.has_parse_error { 1 } else { 0 }
                    ])?;
                    id
                } else {
                    ins_file_stmt.execute(params![
                        pf.rel_path,
                        pf.language.as_str(),
                        pf.hash,
                        pf.mtime,
                        pf.mtime_ns,
                        pf.file_size,
                        pf.line_count as i64,
                        if pf.is_test { 1 } else { 0 },
                        if pf.is_es_module { 1 } else { 0 },
                        if pf.has_parse_error { 1 } else { 0 }
                    ])?;
                    tx.last_insert_rowid()
                };

                let mut previous = old_symbols.into_iter();
                file_fts_stmt.execute(params![
                    file_id,
                    prep.path_tokens.as_ref(),
                    &prep.file_content_tokens
                ])?;
                let mut first_sym_id = 0i64;
                for (sym_idx, (s, (name_tokens, sig_tokens, body_tokens))) in
                    pf.symbols.iter().zip(prep.sym_tokens.iter()).enumerate()
                {
                    sym_stmt.execute(params![
                        file_id,
                        s.name,
                        s.qualified_name,
                        s.kind.as_str(),
                        s.start_line as i64,
                        s.end_line as i64,
                        s.signature,
                        s.doc,
                        if s.exported { 1 } else { 0 },
                        if s.is_test { 1 } else { 0 }
                    ])?;
                    let sym_id = tx.last_insert_rowid();
                    if sym_idx == 0 {
                        first_sym_id = sym_id;
                    } else {
                        anyhow::ensure!(
                            sym_id == first_sym_id + sym_idx as i64,
                            "non-contiguous symbol id {} (expected {}) for file {}",
                            sym_id,
                            first_sym_id + sym_idx as i64,
                            pf.rel_path
                        );
                    }
                    if let Some(old) = previous.next() {
                        interface::remap(&tx, old, sym_id)?;
                    }
                    if !crate::model::is_nested_sig(&s.signature) {
                        fts_stmt.execute(params![
                            sym_id,
                            name_tokens,
                            prep.path_tokens.as_ref(),
                            sig_tokens,
                            &s.doc,
                            body_tokens
                        ])?;
                    }
                    for sup in &s.supertypes {
                        sup_stmt.execute(params![file_id, s.qualified_name, sup])?;
                    }
                }
                for (class, base) in &pf.extension_bases {
                    sup_stmt.execute(params![file_id, class, base])?;
                }
                save_inputs.execute(params![
                    file_id,
                    &prep.fingerprints.0[..],
                    first_sym_id,
                    prep.resolver_blob.as_slice()
                ])?;
                for imp in &pf.imports {
                    imp_stmt.execute(params![
                        file_id,
                        imp.raw_module,
                        imp.imported_name,
                        imp.alias,
                        imp.line as i64
                    ])?;
                }
                if prep.n_calls > 0 {
                    file_calls_stmt.execute(params![
                        file_id,
                        prep.n_calls as i64,
                        prep.call_blob.as_slice()
                    ])?;
                    for cn in &prep.call_names {
                        call_names_stmt.execute(params![file_id, cn])?;
                    }
                    for (cq, cn) in &prep.py_prop_sets {
                        py_props_stmt.execute(params![file_id, cq, cn])?;
                    }
                }
                for (scope, k, v) in &pf.local_bindings {
                    bind_stmt.execute(params![file_id, scope, k, v])?;
                }
                if !prep.binding_blob.is_empty() {
                    file_binds_stmt.execute(params![file_id, prep.binding_blob.as_slice()])?;
                }
                for (owner, fname, fty) in &pf.field_types {
                    ft_stmt.execute(params![file_id, owner, fname, fty])?;
                }
                for (val, line) in &pf.literals {
                    lit_stmt.execute(params![file_id, val, *line as i64])?;
                }
            }
            if count > 0 {
                readagg::recompute_symbol_caller_stats(&tx, &dirty_syms)?;
                readagg::recompute_file_edge_agg(&tx, &dirty_srcs)?;
                bump_graph_gen_in_tx(&tx)?;
            }
        }
        if timed {
            let parse_cpu_ms =
                (crate::PARSE_CPU_NS.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000) as u128;
            let walk_cpu_ms =
                (crate::WALK_CPU_NS.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000) as u128;
            let writer_wait_ms =
                (crate::WRITER_WAIT_NS.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000)
                    as u128;
            timer.mark(
                "parse_write_stream",
                &[
                    ("parse_cpu_ms", parse_cpu_ms),
                    ("walk_cpu_ms", walk_cpu_ms),
                    ("writer_wait_ms", writer_wait_ms),
                ],
            );
        }
        tx.commit()?;
        timer.mark("ingest_commit", &[]);
        Ok(count)
    }

    /// Bulk-empty ingest path: detaches `index-fts.db` and streams FTS5 writes to a dedicated
    /// background SQLite writer thread concurrently with main-DB writes, joining and stamping a
    /// matching `fts_generation` in both DBs once both transactions commit.
    fn upsert_prepared_bulk_parallel_fts<I>(
        &mut self,
        prepared_iter: I,
        timer: &mut crate::StageTimer,
    ) -> Result<usize>
    where
        I: IntoIterator<Item = PreparedParsedFile>,
    {
        let timed = timer.enabled();
        let new_gen = new_fts_generation();
        // Clear main's fts_generation before starting so any crash mid-bulk-build forces a clean rebuild on next open.
        self.conn
            .execute("DELETE FROM meta WHERE key = 'fts_generation'", [])?;
        self.detach_fts();

        let fts_path = self.fts_db_path.clone();
        let fts_gen_thread = new_gen.clone();
        let chan_cap = std::cmp::max(32, 2 * rayon::current_num_threads());
        let (fts_tx, fts_rx) = std::sync::mpsc::sync_channel::<FtsFileBatch>(chan_cap);

        let fts_handle = std::thread::spawn(move || -> Result<()> {
            let mut fconn = Connection::open(&fts_path)
                .with_context(|| format!("opening FTS writer db {}", fts_path.display()))?;
            // W2 + W9: always-fresh FTS file uses MEMORY journal, mmap_size=0, 4 MiB cache during bulk
            // (FTS5 appends whole segments; a 16 MiB cache measured no faster).
            // If another handle keeps `index-fts.db` open in WAL mode (e.g. concurrent reader on Windows),
            // switching out of WAL returns SQLITE_BUSY; fall back cleanly to WAL mode in that case.
            let switched_to_memory = fconn
                .query_row("PRAGMA journal_mode = MEMORY", [], |r| r.get::<_, String>(0))
                .map(|m| m.eq_ignore_ascii_case("memory"))
                .unwrap_or(false);
            fconn.execute_batch(
                "
                PRAGMA synchronous = OFF;
                PRAGMA temp_store = MEMORY;
                PRAGMA cache_size = -4096;
                PRAGMA mmap_size = 0;
                ",
            )?;
            let tx = fconn.transaction()?;
            {
                // W2: larger hashsize (16 MiB per table), automerge=0, crisismerge=64 during bulk only.
                tx.execute_batch(
                    "
                    INSERT INTO symbols_fts(symbols_fts, rank) VALUES('automerge', 0);
                    INSERT INTO symbols_fts(symbols_fts, rank) VALUES('crisismerge', 64);
                    INSERT INTO symbols_fts(symbols_fts, rank) VALUES('hashsize', 16777216);
                    INSERT INTO files_fts(files_fts, rank) VALUES('automerge', 0);
                    INSERT INTO files_fts(files_fts, rank) VALUES('crisismerge', 64);
                    INSERT INTO files_fts(files_fts, rank) VALUES('hashsize', 16777216);
                    ",
                )?;
                let mut file_fts_stmt = tx.prepare(
                    "INSERT INTO files_fts (rowid, path_text, content_text) VALUES (?1, ?2, ?3)",
                )?;
                let mut sym_fts_stmt = tx.prepare(
                    "INSERT INTO symbols_fts (rowid, name_text, path_text, sig_text, doc_text, body_text)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for batch in fts_rx {
                    file_fts_stmt.execute(params![
                        batch.file_id,
                        batch.path_tokens.as_ref(),
                        &batch.file_content_tokens
                    ])?;
                    for (sym_id, name_tokens, sig_tokens, doc, body_tokens) in &batch.symbols {
                        sym_fts_stmt.execute(params![
                            sym_id,
                            name_tokens,
                            batch.path_tokens.as_ref(),
                            sig_tokens,
                            doc,
                            body_tokens
                        ])?;
                    }
                }
                // W2: restore default FTS5 merge/hash settings before commit so future syncs stay bounded.
                tx.execute_batch(
                    "
                    INSERT INTO symbols_fts(symbols_fts, rank) VALUES('automerge', 4);
                    INSERT INTO symbols_fts(symbols_fts, rank) VALUES('crisismerge', 16);
                    INSERT INTO symbols_fts(symbols_fts, rank) VALUES('hashsize', 1048576);
                    INSERT INTO files_fts(files_fts, rank) VALUES('automerge', 4);
                    INSERT INTO files_fts(files_fts, rank) VALUES('crisismerge', 16);
                    INSERT INTO files_fts(files_fts, rank) VALUES('hashsize', 1048576);
                    ",
                )?;
                tx.execute(
                    "INSERT INTO fts_meta (key, value) VALUES ('fts_generation', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![fts_gen_thread],
                )?;
            }
            tx.commit()?;
            if switched_to_memory {
                fconn.execute_batch("PRAGMA journal_mode = WAL;")?;
            }
            fconn.execute_batch("PRAGMA synchronous = NORMAL;")?;
            persist_wal(&fconn, c"main")?;
            Ok(())
        });

        self.last_bulk_resolver_blobs.clear();
        self.last_bulk_heading_docs.clear();
        let mut count = 0usize;
        let mut sym_count = 0usize;
        let mut bulk_blobs: Vec<(FileRecord, i64, Vec<u8>)> = Vec::new();
        let mut bulk_heading_docs: crate::model::FastMap<i64, String> =
            crate::model::FastMap::default();
        let main_res: Result<()> = (|| {
            let fk_guard = FkOffGuard::new(&mut self.conn, true)?;
            let tx = fk_guard.conn.transaction()?;
            {
                let mut save_inputs = interface::writer(&tx)?;
                let mut ins_file_stmt = tx.prepare(
                    "INSERT INTO files (path, language, hash, mtime, mtime_ns, size, line_count, is_test, is_module, has_parse_error) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )?;
                let mut sym_stmt = tx.prepare(
                    "INSERT INTO symbols (file_id, name, qualified_name, kind, start_line, end_line, signature, doc, exported, is_test)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )?;
                let mut file_calls_stmt = tx.prepare(
                    "INSERT INTO file_calls (file_id, n_calls, blob) VALUES (?1, ?2, ?3)",
                )?;
                let mut file_binds_stmt = tx.prepare(
                    "INSERT INTO file_bindings (file_id, blob) VALUES (?1, ?2)",
                )?;

                // W4: 64-row multi-VALUES bulk insert statements + 1-row tails.
                let sup_batch_sql = multi_insert_sql(
                    "INSERT INTO supertypes (file_id, symbol_qname, supertype_name)",
                    3,
                    BULK_BATCH_ROWS,
                );
                let mut sup_batch = tx.prepare(&sup_batch_sql)?;
                let mut sup_stmt = tx.prepare(
                    "INSERT INTO supertypes (file_id, symbol_qname, supertype_name) VALUES (?1, ?2, ?3)",
                )?;
                let mut sup_buf: Vec<(i64, String, String)> = Vec::with_capacity(BULK_BATCH_ROWS);

                let imp_batch_sql = multi_insert_sql(
                    "INSERT INTO imports (file_id, raw_module, imported_name, alias, line)",
                    5,
                    BULK_BATCH_ROWS,
                );
                let mut imp_batch = tx.prepare(&imp_batch_sql)?;
                let mut imp_stmt = tx.prepare(
                    "INSERT INTO imports (file_id, raw_module, imported_name, alias, line) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                let mut imp_buf: Vec<(i64, String, Option<String>, Option<String>, i64)> =
                    Vec::with_capacity(BULK_BATCH_ROWS);

                let cn_batch_sql = multi_insert_sql(
                    "INSERT INTO call_names (file_id, callee_name)",
                    2,
                    BULK_BATCH_ROWS,
                );
                let mut cn_batch = tx.prepare(&cn_batch_sql)?;
                let mut call_names_stmt = tx.prepare(
                    "INSERT INTO call_names (file_id, callee_name) VALUES (?1, ?2)",
                )?;
                let mut cn_buf: Vec<(i64, String)> = Vec::with_capacity(BULK_BATCH_ROWS);

                let pp_batch_sql = multi_insert_sql(
                    "INSERT INTO py_prop_sets (file_id, caller_qname, callee_name)",
                    3,
                    BULK_BATCH_ROWS,
                );
                let mut pp_batch = tx.prepare(&pp_batch_sql)?;
                let mut py_props_stmt = tx.prepare(
                    "INSERT INTO py_prop_sets (file_id, caller_qname, callee_name) VALUES (?1, ?2, ?3)",
                )?;
                let mut pp_buf: Vec<(i64, String, String)> = Vec::with_capacity(BULK_BATCH_ROWS);

                let bind_batch_sql = multi_insert_sql(
                    "INSERT INTO bindings (file_id, scope_qname, var_name, type_hint)",
                    4,
                    BULK_BATCH_ROWS,
                );
                let mut bind_batch = tx.prepare(&bind_batch_sql)?;
                let mut bind_stmt = tx.prepare(
                    "INSERT INTO bindings (file_id, scope_qname, var_name, type_hint) VALUES (?1, ?2, ?3, ?4)",
                )?;
                let mut bind_buf: Vec<(i64, String, String, String)> =
                    Vec::with_capacity(BULK_BATCH_ROWS);

                let ft_batch_sql = multi_insert_sql(
                    "INSERT INTO field_types (file_id, owner_type, field_name, field_type)",
                    4,
                    BULK_BATCH_ROWS,
                );
                let mut ft_batch = tx.prepare(&ft_batch_sql)?;
                let mut ft_stmt = tx.prepare(
                    "INSERT INTO field_types (file_id, owner_type, field_name, field_type) VALUES (?1, ?2, ?3, ?4)",
                )?;
                let mut ft_buf: Vec<(i64, String, String, String)> =
                    Vec::with_capacity(BULK_BATCH_ROWS);

                let lit_batch_sql = multi_insert_sql(
                    "INSERT INTO literals (file_id, value, line)",
                    3,
                    BULK_BATCH_ROWS,
                );
                let mut lit_batch = tx.prepare(&lit_batch_sql)?;
                let mut lit_stmt = tx.prepare(
                    "INSERT INTO literals (file_id, value, line) VALUES (?1, ?2, ?3)",
                )?;
                let mut lit_buf: Vec<(i64, String, i64)> = Vec::with_capacity(BULK_BATCH_ROWS);

                let mut iter = prepared_iter.into_iter();
                loop {
                    let next_item = if timed {
                        let tw = std::time::Instant::now();
                        let item = iter.next();
                        crate::WRITER_WAIT_NS.fetch_add(
                            tw.elapsed().as_nanos() as u64,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        item
                    } else {
                        iter.next()
                    };
                    let Some(prep) = next_item else {
                        break;
                    };
                    count += 1;
                    let PreparedParsedFile {
                        fingerprints,
                        parsed: pf,
                        path_tokens,
                        file_content_tokens,
                        sym_tokens,
                        call_blob,
                        n_calls,
                        call_names,
                        py_prop_sets,
                        binding_blob,
                        resolver_blob,
                    } = prep;

                    ins_file_stmt.execute(params![
                        pf.rel_path,
                        pf.language.as_str(),
                        pf.hash,
                        pf.mtime,
                        pf.mtime_ns,
                        pf.file_size,
                        pf.line_count as i64,
                        if pf.is_test { 1 } else { 0 },
                        if pf.is_es_module { 1 } else { 0 },
                        if pf.has_parse_error { 1 } else { 0 }
                    ])?;
                    let file_id = tx.last_insert_rowid();

                    sym_count += pf.symbols.len();
                    let mut fts_syms = Vec::with_capacity(pf.symbols.len());
                    let mut first_sym_id = 0i64;
                    // W1: move per-symbol token Strings and `doc` into FtsFileBatch with zero clones.
                    for (sym_idx, (s, (name_tokens, sig_tokens, body_tokens))) in
                        pf.symbols.into_iter().zip(sym_tokens.into_iter()).enumerate()
                    {
                        sym_stmt.execute(params![
                            file_id,
                            s.name,
                            s.qualified_name,
                            s.kind.as_str(),
                            s.start_line as i64,
                            s.end_line as i64,
                            s.signature,
                            s.doc,
                            if s.exported { 1 } else { 0 },
                            if s.is_test { 1 } else { 0 }
                        ])?;
                        let sym_id = tx.last_insert_rowid();
                        if sym_idx == 0 {
                            first_sym_id = sym_id;
                        } else {
                            anyhow::ensure!(
                                sym_id == first_sym_id + sym_idx as i64,
                                "non-contiguous symbol id {} (expected {}) for file {}",
                                sym_id,
                                first_sym_id + sym_idx as i64,
                                pf.rel_path
                            );
                        }
                        if s.kind == SymbolKind::Heading && !s.doc.is_empty() {
                            bulk_heading_docs.insert(sym_id, s.doc.clone());
                        }
                        if !crate::model::is_nested_sig(&s.signature) {
                            fts_syms.push((
                                sym_id,
                                name_tokens,
                                sig_tokens,
                                s.doc,
                                body_tokens,
                            ));
                        }
                        for sup in s.supertypes {
                            sup_buf.push((file_id, s.qualified_name.clone(), sup));
                        }
                    }
                    sup_buf.extend(pf.extension_bases.into_iter().map(|(class, base)| (file_id, class, base)));
                    while sup_buf.len() >= BULK_BATCH_ROWS {
                        for (i, r) in sup_buf.drain(..BULK_BATCH_ROWS).enumerate() {
                            let b = i * 3;
                            sup_batch.raw_bind_parameter(b + 1, r.0)?;
                            sup_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                            sup_batch.raw_bind_parameter(b + 3, r.2.as_str())?;
                        }
                        sup_batch.raw_execute()?;
                    }
                    save_inputs.execute(params![
                        file_id,
                        &fingerprints.0[..],
                        first_sym_id,
                        resolver_blob.as_slice()
                    ])?;
                    // R-d: hand compact per-file S2 blobs directly to the resolver.
                    bulk_blobs.push((
                        FileRecord {
                            id: file_id,
                            path: pf.rel_path,
                            language: pf.language,
                            hash: String::new(),
                            mtime: 0,
                            line_count: 0,
                            is_test: pf.is_test,
                            is_module: pf.is_es_module,
                        },
                        first_sym_id,
                        resolver_blob,
                    ));
                    let _ = fts_tx.send(FtsFileBatch {
                        file_id,
                        path_tokens,
                        file_content_tokens,
                        symbols: fts_syms,
                    });

                    for imp in pf.imports {
                        imp_buf.push((
                            file_id,
                            imp.raw_module,
                            imp.imported_name,
                            imp.alias,
                            imp.line as i64,
                        ));
                        if imp_buf.len() == BULK_BATCH_ROWS {
                            for (i, r) in imp_buf.iter().enumerate() {
                                let b = i * 5;
                                imp_batch.raw_bind_parameter(b + 1, r.0)?;
                                imp_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                                imp_batch.raw_bind_parameter(b + 3, r.2.as_deref())?;
                                imp_batch.raw_bind_parameter(b + 4, r.3.as_deref())?;
                                imp_batch.raw_bind_parameter(b + 5, r.4)?;
                            }
                            imp_batch.raw_execute()?;
                            imp_buf.clear();
                        }
                    }
                    if n_calls > 0 {
                        file_calls_stmt.execute(params![
                            file_id,
                            n_calls as i64,
                            call_blob.as_slice()
                        ])?;
                        for cn in call_names {
                            cn_buf.push((file_id, cn));
                            if cn_buf.len() == BULK_BATCH_ROWS {
                                for (i, r) in cn_buf.iter().enumerate() {
                                    let b = i * 2;
                                    cn_batch.raw_bind_parameter(b + 1, r.0)?;
                                    cn_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                                }
                                cn_batch.raw_execute()?;
                                cn_buf.clear();
                            }
                        }
                        for (cq, cn) in py_prop_sets {
                            pp_buf.push((file_id, cq, cn));
                            if pp_buf.len() == BULK_BATCH_ROWS {
                                for (i, r) in pp_buf.iter().enumerate() {
                                    let b = i * 3;
                                    pp_batch.raw_bind_parameter(b + 1, r.0)?;
                                    pp_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                                    pp_batch.raw_bind_parameter(b + 3, r.2.as_str())?;
                                }
                                pp_batch.raw_execute()?;
                                pp_buf.clear();
                            }
                        }
                    }
                    for (scope, k, v) in pf.local_bindings {
                        bind_buf.push((file_id, scope, k, v));
                        if bind_buf.len() == BULK_BATCH_ROWS {
                            for (i, r) in bind_buf.iter().enumerate() {
                                let b = i * 4;
                                bind_batch.raw_bind_parameter(b + 1, r.0)?;
                                bind_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                                bind_batch.raw_bind_parameter(b + 3, r.2.as_str())?;
                                bind_batch.raw_bind_parameter(b + 4, r.3.as_str())?;
                            }
                            bind_batch.raw_execute()?;
                            bind_buf.clear();
                        }
                    }
                    if !binding_blob.is_empty() {
                        file_binds_stmt.execute(params![file_id, binding_blob.as_slice()])?;
                    }
                    for (owner, fname, fty) in pf.field_types {
                        ft_buf.push((file_id, owner, fname, fty));
                        if ft_buf.len() == BULK_BATCH_ROWS {
                            for (i, r) in ft_buf.iter().enumerate() {
                                let b = i * 4;
                                ft_batch.raw_bind_parameter(b + 1, r.0)?;
                                ft_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                                ft_batch.raw_bind_parameter(b + 3, r.2.as_str())?;
                                ft_batch.raw_bind_parameter(b + 4, r.3.as_str())?;
                            }
                            ft_batch.raw_execute()?;
                            ft_buf.clear();
                        }
                    }
                    for (val, line) in pf.literals {
                        lit_buf.push((file_id, val, line as i64));
                        if lit_buf.len() == BULK_BATCH_ROWS {
                            for (i, r) in lit_buf.iter().enumerate() {
                                let b = i * 3;
                                lit_batch.raw_bind_parameter(b + 1, r.0)?;
                                lit_batch.raw_bind_parameter(b + 2, r.1.as_str())?;
                                lit_batch.raw_bind_parameter(b + 3, r.2)?;
                            }
                            lit_batch.raw_execute()?;
                            lit_buf.clear();
                        }
                    }
                }

                // Flush remaining <64-row tails.
                for r in sup_buf.drain(..) {
                    sup_stmt.execute(params![r.0, r.1, r.2])?;
                }
                for r in imp_buf.drain(..) {
                    imp_stmt.execute(params![r.0, r.1, r.2, r.3, r.4])?;
                }
                for r in cn_buf.drain(..) {
                    call_names_stmt.execute(params![r.0, r.1])?;
                }
                for r in pp_buf.drain(..) {
                    py_props_stmt.execute(params![r.0, r.1, r.2])?;
                }
                for r in bind_buf.drain(..) {
                    bind_stmt.execute(params![r.0, r.1, r.2, r.3])?;
                }
                for r in ft_buf.drain(..) {
                    ft_stmt.execute(params![r.0, r.1, r.2, r.3])?;
                }
                for r in lit_buf.drain(..) {
                    lit_stmt.execute(params![r.0, r.1, r.2])?;
                }
            }
            drop(fts_tx);
            if timed {
                let parse_cpu_ms = (crate::PARSE_CPU_NS
                    .load(std::sync::atomic::Ordering::Relaxed)
                    / 1_000_000) as u128;
                let walk_cpu_ms = (crate::WALK_CPU_NS
                    .load(std::sync::atomic::Ordering::Relaxed)
                    / 1_000_000) as u128;
                let writer_wait_ms = (crate::WRITER_WAIT_NS
                    .load(std::sync::atomic::Ordering::Relaxed)
                    / 1_000_000) as u128;
                timer.mark(
                    "parse_write_stream",
                    &[
                        ("parse_cpu_ms", parse_cpu_ms),
                        ("walk_cpu_ms", walk_cpu_ms),
                        ("writer_wait_ms", writer_wait_ms),
                    ],
                );
            }
            tx.commit()?;
            Ok(())
        })();

        // W7: start building deferred ingest indexes immediately after main DB commits so
        // they overlap with the FTS thread's flush/commit (~300ms uncontended) AND resolver load/maps.
        if main_res.is_ok() && self.bulk_ingest_indexes_deferred {
            let p = self.db_path.clone();
            self.pending_ingest_indexes =
                Some(std::thread::spawn(move || GraphStore::create_ingest_indexes_on_path(&p)));
        }

        let fts_res = match fts_handle.join() {
            Ok(r) => r,
            Err(_) => Err(anyhow::anyhow!("FTS writer thread panicked")),
        };
        let attach_res = self.attach_fts();
        if main_res.is_err() || fts_res.is_err() || attach_res.is_err() {
            if let Some(h) = self.pending_ingest_indexes.take() {
                let _ = h.join();
            }
        }
        main_res?;
        fts_res?;
        attach_res?;
        self.last_bulk_symbols = sym_count;
        self.last_bulk_resolver_blobs = bulk_blobs;
        self.last_bulk_heading_docs = bulk_heading_docs;
        if self.pending_ingest_indexes.is_some() {
            // Defer stamping `fts_generation` until after `pending_ingest_indexes` releases the
            // write lock on `index.db` (stamped inside `begin_bulk_edge_tx` or `create_ingest_indexes`).
            self.pending_fts_gen = Some(new_gen);
        } else {
            self.set_meta("fts_generation", &new_gen)?;
        }
        timer.mark("ingest_commit", &[]);
        Ok(count)
    }

    pub(crate) fn last_bulk_symbols(&self) -> usize {
        self.last_bulk_symbols
    }

    /// R-d: take the compact per-file S2 blobs captured during bulk ingest (emptying the cache).
    pub(crate) fn take_bulk_resolver_blobs(&mut self) -> Vec<(FileRecord, i64, Vec<u8>)> {
        #[cfg(feature = "memprof")]
        {
            let b = &self.last_bulk_resolver_blobs;
            let len: usize = b.iter().map(|x| x.2.len()).sum();
            let cap: usize = b.iter().map(|x| x.2.capacity()).sum();
            let paths: usize = b.iter().map(|x| x.0.path.capacity()).sum();
            eprintln!(
                "[memprof] bulk_blobs n={} vec_cap={} blob_len={} blob_cap={} path_cap={}",
                b.len(), b.capacity(), len, cap, paths
            );
        }
        std::mem::take(&mut self.last_bulk_resolver_blobs)
    }

    /// Take Markdown heading `doc` strings captured during bulk ingest so `resolver_load`
    /// avoids SQLite queries on fresh/forced bulk indexing.
    pub(crate) fn take_bulk_heading_docs(&mut self) -> crate::model::FastMap<i64, String> {
        std::mem::take(&mut self.last_bulk_heading_docs)
    }

    pub fn replace_edges(&mut self, edges: &[GraphEdge]) -> Result<()> {
        let bulk = edges.len() >= 10_000;
        let sort;
        let tx = if bulk {
            sort = IndexSort::new(&mut self.conn)?;
            sort.0.transaction()?
        } else {
            self.conn.transaction()?
        };
        if bulk {
            tx.execute_batch(
                "
                DROP INDEX IF EXISTS idx_edges_src_file;
                DROP INDEX IF EXISTS idx_edges_dst_file;
                DROP INDEX IF EXISTS idx_edges_src_sym;
                DROP INDEX IF EXISTS idx_edges_dst_sym;
                DROP INDEX IF EXISTS idx_edges_kind;
                DROP INDEX IF EXISTS idx_edges_kind_rare;
                ",
            )?;
        }
        tx.execute_batch(DROP_EDGE_KIND_TRIGGERS_SQL)?;
        tx.execute("DELETE FROM edges", [])?;
        let details = EdgeDetailCache::new_bulk(&tx)?;
        let mut writer = EdgeBatchWriter::new(tx, None, details, None)?;
        let batch_edges: Vec<ResolvedEdge> = edges
            .iter()
            .map(|e| ResolvedEdge {
                src_file_id: e.src_file_id,
                dst_file_id: e.dst_file_id,
                src_symbol_id: e.src_symbol_id,
                dst_symbol_id: e.dst_symbol_id,
                kind: e.kind,
                weight: e.weight,
                line: e.line,
                detail: e.detail.clone(),
            })
            .collect();
        writer.write_edges(&batch_edges)?;
        writer.flush_remaining()?;
        if let Some(agg) = writer.bulk_agg.take() {
            agg.write_to_tx(&writer.tx)?;
        }
        if bulk {
            writer.tx.execute_batch(
                "
                CREATE INDEX IF NOT EXISTS idx_edges_src_file ON edges(src_file_id);
                CREATE INDEX IF NOT EXISTS idx_edges_dst_file ON edges(dst_file_id, kind) WHERE dst_symbol_id IS NULL OR kind = 3;
                CREATE INDEX IF NOT EXISTS idx_edges_src_sym ON edges(src_symbol_id, kind);
                CREATE INDEX IF NOT EXISTS idx_edges_dst_sym ON edges(dst_symbol_id, kind);
                CREATE INDEX IF NOT EXISTS idx_edges_kind_rare ON edges(kind) WHERE kind = 1 OR kind = 4 OR kind = 6;
                ",
            )?;
        }
        write_edge_kind_counts(&writer.tx, &writer.kind_counts)?;
        writer.tx.execute_batch(EDGE_KIND_TRIGGERS_SQL)?;
        bump_graph_gen_in_tx(&writer.tx)?;
        writer.tx.commit()?;
        Ok(())
    }

    /// Stream edges directly into SQLite inside one transaction (optionally dropping/recreating
    /// all 5 secondary indexes on `edges` for bulk full-repo rebuilds).
    pub fn with_bulk_edge_writer<F>(
        &mut self,
        drop_indexes: bool,
        timer: &mut crate::StageTimer,
        f: F,
    ) -> Result<()>
    where
        F: FnOnce(&mut EdgeBatchWriter<'_>, &mut crate::StageTimer) -> Result<()>,
    {
        self.with_bulk_edge_session(drop_indexes, timer, |writer, timer| {
            f(writer, timer)?;
            Ok(())
        })
    }

    /// Start a bulk edge transaction (dropping secondary edge indexes when `drop_indexes` is true)
    /// without coupling index recreation/commit to the caller's stack frame, so large resolver
    /// maps can be dropped before `edge_indexes` and `edge_commit`.
    pub(crate) fn with_bulk_edge_session<F>(
        &mut self,
        drop_indexes: bool,
        timer: &mut crate::StageTimer,
        f: F,
    ) -> Result<()>
    where
        F: FnOnce(&mut EdgeBatchWriter<'_>, &mut crate::StageTimer) -> Result<()>,
    {
        let fk_guard = FkOffGuard::new(&mut self.conn, true)?;
        let sort;
        let tx = if drop_indexes {
            sort = IndexSort::new(fk_guard.conn)?;
            sort.0.transaction()?
        } else {
            fk_guard.conn.transaction()?
        };
        if drop_indexes {
            tx.execute_batch(
                "
                DROP INDEX IF EXISTS idx_edges_src_file;
                DROP INDEX IF EXISTS idx_edges_dst_file;
                DROP INDEX IF EXISTS idx_edges_src_sym;
                DROP INDEX IF EXISTS idx_edges_dst_sym;
                DROP INDEX IF EXISTS idx_edges_kind;
                DROP INDEX IF EXISTS idx_edges_kind_rare;
                ",
            )?;
        }
        tx.execute_batch(DROP_EDGE_KIND_TRIGGERS_SQL)?;
        tx.execute("DELETE FROM edges", [])?;
        let details = EdgeDetailCache::new_bulk(&tx)?;
        let mut writer = EdgeBatchWriter::new(tx, None, details, None)?;
        f(&mut writer, timer)?;
        Self::finish_bulk_edge_writer(writer, drop_indexes, timer)
    }

    pub(crate) fn begin_bulk_edge_tx<'a>(
        &'a mut self,
        drop_indexes: bool,
        bulk_agg: Option<readagg::BulkAggAccumulator>,
    ) -> Result<EdgeBatchWriter<'a>> {
        let pending_fts_gen = self.pending_fts_gen.take();
        self.conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        if drop_indexes {
            self.conn
                .execute_batch("PRAGMA threads = 0; PRAGMA temp_store = FILE;")?;
        }
        let tx = self.conn.transaction()?;
        if let Some(gen) = pending_fts_gen {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('fts_generation', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![gen],
            )?;
        }
        if drop_indexes {
            tx.execute_batch(
                "
                DROP INDEX IF EXISTS idx_edges_src_file;
                DROP INDEX IF EXISTS idx_edges_dst_file;
                DROP INDEX IF EXISTS idx_edges_src_sym;
                DROP INDEX IF EXISTS idx_edges_dst_sym;
                DROP INDEX IF EXISTS idx_edges_kind;
                DROP INDEX IF EXISTS idx_edges_kind_rare;
                ",
            )?;
        }
        tx.execute_batch(DROP_EDGE_KIND_TRIGGERS_SQL)?;
        tx.execute("DELETE FROM edges", [])?;
        let details = EdgeDetailCache::new_bulk(&tx)?;
        EdgeBatchWriter::new(tx, None, details, bulk_agg)
    }

    pub(crate) fn restore_after_bulk_edge_tx(&mut self, drop_indexes: bool) {
        if drop_indexes {
            let _ = self.conn.execute_batch("PRAGMA temp_store = MEMORY;");
        }
        let _ = self.conn.execute_batch("PRAGMA foreign_keys = ON;");
    }

    pub(crate) fn finish_bulk_edge_writer(
        mut writer: EdgeBatchWriter<'_>,
        drop_indexes: bool,
        timer: &mut crate::StageTimer,
    ) -> Result<()> {
        writer.flush_remaining()?;
        if let Some(agg) = writer.bulk_agg.take() {
            agg.write_to_tx(&writer.tx)?;
        }
        if drop_indexes {
            writer.tx.execute_batch(
                "
                CREATE INDEX IF NOT EXISTS idx_edges_src_file ON edges(src_file_id);
                CREATE INDEX IF NOT EXISTS idx_edges_dst_file ON edges(dst_file_id, kind) WHERE dst_symbol_id IS NULL OR kind = 3;
                CREATE INDEX IF NOT EXISTS idx_edges_src_sym ON edges(src_symbol_id, kind);
                CREATE INDEX IF NOT EXISTS idx_edges_dst_sym ON edges(dst_symbol_id, kind);
                CREATE INDEX IF NOT EXISTS idx_edges_kind_rare ON edges(kind) WHERE kind = 1 OR kind = 4 OR kind = 6;
                ",
            )?;
            timer.mark("edge_indexes", &[]);
        }
        write_edge_kind_counts(&writer.tx, &writer.kind_counts)?;
        writer.tx.execute_batch(EDGE_KIND_TRIGGERS_SQL)?;
        bump_graph_gen_in_tx(&writer.tx)?;
        writer.tx.commit()?;
        timer.mark("edge_commit", &[]);
        Ok(())
    }

    /// Replace non-`co_change` edges ONLY for `replace_src_fids` (plus `route_link` edges
    /// targeting `clear_route_dst_fids`) in one fast indexed transaction without dropping indexes.
    pub fn with_scoped_edge_writer<F>(
        &mut self,
        replace_src_fids: &[i64],
        clear_route_dst_fids: &[i64],
        timer: &mut crate::StageTimer,
        f: F,
    ) -> Result<()>
    where
        F: FnOnce(&mut EdgeBatchWriter<'_>, &mut crate::StageTimer) -> Result<()>,
    {
        let tx = self.conn.transaction()?;
        let mut diff = EdgeDiff::default();
        let mut seen = std::collections::HashSet::new();
        let cochange_code = EdgeKind::CoChange.as_code();
        let route_code = EdgeKind::RouteLink.as_code();
        for chunk in replace_src_fids.chunks(400) {
            let ph = numbered_ph(chunk.len());
            let cond = format!("{} AND e.kind != {cochange_code}", edges_from_files("e.", &ph));
            diff.load(&tx, &cond, chunk, &mut seen)?;
        }
        for chunk in clear_route_dst_fids.chunks(400) {
            let ph = numbered_ph(chunk.len());
            let cond = format!(
                "{} AND e.kind = {route_code}",
                edges_into_files_of("e.", &ph, &route_code.to_string())
            );
            diff.load(&tx, &cond, chunk, &mut seen)?;
        }
        drop(seen);
        // Keep the existing timing boundary for comparison with the old delete pass.
        timer.mark("edge_delete", &[]);
        let mut writer = EdgeBatchWriter::new(tx, Some(diff), EdgeDetailCache::new_incremental(), None)?;
        f(&mut writer, timer)?;
        writer.finish_diff()?;
        timer.mark("edge_commit", &[]);
        Ok(())
    }

    /// Replace only co-change rows, preserving unchanged pairs and their weights.
    pub fn replace_cochange_edges(&mut self, edges: &[ResolvedEdge]) -> Result<()> {
        let tx = self.conn.transaction()?;
        let mut diff = EdgeDiff::default();
        let cochange_code = EdgeKind::CoChange.as_code();
        diff.load(
            &tx,
            &format!("e.kind = {cochange_code}"),
            &[],
            &mut Default::default(),
        )?;
        let mut writer = EdgeBatchWriter::new(tx, Some(diff), EdgeDetailCache::new_incremental(), None)?;
        writer.write_edges(edges)?;
        writer.finish_diff()
    }

    fn has_resolver_inputs(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='resolver_inputs')",
            [],
            |r| r.get(0),
        )?)
    }

    /// S2: load all files and their compact per-file resolver blobs in one table scan.
    /// Returns `Ok(None)` if `resolver_inputs` is absent or any file lacks an S2 blob,
    /// allowing fallback to the legacy 6-table loader (e.g., tests dropping `resolver_inputs`).
    pub(crate) fn load_resolver_blobs(&self) -> Result<Option<Vec<(FileRecord, i64, Vec<u8>)>>> {
        if !self.has_resolver_inputs()? {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare(
            "SELECT f.id, f.path, f.language, f.is_test, f.is_module, ri.first_sym_id, ri.blob
             FROM files f
             LEFT JOIN resolver_inputs ri ON ri.file_id = f.id",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let blob_ref = r.get_ref(6)?;
            let blob_bytes = match blob_ref {
                rusqlite::types::ValueRef::Blob(b) if !b.is_empty() => b.to_vec(),
                _ => return Ok(None),
            };
            let first_sym_id: i64 = r.get(5)?;
            let lang = Language::from_str(r.get_ref(2)?.as_str()?);
            let file = FileRecord {
                id: r.get(0)?,
                path: r.get(1)?,
                language: lang,
                hash: String::new(),
                mtime: 0,
                line_count: 0,
                is_test: r.get::<_, i64>(3)? != 0,
                is_module: r.get::<_, i64>(4)? != 0,
            };
            out.push((file, first_sym_id, blob_bytes));
        }
        Ok(Some(out))
    }

    /// R-a: fetch raw `file_calls` and `file_bindings` blobs for a contiguous `file_id` range
    /// without decoding strings on the reader thread. Merges both PK-ordered streams in O(N).
    pub(crate) fn raw_call_and_binding_blobs_for_range(
        &self,
        min_fid: i64,
        max_fid: i64,
    ) -> Result<Vec<(i64, Vec<u8>, Vec<u8>)>> {
        let mut call_stmt = self.conn.prepare_cached(
            "SELECT file_id, blob FROM file_calls WHERE file_id BETWEEN ?1 AND ?2 ORDER BY file_id",
        )?;
        let mut bind_stmt = self.conn.prepare_cached(
            "SELECT file_id, blob FROM file_bindings WHERE file_id BETWEEN ?1 AND ?2 ORDER BY file_id",
        )?;
        let mut calls: Vec<(i64, Vec<u8>)> = Vec::new();
        {
            let mut rows = call_stmt.query(params![min_fid, max_fid])?;
            while let Some(r) = rows.next()? {
                let fid: i64 = r.get(0)?;
                let blob = unpack_blob(r.get_ref(1)?.as_blob()?)?.into_owned();
                calls.push((fid, blob));
            }
        }
        let mut binds: Vec<(i64, Vec<u8>)> = Vec::new();
        {
            let mut rows = bind_stmt.query(params![min_fid, max_fid])?;
            while let Some(r) = rows.next()? {
                let fid: i64 = r.get(0)?;
                let blob = unpack_blob(r.get_ref(1)?.as_blob()?)?.into_owned();
                binds.push((fid, blob));
            }
        }
        // Two-pointer merge by ascending file_id (we only need bindings for files that have calls).
        let mut out = Vec::with_capacity(calls.len());
        let mut bi = 0usize;
        for (fid, cblob) in calls {
            while bi < binds.len() && binds[bi].0 < fid {
                bi += 1;
            }
            let bblob = if bi < binds.len() && binds[bi].0 == fid {
                let b = std::mem::take(&mut binds[bi].1);
                bi += 1;
                b
            } else {
                Vec::new()
            };
            out.push((fid, cblob, bblob));
        }
        Ok(out)
    }

    /// R-a: fetch raw `file_calls` and `file_bindings` blobs for specific `file_ids` (scoped sync).
    pub(crate) fn raw_call_and_binding_blobs_for_files(
        &self,
        fids: &[i64],
    ) -> Result<Vec<(i64, Vec<u8>, Vec<u8>)>> {
        let mut call_stmt = self
            .conn
            .prepare_cached("SELECT blob FROM file_calls WHERE file_id = ?1")?;
        let mut bind_stmt = self
            .conn
            .prepare_cached("SELECT blob FROM file_bindings WHERE file_id = ?1")?;
        let mut out = Vec::with_capacity(fids.len());
        for &fid in fids {
            let cblob: Option<Vec<u8>> = call_stmt
                .query_row(params![fid], |r| Ok(r.get_ref(0)?.as_blob()?.to_vec()))
                .optional()?;
            let Some(cblob) = cblob else {
                continue;
            };
            let bblob: Vec<u8> = bind_stmt
                .query_row(params![fid], |r| Ok(r.get_ref(0)?.as_blob()?.to_vec()))
                .optional()?
                .unwrap_or_default();
            let unpack = |v: Vec<u8>| -> Result<Vec<u8>> {
                if v.first() == Some(&PACKED_BLOB) { Ok(unpack_blob(&v)?.into_owned()) } else { Ok(v) }
            };
            out.push((fid, unpack(cblob)?, unpack(bblob)?));
        }
        Ok(out)
    }

    /// Load slim `ResolverSymbol` rows without `JOIN files` or `ORDER BY`, extracting signature
    /// flags, Markdown headings `(file_id, sym_id, start_line, name, doc)`, and function/method
    /// return types `(file_id, name, qualified_name, return_type)` on the fly.
    pub fn load_resolver_symbols(
        &self,
    ) -> Result<(
        Vec<ResolverSymbol>,
        Vec<(i64, i64, usize, String, String)>,
        Vec<FnReturn>,
        Vec<(i64, String)>,
    )> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, s.name, s.qualified_name, s.kind, s.start_line, s.end_line,
                    s.signature, s.doc, s.exported, s.is_test, f.language
             FROM symbols s
             JOIN files f ON f.id = s.file_id",
        )?;
        let mut syms = Vec::new();
        let mut headings = Vec::new();
        let mut fn_returns = Vec::new();
        let mut csharp_returns = Vec::new();
        let mut partial_classes: std::collections::HashSet<(i64, String)> = Default::default();
        let mut self_params: std::collections::HashMap<(i64, String), String> = Default::default();
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let file_id: i64 = r.get(1)?;
            let name: String = r.get(2)?;
            let qualified_name: String = r.get(3)?;
            let kind = SymbolKind::from_str(&r.get::<_, String>(4)?);
            let start_line = r.get::<_, i64>(5)? as usize;
            let end_line = r.get::<_, i64>(6)? as usize;
            let sig: String = r.get(7)?;
            let exported = r.get::<_, i64>(9)? != 0;
            let is_test = r.get::<_, i64>(10)? != 0;
            let lang = Language::from_str(&r.get::<_, String>(11)?);

            if kind == SymbolKind::Heading {
                let doc: String = r.get(8)?;
                headings.push((file_id, id, start_line, name.clone(), doc));
            }

            let (mut flags, return_type) = interface::signature_inputs(kind, &sig);
        let return_type = if lang == Language::Swift && matches!(kind, SymbolKind::Function | SymbolKind::Method) {
            interface::swift_return_type(&sig)
        } else { return_type };
        let return_type = if return_type.is_none() && lang == Language::Php && matches!(kind, SymbolKind::Function | SymbolKind::Method) {
            interface::php_return_type(&sig, r.get_ref(8)?.as_str()?)
        } else if return_type.is_none() && lang == Language::CSharp && kind == SymbolKind::Method {
            interface::csharp_return_type(&sig, &name)
        } else if return_type.is_none() && lang == Language::Java && kind == SymbolKind::Method {
            interface::java_return_type(&sig, &name)
        } else if return_type.is_none() && lang == Language::Kotlin && kind == SymbolKind::Variable && !qualified_name.contains("::") {
            interface::kotlin_val_type(&sig, &name)
        } else { return_type };
            let (arity_min, arity_max) = if matches!(
                lang,
                Language::Java | Language::CSharp | Language::Cpp | Language::C | Language::Kotlin
            ) {
                if let Some((amin, amax)) = interface::parse_param_arity(lang, kind, &sig) {
                    flags |= SYM_FLAG_HAS_ARITY;
                    (amin, amax)
                } else if let Some((amin, amax, hidden)) = interface::kotlin_constructor(lang, kind, &sig) {
                    flags |= SYM_FLAG_HAS_ARITY | hidden;
                    (amin, amax)
                } else {
                    (0, u8::MAX)
                }
            } else {
                (0, u8::MAX)
            };
            if let Some(rty) = return_type {
                if lang != Language::CSharp || interface::is_plain_type(&rty) {
                    fn_returns.push(FnReturn::new(file_id, &name, &qualified_name, &rty));
                }
                if lang == Language::CSharp {
                    csharp_returns.push((id, rty));
                }
            }

            if matches!(lang, Language::Java | Language::Kotlin)
                && matches!(kind, SymbolKind::Class | SymbolKind::Interface)
            {
                if let Some(param) = interface::self_type_param(&sig, &name) {
                    self_params.insert((file_id, qualified_name.clone()), param.to_string());
                }
            }

            let is_partial = interface::is_partial_class(lang, kind, &sig);
            if is_partial {
                partial_classes.insert((file_id, qualified_name.clone()));
            }
            syms.push(ResolverSymbol {
                is_partial,
                type_params: interface::csharp_type_params(lang, kind, &sig, &name),
                file_private: interface::closed_to_other_files(lang, &sig),
                id,
                file_id,
                names: SymNames::new(&name, &qualified_name),
                kind,
                start_line: start_line as u32,
                end_line: end_line as u32,
                exported,
                is_test,
                flags,
                arity_min,
                arity_max,
            });
        }
        if !partial_classes.is_empty() {
            for s in syms.iter_mut().filter(|s| s.file_private) {
                let owner = s.qualified_name().rsplit_once_cc().map_or("", |(o, _)| o);
                s.file_private = !partial_classes.contains(&(s.file_id, owner.to_string()));
            }
        }
        if !self_params.is_empty() {
            for f in &mut fn_returns {
                let owner = f.qualified_name().rsplit_once_cc().map_or("", |(o, _)| o);
                if self_params.get(&(f.file_id, owner.to_string())).is_some_and(|p| **p == *f.rty) {
                    f.rty = "Self".into();
                }
            }
        }
        Ok((syms, headings, fn_returns, csharp_returns))
    }

    /// Load `doc` prose only for Markdown `heading` symbol IDs using batched primary-key
    /// `IN (...)` queries (500 IDs per round-trip) so S2 `resolver_inputs` blobs never
    /// duplicate raw Markdown text on disk and incremental hydration stays sub-millisecond.
    pub(crate) fn load_heading_docs_by_ids(
        &self,
        ids: &[i64],
    ) -> Result<crate::model::FastMap<i64, String>> {
        let mut out = crate::model::FastMap::with_capacity_and_hasher(ids.len(), Default::default());
        if ids.is_empty() {
            return Ok(out);
        }
        for chunk in ids.chunks(500) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!("SELECT id, doc FROM symbols WHERE id IN ({placeholders}) AND doc != ''");
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
            while let Some(r) = rows.next()? {
                out.insert(r.get::<_, i64>(0)?, r.get::<_, String>(1)?);
            }
        }
        Ok(out)
    }

    /// Load ONLY `@default_export`, `@member:*`, and `<module>` bindings across the repo
    /// (tiny fraction of `bindings`, needed for cross-file default exports, compound components,
    /// and imported module singletons without keeping per-function bindings for all 15k files in RAM).
    pub fn raw_crossfile_bindings(
        &self,
    ) -> Result<(
        HashMap<i64, String>,
        HashMap<(i64, String), HashMap<String, String>>,
        HashMap<i64, HashMap<String, String>>,
    )> {
        let mut default_exports: HashMap<i64, String> = HashMap::new();
        let mut member_bindings: HashMap<(i64, String), HashMap<String, String>> = HashMap::new();
        let mut module_bindings: HashMap<i64, HashMap<String, String>> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT file_id, scope_qname, var_name, type_hint
             FROM bindings",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let fid: i64 = r.get(0)?;
            let scope: String = r.get(1)?;
            let k: String = r.get(2)?;
            let v: String = r.get(3)?;
            if scope == "@default_export" {
                if k == "default" {
                    default_exports.insert(fid, v);
                }
            } else if scope == "<module>" {
                module_bindings.entry(fid).or_default().insert(k, v);
            } else {
                member_bindings
                    .entry((fid, scope))
                    .or_default()
                    .insert(k, v);
            }
        }
        Ok((default_exports, member_bindings, module_bindings))
    }

    /// Load persisted Pass 1a barrel exports (`kind`: 0=star, 1=named, 2=rust_mod) in insertion order.
    pub fn load_barrel_exports(
        &self,
    ) -> Result<(
        Vec<(i64, i64)>,
        Vec<((i64, String), (i64, String))>,
        Vec<((i64, String), i64)>,
    )> {
        let mut stmt = self.conn.prepare(
            "SELECT src_file_id, kind, exported_as, dst_file_id, dst_name
             FROM barrel_exports
             ORDER BY rowid",
        )?;
        let mut rows = stmt.query([])?;
        let mut stars = Vec::new();
        let mut named = Vec::new();
        let mut rust_reexp = Vec::new();
        while let Some(r) = rows.next()? {
            let src: i64 = r.get(0)?;
            let kind: i64 = r.get(1)?;
            let exp_as: Option<String> = r.get(2)?;
            let dst: i64 = r.get(3)?;
            let dst_name: Option<String> = r.get(4)?;
            match kind {
                0 => stars.push((src, dst)),
                1 => {
                    if let (Some(ea), Some(dn)) = (exp_as, dst_name) {
                        named.push(((src, ea), (dst, dn)));
                    }
                }
                2 => {
                    if let Some(ea) = exp_as {
                        rust_reexp.push(((src, ea), dst));
                    }
                }
                _ => {}
            }
        }
        Ok((stars, named, rust_reexp))
    }

    /// Load ONLY `@prop_set:self/cls/this` rows from `py_prop_sets` in insertion order.
    pub fn raw_py_plain_prop_set_calls(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT caller_qname, callee_name FROM py_prop_sets ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Stream function-scoped bindings for a contiguous `file_id` range from `file_bindings` blobs,
    /// nested as `file_id -> scope_qname -> var_name -> type_hint` for zero-alloc `&str` lookups.
    pub fn raw_fn_bindings_for_file_id_range(
        &self,
        min_fid: i64,
        max_fid: i64,
    ) -> Result<HashMap<i64, HashMap<String, HashMap<String, String>>>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT file_id, blob FROM file_bindings WHERE file_id BETWEEN ?1 AND ?2 ORDER BY file_id",
        )?;
        let mut rows = stmt.query(params![min_fid, max_fid])?;
        let mut map: HashMap<i64, HashMap<String, HashMap<String, String>>> = HashMap::new();
        while let Some(r) = rows.next()? {
            let fid: i64 = r.get(0)?;
            let blob = r.get_ref(1)?.as_blob()?;
            bindblob::decode_into(&unpack_blob(blob)?, map.entry(fid).or_default())?;
        }
        Ok(map)
    }

    /// Indexed function-scoped bindings lookup for specific `file_ids` (used by Tier 2 scoped sync).
    pub fn raw_fn_bindings_for_files(
        &self,
        fids: &[i64],
    ) -> Result<HashMap<i64, HashMap<String, HashMap<String, String>>>> {
        let mut map: HashMap<i64, HashMap<String, HashMap<String, String>>> = HashMap::new();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT blob FROM file_bindings WHERE file_id = ?1")?;
        for &fid in fids {
            let mut rows = stmt.query(params![fid])?;
            while let Some(r) = rows.next()? {
                let blob = r.get_ref(0)?.as_blob()?;
                bindblob::decode_into(&unpack_blob(blob)?, map.entry(fid).or_default())?;
            }
        }
        Ok(map)
    }

    /// Load literals for `fids` plus any other files sharing those exact literal values (`idx_literals_val`).
    pub fn raw_literals_touching_files(&self, fids: &[i64]) -> Result<Vec<(i64, String, usize)>> {
        if fids.is_empty() {
            return Ok(Vec::new());
        }
        let mut vals: Vec<String> = Vec::new();
        for chunk in fids.chunks(400) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT DISTINCT value FROM literals WHERE file_id IN ({})", ph);
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                r.get::<_, String>(0)
            })?;
            for r in rows {
                vals.push(r?);
            }
        }
        vals.sort();
        vals.dedup();
        if vals.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in vals.chunks(300) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT file_id, value, line FROM literals WHERE value IN ({})",
                ph
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(chunk.iter().map(|s| s.as_str())),
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? as usize,
                    ))
                },
            )?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Load existing `inherits` `(src_symbol_id, dst_symbol_id)` pairs from files NOT in `exclude_fids`.
    pub fn existing_inherits_edges_excluding<S: std::hash::BuildHasher>(
        &self,
        exclude_fids: &std::collections::HashSet<i64, S>,
    ) -> Result<Vec<(i64, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT src_file_id, src_symbol_id, dst_symbol_id
             FROM edges
             WHERE kind = 4 AND src_symbol_id IS NOT NULL AND dst_symbol_id IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (sfid, ssym, dsym) = r?;
            if !exclude_fids.contains(&sfid) {
                out.push((ssym, dsym));
            }
        }
        Ok(out)
    }

    /// Snapshot `(name, kind, exported, signature)` for symbols in `fids` (used by Tier 2 scoped sync
    /// to detect which symbol names were added, removed, or changed).
    pub fn symbol_fingerprints_for_files(
        &self,
        fids: &[i64],
    ) -> Result<std::collections::HashSet<(String, String, bool, String)>> {
        let mut out = std::collections::HashSet::new();
        for chunk in fids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let ph = vec!["?"; chunk.len()].join(",");
            // The file's ES-module flag is folded into every fingerprint: a script <-> module flip
            // changes cross-file visibility of ALL its top-level names without touching any symbol,
            // so their callers must be re-resolved.
            let sql = format!(
                "SELECT s.name, s.kind, s.exported, CASE WHEN f.is_module != 0 THEN s.signature || ' @esm' ELSE s.signature END
                 FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE s.file_id IN ({}) AND s.signature NOT GLOB '@nested *' AND s.signature NOT GLOB '@escaping *'",
                ph
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? != 0,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for r in rows {
                out.insert(r?);
            }
        }
        Ok(out)
    }

    /// Find all `src_file_id`s that currently have any non-`co_change` edge pointing to `dst_fids`
    /// (plus 2-hop reverse `imports` from any `barrel_fids`).
    pub fn file_ids_pointing_to(
        &self,
        dst_fids: &[i64],
        barrel_fids: &[i64],
    ) -> Result<Vec<i64>> {
        let mut out: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for chunk in dst_fids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let sql = format!(
                "SELECT DISTINCT e.src_file_id FROM edges e WHERE {} AND e.kind != 1",
                edges_into_files("e.", &numbered_ph(chunk.len()))
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                r.get::<_, i64>(0)
            })?;
            for r in rows {
                out.insert(r?);
            }
        }
        // For edited barrel/re-export files, walk 2 hops backwards over `imports` edges
        if !barrel_fids.is_empty() {
            let mut frontier: Vec<i64> = barrel_fids.to_vec();
            for _ in 0..2 {
                if frontier.is_empty() {
                    break;
                }
                let mut next = Vec::new();
                for chunk in frontier.chunks(400) {
                    let sql = format!(
                        "SELECT DISTINCT e.src_file_id FROM edges e WHERE {} AND e.kind = 3",
                        edges_into_files_of("e.", &numbered_ph(chunk.len()), "3")
                    );
                    let mut stmt = self.conn.prepare(&sql)?;
                    let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                        r.get::<_, i64>(0)
                    })?;
                    for r in rows {
                        let fid = r?;
                        if out.insert(fid) {
                            next.push(fid);
                        }
                    }
                }
                frontier = next;
            }
        }
        Ok(out.into_iter().collect())
    }

    /// Find all `file_id`s containing a raw call or supertype referencing any name in `names`.
    pub fn file_ids_referencing_names(&self, names: &[String]) -> Result<Vec<i64>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut out: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for chunk in names.chunks(300) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT DISTINCT file_id FROM call_names WHERE callee_name IN ({})",
                ph
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(chunk.iter().map(|s| s.as_str())),
                |r| r.get::<_, i64>(0),
            )?;
            for r in rows {
                out.insert(r?);
            }
        }
        // A base may be written with its module or outer class (`models.Model`).
        let names: std::collections::HashSet<&str> = names.iter().map(String::as_str).collect();
        let mut stmt = self.conn.prepare("SELECT file_id, supertype_name FROM supertypes")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let base = row.get_ref(1)?.as_str()?;
            if base.split(|c: char| matches!(c, ':' | '.' | '\\')).any(|part| names.contains(part)) {
                out.insert(row.get(0)?);
            }
        }
        Ok(out.into_iter().collect())
    }

    /// Find all `file_id`s that have an `imports` row whose `raw_module` or `imported_name`
    /// mentions any of the given file stems (used when a brand-new file is added in scoped sync).
    pub fn file_ids_with_imports_matching_stems(&self, stems: &[String]) -> Result<Vec<i64>> {
        if stems.is_empty() {
            return Ok(Vec::new());
        }
        let mut out: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, raw_module, imported_name FROM imports")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let fid: i64 = r.get(0)?;
            let raw_mod: String = r.get(1)?;
            let imp_name: Option<String> = r.get(2)?;
            if stems.iter().any(|st| {
                raw_mod.contains(st.as_str())
                    || imp_name.as_deref().map(|n| n == st.as_str()).unwrap_or(false)
            }) {
                out.insert(fid);
            }
        }
        Ok(out.into_iter().collect())
    }

    /// Look up `file_id`s for exact repo-relative paths (the UNIQUE path index).
    pub fn file_ids_for_paths(&self, rel_paths: &[&str]) -> Result<Vec<i64>> {
        let mut out = Vec::with_capacity(rel_paths.len());
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id FROM files WHERE path = ?1")?;
        for &p in rel_paths {
            if let Some(id) = stmt
                .query_row(params![p], |r| r.get::<_, i64>(0))
                .optional()?
            {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Find all `.go` files residing directly in any of `dirs` (for Go same-package scoped sync).
    pub fn go_file_ids_in_dirs(&self, dirs: &std::collections::HashSet<String>) -> Result<Vec<i64>> {
        if dirs.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut stmt = self
            .conn
            .prepare("SELECT id, path FROM files WHERE language = 'go'")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let path: String = r.get(1)?;
            let d = path.rsplit_once('/').map(|(x, _)| x).unwrap_or("");
            if dirs.contains(d) {
                out.push(id);
            }
        }
        Ok(out)
    }

    pub(crate) fn has_files(&self) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM files)", [], |r| r.get(0))?)
    }

    pub(crate) fn has_edges(&self) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM edges)", [], |r| r.get(0))?)
    }

    pub fn counts(&self) -> Result<(usize, usize, usize)> {
        // COUNT(*) walks the smallest covering index of files and symbols. On an unmapped
        // connection every page it reads stays in the page cache (3.3 MB for 15k files and
        // 190k symbols), the largest single cost of a one-file sync. Each page is read once,
        // so a small cache does the same I/O. Never shrink inside a write transaction:
        // dirty pages would spill.
        let shrink = self.conn.is_autocommit();
        let prev: i64 = if shrink {
            self.conn.query_row("PRAGMA cache_size", [], |r| r.get(0))?
        } else {
            0
        };
        if shrink {
            self.conn.execute_batch("PRAGMA cache_size = -256")?;
        }
        let row = self.counts_query();
        if shrink {
            self.conn.execute_batch(&format!("PRAGMA cache_size = {prev}"))?;
        }
        row
    }

    fn counts_query(&self) -> Result<(usize, usize, usize)> {
        let row = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM files), (SELECT COUNT(*) FROM symbols), (SELECT COALESCE(SUM(n), 0) FROM edge_kind_counts)",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as usize,
                    r.get::<_, i64>(1)? as usize,
                    r.get::<_, i64>(2)? as usize,
                ))
            },
        )?;
        Ok(row)
    }

    pub fn edge_count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COALESCE(SUM(n), 0) FROM edge_kind_counts", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    pub(crate) fn file_paths_by_id(&self) -> Result<HashMap<i64, String>> {
        let mut stmt = self.conn.prepare("SELECT id, path FROM files")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn all_files(&self) -> Result<Vec<FileRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, language, hash, mtime, line_count, is_test, is_module FROM files ORDER BY path",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(FileRecord {
                id: r.get(0)?,
                path: r.get(1)?,
                language: Language::from_str(&r.get::<_, String>(2)?),
                hash: r.get(3)?,
                mtime: r.get(4)?,
                line_count: r.get::<_, i64>(5)? as usize,
                is_test: r.get::<_, i64>(6)? != 0,
                is_module: r.get::<_, i64>(7)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn all_symbols(&self) -> Result<Vec<Symbol>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             ORDER BY f.path, s.start_line",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Symbol {
                id: r.get(0)?,
                file_id: r.get(1)?,
                file_path: r.get(2)?,
                name: r.get(3)?,
                qualified_name: r.get(4)?,
                kind: SymbolKind::from_str(&r.get::<_, String>(5)?),
                start_line: r.get::<_, i64>(6)? as usize,
                end_line: r.get::<_, i64>(7)? as usize,
                signature: r.get(8)?,
                doc: r.get(9)?,
                exported: r.get::<_, i64>(10)? != 0,
                is_test: r.get::<_, i64>(11)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Streams every symbol of a file in `files` without materializing it (doc skipped),
    /// borrowing text from the SQLite row, in per-file `start_line` order. `ui` keeps only
    /// counts and bounded selections, so holding 190k owned `Symbol`s (~77 MB) is not needed.
    pub fn for_each_symbol_lite(
        &self,
        files: &[FileRecord],
        mut visit: impl FnMut(SymbolLiteRow<'_>),
    ) -> Result<()> {
        let mut path_by_fid: HashMap<i64, &str> = HashMap::with_capacity(files.len());
        for f in files {
            path_by_fid.insert(f.id, f.path.as_str());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, file_id, name, qualified_name, kind, start_line, end_line, signature, exported, is_test
             FROM symbols
             ORDER BY file_id, start_line",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let file_id: i64 = r.get(1)?;
            let Some(&file_path) = path_by_fid.get(&file_id) else {
                continue;
            };
            visit(SymbolLiteRow {
                id: r.get(0)?,
                file_id,
                file_path,
                name: r.get_ref(2)?.as_str()?,
                qualified_name: r.get_ref(3)?.as_str()?,
                kind: SymbolKind::from_str(r.get_ref(4)?.as_str()?),
                start_line: r.get::<_, i64>(5)? as usize,
                end_line: r.get::<_, i64>(6)? as usize,
                signature: r.get_ref(7)?.as_str()?,
                exported: r.get::<_, i64>(8)? != 0,
                is_test: r.get::<_, i64>(9)? != 0,
            });
        }
        Ok(())
    }

    pub fn file_count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))?;
        Ok(n.max(0) as usize)
    }

    /// Fast distinct `file_id` lookup for a set of symbol IDs (used by lazy `query` subgraph loading).
    pub fn file_ids_for_symbol_ids(&self, symbol_ids: &[i64]) -> Result<Vec<i64>> {
        if symbol_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in symbol_ids.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT DISTINCT file_id FROM symbols WHERE id IN ({})", ph);
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| r.get::<_, i64>(0))?;
            for r in rows {
                out.push(r?);
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Fast case-insensitive exact symbol-name lookup returning owning `file_id`s.
    pub fn file_ids_for_exact_names(&self, names_lower: &[String]) -> Result<Vec<i64>> {
        if names_lower.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; names_lower.len()].join(",");
        let sql = format!(
            // `name COLLATE NOCASE` matches exactly what `LOWER(name)` did (both fold ASCII only)
            // but can use `idx_symbols_name_nocase`; LOWER() forced a full symbols scan (~50 ms
            // per query on dify). Ordered by path so the 80-file cap is content-stable.
            "SELECT DISTINCT s.file_id, f.path FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name COLLATE NOCASE IN ({}) ORDER BY f.path LIMIT 80",
            ph
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(names_lower.iter()), |r| r.get::<_, i64>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Fast subgraph edge loader for lazy `query`: loads edges originating from or targeting `file_ids`.
    /// Edges touching the first 200 `file_ids` (outgoing first, then incoming), capped at
    /// `limit`. Same shape as the old `... OR ... LIMIT n` scan, which kept the edges of the
    /// first files in index order, but content-stable: files are taken whole in the caller's
    /// order (by path) until the cap, and only the file cut at the cap is trimmed by content
    /// (line, kind, peer path, detail). Per-file counts come from the covering file indexes, so
    /// only the kept rows are read (dify: ~4K of 130K matching rows).
    pub fn edges_for_file_ids<'p>(
        &self,
        file_ids: &[i64],
        limit: usize,
        path_of: &dyn Fn(i64) -> &'p str,
    ) -> Result<Vec<GraphEdge>> {
        if file_ids.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let chunk = &file_ids[..file_ids.len().min(200)];
        let in_set: std::collections::HashSet<i64> = chunk.iter().copied().collect();
        let ph = numbered_ph(chunk.len());
        let mut out: Vec<GraphEdge> = Vec::new();
        for outgoing in [true, false] {
            let col = if outgoing { "src_file_id" } else { "dst_file_id" };
            let in_files = |ph: &str| {
                if outgoing {
                    edges_from_files("e.", ph)
                } else {
                    edges_into_files("e.", ph)
                }
            };
            // Same row order as the old full `(src_file_id)` / `(dst_file_id, kind)` indexes.
            let order = if outgoing {
                EdgeOrder::BySrcFile
            } else {
                EdgeOrder::ByDstFileKind
            };
            let counts: HashMap<i64, usize> = {
                let sql = format!(
                    "SELECT e.{col}, count(*) + sum(e.test_mirror) FROM edges e WHERE {} GROUP BY e.{col}",
                    in_files(&ph)
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize))
                })?;
                rows.collect::<std::result::Result<_, _>>()?
            };
            let mut whole: Vec<i64> = Vec::new();
            let mut cut: Option<i64> = None;
            let mut budget = limit - out.len();
            for &fid in chunk {
                let n = counts.get(&fid).copied().unwrap_or(0);
                if n == 0 {
                    continue;
                }
                if n <= budget {
                    whole.push(fid);
                    budget -= n;
                } else {
                    cut = Some(fid);
                    break;
                }
            }
            // Incoming edges whose source is in the set were already taken as outgoing edges.
            let skip_dup = |e: &GraphEdge| !outgoing && in_set.contains(&e.src_file_id);
            for c in whole.chunks(500) {
                let ph = numbered_ph(c.len());
                let mut part = self.edges_where(&in_files(&ph), order, c)?;
                part.retain(|e| !skip_dup(e));
                out.extend(part);
            }
            if let Some(fid) = cut {
                let mut part = self.edges_where(&in_files("?1"), order, &[fid])?;
                part.retain(|e| !skip_dup(e));
                let peer = |e: &GraphEdge| if outgoing { e.dst_file_id } else { e.src_file_id };
                let rank = |a: &GraphEdge, b: &GraphEdge| {
                    a.line
                        .cmp(&b.line)
                        .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
                        .then_with(|| path_of(peer(a)).cmp(path_of(peer(b))))
                        .then_with(|| a.detail.cmp(&b.detail))
                        .then_with(|| b.weight.total_cmp(&a.weight))
                };
                part.sort_by(rank);
                let keep = limit.saturating_sub(out.len());
                // Only hydrate symbols when the cut splits a tied group.
                if keep > 0 && keep < part.len() && rank(&part[keep - 1], &part[keep]).is_eq() {
                    let first = part.partition_point(|e| rank(e, &part[keep]).is_lt());
                    let end = part.partition_point(|e| !rank(e, &part[keep]).is_gt());
                    let tied = &mut part[first..end];
                    let mut ids: Vec<_> = tied.iter()
                        .flat_map(|e| [e.src_symbol_id, e.dst_symbol_id])
                        .flatten().collect();
                    ids.sort_unstable();
                    ids.dedup();
                    let symbols: HashMap<_, _> = self.symbols_by_ids(&ids)?
                        .into_iter().map(|s| (s.id, s)).collect();
                    let key = |id: Option<i64>| id.and_then(|id| symbols.get(&id)).map(Symbol::content_key);
                    tied.sort_by_key(|e| (key(e.src_symbol_id), key(e.dst_symbol_id)));
                }
                part.truncate(keep);
                out.extend(part);
            }
            if out.len() >= limit {
                break;
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    fn edges_where(&self, cond: &str, order: EdgeOrder, params: &[i64]) -> Result<Vec<GraphEdge>> {
        self.read_edges(cond, order, None, rusqlite::params_from_iter(params.iter()))
    }

    /// Edge rows matching `cond` (over `edges e` joined to `edge_details d`), with the `test_of`
    /// twin of each `test_mirror` row rebuilt. `kinds` lists the wanted kind codes (`None`: all);
    /// `order` is the row order `cond` asks for, which a twin keeps as if it were stored.
    fn read_edges<P: rusqlite::Params>(
        &self,
        cond: &str,
        order: EdgeOrder,
        kinds: Option<&str>,
        params: P,
    ) -> Result<Vec<GraphEdge>> {
        let mut out = Vec::new();
        self.read_edges_into(&mut out, cond, order, kinds, &|_| true, params)?;
        Ok(out)
    }

    /// `read_edges`, appended to `out` (no second buffer for a caller collecting chunks), keeping
    /// only the edges `keep` accepts.
    fn read_edges_into<P: rusqlite::Params>(
        &self,
        out: &mut Vec<GraphEdge>,
        cond: &str,
        order: EdgeOrder,
        kinds: Option<&str>,
        keep_edge: &dyn Fn(&GraphEdge) -> bool,
        params: P,
    ) -> Result<()> {
        let start = out.len();
        let wanted: Option<Vec<i64>> =
            kinds.map(|k| k.split(',').filter_map(|c| c.trim().parse().ok()).collect());
        let twins = wanted.as_ref().is_none_or(|w| w.contains(&EdgeKind::TestOf.as_code()));
        let kind_filter = match (kinds, twins) {
            (None, _) => String::new(),
            (Some(k), false) => format!(" AND e.kind IN ({k})"),
            (Some(k), true) => format!(" AND (e.kind IN ({k}) OR e.test_mirror = 1)"),
        };
        let order_sql = match order {
            EdgeOrder::Any => "",
            EdgeOrder::BySrcFile => " ORDER BY e.src_file_id, e.id",
            EdgeOrder::ByDstFileKind => " ORDER BY e.dst_file_id, e.kind, e.id",
        };
        let sql = format!(
            "SELECT e.src_file_id, e.dst_file_id, e.src_symbol_id, e.dst_symbol_id, e.kind, e.weight, e.line, d.text, e.test_mirror
             FROM edges e
             JOIN edge_details d ON d.id = e.detail_id
             WHERE {cond}{kind_filter}{order_sql}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params)?;
        let mut any_twin = false;
        while let Some(r) = rows.next()? {
            let e = Self::row_to_edge(r)?;
            let mirror = twins && r.get::<_, i64>(8)? != 0;
            if !keep_edge(&e) {
                continue;
            }
            let keep = wanted.as_ref().is_none_or(|w| w.contains(&e.kind.as_code()));
            let twin = mirror.then(|| test_mirror_of(&e));
            if keep {
                out.push(e);
            }
            if let Some(t) = twin {
                any_twin = true;
                out.push(t);
            }
        }
        // By `(dst_file_id, kind)` a twin goes after the other kinds of its file, in row order
        // (a stable sort keeps the row order within each group).
        if order == EdgeOrder::ByDstFileKind && any_twin {
            out[start..].sort_by_key(|e| (e.dst_file_id, e.kind.as_code()));
        }
        Ok(())
    }

    /// Streams the rows of `symbols_for_file_ids` (same query, so each file's rows come in the
    /// same order) without materializing them; `doc` is not read.
    pub fn for_each_symbol_for_file_ids(
        &self,
        file_ids: &[i64],
        mut visit: impl FnMut(SymbolLiteRow<'_>),
    ) -> Result<()> {
        for chunk in file_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                 FROM symbols s
                 JOIN files f ON f.id = s.file_id
                 WHERE s.file_id IN ({})
                 ORDER BY f.path, s.start_line",
                placeholders
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
            while let Some(r) = rows.next()? {
                visit(SymbolLiteRow {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    file_path: r.get_ref(2)?.as_str()?,
                    name: r.get_ref(3)?.as_str()?,
                    qualified_name: r.get_ref(4)?.as_str()?,
                    kind: SymbolKind::from_str(r.get_ref(5)?.as_str()?),
                    start_line: r.get::<_, i64>(6)? as usize,
                    end_line: r.get::<_, i64>(7)? as usize,
                    signature: r.get_ref(8)?.as_str()?,
                    exported: r.get::<_, i64>(10)? != 0,
                    is_test: r.get::<_, i64>(11)? != 0,
                });
            }
        }
        Ok(())
    }

    /// Fast file-scoped symbol loader for `slice`, `slice --outline`, and `map` (avoids loading all 46K+ symbols!).
    /// Every symbol in one file with this name (a definition, its overloads, and same-name
    /// members of other types there).
    pub fn symbols_in_file_named(&self, file_id: i64, name: &str) -> Result<Vec<Symbol>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             WHERE s.file_id = ?1 AND s.name = ?2
             ORDER BY s.start_line",
        )?;
        let rows = stmt.query_map(params![file_id, name], |r| {
            Ok(Symbol {
                id: r.get(0)?,
                file_id: r.get(1)?,
                file_path: r.get(2)?,
                name: r.get(3)?,
                qualified_name: r.get(4)?,
                kind: SymbolKind::from_str(r.get_ref(5)?.as_str()?),
                start_line: r.get::<_, i64>(6)? as usize,
                end_line: r.get::<_, i64>(7)? as usize,
                signature: r.get(8)?,
                doc: r.get(9)?,
                exported: r.get::<_, i64>(10)? != 0,
                is_test: r.get::<_, i64>(11)? != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn symbols_for_file_ids(&self, file_ids: &[i64]) -> Result<Vec<Symbol>> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in file_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                 FROM symbols s
                 JOIN files f ON f.id = s.file_id
                 WHERE s.file_id IN ({})
                 ORDER BY f.path, s.start_line",
                placeholders
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let params_iter = rusqlite::params_from_iter(chunk.iter());
            let rows = stmt.query_map(params_iter, |r| {
                Ok(Symbol {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    file_path: r.get(2)?,
                    name: r.get(3)?,
                    qualified_name: r.get(4)?,
                    kind: SymbolKind::from_str(r.get_ref(5)?.as_str()?),
                    start_line: r.get::<_, i64>(6)? as usize,
                    end_line: r.get::<_, i64>(7)? as usize,
                    signature: r.get(8)?,
                    doc: r.get(9)?,
                    exported: r.get::<_, i64>(10)? != 0,
                    is_test: r.get::<_, i64>(11)? != 0,
                })
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        if file_ids.len() > 500 {
            out.sort_by(|a, b| {
                a.file_path
                    .cmp(&b.file_path)
                    .then_with(|| a.start_line.cmp(&b.start_line))
            });
        }
        Ok(out)
    }

    pub fn all_edges(&self) -> Result<Vec<GraphEdge>> {
        // Avoid holding both the old and new buffers during geometric growth.
        // The count is only a hint. A concurrent write can change the row count.
        let details = DetailArena::load(&self.conn)?;
        let mut out = Vec::new();
        let _ = out.try_reserve_exact(self.edge_count()?);
        let mut stmt = self.conn.prepare(
            "SELECT src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight, line, detail_id, test_mirror FROM edges",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let did = r.get::<_, i64>(7)? as usize;
            let mirror = r.get::<_, i64>(8)? != 0;
            out.push(GraphEdge {
                src_file_id: r.get(0)?,
                dst_file_id: r.get(1)?,
                src_symbol_id: r.get(2)?,
                dst_symbol_id: r.get(3)?,
                kind: EdgeKind::from_code(r.get(4)?),
                weight: r.get(5)?,
                line: r.get::<_, Option<i64>>(6)?.map(|x| x as usize),
                detail: details.get_cow(did),
            });
            if mirror {
                let twin = test_mirror_of(out.last().expect("just pushed"));
                out.push(twin);
            }
        }
        Ok(out)
    }

    /// Point case-insensitive file ID lookup for `diff` changed files (Q9).
    pub(crate) fn file_id_by_path_ci(&self, rel: &str) -> Result<Option<i64>> {
        let norm = rel.trim().replace('\\', "/").to_ascii_lowercase();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id FROM files WHERE lower(path) = ?1 LIMIT 1")?;
        Ok(stmt.query_row(params![norm], |r| r.get(0)).optional()?)
    }

    /// Match file IDs for a `slice` path spec (exact, suffix `/spec`, or substring).
    pub(crate) fn file_ids_matching_path_spec(&self, spec: &str) -> Result<Vec<i64>> {
        let norm = spec.trim().replace('\\', "/").to_ascii_lowercase();
        if norm.is_empty() {
            return Ok(Vec::new());
        }
        let mut escaped = String::with_capacity(norm.len());
        for ch in norm.chars() {
            match ch {
                '\\' => escaped.push_str("\\\\"),
                '%' => escaped.push_str("\\%"),
                '_' => escaped.push_str("\\_"),
                _ => escaped.push(ch),
            }
        }
        let pat = format!("%{}%", escaped);
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id FROM files WHERE lower(path) LIKE ?1 ESCAPE '\\'")?;
        let mut rows = stmt.query(params![pat])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(r.get(0)?);
        }
        Ok(out)
    }

    /// SQL-prefiltered subgraph loader for `ripgraph find` (Phase 5.1): avoids loading the full
    /// graph when the prefiltered candidate set is <= `max_candidates`. Returns `Ok(None)` when
    /// candidates exceed `max_candidates` so the caller can fall back to the full graph load.
    pub fn load_find_subgraph(
        &self,
        filter: &crate::graph::FindFilter<'_>,
        max_candidates: usize,
    ) -> Result<Option<(crate::graph::CodeGraph, std::collections::HashSet<i64>)>> {
        let escape_like = |s: &str| -> String {
            let mut out = String::with_capacity(s.len());
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '%' => out.push_str("\\%"),
                    '_' => out.push_str("\\_"),
                    _ => out.push(ch),
                }
            }
            out
        };

        let pref_l = filter
            .path_prefix
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let name_l = filter
            .name_contains
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut sql = String::from(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             WHERE 1=1",
        );
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(kf) = filter.kind {
            sql.push_str(" AND s.kind = ?");
            bind_vals.push(rusqlite::types::Value::Text(kf.as_str().to_string()));
        }
        if filter.exported_only {
            sql.push_str(" AND s.exported = 1");
        }
        if !filter.include_tests {
            sql.push_str(" AND s.is_test = 0 AND f.is_test = 0");
        }
        if let Some(ref pl) = pref_l {
            sql.push_str(" AND lower(f.path) LIKE ? ESCAPE '\\'");
            bind_vals.push(rusqlite::types::Value::Text(format!(
                "%{}%",
                escape_like(pl)
            )));
        }
        if let Some(ref nl) = name_l {
            let pat = format!("%{}%", escape_like(nl));
            sql.push_str(
                " AND (lower(s.name) LIKE ? ESCAPE '\\' OR lower(s.qualified_name) LIKE ? ESCAPE '\\')",
            );
            bind_vals.push(rusqlite::types::Value::Text(pat.clone()));
            bind_vals.push(rusqlite::types::Value::Text(pat));
        } else {
            sql.push_str(
                " AND s.signature NOT GLOB '@nested *' AND s.signature NOT GLOB '@escaping *'",
            );
        }
        sql.push_str(" LIMIT ?");
        bind_vals.push(rusqlite::types::Value::Integer((max_candidates + 1) as i64));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_vals.iter()), |r| {
            Ok(Symbol {
                id: r.get(0)?,
                file_id: r.get(1)?,
                file_path: r.get(2)?,
                name: r.get(3)?,
                qualified_name: r.get(4)?,
                kind: SymbolKind::from_str(&r.get::<_, String>(5)?),
                start_line: r.get::<_, i64>(6)? as usize,
                end_line: r.get::<_, i64>(7)? as usize,
                signature: r.get(8)?,
                doc: r.get(9)?,
                exported: r.get::<_, i64>(10)? != 0,
                is_test: r.get::<_, i64>(11)? != 0,
            })
        })?;
        let mut symbols: Vec<Symbol> = Vec::new();
        for r in rows {
            symbols.push(r?);
            if symbols.len() > max_candidates {
                return Ok(None);
            }
        }
        if symbols.is_empty() {
            return Ok(Some((
                crate::graph::CodeGraph::build(Vec::new(), Vec::new(), Vec::new()),
                std::collections::HashSet::new(),
            )));
        }

        let mut cand_ids: std::collections::HashSet<i64> =
            std::collections::HashSet::with_capacity(symbols.len());
        let mut cand_vec: Vec<i64> = Vec::with_capacity(symbols.len());
        let mut needed_fids: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for s in &symbols {
            cand_ids.insert(s.id);
            cand_vec.push(s.id);
            needed_fids.insert(s.file_id);
        }

        let mut edges: Vec<GraphEdge> = Vec::new();
        let mut missing_src_sids: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for chunk in cand_vec.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let erows = self.read_edges(
                &format!("e.dst_symbol_id IN ({ph})"),
                EdgeOrder::Any,
                None,
                rusqlite::params_from_iter(chunk.iter()),
            )?;
            for e in erows {
                needed_fids.insert(e.src_file_id);
                needed_fids.insert(e.dst_file_id);
                if let Some(ssid) = e.src_symbol_id {
                    if !cand_ids.contains(&ssid) {
                        missing_src_sids.insert(ssid);
                    }
                }
                edges.push(e);
            }
        }

        if !missing_src_sids.is_empty() {
            let src_vec: Vec<i64> = missing_src_sids.into_iter().collect();
            for chunk in src_vec.chunks(500) {
                let ph = vec!["?"; chunk.len()].join(",");
                let ssql = format!(
                    "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                     FROM symbols s
                     JOIN files f ON f.id = s.file_id
                     WHERE s.id IN ({})",
                    ph
                );
                let mut sstmt = self.conn.prepare(&ssql)?;
                let srows = sstmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    Ok(Symbol {
                        id: r.get(0)?,
                        file_id: r.get(1)?,
                        file_path: r.get(2)?,
                        name: r.get(3)?,
                        qualified_name: r.get(4)?,
                        kind: SymbolKind::from_str(&r.get::<_, String>(5)?),
                        start_line: r.get::<_, i64>(6)? as usize,
                        end_line: r.get::<_, i64>(7)? as usize,
                        signature: r.get(8)?,
                        doc: r.get(9)?,
                        exported: r.get::<_, i64>(10)? != 0,
                        is_test: r.get::<_, i64>(11)? != 0,
                    })
                })?;
                for sr in srows {
                    let s = sr?;
                    needed_fids.insert(s.file_id);
                    symbols.push(s);
                }
            }
        }

        let mut files: Vec<FileRecord> = Vec::with_capacity(needed_fids.len());
        let fid_vec: Vec<i64> = needed_fids.into_iter().collect();
        for chunk in fid_vec.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let fsql = format!(
                "SELECT id, path, language, hash, mtime, line_count, is_test, is_module
                 FROM files
                 WHERE id IN ({})",
                ph
            );
            let mut fstmt = self.conn.prepare(&fsql)?;
            let frows = fstmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                Ok(FileRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    language: Language::from_str(&r.get::<_, String>(2)?),
                    hash: r.get(3)?,
                    mtime: r.get(4)?,
                    line_count: r.get::<_, i64>(5)? as usize,
                    is_test: r.get::<_, i64>(6)? != 0,
                    is_module: r.get::<_, i64>(7)? != 0,
                })
            })?;
            for fr in frows {
                files.push(fr?);
            }
        }

        let graph = crate::graph::CodeGraph::build(files, symbols, edges);
        Ok(Some((graph, cand_ids)))
    }

    pub fn raw_imports(&self) -> Result<Vec<(i64, String, Option<String>, Option<String>, usize)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, raw_module, imported_name, alias, line FROM imports")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)? as usize,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// `__php_ns__:` rows (one per namespaced PHP file): a scoped sync still needs every file's
    /// namespace to map a `use`d class name to its file.
    /// The namespaces that PHP and C# files declare.
    pub fn raw_namespaces(
        &self,
    ) -> Result<Vec<(i64, String, Option<String>, Option<String>, usize)>> {
        let mut stmt = self.conn.prepare(
            "SELECT file_id, raw_module, imported_name, alias, line FROM imports
             WHERE raw_module >= '__php_ns__:' AND raw_module < '__php_ns__;'
                OR raw_module >= '__cs_namespace__:' AND raw_module < '__cs_namespace__;'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)? as usize,
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The Java and PHP import rows that name a base of a class in the same file (`import
    /// java.io.Reader` over `extends Reader`), and those of Swift files with classes or extensions
    /// that have a base, for a scoped sync.
    pub fn raw_imports_of_bases(
        &self,
    ) -> Result<Vec<(i64, String, Option<String>, Option<String>, usize)>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT i.file_id, i.raw_module, i.imported_name, i.alias, i.line
             FROM supertypes t
             JOIN files f ON f.id = t.file_id
             JOIN imports i ON i.file_id = t.file_id
             WHERE f.language = 'swift'
                OR f.language IN ('java', 'php')
               AND (COALESCE(i.alias, i.imported_name) = t.supertype_name
                 OR t.supertype_name LIKE i.imported_name || '.%')",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)? as usize,
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The code of a symbol that is in no function of it: the calls of its decorators, and for a type or constant those of
    /// its fields, attributes and blocks. The first list is the constructors of a type, and in Swift its properties.
    fn own_code(&self, target: &Symbol, parts: &[Symbol], language: Language) -> Result<(Vec<i64>, Vec<GraphEdge>)> {
        let is_type = crate::graph::is_owner_type_kind(target.kind);
        let is_function = matches!(target.kind, SymbolKind::Function | SymbolKind::Method);
        let decorated = self.decorated_lines(target, language);
        if is_function && decorated.is_empty() || !is_function && !is_type && !target.kind.has_value() {
            return Ok(Default::default());
        }
        // What the lines of a file declare.
        struct Declared {
            id: i64,
            name: String,
            is_type: bool,
            lines: (usize, usize),
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, qualified_name, kind NOT IN ('function', 'method'), start_line, end_line FROM symbols
             WHERE file_id = ?1 AND kind IN ('class', 'struct', 'enum', 'interface', 'trait', 'function', 'method')",
        )?;
        let mut declared_in = |file: i64| -> Result<Vec<Declared>> {
            let row = |r: &rusqlite::Row| {
                let lines = (r.get::<_, i64>(3)? as usize, r.get::<_, i64>(4)? as usize);
                Ok(Declared { id: r.get(0)?, name: r.get(1)?, is_type: r.get(2)?, lines })
            };
            Ok(stmt.query_map([file], row)?.collect::<rusqlite::Result<_>>()?)
        };
        let is_in = |line: usize, lines: (usize, usize)| lines.0 <= line && line <= lines.1;
        let parts: Vec<&Symbol> = std::iter::once(target).chain(parts).collect();

        let mut functions = Vec::new();
        if is_type {
            for (id, file, line) in self.constructors_and_swift_properties(target, language)? {
                let in_part = parts.iter().any(|p| p.file_id == file && is_in(line, (p.start_line, p.end_line)));
                // Another type with the name of the target has the members in its lines.
                if in_part || !declared_in(file)?.iter().any(|d| d.is_type && d.name == target.qualified_name && is_in(line, d.lines)) {
                    functions.push(id);
                }
            }
        }

        let mut calls = Vec::new();
        for part in &parts {
            let decorators = decorated.iter().find(|d| d.0 == part.start_line || d.1 == part.start_line);
            let first = decorators.map_or(part.start_line, |d| d.0);
            let last = match decorators {
                Some(d) if is_function => d.1 - 1,
                _ if is_function => continue,
                _ => part.end_line,
            };
            let own = (part.start_line, part.end_line);
            let declared: Vec<Declared> = declared_in(part.file_id)?.into_iter().filter(|d| d.id != part.id).collect();
            // The function around it has its calls too, as it runs them.
            let is_around = |d: &&Declared| !d.is_type && d.lines != own && is_in(own.0, d.lines) && is_in(own.1, d.lines);
            let around: Vec<i64> = declared.iter().filter(is_around).map(|d| d.id).collect();
            // The lines of its members. A Python function has its decorators in its lines. The first line of one in another
            // language can have more code: `run = wrap(() => { .. })`.
            let mut inner: Vec<(usize, usize)> = Vec::new();
            if is_type {
                let members = declared.iter().filter(|d| is_in(d.lines.0, own) && is_in(d.lines.1, own));
                inner.extend(members.map(|d| (d.lines.0 + usize::from(!d.is_type && language != Language::Python), d.lines.1)));
                inner.extend(decorated.iter().filter(|d| Some(*d) != decorators).map(|d| (d.0, d.1 - 1)));
            }
            let is_own = |e: &GraphEdge| {
                let has_lines = |l| is_in(l, (first, last)) && !inner.iter().any(|lines| is_in(l, *lines));
                e.src_symbol_id.is_none_or(|id| around.contains(&id)) && e.line.is_some_and(has_lines)
            };
            calls.extend(self.edges_by_id_col_where("src_file_id", &[part.file_id], Some("0"), &is_own)?);
        }
        if target.kind.has_value() {
            // `const a = f(), b = g()`: nobody can say which one the line calls for.
            let symbols = self.symbols_for_file_ids(&[target.file_id])?;
            let value_at = |line| crate::graph::value_at(symbols.iter().map(|s| (s.id, s.kind, s.start_line, s.end_line)), line);
            calls.retain(|e| e.line.and_then(value_at) == Some(target.id));
        }
        Ok((functions, calls))
    }

    /// `(first line of the decorators, line of the declaration)`: of the target in Python, of all classes and methods in the
    /// file in JS and TS. Other languages have them inside of the declaration.
    fn decorated_lines(&self, target: &Symbol, language: Language) -> Vec<(usize, usize)> {
        let Some(root) = self.db_path.parent().and_then(Path::parent) else { return Vec::new() };
        let path = root.join(&target.file_path);
        if language.is_js() {
            return crate::parser::JsFile::read(path).decorated_lines();
        }
        let is_function = matches!(target.kind, SymbolKind::Function | SymbolKind::Method);
        if language != Language::Python || !is_function {
            return Vec::new();
        }
        let source = std::fs::read(path).unwrap_or_default();
        let source = String::from_utf8_lossy(&source);
        let mut lines = source.lines().enumerate().skip(target.start_line - 1).take(target.end_line + 1 - target.start_line);
        let line = lines.find(|(_, text)| text.trim_start().starts_with("def ") || text.trim_start().starts_with("async def "));
        line.map(|(at, _)| (target.start_line, at + 1)).filter(|(first, line)| first < line).into_iter().collect()
    }

    /// `(id, file, first line)` of the methods named like a constructor of the type, also those outside of its lines.
    fn constructors_and_swift_properties(&self, target: &Symbol, language: Language) -> Result<Vec<(i64, i64, usize)>> {
        let type_name = target.qualified_name.as_str();
        let Some(name) = constructor_name(&target.name, language) else { return Ok(Vec::new()) };
        let row = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)? as usize));
        // A C++ header can count as C.
        let languages = if language == Language::C { [Language::C, Language::Cpp] } else { [language, language] };
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.id, s.file_id, s.start_line FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.qualified_name = ?1 COLLATE NOCASE AND s.qualified_name = ?1 AND s.kind = 'method'
               AND f.language IN (?2, ?3) ORDER BY f.path, s.start_line",
        )?;
        let named = params![format!("{type_name}::{name}"), languages[0].as_str(), languages[1].as_str()];
        let mut members: Vec<_> = stmt.query_map(named, row)?.collect::<rusqlite::Result<_>>()?;
        if language == Language::Swift {
            let mut stmt = self.conn.prepare_cached(
                "SELECT s.id, s.file_id, s.start_line, s.qualified_name FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE s.qualified_name >= ?1 COLLATE NOCASE AND s.qualified_name < ?2 COLLATE NOCASE
                   AND s.kind = 'property' AND f.language = 'swift' ORDER BY f.path, s.start_line",
            )?;
            let prefix = format!("{type_name}::");
            let rows = stmt.query_map([&prefix, &format!("{type_name}:;")], |r| Ok((row(r)?, r.get::<_, String>(3)?)))?;
            for property in rows {
                let (property, name) = property?;
                if name.strip_prefix(&prefix).is_some_and(|rest| !rest.contains("::")) {
                    members.push(property);
                }
            }
        }
        Ok(members)
    }

    /// Signatures of every Swift function and method, for overload matching by argument labels
    /// (`swift_args`). Empty for repos without Swift.
    /// The signatures of the given symbols (Java overloads, told apart by parameter types).
    pub fn signatures_for_ids(&self, ids: &[i64]) -> Result<Vec<(i64, String)>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT id, signature FROM symbols WHERE id IN ({ph})");
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn swift_callable_signatures(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.signature FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE f.language = 'swift' AND s.kind IN ('function', 'method')",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Scoped `imports` loader for Phase 3/5 sync when `barrel_exports` are persisted.
    pub fn raw_imports_for_file_ids(
        &self,
        fids: &[i64],
    ) -> Result<Vec<(i64, String, Option<String>, Option<String>, usize)>> {
        if fids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in fids.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT file_id, raw_module, imported_name, alias, line FROM imports WHERE file_id IN ({})",
                ph
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)? as usize,
                ))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Load `(rel_path, mtime_ns, size)` for all indexed files (Phase 5.3 parallel stat cache).
    pub fn file_stat_cache(&self) -> Result<Vec<(String, i64, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, mtime_ns, size FROM files")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Stream `(path, mtime_ns, size)` directly from SQLite without allocating a heap `String` per
    /// row. Stops early and returns `Ok(false)` if `f` returns `false`.
    pub(crate) fn for_each_file_stat<F>(&self, mut f: F) -> Result<bool>
    where
        F: FnMut(&str, i64, i64) -> bool,
    {
        let mut stmt = self
            .conn
            .prepare("SELECT path, mtime_ns, size FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let path = r.get_ref(0)?.as_str()?;
            let mtime_ns: i64 = r.get(1)?;
            let size: i64 = r.get(2)?;
            if !f(path, mtime_ns, size) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Load `(dir_rel, mtime_ns)` for all tracked repository directories (Phase 5.3).
    pub fn dir_stat_cache(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT dir_rel, mtime_ns FROM dir_stats")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Replace all `dir_stats` rows after a full index walk (Phase 5.3).
    pub fn replace_dir_stats(&mut self, dirs: &[(String, i64)]) -> Result<()> {
        self.replace_dir_stats_and_meta(dirs, &[])
    }

    pub(crate) fn replace_dir_stats_and_meta(
        &mut self,
        dirs: &[(String, i64)],
        meta: &[(&str, &str)],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM dir_stats", [])?;
        {
            let batch_sql = multi_insert_sql(
                "INSERT OR REPLACE INTO dir_stats (dir_rel, mtime_ns)",
                2,
                BULK_BATCH_ROWS,
            );
            let mut batch_stmt = tx.prepare(&batch_sql)?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO dir_stats (dir_rel, mtime_ns) VALUES (?1, ?2)",
            )?;
            let mut chunks = dirs.chunks_exact(BULK_BATCH_ROWS);
            for chunk in &mut chunks {
                for (i, (rel, mtime_ns)) in chunk.iter().enumerate() {
                    let b = i * 2;
                    batch_stmt.raw_bind_parameter(b + 1, rel.as_str())?;
                    batch_stmt.raw_bind_parameter(b + 2, *mtime_ns)?;
                }
                batch_stmt.raw_execute()?;
            }
            for (rel, mtime_ns) in chunks.remainder() {
                stmt.execute(params![rel, mtime_ns])?;
            }
        }
        if !meta.is_empty() {
            let mut mstmt = tx.prepare(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?;
            for &(k, v) in meta {
                mstmt.execute(params![k, v])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Upsert specific `dir_stats` rows after a partial sync or non-code dir mtime update (Phase 5.3).
    pub fn upsert_dir_stats(&mut self, dirs: &[(String, i64)]) -> Result<()> {
        if dirs.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO dir_stats (dir_rel, mtime_ns) VALUES (?1, ?2)",
            )?;
            for (rel, mtime_ns) in dirs {
                stmt.execute(params![rel, mtime_ns])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn raw_calls(&self) -> Result<Vec<RawCall>> {
        let mut stmt = self
            .conn
            .prepare("SELECT c.file_id, c.blob, r.blob FROM file_calls c LEFT JOIN call_results r USING(file_id) ORDER BY c.file_id")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            decode_calls(r.get(0)?, r.get_ref(1)?.as_blob()?, r.get_ref(2)?.as_blob_or_null()?, &mut out)?;
        }
        Ok(out)
    }

    /// Indexed `call_names` + `file_calls` lookup by exact `callee_name` (uses `idx_call_names_name`)
    /// decoding each matching `file_calls.blob` ONCE per file (Q4) without caching blobs in RAM.
    pub fn raw_calls_for_callees(
        &self,
        callee_names: &[&str],
    ) -> Result<Vec<RawCall>> {
        let mut out = Vec::new();
        self.visit_raw_calls_for_callees(callee_names, |file_id, (caller, recv, callee, line, args, _), result| {
            out.push(RawCall {
                file_id,
                caller: caller.to_string(),
                receiver: recv.map(str::to_string),
                callee: callee.to_string(),
                line,
                args,
                result,
            });
        })?;
        Ok(out)
    }

    /// `raw_calls_for_callees` without materializing: lends each call with its file and result,
    /// borrowed from the decoded blob, in ascending `file_id` order.
    pub fn visit_raw_calls_for_callees(
        &self,
        callee_names: &[&str],
        mut visit: impl FnMut(i64, crate::callblob::BorrowedCall, CallResult),
    ) -> Result<()> {
        if callee_names.is_empty() {
            return Ok(());
        }
        let mut by_file: crate::model::FastMap<i64, Vec<&str>> = crate::model::FastMap::default();
        for chunk in callee_names.chunks(400) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT file_id, callee_name FROM call_names WHERE callee_name IN ({})",
                ph
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
            while let Some(r) = rows.next()? {
                let fid: i64 = r.get(0)?;
                let cn = r.get_ref(1)?.as_str()?;
                // Match against borrowed slice from `callee_names` so zero String allocs.
                if let Some(&borrowed) = chunk.iter().find(|&&n| n == cn) {
                    by_file.entry(fid).or_default().push(borrowed);
                }
            }
        }
        let mut fids: Vec<i64> = by_file.keys().copied().collect();
        fids.sort_unstable();

        let mut blob_stmt = self
            .conn
            .prepare_cached("SELECT c.blob, r.blob FROM file_calls c LEFT JOIN call_results r USING(file_id) WHERE c.file_id = ?1")?;
        let mut wanted: crate::model::FastSet<&str> = crate::model::FastSet::default();
        for fid in fids {
            let names = &by_file[&fid];
            wanted.clear();
            for &n in names {
                wanted.insert(n);
            }
            let mut rows = blob_stmt.query(params![fid])?;
            if let Some(r) = rows.next()? {
                let blob = r.get_ref(0)?.as_blob()?;
                if !blob.is_empty() {
                    let results = unpack_blob(r.get_ref(1)?.as_blob_or_null()?.unwrap_or(&[]))?;
                    crate::callblob::visit_matching_callees(&unpack_blob(blob)?, &wanted, |i, call| {
                        visit(fid, call, crate::call_result::at(&results, i))
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Indexed `file_calls` lookup by `file_id` (PRIMARY KEY) in input order.
    pub fn raw_calls_for_files(
        &self,
        file_ids: &[i64],
    ) -> Result<Vec<RawCall>> {
        let mut out = Vec::new();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT c.blob, r.blob FROM file_calls c LEFT JOIN call_results r USING(file_id) WHERE c.file_id = ?1")?;
        for &fid in file_ids {
            let mut rows = stmt.query(params![fid])?;
            if let Some(r) = rows.next()? {
                decode_calls(fid, r.get_ref(0)?.as_blob()?, r.get_ref(1)?.as_blob_or_null()?, &mut out)?;
            }
        }
        Ok(out)
    }

    /// All bindings (cross-file + per-file function-scoped): `(file_id, scope_qname) -> var_name -> type_hint`.
    pub fn raw_bindings(&self) -> Result<HashMap<(i64, String), HashMap<String, String>>> {
        let mut map: HashMap<(i64, String), HashMap<String, String>> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, scope_qname, var_name, type_hint FROM bindings")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for r in rows {
                let (fid, scope, k, v) = r?;
                map.entry((fid, scope)).or_default().insert(k, v);
            }
        }
        {
            let mut stmt = self.conn.prepare("SELECT file_id, blob FROM file_bindings")?;
            let mut rows = stmt.query([])?;
            let mut triples = Vec::new();
            while let Some(r) = rows.next()? {
                let fid: i64 = r.get(0)?;
                triples.clear();
                bindblob::decode_triples(&unpack_blob(r.get_ref(1)?.as_blob()?)?, &mut triples)?;
                for (scope, k, v) in triples.drain(..) {
                    map.entry((fid, scope)).or_default().insert(k, v);
                }
            }
        }
        Ok(map)
    }

    /// Struct / class / interface field types: `(file_id, owner_type, field_name, field_type)`.
    pub fn raw_field_types(&self) -> Result<Vec<(i64, String, String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, owner_type, field_name, field_type FROM field_types")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn raw_literals(&self) -> Result<Vec<(i64, String, usize)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, value, line FROM literals")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as usize,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn raw_supertypes(&self) -> Result<Vec<(i64, String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, symbol_qname, supertype_name FROM supertypes")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0))
            .optional()?)
    }

    /// Current monotonic graph generation counter (incremented on every resolve/file mutation).
    pub fn graph_gen(&self) -> Result<i64> {
        Ok(self
            .get_meta("graph_gen")?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0))
    }

    /// Another version of the program may answer differently, so each has its own saved answers.
    fn versioned(key: &str) -> String {
        format!("{}|{key}", env!("CARGO_PKG_VERSION"))
    }

    /// Look up a cached command output valid for the current `graph_gen` (Phase 5.4).
    pub fn get_cmd_cache(&self, key: &str) -> Result<Option<String>> {
        let gen = self.graph_gen()?;
        if gen <= 0 {
            return Ok(None);
        }
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload FROM cmd_cache WHERE key = ?1 AND graph_gen = ?2",
                params![Self::versioned(key), gen],
                |r| r.get(0),
            )
            .optional()?;
        match blob {
            Some(bytes) => Ok(String::from_utf8(bytes).ok()),
            None => Ok(None),
        }
    }

    /// Store a cached command output keyed by the current `graph_gen` (Phase 5.4).
    pub fn put_cmd_cache(&self, key: &str, payload: &str) -> Result<()> {
        let mut gen = self.graph_gen()?;
        if gen <= 0 {
            gen = 1;
            self.set_meta("graph_gen", "1")?;
        }
        self.conn.execute(
            "DELETE FROM cmd_cache WHERE graph_gen != ?1",
            params![gen],
        )?;
        self.conn.execute(
            "INSERT INTO cmd_cache (key, graph_gen, payload) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET graph_gen = excluded.graph_gen, payload = excluded.payload",
            params![Self::versioned(key), gen, payload.as_bytes()],
        )?;
        Ok(())
    }

    /// Load cached Laya architectural roles keyed by `file_path -> (file_hash, role, confidence)`.
    pub fn get_file_roles(&self) -> Result<HashMap<String, (String, String, f64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_path, file_hash, role, confidence FROM file_roles")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, f64>(3)?,
                ),
            ))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (path, val) = row?;
            map.insert(path, val);
        }
        Ok(map)
    }

    pub(crate) fn file_roles_gen(&self) -> Result<i64> {
        Ok(self
            .get_meta("file_roles_gen")?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0))
    }

    /// Persist newly classified Laya architectural roles in SQLite so subsequent runs hit cache in 0ms.
    pub fn upsert_file_roles(&mut self, entries: &[(String, String, String, f64)]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO file_roles (file_path, file_hash, role, confidence)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(file_path) DO UPDATE SET
                    file_hash = excluded.file_hash,
                    role = excluded.role,
                    confidence = excluded.confidence",
            )?;
            for (path, hash, role, conf) in entries {
                stmt.execute(params![path, hash, role, conf])?;
            }
            let cur: i64 = tx
                .query_row(
                    "SELECT value FROM meta WHERE key = 'file_roles_gen'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('file_roles_gen', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![(cur + 1).to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stream Q2 `file_edge_agg` blobs row-by-row into a tiny reusable buffer (zero 11 MB Vec).
    pub(crate) fn for_each_file_edge_agg<F>(&self, mut f: F) -> Result<()>
    where
        F: FnMut(&[readagg::FileAggEntry]),
    {
        let mut stmt = self
            .conn
            .prepare("SELECT src_file_id, blob FROM file_edge_agg ORDER BY src_file_id")?;
        let mut rows = stmt.query([])?;
        let mut buf: Vec<readagg::FileAggEntry> = Vec::with_capacity(64);
        while let Some(r) = rows.next()? {
            let src_fid: i64 = r.get(0)?;
            let blob = r.get_ref(1)?.as_blob()?;
            buf.clear();
            anyhow::ensure!(
                readagg::decode_file_agg_into(src_fid, blob, &mut buf),
                "corrupt file_edge_agg blob for file_id {}",
                src_fid
            );
            f(&buf);
        }
        Ok(())
    }

    /// Load all precomputed per-source-file cross-file edge aggregates (Q2).
    pub(crate) fn load_file_edge_agg(&self) -> Result<Vec<readagg::FileAggEntry>> {
        // Size the result exactly from each blob's entry count (a varint after the version
        // byte): growing by doubling peaks near 2x the 32-byte entries plus a realloc copy.
        let mut total = 0usize;
        {
            let mut stmt = self.conn.prepare("SELECT substr(blob, 1, 11) FROM file_edge_agg")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                total += readagg::agg_blob_len(r.get_ref(0)?.as_blob()?).unwrap_or(0);
            }
        }
        let mut stmt = self
            .conn
            .prepare("SELECT src_file_id, blob FROM file_edge_agg ORDER BY src_file_id")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::with_capacity(total);
        while let Some(r) = rows.next()? {
            let src_fid: i64 = r.get(0)?;
            let blob = r.get_ref(1)?.as_blob()?;
            anyhow::ensure!(
                readagg::decode_file_agg_into(src_fid, blob, &mut out),
                "corrupt file_edge_agg blob for file_id {}",
                src_fid
            );
        }
        Ok(out)
    }

    /// Case-insensitive lookup for symbols by short or qualified name across the whole repo
    /// (used to emit actionable `did_you_mean` hints when `ripgraph slice wrong_file:sym` misses).
    pub fn find_symbols_by_name_ci(&self, name_query: &str, limit: usize) -> Result<Vec<Symbol>> {
        let norm = name_query.trim().replace("::", ".").to_ascii_lowercase();
        let leaf = norm.rsplit('.').next().unwrap_or(&norm);
        if leaf.is_empty() {
            return Ok(Vec::new());
        }
        // SQLite 3.55+ does not apply multi-index OR across COLLATE NOCASE indexes,
        // so express the disjunction as a covering-index UNION subquery.
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             WHERE s.id IN (
                 SELECT id FROM symbols WHERE name = ?1 COLLATE NOCASE
                 UNION
                 SELECT id FROM symbols WHERE qualified_name = ?2 COLLATE NOCASE
             )
             ORDER BY s.is_test ASC, s.exported DESC, f.path ASC, s.start_line ASC, s.id ASC
             LIMIT ?3",
        )?;
        let q_colon = norm.replace('.', "::");
        let rows = stmt.query_map(params![leaf, q_colon, limit as i64], |r| {
            Ok(Symbol {
                id: r.get(0)?,
                file_id: r.get(1)?,
                file_path: r.get(2)?,
                name: r.get(3)?,
                qualified_name: r.get(4)?,
                kind: SymbolKind::from_str(&r.get::<_, String>(5)?),
                start_line: r.get::<_, i64>(6)? as usize,
                end_line: r.get::<_, i64>(7)? as usize,
                signature: r.get(8)?,
                doc: r.get(9)?,
                exported: r.get::<_, i64>(10)? != 0,
                is_test: r.get::<_, i64>(11)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Run two-phase weighted SQLite FTS5 BM25 search across symbol names, file paths, signatures,
    /// doc comments, and symbol body snippets with built-in Porter stemming.
    /// Phase 1 runs an `AND` query across multi-term queries (boosted 1.45x) so exact multi-concept
    /// hits are never crowded out by `LIMIT` of a single common word; Phase 2 fills with `OR`.
    /// Returns `(symbol_id, positive_bm25_score)` sorted highest-relevance first.
    /// Content keys for FTS rowids: `symbols_fts` rowid = symbol id -> "path\0line\0qname",
    /// `files_fts` rowid = file id -> path. Used to order bm25 ties instead of rowids, which are
    /// assigned in parse-completion order and so differ between two indexes of the same tree.
    fn fts_content_keys_into(
        &self,
        ids: &[i64],
        symbols: bool,
        cache: &mut crate::model::FastMap<i64, String>,
    ) {
        let missing: Vec<i64> = ids
            .iter()
            .copied()
            .filter(|id| !cache.contains_key(id))
            .collect();
        if missing.is_empty() {
            return;
        }
        for chunk in missing.chunks(500) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = if symbols {
                format!(
                    "SELECT s.id, f.path || char(0) || printf('%010d', s.start_line) || char(0) || s.qualified_name
                     FROM symbols s JOIN files f ON f.id = s.file_id WHERE s.id IN ({ph})"
                )
            } else {
                format!("SELECT id, path FROM files WHERE id IN ({ph})")
            };
            let Ok(mut stmt) = self.conn.prepare(&sql) else {
                continue;
            };
            let rows: Vec<(i64, String)> = match stmt
                .query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                }) {
                Ok(it) => it.flatten().collect(),
                Err(_) => continue,
            };
            cache.extend(rows);
        }
    }

    /// Top `limit` rows of an FTS query `SELECT rowid, rank ... ORDER BY rank ASC, rowid ASC
    /// LIMIT ?2` (param 1 = MATCH expression), with bm25 ties at the cut chosen by content key
    /// rather than rowid. Reuses `key_cache` across Phase 1/2/merge so each id is fetched at most once.
    fn fts_top_stable(
        &self,
        stmt: &mut rusqlite::Statement<'_>,
        expr: &str,
        limit: usize,
        symbols: bool,
        key_cache: &mut crate::model::FastMap<i64, String>,
        sort_final: bool,
    ) -> Vec<(i64, f64)> {
        if limit == 0 {
            return Vec::new();
        }
        let mut fetch = limit + 32;
        let rows: Vec<(i64, f64)> = loop {
            let rows: Vec<(i64, f64)> = match stmt.query_map(params![expr, fetch as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            }) {
                Ok(it) => it.flatten().collect(),
                Err(_) => return Vec::new(),
            };
            if rows.len() < fetch || rows[limit - 1].1 != rows[rows.len() - 1].1 {
                break rows;
            }
            fetch *= 4;
        };
        if rows.len() <= limit {
            if !sort_final {
                return rows;
            }
            let has_tie = rows.windows(2).any(|w| w[0].1 == w[1].1);
            if !has_tie {
                return rows;
            }
            let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
            self.fts_content_keys_into(&ids, symbols, key_cache);
            let mut rows = rows;
            rows.sort_by(|a, b| {
                a.1.total_cmp(&b.1)
                    .then_with(|| key_cache.get(&a.0).cmp(&key_cache.get(&b.0)))
                    .then_with(|| a.0.cmp(&b.0))
            });
            return rows;
        }
        let cut = rows[limit - 1].1;
        let mut kept: Vec<(i64, f64)> = rows.iter().copied().filter(|r| r.1 < cut).collect();
        let mut ties: Vec<(i64, f64)> = rows.iter().copied().filter(|r| r.1 == cut).collect();
        if ties.len() > limit - kept.len() {
            let tie_ids: Vec<i64> = ties.iter().map(|r| r.0).collect();
            self.fts_content_keys_into(&tie_ids, symbols, key_cache);
            ties.sort_by(|a, b| {
                key_cache
                    .get(&a.0)
                    .cmp(&key_cache.get(&b.0))
                    .then_with(|| a.0.cmp(&b.0))
            });
            ties.truncate(limit - kept.len());
        }
        kept.extend(ties);
        if sort_final && kept.windows(2).any(|w| w[0].1 == w[1].1) {
            let ids: Vec<i64> = kept.iter().map(|r| r.0).collect();
            self.fts_content_keys_into(&ids, symbols, key_cache);
            kept.sort_by(|a, b| {
                a.1.total_cmp(&b.1)
                    .then_with(|| key_cache.get(&a.0).cmp(&key_cache.get(&b.0)))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        kept
    }

    /// Sort merged `(id, score)` FTS hits by score desc, ties by content key, then truncate.
    fn fts_sort_merged(
        &self,
        merged: HashMap<i64, f64>,
        limit: usize,
        symbols: bool,
        key_cache: &mut crate::model::FastMap<i64, String>,
    ) -> Vec<(i64, f64)> {
        let mut out: Vec<(i64, f64)> = merged.into_iter().collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        // Only fetch content keys for rows that actually tie on score!
        let mut tied_ids: Vec<i64> = Vec::new();
        let mut i = 0usize;
        while i < out.len() {
            let mut j = i + 1;
            while j < out.len() && out[j].1 == out[i].1 {
                j += 1;
            }
            if j - i > 1 {
                for row in &out[i..j] {
                    tied_ids.push(row.0);
                }
            }
            i = j;
        }
        if !tied_ids.is_empty() {
            self.fts_content_keys_into(&tied_ids, symbols, key_cache);
            out.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| key_cache.get(&a.0).cmp(&key_cache.get(&b.0)))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        out.truncate(limit);
        out
    }

    pub fn fts_search_symbols(&self, tokens: &[String], limit: usize) -> Result<Vec<(i64, f64)>> {
        let mut clean_terms: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for tok in tokens {
            let cleaned: String = tok
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if cleaned.len() >= 2 && seen.insert(cleaned.clone()) {
                clean_terms.push(format!("\"{}\"", cleaned));
                if clean_terms.len() >= 28 {
                    break;
                }
            }
        }
        if clean_terms.is_empty() {
            return Ok(Vec::new());
        }

        // Column weights: name=10.0, path=3.0, sig=4.5, doc=3.0, body=2.2
        let mut stmt = self.conn.prepare(
            "SELECT rowid, bm25(symbols_fts, 10.0, 3.0, 4.5, 3.0, 2.2) AS rank
             FROM fts.symbols_fts
             WHERE symbols_fts MATCH ?1
             ORDER BY rank ASC, rowid ASC
             LIMIT ?2",
        )?;

        let mut merged: HashMap<i64, f64> = HashMap::new();
        let mut key_cache: crate::model::FastMap<i64, String> = crate::model::FastMap::default();

        // Phase 1: Conjunctive AND search for 2..=4 terms so multi-term matches always surface first
        if clean_terms.len() >= 2 && clean_terms.len() <= 4 {
            let and_expr = clean_terms.join(" AND ");
            for (sid, rank) in self.fts_top_stable(
                &mut stmt,
                &and_expr,
                (limit / 2).max(40),
                true,
                &mut key_cache,
                false,
            ) {
                merged.insert(sid, (-rank).max(0.01) * 1.45);
            }
        }

        // Phase 2: Disjunctive OR backfill
        let or_expr = clean_terms.join(" OR ");
        for (sid, rank) in self.fts_top_stable(&mut stmt, &or_expr, limit, true, &mut key_cache, false) {
            let sc = (-rank).max(0.01);
            merged
                .entry(sid)
                .and_modify(|prev| {
                    if sc > *prev {
                        *prev = sc;
                    }
                })
                .or_insert(sc);
        }

        Ok(self.fts_sort_merged(merged, limit, true, &mut key_cache))
    }

    /// Run whole-file weighted SQLite FTS5 BM25 search across file paths and full file source
    /// (`files_fts`, Porter-stemmed with camelCase/snake_case expansion).
    /// Closes truncation blind spots for long methods, module-level constants, and multi-function
    /// term co-occurrence inside the same file.
    pub fn fts_search_files(&self, tokens: &[String], limit: usize) -> Result<Vec<(i64, f64)>> {
        let mut clean_terms: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for tok in tokens {
            let cleaned: String = tok
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if cleaned.len() >= 2 && seen.insert(cleaned.clone()) {
                clean_terms.push(format!("\"{}\"", cleaned));
                if clean_terms.len() >= 28 {
                    break;
                }
            }
        }
        if clean_terms.is_empty() {
            return Ok(Vec::new());
        }

        // Column weights: path=5.0, content=1.5
        let mut stmt = self.conn.prepare(
            "SELECT rowid, bm25(files_fts, 5.0, 1.5) AS rank
             FROM fts.files_fts
             WHERE files_fts MATCH ?1
             ORDER BY rank ASC, rowid ASC
             LIMIT ?2",
        )?;

        let mut merged: HashMap<i64, f64> = HashMap::new();
        let mut key_cache: crate::model::FastMap<i64, String> = crate::model::FastMap::default();
        if clean_terms.len() >= 2 && clean_terms.len() <= 4 {
            let and_expr = clean_terms.join(" AND ");
            for (fid, rank) in self.fts_top_stable(
                &mut stmt,
                &and_expr,
                (limit / 2).max(25),
                false,
                &mut key_cache,
                false,
            ) {
                merged.insert(fid, (-rank).max(0.01) * 1.35);
            }
        }

        let or_expr = clean_terms.join(" OR ");
        for (fid, rank) in self.fts_top_stable(&mut stmt, &or_expr, limit, false, &mut key_cache, false) {
            let sc = (-rank).max(0.01);
            merged
                .entry(fid)
                .and_modify(|prev| {
                    if sc > *prev {
                        *prev = sc;
                    }
                })
                .or_insert(sc);
        }

        Ok(self.fts_sort_merged(merged, limit, false, &mut key_cache))
    }

    /// Exact phrase search in `files_fts` for hyphenated flags / error codes / snake_case idioms
    /// (e.g. `unused-import` -> `"unused import"`, `ignore-paths` -> `"ignore paths"`).
    pub fn fts_search_file_phrases(&self, phrases: &[String], limit: usize) -> Result<Vec<(i64, f64)>> {
        let mut fts_phrases: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for raw in phrases {
            let words: Vec<String> = raw
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|w| w.len() >= 2)
                .map(|w| w.to_ascii_lowercase())
                .collect();
            if words.len() >= 2 && words.len() <= 5 {
                let expr = format!("\"{}\"", words.join(" "));
                if seen.insert(expr.clone()) {
                    fts_phrases.push(expr);
                    if fts_phrases.len() >= 8 {
                        break;
                    }
                }
            }
        }
        if fts_phrases.is_empty() {
            return Ok(Vec::new());
        }
        let match_expr = fts_phrases.join(" OR ");
        let mut stmt = self.conn.prepare(
            "SELECT rowid, bm25(files_fts, 6.0, 2.5) AS rank
             FROM fts.files_fts
             WHERE files_fts MATCH ?1
             ORDER BY rank ASC, rowid ASC
             LIMIT ?2",
        )?;
        let mut key_cache: crate::model::FastMap<i64, String> = crate::model::FastMap::default();
        Ok(self
            .fts_top_stable(&mut stmt, &match_expr, limit, false, &mut key_cache, true)
            .into_iter()
            .map(|(fid, rank)| (fid, (-rank).max(0.01)))
            .collect())
    }

    /// Q3 / Q9: Indexed SQL equivalent of `CodeGraph::find_target_symbols`, returning up to `limit`
    /// ranked symbols without loading `all_files`, `all_symbols`, or `all_edges`.
    /// When `with_degrees` is true, uses Q1 `symbol_caller_stats` (`prod_in_deg`, `total_in_deg`)
    /// plus `idx_edges_dst_file` (`prod_file_in`); when false (e.g. `slice`), leaves degrees at 0.
    pub(crate) fn find_target_symbols_sql(
        &self,
        query: &str,
        limit: usize,
        with_degrees: bool,
    ) -> Result<Vec<Symbol>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let q_lower = q.to_ascii_lowercase();
        let (path_filter, orig_sym_query, sym_query) =
            if let Some((left, right)) = crate::graph::CodeGraph::split_path_and_sym(q) {
                (
                    Some(left.replace('\\', "/").to_ascii_lowercase()),
                    right.to_string(),
                    right.to_ascii_lowercase(),
                )
            } else {
                (None, q.to_string(), q_lower.clone())
            };

        let escape_like = |s: &str| -> String {
            let mut out = String::with_capacity(s.len());
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '%' => out.push_str("\\%"),
                    '_' => out.push_str("\\_"),
                    _ => out.push(ch),
                }
            }
            out
        };

        // 1. Support `path:line` / `path:Lline` / `path:start-end` directly in SQL.
        if let Some(ref pf) = path_filter {
            let line_str = orig_sym_query
                .trim()
                .trim_start_matches(['L', 'l'])
                .split('-')
                .next()
                .unwrap_or("");
            if !line_str.is_empty() && line_str.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(target_line) = line_str.parse::<usize>() {
                    let pat = format!("%{}%", escape_like(pf));
                    let mut stmt = self.conn.prepare(
                        "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind,
                                s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                         FROM symbols s
                         JOIN files f ON f.id = s.file_id
                         WHERE lower(f.path) LIKE ?1 ESCAPE '\\'
                           AND s.start_line <= ?2 AND s.end_line >= ?2",
                    )?;
                    let mut rows = stmt.query(params![pat, target_line as i64])?;
                    let mut line_hits: Vec<(u8, usize, usize, usize, Symbol)> = Vec::new();
                    while let Some(r) = rows.next()? {
                        let sym = Symbol {
                            id: r.get(0)?,
                            file_id: r.get(1)?,
                            file_path: r.get(2)?,
                            name: r.get(3)?,
                            qualified_name: r.get(4)?,
                            kind: SymbolKind::from_str(r.get_ref(5)?.as_str()?),
                            start_line: r.get::<_, i64>(6)? as usize,
                            end_line: r.get::<_, i64>(7)? as usize,
                            signature: r.get(8)?,
                            doc: r.get(9)?,
                            exported: r.get::<_, i64>(10)? != 0,
                            is_test: r.get::<_, i64>(11)? != 0,
                        };
                        let fp_l = sym.file_path.to_ascii_lowercase();
                        let path_tier: u8 = if fp_l == *pf {
                            0
                        } else if fp_l.ends_with(&format!("/{}", pf)) {
                            1
                        } else if fp_l.contains(pf) {
                            2
                        } else {
                            continue;
                        };
                        let span = sym.end_line.saturating_sub(sym.start_line);
                        let dist = target_line.saturating_sub(sym.start_line);
                        let path_len = sym.file_path.len();
                        line_hits.push((path_tier, path_len, span, dist, sym));
                    }
                    if !line_hits.is_empty() {
                        line_hits.sort_by(|a, b| {
                            a.0.cmp(&b.0)
                                .then_with(|| a.1.cmp(&b.1))
                                .then_with(|| a.2.cmp(&b.2))
                                .then_with(|| a.3.cmp(&b.3))
                                .then_with(|| a.4.file_path.cmp(&b.4.file_path))
                                .then_with(|| a.4.qualified_name.cmp(&b.4.qualified_name))
                                .then_with(|| a.4.signature.cmp(&b.4.signature))
                                .then_with(|| a.4.id.cmp(&b.4.id))
                        });
                        if limit > 0 {
                            line_hits.truncate(limit);
                        }
                        return Ok(line_hits.into_iter().map(|(_, _, _, _, s)| s).collect());
                    }
                }
            }
        }

        let orig_sym_query_norm = orig_sym_query.replace("::", ".");
        let sym_query_norm = sym_query.replace("::", ".");
        let sym_query_canon = crate::graph::canonical_ident(&sym_query_norm);
        let mod_leaf_query: Option<(&str, &str)> = if path_filter.is_none() {
            sym_query_norm
                .rsplit_once('.')
                .filter(|(m, l)| m.len() >= 2 && !l.is_empty())
        } else {
            None
        };

        // Load candidate symbols in one SQL pass matching any possible scoring tier (exact, mod::leaf,
        // suffix, canonical, or substring) so ranking is 100% identical to full-graph `find_target_symbols`.
        let mut raw_cands: Vec<(Symbol, bool, usize, usize)> = Vec::new();
        {
            let mut sql = String::from(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind,
                        s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test,
                        f.is_test, COALESCE(cs.prod_in_deg, 0), COALESCE(cs.total_in_deg, 0)
                 FROM symbols s
                 JOIN files f ON f.id = s.file_id
                 LEFT JOIN symbol_caller_stats cs ON cs.symbol_id = s.id
                 WHERE 1=1",
            );
            let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(ref pf) = path_filter {
                sql.push_str(" AND lower(f.path) LIKE ? ESCAPE '\\'");
                bind_vals.push(rusqlite::types::Value::Text(format!(
                    "%{}%",
                    escape_like(pf)
                )));
            } else {
                // Narrow in SQL while guaranteeing zero false negatives across all match tiers.
                let mut ors: Vec<String> = Vec::new();
                let pat_norm = format!("%{}%", escape_like(&sym_query_norm));
                ors.push("lower(s.name) LIKE ? ESCAPE '\\'".to_string());
                bind_vals.push(rusqlite::types::Value::Text(pat_norm.clone()));
                ors.push(
                    "replace(lower(s.qualified_name), '::', '.') LIKE ? ESCAPE '\\'".to_string(),
                );
                bind_vals.push(rusqlite::types::Value::Text(pat_norm));
                if let Some((_, leaf)) = mod_leaf_query {
                    ors.push("s.name = ? COLLATE NOCASE".to_string());
                    bind_vals.push(rusqlite::types::Value::Text(leaf.to_string()));
                    ors.push(
                        "replace(lower(s.qualified_name), '::', '.') = ?".to_string(),
                    );
                    bind_vals.push(rusqlite::types::Value::Text(leaf.to_string()));
                }
                if sym_query_canon.len() >= 4 && sym_query_canon != sym_query_norm {
                    ors.push(
                        "replace(replace(lower(s.name), '_', ''), '-', '') = ?".to_string(),
                    );
                    bind_vals.push(rusqlite::types::Value::Text(sym_query_canon.clone()));
                }
                sql.push_str(" AND (");
                sql.push_str(&ors.join(" OR "));
                sql.push(')');
            }

            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(bind_vals))?;
            while let Some(r) = rows.next()? {
                let sym = Symbol {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    file_path: r.get(2)?,
                    name: r.get(3)?,
                    qualified_name: r.get(4)?,
                    kind: SymbolKind::from_str(r.get_ref(5)?.as_str()?),
                    start_line: r.get::<_, i64>(6)? as usize,
                    end_line: r.get::<_, i64>(7)? as usize,
                    signature: r.get(8)?,
                    doc: r.get(9)?,
                    exported: r.get::<_, i64>(10)? != 0,
                    is_test: r.get::<_, i64>(11)? != 0,
                };
                let file_is_test = r.get::<_, i64>(12)? != 0;
                let prod_in_deg = if with_degrees {
                    r.get::<_, i64>(13)? as usize
                } else {
                    0
                };
                let total_in_deg = if with_degrees {
                    r.get::<_, i64>(14)? as usize
                } else {
                    0
                };
                raw_cands.push((sym, file_is_test, prod_in_deg, total_in_deg));
            }
        }

        // First score every candidate on rank & symbol degrees (exact mirror of `find_target_symbols`).
        let mut pre_scored: Vec<(i32, usize, usize, Symbol)> = Vec::new();
        for (s, file_is_test, prod_in_deg, total_in_deg) in raw_cands {
            let fp_lower_pre = s.file_path.to_ascii_lowercase();
            if let Some(ref pf) = path_filter {
                if !fp_lower_pre.contains(pf) {
                    continue;
                }
            }
            let name_l = s.name.to_ascii_lowercase();
            let qname_l = s.qualified_name.to_ascii_lowercase();
            let qname_norm = qname_l.replace("::", ".");
            let qname_orig_norm = s.qualified_name.replace("::", ".");
            let name_canon = crate::graph::canonical_ident(&s.name);
            let mod_path_match = mod_leaf_query
                .map(|(mod_part, leaf)| {
                    if name_l != leaf && qname_norm != leaf {
                        return false;
                    }
                    let mod_seg = mod_part.rsplit('.').next().unwrap_or(mod_part);
                    let file_stem = fp_lower_pre
                        .rsplit('/')
                        .next()
                        .unwrap_or(&fp_lower_pre)
                        .split('.')
                        .next()
                        .unwrap_or("");
                    let parent_dir = fp_lower_pre
                        .rsplit_once('/')
                        .map(|(d, _)| d.rsplit('/').next().unwrap_or(d))
                        .unwrap_or("");
                    file_stem == mod_seg
                        || (file_stem == "mod" && parent_dir == mod_seg)
                        || parent_dir == mod_seg
                })
                .unwrap_or(false);
            let mut rank = if qname_norm == sym_query_norm {
                100
            } else if name_l == sym_query_norm {
                90
            } else if mod_path_match {
                88
            } else if qname_norm.ends_with(&format!(".{}", sym_query_norm)) {
                85
            } else if sym_query_canon.len() >= 4 && name_canon == sym_query_canon {
                82
            } else if name_l.contains(&sym_query_norm) || qname_norm.contains(&sym_query_norm) {
                50
            } else {
                continue;
            };

            if s.name == orig_sym_query || qname_orig_norm == orig_sym_query_norm {
                rank += 15;
            }
            if let Some(ref pf) = path_filter {
                if fp_lower_pre == *pf {
                    rank += 40;
                } else if fp_lower_pre.ends_with(&format!("/{}", pf)) {
                    rank += 15;
                }
            }
            // Bare lookups should not let an outline-only binding mask a callable.
            if path_filter.is_none() && s.kind.is_non_callable_member() && !sym_query_norm.contains('.') {
                rank -= 12;
            }
            if s.exported {
                rank += 5;
            }
            if s.signature.starts_with("@property ") {
                rank += 6;
            } else if s.signature.starts_with("@setter ") {
                rank -= 4;
            }
            if crate::model::is_nested_sig(&s.signature) {
                rank -= 12;
            }
            if s.kind == SymbolKind::TypeAlias {
                rank -= 8;
            }
            if s.kind == SymbolKind::Heading {
                rank -= 30;
            }
            if s.is_test || file_is_test {
                rank -= 25;
            }
            if fp_lower_pre.contains("/static/")
                || fp_lower_pre.starts_with("static/")
                || fp_lower_pre.contains("/assets/")
                || fp_lower_pre.contains("/vendor/")
                || fp_lower_pre.ends_with(".min.js")
                || fp_lower_pre.ends_with(".bundle.js")
            {
                rank -= 22;
            }
            if fp_lower_pre.ends_with(".d.ts")
                || fp_lower_pre.ends_with(".d.mts")
                || fp_lower_pre.ends_with(".d.cts")
            {
                rank -= 18;
            }
            pre_scored.push((rank, prod_in_deg, total_in_deg, s));
        }
        if path_filter.is_none() && !sym_query_norm.contains('.') {
            crate::graph::rank_bare_name(&orig_sym_query, &mut pre_scored, |e| (&mut e.0, &e.3));
        }

        if pre_scored.is_empty() {
            return Ok(Vec::new());
        }

        // Only compute `prod_file_in` for files of candidates that can actually tie on `(rank, prod_in_deg)`
        // within the top `limit` (or all candidate files if `limit == 0`).
        let mut prod_file_in: crate::model::FastMap<i64, usize> = crate::model::FastMap::default();
        if with_degrees {
            let mut fids: Vec<i64> = if limit > 0 && pre_scored.len() > limit {
                // Sort descending by `(rank, prod_in_deg)` to find the cutoff `(rank, prod_in_deg)` at index `limit-1`.
                pre_scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
                let cutoff = (pre_scored[limit - 1].0, pre_scored[limit - 1].1);
                pre_scored.retain(|x| (x.0, x.1) >= cutoff);
                pre_scored.iter().map(|x| x.3.file_id).collect()
            } else {
                pre_scored.iter().map(|x| x.3.file_id).collect()
            };
            fids.sort_unstable();
            fids.dedup();
            for chunk in fids.chunks(400) {
                let sql = format!(
                    "SELECT e.dst_file_id, COUNT(*)
                     FROM edges e
                     JOIN files sf ON sf.id = e.src_file_id
                     WHERE {}
                       AND e.kind IN (0, 3, 4, 5)
                       AND sf.is_test = 0
                     GROUP BY e.dst_file_id",
                    edges_into_files_of("e.", &numbered_ph(chunk.len()), "0, 3, 4, 5")
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    prod_file_in.insert(r.get(0)?, r.get::<_, i64>(1)? as usize);
                }
            }
        }

        let mut scored: Vec<(i32, usize, usize, usize, Symbol)> = pre_scored
            .into_iter()
            .map(|(rank, prod_in, total_in, s)| {
                let pfi = prod_file_in.get(&s.file_id).copied().unwrap_or(0);
                (rank, prod_in, pfi, total_in, s)
            })
            .collect();
        let has_path_filter = path_filter.is_some();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.4.name.len().cmp(&b.4.name.len()))
                .then_with(|| crate::graph::depth_of(&a.4).cmp(&crate::graph::depth_of(&b.4)))
                .then_with(|| {
                    if has_path_filter {
                        a.4.file_path.len().cmp(&b.4.file_path.len())
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.4.file_path.cmp(&b.4.file_path))
                .then_with(|| a.4.start_line.cmp(&b.4.start_line))
                .then_with(|| a.4.qualified_name.cmp(&b.4.qualified_name))
                .then_with(|| a.4.signature.cmp(&b.4.signature))
                .then_with(|| a.4.id.cmp(&b.4.id))
        });
        if limit > 0 {
            scored.truncate(limit);
        }
        Ok(scored.into_iter().map(|(_, _, _, _, s)| s).collect())
    }

    /// Q3: Meet-in-the-middle SQL shortest paths reproducing `CodeGraph::find_shortest_paths`
    /// (first-3-shortest-paths rule + `Symbol::content_key` neighbor ordering + candidate pair order)
    /// without loading `all_files`, `all_symbols`, or `all_edges`.
    pub(crate) fn find_shortest_paths_sql(
        &self,
        from_query: &str,
        to_query: &str,
        max_hops: usize,
    ) -> Result<(Symbol, Symbol, Vec<Vec<(Symbol, Option<usize>)>>)> {
        let from_cands = crate::graph::narrow_path_candidates(
            self.find_target_symbols_sql(from_query, 32, true)?,
            from_query,
        );
        if from_cands.is_empty() {
            anyhow::bail!("No source symbol matched '{}'", from_query);
        }
        let to_cands = crate::graph::narrow_path_candidates(
            self.find_target_symbols_sql(to_query, 32, true)?,
            to_query,
        );
        if to_cands.is_empty() {
            anyhow::bail!("No destination symbol matched '{}'", to_query);
        }
        let allow_self_path = from_query.trim().eq_ignore_ascii_case(to_query.trim());
        let nested_def_detail_id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM edge_details WHERE text = 'nested_def'",
                [],
                |r| r.get(0),
            )
            .optional()?;

        let name_only: Vec<String> = self
            .conn
            .prepare(&format!("SELECT id FROM edge_details WHERE text IN ('{}')", crate::graph::NAME_ONLY_DETAILS.join("','")))?
            .query_map([], |r| r.get::<_, i64>(0))?
            .map(|id| id.map(|id| id.to_string()))
            .collect::<rusqlite::Result<_>>()?;
        let name_only = name_only.join(",");

        let limit = max_hops.clamp(1, 10);
        let mut out_cache: crate::model::FastMap<i64, Vec<PathLink>> =
            crate::model::FastMap::default();
        let mut in_cache: crate::model::FastMap<i64, Vec<i64>> =
            crate::model::FastMap::default();

        // Batch-fetch outgoing (Calls|References|Inherits) symbol neighbors, one link to each,
        // skipping `nested_def` lexical nesting edges.
        let load_out_batch = |nodes: &[i64],
                              cache: &mut crate::model::FastMap<i64, Vec<PathLink>>|
         -> Result<()> {
            let missing: Vec<i64> = nodes
                .iter()
                .copied()
                .filter(|id| !cache.contains_key(id))
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            for &id in &missing {
                cache.insert(id, Vec::new());
            }
            for chunk in missing.chunks(400) {
                let ph = vec!["?"; chunk.len()].join(",");
                let nested_clause = match nested_def_detail_id {
                    Some(nid) => format!(" AND detail_id != {}", nid),
                    None => String::new(),
                };
                let sql = format!(
                    "SELECT src_symbol_id, dst_symbol_id, line, detail_id IN ({name_only})
                     FROM edges
                     WHERE src_symbol_id IN ({})
                       AND kind IN (0, 4, 5)
                       AND dst_symbol_id IS NOT NULL{nested_clause}",
                    ph
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let src: i64 = r.get(0)?;
                    let dst: i64 = r.get(1)?;
                    let ln = r.get::<_, Option<i64>>(2)?.map(|x| x as usize);
                    cache.entry(src).or_default().push((dst, r.get(3)?, ln));
                }
            }
            for &id in &missing {
                if let Some(list) = cache.get_mut(&id) {
                    crate::graph::one_link_each(list);
                }
            }
            Ok(())
        };

        // Batch-fetch incoming (Calls|References|Inherits) symbol neighbors, skipping `nested_def`.
        let load_in_batch =
            |nodes: &[i64], cache: &mut crate::model::FastMap<i64, Vec<i64>>| -> Result<()> {
                let missing: Vec<i64> = nodes
                    .iter()
                    .copied()
                    .filter(|id| !cache.contains_key(id))
                    .collect();
                if missing.is_empty() {
                    return Ok(());
                }
                for &id in &missing {
                    cache.insert(id, Vec::new());
                }
                for chunk in missing.chunks(400) {
                    let ph = vec!["?"; chunk.len()].join(",");
                    let nested_clause = match nested_def_detail_id {
                        Some(nid) => format!(" AND detail_id != {}", nid),
                        None => String::new(),
                    };
                    let sql = format!(
                        "SELECT dst_symbol_id, src_symbol_id
                         FROM edges
                         WHERE dst_symbol_id IN ({})
                           AND kind IN (0, 4, 5)
                           AND src_symbol_id IS NOT NULL{}",
                        ph, nested_clause
                    );
                    let mut stmt = self.conn.prepare(&sql)?;
                    let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                    while let Some(r) = rows.next()? {
                        let dst: i64 = r.get(0)?;
                        let src: i64 = r.get(1)?;
                        cache.entry(dst).or_default().push(src);
                    }
                }
                for &id in &missing {
                    if let Some(list) = cache.get_mut(&id) {
                        list.sort_unstable();
                        list.dedup();
                    }
                }
                Ok(())
            };

        // Exact shortest distance + first-3-shortest-paths for one `(src_id, dst_id)` pair.
        // Returns `Ok(None)` if no path of length <= `max_d`, else `Ok(Some(paths))`.
        let mut sym_cache: crate::model::FastMap<i64, Symbol> = crate::model::FastMap::default();
        for s in from_cands.iter().chain(to_cands.iter()) {
            sym_cache.insert(s.id, s.clone());
        }

        let solve_pair = |src_id: i64,
                          dst_id: i64,
                          max_d: usize,
                          out_cache: &mut crate::model::FastMap<i64, Vec<PathLink>>,
                          in_cache: &mut crate::model::FastMap<i64, Vec<i64>>,
                          sym_cache: &mut crate::model::FastMap<i64, Symbol>|
         -> Result<Vec<Vec<(i64, Option<usize>)>>> {
            if src_id == dst_id {
                return Ok(if allow_self_path {
                    vec![vec![(src_id, None)]]
                } else {
                    Vec::new()
                });
            }
            if max_d == 0 {
                return Ok(Vec::new());
            }

            // Step 1: Bidirectional distance BFS up to `max_d` expanding the smaller frontier.
            let mut fwd_dist: crate::model::FastMap<i64, usize> = crate::model::FastMap::default();
            let mut bwd_dist: crate::model::FastMap<i64, usize> = crate::model::FastMap::default();
            fwd_dist.insert(src_id, 0);
            bwd_dist.insert(dst_id, 0);
            let mut fwd_front: Vec<i64> = vec![src_id];
            let mut bwd_front: Vec<i64> = vec![dst_id];
            let mut fd = 0usize;
            let mut bd = 0usize;
            let mut best_d: Option<usize> = None;

            while !fwd_front.is_empty() && !bwd_front.is_empty() && fd + bd < max_d {
                if let Some(bd_found) = best_d {
                    if fd + bd >= bd_found {
                        break;
                    }
                }
                if fwd_front.len() <= bwd_front.len() {
                    load_out_batch(&fwd_front, out_cache)?;
                    let next_d = fd + 1;
                    let mut next_front = Vec::new();
                    for u in fwd_front {
                        if let Some(nbrs) = out_cache.get(&u) {
                            for &(v, _, _) in nbrs {
                                if let Some(&db) = bwd_dist.get(&v) {
                                    let cand = next_d + db;
                                    if cand <= max_d && best_d.map_or(true, |cur| cand < cur) {
                                        best_d = Some(cand);
                                    }
                                }
                                if !fwd_dist.contains_key(&v) {
                                    fwd_dist.insert(v, next_d);
                                    next_front.push(v);
                                }
                            }
                        }
                    }
                    fwd_front = next_front;
                    fd = next_d;
                } else {
                    load_in_batch(&bwd_front, in_cache)?;
                    let next_d = bd + 1;
                    let mut next_front = Vec::new();
                    for v in bwd_front {
                        if let Some(nbrs) = in_cache.get(&v) {
                            for &u in nbrs {
                                if let Some(&df) = fwd_dist.get(&u) {
                                    let cand = df + next_d;
                                    if cand <= max_d && best_d.map_or(true, |cur| cand < cur) {
                                        best_d = Some(cand);
                                    }
                                }
                                if !bwd_dist.contains_key(&u) {
                                    bwd_dist.insert(u, next_d);
                                    next_front.push(u);
                                }
                            }
                        }
                    }
                    bwd_front = next_front;
                    bd = next_d;
                }
            }

            let Some(shortest) = best_d else {
                return Ok(Vec::new());
            };

            // Step 2: Run full backward distance BFS from `dst_id` restricted to `shortest` hops
            // (already cached for depths <= bd!) so every node on ANY shortest path has exact `bwd_dist`.
            while bd < shortest && !bwd_front.is_empty() {
                load_in_batch(&bwd_front, in_cache)?;
                let next_d = bd + 1;
                let mut next_front = Vec::new();
                for v in bwd_front {
                    if let Some(nbrs) = in_cache.get(&v) {
                        for &u in nbrs {
                            if !bwd_dist.contains_key(&u) {
                                // Only keep nodes that could still be reached from src_id within `shortest - next_d`
                                if next_d == shortest && u != src_id {
                                    continue;
                                }
                                bwd_dist.insert(u, next_d);
                                next_front.push(u);
                            }
                        }
                    }
                }
                bwd_front = next_front;
                bd = next_d;
            }

            // Step 3: Walk forward from `src_id` ONLY along edges `(u -> v)` where `cur_d + 1 + bwd_dist[v] == shortest`!
            // Collect exact shortest-path DAG nodes first so we hydrate their `Symbol`s in one batch.
            let mut dag_nodes: crate::model::FastSet<i64> = crate::model::FastSet::default();
            dag_nodes.insert(src_id);
            let mut layer: Vec<i64> = vec![src_id];
            for d in 0..shortest {
                load_out_batch(&layer, out_cache)?;
                let mut next_layer = Vec::new();
                for u in layer {
                    if let Some(nbrs) = out_cache.get(&u) {
                        for &(v, _, _) in nbrs {
                            if bwd_dist.get(&v).copied() == Some(shortest - (d + 1))
                                && dag_nodes.insert(v)
                            {
                                next_layer.push(v);
                            }
                        }
                    }
                }
                layer = next_layer;
            }

            let missing_syms: Vec<i64> = dag_nodes
                .iter()
                .copied()
                .filter(|id| !sym_cache.contains_key(id))
                .collect();
            if !missing_syms.is_empty() {
                for s in self.symbols_by_ids(&missing_syms)? {
                    sym_cache.insert(s.id, s);
                }
            }

            // Step 4: The first three of them.
            let links = |id: i64| out_cache.get(&id).cloned().unwrap_or_default();
            Ok(crate::graph::first_paths(src_id, dst_id, &bwd_dist, links, |id| sym_cache.get(&id)))
        };

        // 1. Try top-ranked pair first; if connected, return immediately.
        let mut chosen_from = from_cands[0].clone();
        let mut chosen_to = to_cands[0].clone();
        let mut best_found = solve_pair(
            chosen_from.id,
            chosen_to.id,
            limit,
            &mut out_cache,
            &mut in_cache,
            &mut sym_cache,
        )?;

        // 2. If top pair is disconnected, compute multi-source backward distances from `to_cands`
        // to prune unreachable pairs before checking remaining candidates in exact `(from, to)` order.
        if best_found.is_empty() && (from_cands.len() > 1 || to_cands.len() > 1) {
            let mut best_hops = usize::MAX;
            // Quick multi-source backward reachability bound across all `to_cands`.
            let mut any_bwd: crate::model::FastMap<i64, usize> = crate::model::FastMap::default();
            let mut front: Vec<i64> = Vec::new();
            for t in &to_cands {
                if any_bwd.insert(t.id, 0).is_none() {
                    front.push(t.id);
                }
            }
            for d in 1..=limit {
                if front.is_empty() {
                    break;
                }
                load_in_batch(&front, &mut in_cache)?;
                let mut next = Vec::new();
                for v in front {
                    if let Some(nbrs) = in_cache.get(&v) {
                        for &u in nbrs {
                            if !any_bwd.contains_key(&u) {
                                any_bwd.insert(u, d);
                                next.push(u);
                            }
                        }
                    }
                }
                front = next;
            }

            for f in &from_cands {
                let min_possible = any_bwd.get(&f.id).copied().unwrap_or(usize::MAX);
                if min_possible > limit || min_possible >= best_hops {
                    continue;
                }
                for t in &to_cands {
                    if (f.id == chosen_from.id && t.id == chosen_to.id) || f.id == t.id {
                        continue;
                    }
                    let search_cap = if best_hops == usize::MAX {
                        limit
                    } else {
                        best_hops - 1
                    };
                    let paths = solve_pair(
                        f.id,
                        t.id,
                        search_cap,
                        &mut out_cache,
                        &mut in_cache,
                        &mut sym_cache,
                    )?;
                    if let Some(first_p) = paths.first() {
                        let hops = first_p.len().saturating_sub(1);
                        if hops < best_hops {
                            best_hops = hops;
                            chosen_from = f.clone();
                            chosen_to = t.clone();
                            best_found = paths;
                        }
                    }
                }
            }
        }

        let resolved_paths: Vec<Vec<(Symbol, Option<usize>)>> = best_found
            .into_iter()
            .map(|p| {
                p.into_iter()
                    .filter_map(|(sid, ln)| sym_cache.get(&sid).cloned().map(|s| (s, ln)))
                    .collect()
            })
            .collect();
        Ok((chosen_from, chosen_to, resolved_paths))
    }

    // =========================================================================
    // Indexed SQLite Subgraph Loader for `ripgraph impact` (O(subgraph), no full DB load)
    // =========================================================================

    fn row_to_file(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileRecord> {
        Ok(FileRecord {
            id: r.get(0)?,
            path: r.get(1)?,
            language: Language::from_str(&r.get::<_, String>(2)?),
            hash: r.get(3)?,
            mtime: r.get(4)?,
            line_count: r.get::<_, i64>(5)? as usize,
            is_test: r.get::<_, i64>(6)? != 0,
            // `impact` reads `is_module` to drop impossible cross-file same-name sites.
            is_module: r.get::<_, i64>(7).map(|v| v != 0).unwrap_or(false),
        })
    }

    fn row_to_symbol(r: &rusqlite::Row<'_>) -> rusqlite::Result<Symbol> {
        Ok(Symbol {
            id: r.get(0)?,
            file_id: r.get(1)?,
            file_path: r.get(2)?,
            name: r.get(3)?,
            qualified_name: r.get(4)?,
            kind: SymbolKind::from_str(&r.get::<_, String>(5)?),
            start_line: r.get::<_, i64>(6)? as usize,
            end_line: r.get::<_, i64>(7)? as usize,
            signature: r.get(8)?,
            doc: r.get(9)?,
            exported: r.get::<_, i64>(10)? != 0,
            is_test: r.get::<_, i64>(11)? != 0,
        })
    }

    fn row_to_edge(r: &rusqlite::Row<'_>) -> rusqlite::Result<GraphEdge> {
        Ok(GraphEdge {
            src_file_id: r.get(0)?,
            dst_file_id: r.get(1)?,
            src_symbol_id: r.get(2)?,
            dst_symbol_id: r.get(3)?,
            kind: EdgeKind::from_code(r.get(4)?),
            weight: r.get(5)?,
            line: r.get::<_, Option<i64>>(6)?.map(|x| x as usize),
            detail: crate::model::intern_edge_detail(r.get_ref(7)?.as_str()?),
        })
    }

    pub fn files_by_ids(&self, ids: &[i64]) -> Result<Vec<FileRecord>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id, path, language, hash, mtime, line_count, is_test, is_module FROM files WHERE id IN ({})",
                placeholders
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), Self::row_to_file)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn symbols_by_ids(&self, ids: &[i64]) -> Result<Vec<Symbol>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                 FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE s.id IN ({})",
                placeholders
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows =
                stmt.query_map(rusqlite::params_from_iter(chunk.iter()), Self::row_to_symbol)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Slim symbol loader for impact neighborhood hydration: skips `s.doc` (only `target.doc` is
    /// ever read during impact) and avoids `JOIN files` when a batch `file_cache` is available.
    pub(crate) fn symbols_by_ids_slim(
        &self,
        ids: &[i64],
        file_cache: Option<&HashMap<i64, FileRecord>>,
    ) -> Result<Vec<Symbol>> {
        let mut out = Vec::with_capacity(ids.len());
        if let Some(fc) = file_cache {
            for chunk in ids.chunks(400) {
                if chunk.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT id, file_id, name, qualified_name, kind, start_line, end_line, signature, exported, is_test
                     FROM symbols
                     WHERE id IN ({})",
                    placeholders
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    let fid: i64 = r.get(1)?;
                    let fpath = fc
                        .get(&fid)
                        .map(|f| f.path.clone())
                        .unwrap_or_default();
                    Ok(Symbol {
                        id: r.get(0)?,
                        file_id: fid,
                        file_path: fpath,
                        name: r.get(2)?,
                        qualified_name: r.get(3)?,
                        kind: SymbolKind::from_str(&r.get::<_, String>(4)?),
                        start_line: r.get::<_, i64>(5)? as usize,
                        end_line: r.get::<_, i64>(6)? as usize,
                        signature: r.get(7)?,
                        doc: String::new(),
                        exported: r.get::<_, i64>(8)? != 0,
                        is_test: r.get::<_, i64>(9)? != 0,
                    })
                })?;
                for r in rows {
                    out.push(r?);
                }
            }
        } else {
            for chunk in ids.chunks(400) {
                if chunk.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.exported, s.is_test
                     FROM symbols s JOIN files f ON f.id = s.file_id
                     WHERE s.id IN ({})",
                    placeholders
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    Ok(Symbol {
                        id: r.get(0)?,
                        file_id: r.get(1)?,
                        file_path: r.get(2)?,
                        name: r.get(3)?,
                        qualified_name: r.get(4)?,
                        kind: SymbolKind::from_str(&r.get::<_, String>(5)?),
                        start_line: r.get::<_, i64>(6)? as usize,
                        end_line: r.get::<_, i64>(7)? as usize,
                        signature: r.get(8)?,
                        doc: String::new(),
                        exported: r.get::<_, i64>(9)? != 0,
                        is_test: r.get::<_, i64>(10)? != 0,
                    })
                })?;
                for r in rows {
                    out.push(r?);
                }
            }
        }
        Ok(out)
    }

    fn symbols_by_file_ids(&self, fids: &[i64]) -> Result<Vec<Symbol>> {
        let mut out = Vec::new();
        for chunk in fids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                 FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE s.file_id IN ({})
                 ORDER BY f.path, s.start_line",
                placeholders
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows =
                stmt.query_map(rusqlite::params_from_iter(chunk.iter()), Self::row_to_symbol)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    fn first_k_symbols_per_file(&self, fids: &[i64], k: i64) -> Result<Vec<Symbol>> {
        let mut out = Vec::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.file_id = ?1
             ORDER BY s.id ASC
             LIMIT ?2",
        )?;
        for &fid in fids {
            let rows = stmt.query_map(params![fid, k], Self::row_to_symbol)?;
            for sym in rows {
                out.push(sym?);
            }
        }
        Ok(out)
    }

    /// The other declarations of a C# `partial` class.
    fn other_class_parts(&self, target: &Symbol) -> Result<Vec<i64>> {
        let is_part = |s: &Symbol| interface::is_partial_class(Language::CSharp, s.kind, &s.signature);
        if !is_part(target) || !target.file_path.ends_with(".cs") {
            return Ok(Vec::new());
        }
        let types = |s: &Symbol| interface::csharp_type_params(Language::CSharp, s.kind, &s.signature, &s.name);
        let mut namespaces = self.conn.prepare(
            "SELECT raw_module FROM imports
             WHERE file_id = ?1 AND raw_module >= '__cs_namespace__:' AND raw_module < '__cs_namespace__;' ORDER BY id",
        )?;
        let mut namespace = |file: i64| namespaces.query_row([file], |r| r.get::<_, String>(0)).optional();
        let own = namespace(target.file_id)?;
        let mut parts = Vec::new();
        for s in self.symbols_by_names_for_types(std::slice::from_ref(&target.name))? {
            let same = s.id != target.id
                && s.qualified_name == target.qualified_name
                && s.file_path.ends_with(".cs")
                && is_part(&s)
                && types(&s) == types(target);
            if same && namespace(s.file_id)? == own {
                parts.push(s.id);
            }
        }
        Ok(parts)
    }

    fn symbols_by_names_for_types(&self, names: &[String]) -> Result<Vec<Symbol>> {
        let mut out = Vec::new();
        for chunk in names.chunks(200) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                 FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE s.name COLLATE NOCASE IN ({0}) AND s.name IN ({0})
                   AND s.kind IN ('enum', 'struct', 'trait', 'interface', 'type_alias', 'class')",
                placeholders
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(chunk.iter().map(|s| s.as_str())),
                Self::row_to_symbol,
            )?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    fn edges_by_id_col(&self, col: &str, ids: &[i64], kinds_sql: Option<&str>) -> Result<Vec<GraphEdge>> {
        self.edges_by_id_col_where(col, ids, kinds_sql, &|_| true)
    }

    /// `edges_by_id_col`, keeping only the edges `keep` accepts (filtered as rows are read).
    fn edges_by_id_col_where(
        &self,
        col: &str,
        ids: &[i64],
        kinds_sql: Option<&str>,
        keep: &dyn Fn(&GraphEdge) -> bool,
    ) -> Result<Vec<GraphEdge>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            // By file: `edges_from_files` / `edges_into_files`, in `(src_file_id)` /
            // `(dst_file_id, kind)` index order.
            let (cond, order) = match col {
                "src_file_id" => {
                    (edges_from_files("e.", &numbered_ph(chunk.len())), EdgeOrder::BySrcFile)
                }
                "dst_file_id" => {
                    let ph = numbered_ph(chunk.len());
                    // A folded `test_of` row is stored under its parent's kind: no pushdown then.
                    let cond = match kinds_sql {
                        Some(k) if !k.split(',').any(|c| c.trim() == "7") => {
                            edges_into_files_of("e.", &ph, k)
                        }
                        _ => edges_into_files("e.", &ph),
                    };
                    (cond, EdgeOrder::ByDstFileKind)
                }
                _ => (format!("e.{} IN ({})", col, vec!["?"; chunk.len()].join(",")), EdgeOrder::Any),
            };
            self.read_edges_into(
                &mut out,
                &cond,
                order,
                kinds_sql,
                keep,
                rusqlite::params_from_iter(chunk.iter()),
            )?;
        }
        Ok(out)
    }

    /// `resolved_edges_for_raw_calls`, keeping only what `map` returns for each edge (so a
    /// caller needing a few fields never holds every full edge).
    fn resolved_raw_calls_with<T>(
        &self,
        src_fids: &[i64],
        callee_names: &[&str],
        already_loaded_dst_sids: &std::collections::HashSet<i64>,
        map: impl Fn(GraphEdge) -> Option<T>,
    ) -> Result<Vec<T>> {
        let mut out = Vec::new();
        if src_fids.is_empty() || callee_names.is_empty() {
            return Ok(out);
        }

        // Fast path: look up all `dst_symbol_id`s matching `callee_names` via `idx_symbols_name_nocase`
        // and skip any whose incoming edges were already loaded in Step A (e.g. `target.id` itself!).
        // On high-fanin hubs like `Button` (1,477 caller files) or `naive_utc_now` (821 caller files),
        // driving from `dst_symbol_id` avoids scanning 250k+ unrelated outgoing edges!
        let mut dst_sids: Vec<i64> = Vec::new();
        for chunk in callee_names.chunks(300) {
            let ph = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
            let sql = format!("SELECT id FROM symbols WHERE name COLLATE NOCASE IN ({ph}) AND name IN ({ph})");
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                r.get::<_, i64>(0)
            })?;
            for r in rows {
                let sid = r?;
                if !already_loaded_dst_sids.contains(&sid) {
                    dst_sids.push(sid);
                }
            }
        }
        dst_sids.sort_unstable();
        dst_sids.dedup();
        if dst_sids.is_empty() {
            return Ok(out);
        }
        if dst_sids.len() <= 64 {
            let src_set: std::collections::HashSet<i64> = src_fids.iter().copied().collect();
            let edges = self.edges_by_id_col_where("dst_symbol_id", &dst_sids, Some("0, 5"), &|e| {
                src_set.contains(&e.src_file_id)
            })?;
            return Ok(edges.into_iter().filter_map(map).collect());
        }

        // Fallback for very generic callee names with >64 definitions: drive from `src_fids`.
        for chunk in src_fids.chunks(300) {
            // Numbered: the file ids are bound once and read twice (see `edges_from_files`).
            let fid_placeholders = numbered_ph(chunk.len());
            let name_placeholders = (chunk.len() + 1..=chunk.len() + callee_names.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");
            // Old `(src_file_id)` index order.
            let sql = format!(
                "SELECT e.src_file_id, e.dst_file_id, e.src_symbol_id, e.dst_symbol_id, e.kind, e.weight, e.line, d.text
                 FROM edges e
                 JOIN edge_details d ON d.id = e.detail_id
                 JOIN symbols ds ON ds.id = e.dst_symbol_id
                 WHERE {}
                   AND e.kind IN (0, 5)
                   AND ds.name IN ({})
                 ORDER BY e.src_file_id, e.id",
                edges_from_files("e.", &fid_placeholders), name_placeholders
            );
            let mut params_vec: Vec<rusqlite::types::Value> =
                Vec::with_capacity(chunk.len() + callee_names.len());
            for &fid in chunk {
                params_vec.push(rusqlite::types::Value::Integer(fid));
            }
            for &cn in callee_names {
                params_vec.push(rusqlite::types::Value::Text(cn.to_string()));
            }
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_vec), Self::row_to_edge)?;
            for r in rows {
                if let Some(t) = map(r?) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    fn find_candidate_symbols_sql(
        &self,
        query: &str,
        file_cache: Option<&HashMap<i64, FileRecord>>,
    ) -> Result<Vec<Symbol>> {
        let q = query.trim();
        let q_lower = q.to_ascii_lowercase();
        if q.is_empty() {
            return Ok(Vec::new());
        }

        let (path_filter, orig_sym_query, sym_query) =
            if let Some((left, right)) = crate::graph::CodeGraph::split_path_and_sym(q) {
                (
                    Some(left.replace('\\', "/").to_ascii_lowercase()),
                    right.to_string(),
                    right.to_ascii_lowercase(),
                )
            } else {
                (None, q.to_string(), q_lower.clone())
            };

        // 1. Path-filtered query (`file:line` or `file:symbol`): locate matching file IDs first!
        if let Some(ref pf) = path_filter {
            let raw_pf = crate::graph::CodeGraph::split_path_and_sym(q)
                .map(|(l, _)| l.replace('\\', "/"))
                .unwrap_or_else(|| pf.clone());
            // Fast indexed lookup for exact repo-relative paths (`api/libs/datetime_utils.py:naive_utc_now`)
            let exact_fid: Option<i64> = if raw_pf.contains('/') {
                self.conn
                    .query_row(
                        "SELECT id FROM files WHERE path = ?1",
                        params![raw_pf.as_str()],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()?
            } else {
                None
            };
            let fids: Vec<i64> = if let Some(fid) = exact_fid {
                vec![fid]
            } else if let Some(fc) = file_cache {
                fc.values()
                    .filter(|f| f.path.to_ascii_lowercase().contains(pf.as_str()))
                    .map(|f| f.id)
                    .collect()
            } else {
                let mut fstmt = self
                    .conn
                    .prepare("SELECT id FROM files WHERE instr(lower(path), ?1) > 0")?;
                let matched: Vec<i64> = fstmt
                    .query_map(params![pf.as_str()], |r| r.get::<_, i64>(0))?
                    .filter_map(|r| r.ok())
                    .collect();
                matched
            };
            if fids.is_empty() {
                return Ok(Vec::new());
            }
            // Check `file:line` / `file:start-end`
            let line_str = orig_sym_query
                .trim()
                .trim_start_matches(['L', 'l'])
                .split('-')
                .next()
                .unwrap_or("")
                .trim();
            if !line_str.is_empty() && line_str.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(target_line) = line_str.parse::<i64>() {
                    let mut out = Vec::new();
                    for chunk in fids.chunks(400) {
                        let ph = vec!["?"; chunk.len()].join(",");
                        let sql = format!(
                            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                             FROM symbols s JOIN files f ON f.id = s.file_id
                             WHERE s.file_id IN ({}) AND s.start_line <= ? AND s.end_line >= ?
                             ORDER BY (s.end_line - s.start_line), s.start_line DESC, s.id",
                            ph
                        );
                        let mut pvec: Vec<rusqlite::types::Value> = chunk
                            .iter()
                            .map(|&id| rusqlite::types::Value::Integer(id))
                            .collect();
                        pvec.push(rusqlite::types::Value::Integer(target_line));
                        pvec.push(rusqlite::types::Value::Integer(target_line));
                        let mut stmt = self.conn.prepare(&sql)?;
                        let rows = stmt
                            .query_map(rusqlite::params_from_iter(pvec), Self::row_to_symbol)?;
                        for r in rows {
                            out.push(r?);
                        }
                    }
                    if !out.is_empty() {
                        return Ok(out);
                    }
                }
            }
            let leaf = sym_query
                .rsplit_cc()
                .next()
                .unwrap_or(&sym_query)
                .rsplit('.')
                .next()
                .unwrap_or(&sym_query);
            let q_colon = orig_sym_query.replace('.', "::");
            // First try exact/case-insensitive symbol name match inside `fids` so `file:symbol`
            // never hydrates edges for dozens of unrelated sibling symbols in the same file!
            let mut exact_in_fids = Vec::new();
            for chunk in fids.chunks(300) {
                let ph = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                     FROM symbols s JOIN files f ON f.id = s.file_id
                     WHERE s.file_id IN ({})
                       AND (s.name = ? COLLATE NOCASE OR s.qualified_name = ? COLLATE NOCASE OR s.name = ? COLLATE NOCASE)",
                    ph
                );
                let mut pvec: Vec<rusqlite::types::Value> = chunk
                    .iter()
                    .map(|&id| rusqlite::types::Value::Integer(id))
                    .collect();
                pvec.push(rusqlite::types::Value::Text(orig_sym_query.clone()));
                pvec.push(rusqlite::types::Value::Text(q_colon.clone()));
                pvec.push(rusqlite::types::Value::Text(leaf.to_string()));
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(pvec), Self::row_to_symbol)?;
                for r in rows {
                    exact_in_fids.push(r?);
                }
            }
            if !exact_in_fids.is_empty() {
                return Ok(exact_in_fids);
            }
            if fids.len() <= 16 {
                return self.symbols_by_file_ids(&fids);
            }
            let mut out = Vec::new();
            for chunk in fids.chunks(300) {
                let ph = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                     FROM symbols s JOIN files f ON f.id = s.file_id
                     WHERE s.file_id IN ({})
                       AND (s.name = ? COLLATE NOCASE OR s.qualified_name = ? COLLATE NOCASE OR instr(lower(s.name), ?) > 0 OR instr(lower(s.qualified_name), ?) > 0)",
                    ph
                );
                let mut pvec: Vec<rusqlite::types::Value> = chunk
                    .iter()
                    .map(|&id| rusqlite::types::Value::Integer(id))
                    .collect();
                pvec.push(rusqlite::types::Value::Text(leaf.to_string()));
                pvec.push(rusqlite::types::Value::Text(q_colon.clone()));
                pvec.push(rusqlite::types::Value::Text(leaf.to_string()));
                pvec.push(rusqlite::types::Value::Text(sym_query.clone()));
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(pvec), Self::row_to_symbol)?;
                for r in rows {
                    out.push(r?);
                }
            }
            return Ok(out);
        }

        // 2. Unqualified / `Type::method` / `mod::fn` query: indexed exact case-insensitive lookup first!
        let sym_colon = orig_sym_query.replace('.', "::");
        let leaf = sym_colon.rsplit_cc().next().unwrap_or(&sym_colon);
        // SQLite 3.55+ does not apply multi-index OR across COLLATE NOCASE indexes;
        // a covering-index UNION subquery guarantees O(log N) lookup on both indexes.
        let mut exact_stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.id IN (
                 SELECT id FROM symbols WHERE name COLLATE NOCASE IN (?1, ?3)
                 UNION
                 SELECT id FROM symbols WHERE qualified_name = ?2 COLLATE NOCASE
             )",
        )?;
        let mut exact: Vec<Symbol> = exact_stmt
            .query_map(params![orig_sym_query, sym_colon, leaf], Self::row_to_symbol)?
            .filter_map(|r| r.ok())
            .collect();
        if !exact.is_empty() {
            // Deduplicate by symbol ID
            let mut seen = std::collections::HashSet::new();
            exact.retain(|s| seen.insert(s.id));
            return Ok(exact);
        }

        // 3. Rare fallback (substring or canonical-ident match like `normalize_email` -> `normalizeEmail`)
        let mut sub_stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE instr(lower(s.name), ?1) > 0 OR instr(lower(s.qualified_name), ?1) > 0
             ORDER BY s.is_test ASC, s.exported DESC, f.path ASC, s.start_line ASC, s.id ASC
             LIMIT 250",
        )?;
        let sub: Vec<Symbol> = sub_stmt
            .query_map(params![sym_query], Self::row_to_symbol)?
            .filter_map(|r| r.ok())
            .collect();
        if !sub.is_empty() {
            return Ok(sub);
        }

        // Final fallback for underscore-stripped canonical identifiers (`canonical_ident`)
        let target_canon = crate::graph::canonical_ident(&sym_query.replace("::", "."));
        if target_canon.len() >= 4 {
            let mut all_ids_stmt = self
                .conn
                .prepare("SELECT id, name FROM symbols")?;
            let matched_ids: Vec<i64> = all_ids_stmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .filter_map(|r| r.ok())
                .filter(|(_, name)| crate::graph::canonical_ident(name) == target_canon)
                .map(|(id, _)| id)
                .collect();
            if !matched_ids.is_empty() {
                return self.symbols_by_ids(&matched_ids);
            }
        }
        Ok(Vec::new())
    }

    /// Load ONLY the minimal reachable SQLite subgraph required by `CodeGraph::compute_impact`
    /// for `query` (candidate tie-breaking + Hop 1..=max_depth+1 upstream + Hop 1..=3 forward +
    /// related signature types + indexed `calls_raw` unresolved diagnostics).
    /// Runs in ~10–50 ms even on 20k-file / 650k-edge monorepos with 100% parity with full-graph `impact`.
    pub fn load_impact_subgraph(
        &self,
        query: &str,
        max_depth: usize,
        direction: crate::model::ImpactDirection,
    ) -> Result<crate::graph::CodeGraph> {
        self.load_impact_subgraph_cached(query, max_depth, direction, None)
    }

    /// Cached variant of `load_impact_subgraph` used by `impact --stdin` batches to share a single
    /// in-memory `file_id -> FileRecord` table across all targets in the batch.
    pub fn load_impact_subgraph_cached(
        &self,
        query: &str,
        max_depth: usize,
        direction: crate::model::ImpactDirection,
        file_cache: Option<&HashMap<i64, FileRecord>>,
    ) -> Result<crate::graph::CodeGraph> {
        let options = crate::graph::ImpactOptions { direction, ..crate::graph::ImpactOptions::new(max_depth) };
        self.load_impact_subgraph_with(query, options, file_cache)
    }

    pub fn load_impact_subgraph_with(
        &self,
        query: &str,
        options: crate::graph::ImpactOptions,
        file_cache: Option<&HashMap<i64, FileRecord>>,
    ) -> Result<crate::graph::CodeGraph> {
        self.load_impact_subgraph_inner(query, options, file_cache, false)
    }

    pub(crate) fn load_diff_impact_subgraph(
        &self,
        query: &str,
        max_depth: usize,
        file_cache: Option<&HashMap<i64, FileRecord>>,
    ) -> Result<crate::graph::CodeGraph> {
        self.load_impact_subgraph_inner(query, crate::graph::ImpactOptions::new(max_depth), file_cache, true)
    }

    fn load_impact_subgraph_inner(
        &self,
        query: &str,
        options: crate::graph::ImpactOptions,
        file_cache: Option<&HashMap<i64, FileRecord>>,
        hydrate_file_test_of: bool,
    ) -> Result<crate::graph::CodeGraph> {
        use std::collections::HashSet;
        let direction = options.direction;

        let cand_syms = self.find_candidate_symbols_sql(query, file_cache)?;
        if cand_syms.is_empty() {
            return Ok(crate::graph::CodeGraph::build(Vec::new(), Vec::new(), Vec::new()));
        }

        let mut sym_map: HashMap<i64, Symbol> = HashMap::new();
        let mut file_map: HashMap<i64, FileRecord> = HashMap::new();
        let mut all_edges: Vec<GraphEdge> = Vec::new();
        let mut seen_edges: HashSet<(
            i64,
            i64,
            Option<i64>,
            Option<i64>,
            EdgeKind,
            Option<usize>,
            Cow<'static, str>,
        )> = HashSet::new();

        fn push_unique_edges(
            all_edges: &mut Vec<GraphEdge>,
            seen_edges: &mut HashSet<(
                i64,
                i64,
                Option<i64>,
                Option<i64>,
                EdgeKind,
                Option<usize>,
                Cow<'static, str>,
            )>,
            new_edges: Vec<GraphEdge>,
        ) {
            for e in new_edges {
                let key = (
                    e.src_file_id,
                    e.dst_file_id,
                    e.src_symbol_id,
                    e.dst_symbol_id,
                    e.kind,
                    e.line,
                    e.detail.clone(),
                );
                if seen_edges.insert(key) {
                    all_edges.push(e);
                }
            }
        }

        let hydrate_files = |store: &GraphStore,
                             file_map: &mut HashMap<i64, FileRecord>,
                             fids: &[i64]|
         -> Result<()> {
            if fids.is_empty() {
                return Ok(());
            }
            if let Some(fc) = file_cache {
                for &fid in fids {
                    if !file_map.contains_key(&fid) {
                        if let Some(f) = fc.get(&fid) {
                            file_map.insert(fid, f.clone());
                        }
                    }
                }
                return Ok(());
            }
            let mut missing: Vec<i64> = fids
                .iter()
                .copied()
                .filter(|fid| !file_map.contains_key(fid))
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            missing.sort_unstable();
            missing.dedup();
            for f in store.files_by_ids(&missing)? {
                file_map.insert(f.id, f);
            }
            Ok(())
        };

        let mut cand_sids: Vec<i64> = Vec::with_capacity(cand_syms.len());
        let mut cand_fids: Vec<i64> = Vec::new();
        let mut seen_cfids: HashSet<i64> = HashSet::new();
        for s in cand_syms {
            cand_sids.push(s.id);
            if seen_cfids.insert(s.file_id) {
                cand_fids.push(s.file_id);
            }
            sym_map.insert(s.id, s);
        }

        // Step A: Hydrate candidate incoming symbol edges first. Only load expensive `dst_file_id`
        // call edges when multiple candidate files tie on `prod_in_deg`!
        let cand_sym_in = self.edges_by_id_col("dst_symbol_id", &cand_sids, None)?;
        let already_loaded_dst_sids: HashSet<i64> = cand_sids.iter().copied().collect();
        push_unique_edges(&mut all_edges, &mut seen_edges, cand_sym_in);

        let mut need_fids: Vec<i64> = cand_fids.clone();
        let mut need_sids: Vec<i64> = Vec::new();
        for e in &all_edges {
            if !file_map.contains_key(&e.src_file_id) {
                need_fids.push(e.src_file_id);
            }
            if !file_map.contains_key(&e.dst_file_id) {
                need_fids.push(e.dst_file_id);
            }
            if let Some(sid) = e.src_symbol_id {
                if !sym_map.contains_key(&sid) {
                    need_sids.push(sid);
                }
            }
            if let Some(sid) = e.dst_symbol_id {
                if !sym_map.contains_key(&sid) {
                    need_sids.push(sid);
                }
            }
        }
        hydrate_files(self, &mut file_map, &need_fids)?;
        if !need_sids.is_empty() {
            need_sids.sort_unstable();
            need_sids.dedup();
            for s in self.symbols_by_ids_slim(&need_sids, file_cache)? {
                sym_map.insert(s.id, s);
            }
        }

        // Identify the exact winning target symbol using `CodeGraph::find_target_symbols` when multiple candidates exist.
        let mut loaded_target_file_in = false;
        let target = if cand_sids.len() == 1 {
            sym_map.get(&cand_sids[0]).cloned().unwrap()
        } else {
            let probe_graph = crate::graph::CodeGraph::build(
                file_map.values().cloned().collect(),
                sym_map.values().cloned().collect(),
                all_edges.clone(),
            );
            let ranked_targets = probe_graph.find_target_symbols(query);
            let Some(first_t) = ranked_targets.first().cloned() else {
                return Ok(probe_graph);
            };
            // Check whether any other candidate in a different file ties on `prod_in_deg` with `first_t`.
            let mut prod_deg: HashMap<i64, usize> = HashMap::new();
            for e in &all_edges {
                if let Some(dsid) = e.dst_symbol_id {
                    if already_loaded_dst_sids.contains(&dsid)
                        && matches!(
                            e.kind,
                            EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                        )
                    {
                        let src_is_test = e
                            .src_symbol_id
                            .and_then(|sid| sym_map.get(&sid))
                            .map(|s| s.is_test)
                            .unwrap_or(false)
                            || file_map
                                .get(&e.src_file_id)
                                .map(|f| f.is_test)
                                .unwrap_or(false);
                        if !src_is_test {
                            *prod_deg.entry(dsid).or_insert(0) += 1;
                        }
                    }
                }
            }
            let top_deg = prod_deg.get(&first_t.id).copied().unwrap_or(0);
            let mut tied_fids: Vec<i64> = cand_sids
                .iter()
                .filter(|sid| prod_deg.get(sid).copied().unwrap_or(0) == top_deg)
                .filter_map(|sid| sym_map.get(sid).map(|s| s.file_id))
                .collect();
            tied_fids.sort_unstable();
            tied_fids.dedup();
            if tied_fids.len() > 1 {
                let tie_file_in = self.edges_by_id_col(
                    "dst_file_id",
                    &tied_fids,
                    Some("0, 3, 4, 5, 6, 7"),
                )?;
                let tie_src_fids: Vec<i64> = tie_file_in.iter().map(|e| e.src_file_id).collect();
                hydrate_files(self, &mut file_map, &tie_src_fids)?;
                push_unique_edges(&mut all_edges, &mut seen_edges, tie_file_in);
                let tie_graph = crate::graph::CodeGraph::build(
                    file_map.values().cloned().collect(),
                    sym_map.values().cloned().collect(),
                    all_edges.clone(),
                );
                let reranked = tie_graph.find_target_symbols(query);
                let Some(t) = reranked.first().cloned() else {
                    return Ok(tie_graph);
                };
                if tied_fids.contains(&t.file_id) {
                    loaded_target_file_in = true;
                }
                t
            } else {
                first_t
            }
        };

        if !loaded_target_file_in {
            let target_file_in = self.edges_by_id_col(
                "dst_file_id",
                &[target.file_id],
                Some("3, 6, 7"),
            )?;
            let tf_src_fids: Vec<i64> = target_file_in.iter().map(|e| e.src_file_id).collect();
            hydrate_files(self, &mut file_map, &tf_src_fids)?;
            push_unique_edges(&mut all_edges, &mut seen_edges, target_file_in);
        }

        // A C# class is all its `partial` parts: a use of one is a use of the class.
        let parts = self.other_class_parts(&target)?;
        if !parts.is_empty() {
            let mut used = self.edges_by_id_col("dst_symbol_id", &parts, None)?;
            for e in &mut used {
                e.dst_symbol_id = Some(target.id);
                e.dst_file_id = target.file_id;
            }
            hydrate_files(self, &mut file_map, &used.iter().map(|e| e.src_file_id).collect::<Vec<_>>())?;
            let mut callers: Vec<i64> = used.iter().filter_map(|e| e.src_symbol_id).collect();
            callers.retain(|id| !sym_map.contains_key(id));
            callers.sort_unstable();
            callers.dedup();
            for s in self.symbols_by_ids_slim(&callers, file_cache)? {
                sym_map.insert(s.id, s);
            }
            push_unique_edges(&mut all_edges, &mut seen_edges, used);
        }

        let mut values = crate::graph::ValueLines::default();
        let to_target = all_edges.iter().filter(|e| e.dst_symbol_id == Some(target.id));
        self.load_values(to_target, &mut values, &mut sym_map, file_cache)?;

        // Step B: Expand ONLY `target`'s bounded multi-hop neighborhood in SQLite!
        let eff_depth = options.depth.clamp(1, 3);
        let mut visited_up: HashSet<i64> = HashSet::new();
        visited_up.insert(target.id);

        // Sort Hop 1 production callers using the EXACT same priority as `CodeGraph::compute_impact`
        // so we expand the exact top 24 Hop-1 callers instead of 256 arbitrary rowid-ordered ones!
        let edge_kind_priority = |k: EdgeKind| -> u8 {
            match k {
                EdgeKind::Calls => 0,
                EdgeKind::References => 1,
                EdgeKind::Inherits => 2,
                _ => 3,
            }
        };
        let mut hop1_ranked: Vec<(u8, i64, String, usize, String, i64)> = Vec::new();
        let mut hop1_dedup: HashSet<(i64, i64, usize)> = HashSet::new();
        for e in &all_edges {
            if e.dst_symbol_id == Some(target.id)
                && e.src_symbol_id != Some(target.id)
                && matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                )
            {
                if let Some(src_sid) = values.caller_of(e) {
                    let src_sym = sym_map.get(&src_sid);
                    if let Some(ss) = src_sym {
                        if ss.file_id == target.file_id
                            && crate::model::is_nested_sig(&ss.signature)
                            && ss.qualified_name.len() > target.qualified_name.len() + 2
                            && ss.qualified_name.starts_with(&target.qualified_name)
                            && ss.qualified_name.as_bytes()[target.qualified_name.len()..]
                                .starts_with(b"::")
                        {
                            continue;
                        }
                    }
                    let src_file = file_map.get(&e.src_file_id);
                    let is_t = src_sym.map(|s| s.is_test).unwrap_or(false)
                        || src_file.map(|f| f.is_test).unwrap_or(false);
                    if is_t {
                        continue;
                    }
                    let line = e
                        .line
                        .or_else(|| src_sym.map(|s| s.start_line))
                        .unwrap_or(1);
                    if !hop1_dedup.insert((src_sid, e.src_file_id, line)) {
                        continue;
                    }
                    let fpath = src_file.map(|f| f.path.clone()).unwrap_or_default();
                    let qname = src_sym
                        .map(|s| s.qualified_name.clone())
                        .unwrap_or_default();
                    let neg_w = -((e.weight * 1_000_000.0) as i64);
                    hop1_ranked.push((
                        edge_kind_priority(e.kind),
                        neg_w,
                        fpath,
                        line,
                        qname,
                        src_sid,
                    ));
                }
            }
        }
        hop1_ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
                .then_with(|| a.4.cmp(&b.4))
        });
        let mut frontier: Vec<i64> = Vec::with_capacity(24);
        let mut seen_file_ids: HashSet<i64> = HashSet::new();
        seen_file_ids.insert(target.file_id);
        let (first, more) = crate::graph::followed_calls(hop1_ranked, |_| true, |call| call.2.clone());
        // Those that come after all of the first ones.
        let mut later: HashSet<i64> = HashSet::new();
        let first_count = first.len();
        for (at, (_, _, _, _, _, src_sid)) in first.into_iter().chain(more).enumerate() {
            if visited_up.insert(src_sid) {
                if at < first_count {
                    if let Some(s) = sym_map.get(&src_sid) {
                        seen_file_ids.insert(s.file_id);
                    }
                } else {
                    later.insert(src_sid);
                }
                frontier.push(src_sid);
            }
        }

        // The files that import a constant among the callers.
        if eff_depth >= 2 {
            let constants: Vec<i64> =
                frontier.iter().copied().filter(|id| sym_map.get(id).is_some_and(|s| s.kind.has_value())).collect();
            let imports = EdgeKind::Imports.as_code().to_string();
            let users = self.edges_by_id_col("dst_symbol_id", &constants, Some(&imports))?;
            push_unique_edges(&mut all_edges, &mut seen_edges, users);
        }

        // Upstream BFS for Hop 2..=eff_depth and Deeper frontier (Hop eff_depth + 1)
        let up_kinds = "0, 4, 5";
        let deeper_kinds = "0, 4";
        for hop in 2..=(eff_depth + 1) {
            if frontier.is_empty() {
                break;
            }
            let kf = if hop == eff_depth + 1 {
                deeper_kinds
            } else {
                up_kinds
            };
            let mut hop_edges = self.edges_by_id_col("dst_symbol_id", &frontier, Some(kf))?;
            // Those of the functions that give the callers in an object (`links_to`).
            let makers: Vec<i64> = hop_edges.iter().filter(|e| e.detail == crate::graph::OBJECT_ENTRY).filter_map(|e| e.src_symbol_id).collect();
            hop_edges.extend(self.edges_by_id_col("dst_symbol_id", &makers, Some(kf))?);
            self.load_values(hop_edges.iter(), &mut values, &mut sym_map, file_cache)?;
            let mut missing_sids: Vec<i64> = Vec::new();
            let mut missing_fids: Vec<i64> = Vec::new();
            for e in &hop_edges {
                if !file_map.contains_key(&e.src_file_id) {
                    missing_fids.push(e.src_file_id);
                }
                if let Some(sid) = e.src_symbol_id {
                    if !sym_map.contains_key(&sid) {
                        missing_sids.push(sid);
                    }
                }
            }
            hydrate_files(self, &mut file_map, &missing_fids)?;
            if !missing_sids.is_empty() {
                missing_sids.sort_unstable();
                missing_sids.dedup();
                for s in self.symbols_by_ids_slim(&missing_sids, file_cache)? {
                    sym_map.insert(s.id, s);
                }
            }
            // Rank next-hop candidates preferring higher weight, then new files and closer directory
            // prefix to `target` before alphabetical path, matching `compute_impact` diversification.
            let mut best_by_sid: crate::model::FastMap<
                i64,
                (i64, bool, std::cmp::Reverse<usize>, String, usize, String, i64),
            > = crate::model::FastMap::default();
            for e in &hop_edges {
                if let Some(src_sid) = values.caller_of(e) {
                    if visited_up.contains(&src_sid) {
                        continue;
                    }
                    let src_sym = sym_map.get(&src_sid);
                    let is_t = src_sym.map(|s| s.is_test).unwrap_or(false)
                        || file_map.get(&e.src_file_id).map(|f| f.is_test).unwrap_or(false);
                    if is_t {
                        continue;
                    }
                    let fpath = file_map
                        .get(&e.src_file_id)
                        .map(|f| f.path.clone())
                        .unwrap_or_default();
                    let qname = src_sym
                        .map(|s| s.qualified_name.clone())
                        .unwrap_or_default();
                    let line = e.line.unwrap_or(1);
                    let is_later = e.dst_symbol_id.is_some_and(|id| later.contains(&id));
                    let neg_w = -((e.weight * 1_000_000.0) as i64) + if is_later { 10_000_000 } else { 0 };
                    let seen_f = seen_file_ids.contains(&e.src_file_id);
                    let prox = std::cmp::Reverse(crate::graph::shared_dir_prefix_depth(
                        &fpath,
                        &target.file_path,
                    ));
                    let key = (neg_w, seen_f, prox, fpath, line, qname, e.src_file_id);
                    match best_by_sid.entry(src_sid) {
                        std::collections::hash_map::Entry::Vacant(v) => {
                            v.insert(key);
                        }
                        std::collections::hash_map::Entry::Occupied(mut o) => {
                            if (key.0, key.1, key.2, &key.3, key.4, &key.5)
                                < (o.get().0, o.get().1, o.get().2, &o.get().3, o.get().4, &o.get().5)
                            {
                                o.insert(key);
                            }
                        }
                    }
                }
            }
            let mut next_ranked: Vec<(
                i64,
                bool,
                std::cmp::Reverse<usize>,
                String,
                usize,
                String,
                i64,
                i64,
            )> = best_by_sid
                .into_iter()
                .map(|(sid, (neg_w, seen_f, prox, fpath, line, qname, fid))| {
                    (neg_w, seen_f, prox, fpath, line, qname, fid, sid)
                })
                .collect();
            next_ranked.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.3.cmp(&b.3))
                    .then_with(|| a.4.cmp(&b.4))
                    .then_with(|| a.5.cmp(&b.5))
            });
            let next_cap = if hop == eff_depth { 32 } else { 48 };
            let mut next_sids: Vec<i64> = Vec::with_capacity(next_ranked.len().min(next_cap));
            let mut deferred_sids: Vec<(i64, i64)> = Vec::new();
            let mut picked_files_here: HashSet<i64> = HashSet::new();
            for (_, _, _, _, _, _, fid, sid) in next_ranked {
                if next_sids.len() < next_cap && picked_files_here.insert(fid) {
                    if visited_up.insert(sid) {
                        seen_file_ids.insert(fid);
                        next_sids.push(sid);
                    }
                } else {
                    deferred_sids.push((fid, sid));
                }
            }
            for (fid, sid) in deferred_sids {
                if next_sids.len() >= next_cap {
                    break;
                }
                if visited_up.insert(sid) {
                    seen_file_ids.insert(fid);
                    next_sids.push(sid);
                }
            }
            push_unique_edges(&mut all_edges, &mut seen_edges, hop_edges);
            frontier = next_sids;
        }

        // Forward BFS (Hop 1..=eff_depth) for `forward_deps` and `forward_chains`
        let language = file_map.get(&target.file_id).map_or(Language::Unknown, |f| f.language);
        let (constructors, own_calls) = if direction != crate::model::ImpactDirection::Callers || language == Language::Swift {
            self.own_code(&target, &self.symbols_by_ids_slim(&parts, file_cache)?, language)?
        } else {
            Default::default()
        };
        let mut fwd_frontier: Vec<i64> = std::iter::once(target.id).chain(constructors.iter().copied()).collect();
        let mut visited_fwd: HashSet<i64> = fwd_frontier.iter().copied().collect();
        for hop in 1..=eff_depth {
            if fwd_frontier.is_empty() {
                break;
            }
            let fwd_edges = self.edges_by_id_col("src_symbol_id", &fwd_frontier, Some(up_kinds))?;
            let mut next_fwd: Vec<i64> = Vec::new();
            for e in fwd_edges.iter().chain(own_calls.iter().filter(|_| hop == 1)) {
                if let Some(dst_sid) = e.dst_symbol_id {
                    if visited_fwd.insert(dst_sid) {
                        next_fwd.push(dst_sid);
                    }
                }
            }
            push_unique_edges(&mut all_edges, &mut seen_edges, fwd_edges);
            fwd_frontier = next_fwd;
        }

        // The callers of a Kotlin `expect` count for its `actual`.
        if file_map.get(&target.file_id).is_some_and(|f| f.language == Language::Kotlin) {
            let inherits = EdgeKind::Inherits.as_code().to_string();
            let declared = self.edges_by_id_col("src_symbol_id", &[target.id], Some(&inherits))?;
            let expects: Vec<i64> =
                declared.iter().filter(|e| e.detail == "kt_actual").filter_map(|e| e.dst_symbol_id).collect();
            if !expects.is_empty() {
                let callers = self.edges_by_id_col("dst_symbol_id", &expects, Some(up_kinds))?;
                self.load_values(callers.iter(), &mut values, &mut sym_map, file_cache)?;
                push_unique_edges(&mut all_edges, &mut seen_edges, declared);
                push_unique_edges(&mut all_edges, &mut seen_edges, callers);
            }
        }

        // Outgoing file `Imports` from `target.file_id` + related signature types (`find_related_types`)
        push_unique_edges(
            &mut all_edges,
            &mut seen_edges,
            self.edges_by_id_col("src_file_id", &[target.file_id], Some("3"))?,
        );
        let mut sig_type_names: Vec<String> = Vec::new();
        let mut seen_tnames: HashSet<String> = HashSet::new();
        for tok in target
            .signature
            .split(|c: char| !c.is_alphanumeric() && c != '_')
        {
            if tok.len() >= 3
                && tok
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                && tok != target.name
                && seen_tnames.insert(tok.to_string())
            {
                sig_type_names.push(tok.to_string());
            }
        }
        if !sig_type_names.is_empty() {
            for s in self.symbols_by_names_for_types(&sig_type_names)? {
                sym_map.insert(s.id, s);
            }
        }

        let mut test_file_first_sym_fids: Vec<i64> = Vec::new();
        for e in &all_edges {
            if hydrate_file_test_of {
                let is_file_test_of = e.kind == EdgeKind::TestOf
                    && (e.dst_file_id == target.file_id || e.dst_symbol_id == Some(target.id));
                let is_sym_test_no_src = e.dst_symbol_id == Some(target.id)
                    && e.src_symbol_id.is_none()
                    && file_map
                        .get(&e.src_file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false);
                if is_file_test_of || is_sym_test_no_src {
                    test_file_first_sym_fids.push(e.src_file_id);
                }
            } else if e.dst_symbol_id == Some(target.id)
                && (e.kind == EdgeKind::TestOf
                    || file_map
                        .get(&e.src_file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false))
                && e.src_symbol_id.is_none()
            {
                test_file_first_sym_fids.push(e.src_file_id);
            }
        }
        if !test_file_first_sym_fids.is_empty() {
            test_file_first_sym_fids.sort_unstable();
            test_file_first_sym_fids.dedup();
            let k = if hydrate_file_test_of { 2 } else { 1 };
            for s in self.first_k_symbols_per_file(&test_file_first_sym_fids, k)? {
                sym_map.insert(s.id, s);
            }
        }

        // The calls of the target's names that no link explains.
        let mut raw_calls: Vec<RawCall> = Vec::new();
        let target_lang = file_map.get(&target.file_id).map(|f| f.language);
        if let Some(lang) = target_lang.filter(|_| direction != crate::model::ImpactDirection::Callees) {
            raw_calls = self.raw_calls_for_callees(&crate::open_calls::callee_names(&target, lang))?;
            if target.signature.starts_with("@nested ") {
                raw_calls.retain(|c| c.file_id == target.file_id);
            }
            if crate::open_calls::is_python_call(&target, lang) {
                let importing = all_edges.iter().filter(|e| e.dst_file_id == target.file_id && e.kind == EdgeKind::Imports);
                let mut files: Vec<i64> = importing.map(|e| e.src_file_id).chain([target.file_id]).collect();
                files.sort_unstable();
                files.dedup();
                raw_calls.extend(self.raw_calls_for_files(&files)?);
            }
            raw_calls.retain(|c| !matches!(c.result, CallResult::Linked | CallResult::Reference));
        }

        // Final hydration of all referenced file IDs and symbol IDs (including `raw_calls` files!)
        let mut final_missing_fids: Vec<i64> = Vec::new();
        let mut final_missing_sids: Vec<i64> = constructors.clone();
        for e in all_edges.iter().chain(&own_calls) {
            if !file_map.contains_key(&e.src_file_id) {
                final_missing_fids.push(e.src_file_id);
            }
            if !file_map.contains_key(&e.dst_file_id) {
                final_missing_fids.push(e.dst_file_id);
            }
            if let Some(sid) = e.src_symbol_id {
                if !sym_map.contains_key(&sid) {
                    final_missing_sids.push(sid);
                }
            }
            if let Some(sid) = e.dst_symbol_id {
                if !sym_map.contains_key(&sid) {
                    final_missing_sids.push(sid);
                }
            }
        }
        for s in sym_map.values() {
            if !file_map.contains_key(&s.file_id) {
                final_missing_fids.push(s.file_id);
            }
        }
        for call in &raw_calls {
            if !file_map.contains_key(&call.file_id) {
                final_missing_fids.push(call.file_id);
            }
        }
        hydrate_files(self, &mut file_map, &final_missing_fids)?;
        if !final_missing_sids.is_empty() {
            final_missing_sids.sort_unstable();
            final_missing_sids.dedup();
            for s in self.symbols_by_ids_slim(&final_missing_sids, file_cache)? {
                sym_map.insert(s.id, s);
            }
        }

        let module_files = match target_lang {
            Some(Language::Swift) => self.swift_module_files(&target, &raw_calls, &file_map)?,
            _ => Default::default(),
        };
        let any_receiver = match target_lang {
            Some(lang) if !raw_calls.is_empty() => self.any_receiver(&target, lang)?,
            _ => false,
        };
        let skipped_callers = match file_map.get(&target.file_id) {
            Some(f) if direction != crate::model::ImpactDirection::Callees => {
                // A constructor is called by its type's name.
                let owner =
                    target.qualified_name.rsplit_cc().nth(1).filter(|_| is_constructor_name(&target.name));
                let names: Vec<&str> = std::iter::once(target.name.as_str()).chain(owner).collect();
                self.skipped_files_calling(&names, f.language)?
            }
            _ => Vec::new(),
        };
        let files: Vec<FileRecord> = file_map.into_values().collect();
        let symbols: Vec<Symbol> = sym_map.into_values().collect();
        Ok(crate::graph::CodeGraph::build(files, symbols, all_edges)
            .with_raw_calls(raw_calls)
            .with_skipped_callers(skipped_callers)
            .with_module_files(module_files)
            .with_any_receiver(any_receiver)
            .with_values(values)
            .with_own_code(constructors, own_calls))
    }

    /// Finds the constants that edges without a caller are in the value of.
    fn load_values<'e>(
        &self,
        edges: impl Iterator<Item = &'e GraphEdge>,
        values: &mut crate::graph::ValueLines,
        sym_map: &mut HashMap<i64, Symbol>,
        file_cache: Option<&HashMap<i64, FileRecord>>,
    ) -> Result<()> {
        let mut by_file: HashMap<i64, Vec<usize>> = HashMap::new();
        for e in edges.filter(|e| e.may_be_in_value()) {
            by_file.entry(e.src_file_id).or_default().extend(e.line);
        }
        let mut found: Vec<i64> = Vec::new();
        let mut stmt = self.conn.prepare("SELECT id, kind, start_line, end_line FROM symbols WHERE file_id = ?1")?;
        for (file, lines) in by_file {
            let rows = stmt.query_map([file], |r| {
                let kind = SymbolKind::from_str(r.get_ref(1)?.as_str()?);
                Ok((r.get(0)?, kind, r.get::<_, i64>(2)? as usize, r.get::<_, i64>(3)? as usize))
            })?;
            let symbols: Vec<(i64, SymbolKind, usize, usize)> = rows.collect::<rusqlite::Result<_>>()?;
            for line in lines {
                if let Some(value) = crate::graph::value_at(symbols.iter().copied(), line) {
                    values.0.insert((file, line), value);
                    found.push(value);
                }
            }
        }
        found.retain(|id| !sym_map.contains_key(id));
        found.sort_unstable();
        found.dedup();
        for s in self.symbols_by_ids_slim(&found, file_cache)? {
            sym_map.insert(s.id, s);
        }
        Ok(())
    }

    /// See `OpenCalls::any_receiver`.
    fn any_receiver(&self, target: &Symbol, lang: Language) -> Result<bool> {
        let file_syms = self.symbols_for_file_ids(&[target.file_id])?;
        Ok(crate::open_calls::any_receiver(target, lang, file_syms.iter(), |short| {
            self.symbols_by_names_for_types(&[short.to_string()])
                .map(|v| v.iter().any(|s| s.name == short))
                .unwrap_or(true)
        }))
    }

    /// The files of `raw_calls` that see `target` through its Swift module: those of the module
    /// and those that import it.
    fn swift_module_files(
        &self,
        target: &Symbol,
        raw_calls: &[RawCall],
        file_map: &HashMap<i64, FileRecord>,
    ) -> Result<std::collections::HashSet<i64>> {
        let mut out = std::collections::HashSet::new();
        let Some(target_file) = file_map.get(&target.file_id) else {
            return Ok(out);
        };
        let (root, _, module) = crate::resolver::swift_target(&target_file.path);
        if module.is_empty() {
            return Ok(out);
        }
        let callers: std::collections::HashSet<i64> = raw_calls.iter().map(|c| c.file_id).collect();
        for fid in &callers {
            if let Some(f) = file_map.get(fid) {
                let (r, _, m) = crate::resolver::swift_target(&f.path);
                if r == root && m == module {
                    out.insert(*fid);
                }
            }
        }
        let mut stmt = self.conn.prepare("SELECT file_id FROM imports WHERE raw_module = ?1")?;
        for fid in stmt.query_map([module], |r| r.get::<_, i64>(0))? {
            out.extend(Some(fid?).filter(|fid| callers.contains(fid)));
        }
        Ok(out)
    }

    // =========================================================================
    // SQLite-Native Fast Paths for `cycles`, `dead`, and `stats` (Tier 1a)
    // =========================================================================

    /// Load ONLY non-test files and deduplicated high-confidence cross-file structural edges
    /// for `ripgraph cycles` (0 symbols loaded, ~10–20 MB RAM instead of full-graph load).
    pub fn load_cycles_graph(&self) -> Result<crate::graph::CodeGraph> {
        // Pre-classify detail prefixes once over the small dictionary table (1 byte/id, no per-edge LIKE).
        const CYCLE_CLASSES: [&str; 7] = [
            "",
            "mod_decl:",
            "reexport:",
            "lazy_import:",
            "barrel_resolved:",
            "type_checking:",
            "type_only:",
        ];
        // Scan and deduplicate edges first so `detail_classes`, `seen_cycles`, and SQLite cursor
        // state are all freed before loading `files` and building `CodeGraph`.
        let edges = {
            let detail_classes: Vec<u8> = {
                let max_id: i64 = self.conn.query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM edge_details",
                    [],
                    |r| r.get(0),
                )?;
                let mut v = vec![0u8; (max_id as usize) + 1];
                let mut dstmt = self.conn.prepare("SELECT id, text FROM edge_details")?;
                let mut drows = dstmt.query([])?;
                while let Some(r) = drows.next()? {
                    let id = r.get::<_, i64>(0)? as usize;
                    let txt = r.get_ref(1)?.as_str()?;
                    let cls = if txt.starts_with("mod_decl:") {
                        1
                    } else if txt.starts_with("reexport:") {
                        2
                    } else if txt.starts_with("lazy_import:") {
                        3
                    } else if txt.starts_with("barrel_resolved:") {
                        4
                    } else if txt.starts_with("type_checking:") {
                        5
                    } else if txt.starts_with("type_only:") {
                        6
                    } else {
                        0
                    };
                    if id < v.len() {
                        v[id] = cls;
                    }
                }
                v
            };
            let mut stmt = self.conn.prepare(
                "SELECT e.src_file_id, e.dst_file_id, e.kind, e.detail_id
                 FROM edges e
                 JOIN files sf ON sf.id = e.src_file_id
                 JOIN files df ON df.id = e.dst_file_id
                 WHERE e.src_file_id != e.dst_file_id
                   AND e.weight >= 0.80
                   AND e.kind IN (0, 3, 4, 5)
                   AND sf.is_test = 0 AND df.is_test = 0
                   AND (
                       sf.language NOT IN ('python', 'typescript', 'tsx', 'javascript')
                       OR e.kind = 3
                   )",
            )?;
            let mut seen_cycles: crate::model::FastSet<(i32, i32, u8, u8)> =
                crate::model::FastSet::default();
            let mut edges = Vec::new();
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let src_fid: i64 = r.get(0)?;
                let dst_fid: i64 = r.get(1)?;
                let kind_code: i64 = r.get(2)?;
                let did = r.get::<_, i64>(3)? as usize;
                let cls_id = detail_classes.get(did).copied().unwrap_or(0);
                if seen_cycles.insert((src_fid as i32, dst_fid as i32, kind_code as u8, cls_id)) {
                    edges.push(GraphEdge {
                        src_file_id: src_fid,
                        dst_file_id: dst_fid,
                        src_symbol_id: None,
                        dst_symbol_id: None,
                        kind: EdgeKind::from_code(kind_code),
                        weight: 1.0,
                        line: None,
                        detail: Cow::Borrowed(CYCLE_CLASSES[cls_id as usize]),
                    });
                }
            }
            edges
        };
        let files = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, path, language FROM files WHERE is_test = 0")?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let lang_s = r.get_ref(2)?.as_str()?;
                out.push(FileRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    language: Language::from_str(lang_s),
                    hash: String::new(),
                    mtime: 0,
                    line_count: 0,
                    is_test: false,
                    is_module: false,
                });
            }
            out
        };
        Ok(crate::graph::CodeGraph::build(files, Vec::new(), edges))
    }

    /// Q1: Execute `ripgraph find` directly against `symbols` + `files` + `symbol_caller_stats`
    /// without scanning `edges` or building `CodeGraph`.
    pub(crate) fn find_symbols_with_caller_stats(
        &self,
        filter: &crate::graph::FindFilter<'_>,
    ) -> Result<Vec<crate::graph::FindResultItem>> {
        let escape_like = |s: &str| -> String {
            let mut out = String::with_capacity(s.len());
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '%' => out.push_str("\\%"),
                    '_' => out.push_str("\\_"),
                    _ => out.push(ch),
                }
            }
            out
        };

        let pref_l = filter
            .path_prefix
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let name_l = filter
            .name_contains
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let prod_expr = "(COALESCE(cs.prod_direct, 0) + CASE WHEN s.kind IN ('class','interface','struct','trait','enum','type','const') THEN COALESCE(cs.prod_import, 0) ELSE 0 END)";
        let test_expr = "(COALESCE(cs.test_direct, 0) + CASE WHEN s.kind IN ('class','interface','struct','trait','enum','type','const') THEN COALESCE(cs.test_import, 0) ELSE 0 END)";

        let callers = if filter.include_tests { "prod_callers + test_callers" } else { "prod_callers" };
        let sure_expr = match filter.include_tests {
            true => format!("{prod_expr} + {test_expr} - COALESCE(cs.prod_weak + cs.test_weak, 0)"),
            false => format!("{prod_expr} - COALESCE(cs.prod_weak, 0)"),
        };
        let subclasses = if filter.include_tests { "COALESCE(cs.prod_subclasses + cs.test_subclasses, 0)" } else { "COALESCE(cs.prod_subclasses, 0)" };

        let mut sql = format!(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind,
                    s.start_line, s.end_line, s.signature, s.exported, s.is_test,
                    {prod_expr} AS prod_callers, {test_expr} AS test_callers, {sure_expr} AS sure_callers,
                    {subclasses} AS subclasses
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             LEFT JOIN symbol_caller_stats cs ON cs.symbol_id = s.id
             WHERE 1=1"
        );
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(kf) = filter.kind {
            sql.push_str(" AND s.kind = ?");
            bind_vals.push(rusqlite::types::Value::Text(kf.as_str().to_string()));
        }
        if filter.exported_only {
            sql.push_str(" AND s.exported = 1");
        }
        if !filter.include_tests {
            sql.push_str(" AND s.is_test = 0 AND f.is_test = 0");
        }
        if let Some(ref pl) = pref_l {
            sql.push_str(" AND lower(f.path) LIKE ? ESCAPE '\\'");
            bind_vals.push(rusqlite::types::Value::Text(format!(
                "%{}%",
                escape_like(pl)
            )));
        }
        if let Some(ref nl) = name_l {
            let pat = format!("%{}%", escape_like(nl));
            sql.push_str(
                " AND (lower(s.name) LIKE ? ESCAPE '\\' OR lower(s.qualified_name) LIKE ? ESCAPE '\\')",
            );
            bind_vals.push(rusqlite::types::Value::Text(pat.clone()));
            bind_vals.push(rusqlite::types::Value::Text(pat));
        } else {
            sql.push_str(" AND s.signature NOT GLOB '@nested *'");
            // A function that another one returns can be called everywhere. That nothing calls it says little.
            if filter.unused_only || filter.max_callers.is_some() {
                sql.push_str(" AND s.signature NOT GLOB '@escaping *'");
            }
        }
        if filter.unused_only {
            sql.push_str(&format!(" AND {prod_expr} = 0"));
        }
        if let Some(min_c) = filter.min_callers {
            sql.push_str(&format!(" AND {prod_expr} >= ?"));
            bind_vals.push(rusqlite::types::Value::Integer(min_c as i64));
        }
        if let Some(max_c) = filter.max_callers {
            sql.push_str(&format!(" AND {prod_expr} <= ?"));
            bind_vals.push(rusqlite::types::Value::Integer(max_c as i64));
        }
        let each = crate::graph::SUBCLASSES_PER_CALL;
        sql.push_str(&format!(" ORDER BY ({sure_expr}) * {each} - {subclasses} * ({each} - 1) DESC, {callers} DESC, f.path ASC, s.start_line ASC, s.qualified_name ASC, s.id ASC"));
        if filter.limit > 0 && name_l.is_none() {
            sql.push_str(" LIMIT ?");
            bind_vals.push(rusqlite::types::Value::Integer(filter.limit as i64));
        }

        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(bind_vals))?;
        let mut items = Vec::new();
        while let Some(r) = rows.next()? {
            let kind = SymbolKind::from_str(r.get_ref(5)?.as_str()?);
            items.push(crate::graph::FindResultItem {
                symbol: Symbol {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    file_path: r.get(2)?,
                    name: r.get(3)?,
                    qualified_name: r.get(4)?,
                    kind,
                    start_line: r.get::<_, i64>(6)? as usize,
                    end_line: r.get::<_, i64>(7)? as usize,
                    signature: r.get(8)?,
                    doc: String::new(),
                    exported: r.get::<_, i64>(9)? != 0,
                    is_test: r.get::<_, i64>(10)? != 0,
                },
                prod_callers: r.get::<_, i64>(11)? as usize,
                prod_calls: 0,
                test_callers: r.get::<_, i64>(12)? as usize,
                sure_callers: r.get::<_, i64>(13)? as usize,
                subclasses: r.get::<_, i64>(14)? as usize,
            });
        }
        if let Some(ref nl) = name_l {
            let name_orig = filter.name_contains.map(|s| s.trim()).unwrap_or(nl.as_str());
            items.sort_by(|a, b| {
                crate::graph::find_name_sort_key(&a.symbol, nl, name_orig)
                    .cmp(&crate::graph::find_name_sort_key(&b.symbol, nl, name_orig))
                    .then_with(|| a.order(filter.include_tests).cmp(&b.order(filter.include_tests)))
                    .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
                    .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
                    .then_with(|| a.symbol.qualified_name.cmp(&b.symbol.qualified_name))
                    .then_with(|| a.symbol.id.cmp(&b.symbol.id))
            });
            if filter.limit > 0 {
                items.truncate(filter.limit);
            }
        }
        let ids: Vec<i64> = items.iter().map(|i| i.symbol.id).collect();
        let calls = readagg::prod_calls(&self.conn, &ids)?;
        for item in &mut items {
            item.prod_calls = calls.get(&item.symbol.id).copied().unwrap_or(0);
        }
        Ok(items)
    }

    /// Lightweight per-file `(total_symbol_count, exported_non_test_qnames)` map for `arch` and `report`
    /// without allocating full `Symbol` structs.
    pub(crate) fn file_symbol_summary_for_arch(
        &self,
        skip_headings: bool,
        names: ExportedNames,
    ) -> Result<crate::model::FastMap<i64, (usize, Vec<String>)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, qualified_name, kind, exported, is_test FROM symbols ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut out: crate::model::FastMap<i64, (usize, Vec<String>)> =
            crate::model::FastMap::default();
        while let Some(r) = rows.next()? {
            let fid: i64 = r.get(0)?;
            let entry = out.entry(fid).or_default();
            entry.0 += 1;
            let exported = r.get::<_, i64>(3)? != 0;
            let is_test = r.get::<_, i64>(4)? != 0;
            if exported && !is_test {
                if skip_headings && r.get_ref(2)?.as_str()? == "heading" {
                    continue;
                }
                match names {
                    ExportedNames::FirstN(n) => {
                        if entry.1.len() < n {
                            entry.1.push(r.get(1)?);
                        }
                    }
                    ExportedNames::SmallestDistinct(n) => {
                        let q = r.get_ref(1)?.as_str()?;
                        if let Err(i) = entry.1.binary_search_by(|x| x.as_str().cmp(q)) {
                            if i < n {
                                entry.1.insert(i, q.to_string());
                                entry.1.truncate(n);
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// Slim non-test files load `(id, path, language)` for Q2 `cycles` (omits SHA256 hashes & test files).
    pub(crate) fn load_non_test_files_for_cycles(&self) -> Result<Vec<FileRecord>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path, language FROM files WHERE is_test = 0")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let lang_s = r.get_ref(2)?.as_str()?;
            out.push(FileRecord {
                id: r.get(0)?,
                path: r.get(1)?,
                language: Language::from_str(lang_s),
                hash: String::new(),
                mtime: 0,
                line_count: 0,
                is_test: false,
                is_module: false,
            });
        }
        Ok(out)
    }

    /// The calls between functions by their places, with all functions that each one may be for.
    pub(crate) fn calls_between_functions(&self, include_tests: bool) -> Result<Vec<FunctionCall>> {
        let mut functions: FastMap<i64, (SymbolKind, bool)> = FastMap::default();
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.kind, f.language FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.kind IN ('function', 'method') AND (?1 OR NOT s.is_test AND NOT f.is_test)",
        )?;
        let mut rows = stmt.query([include_tests])?;
        while let Some(r) = rows.next()? {
            let has_overloads = !matches!(Language::from_str(r.get_ref(2)?.as_str()?), Language::C | Language::Go);
            functions.insert(r.get(0)?, (SymbolKind::from_str(r.get_ref(1)?.as_str()?), has_overloads));
        }
        let details: FastMap<i64, String> =
            self.conn.prepare("SELECT id, text FROM edge_details")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut stmt = self.conn.prepare("SELECT src_symbol_id, dst_symbol_id, line, weight, detail_id FROM edges WHERE kind = ?1")?;
        let mut rows = stmt.query([EdgeKind::Calls.as_code()])?;
        let mut calls = Vec::new();
        while let Some(r) = rows.next()? {
            let (Some(from), Some(to)) = (r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?) else { continue };
            let Some(&(kind, has_overloads)) = functions.get(&to).filter(|_| functions.contains_key(&from)) else { continue };
            let detail = details.get(&r.get(4)?).map_or("", |d| d.as_str());
            let sure = crate::graph::is_sure_call(detail, r.get(3)?, kind);
            // Of the guesses, only an overload can be what a sure call means.
            if sure || detail == "overload_ambiguous" {
                calls.push(FunctionCall { from, line: r.get::<_, Option<i64>>(2)?.unwrap_or(0) as usize, to, sure, has_overloads });
            }
        }
        calls.sort_unstable_by_key(|call| (call.from, call.line, call.to));
        Ok(calls)
    }

    /// Entrypoint lines for `report` without loading all symbols.
    pub(crate) fn entrypoints_for_report(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT f.path, s.qualified_name, s.start_line, s.end_line
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             WHERE s.is_test = 0 AND s.name COLLATE NOCASE IN ('main', 'run', 'serve') AND s.name IN ('main', 'run', 'serve')",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let path = r.get_ref(0)?.as_str()?;
            let qn = r.get_ref(1)?.as_str()?;
            let sl: i64 = r.get(2)?;
            let el: i64 = r.get(3)?;
            out.push(format!("`{}:{}` (L{}-{})", path, qn, sl, el));
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Where the symbols with one of the names are, also those that only differ in case.
    pub(crate) fn definitions_of(&self, names: &[&str]) -> Result<Vec<crate::mentions::Definition>> {
        let mut found = Vec::new();
        for names in names.chunks(500) {
            let marks = vec!["?"; names.len()].join(",");
            let sql = format!("SELECT name, file_id, start_line, end_line FROM symbols WHERE name COLLATE NOCASE IN ({marks})");
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(names))?;
            while let Some(r) = rows.next()? {
                let (first_line, last_line) = (r.get::<_, i64>(2)? as usize, r.get::<_, i64>(3)? as usize);
                found.push(crate::mentions::Definition { name: r.get(0)?, file_id: r.get(1)?, first_line, last_line });
            }
        }
        Ok(found)
    }

    /// Whether a class is used without its name: the program starts in it, or it is a C# `static class` and something
    /// calls a member, as calls of extension methods don't name the class.
    pub(crate) fn is_used_by_member(&self, class: &Symbol, language: Language) -> Result<bool> {
        if class.kind != SymbolKind::Class {
            return Ok(false);
        }
        let may_hold_extensions = language == Language::CSharp && class.signature.contains("static ");
        let mut stmt = self.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM symbols m LEFT JOIN symbol_caller_stats cs ON cs.symbol_id = m.id
             WHERE m.file_id = ?1 AND m.start_line >= ?2 AND m.end_line <= ?3 AND m.kind = 'method'
               AND (m.name IN ('main', 'Main') OR ?4 AND cs.prod_direct + cs.test_direct > 0))",
        )?;
        let lines = (class.start_line as i64, class.end_line as i64);
        Ok(stmt.query_row(params![class.file_id, lines.0, lines.1, may_hold_extensions], |r| r.get(0))?)
    }

    /// Q1-backed `dead` analyzer: reads precomputed `symbol_caller_stats` instead of scanning `edges`,
    /// collapses 6 symbol table scans into 1, and decodes each candidate `file_calls.blob` once.
    pub fn compute_dead_code_sql(
        &self,
        path_prefix: Option<&str>,
        include_exported: bool,
        kind_filter: Option<SymbolKind>,
    ) -> Result<(
        crate::graph::DeadCodeReport,
        HashMap<i64, FileRecord>,
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
    )> {
        let exported = if include_exported { ExportedCode::All } else { ExportedCode::None };
        self.compute_dead_code_sql_inner(path_prefix, exported, kind_filter, false)
    }

    /// Q1-backed `dead` summary for `run_report` matching `CodeGraph::find_dead_symbols(None, false, None)`
    /// byte-for-byte without loading `all_edges()` or building `CodeGraph`.
    pub(crate) fn compute_dead_code_for_report(&self) -> Result<crate::graph::DeadCodeReport> {
        let (rep, _, _, _) = self.compute_dead_code_sql_inner(None, ExportedCode::None, None, true)?;
        Ok(rep)
    }

    pub(crate) fn compute_dead_code_sql_inner(
        &self,
        path_prefix: Option<&str>,
        exported_code: ExportedCode,
        kind_filter: Option<SymbolKind>,
        report_mode: bool,
    ) -> Result<(
        crate::graph::DeadCodeReport,
        HashMap<i64, FileRecord>,
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
    )> {
        use std::collections::HashSet;

        let files = self.all_files()?;
        let mut files_by_id: HashMap<i64, FileRecord> = HashMap::with_capacity(files.len());
        for f in files {
            files_by_id.insert(f.id, f);
        }

        let route_target_files: HashSet<i64> = {
            let mut stmt = self
                .conn
                .prepare("SELECT DISTINCT dst_file_id FROM edges WHERE kind = 6")?;
            let set: HashSet<i64> = stmt
                .query_map([], |r| r.get::<_, i64>(0))?
                .filter_map(|r| r.ok())
                .collect();
            set
        };

        // Q7: Single pass over `symbols` collecting `interface_owners`, `callable_owners`,
        // `known_py_classes`, and `known_ts_classes` (replaces 6 separate symbol queries + edge scan).
        let mut interface_owners: crate::model::FastSet<(i64, String)> =
            crate::model::FastSet::default();
        let mut callable_owners: crate::model::FastSet<(i64, String)> =
            crate::model::FastSet::default();
        let mut known_py_classes: HashSet<String> = HashSet::new();
        let mut known_ts_classes: HashSet<String> = HashSet::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT file_id, name, qualified_name, kind, is_test
                 FROM symbols
                 WHERE kind IN ('interface', 'function', 'method', 'class')",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let fid: i64 = r.get(0)?;
                let kind_s = r.get_ref(3)?.as_str()?;
                let sym_is_test = r.get::<_, i64>(4)? != 0;
                let frec = files_by_id.get(&fid);
                let lang = frec.map(|f| f.language);
                let file_is_test = frec.map(|f| f.is_test).unwrap_or(false);
                match kind_s {
                    "interface" => {
                        let qn: String = r.get(2)?;
                        interface_owners.insert((fid, qn));
                        if !report_mode
                            && matches!(
                                lang,
                                Some(Language::TypeScript | Language::Tsx | Language::JavaScript)
                            )
                        {
                            known_ts_classes.insert(r.get(1)?);
                        }
                    }
                    "class" => {
                        if !report_mode {
                            match lang {
                                Some(Language::Python) => {
                                    known_py_classes.insert(r.get(1)?);
                                }
                                Some(Language::TypeScript | Language::Tsx | Language::JavaScript) => {
                                    known_ts_classes.insert(r.get(1)?);
                                }
                                _ => {}
                            }
                        }
                    }
                    "function" | "method" => {
                        if report_mode {
                            callable_owners.insert((fid, r.get(2)?));
                        } else if !sym_is_test
                            && !file_is_test
                            && matches!(
                                lang,
                                Some(Language::TypeScript | Language::Tsx | Language::JavaScript)
                            )
                        {
                            callable_owners.insert((fid, r.get(2)?));
                        }
                    }
                    _ => {}
                }
            }
        }

        let pref_l = path_prefix
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let is_entrypoint_or_trait =
            |name: &str, qname: &str, kind: SymbolKind, file_id: i64, file_path: &str, sig: &str, exported: bool| -> bool {
                let nl = name.to_ascii_lowercase();
                if matches!(
                    nl.as_str(),
                    "main"
                        | "init"
                        | "new"
                        | "default"
                        | "constructor"
                        | "__init__"
                        | "__str__"
                        | "__repr__"
                        | "__eq__"
                        | "__hash__"
                        | "__len__"
                        | "__iter__"
                        | "__next__"
                        | "__enter__"
                        | "__exit__"
                        | "fmt"
                        | "drop"
                        | "clone"
                        | "from"
                        | "into"
                        | "try_from"
                        | "try_into"
                        | "as_ref"
                        | "as_mut"
                        | "deref"
                        | "deref_mut"
                        | "eq"
                        | "ne"
                        | "cmp"
                        | "partial_cmp"
                        | "hash"
                        | "next"
                        | "poll"
                        | "servehttp"
                        | "error"
                        | "string"
                        | "render"
                ) {
                    return true;
                }
                if crate::model::is_nested_sig(sig)
                    || sig.starts_with("@type_checking ")
                    || sig.contains("@registered ")
                    || sig.starts_with("declare ")
                    || sig.starts_with("export declare ")
                    || (kind == SymbolKind::Method
                        && (sig.starts_with("override ") || sig.contains(" override ")))
                    || file_path.ends_with(".d.ts")
                    || name == "_"
                    || (name.starts_with('[') && name.ends_with(']'))
                {
                    return true;
                }
                if kind == SymbolKind::Method {
                    if let Some((owner_q, _)) = qname.rsplit_once_cc() {
                        if interface_owners.contains(&(file_id, owner_q.to_string())) {
                            return true;
                        }
                        let is_ts_js = file_path.ends_with(".ts")
                            || file_path.ends_with(".tsx")
                            || file_path.ends_with(".js")
                            || file_path.ends_with(".jsx")
                            || file_path.ends_with(".mts")
                            || file_path.ends_with(".cts")
                            || file_path.ends_with(".mjs")
                            || file_path.ends_with(".cjs");
                        if is_ts_js {
                            let mut cur = owner_q;
                            loop {
                                if callable_owners.contains(&(file_id, cur.to_string())) {
                                    return true;
                                }
                                if let Some((parent, _)) = cur.rsplit_once_cc() {
                                    cur = parent;
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
                if file_path.ends_with(".py") {
                    if name.starts_with("__") && name.ends_with("__") && name.len() > 4 {
                        return true;
                    }
                    if matches!(
                        nl.as_str(),
                        "add_unredirected_header"
                            | "get_full_url"
                            | "get_header"
                            | "has_header"
                            | "header_items"
                            | "is_unverifiable"
                            | "origin_req_host"
                            | "get_origin_req_host"
                            | "get_type"
                            | "get_host"
                            | "unverifiable"
                            | "info"
                            | "get_all"
                            | "from_param"
                    ) {
                        return true;
                    }
                }
                if exported
                    && (file_path.ends_with("/lib.rs")
                        || file_path == "src/lib.rs"
                        || file_path.ends_with("/index.ts")
                        || file_path.ends_with("/__init__.py"))
                {
                    return true;
                }
                false
            };

        let mut scanned = 0usize;
        let mut unused_cands: Vec<Symbol> = Vec::new();
        let mut test_only_cands: Vec<Symbol> = Vec::new();
        {
            let mut sql = String::from(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind,
                        s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test,
                        COALESCE(cs.prod_direct, 0), COALESCE(cs.prod_import, 0),
                        COALESCE(cs.test_direct, 0), COALESCE(cs.test_import, 0)
                 FROM symbols s
                 JOIN files f ON f.id = s.file_id
                 LEFT JOIN symbol_caller_stats cs ON cs.symbol_id = s.id
                 WHERE s.is_test = 0 AND f.is_test = 0
                   AND s.kind NOT IN ('heading', 'module')
                   AND f.language != 'sql'",
            );
            if exported_code == ExportedCode::None {
                sql.push_str(" AND s.exported = 0");
            }
            if let Some(kf) = kind_filter {
                sql.push_str(&format!(" AND s.kind = '{}'", kf.as_str()));
            } else {
                // Match `CodeGraph::find_dead_symbols`: outline-only members are read, not invoked.
                sql.push_str(" AND s.kind NOT IN ('const', 'field', 'property', 'var')");
            }
            if !report_mode {
                sql.push_str(" ORDER BY f.path, s.start_line");
            }

            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let file_id: i64 = r.get(1)?;
                let file_path: String = r.get(2)?;
                let name: String = r.get(3)?;
                let qualified_name: String = r.get(4)?;
                if qualified_name.contains("_Impl::") {
                    continue;
                }
                let fp_l = file_path.to_ascii_lowercase();
                let is_js_tool_config = fp_l.ends_with(".config.ts")
                    || fp_l.ends_with(".config.js")
                    || fp_l.ends_with(".config.mjs")
                    || fp_l.ends_with(".config.cjs")
                    || fp_l.ends_with(".config.mts")
                    || fp_l.ends_with(".config.cts");
                if pref_l.is_none()
                    && (is_js_tool_config
                        || fp_l.starts_with("bench/")
                        || fp_l.contains("/bench/")
                        || fp_l.starts_with("benchmarks/")
                        || fp_l.contains("/benchmarks/")
                        || fp_l.starts_with("benches/")
                        || fp_l.contains("/benches/")
                        || fp_l.starts_with("example/")
                        || fp_l.starts_with("examples/")
                        || fp_l.contains("/example/")
                        || fp_l.contains("/examples/")
                        || (fp_l.ends_with(".mjs") && fp_l.contains("bench")))
                {
                    continue;
                }
                if let Some(ref pl) = pref_l {
                    if !fp_l.contains(pl) {
                        continue;
                    }
                }
                let kind = SymbolKind::from_str(r.get_ref(5)?.as_str()?);
                let signature: String = r.get(8)?;
                let exported = r.get::<_, i64>(10)? != 0;
                if is_entrypoint_or_trait(&name, &qualified_name, kind, file_id, &file_path, &signature, exported) {
                    continue;
                }
                if exported && route_target_files.contains(&file_id) {
                    continue;
                }
                scanned += 1;

                let is_type_or_const = readagg::is_type_or_const_kind(kind);
                let prod_direct: i64 = r.get(12)?;
                let prod_import: i64 = r.get(13)?;
                let has_prod = prod_direct > 0 || (is_type_or_const && prod_import > 0);
                if has_prod {
                    continue;
                }
                let test_direct: i64 = r.get(14)?;
                let test_import: i64 = r.get(15)?;
                let has_test = test_direct > 0 || (is_type_or_const && test_import > 0);
                if has_test && exported && exported_code != ExportedCode::All {
                    continue;
                }
                let sym = Symbol {
                    id,
                    file_id,
                    file_path,
                    name,
                    qualified_name,
                    kind,
                    start_line: r.get::<_, i64>(6)? as usize,
                    end_line: r.get::<_, i64>(7)? as usize,
                    signature,
                    doc: r.get(9)?,
                    exported,
                    is_test: r.get::<_, i64>(11)? != 0,
                };
                if has_test {
                    let nl = sym.name.to_ascii_lowercase();
                    let is_test_helper_name = nl.starts_with("test_")
                        || nl.starts_with("mock_")
                        || nl.starts_with("stub_")
                        || nl.starts_with("fake_")
                        || nl.starts_with("fixture_")
                        || nl.starts_with("make_test_")
                        || nl.starts_with("create_test_")
                        || nl.starts_with("setup_test_")
                        || nl.ends_with("_for_test")
                        || nl.ends_with("_for_tests");
                    if !is_test_helper_name {
                        test_only_cands.push(sym);
                    }
                } else {
                    unused_cands.push(sym);
                }
            }
        }
        if report_mode {
            unused_cands.sort_by(|a, b| a.content_key().cmp(&b.content_key()));
            test_only_cands.sort_by(|a, b| a.content_key().cmp(&b.content_key()));
        }

        // Decode `calls_raw` ONLY for candidate names that consult it (indexed via
        // `idx_call_names_name`). The unused check needs just where a name's countable calls
        // lie; only test-only functions and methods need each call's caller and receiver.
        let unused_names: crate::model::FastSet<&str> =
            unused_cands.iter().map(|s| s.name.as_str()).collect();
        let to_fn_names: crate::model::FastSet<&str> = test_only_cands
            .iter()
            .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
            .map(|s| s.name.as_str())
            .collect();
        let mut all_cand_names: Vec<&str> = unused_names.iter().chain(to_fn_names.iter()).copied().collect();
        all_cand_names.sort_unstable();
        all_cand_names.dedup();
        // Per name over calls with a countable receiver: (first file, calls in several files,
        // min line, max line). A symbol has an outside call iff one is in another file or
        // outside its own line span, which these four values decide exactly.
        let mut raw_span: HashMap<String, (i64, bool, usize, usize)> = HashMap::new();
        let mut raw_by_callee: HashMap<String, Vec<(i64, String, Option<String>, usize)>> =
            HashMap::new();
        self.visit_raw_calls_for_callees(&all_cand_names, |fid, (cq, recv, cn, ln, ..), _| {
            if unused_names.contains(cn)
                && recv != Some("@type")
                && recv != Some("@val")
                && !recv.is_some_and(|r| r.starts_with("@val:"))
            {
                match raw_span.get_mut(cn) {
                    Some(sp) => {
                        sp.1 |= sp.0 != fid;
                        sp.2 = sp.2.min(ln);
                        sp.3 = sp.3.max(ln);
                    }
                    None => {
                        raw_span.insert(cn.to_string(), (fid, false, ln, ln));
                    }
                }
            }
            if to_fn_names.contains(cn) {
                let rec = (fid, cq.to_string(), recv.map(str::to_string), ln);
                match raw_by_callee.get_mut(cn) {
                    Some(list) => list.push(rec),
                    None => {
                        raw_by_callee.insert(cn.to_string(), vec![rec]);
                    }
                }
            }
        })?;
        drop(unused_names);
        drop(to_fn_names);

        // Filter `unused_cands` against raw calls
        let mut unused: Vec<crate::graph::DeadSymbolEntry> = Vec::new();
        for s in unused_cands {
            let has_raw = raw_span
                .get(&s.name)
                .map(|&(fid, multi_file, min_ln, max_ln)| {
                    multi_file || fid != s.file_id || min_ln < s.start_line || max_ln > s.end_line
                })
                .unwrap_or(false);
            if !has_raw {
                unused.push(crate::graph::DeadSymbolEntry {
                    symbol: s,
                    test_callers: Vec::new(),
                });
            }
        }

        // Hydrate `test_callers` + unresolved-prod-call check ONLY for `test_only_cands`
        let mut test_only: Vec<crate::graph::DeadSymbolEntry> = Vec::new();
        if !test_only_cands.is_empty() {
            let to_sids: Vec<i64> = test_only_cands.iter().map(|s| s.id).collect();
            let mut to_fids: Vec<i64> = test_only_cands.iter().map(|s| s.file_id).collect();
            to_fids.sort_unstable();
            to_fids.dedup();

            let to_in_edges = self.edges_by_id_col(
                "dst_symbol_id",
                &to_sids,
                Some("0, 3, 4, 5"),
            )?;
            let mut caller_sids: Vec<i64> = to_in_edges
                .iter()
                .filter_map(|e| e.src_symbol_id)
                .collect();
            caller_sids.sort_unstable();
            caller_sids.dedup();
            let caller_sym_map: HashMap<i64, Symbol> = self
                .symbols_by_ids(&caller_sids)?
                .into_iter()
                .map(|s| (s.id, s))
                .collect();
            let mut edges_by_dst_sym: HashMap<i64, Vec<&GraphEdge>> = HashMap::new();
            for e in &to_in_edges {
                if let Some(dsid) = e.dst_symbol_id {
                    edges_by_dst_sym.entry(dsid).or_default().push(e);
                }
            }

            // Importing files for each `test_only` symbol's file
            let imp_edges = self.edges_by_id_col("dst_file_id", &to_fids, Some("3"))?;
            let mut importers_by_file: HashMap<i64, HashSet<i64>> = HashMap::new();
            for e in &imp_edges {
                importers_by_file
                    .entry(e.dst_file_id)
                    .or_default()
                    .insert(e.src_file_id);
            }

            // Resolved `(src_file_id, line, dst_sym_name)` ONLY for `test_only` callee names
            let mut to_names: Vec<String> = test_only_cands
                .iter()
                .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
                .map(|s| s.name.clone())
                .collect();
            to_names.sort();
            to_names.dedup();
            let to_name_refs: Vec<&str> = to_names.iter().map(|s| s.as_str()).collect();
            let mut to_raw_fids: Vec<i64> = Vec::new();
            for n in &to_names {
                if let Some(list) = raw_by_callee.get(n) {
                    for (fid, _, _, _) in list {
                        to_raw_fids.push(*fid);
                    }
                }
            }
            to_raw_fids.sort_unstable();
            to_raw_fids.dedup();
            let empty_loaded: HashSet<i64> = HashSet::new();
            // `(src_file_id, line, dst_symbol_id)` only: the full edges can be many.
            let res_calls = self.resolved_raw_calls_with(
                &to_raw_fids,
                &to_name_refs,
                &empty_loaded,
                |e| Some((e.src_file_id, e.line?, e.dst_symbol_id?)),
            )?;
            let mut res_dst_sids: Vec<i64> = res_calls.iter().map(|c| c.2).collect();
            res_dst_sids.sort_unstable();
            res_dst_sids.dedup();
            let res_dst_names: HashMap<i64, String> = self
                .symbols_by_ids(&res_dst_sids)?
                .into_iter()
                .map(|s| (s.id, s.name))
                .collect();
            let mut resolved_call_names_at_line: HashSet<(i64, usize, &str)> = HashSet::new();
            for &(src_fid, ln, dsid) in &res_calls {
                if let Some(dname) = res_dst_names.get(&dsid) {
                    resolved_call_names_at_line.insert((src_fid, ln, dname.as_str()));
                }
            }

            for s in test_only_cands {
                // Check `has_unresolved_prod_call(s)`
                let mut has_unres_prod = false;
                if matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
                    if let Some(raw_list) = raw_by_callee.get(&s.name) {
                        let tgt_lang = files_by_id.get(&s.file_id).map(|f| f.language);
                        let target_is_prop = s.signature.starts_with("@property ");
                        let target_is_setter = s.signature.starts_with("@setter ");
                        let owner_type_lower: Option<String> = s
                            .qualified_name
                            .rsplit_once_cc()
                            .map(|(owner, _)| {
                                owner.rsplit_cc().next().unwrap_or(owner).to_ascii_lowercase()
                            })
                            .filter(|o| o.len() >= 3);
                        let empty_set: HashSet<i64> = HashSet::new();
                        let imp_set = importers_by_file.get(&s.file_id).unwrap_or(&empty_set);

                        for (fid, caller_qname, recv, line) in raw_list {
                            if recv.as_deref() == Some("@type")
                                || recv.as_deref() == Some("@val")
                                || recv.as_deref() == Some("@py_task")
                                || recv
                                    .as_deref()
                                    .map(|r| r.starts_with("@val:") || r.starts_with("@py_task:"))
                                    .unwrap_or(false)
                            {
                                continue;
                            }
                            let is_prop_raw = recv
                                .as_deref()
                                .map(|r| r.starts_with("@prop:"))
                                .unwrap_or(false);
                            let is_prop_set_raw = recv
                                .as_deref()
                                .map(|r| r.starts_with("@prop_set:"))
                                .unwrap_or(false);
                            if (is_prop_raw && !target_is_prop)
                                || (is_prop_set_raw && !target_is_setter)
                            {
                                continue;
                            }
                            if resolved_call_names_at_line.contains(&(*fid, *line, s.name.as_str()))
                            {
                                continue;
                            }
                            if *fid == s.file_id && *line >= s.start_line && *line <= s.end_line {
                                continue;
                            }
                            let Some(frec) = files_by_id.get(fid) else {
                                continue;
                            };
                            if frec.is_test {
                                continue;
                            }
                            if let Some(tl) = tgt_lang {
                                let is_js = |l: Language| {
                                    matches!(
                                        l,
                                        Language::TypeScript | Language::Tsx | Language::JavaScript
                                    )
                                };
                                let is_c = |l: Language| matches!(l, Language::C | Language::Cpp);
                                let sl = frec.language;
                                if !(sl == tl || (is_js(sl) && is_js(tl)) || (is_c(sl) && is_c(tl)))
                                {
                                    continue;
                                }
                            }
                            let file_imports_target = *fid == s.file_id || imp_set.contains(fid);
                            if let Some(ref owner_l) = owner_type_lower {
                                if recv.is_none() && s.kind == SymbolKind::Method {
                                    continue;
                                }
                                if !file_imports_target {
                                    continue;
                                }
                                let mut recv_matches = false;
                                if let Some(r) = recv.as_deref() {
                                    let rt = r
                                        .strip_prefix("@prop:")
                                        .or_else(|| r.strip_prefix("@prop_set:"))
                                        .unwrap_or(r)
                                        .trim();
                                    if matches!(rt, "self" | "this" | "Self" | "cls") {
                                        if let Some((caller_owner, _)) = caller_qname
                                            .rsplit_once_cc()
                                            .or_else(|| caller_qname.rsplit_once('.'))
                                        {
                                            let co_short = caller_owner
                                                .rsplit_cc()
                                                .next()
                                                .unwrap_or(caller_owner)
                                                .rsplit('.')
                                                .next()
                                                .unwrap_or(caller_owner)
                                                .to_ascii_lowercase();
                                            if co_short == *owner_l {
                                                recv_matches = true;
                                            } else {
                                                continue;
                                            }
                                        }
                                    } else {
                                        let r_tail = rt
                                            .rsplit_cc()
                                            .next()
                                            .unwrap_or(rt)
                                            .rsplit('.')
                                            .next()
                                            .unwrap_or(rt)
                                            .trim();
                                        if r_tail.len() >= 2
                                            && r_tail
                                                .chars()
                                                .next()
                                                .map(|c| c.is_ascii_uppercase())
                                                .unwrap_or(false)
                                            && r_tail != "Self"
                                            && r_tail.to_ascii_lowercase() != *owner_l
                                        {
                                            continue;
                                        }
                                        let rl = r_tail.trim_start_matches('_').to_ascii_lowercase();
                                        recv_matches = rl == *owner_l
                                            || rl.ends_with(owner_l.as_str())
                                            || (rl.len() >= 5 && owner_l.ends_with(rl.as_str()));
                                    }
                                }
                                let prop_name_matches_owner = target_is_prop
                                    && s.name.len() >= 6
                                    && owner_l.ends_with(&s.name.to_ascii_lowercase());
                                if !recv_matches && !prop_name_matches_owner {
                                    continue;
                                }
                                has_unres_prod = true;
                                break;
                            } else {
                                if recv.is_some() {
                                    continue;
                                }
                                if file_imports_target {
                                    has_unres_prod = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                if has_unres_prod {
                    continue;
                }

                // Collect sorted deduplicated `test_callers` labels
                let is_type_or_const = matches!(
                    s.kind,
                    SymbolKind::Class
                        | SymbolKind::Interface
                        | SymbolKind::Struct
                        | SymbolKind::Trait
                        | SymbolKind::Enum
                        | SymbolKind::TypeAlias
                        | SymbolKind::Constant
                );
                let mut test_callers: Vec<String> = Vec::new();
                if let Some(elist) = edges_by_dst_sym.get(&s.id) {
                    for e in elist {
                        if e.src_symbol_id == Some(s.id) {
                            continue;
                        }
                        let is_reexp =
                            e.kind == EdgeKind::Imports && e.detail.starts_with("reexport:");
                        let relevant = matches!(
                            e.kind,
                            EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                        ) || is_reexp
                            || (is_type_or_const && e.kind == EdgeKind::Imports);
                        if !relevant {
                            continue;
                        }
                        let sf = files_by_id.get(&e.src_file_id);
                        let ssym = e.src_symbol_id.and_then(|id| caller_sym_map.get(&id));
                        if report_mode {
                            if let Some(src) = ssym {
                                if src.file_id == s.file_id
                                    && crate::model::is_nested_sig(&src.signature)
                                    && src
                                        .qualified_name
                                        .strip_prefix(&s.qualified_name)
                                        .is_some_and(|rest| rest.starts_with("::"))
                                {
                                    continue;
                                }
                            }
                        }
                        let is_t = sf.map(|f| f.is_test).unwrap_or(false)
                            || ssym.map(|sym| sym.is_test).unwrap_or(false);
                        if is_t {
                            if let Some(sf) = sf {
                                let label = match ssym {
                                    Some(sym) => format!("{}:{}", sf.path, sym.qualified_name),
                                    None => sf.path.clone(),
                                };
                                if !test_callers.contains(&label) {
                                    test_callers.push(label);
                                }
                            }
                        }
                    }
                }
                test_callers.sort();
                test_only.push(crate::graph::DeadSymbolEntry {
                    symbol: s,
                    test_callers,
                });
            }
        }

        Ok((
            crate::graph::DeadCodeReport {
                unused,
                exported_unused: Vec::new(),
                test_only,
                scanned_symbols: scanned,
            },
            files_by_id,
            known_py_classes,
            known_ts_classes,
        ))
    }

    /// Run `PRAGMA foreign_key_check` and return `(violation_count, foreign_keys_pragma_state)`.
    pub fn foreign_key_check(&self) -> Result<(usize, i64)> {
        let fk_state: i64 = self
            .conn
            .query_row("PRAGMA foreign_keys;", [], |r| r.get(0))?;
        let mut stmt = self.conn.prepare("PRAGMA foreign_key_check;")?;
        let mut rows = stmt.query([])?;
        let mut violations = 0usize;
        while rows.next()?.is_some() {
            violations += 1;
        }
        Ok((violations, fk_state))
    }

    /// Run `EXPLAIN QUERY PLAN <sql>` and return each detail line (for index usage tests).
    pub fn explain_query_plan(&self, sql: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(&format!("EXPLAIN QUERY PLAN {}", sql))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(3))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Fast SQLite `GROUP BY` summary for `ripgraph stats` (avoids loading all files/symbols/edges).
    #[allow(clippy::type_complexity)]
    pub fn stats_summary(
        &self,
    ) -> Result<(
        usize,
        usize,
        usize,
        HashMap<String, usize>,
        HashMap<String, usize>,
        std::collections::BTreeMap<String, usize>,
    )> {
        let (files_total, symbols_total, _) = self.counts()?;
        let mut langs = HashMap::new();
        let mut parse_errors = std::collections::BTreeMap::new();
        {
            // Stream and fold here: `GROUP BY language` has no index, so SQLite would buffer
            // every files row in a temp-B-tree sorter (~0.4 MB on 15k files) for ~10 groups.
            let mut stmt = self
                .conn
                .prepare("SELECT language, has_parse_error FROM files")?;
            let mut rows = stmt.query([])?;
            let mut errs_by_lang: HashMap<String, usize> = HashMap::new();
            while let Some(r) = rows.next()? {
                let lang = r.get_ref(0)?.as_str()?;
                let err = r.get::<_, Option<i64>>(1)?.unwrap_or(0) as usize;
                match langs.get_mut(lang) {
                    Some(n) => *n += 1,
                    None => {
                        langs.insert(lang.to_string(), 1);
                    }
                }
                if err > 0 {
                    match errs_by_lang.get_mut(lang) {
                        Some(n) => *n += err,
                        None => {
                            errs_by_lang.insert(lang.to_string(), err);
                        }
                    }
                }
            }
            parse_errors.extend(errs_by_lang);
        }
        let mut edge_kinds: HashMap<String, usize> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT kind, n FROM edge_kind_counts WHERE n > 0")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            for r in rows {
                let (k, v) = r?;
                edge_kinds.insert(EdgeKind::from_code(k).as_str().to_string(), v as usize);
            }
        }
        if edge_kinds.is_empty() && self.has_edges()? {
            // Counts table missing rows (e.g. a write path that bypassed the triggers): repair it.
            edge_kinds = self.compute_and_cache_edge_kind_counts()?;
        }
        Ok((
            files_total,
            symbols_total,
            edge_kinds.values().sum(),
            langs,
            edge_kinds,
            parse_errors,
        ))
    }

    fn compute_and_cache_edge_kind_counts(&self) -> Result<HashMap<String, usize>> {
        let mut counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
        {
            // A `test_mirror` row also counts its folded `test_of` twin.
            let mut stmt = self
                .conn
                .prepare("SELECT kind, COUNT(*), SUM(test_mirror) FROM edges GROUP BY kind")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize, r.get::<_, i64>(2)? as usize))
            })?;
            for r in rows {
                let (k, v, twins) = r?;
                *counts.entry(k).or_default() += v;
                if twins > 0 {
                    *counts.entry(EdgeKind::TestOf.as_code()).or_default() += twins;
                }
            }
        }
        let by_code: Vec<(i64, usize)> = counts.into_iter().collect();
        let edge_kinds: HashMap<String, usize> = by_code
            .iter()
            .map(|&(k, v)| (EdgeKind::from_code(k).as_str().to_string(), v))
            .collect();
        let _ = self.conn.execute_batch("BEGIN IMMEDIATE");
        let res = (|| -> Result<()> {
            self.conn.execute("DELETE FROM edge_kind_counts", [])?;
            let mut stmt = self
                .conn
                .prepare("INSERT INTO edge_kind_counts (kind, n) VALUES (?1, ?2)")?;
            for &(k, n) in &by_code {
                stmt.execute(params![k, n as i64])?;
            }
            Ok(())
        })();
        let _ = self
            .conn
            .execute_batch(if res.is_ok() { "COMMIT" } else { "ROLLBACK" });
        Ok(edge_kinds)
    }
}

/// Append a single identifier word plus its camelCase/snake_case sub-words and zero-stripped
/// numeric tokens into `out` without allocating intermediate `Vec<char>` or `Vec<String>`.
fn push_expanded_word(word: &str, out: &mut String) {
    if word.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(word);

    // Fast path: pure lowercase/digit single token with no `_` and no leading `0`
    let bytes = word.as_bytes();
    let has_upper_or_under = bytes
        .iter()
        .any(|&b| b == b'_' || b.is_ascii_uppercase());
    if !has_upper_or_under {
        if bytes.len() >= 2 && bytes[0] == b'0' && bytes.iter().all(|b| b.is_ascii_digit()) {
            let stripped = word.trim_start_matches('0');
            if !stripped.is_empty() {
                out.push(' ');
                out.push_str(stripped);
            }
        }
        return;
    }

    // Collect byte spans `(start, end)` of sub-parts on stack/small vec (zero String allocs)
    let mut spans: [(usize, usize); 16] = [(0, 0); 16];
    let mut span_count = 0usize;
    let mut seg_start: Option<usize> = None;
    let mut prev = b' ';
    // The bytes of a character that is not ASCII are no letters of either case.
    for (idx, &c) in bytes.iter().enumerate() {
        if c == b'_' {
            if let Some(st) = seg_start {
                if idx - st >= 2 && span_count < spans.len() {
                    spans[span_count] = (st, idx);
                    span_count += 1;
                }
            }
            seg_start = None;
            prev = c;
            continue;
        }
        if let Some(st) = seg_start {
            if c.is_ascii_uppercase() {
                let next_is_lower = bytes.get(idx + 1).is_some_and(|next| next.is_ascii_lowercase());
                if prev.is_ascii_lowercase() || (prev.is_ascii_uppercase() && next_is_lower) {
                    if idx - st >= 2 && span_count < spans.len() {
                        spans[span_count] = (st, idx);
                        span_count += 1;
                    }
                    seg_start = Some(idx);
                }
            }
        } else {
            seg_start = Some(idx);
        }
        prev = c;
    }
    if let Some(st) = seg_start {
        if word.len() - st >= 2 && span_count < spans.len() {
            spans[span_count] = (st, word.len());
            span_count += 1;
        }
    }

    if span_count > 1 {
        for &(s, e) in &spans[..span_count] {
            out.push(' ');
            let from = out.len();
            out.push_str(&word[s..e]);
            out[from..].make_ascii_lowercase();
        }
    }
    // Emit zero-stripped numeric tokens (`042` -> `42`, `001` -> `1`)
    let mut emit_zero_num = |tok: &str| {
        if tok.len() >= 2 && tok.starts_with('0') && tok.bytes().all(|b| b.is_ascii_digit()) {
            let stripped = tok.trim_start_matches('0');
            if !stripped.is_empty() {
                out.push(' ');
                out.push_str(stripped);
            }
        }
    };
    emit_zero_num(word);
    for &(s, e) in &spans[..span_count] {
        emit_zero_num(&word[s..e]);
    }
}

/// Expand camelCase, PascalCase, snake_case, and path delimiters into space-separated tokens
/// while keeping the original identifier so SQLite FTS5 `porter unicode61` matches both exact
/// code identifiers (`CircularDependencyException`) and stemmed sub-words (`circular dependency`).
#[inline]
fn split_code_tokens_into(raw: &str, out: &mut String) {
    for_each_word(raw, |c| c == b'_', |word| push_expanded_word(word, out));
}

/// The parts of a text of letters, digits and the ASCII characters that `joins` accepts.
#[inline]
fn for_each_word(raw: &str, joins: impl Fn(u8) -> bool, mut each: impl FnMut(&str)) {
    let bytes = raw.as_bytes();
    let (mut from, mut at) = (0, 0);
    while let Some(&c) = bytes.get(at) {
        let (len, is_part) = if c.is_ascii() {
            (1, c.is_ascii_alphanumeric() || joins(c))
        } else {
            raw[at..].chars().next().map_or((1, false), |c| (c.len_utf8(), c.is_alphanumeric()))
        };
        if !is_part {
            if from < at {
                each(&raw[from..at]);
            }
            from = at + len;
        }
        at += len;
    }
    if from < at {
        each(&raw[from..]);
    }
}

fn split_code_tokens(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 2);
    split_code_tokens_into(raw, &mut out);
    out
}

/// Compact frequency-capped tokenizer for `files_fts.content_text`:
/// caps each distinct token unit (preserving hyphenated phrases like `unused-import` and
/// `snake_case`/`camelCase` identifiers intact and adjacent) at 3 occurrences per file.
/// Cuts FTS5 index size & write time by ~60–70% while keeping BM25 ranking, exact identifier
/// lookup (`dead`), and hyphenated phrase search (`query`) accurate.
fn prepare_file_content_tokens(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(32_768));
    // By the hash of the word: two words with one hash would only share the limit.
    let hasher = crate::model::FastBuildHasher::default();
    let mut counts: crate::model::FastMap<u64, u8> =
        crate::model::FastMap::with_capacity_and_hasher(256, Default::default());
    let mut scratch = String::with_capacity(64);
    for_each_word(raw, |c| c == b'_' || c == b'-', |unit| {
        let trimmed = unit.trim_matches('-');
        if trimmed.len() < 2 {
            return;
        }
        let key: &str = if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
            scratch.clear();
            scratch.push_str(trimmed);
            scratch.make_ascii_lowercase();
            scratch.as_str()
        } else {
            trimmed
        };
        let count = counts.entry(std::hash::BuildHasher::hash_one(&hasher, key)).or_insert(0);
        if *count >= 3 {
            return;
        }
        *count += 1;
        if trimmed.contains('-') {
            for sub in trimmed.split('-') {
                if !sub.is_empty() {
                    push_expanded_word(sub, &mut out);
                }
            }
        } else {
            push_expanded_word(trimmed, &mut out);
        }
    });
    out
}
