use crate::model::{EdgeKind, FileRecord, GraphEdge, Language, ParsedFile, Symbol, SymbolKind};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: &str = "36";

pub struct PreparedParsedFile {
    pub parsed: ParsedFile,
    pub path_tokens: String,
    pub file_content_tokens: String,
    pub sym_tokens: Vec<(String, String, String)>,
}

pub fn prepare_parsed_file(pf: ParsedFile) -> PreparedParsedFile {
    let path_tokens = split_code_tokens(&pf.rel_path);
    let file_content_tokens = split_code_tokens(&pf.file_fts_text);
    let sym_tokens: Vec<(String, String, String)> = pf
        .symbols
        .iter()
        .map(|s| {
            (
                split_code_tokens(&format!("{} {}", s.name, s.qualified_name)),
                split_code_tokens(&s.signature),
                split_code_tokens(&s.body_snippet),
            )
        })
        .collect();
    PreparedParsedFile {
        parsed: pf,
        path_tokens,
        file_content_tokens,
        sym_tokens,
    }
}

pub struct GraphStore {
    conn: Connection,
    pub db_path: PathBuf,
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

impl GraphStore {
    pub fn open(repo_root: &Path) -> Result<Self> {
        let db_path = resolve_db_path(repo_root);
        if let Some(dir) = db_path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        if !is_global_storage() {
            let _ = ensure_git_info_exclude(repo_root);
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
            PRAGMA mmap_size = 268435456;
            ",
        )?;

        let store = Self { conn, db_path };
        store.init_schema()?;
        Ok(store)
    }

    fn drop_data_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA foreign_keys = OFF;
            DROP TABLE IF EXISTS edges;
            DROP TABLE IF EXISTS supertypes;
            DROP TABLE IF EXISTS literals;
            DROP TABLE IF EXISTS field_types;
            DROP TABLE IF EXISTS bindings;
            DROP TABLE IF EXISTS calls_raw;
            DROP TABLE IF EXISTS imports;
            DROP TABLE IF EXISTS symbols_fts;
            DROP TABLE IF EXISTS files_fts;
            DROP TABLE IF EXISTS symbols;
            DROP TABLE IF EXISTS files;
            DELETE FROM meta WHERE key IN ('git_head', 'cochange_pairs', 'config_fingerprint', 'dirty_tree_fp', 'dirty_files_list');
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
            DROP INDEX IF EXISTS idx_calls_callee;
            DROP INDEX IF EXISTS idx_calls_file;
            DROP INDEX IF EXISTS idx_bindings_file_scope;
            DROP INDEX IF EXISTS idx_field_types_file;
            DROP INDEX IF EXISTS idx_field_types_name;
            DROP INDEX IF EXISTS idx_supertypes_file;
            DROP INDEX IF EXISTS idx_literals_file;
            DROP INDEX IF EXISTS idx_literals_val;
            ",
        )?;
        Ok(())
    }

    /// Recreate secondary ingestion indexes in one sequential pass after bulk full-repo writes.
    pub fn create_ingest_indexes(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbols(file_id);
            CREATE INDEX IF NOT EXISTS idx_symbols_name ON symbols(name);
            CREATE INDEX IF NOT EXISTS idx_symbols_name_nocase ON symbols(name COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_symbols_qname ON symbols(qualified_name);
            CREATE INDEX IF NOT EXISTS idx_symbols_qname_nocase ON symbols(qualified_name COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_imports_file ON imports(file_id);
            CREATE INDEX IF NOT EXISTS idx_calls_callee ON calls_raw(callee_name);
            CREATE INDEX IF NOT EXISTS idx_calls_file ON calls_raw(file_id);
            CREATE INDEX IF NOT EXISTS idx_bindings_file_scope ON bindings(file_id, scope_qname);
            CREATE INDEX IF NOT EXISTS idx_field_types_file ON field_types(file_id);
            CREATE INDEX IF NOT EXISTS idx_field_types_name ON field_types(field_name);
            CREATE INDEX IF NOT EXISTS idx_supertypes_file ON supertypes(file_id);
            CREATE INDEX IF NOT EXISTS idx_literals_file ON literals(file_id);
            CREATE INDEX IF NOT EXISTS idx_literals_val ON literals(value);
            ",
        )?;
        Ok(())
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;

        let cur_ver = self.get_meta("schema_version")?;
        if cur_ver.as_deref() != Some(SCHEMA_VERSION) {
            self.drop_data_tables()?;
        }

        self.create_data_tables()?;
        self.set_meta("schema_version", SCHEMA_VERSION)?;
        Ok(())
    }

    fn create_data_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS files (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL UNIQUE,
                language TEXT NOT NULL,
                hash TEXT NOT NULL,
                mtime INTEGER NOT NULL,
                line_count INTEGER NOT NULL,
                is_test INTEGER NOT NULL DEFAULT 0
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
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                raw_module TEXT NOT NULL,
                imported_name TEXT,
                alias TEXT,
                line INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS calls_raw (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                caller_qname TEXT NOT NULL,
                receiver TEXT,
                callee_name TEXT NOT NULL,
                line INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS bindings (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                scope_qname TEXT NOT NULL DEFAULT '<module>',
                var_name TEXT NOT NULL,
                type_hint TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS field_types (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                owner_type TEXT NOT NULL,
                field_name TEXT NOT NULL,
                field_type TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS literals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                value TEXT NOT NULL,
                line INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS supertypes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                symbol_qname TEXT NOT NULL,
                supertype_name TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS edges (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                src_file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                dst_file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                src_symbol_id INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
                dst_symbol_id INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                weight REAL NOT NULL,
                line INTEGER,
                detail TEXT NOT NULL DEFAULT ''
            );

            CREATE INDEX IF NOT EXISTS idx_files_path ON files(path);
            CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbols(file_id);
            CREATE INDEX IF NOT EXISTS idx_symbols_name ON symbols(name);
            CREATE INDEX IF NOT EXISTS idx_symbols_name_nocase ON symbols(name COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_symbols_qname ON symbols(qualified_name);
            CREATE INDEX IF NOT EXISTS idx_symbols_qname_nocase ON symbols(qualified_name COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_imports_file ON imports(file_id);
            CREATE INDEX IF NOT EXISTS idx_calls_callee ON calls_raw(callee_name);
            CREATE INDEX IF NOT EXISTS idx_calls_file ON calls_raw(file_id);
            CREATE INDEX IF NOT EXISTS idx_bindings_file_scope ON bindings(file_id, scope_qname);
            CREATE INDEX IF NOT EXISTS idx_field_types_file ON field_types(file_id);
            CREATE INDEX IF NOT EXISTS idx_field_types_name ON field_types(field_name);
            CREATE INDEX IF NOT EXISTS idx_supertypes_file ON supertypes(file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_src_file ON edges(src_file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_file ON edges(dst_file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_src_sym ON edges(src_symbol_id);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_sym ON edges(dst_symbol_id);
            CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(kind);
            CREATE INDEX IF NOT EXISTS idx_literals_file ON literals(file_id);
            CREATE INDEX IF NOT EXISTS idx_literals_val ON literals(value);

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

            CREATE TABLE IF NOT EXISTS file_roles (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                role TEXT NOT NULL,
                confidence REAL NOT NULL
            );
            ",
        )?;

        Ok(())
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

    pub fn remove_missing_files(
        &mut self,
        keep_paths: &std::collections::HashSet<String>,
    ) -> Result<usize> {
        let existing = self.existing_file_hashes()?;
        let mut removed = 0usize;
        let tx = self.conn.transaction()?;
        for (path, (id, _, _)) in existing {
            if !keep_paths.contains(&path) {
                tx.execute(
                    "DELETE FROM symbols_fts WHERE rowid IN (SELECT id FROM symbols WHERE file_id = ?1)",
                    params![id],
                )?;
                tx.execute("DELETE FROM files_fts WHERE rowid = ?1", params![id])?;
                tx.execute("DELETE FROM files WHERE id = ?1", params![id])?;
                removed += 1;
            }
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
        self.upsert_prepared_files(&prepared)
    }

    pub fn upsert_prepared_files(&mut self, prepared_files: &[PreparedParsedFile]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for prep in prepared_files {
            let pf = &prep.parsed;
            let old_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM files WHERE path = ?1",
                    params![pf.rel_path],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = old_id {
                tx.execute(
                    "DELETE FROM symbols_fts WHERE rowid IN (SELECT id FROM symbols WHERE file_id = ?1)",
                    params![id],
                )?;
                tx.execute("DELETE FROM files_fts WHERE rowid = ?1", params![id])?;
                tx.execute("DELETE FROM files WHERE id = ?1", params![id])?;
            }

            tx.execute(
                "INSERT INTO files (path, language, hash, mtime, line_count, is_test) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    pf.rel_path,
                    pf.language.as_str(),
                    pf.hash,
                    pf.mtime,
                    pf.line_count as i64,
                    if pf.is_test { 1 } else { 0 }
                ],
            )?;
            let file_id = tx.last_insert_rowid();

            {
                let mut sym_stmt = tx.prepare_cached(
                    "INSERT INTO symbols (file_id, name, qualified_name, kind, start_line, end_line, signature, doc, exported, is_test)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )?;
                let mut fts_stmt = tx.prepare_cached(
                    "INSERT INTO symbols_fts (rowid, name_text, path_text, sig_text, doc_text, body_text)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                let mut sup_stmt = tx.prepare_cached(
                    "INSERT INTO supertypes (file_id, symbol_qname, supertype_name) VALUES (?1, ?2, ?3)",
                )?;
                tx.execute(
                    "INSERT INTO files_fts (rowid, path_text, content_text) VALUES (?1, ?2, ?3)",
                    params![file_id, &prep.path_tokens, &prep.file_content_tokens],
                )?;
                for (s, (name_tokens, sig_tokens, body_tokens)) in
                    pf.symbols.iter().zip(prep.sym_tokens.iter())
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
                    fts_stmt.execute(params![
                        sym_id,
                        name_tokens,
                        &prep.path_tokens,
                        sig_tokens,
                        &s.doc,
                        body_tokens
                    ])?;
                    for sup in &s.supertypes {
                        sup_stmt.execute(params![file_id, s.qualified_name, sup])?;
                    }
                }
            }

            {
                let mut imp_stmt = tx.prepare_cached(
                    "INSERT INTO imports (file_id, raw_module, imported_name, alias, line) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for imp in &pf.imports {
                    imp_stmt.execute(params![
                        file_id,
                        imp.raw_module,
                        imp.imported_name,
                        imp.alias,
                        imp.line as i64
                    ])?;
                }
            }

            {
                let mut call_stmt = tx.prepare_cached(
                    "INSERT INTO calls_raw (file_id, caller_qname, receiver, callee_name, line) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for c in &pf.calls {
                    call_stmt.execute(params![
                        file_id,
                        c.caller_qualified_name,
                        c.receiver,
                        c.callee_name,
                        c.line as i64
                    ])?;
                }
            }

            {
                let mut bind_stmt = tx.prepare_cached(
                    "INSERT INTO bindings (file_id, scope_qname, var_name, type_hint) VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (scope, k, v) in &pf.local_bindings {
                    bind_stmt.execute(params![file_id, scope, k, v])?;
                }
            }

            {
                let mut ft_stmt = tx.prepare_cached(
                    "INSERT INTO field_types (file_id, owner_type, field_name, field_type) VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (owner, fname, fty) in &pf.field_types {
                    ft_stmt.execute(params![file_id, owner, fname, fty])?;
                }
            }

            {
                let mut lit_stmt = tx.prepare_cached(
                    "INSERT INTO literals (file_id, value, line) VALUES (?1, ?2, ?3)",
                )?;
                for (val, line) in &pf.literals {
                    lit_stmt.execute(params![file_id, val, *line as i64])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn replace_edges(&mut self, edges: &[GraphEdge]) -> Result<()> {
        let bulk = edges.len() >= 10_000;
        let tx = self.conn.transaction()?;
        if bulk {
            tx.execute_batch(
                "
                DROP INDEX IF EXISTS idx_edges_src_file;
                DROP INDEX IF EXISTS idx_edges_dst_file;
                DROP INDEX IF EXISTS idx_edges_src_sym;
                DROP INDEX IF EXISTS idx_edges_dst_sym;
                DROP INDEX IF EXISTS idx_edges_kind;
                ",
            )?;
        }
        tx.execute("DELETE FROM edges", [])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO edges (src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight, line, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for e in edges {
                stmt.execute(params![
                    e.src_file_id,
                    e.dst_file_id,
                    e.src_symbol_id,
                    e.dst_symbol_id,
                    e.kind.as_str(),
                    e.weight,
                    e.line.map(|l| l as i64),
                    e.detail
                ])?;
            }
        }
        if bulk {
            tx.execute_batch(
                "
                CREATE INDEX IF NOT EXISTS idx_edges_src_file ON edges(src_file_id);
                CREATE INDEX IF NOT EXISTS idx_edges_dst_file ON edges(dst_file_id);
                CREATE INDEX IF NOT EXISTS idx_edges_src_sym ON edges(src_symbol_id);
                CREATE INDEX IF NOT EXISTS idx_edges_dst_sym ON edges(dst_symbol_id);
                CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(kind);
                ",
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn counts(&self) -> Result<(usize, usize, usize)> {
        let row = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM files), (SELECT COUNT(*) FROM symbols), (SELECT COUNT(*) FROM edges)",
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
            .query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    pub fn all_files(&self) -> Result<Vec<FileRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, language, hash, mtime, line_count, is_test FROM files ORDER BY path",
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
            "SELECT DISTINCT file_id FROM symbols WHERE LOWER(name) IN ({}) LIMIT 80",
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
    pub fn edges_for_file_ids(&self, file_ids: &[i64], limit: usize) -> Result<Vec<GraphEdge>> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let chunk = &file_ids[..file_ids.len().min(200)];
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight, line, detail
             FROM edges
             WHERE src_file_id IN ({ph}) OR dst_file_id IN ({ph})
             LIMIT {limit}",
            ph = ph,
            limit = limit
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let iter = chunk.iter().chain(chunk.iter());
        let rows = stmt.query_map(rusqlite::params_from_iter(iter), |r| {
            Ok(GraphEdge {
                src_file_id: r.get(0)?,
                dst_file_id: r.get(1)?,
                src_symbol_id: r.get(2)?,
                dst_symbol_id: r.get(3)?,
                kind: EdgeKind::from_str(&r.get::<_, String>(4)?),
                weight: r.get(5)?,
                line: r.get::<_, Option<i64>>(6)?.map(|x| x as usize),
                detail: r.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Fast file-scoped symbol loader for `slice` and `slice --outline` (avoids loading all 46K+ symbols!).
    pub fn symbols_for_file_ids(&self, file_ids: &[i64]) -> Result<Vec<Symbol>> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; file_ids.len()].join(",");
        let sql = format!(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             WHERE s.file_id IN ({})
             ORDER BY f.path, s.start_line",
            placeholders
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let params_iter = rusqlite::params_from_iter(file_ids.iter());
        let rows = stmt.query_map(params_iter, |r| {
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

    pub fn all_edges(&self) -> Result<Vec<GraphEdge>> {
        let mut stmt = self.conn.prepare(
            "SELECT src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight, line, detail FROM edges",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(GraphEdge {
                src_file_id: r.get(0)?,
                dst_file_id: r.get(1)?,
                src_symbol_id: r.get(2)?,
                dst_symbol_id: r.get(3)?,
                kind: EdgeKind::from_str(&r.get::<_, String>(4)?),
                weight: r.get(5)?,
                line: r.get::<_, Option<i64>>(6)?.map(|x| x as usize),
                detail: r.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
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

    pub fn raw_calls(&self) -> Result<Vec<(i64, String, Option<String>, String, usize)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, caller_qname, receiver, callee_name, line FROM calls_raw")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)? as usize,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Indexed `calls_raw` lookup by exact `callee_name` (uses `idx_calls_callee`) so `impact`
    /// never loads 1M+ unrelated raw call rows on large monorepos.
    pub fn raw_calls_for_callees(
        &self,
        callee_names: &[&str],
    ) -> Result<Vec<(i64, String, Option<String>, String, usize)>> {
        let mut out = Vec::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT file_id, caller_qname, receiver, callee_name, line FROM calls_raw WHERE callee_name = ?1",
        )?;
        for name in callee_names {
            let rows = stmt.query_map(params![name], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as usize,
                ))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Indexed `calls_raw` lookup by `file_id` (uses `idx_calls_file`) for Python `__call__`
    /// callable-alias diagnostics without loading the full `calls_raw` table.
    pub fn raw_calls_for_files(
        &self,
        file_ids: &[i64],
    ) -> Result<Vec<(i64, String, Option<String>, String, usize)>> {
        let mut out = Vec::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT file_id, caller_qname, receiver, callee_name, line FROM calls_raw WHERE file_id = ?1",
        )?;
        for &fid in file_ids {
            let rows = stmt.query_map(params![fid], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as usize,
                ))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Per-function scoped bindings: `(file_id, scope_qname) -> var_name -> type_hint`.
    pub fn raw_bindings(&self) -> Result<HashMap<(i64, String), HashMap<String, String>>> {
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
        let mut map: HashMap<(i64, String), HashMap<String, String>> = HashMap::new();
        for r in rows {
            let (fid, scope, k, v) = r?;
            map.entry((fid, scope)).or_default().insert(k, v);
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
        }
        tx.commit()?;
        Ok(())
    }

    /// Case-insensitive lookup for symbols by short or qualified name across the whole repo
    /// (used to emit actionable `did_you_mean` hints when `ripgraph slice wrong_file:sym` misses).
    pub fn find_symbols_by_name_ci(&self, name_query: &str, limit: usize) -> Result<Vec<Symbol>> {
        let norm = name_query.trim().replace("::", ".").to_ascii_lowercase();
        let leaf = norm.rsplit('.').next().unwrap_or(&norm);
        if leaf.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s
             JOIN files f ON f.id = s.file_id
             WHERE lower(s.name) = ?1 OR lower(s.qualified_name) = ?2
             ORDER BY s.is_test ASC, s.exported DESC, f.path ASC, s.start_line ASC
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
             FROM symbols_fts
             WHERE symbols_fts MATCH ?1
             ORDER BY rank ASC
             LIMIT ?2",
        )?;

        let mut merged: HashMap<i64, f64> = HashMap::new();

        // Phase 1: Conjunctive AND search for 2..=4 terms so multi-term matches always surface first
        if clean_terms.len() >= 2 && clean_terms.len() <= 4 {
            let and_expr = clean_terms.join(" AND ");
            if let Ok(rows) = stmt.query_map(params![and_expr, (limit / 2).max(40) as i64], |r| {
                let sid: i64 = r.get(0)?;
                let rank: f64 = r.get(1)?;
                Ok((sid, (-rank).max(0.01) * 1.45))
            }) {
                for r in rows.flatten() {
                    merged.insert(r.0, r.1);
                }
            }
        }

        // Phase 2: Disjunctive OR backfill
        let or_expr = clean_terms.join(" OR ");
        if let Ok(rows) = stmt.query_map(params![or_expr, limit as i64], |r| {
            let sid: i64 = r.get(0)?;
            let rank: f64 = r.get(1)?;
            Ok((sid, (-rank).max(0.01)))
        }) {
            for (sid, sc) in rows.flatten() {
                merged
                    .entry(sid)
                    .and_modify(|prev| {
                        if sc > *prev {
                            *prev = sc;
                        }
                    })
                    .or_insert(sc);
            }
        }

        let mut out: Vec<(i64, f64)> = merged.into_iter().collect();
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out.truncate(limit);
        Ok(out)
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
             FROM files_fts
             WHERE files_fts MATCH ?1
             ORDER BY rank ASC
             LIMIT ?2",
        )?;

        let mut merged: HashMap<i64, f64> = HashMap::new();
        if clean_terms.len() >= 2 && clean_terms.len() <= 4 {
            let and_expr = clean_terms.join(" AND ");
            if let Ok(rows) = stmt.query_map(params![and_expr, (limit / 2).max(25) as i64], |r| {
                let fid: i64 = r.get(0)?;
                let rank: f64 = r.get(1)?;
                Ok((fid, (-rank).max(0.01) * 1.35))
            }) {
                for r in rows.flatten() {
                    merged.insert(r.0, r.1);
                }
            }
        }

        let or_expr = clean_terms.join(" OR ");
        if let Ok(rows) = stmt.query_map(params![or_expr, limit as i64], |r| {
            let fid: i64 = r.get(0)?;
            let rank: f64 = r.get(1)?;
            Ok((fid, (-rank).max(0.01)))
        }) {
            for (fid, sc) in rows.flatten() {
                merged
                    .entry(fid)
                    .and_modify(|prev| {
                        if sc > *prev {
                            *prev = sc;
                        }
                    })
                    .or_insert(sc);
            }
        }

        let mut out: Vec<(i64, f64)> = merged.into_iter().collect();
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out.truncate(limit);
        Ok(out)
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
             FROM files_fts
             WHERE files_fts MATCH ?1
             ORDER BY rank ASC
             LIMIT ?2",
        )?;
        let mut out: Vec<(i64, f64)> = Vec::new();
        if let Ok(rows) = stmt.query_map(params![match_expr, limit as i64], |r| {
            let fid: i64 = r.get(0)?;
            let rank: f64 = r.get(1)?;
            Ok((fid, (-rank).max(0.01)))
        }) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
        Ok(out)
    }

    /// Find candidate files in `files_fts` whose content contains the exact identifier `ident`
    /// (properly splitting `snake_case` into an FTS5 adjacent phrase `"a b c"` so underscores
    /// match SQLite's `unicode61` tokenizer). Used by `dead` to detect value/callback/re-export refs.
    pub fn fts_search_files_for_ident(&self, ident: &str, limit: usize) -> Result<Vec<i64>> {
        let parts: Vec<String> = ident
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_ascii_lowercase())
            .collect();
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        let expr = format!("content_text : \"{}\"", parts.join(" "));
        let mut stmt = self.conn.prepare(
            "SELECT rowid FROM files_fts WHERE files_fts MATCH ?1 LIMIT ?2",
        )?;
        let mut out = Vec::new();
        if let Ok(rows) = stmt.query_map(params![expr, limit as i64], |r| r.get::<_, i64>(0)) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
        Ok(out)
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
            kind: EdgeKind::from_str(&r.get::<_, String>(4)?),
            weight: r.get(5)?,
            line: r.get::<_, Option<i64>>(6)?.map(|x| x as usize),
            detail: r.get(7)?,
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
                "SELECT id, path, language, hash, mtime, line_count, is_test FROM files WHERE id IN ({})",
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

    fn first_symbol_per_file(&self, fids: &[i64]) -> Result<Vec<Symbol>> {
        let mut out = Vec::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.file_id = ?1
             ORDER BY s.start_line ASC
             LIMIT 1",
        )?;
        for &fid in fids {
            if let Some(sym) = stmt.query_row(params![fid], Self::row_to_symbol).optional()? {
                out.push(sym);
            }
        }
        Ok(out)
    }

    fn symbols_by_names_for_types(&self, names: &[String]) -> Result<Vec<Symbol>> {
        let mut out = Vec::new();
        for chunk in names.chunks(200) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
                 FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE s.name IN ({})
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
        let mut out = Vec::new();
        for chunk in ids.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = match kinds_sql {
                Some(kf) => format!(
                    "SELECT src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight, line, detail
                     FROM edges WHERE {} IN ({}) AND kind IN ({})",
                    col, placeholders, kf
                ),
                None => format!(
                    "SELECT src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, weight, line, detail
                     FROM edges WHERE {} IN ({})",
                    col, placeholders
                ),
            };
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), Self::row_to_edge)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    fn resolved_edges_for_raw_calls(
        &self,
        src_fids: &[i64],
        callee_names: &[&str],
        already_loaded_dst_sids: &std::collections::HashSet<i64>,
    ) -> Result<Vec<GraphEdge>> {
        let mut out = Vec::new();
        if src_fids.is_empty() || callee_names.is_empty() {
            return Ok(out);
        }

        // Fast path: look up all `dst_symbol_id`s matching `callee_names` via `idx_symbols_name`
        // and skip any whose incoming edges were already loaded in Step A (e.g. `target.id` itself!).
        // On high-fanin hubs like `Button` (1,477 caller files) or `naive_utc_now` (821 caller files),
        // driving from `dst_symbol_id` avoids scanning 250k+ unrelated outgoing edges!
        let mut dst_sids: Vec<i64> = Vec::new();
        for chunk in callee_names.chunks(300) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT id FROM symbols WHERE name IN ({})", ph);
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
            let edges =
                self.edges_by_id_col("dst_symbol_id", &dst_sids, Some("'calls', 'references'"))?;
            for e in edges {
                if src_set.contains(&e.src_file_id) {
                    out.push(e);
                }
            }
            return Ok(out);
        }

        // Fallback for very generic callee names with >64 definitions: drive from `src_fids`.
        let name_placeholders = vec!["?"; callee_names.len()].join(",");
        for chunk in src_fids.chunks(300) {
            let fid_placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT e.src_file_id, e.dst_file_id, e.src_symbol_id, e.dst_symbol_id, e.kind, e.weight, e.line, e.detail
                 FROM edges e
                 JOIN symbols ds ON ds.id = e.dst_symbol_id
                 WHERE e.src_file_id IN ({})
                   AND e.kind IN ('calls', 'references')
                   AND ds.name IN ({})",
                fid_placeholders, name_placeholders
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
                out.push(r?);
            }
        }
        Ok(out)
    }

    fn find_candidate_symbols_sql(&self, query: &str) -> Result<Vec<Symbol>> {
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
                             WHERE s.file_id IN ({}) AND s.start_line <= ? AND s.end_line >= ?",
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
                .rsplit("::")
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
        let leaf = sym_colon.rsplit("::").next().unwrap_or(&sym_colon);
        let mut exact_stmt = self.conn.prepare(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, s.doc, s.exported, s.is_test
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 COLLATE NOCASE
                OR s.qualified_name = ?2 COLLATE NOCASE
                OR s.name = ?3 COLLATE NOCASE",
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
        use std::collections::HashSet;

        let cand_syms = self.find_candidate_symbols_sql(query)?;
        if cand_syms.is_empty() {
            return Ok(crate::graph::CodeGraph::build(Vec::new(), Vec::new(), Vec::new()));
        }

        let mut sym_map: HashMap<i64, Symbol> = HashMap::new();
        let mut file_map: HashMap<i64, FileRecord> = HashMap::new();
        let mut all_edges: Vec<GraphEdge> = Vec::new();
        let mut seen_edges: HashSet<(i64, i64, Option<i64>, Option<i64>, EdgeKind, Option<usize>, String)> =
            HashSet::new();

        fn push_unique_edges(
            all_edges: &mut Vec<GraphEdge>,
            seen_edges: &mut HashSet<(i64, i64, Option<i64>, Option<i64>, EdgeKind, Option<usize>, String)>,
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

        // Step A: Hydrate candidate incoming symbol & file edges.
        // When `cand_sids.len() == 1`, we already know the exact winning target symbol and only
        // need file-level `imports`/`route_link`/`test_of` (skipping unrelated calls to sibling symbols).
        let cand_sym_in = self.edges_by_id_col("dst_symbol_id", &cand_sids, None)?;
        let file_in_kinds = if cand_sids.len() == 1 {
            "'imports', 'route_link', 'test_of'"
        } else {
            "'imports', 'calls', 'references', 'inherits', 'route_link', 'test_of'"
        };
        let cand_file_in = self.edges_by_id_col("dst_file_id", &cand_fids, Some(file_in_kinds))?;
        let already_loaded_dst_sids: HashSet<i64> = cand_sids.iter().copied().collect();
        push_unique_edges(&mut all_edges, &mut seen_edges, cand_sym_in);
        push_unique_edges(&mut all_edges, &mut seen_edges, cand_file_in);

        // Hydrate files and symbols needed for candidate scoring
        let mut need_fids: HashSet<i64> = cand_fids.iter().copied().collect();
        let mut need_sids: HashSet<i64> = HashSet::new();
        for e in &all_edges {
            need_fids.insert(e.src_file_id);
            need_fids.insert(e.dst_file_id);
            if let Some(sid) = e.src_symbol_id {
                if !sym_map.contains_key(&sid) {
                    need_sids.insert(sid);
                }
            }
            if let Some(sid) = e.dst_symbol_id {
                if !sym_map.contains_key(&sid) {
                    need_sids.insert(sid);
                }
            }
        }
        if !need_fids.is_empty() {
            let fvec: Vec<i64> = need_fids.iter().copied().collect();
            for f in self.files_by_ids(&fvec)? {
                file_map.insert(f.id, f);
            }
        }
        if !need_sids.is_empty() {
            let svec: Vec<i64> = need_sids.iter().copied().collect();
            for s in self.symbols_by_ids(&svec)? {
                sym_map.insert(s.id, s);
            }
        }

        // Identify the exact winning target symbol using `CodeGraph::find_target_symbols` when multiple candidates exist.
        let target = if cand_sids.len() == 1 {
            sym_map.get(&cand_sids[0]).cloned().unwrap()
        } else {
            let probe_graph = crate::graph::CodeGraph::build(
                file_map.values().cloned().collect(),
                sym_map.values().cloned().collect(),
                all_edges.clone(),
            );
            let ranked_targets = probe_graph.find_target_symbols(query);
            let Some(t) = ranked_targets.first().cloned() else {
                return Ok(probe_graph);
            };
            t
        };

        // Step B: Expand ONLY `target`'s bounded multi-hop neighborhood in SQLite!
        let eff_depth = max_depth.clamp(1, 3);
        let mut visited_up: HashSet<i64> = HashSet::new();
        visited_up.insert(target.id);

        // Hop 1 production caller symbols (already in `all_edges` via `cand_sym_in`)
        let mut frontier: Vec<i64> = Vec::new();
        for e in &all_edges {
            if e.dst_symbol_id == Some(target.id)
                && matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                )
            {
                if let Some(src_sid) = e.src_symbol_id {
                    if visited_up.insert(src_sid) {
                        let is_t = sym_map.get(&src_sid).map(|s| s.is_test).unwrap_or(false)
                            || file_map.get(&e.src_file_id).map(|f| f.is_test).unwrap_or(false);
                        if !is_t {
                            frontier.push(src_sid);
                        }
                    }
                }
            }
        }

        // Upstream BFS for Hop 2..=eff_depth and Deeper frontier (Hop eff_depth + 1)
        let up_kinds = "'calls', 'references', 'inherits'";
        let deeper_kinds = "'calls', 'inherits'";
        for hop in 2..=(eff_depth + 1) {
            if frontier.is_empty() {
                break;
            }
            // Cap hub expansion generously above `compute_impact`'s own caps (24/16) to stay tiny & exact;
            // the preview-only deeper pass (`eff_depth + 1`) only needs at most 64 seeds.
            let cap = if hop == eff_depth + 1 { 64 } else { 256 };
            if frontier.len() > cap {
                frontier.truncate(cap);
            }
            let kf = if hop == eff_depth + 1 {
                deeper_kinds
            } else {
                up_kinds
            };
            let hop_edges = self.edges_by_id_col("dst_symbol_id", &frontier, Some(kf))?;
            let mut next_sids: Vec<i64> = Vec::new();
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
            if !missing_fids.is_empty() {
                missing_fids.sort_unstable();
                missing_fids.dedup();
                for f in self.files_by_ids(&missing_fids)? {
                    file_map.insert(f.id, f);
                }
            }
            if !missing_sids.is_empty() {
                missing_sids.sort_unstable();
                missing_sids.dedup();
                for s in self.symbols_by_ids(&missing_sids)? {
                    sym_map.insert(s.id, s);
                }
            }
            for e in &hop_edges {
                if let Some(src_sid) = e.src_symbol_id {
                    if visited_up.insert(src_sid) {
                        let is_t = sym_map.get(&src_sid).map(|s| s.is_test).unwrap_or(false)
                            || file_map.get(&e.src_file_id).map(|f| f.is_test).unwrap_or(false);
                        if !is_t {
                            next_sids.push(src_sid);
                        }
                    }
                }
            }
            push_unique_edges(&mut all_edges, &mut seen_edges, hop_edges);
            frontier = next_sids;
        }

        // Forward BFS (Hop 1..=eff_depth) for `forward_deps` and `forward_chains`
        let mut visited_fwd: HashSet<i64> = HashSet::new();
        visited_fwd.insert(target.id);
        let mut fwd_frontier: Vec<i64> = vec![target.id];
        for _ in 1..=eff_depth {
            if fwd_frontier.is_empty() {
                break;
            }
            let fwd_edges = self.edges_by_id_col("src_symbol_id", &fwd_frontier, Some(up_kinds))?;
            let mut next_fwd: Vec<i64> = Vec::new();
            for e in &fwd_edges {
                if let Some(dst_sid) = e.dst_symbol_id {
                    if visited_fwd.insert(dst_sid) {
                        next_fwd.push(dst_sid);
                    }
                }
            }
            push_unique_edges(&mut all_edges, &mut seen_edges, fwd_edges);
            fwd_frontier = next_fwd;
        }

        // Outgoing file `Imports` from `target.file_id` + related signature types (`find_related_types`)
        push_unique_edges(
            &mut all_edges,
            &mut seen_edges,
            self.edges_by_id_col("src_file_id", &[target.file_id], Some("'imports'"))?,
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

        // File-level `TestOf` edges without `src_symbol_id` need the first symbol of `src_file_id`
        let mut test_file_first_sym_fids: Vec<i64> = Vec::new();
        for e in &all_edges {
            if e.dst_symbol_id == Some(target.id)
                && (e.kind == EdgeKind::TestOf
                    || file_map.get(&e.src_file_id).map(|f| f.is_test).unwrap_or(false))
                && e.src_symbol_id.is_none()
            {
                test_file_first_sym_fids.push(e.src_file_id);
            }
        }
        if !test_file_first_sym_fids.is_empty() {
            test_file_first_sym_fids.sort_unstable();
            test_file_first_sym_fids.dedup();
            for s in self.first_symbol_per_file(&test_file_first_sym_fids)? {
                sym_map.insert(s.id, s);
            }
        }

        // Unresolved same-name diagnostics (`calls_raw` + exact resolved edges at those lines)
        let mut raw_calls: Vec<(i64, String, Option<String>, String, usize)> = Vec::new();
        if direction != crate::model::ImpactDirection::Callees {
            raw_calls = self.raw_calls_for_callees(&[target.name.as_str()])?;
            let is_py_call = target.name == "__call__"
                && file_map
                    .get(&target.file_id)
                    .map(|f| f.language == Language::Python)
                    .unwrap_or(false);
            if is_py_call {
                let mut imp_fids: HashSet<i64> = HashSet::new();
                imp_fids.insert(target.file_id);
                for e in &all_edges {
                    if e.dst_file_id == target.file_id && e.kind == EdgeKind::Imports {
                        imp_fids.insert(e.src_file_id);
                    }
                }
                let imp_vec: Vec<i64> = imp_fids.into_iter().collect();
                raw_calls.extend(self.raw_calls_for_files(&imp_vec)?);
            }

            if !raw_calls.is_empty() {
                let mut raw_fids: Vec<i64> = raw_calls.iter().map(|(fid, _, _, _, _)| *fid).collect();
                raw_fids.sort_unstable();
                raw_fids.dedup();
                let mut check_names: Vec<String> = vec![target.name.clone()];
                if is_py_call {
                    let mut seen_cn: HashSet<String> = HashSet::new();
                    seen_cn.insert(target.name.clone());
                    for (_, _, _, cn, _) in &raw_calls {
                        if seen_cn.insert(cn.clone()) {
                            check_names.push(cn.clone());
                        }
                    }
                }
                let name_refs: Vec<&str> = check_names.iter().map(|s| s.as_str()).collect();
                let res_edges = self.resolved_edges_for_raw_calls(
                    &raw_fids,
                    &name_refs,
                    &already_loaded_dst_sids,
                )?;
                push_unique_edges(&mut all_edges, &mut seen_edges, res_edges);
            }
        }

        // Final hydration of all referenced file IDs and symbol IDs (including `raw_calls` files!)
        let mut final_missing_fids: Vec<i64> = Vec::new();
        let mut final_missing_sids: Vec<i64> = Vec::new();
        for e in &all_edges {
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
        for (fid, _, _, _, _) in &raw_calls {
            if !file_map.contains_key(fid) {
                final_missing_fids.push(*fid);
            }
        }
        if !final_missing_fids.is_empty() {
            final_missing_fids.sort_unstable();
            final_missing_fids.dedup();
            for f in self.files_by_ids(&final_missing_fids)? {
                file_map.insert(f.id, f);
            }
        }
        if !final_missing_sids.is_empty() {
            final_missing_sids.sort_unstable();
            final_missing_sids.dedup();
            for s in self.symbols_by_ids(&final_missing_sids)? {
                sym_map.insert(s.id, s);
            }
        }

        let files: Vec<FileRecord> = file_map.into_values().collect();
        let symbols: Vec<Symbol> = sym_map.into_values().collect();
        Ok(crate::graph::CodeGraph::build(files, symbols, all_edges).with_raw_calls(raw_calls))
    }
}

/// Expand camelCase, PascalCase, snake_case, and path delimiters into space-separated tokens
/// while keeping the original identifier so SQLite FTS5 `porter unicode61` matches both exact
/// code identifiers (`CircularDependencyException`) and stemmed sub-words (`circular dependency`).
fn split_code_tokens(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 2);
    for word in raw.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);

        let chars: Vec<char> = word.chars().collect();
        let mut cur = String::new();
        let mut parts: Vec<String> = Vec::new();
        for i in 0..chars.len() {
            let c = chars[i];
            if c == '_' {
                if cur.len() >= 2 {
                    parts.push(cur.to_ascii_lowercase());
                }
                cur.clear();
                continue;
            }
            if !cur.is_empty() && c.is_ascii_uppercase() {
                let prev = chars[i - 1];
                let next_is_lower = chars
                    .get(i + 1)
                    .map(|x| x.is_ascii_lowercase())
                    .unwrap_or(false);
                if prev.is_ascii_lowercase() || (prev.is_ascii_uppercase() && next_is_lower) {
                    if cur.len() >= 2 {
                        parts.push(cur.to_ascii_lowercase());
                    }
                    cur.clear();
                }
            }
            cur.push(c);
        }
        if cur.len() >= 2 {
            parts.push(cur.to_ascii_lowercase());
        }
        // Emit zero-stripped numeric tokens (`042` -> `42`, `001` -> `1`) so queries like
        // "migration 42" match `042_exact_border.sql` in SQLite FTS5.
        let mut extra_nums: Vec<String> = Vec::new();
        for tok in std::iter::once(word).chain(parts.iter().map(|s| s.as_str())) {
            if tok.len() >= 2 && tok.starts_with('0') && tok.bytes().all(|b| b.is_ascii_digit()) {
                let stripped = tok.trim_start_matches('0');
                if !stripped.is_empty() && !extra_nums.iter().any(|x| x == stripped) {
                    extra_nums.push(stripped.to_string());
                }
            }
        }
        if parts.len() > 1 {
            for p in parts {
                out.push(' ');
                out.push_str(&p);
            }
        }
        for num in extra_nums {
            out.push(' ');
            out.push_str(&num);
        }
    }
    out
}
