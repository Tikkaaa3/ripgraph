use ripgraph::{index_repo, run_watch, store::GraphStore, sync_files};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join("a.ts"), "export function alpha() { return 1; }").unwrap();
    fs::write(
        root.join("b.ts"),
        "import {alpha} from './a';\nexport function beta() { return alpha(); }",
    )
    .unwrap();
    dir
}

fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    let out = Command::new(env!("CARGO_BIN_EXE_ripgraph"))
        .current_dir(root)
        .env("RIPGRAPH_STORAGE", "local")
        .env("RIPGRAPH_TIMINGS", "1")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn bulk_wal_space_is_reused_until_last_close() {
    let dir = fixture();
    let store = GraphStore::open(dir.path()).unwrap();
    let wal = store.db_path.with_extension("db-wal");
    // Exceed SQLite's automatic checkpoint threshold, then restart the WAL
    // with a small transaction like the metadata update between bulk writes.
    store.set_meta("bulk", &"x".repeat(8 * 1024 * 1024)).unwrap();
    let bulk_size = fs::metadata(&wal).unwrap().len();
    assert!(bulk_size >= 8 * 1024 * 1024);
    store.set_meta("small", "1").unwrap();
    assert_eq!(fs::metadata(&wal).unwrap().len(), bulk_size);
    drop(store);
    // Without PERSIST_WAL, SQLite checkpoints and removes the WAL/SHM sidecars on last close.
    assert!(
        !wal.exists() || fs::metadata(&wal).unwrap().len() == 0,
        "WAL must be cleaned up on last close"
    );
}

#[test]
fn cli_reopens_both_wals_and_fast_index_checks_skipped_files() {
    let d = fixture();
    let root = d.path();
    let large = root.join("large.ts");
    fs::write(&large, vec![b' '; 1_500_001]).unwrap();
    cli(root, &["index", "--force", "--json"]);
    for db in ["index.db", "index-fts.db"] {
        for suffix in ["wal", "shm"] {
            let sidecar = root.join(format!(".ripgraph/{db}-{suffix}"));
            assert!(
                !sidecar.exists(),
                "sidecar {db}-{suffix} should be cleaned up on last close"
            );
        }
    }
    let out = cli(root, &["index", "--json"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("stat_cache=1"));
    let file = root.join("a.ts");
    fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1700000000))
        .unwrap();
    cli(root, &["index", "--json"]);
    let after_touch = cli(root, &["index", "--json"]);
    assert!(String::from_utf8_lossy(&after_touch.stderr).contains("stat_cache=1"));
    fs::write(large, "export function smaller() {}").unwrap();
    let out = cli(root, &["index", "--json"]);
    let stats: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stats["files_parsed"], 1);
    assert_eq!(stats["files_total"], 3);
    let db = rusqlite::Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let indexes: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name='idx_files_path'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 0);
}

#[test]
fn index_and_watch_detect_same_second_edits_and_directory_changes() {
    let dir = fixture();
    let root = dir.path();
    let a = root.join("a.ts");
    let edit = |tick| {
        fs::write(&a, format!("export function alpha() {{ return {tick}; }}")).unwrap();
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(
                UNIX_EPOCH + Duration::from_secs(1700000000) + Duration::from_millis(tick),
            )
            .unwrap();
    };
    edit(1);
    index_repo(root, 0, true).unwrap();
    edit(2);
    assert_eq!(index_repo(root, 0, false).unwrap().files_parsed, 1);
    edit(3);
    assert_eq!(run_watch(root, 250, Some(1)).unwrap(), 1);
    assert_eq!(run_watch(root, 250, Some(1)).unwrap(), 0);
    fs::write(root.join("extra.ts"), "export const fresh = 1;").unwrap();
    assert_eq!(run_watch(root, 250, Some(1)).unwrap(), 1);
    fs::remove_file(root.join("extra.ts")).unwrap();
    assert_eq!(run_watch(root, 250, Some(1)).unwrap(), 1);
}

#[test]
fn explicit_sync_cannot_hide_new_siblings_or_edits_to_ignore_rules() {
    let dir = fixture();
    let root = dir.path();
    let ignore = root.join(".ignore");
    fs::write(&ignore, "third.ts\n").unwrap();
    fs::write(root.join("third.ts"), "export const c = 1;").unwrap();
    assert_eq!(index_repo(root, 0, true).unwrap().files_total, 2);
    fs::write(&ignore, "# no ignored files\n").unwrap();
    assert_eq!(index_repo(root, 0, false).unwrap().files_total, 3);
    fs::write(root.join("fourth.ts"), "export const d = 2;").unwrap();
    fs::write(root.join("a.ts"), "export function alpha() { return 9; }").unwrap();
    sync_files(root, &["a.ts".into()]).unwrap();
    assert_eq!(index_repo(root, 0, false).unwrap().files_total, 4);
    let db = GraphStore::open(root).unwrap();
    assert_eq!(
        db.find_symbols_by_name_ci("AlPhA", 1).unwrap()[0].name,
        "alpha"
    );
    let plan = db
        .explain_query_plan(
            "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.id IN (
                 SELECT id FROM symbols WHERE name='AlPhA' COLLATE NOCASE
                 UNION
                 SELECT id FROM symbols WHERE qualified_name='Alpha' COLLATE NOCASE
             )",
        )
        .unwrap();
    for index in ["idx_symbols_name_nocase", "idx_symbols_qname_nocase"] {
        assert!(plan.iter().any(|line| line.contains(index)), "{plan:?}");
    }
    assert!(
        !plan.iter().any(|line| line.starts_with("SCAN symbols")),
        "{plan:?}"
    );
    let exact_plan = db
        .explain_query_plan(
            "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.id IN (
                 SELECT id FROM symbols WHERE name COLLATE NOCASE IN ('AlPhA', 'alpha')
                 UNION
                 SELECT id FROM symbols WHERE qualified_name='Alpha' COLLATE NOCASE
             )",
        )
        .unwrap();
    for index in ["idx_symbols_name_nocase", "idx_symbols_qname_nocase"] {
        assert!(
            exact_plan.iter().any(|line| line.contains(index)),
            "{exact_plan:?}"
        );
    }
    assert!(
        !exact_plan.iter().any(|line| line.starts_with("SCAN symbols")),
        "{exact_plan:?}"
    );
}
