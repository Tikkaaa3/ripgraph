//! E4 and E10. Built in the probe copy so query plans use ripgraph's bundled SQLite.
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OpenFlags, Params};
use serde_json::json;
use std::collections::BTreeSet;

fn query(function: &str, prefix: &str) -> Result<String> {
    let source = include_str!("../store.rs");
    let (_, body) = source
        .split_once(function)
        .context("store function changed")?;
    let (_, sql) = body.split_once(prefix).context("query changed")?;
    Ok(format!(
        "{}{}",
        prefix,
        sql.split_once('"').context("SQL end")?.0
    ))
}

fn explain(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<String>> {
    let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let rows = stmt.query_map(args, |r| r.get(3))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn main() -> Result<()> {
    let db = Connection::open_with_flags(
        std::env::args_os().nth(1).context("expected index.db")?,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let dead = query(
        "fn compute_dead_code_sql(",
        "SELECT dst_symbol_id, src_file_id, src_symbol_id, kind,",
    )?;
    let cycles = query(
        "fn load_cycles_graph(",
        "SELECT DISTINCT e.src_file_id, e.dst_file_id, e.kind,",
    )?;
    let old = query(
        "fn find_symbols_by_name_ci(",
        "SELECT s.id, s.file_id, f.path,",
    )?;
    let new = old
        .replace("lower(s.name)", "s.name COLLATE NOCASE")
        .replace("lower(s.qualified_name)", "s.qualified_name COLLATE NOCASE");
    anyhow::ensure!(old != new);
    // Only rows tied on every ORDER BY key can change their order. Include queries
    // matching one row by name and another by qualified_name in the same tie.
    let mut candidates = BTreeSet::new();
    let mut stmt = db.prepare(
        "SELECT lower(a.name), lower(a.qualified_name), lower(b.name), lower(b.qualified_name)
         FROM symbols a JOIN symbols b
         ON a.file_id=b.file_id AND a.start_line=b.start_line AND a.is_test=b.is_test
         AND a.exported=b.exported AND a.id<b.id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (a, qa, b, qb): (String, String, String, String) =
            (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
        if a == b {
            candidates.insert(a.clone());
        }
        if qa == qb || qa.rsplit("::").next() == Some(&b) {
            candidates.insert(qa);
        }
        if qb.rsplit("::").next() == Some(&a) {
            candidates.insert(qb);
        }
    }
    let ids = |sql: &str, name: &str| -> Result<Vec<i64>> {
        let mut stmt = db.prepare_cached(sql)?;
        let leaf = name.rsplit("::").next().unwrap();
        let hits = stmt.query_map(params![leaf, name, -1], |r| r.get(0))?;
        Ok(hits.collect::<rusqlite::Result<_>>()?)
    };
    let mut changed = Vec::new();
    for q in &candidates {
        if ids(&old, q)? != ids(&new, q)? {
            changed.push(q);
        }
    }
    let (files, duplicates): (i64, i64) = db.query_row(
        "SELECT count(*), count(*)-count(DISTINCT hash) FROM files",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    println!(
        "{}",
        json!({
            "sqlite": rusqlite::version(), "files": files, "duplicates": duplicates,
            "dead": explain(&db, &dead, [])?, "cycles": explain(&db, &cycles, [])?,
            "lower": explain(&db, &old, params!["x", "x", 50])?,
            "nocase": explain(&db, &new, params!["x", "x", 50])?,
            "tie_candidates": candidates.len(), "order_changes": changed,
        })
    );
    Ok(())
}
