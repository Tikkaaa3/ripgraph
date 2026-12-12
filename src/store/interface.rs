//! Hash only data used to resolve graph edges. The first digest describes
//! what peers can see. The second includes file-local inputs and positions.
use super::*;
use std::collections::HashSet;

pub(super) fn signature_inputs(kind: SymbolKind, sig: &str) -> (u16, Option<String>) {
    let mut flags = 0u16;
    if sig.starts_with("@type_checking ") {
        flags |= SYM_FLAG_TYPE_CHECKING;
    }
    if sig.starts_with("@property ") {
        flags |= SYM_FLAG_PROPERTY;
    }
    if sig.starts_with("@setter ") {
        flags |= SYM_FLAG_SETTER;
    }
    if sig.starts_with("@nested ") {
        flags |= SYM_FLAG_NESTED_LOCAL;
    } else if sig.starts_with("@escaping ") {
        flags |= SYM_FLAG_NESTED_LOCAL | SYM_FLAG_ESCAPING;
    }
    if kind != SymbolKind::Method && sig.contains("export default") {
        flags |= SYM_FLAG_EXPORT_DEFAULT;
    }
    if sig.trim_start().starts_with("pub(") {
        flags |= SYM_FLAG_PUB_VIS;
    }
    if sig.starts_with("declare ") {
        flags |= SYM_FLAG_AMBIENT;
    }
    if matches!(kind, SymbolKind::Function | SymbolKind::Method) {
        if crate::resolver::rust_sig_has_self_param(sig) {
            flags |= SYM_FLAG_RUST_SELF_PARAM;
        }
        if (flags & SYM_FLAG_NESTED_LOCAL) == 0 {
            if let Some(rty) = crate::resolver::extract_signature_return_type(sig) {
                return (flags, Some(rty));
            }
        }
    }

    (flags, None)
}

// Shared by the parser-side digest and the resolver. Moving a function into
// a test helper changes visibility even if its qualified name stays the same.
pub(crate) fn nested_test_functions<'a>(
    language: Language,
    test: bool,
    items: impl Iterator<Item = (i64, SymbolKind, usize, usize, &'a str)>,
) -> HashSet<i64> {
    let mut nested = HashSet::new();
    if !test
        || !matches!(
            language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        )
    {
        return nested;
    }
    let mut fns: Vec<_> = items
        .filter(|(_, kind, ..)| matches!(kind, SymbolKind::Function | SymbolKind::Method))
        .collect();
    fns.sort_by_key(|s| (s.2, std::cmp::Reverse(s.3), s.4));
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (id, kind, start, end, _) in fns {
        while open.last().is_some_and(|o| o.1 < start) {
            open.pop();
        }
        if kind == SymbolKind::Function && open.last().is_some_and(|o| o.0 < start && end <= o.1) {
            nested.insert(id);
        }
        open.push((start, end));
    }
    nested
}

#[derive(Clone, Debug)]
pub(crate) struct Fingerprints(pub(super) [u8; 64]);

impl Fingerprints {
    pub(super) fn new(pf: &ParsedFile, setters: &[(String, String)], calls: &[u8]) -> Self {
        let nested = nested_test_functions(
            pf.language,
            pf.is_test,
            pf.symbols.iter().enumerate().map(|(i, s)| {
                (
                    i as i64,
                    s.kind,
                    s.start_line,
                    s.end_line,
                    s.qualified_name.as_str(),
                )
            }),
        );
        let mut public = blake3::Hasher::new();
        let mut local = blake3::Hasher::new();
        // JSON arrays delimit variable length fields. All projections are ordered
        // and contain only strings, integers, booleans and options.
        fn put(h: &mut blake3::Hasher, item: impl serde::Serialize) {
            serde_json::to_writer(h, &item).expect("serializable resolver inputs");
        }
        put(
            &mut public,
            (
                "v1",
                pf.language,
                pf.is_test,
                pf.is_es_module,
                &pf.field_types,
                setters,
            ),
        );
        for (i, s) in pf.symbols.iter().enumerate() {
            put(
                &mut public,
                (
                    "symbol",
                    &s.name,
                    &s.qualified_name,
                    s.kind,
                    s.exported,
                    s.is_test,
                    signature_inputs(s.kind, &s.signature),
                    nested.contains(&(i as i64)),
                    &s.supertypes,
                ),
            );
            put(
                &mut local,
                (
                    s.start_line,
                    s.end_line,
                    (s.kind == SymbolKind::Heading).then_some(&s.doc),
                ),
            );
        }
        for imp in &pf.imports {
            put(
                &mut public,
                ("import", &imp.raw_module, &imp.imported_name, &imp.alias),
            );
            put(&mut local, ("import", imp.line));
        }
        for binding in &pf.local_bindings {
            if matches!(binding.0.as_str(), "<module>" | "@default_export")
                || binding.0.starts_with("@member:")
            {
                put(&mut public, ("binding", binding));
            } else {
                put(&mut local, ("binding", binding));
            }
        }
        // Literal membership can move untouched peers across the route fan-out cap.
        for (value, line) in &pf.literals {
            put(&mut public, ("literal", value));
            put(&mut local, ("literal", line));
        }
        put(&mut local, ("calls", calls.len()));
        local.update(calls);
        let mut bytes = [0; 64];
        bytes[..32].copy_from_slice(public.finalize().as_bytes());
        bytes[32..].copy_from_slice(local.finalize().as_bytes());
        Self(bytes)
    }
}

// Create lazily on the first write to an older index. Absent fingerprints
// take the original dependency walk, including after an upgrade.
pub(super) fn writer<'a>(tx: &'a rusqlite::Transaction<'_>) -> Result<rusqlite::Statement<'a>> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS resolver_inputs (
        file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
        hashes BLOB NOT NULL)",
    )?;
    Ok(tx.prepare("INSERT OR REPLACE INTO resolver_inputs(file_id, hashes) VALUES (?1,?2)")?)
}

pub(super) fn matches(conn: &Connection, id: i64, inputs: &Fingerprints) -> Result<Option<bool>> {
    let mut stmt = conn.prepare_cached("SELECT hashes FROM resolver_inputs WHERE file_id=?1")?;
    let old: Option<Vec<u8>> = stmt.query_row([id], |row| row.get(0)).optional()?;
    Ok(old
        .filter(|old| old.len() == 64 && old[..32] == inputs.0[..32])
        .map(|old| old[32..] == inputs.0[32..]))
}

impl GraphStore {
    pub(crate) fn matching_inputs(
        &self,
        files: &[PreparedParsedFile],
    ) -> Result<HashMap<i64, bool>> {
        let mut matched = HashMap::new();
        if !self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='resolver_inputs')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(matched);
        }
        let mut find = self
            .conn
            .prepare_cached("SELECT id FROM files WHERE path=?1")?;
        for file in files {
            if let Some(id) = find
                .query_row([&file.parsed.rel_path], |row| row.get(0))
                .optional()?
            {
                if let Some(local) = matches(&self.conn, id, &file.fingerprints)? {
                    matched.insert(id, local);
                }
            }
        }
        Ok(matched)
    }
}

// Matching interfaces guarantee identical declaration order. Pairing in that
// order preserves the occurrence number of repeated (qualified name, kind) keys.
pub(super) fn symbol_ids(tx: &Connection, id: i64, pf: &ParsedFile) -> Result<Vec<i64>> {
    let mut stmt = tx.prepare_cached(
        "SELECT id,qualified_name,kind FROM symbols WHERE file_id=?1 ORDER BY id",
    )?;
    let mut rows = stmt.query([id])?;
    let mut ids = Vec::with_capacity(pf.symbols.len());
    for symbol in &pf.symbols {
        let row = rows
            .next()?
            .context("missing symbol for stored interface")?;
        anyhow::ensure!(
            row.get_ref(1)?.as_str()? == symbol.qualified_name
                && row.get_ref(2)?.as_str()? == symbol.kind.as_str(),
            "stored interface does not match symbols"
        );
        ids.push(row.get(0)?);
    }
    anyhow::ensure!(rows.next()?.is_none(), "extra symbol for stored interface");
    Ok(ids)
}

pub(super) fn remap(tx: &Connection, old: i64, new: i64) -> Result<()> {
    for sql in [
        "UPDATE edges SET src_symbol_id=?2 WHERE src_symbol_id=?1",
        "UPDATE edges SET dst_symbol_id=?2 WHERE dst_symbol_id=?1",
    ] {
        tx.prepare_cached(sql)?.execute([old, new])?;
    }
    tx.prepare_cached("DELETE FROM symbols WHERE id=?1")?
        .execute([old])?;
    Ok(())
}
