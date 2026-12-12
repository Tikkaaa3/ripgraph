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

#[test]
fn weighted_communities_survive_permuted_ids_and_edge_order() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for name in ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"] {
        std::fs::write(root.join(format!("{name}.rs")), format!("fn {name}() {{}}")).unwrap();
    }
    index_repo(root, 0, true).unwrap();
    let db = GraphStore::open(root).unwrap();
    let mut files = db.all_files().unwrap();
    let mut symbols = db.all_symbols().unwrap();
    symbols.sort_by(|a, b| a.name.cmp(&b.name));
    for reverse in [false, true] {
        let mut edges = Vec::new();
        for i in 0..6 {
            for j in i + 1..6 {
                for weight in [0.1, 0.2, 0.3, 1e-12] {
                    let mut e = call(&symbols[i], &symbols[j]);
                    e.weight = if i / 3 == j / 3 {
                        weight
                    } else {
                        weight * 0.01
                    };
                    edges.push(e);
                }
            }
        }
        if reverse {
            edges.reverse();
        }
        let graph = CodeGraph::build(files.clone(), symbols.clone(), edges);
        for _ in 0..8 {
            let (clusters, _, _) = graph.detect_louvain_communities(None);
            let mut groups: Vec<_> = clusters
                .into_iter()
                .map(|mut c| {
                    c.files.sort();
                    c.files
                })
                .collect();
            groups.sort();
            assert_eq!(
                groups,
                [
                    ["alpha.rs", "bravo.rs", "charlie.rs"],
                    ["delta.rs", "echo.rs", "foxtrot.rs"]
                ]
            );
        }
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
fn scoped_callers_share_the_compound_component_import_scope() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("item.tsx"),
        "export function MenuItem() { return <li/>; }",
    )
    .unwrap();
    std::fs::write(root.join("menu.tsx"), "import { MenuItem as Entry } from './item';\nexport function Menu() { return <ul/>; }\nMenu.Item = Entry;").unwrap();
    let callers = ["a.tsx", "b.tsx"];
    let source = "import {Menu} from './menu';\nexport function App() { return <Menu.Item/>; }";
    for f in callers {
        std::fs::write(root.join(f), source).unwrap();
    }
    for i in 0..8 {
        std::fs::write(
            root.join(format!("unrelated{i}.tsx")),
            "export const unrelated = 0;",
        )
        .unwrap();
    }
    index_repo(root, 0, true).unwrap();
    let check = || {
        let db = GraphStore::open(root).unwrap();
        let files = db.all_files().unwrap();
        let path = |id| files.iter().find(|f| f.id == id).unwrap().path.as_str();
        let mut hits: Vec<_> = db
            .all_edges()
            .unwrap()
            .into_iter()
            .filter(|e| e.detail == "compound_member_call" && path(e.dst_file_id) == "item.tsx")
            .map(|e| path(e.src_file_id))
            .collect();
        hits.sort();
        assert_eq!(hits, callers);
    };
    check();
    for f in callers {
        std::fs::write(root.join(f), format!("\n{source}")).unwrap();
    }
    ripgraph::sync_files(root, &callers.map(String::from)).unwrap();
    check();
}
