use ripgraph::{
    git, index_repo,
    model::EdgeKind,
    store::{GraphStore, ResolvedEdge},
    StageTimer,
};
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

#[test]
fn packed_refs_match_exactly_and_loose_worktree_refs_win() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let common = root.join("common");
    let wt = common.join("worktrees/feature");
    fs::create_dir_all(&wt).unwrap();
    fs::create_dir_all(common.join("refs/heads")).unwrap();
    fs::write(root.join(".git"), "gitdir: common/worktrees/feature\n").unwrap();
    fs::write(wt.join("commondir"), "../..\n").unwrap();
    fs::write(wt.join("HEAD"), "ref: refs/heads/test\n").unwrap();
    for len in [40, 64] {
        let expected = "a".repeat(len);
        let other = "b".repeat(len);
        fs::write(common.join("packed-refs"), format!("# pack-refs with: peeled\n{other} refs/heads/testing\n^{other}\n{expected} refs/heads/test\r\n")).unwrap();
        assert_eq!(git::git_head(root).unwrap(), expected);
        let loose = common.join("refs/heads/test");
        fs::write(&loose, &other).unwrap();
        assert_eq!(git::git_head(root).unwrap(), other);
        fs::remove_file(loose).unwrap();
        fs::write(wt.join("HEAD"), &other).unwrap();
        assert_eq!(git::git_head(root).unwrap(), other);
        fs::write(wt.join("HEAD"), "ref: refs/heads/test\n").unwrap();
    }
}

fn edge(src: i64, dst: i64, kind: EdgeKind, weight: f64) -> ResolvedEdge {
    ResolvedEdge {
        src_file_id: src,
        dst_file_id: dst,
        src_symbol_id: None,
        dst_symbol_id: None,
        kind,
        weight,
        line: Some(2),
        detail: "fixture".into(),
    }
}

#[test]
fn scoped_diff_preserves_duplicates_counts_and_rollback() {
    let dir = tempdir().unwrap();
    for name in ["a.ts", "b.ts"] {
        fs::write(dir.path().join(name), "export const a = 1;").unwrap();
    }
    index_repo(dir.path(), 0, true).unwrap();
    let mut store = GraphStore::open(dir.path()).unwrap();
    let ids = store.file_ids_for_paths(&["a.ts", "b.ts"]).unwrap();
    let (a, b) = (ids[0], ids[1]);
    let db = rusqlite::Connection::open(&store.db_path).unwrap();
    let snapshots = || {
        let mut stmt = db
            .prepare("SELECT id,kind,weight FROM edges ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, f64>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let route = || edge(a, b, EdgeKind::RouteLink, 1.0);
    let co = |w| edge(b, a, EdgeKind::CoChange, w);
    let mut timer = StageTimer::new();
    store
        .with_scoped_edge_writer(&ids, &ids, &mut timer, |w, _| {
            w.write_edges(&[route(), route(), edge(b, a, EdgeKind::Inherits, 1.0)])
        })
        .unwrap();
    store.replace_cochange_edges(&[co(0.1), co(0.2)]).unwrap();
    let initial = snapshots();
    assert_eq!(initial.len(), 5);
    store
        .with_scoped_edge_writer(&[a], &[b], &mut timer, |w, _| {
            w.write_edges(&[route()])?;
            w.write_edges(&[route()])
        })
        .unwrap();
    assert_eq!(initial, snapshots());
    store.replace_cochange_edges(&[co(0.1), co(0.25)]).unwrap();
    store
        .with_scoped_edge_writer(&[a], &[b], &mut timer, |w, _| w.write_edges(&[route()]))
        .unwrap();
    let after = snapshots();
    assert_eq!(after.len(), 4);
    assert!(after.contains(&initial[2]) && after.contains(&initial[3]));
    assert!(!after.contains(&initial[4]));
    assert!(after.contains(&initial[0]) || after.contains(&initial[1]));
    let (_, _, total, _, counts) = store.stats_summary().unwrap();
    assert_eq!(total, 4);
    assert_eq!(
        (
            counts["co_change"],
            counts["route_link"],
            counts["inherits"]
        ),
        (2, 1, 1)
    );
    let err = store.with_scoped_edge_writer(&ids, &ids, &mut timer, |w, _| {
        w.write_edges(&[edge(a, b, EdgeKind::Calls, 0.9)])?;
        anyhow::bail!("abort")
    });
    assert!(err.is_err());
    assert_eq!(after, snapshots());
    assert_eq!(store.edge_count().unwrap(), 4);
    let plan=store.explain_query_plan("SELECT src_file_id, src_symbol_id, dst_symbol_id FROM edges WHERE kind='inherits' AND src_symbol_id IS NOT NULL AND dst_symbol_id IS NOT NULL").unwrap();
    assert!(
        plan.iter().any(|s| s.contains("idx_edges_kind_rare")),
        "{plan:?}"
    );
}

fn run(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ripgraph"))
        .current_dir(root)
        .env("RIPGRAPH_STORAGE", "local")
        .env("RIPGRAPH_TIMINGS", "1")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out);
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn clean_fallback_refreshes_root_and_config_without_hiding_sources() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.ts"), "export const a = 1;").unwrap();
    fs::write(root.join("tsconfig.json"), "{}\n").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    run(root, &["index", "--force", "--json"]);
    fs::write(root.join("scratch.xyz"), "untracked").unwrap();
    let sync = ["sync", "--json"];
    assert!(run(root, &sync).contains("stage=git_status"));
    assert!(run(root, &sync).contains("stage=stat_cache"));
    fs::File::options()
        .write(true)
        .open(root.join("tsconfig.json"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1700000000))
        .unwrap();
    assert!(run(root, &sync).contains("stage=git_status"));
    assert!(run(root, &sync).contains("stage=stat_cache"));
    fs::write(root.join("b.ts"), "export const b = 2;").unwrap();
    run(root, &sync);
    let db = rusqlite::Connection::open(root.join(".ripgraph/index.db")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM files WHERE path='b.ts'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
