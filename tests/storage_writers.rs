use ripgraph::model::EdgeKind;
use ripgraph::store::GraphStore;
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::fs;
use tempfile::tempdir;

#[test]
fn edge_kind_codes_match_binary_string_order() {
    let all = [
        EdgeKind::Calls,
        EdgeKind::CoChange,
        EdgeKind::DocMentions,
        EdgeKind::Imports,
        EdgeKind::Inherits,
        EdgeKind::References,
        EdgeKind::RouteLink,
        EdgeKind::TestOf,
    ];
    for (i, &kind) in all.iter().enumerate() {
        assert_eq!(kind.as_code(), i as i64);
        assert_eq!(EdgeKind::from_code(i as i64), kind);
        if i > 0 {
            assert!(
                all[i - 1].as_str() < kind.as_str(),
                "codes must follow BINARY string order: {} vs {}",
                all[i - 1].as_str(),
                kind.as_str()
            );
        }
    }
}

#[test]
fn fts_bulk_settings_match_default_vocab_and_restore_defaults() {
    let build = |bulk_tuned: bool| {
        let dir = tempdir().unwrap();
        let path = dir.path().join("fts.db");
        let mut conn = Connection::open(&path).unwrap();
        conn.execute_batch(if bulk_tuned {
            "PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF; PRAGMA mmap_size = 0;"
        } else {
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;"
        })
        .unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE symbols_fts USING fts5(
                name_text, path_text, sig_text, doc_text, body_text,
                tokenize = 'porter unicode61',
                content = '',
                contentless_delete = 1
            );",
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        if bulk_tuned {
            tx.execute_batch(
                "INSERT INTO symbols_fts(symbols_fts, rank) VALUES('automerge', 0);
                 INSERT INTO symbols_fts(symbols_fts, rank) VALUES('crisismerge', 64);
                 INSERT INTO symbols_fts(symbols_fts, rank) VALUES('hashsize', 16777216);",
            )
            .unwrap();
        }
        {
            let mut stmt = tx
                .prepare("INSERT INTO symbols_fts(rowid, name_text, path_text, sig_text, doc_text, body_text) VALUES (?1,?2,?3,?4,?5,?6)")
                .unwrap();
            for i in 1..=2000i64 {
                stmt.execute(rusqlite::params![
                    i,
                    format!("handle_order_{i} OrderService"),
                    format!("src/service/mod_{}.rs", i % 40),
                    format!("pub fn handle_order_{i}(ctx: Context) -> Result<Order>"),
                    format!("Processes customer order batch {}", i % 17),
                    format!("validate_order compute_total save_ledger retry_queue_{}", i % 29),
                ])
                .unwrap();
            }
        }
        if bulk_tuned {
            tx.execute_batch(
                "INSERT INTO symbols_fts(symbols_fts, rank) VALUES('automerge', 4);
                 INSERT INTO symbols_fts(symbols_fts, rank) VALUES('crisismerge', 16);
                 INSERT INTO symbols_fts(symbols_fts, rank) VALUES('hashsize', 1048576);",
            )
            .unwrap();
        }
        tx.commit().unwrap();
        if bulk_tuned {
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
                .unwrap();
        }
        let jmode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(jmode.to_ascii_lowercase(), "wal");

        conn.execute_batch("CREATE VIRTUAL TABLE v_inst USING fts5vocab(symbols_fts, instance);")
            .unwrap();
        let vocab: Vec<(String, i64, String, i64)> = {
            let mut s = conn
                .prepare("SELECT term, doc, col, offset FROM v_inst ORDER BY term, doc, col, offset")
                .unwrap();
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        let scores: Vec<(i64, u64)> = {
            let mut s = conn
                .prepare("SELECT rowid, bm25(symbols_fts) FROM symbols_fts WHERE symbols_fts MATCH 'order OR ledger' ORDER BY bm25(symbols_fts), rowid LIMIT 50")
                .unwrap();
            s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?.to_bits())))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        (vocab, scores)
    };

    let (v_default, s_default) = build(false);
    let (v_bulk, s_bulk) = build(true);
    assert!(!v_default.is_empty());
    assert_eq!(v_default, v_bulk);
    assert_eq!(s_default, s_bulk);
}

#[test]
fn schema_v45_drops_unused_indexes_keeps_autoincrement_only_on_files_symbols_and_preserves_resolver_plans() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("lib.ts"),
        "export class Base { run() { return 1; } }\nexport function helper() { const x = new Base(); return x.run(); }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app.ts"),
        "import { Base, helper } from './lib';\nexport class Child extends Base {}\nexport function main() { const c = new Child(); return helper() + c.run(); }\n",
    )
    .unwrap();
    ripgraph::index_repo(dir.path(), 0, true).unwrap();

    let mut store = GraphStore::open(dir.path()).unwrap();
    let conn = Connection::open(&store.db_path).unwrap();

    // W8: idx_symbols_qname dropped; nocase index remains.
    let indexes: BTreeSet<String> = {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='index'")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert!(!indexes.contains("idx_symbols_qname"), "{indexes:?}");
    assert!(!indexes.contains("idx_call_names_file"), "{indexes:?}");
    assert!(!indexes.contains("idx_bindings_file_scope"), "{indexes:?}");
    assert!(indexes.contains("idx_symbols_qname_nocase"));
    assert!(indexes.contains("idx_call_names_name"));
    assert!(indexes.contains("idx_bindings_file"));

    // W4: AUTOINCREMENT kept only on files and symbols.
    let seq_tables: BTreeSet<String> = {
        let mut stmt = conn.prepare("SELECT name FROM sqlite_sequence").unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        seq_tables,
        ["files".to_string(), "symbols".to_string()]
            .into_iter()
            .collect()
    );

    // W4: call_names WITHOUT ROWID uses its primary key for file_id lookups.
    let cn_plan = store
        .explain_query_plan("SELECT callee_name FROM call_names WHERE file_id = 1")
        .unwrap();
    assert!(
        cn_plan.iter().any(|l| l.contains("PRIMARY KEY")),
        "{cn_plan:?}"
    );

    // W2: FTS5 config restored to default merge/hash values and WAL journal mode.
    let fts = Connection::open(dir.path().join(".ripgraph/index-fts.db")).unwrap();
    let fts_jmode: String = fts
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_jmode.to_ascii_lowercase(), "wal");
    for tbl in ["symbols_fts_config", "files_fts_config"] {
        let cfg: std::collections::HashMap<String, String> = {
            let mut s = fts
                .prepare(&format!("SELECT k, CAST(v AS TEXT) FROM {tbl}"))
                .unwrap();
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(cfg.get("automerge").map(String::as_str), Some("4"), "{tbl}: {cfg:?}");
        assert_eq!(cfg.get("crisismerge").map(String::as_str), Some("16"), "{tbl}: {cfg:?}");
        assert_eq!(cfg.get("hashsize").map(String::as_str), Some("1048576"), "{tbl}: {cfg:?}");
    }

    // W7: Every query used by full resolution has identical EXPLAIN QUERY PLAN with or without secondary ingest indexes.
    let resolver_queries = [
        "SELECT id, path, language, hash, mtime, line_count, is_test, is_module FROM files",
        "SELECT id, file_id, name, qualified_name, kind, start_line, end_line, signature, doc, exported, is_test FROM symbols",
        "SELECT file_id, scope_qname, var_name, type_hint FROM bindings",
        "SELECT file_id, raw_module, imported_name, alias, line FROM imports",
        "SELECT file_id, owner_type, field_name, field_type FROM field_types",
        "SELECT file_id, symbol_qname, supertype_name FROM supertypes",
        "SELECT caller_qname, callee_name FROM py_prop_sets ORDER BY rowid",
        "SELECT file_id, blob FROM file_calls WHERE file_id BETWEEN 1 AND 2000 ORDER BY file_id",
        "SELECT file_id, blob FROM file_bindings WHERE file_id BETWEEN 1 AND 2000 ORDER BY file_id",
        "SELECT file_id, value, line FROM literals",
    ];
    let with_idx: Vec<Vec<String>> = resolver_queries
        .iter()
        .map(|q| store.explain_query_plan(q).unwrap())
        .collect();
    store.drop_ingest_indexes().unwrap();
    let without_idx: Vec<Vec<String>> = resolver_queries
        .iter()
        .map(|q| store.explain_query_plan(q).unwrap())
        .collect();
    assert_eq!(with_idx, without_idx);
    store.create_ingest_indexes().unwrap();
}

#[test]
fn bulk_deferred_index_with_520_files_exercises_overlap_checkpoint_and_batches() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("src/core.ts"),
        "export class Core { ping() { return 42; } }\nexport function makeCore(): Core { return new Core(); }\n",
    )
    .unwrap();
    for i in 0..520 {
        fs::write(
            dir.path().join(format!("src/mod_{i:03}.ts")),
            format!(
                "import {{ makeCore }} from './core';\nexport function run_{i}() {{ const c = makeCore(); return c.ping(); }}\n"
            ),
        )
        .unwrap();
    }

    let stats = ripgraph::index_repo(dir.path(), 0, true).unwrap();
    assert_eq!(stats.files_total, 521);
    assert!(stats.edges_total >= 520 * 2);

    let store = GraphStore::open(dir.path()).unwrap();
    assert_eq!(store.edge_count().unwrap(), stats.edges_total);
    let edges = store.all_edges().unwrap();
    assert_eq!(edges.len(), stats.edges_total);
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Imports));
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Calls));

    // Verify FTS search works after W2 MEMORY->WAL transition.
    let fts_hits = store
        .fts_search_symbols(&["makecore".to_string()], 10)
        .unwrap();
    assert!(!fts_hits.is_empty());

    // Verify PRAGMA foreign_key_check is clean.
    let conn = Connection::open(&store.db_path).unwrap();
    assert!(!conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
}
