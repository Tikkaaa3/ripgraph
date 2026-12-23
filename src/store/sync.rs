use super::GraphStore;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct SyncInputs {
    symbols: HashMap<String, Vec<Definition>>,
    receiver_types: HashMap<String, Vec<(i64, String, String)>>,
    routes: HashSet<(i64, String)>,
}

#[derive(PartialEq)]
struct Definition {
    file: i64,
    qualified_name: String,
    kind: String,
    signature: String,
    exported: bool,
    test: bool,
    module: bool,
}

fn changed_keys<T: PartialEq>(a: &HashMap<String, T>, b: &HashMap<String, T>) -> Vec<String> {
    let mut keys: Vec<_> = a
        .keys()
        .chain(b.keys())
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

impl GraphStore {
    // Keep ownership, multiplicity and declaration order. A set of bare signatures
    // loses changes such as moving the same method between two implementations.
    pub(crate) fn sync_inputs(&self, fids: &[i64]) -> Result<SyncInputs> {
        let mut inputs = SyncInputs::default();
        let mut symbols = self.conn.prepare(
            "SELECT s.name, s.qualified_name, s.kind, s.signature, s.exported, s.is_test, f.is_module
             FROM symbols s JOIN files f ON f.id=s.file_id WHERE s.file_id=?1 ORDER BY s.id")?;
        let mut fields = self.conn.prepare(
            "SELECT owner_type, field_name, field_type FROM field_types WHERE file_id=?1 ORDER BY id")?;
        let mut literals = self.conn.prepare(
            "SELECT DISTINCT value FROM literals JOIN files ON files.id=literals.file_id
             WHERE file_id=?1 AND files.is_test=0",
        )?;
        let mut ids = fids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        for file in ids {
            let mut rows = symbols.query([file])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let def = Definition {
                    file,
                    qualified_name: row.get(1)?,
                    kind: row.get(2)?,
                    signature: row.get(3)?,
                    exported: row.get(4)?,
                    test: row.get(5)?,
                    module: row.get(6)?,
                };
                if crate::model::is_nested_sig(&def.signature) {
                    continue;
                }
                if matches!(def.kind.as_str(), "function" | "method") {
                    if let Some(ret) =
                        crate::resolver::extract_signature_return_type(&def.signature)
                    {
                        inputs
                            .receiver_types
                            .entry(name.clone())
                            .or_default()
                            .push((file, def.qualified_name.clone(), ret));
                    }
                }
                inputs.symbols.entry(name).or_default().push(def);
            }
            let mut rows = fields.query([file])?;
            while let Some(row) = rows.next()? {
                inputs.receiver_types.entry(row.get(1)?).or_default().push((
                    file,
                    row.get(0)?,
                    row.get(2)?,
                ));
            }
            for value in literals.query_map([file], |row| row.get::<_, String>(0))? {
                inputs.routes.insert((file, value?));
            }
        }
        Ok(inputs)
    }

    pub(crate) fn extend_sync_scope(
        &self,
        old: &SyncInputs,
        new: &SyncInputs,
        affected: &mut HashSet<i64>,
    ) -> Result<usize> {
        let names = changed_keys(&old.symbols, &new.symbols);
        affected.extend(self.file_ids_referencing_names(&names)?);

        // A heading with no previous outgoing edge can gain one when a name
        // becomes unambiguous. Match tokens with the resolver's exact rules.
        let mentions: HashSet<_> = names
            .iter()
            .filter(|name| {
                name.len() >= 6
                    && [old, new].iter().any(|inputs| {
                        inputs.symbols.get(*name).is_some_and(|defs| {
                            defs.iter().any(|d| d.exported && d.kind != "heading")
                        })
                    })
            })
            .map(String::as_str)
            .collect();
        if !mentions.is_empty() {
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, name, doc FROM symbols WHERE kind='heading'")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(1)?.as_str()?;
                let doc = row.get_ref(2)?.as_str()?;
                if crate::resolver::mention_tokens(name, doc).any(|s| mentions.contains(s)) {
                    affected.insert(row.get(0)?);
                }
            }
        }

        // A route crossing the fan-out cap changes links between two untouched
        // files. Recompute all peers, including ones left after a deletion.
        let mut changes = HashMap::<&str, isize>::new();
        for (_, value) in old.routes.difference(&new.routes) {
            *changes.entry(value).or_default() -= 1;
        }
        for (_, value) in new.routes.difference(&old.routes) {
            *changes.entry(value).or_default() += 1;
        }
        let mut peers = self.conn.prepare(
            "SELECT DISTINCT file_id FROM literals JOIN files ON files.id=file_id
             WHERE value=?1 AND files.is_test=0",
        )?;
        for (value, delta) in changes {
            if delta == 0 {
                continue;
            }
            let ids = peers
                .query_map([value], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let now = ids.len() as isize;
            let cap = crate::resolver::MAX_ROUTE_FILES as isize;
            if (now > cap) != (now - delta > cap) {
                affected.extend(ids);
            }
        }

        // A changed global type hint can redirect x.method() even when neither
        // the method name nor any existing destination was edited.
        let types = changed_keys(&old.receiver_types, &new.receiver_types);
        if !types.is_empty() {
            let types: HashSet<_> = types.iter().map(String::as_str).collect();
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, blob FROM file_calls WHERE n_calls>0")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let fid = row.get(0)?;
                if !affected.contains(&fid)
                    && crate::callblob::uses_receiver(&super::unpack_blob(row.get_ref(1)?.as_blob()?)?, &types)?
                {
                    affected.insert(fid);
                }
            }
            let mut stmt = self.conn.prepare(
                "SELECT file_id, type_hint FROM bindings
                 WHERE type_hint GLOB '@ret:*' OR type_hint GLOB '@field:*'",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let hint = row.get_ref(1)?.as_str()?;
                if hint
                    .split_once(':')
                    .is_some_and(|(_, name)| types.contains(name))
                {
                    affected.insert(row.get(0)?);
                }
            }
            let mut stmt = self
                .conn
                .prepare("SELECT file_id, blob FROM file_bindings")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let fid = row.get(0)?;
                if !affected.contains(&fid)
                    && super::bindblob::uses_ret_or_field_hint(
                        &super::unpack_blob(row.get_ref(1)?.as_blob()?)?,
                        &types,
                    )?
                {
                    affected.insert(fid);
                }
            }
        }
        Ok(names.len())
    }

    /// The files whose imports may go through the package file (`__init__.py`, `index.ts`) of one of
    /// these folders, directly or through other package files. An import is matched on the
    /// folder's own name, or on `.` or Rust's `super` from inside the folder.
    fn file_ids_importing_packages(&self, mut dirs: HashSet<String>) -> Result<HashSet<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT i.file_id, f.path, i.raw_module FROM imports i JOIN files f ON f.id=i.file_id",
        )?;
        let mut out = HashSet::new();
        let mut seen = dirs.clone();
        while !dirs.is_empty() {
            let names: HashSet<&str> = dirs.iter().filter_map(|d| d.rsplit('/').next()).filter(|n| !n.is_empty()).collect();
            let mut next = HashSet::new();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let file: i64 = row.get(0)?;
                let path = row.get_ref(1)?.as_str()?;
                let module = row.get_ref(2)?.as_str()?;
                let inside = || dirs.iter().any(|d| path.strip_prefix(d.as_str()).is_some_and(|p| d.is_empty() || p.starts_with('/')));
                if out.contains(&file)
                    || !(module.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-'))).any(|part| names.contains(part))
                        || ((module.starts_with('.') || relative_rust(module)) && inside()))
                {
                    continue;
                }
                out.insert(file);
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                if is_package_file(name) && seen.insert(dir.to_owned()) {
                    next.insert(dir.to_owned());
                }
            }
            drop(rows);
            dirs = next;
        }
        Ok(out)
    }

    fn file_ids_importing(&self, fids: &[i64]) -> Result<HashSet<i64>> {
        let imports_code = crate::model::EdgeKind::Imports.as_code().to_string();
        let mut out = HashSet::new();
        for chunk in fids.chunks(400) {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT DISTINCT e.src_file_id FROM edges e WHERE {} AND e.kind = {imports_code}",
                super::edges_into_files_of("e.", &super::numbered_ph(chunk.len()), &imports_code)
            ))?;
            for id in stmt.query_map(rusqlite::params_from_iter(chunk), |r| r.get::<_, i64>(0))? {
                out.insert(id?);
            }
        }
        Ok(out)
    }

    // Traverse the old inheritance graph before symbol replacement cascades
    // delete its edges. UNION deduplicates cycles and diamonds.
    pub(crate) fn inherited_callers(&self, changed: &[i64]) -> Result<Vec<i64>> {
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let inherits_code = crate::model::EdgeKind::Inherits.as_code();
        // A base class is a symbol, so each step goes through the file's symbols
        // (edges are indexed by file only where the symbol id is NULL).
        let mut stmt = self.conn.prepare(&format!(
            "WITH RECURSIVE descendants(fid) AS (
                SELECT e.src_file_id FROM edges e WHERE e.kind={inherits_code} AND {}
                UNION
                SELECT e.src_file_id FROM descendants d
                JOIN symbols s ON s.file_id=d.fid
                JOIN edges e ON e.dst_symbol_id=s.id AND e.kind={inherits_code}
             ) SELECT fid FROM descendants",
            super::edges_into_files_of(
                "e.",
                &super::numbered_ph(changed.len()),
                &inherits_code.to_string()
            )
        ))?;
        let mut ids = stmt
            .query_map(rusqlite::params_from_iter(changed), |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        ids.extend(self.file_ids_pointing_to(&ids, &[])?);
        Ok(ids)
    }
}

// Capture dependencies before replacing symbols or deleting files. Sync and
// incremental index use the same rules, including the expansion limits.
pub(crate) struct ChangeSet {
    before: SyncInputs,
    importers: HashSet<i64>,
    matching: HashMap<i64, bool>,
    deleted: HashSet<i64>,
    stems: Vec<String>,
    packages: HashSet<String>,
    go_dirs: HashSet<String>,
    added: bool,
}

/// Files that stand for their folder: an import names the folder, and what it finds there is
/// often defined in another file.
fn is_package_file(name: &str) -> bool {
    matches!(name, "__init__.py" | "index.ts" | "index.tsx" | "index.js" | "index.jsx" | "mod.rs" | "lib.rs")
}

/// `super::x` and `crate::x` name no folder: the module file above the importing one answers.
fn relative_rust(module: &str) -> bool {
    matches!(module.split("::").next(), Some("super" | "crate" | "self"))
}

impl ChangeSet {
    pub(crate) fn capture(
        store: &GraphStore,
        files: &[super::PreparedParsedFile],
        removed: &[String],
    ) -> Result<Option<Self>> {
        if !(1..=100).contains(&(files.len() + removed.len())) || !store.has_edges()? {
            return Ok(None);
        }
        let matching = store.matching_inputs(files)?;
        let mut changed = Vec::new();
        let mut barrels = Vec::new();
        let mut deleted = HashSet::new();
        let mut stems = Vec::new();
        let mut packages = HashSet::new();
        let mut go_dirs = HashSet::new();
        let mut go_packages = HashSet::new();
        let mut added = false;
        let mut find = store
            .conn
            .prepare_cached("SELECT id FROM files WHERE path=?1")?;
        use rusqlite::OptionalExtension;
        for (rel, removing) in files
            .iter()
            .map(|f| (&f.parsed.rel_path, false))
            .chain(removed.iter().map(|p| (p, true)))
        {
            let id = find
                .query_row([rel], |row| row.get::<_, i64>(0))
                .optional()?;
            let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
            // Coming or going, it changes imports that have no link to the file itself.
            if is_package_file(name) && (removing || id.is_none()) {
                packages.insert(dir.to_owned());
            }
            if let Some(id) = id {
                if removing {
                    deleted.insert(id);
                } else if matching.contains_key(&id) {
                    continue;
                }
                changed.push(id);
                if is_package_file(name) {
                    barrels.push(id);
                }
            } else if !removing {
                added = true;
                if let Some(stem) = std::path::Path::new(rel)
                    .file_stem()
                    .and_then(|v| v.to_str())
                {
                    if !stem.is_empty() {
                        stems.push(stem.to_owned());
                    }
                }
            }
            if rel.ends_with(".go") {
                go_dirs.insert(dir.to_owned());
                if removing || id.is_none() {
                    go_packages.insert(dir.to_owned());
                }
            }
        }
        let mut importers: HashSet<_> = store
            .file_ids_pointing_to(&changed, &barrels)?
            .into_iter()
            .collect();
        importers.extend(store.inherited_callers(&changed)?);
        // A Go import links to every file of the package folder.
        if !go_packages.is_empty() {
            let peers = store.go_file_ids_in_dirs(&go_packages)?;
            if peers.is_empty() {
                packages.extend(go_packages);
            }
            importers.extend(store.file_ids_importing(&peers)?);
        }
        Ok(Some(Self {
            before: store.sync_inputs(&changed)?,
            importers,
            matching,
            deleted,
            stems,
            packages,
            go_dirs,
            added,
        }))
    }

    pub(crate) fn membership_changed(&self) -> bool {
        self.added || !self.deleted.is_empty()
    }

    // None means full resolution. An empty scope is safe only when every
    // edited file also preserves the inputs for its own outgoing edges.
    pub(crate) fn targets(
        self,
        store: &GraphStore,
        files: &[super::PreparedParsedFile],
        timer: Option<&mut crate::StageTimer>,
    ) -> Result<Option<Vec<i64>>> {
        let paths: Vec<_> = files.iter().map(|f| f.parsed.rel_path.as_str()).collect();
        let ids = store.file_ids_for_paths(&paths)?;
        if ids.len() != files.len() {
            return Ok(None);
        }
        let unchanged =
            !self.membership_changed() && ids.iter().all(|id| self.matching.get(id) == Some(&true));
        let changed: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| !self.matching.contains_key(id))
            .collect();
        let mut affected = self.importers;
        if !unchanged {
            affected.extend(ids.iter().copied());
        }
        let delta_names = if changed.is_empty() && self.deleted.is_empty() {
            0
        } else {
            store.extend_sync_scope(&self.before, &store.sync_inputs(&changed)?, &mut affected)?
        };
        if !self.stems.is_empty() {
            affected.extend(store.file_ids_with_imports_matching_stems(&self.stems)?);
        }
        if !self.packages.is_empty() {
            affected.extend(store.file_ids_importing_packages(self.packages)?);
        }
        if !self.go_dirs.is_empty() {
            affected.extend(store.go_file_ids_in_dirs(&self.go_dirs)?);
        }
        affected.retain(|fid| !self.deleted.contains(fid));
        let scoped = unchanged || (1..=1500).contains(&affected.len());
        if let Some(timer) = timer {
            timer.mark(
                "affected_set",
                &[
                    ("scoped", scoped as u128),
                    ("affected_files", affected.len() as u128),
                    ("changed_files", ids.len() as u128),
                    ("delta_names", delta_names as u128),
                    ("matching_interfaces", self.matching.len() as u128),
                ],
            );
        }
        if !scoped {
            return Ok(None);
        }
        let mut targets: Vec<_> = affected.into_iter().collect();
        targets.sort_unstable();
        Ok(Some(targets))
    }
}
