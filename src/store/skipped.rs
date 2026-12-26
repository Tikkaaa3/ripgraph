use super::{bump_graph_gen_in_tx, GraphStore};
use crate::model::Language;
use crate::skipped::{name_hash, SkippedFile};
use anyhow::Result;
use rusqlite::params;
use std::collections::HashMap;

impl GraphStore {
    /// Path → (mtime_ns, size) of every file the index left out.
    pub(crate) fn skipped_file_stats(&self) -> Result<HashMap<String, (i64, i64)>> {
        let mut st = self.conn.prepare("SELECT path, mtime_ns, size FROM skipped_files")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record `files` as skipped and forget the `gone` paths.
    pub(crate) fn update_skipped_files(&mut self, mut files: Vec<SkippedFile>, gone: &[String]) -> Result<()> {
        // A file without new names is unchanged: its row already says everything.
        files.retain(|f| f.names.is_some());
        if files.is_empty() && gone.is_empty() {
            return Ok(());
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let tx = self.conn.transaction()?;
        {
            let mut del_names = tx.prepare(
                "DELETE FROM skipped_names WHERE file IN (SELECT id FROM skipped_files WHERE path = ?1)",
            )?;
            let mut del = tx.prepare("DELETE FROM skipped_files WHERE path = ?1")?;
            for path in gone.iter().chain(files.iter().map(|f| &f.path)) {
                del_names.execute([path])?;
                del.execute([path])?;
            }
            let mut add = tx.prepare(
                "INSERT INTO skipped_files (path, language, reason, size, mtime_ns) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut add_name = tx.prepare("INSERT INTO skipped_names (name, file) VALUES (?1, ?2)")?;
            for f in &files {
                add.execute(params![f.path, f.language.as_str(), f.reason.as_str(), f.size, f.mtime_ns])?;
                let id = tx.last_insert_rowid();
                for name in f.names.iter().flatten() {
                    add_name.execute(params![name, id])?;
                }
            }
        }
        bump_graph_gen_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Skipped files that call something with one of `names` and could reach a symbol of `language`.
    pub(crate) fn skipped_files_calling(&self, names: &[&str], language: Language) -> Result<Vec<String>> {
        let mut st = self.conn.prepare_cached(
            "SELECT f.path, f.language FROM skipped_names n JOIN skipped_files f ON f.id = n.file
             WHERE n.name = ?1",
        )?;
        let mut out: Vec<String> = Vec::new();
        for name in names {
            let mut rows = st.query([name_hash(name)])?;
            while let Some(r) = rows.next()? {
                if Language::from_str(r.get_ref(1)?.as_str()?).can_call(language) {
                    out.push(r.get(0)?);
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }
}
