use rusqlite::Connection;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn run(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_ripgraph"))
        .args(args)
        .env("RIPGRAPH_STORAGE", "local")
        .env("RIPGRAPH_TIMINGS", "1")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn db(root: &Path) -> Connection {
    Connection::open(root.join(".ripgraph/index.db")).unwrap()
}

fn fixture() -> tempfile::TempDir {
    let d = tempdir().unwrap();
    fs::write(
        d.path().join("target.ts"),
        "export function target() { return 1; }\n",
    )
    .unwrap();
    fs::write(
        d.path().join("caller.ts"),
        "import {target} from './target';\nexport function caller() { return target(); }\n",
    )
    .unwrap();
    run(d.path(), &["index", "--force", "--json"]);
    d
}

fn inbound(root: &Path) -> (i64, i64, usize) {
    let c = db(root);
    assert!(!c
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
    c.query_row(
        "SELECT e.id,s.id,s.start_line FROM edges e JOIN symbols s ON e.dst_symbol_id=s.id
          JOIN symbols caller ON caller.id=e.src_symbol_id
          WHERE e.kind=0 AND s.name='target' AND caller.name='caller'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize)),
    )
    .unwrap()
}

#[test]
fn matching_interfaces_remap_incoming_calls_and_refresh_fts() {
    for args in [vec!["sync", "target.ts", "--json"], vec!["index", "--json"]] {
        let d = fixture();
        let root = d.path();
        let before = inbound(root);
        fs::write(
            root.join("target.ts"),
            "export function target() { return 12345; }\n",
        )
        .unwrap();
        let log = run(root, &args);
        assert!(
            log.contains("stage=resolver_load ms=0") && log.contains("skipped=1"),
            "{log}"
        );
        let after = inbound(root);
        assert_eq!(before.0, after.0);
        assert_ne!(before.1, after.1);
        let fts = Connection::open(root.join(".ripgraph/index-fts.db")).unwrap();
        let count = |id: i64| {
            fts.query_row(
                "SELECT count(*) FROM symbols_fts WHERE rowid=?1",
                [id],
                |r| Ok(r.get::<_, i64>(0)? as usize),
            )
            .unwrap()
        };
        assert_eq!((count(before.1), count(after.1)), (0, 1));
        drop(fts);
        fs::write(
            root.join("target.ts"),
            "\n\nexport function target() { return 12345; }\n",
        )
        .unwrap();
        let log = run(root, &args);
        assert!(
            !log.lines()
                .any(|l| l.contains("stage=resolver_load") && l.contains("skipped=1")),
            "{log}"
        );
        if args[0] == "sync" {
            assert!(
                log.contains("affected_files=1") && log.contains("matching_interfaces=1"),
                "{log}"
            );
        }
        let shifted = inbound(root);
        assert_eq!((after.0, 3), (shifted.0, shifted.2));
    }
}

#[test]
fn local_call_change_replaces_only_outgoing_edges() {
    let d = fixture();
    let root = d.path();
    let edit = |name: &str| {
        fs::write(root.join("target.ts"),format!("function one() {{ return 1; }}\nfunction two() {{ return 2; }}\nexport function target() {{ return {name}(); }}\n")).unwrap()
    };
    edit("one");
    run(root, &["index", "--force", "--json"]);
    let old = inbound(root);
    edit("two");
    let log = run(root, &["sync", "target.ts", "--json"]);
    assert!(
        log.contains("affected_files=1") && log.contains("matching_interfaces=1"),
        "{log}"
    );
    assert_eq!(old.0, inbound(root).0);
    let dst:String=db(root).query_row("SELECT b.name FROM edges e JOIN symbols a ON a.id=e.src_symbol_id JOIN symbols b ON b.id=e.dst_symbol_id WHERE e.kind=0 AND a.name='target'",[],|r|r.get(0)).unwrap();
    assert_eq!(dst, "two");
}

#[test]
fn changed_interface_or_missing_hash_uses_conservative_scope() {
    let d = fixture();
    let root = d.path();
    db(root)
        .execute_batch("DROP TABLE resolver_inputs")
        .unwrap();
    fs::write(
        root.join("target.ts"),
        "export function target() { return 123456; }\n",
    )
    .unwrap();
    let log = run(root, &["sync", "target.ts", "--json"]);
    assert!(
        log.contains("matching_interfaces=0") && log.contains("affected_files=2"),
        "{log}"
    );
    inbound(root);
    fs::write(
        root.join("target.ts"),
        "export function replacement() { return 1; }\n",
    )
    .unwrap();
    run(root, &["index", "--json"]);
    let c = db(root);
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM symbols WHERE name='target'",
            [],
            |r| Ok(r.get::<_, i64>(0)? as usize)
        )
        .unwrap(),
        0
    );
    assert!(!c
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
}

#[test]
fn incrementally_added_and_removed_files_update_counts() {
    let d = fixture();
    let root = d.path();
    let counts = || {
        let c = db(root);
        let actual: i64 = c
            .query_row("SELECT count(*) FROM edges", [], |r| r.get(0))
            .unwrap();
        let stored: i64 = c
            .query_row("SELECT sum(n) FROM edge_kind_counts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(actual, stored);
        actual
    };
    let original = counts();
    fs::copy(root.join("caller.ts"), root.join("second.ts")).unwrap();
    run(root, &["index", "--json"]);
    assert!(counts() > original);
    fs::remove_file(root.join("second.ts")).unwrap();
    run(root, &["index", "--json"]);
    assert_eq!(counts(), original);
}
