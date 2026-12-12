use ripgraph::{
    graph::CodeGraph,
    index_repo,
    model::{EdgeKind, GraphEdge, Symbol},
    store::GraphStore,
};
use tempfile::TempDir;

fn call(a: &Symbol, b: &Symbol) -> GraphEdge {
    GraphEdge {
        src_file_id: a.file_id,
        dst_file_id: b.file_id,
        src_symbol_id: Some(a.id),
        dst_symbol_id: Some(b.id),
        kind: EdgeKind::Calls,
        weight: 1.0,
        line: Some(1),
        detail: "direct".into(),
    }
}

#[test]
fn tied_paths_files_and_dead_symbols_ignore_ids() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["b", "a"] {
        std::fs::create_dir(root.join(folder)).unwrap();
        std::fs::write(
            root.join(folder).join("item.rs"),
            "fn zulu() {} fn amber() {}",
        )
        .unwrap();
    }
    std::fs::write(
        root.join("paths.rs"),
        "fn origin() {} fn delta() {} fn charlie() {} fn bravo() {} fn alpha() {} fn finish() {}",
    )
    .unwrap();
    index_repo(root, 0, true).unwrap();
    let db = GraphStore::open(root).unwrap();
    let mut files = db.all_files().unwrap();
    let mut symbols = db.all_symbols().unwrap();
    for _ in 0..2 {
        let find = |n: &str| symbols.iter().find(|s| s.name == n).unwrap();
        let edges = ["delta", "charlie", "bravo", "alpha"]
            .into_iter()
            .flat_map(|n| [call(find("origin"), find(n)), call(find(n), find("finish"))])
            .collect();
        let graph = CodeGraph::build(files.clone(), symbols.clone(), edges);
        let (_, _, paths) = graph.find_shortest_paths("origin", "finish", 3).unwrap();
        assert_eq!(
            paths
                .iter()
                .map(|p| p[1].0.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "bravo", "charlie"]
        );
        let outlines = graph.resolve_file_outlines(&["item.rs".into()]);
        assert_eq!(outlines[0].0.path, "a/item.rs");
        assert_eq!(outlines[0].1[0].name, "amber");
        let dead = graph.find_dead_symbols(Some("a/item.rs"), true, None);
        assert_eq!(
            dead.unused
                .iter()
                .map(|d| d.symbol.name.as_str())
                .collect::<Vec<_>>(),
            ["amber", "zulu"]
        );
        for f in &mut files {
            f.id = 100 - f.id;
        }
        for s in &mut symbols {
            s.id = 100 - s.id;
            s.file_id = 100 - s.file_id;
        }
    }
}

#[test]
fn edge_limit_breaks_ties_by_endpoint_before_trimming() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::write(root.join("src.rs"), "fn origin() {}").unwrap();
    std::fs::write(root.join("dst.rs"), "fn zulu() {} fn amber() {}").unwrap();
    index_repo(root, 0, true).unwrap();
    let mut db = GraphStore::open(root).unwrap();
    let symbols = db.all_symbols().unwrap();
    let find = |n: &str| symbols.iter().find(|s| s.name == n).unwrap();
    let first = call(find("origin"), find("amber"));
    let other = call(find("origin"), find("zulu"));
    for pair in [[other.clone(), first.clone()], [first.clone(), other]] {
        db.replace_edges(&pair).unwrap();
        for fid in [first.src_file_id, first.dst_file_id] {
            let edges = db.edges_for_file_ids(&[fid], 1, &|_| "peer").unwrap();
            assert_eq!(edges[0].dst_symbol_id, first.dst_symbol_id);
        }
    }
}
