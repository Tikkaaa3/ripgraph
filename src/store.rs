use crate::model::{EdgeKind, FileRecord, GraphEdge, Language, ParsedFile, Symbol, SymbolKind};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: &str = "10";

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
            ",
        )?;

        let store = Self { conn, db_path };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;

        let cur_ver = self.get_meta("schema_version")?;
        if cur_ver.as_deref() != Some(SCHEMA_VERSION) {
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
                DELETE FROM meta WHERE key IN ('git_head', 'cochange_pairs');
                PRAGMA foreign_keys = ON;
                ",
            )?;
        }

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
            CREATE INDEX IF NOT EXISTS idx_symbols_qname ON symbols(qualified_name);
            CREATE INDEX IF NOT EXISTS idx_calls_callee ON calls_raw(callee_name);
            CREATE INDEX IF NOT EXISTS idx_bindings_file_scope ON bindings(file_id, scope_qname);
            CREATE INDEX IF NOT EXISTS idx_field_types_name ON field_types(field_name);
            CREATE INDEX IF NOT EXISTS idx_edges_src_file ON edges(src_file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_file ON edges(dst_file_id);
            CREATE INDEX IF NOT EXISTS idx_edges_src_sym ON edges(src_symbol_id);
            CREATE INDEX IF NOT EXISTS idx_edges_dst_sym ON edges(dst_symbol_id);
            CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(kind);
            CREATE INDEX IF NOT EXISTS idx_literals_val ON literals(value);

            CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
                symbol_id UNINDEXED,
                name_text,
                path_text,
                sig_text,
                doc_text,
                body_text,
                tokenize = 'porter unicode61'
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
                file_id UNINDEXED,
                path_text,
                content_text,
                tokenize = 'porter unicode61'
            );

            CREATE TABLE IF NOT EXISTS file_roles (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                role TEXT NOT NULL,
                confidence REAL NOT NULL
            );
            ",
        )?;

        self.set_meta("schema_version", SCHEMA_VERSION)?;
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
                    "DELETE FROM symbols_fts WHERE symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)",
                    params![id],
                )?;
                tx.execute("DELETE FROM files_fts WHERE file_id = ?1", params![id])?;
                tx.execute("DELETE FROM files WHERE id = ?1", params![id])?;
                removed += 1;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    pub fn upsert_parsed_files(&mut self, parsed_files: &[ParsedFile]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for pf in parsed_files {
            let old_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM files WHERE path = ?1",
                    params![pf.rel_path],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = old_id {
                tx.execute(
                    "DELETE FROM symbols_fts WHERE symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)",
                    params![id],
                )?;
                tx.execute("DELETE FROM files_fts WHERE file_id = ?1", params![id])?;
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
                    "INSERT INTO symbols_fts (symbol_id, name_text, path_text, sig_text, doc_text, body_text)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                let mut sup_stmt = tx.prepare_cached(
                    "INSERT INTO supertypes (file_id, symbol_qname, supertype_name) VALUES (?1, ?2, ?3)",
                )?;
                let path_tokens = split_code_tokens(&pf.rel_path);
                let file_content_tokens = split_code_tokens(&pf.file_fts_text);
                tx.execute(
                    "INSERT INTO files_fts (file_id, path_text, content_text) VALUES (?1, ?2, ?3)",
                    params![file_id, &path_tokens, &file_content_tokens],
                )?;
                for s in &pf.symbols {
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
                    let name_tokens = split_code_tokens(&format!("{} {}", s.name, s.qualified_name));
                    let sig_tokens = split_code_tokens(&s.signature);
                    let body_tokens = split_code_tokens(&s.body_snippet);
                    fts_stmt.execute(params![
                        sym_id,
                        name_tokens,
                        &path_tokens,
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
        let tx = self.conn.transaction()?;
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
        tx.commit()?;
        Ok(())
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

        // Column weights: symbol_id=0, name=10.0, path=3.0, sig=4.5, doc=3.0, body=2.2
        let mut stmt = self.conn.prepare(
            "SELECT symbol_id, bm25(symbols_fts, 0.0, 10.0, 3.0, 4.5, 3.0, 2.2) AS rank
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

        // Column weights: file_id=0, path=5.0, content=1.5
        let mut stmt = self.conn.prepare(
            "SELECT file_id, bm25(files_fts, 0.0, 5.0, 1.5) AS rank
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
            "SELECT file_id, bm25(files_fts, 0.0, 6.0, 2.5) AS rank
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
            "SELECT file_id FROM files_fts WHERE files_fts MATCH ?1 LIMIT ?2",
        )?;
        let mut out = Vec::new();
        if let Ok(rows) = stmt.query_map(params![expr, limit as i64], |r| r.get::<_, i64>(0)) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
        Ok(out)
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
