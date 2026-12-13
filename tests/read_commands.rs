use std::fs;
use std::path::Path;

use ripgraph::graph::{CodeGraph, FindFilter};
use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use tempfile::TempDir;

fn write_file(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

fn snapshot_read_outputs(root: &Path) -> Vec<(&'static str, String)> {
    let find_all = FindFilter {
        kind: None,
        path_prefix: None,
        name_contains: None,
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 50,
    };
    let find_unused = FindFilter {
        unused_only: true,
        ..find_all
    };
    vec![
        (
            "find_all",
            ripgraph::run_find(root, &find_all, OutputFormat::Json, false).unwrap(),
        ),
        (
            "find_unused",
            ripgraph::run_find(root, &find_unused, OutputFormat::Json, false).unwrap(),
        ),
        (
            "map",
            ripgraph::run_map(root, None, 2000, OutputFormat::Json, false).unwrap(),
        ),
        (
            "cycles_file",
            ripgraph::run_cycles_with_options(root, "file", false, OutputFormat::Json, false)
                .unwrap(),
        ),
        (
            "cycles_mod",
            ripgraph::run_cycles_with_options(root, "module", false, OutputFormat::Json, false)
                .unwrap(),
        ),
        (
            "arch",
            ripgraph::run_arch_with_options(
                root,
                None,
                2000,
                false,
                false,
                ClassifierBackend::None,
                OutputFormat::Json,
                false,
            )
            .unwrap(),
        ),
        (
            "arch_clusters",
            ripgraph::run_arch_with_options(
                root,
                None,
                2000,
                false,
                true,
                ClassifierBackend::None,
                OutputFormat::Json,
                false,
            )
            .unwrap(),
        ),
        ("report", ripgraph::run_report(root, None, false).unwrap()),
        (
            "dead",
            ripgraph::run_dead_with_limit(
                root,
                None,
                false,
                None,
                50,
                OutputFormat::Json,
                false,
            )
            .unwrap(),
        ),
        (
            "path",
            ripgraph::run_path(root, "entry", "leaf", 6, OutputFormat::Json, false).unwrap(),
        ),
        (
            "slice_sym",
            ripgraph::run_slice(
                root,
                &["helper_a".to_string()],
                1200,
                OutputFormat::Json,
                false,
            )
            .unwrap(),
        ),
    ]
}

fn normalize_ids(s: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(s) else {
        return s.to_string();
    };
    fn scrub(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map.iter_mut() {
                    if k == "id" || k == "file_id" {
                        *val = serde_json::json!(0);
                    } else {
                        scrub(val);
                    }
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr.iter_mut() {
                    scrub(item);
                }
            }
            _ => {}
        }
    }
    scrub(&mut v);
    serde_json::to_string_pretty(&v).unwrap()
}

#[test]
fn q1_q2_read_outputs_match_between_synced_and_fresh_across_edits_and_deletions() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    write_file(
        root,
        "pkg/entry.py",
        "from pkg.mid_a import helper_a\nfrom pkg.mid_b import helper_b\n\ndef entry():\n    return helper_a() + helper_b()\n",
    );
    write_file(
        root,
        "pkg/mid_a.py",
        "from pkg.leaf import leaf\n\ndef helper_a():\n    return leaf()\n\ndef _unused_internal():\n    return 42\n",
    );
    write_file(
        root,
        "pkg/mid_b.py",
        "from pkg.leaf import leaf\nfrom pkg.mid_a import helper_a\n\ndef helper_b():\n    return leaf() + helper_a()\n",
    );
    write_file(
        root,
        "pkg/leaf.py",
        "def leaf():\n    return 1\n",
    );
    write_file(
        root,
        "pkg/extra.py",
        "from pkg.leaf import leaf\n\ndef extra_caller():\n    return leaf()\n",
    );
    write_file(
        root,
        "tests/test_pkg.py",
        "from pkg.mid_a import helper_a\n\ndef test_helper():\n    assert helper_a() == 1\n",
    );

    ripgraph::index_repo(root, 50, true).unwrap();

    // 1. Body-only edit (triggers S0 early cutoff + interface::remap of symbol_caller_stats).
    write_file(
        root,
        "pkg/leaf.py",
        "def leaf():\n    x = 1\n    return x\n",
    );
    ripgraph::sync_files(root, &["pkg/leaf.py".to_string()]).unwrap();

    // 2. Interface-changing edit (drops `helper_b` call to `helper_a`, adds new fn).
    write_file(
        root,
        "pkg/mid_b.py",
        "from pkg.leaf import leaf\n\ndef helper_b():\n    return leaf()\n\ndef helper_b2():\n    return 2\n",
    );
    ripgraph::sync_files(root, &["pkg/mid_b.py".to_string()]).unwrap();

    // 3. File deletion (FK cascade deletes edges from extra.py -> leaf.py).
    fs::remove_file(root.join("pkg/extra.py")).unwrap();
    ripgraph::sync_files(root, &["pkg/extra.py".to_string()]).unwrap();

    // Snapshot all read commands on the synced DB.
    let synced = snapshot_read_outputs(root);

    // Rebuild fresh and verify every read command matches byte-for-byte.
    ripgraph::index_repo(root, 50, true).unwrap();
    let fresh = snapshot_read_outputs(root);

    assert_eq!(synced.len(), fresh.len());
    for ((name_s, out_s), (name_f, out_f)) in synced.iter().zip(fresh.iter()) {
        assert_eq!(name_s, name_f);
        assert_eq!(
            normalize_ids(out_s),
            normalize_ids(out_f),
            "Mismatch between synced and fresh output for command `{}`",
            name_s
        );
    }

    // Also verify Q3 SQL `run_path` matches full-graph `CodeGraph::find_shortest_paths`.
    let store = GraphStore::open(root).unwrap();
    let full_graph = CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    );
    let (gf, gt, gpaths) = full_graph.find_shortest_paths("entry", "leaf", 6).unwrap();
    let json_path: serde_json::Value =
        serde_json::from_str(&ripgraph::run_path(root, "entry", "leaf", 6, OutputFormat::Json, false).unwrap())
            .unwrap();
    assert_eq!(
        json_path["from"].as_str().unwrap(),
        format!("{}:{}", gf.file_path, gf.qualified_name)
    );
    assert_eq!(
        json_path["to"].as_str().unwrap(),
        format!("{}:{}", gt.file_path, gt.qualified_name)
    );
    assert_eq!(json_path["paths"].as_array().unwrap().len(), gpaths.len());
}

#[test]
fn q10_cmd_cache_populates_and_invalidates_on_sync_and_file_roles() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    write_file(root, "src/a.py", "def alpha():\n    return 1\n");
    write_file(
        root,
        "src/b.py",
        "from src.a import alpha\n\ndef beta():\n    return alpha()\n",
    );

    ripgraph::index_repo(root, 50, true).unwrap();

    let rep1 = ripgraph::run_report(root, None, false).unwrap();
    let rep2 = ripgraph::run_report(root, None, false).unwrap();
    assert_eq!(rep1, rep2);

    // Updating `file_roles` bumps `file_roles_gen` so `report` cache invalidates and shows the role.
    {
        let mut store = GraphStore::open(root).unwrap();
        let files = store.all_files().unwrap();
        let a_file = files.iter().find(|f| f.path == "src/a.py").unwrap();
        store
            .upsert_file_roles(&[(
                a_file.path.clone(),
                a_file.hash.clone(),
                "core_domain".to_string(),
                0.95,
            )])
            .unwrap();
    }
    let rep3 = ripgraph::run_report(root, None, false).unwrap();
    assert!(
        rep3.contains("core_domain"),
        "expected report cache to invalidate after upsert_file_roles; got:\n{}",
        rep3
    );

    // Syncing an edit bumps `graph_gen` and invalidates `map`/`find`/`arch`/`path`.
    let map_before = ripgraph::run_map(root, None, 1500, OutputFormat::Json, false).unwrap();
    write_file(
        root,
        "src/a.py",
        "def alpha():\n    return 1\n\ndef gamma():\n    return 2\n",
    );
    ripgraph::sync_files(root, &["src/a.py".to_string()]).unwrap();
    let map_after = ripgraph::run_map(root, None, 1500, OutputFormat::Json, false).unwrap();
    assert_ne!(map_before, map_after);
    assert!(map_after.contains("gamma"));
}
