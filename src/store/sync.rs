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
                    && crate::callblob::uses_receiver(row.get_ref(1)?.as_blob()?, &types)?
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
        }
        Ok(names.len())
    }

    // Traverse the old inheritance graph before symbol replacement cascades
    // delete its edges. UNION deduplicates cycles and diamonds.
    pub(crate) fn inherited_callers(&self, changed: &[i64]) -> Result<Vec<i64>> {
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; changed.len()].join(",");
        let mut stmt = self.conn.prepare(&format!(
            "WITH RECURSIVE descendants(fid) AS (
                SELECT src_file_id FROM edges WHERE kind='inherits' AND dst_file_id IN ({ph})
                UNION
                SELECT e.src_file_id FROM edges e JOIN descendants d ON e.dst_file_id=d.fid
                WHERE e.kind='inherits'
             ) SELECT fid FROM descendants"
        ))?;
        let mut ids = stmt
            .query_map(rusqlite::params_from_iter(changed), |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        ids.extend(self.file_ids_pointing_to(&ids, &[])?);
        Ok(ids)
    }
}
