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

fn impact(root: &Path, name: &str, format: OutputFormat) -> String {
    ripgraph::run_impact(root, name, None, 2, 40, 3000, ClassifierBackend::None, format, false).unwrap()
}

#[test]
fn an_empty_answer_that_is_not_proven_says_that_callers_are_unknown() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "a.py", "class Box:\n    def seal(self):\n        return 1\n\n\ndef lonely():\n    return 2\n");
    write_file(root, "b.py", "def run(it):\n    return it.seal()\n");
    ripgraph::index_repo(root, 50, true).unwrap();

    let out = impact(root, "Box.seal", OutputFormat::Xml);
    assert!(out.contains("callers=\"unknown\"") && out.contains("prod_hop1=\"0\""), "{out}");
    let (said, sites) = (out.find("No caller was proven").unwrap(), out.find("b.py: L2").unwrap());
    assert!(said < sites && sites < out.find("<target").unwrap_or(usize::MAX), "{out}");
    assert_eq!(out.matches("<unresolved_same_name").count(), 1, "{out}");
    assert!(impact(root, "Box.seal", OutputFormat::Markdown).contains("callers: unknown"));
    assert!(impact(root, "Box.seal", OutputFormat::Json).contains("\"callers\": \"unknown\""));
    // One JSON line for each name of `--stdin` says the same.
    let mut lines = Vec::new();
    let names = ["Box.seal".to_string(), "lonely".to_string()];
    let (none, json) = (ClassifierBackend::None, OutputFormat::Json);
    ripgraph::run_impact_stream(root, &names, None, ripgraph::graph::ImpactOptions::new(2), 40, 3000, none, json, false, &mut lines).unwrap();
    let lines: Vec<serde_json::Value> = String::from_utf8(lines).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((&lines[0]["callers"], &lines[0]["query"]), (&serde_json::json!("unknown"), &serde_json::json!("Box.seal")));
    assert!(lines[1].get("callers").is_none() && lines[1]["report"]["coverage"] == "exact", "{}", lines[1]);

    // Nothing else can call it: the empty answer is a result.
    for format in [OutputFormat::Xml, OutputFormat::Markdown, OutputFormat::Json] {
        let out = impact(root, "lonely", format);
        assert!(out.contains("exact") && !out.contains("unknown") && !out.contains("No caller was proven"), "{out}");
    }
}

#[test]
fn every_other_definition_of_a_name_is_counted() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    for i in 0..12 {
        write_file(root, &format!("m{i:02}.py"), &format!("class C{i}:\n    def seal(self):\n        return {i}\n"));
    }
    for i in 0..5 {
        write_file(root, &format!("n{i}.py"), &format!("class D{i}:\n    def close(self):\n        return {i}\n"));
    }
    ripgraph::index_repo(root, 50, true).unwrap();
    let out = impact(root, "seal", OutputFormat::Xml);
    assert!(out.contains("+3 more in 3 files: "), "{out}");
    assert!(!impact(root, "close", OutputFormat::Xml).contains(" more in "));
}

#[test]
fn the_exact_spelling_of_a_name_comes_first() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "docs/guide.md", "# get\n\nText.\n");
    write_file(root, "src/a.py", "class Get:\n    pass\n\n\ndef one():\n    Get()\n\n\ndef two():\n    Get()\n");
    write_file(root, "tests/test_a.py", "def get():\n    return 1\n\n\ndef test_get():\n    assert get() == 1\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let slice = |name: &str| {
        ripgraph::run_slice(root, &[name.to_string()], 3000, OutputFormat::Xml, false).unwrap()
    };
    assert!(impact(root, "get", OutputFormat::Xml).contains("target=\"tests/test_a.py:get\""));
    assert!(slice("get").contains("def get()"), "{}", slice("get"));
    assert!(impact(root, "Get", OutputFormat::Xml).contains("target=\"src/a.py:Get\""));
    assert!(slice("Get").contains("class Get"), "{}", slice("Get"));
    // No symbol is spelled like this: both are candidates and the one with production callers wins.
    assert!(impact(root, "GET", OutputFormat::Xml).contains("target=\"src/a.py:Get\""));
}

#[test]
fn a_constant_whose_value_calls_the_target_is_the_caller() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "src/factory.ts", "export class Factory {\n  make() {\n    return 1;\n  }\n}\n");
    write_file(root, "src/shared.ts", "import { Factory } from './factory';\n\nexport const f = new Factory();\nnew Factory();\n");
    write_file(root, "src/use.ts", "import { f } from './shared';\nexport function run() {\n  return f.make();\n}\n");
    write_file(root, "tests/use.spec.ts", "import { f } from '../src/shared';\nit('runs', () => {\n  f.make();\n});\n");
    ripgraph::index_repo(root, 50, true).unwrap();

    let out = impact(root, "Factory", OutputFormat::Xml);
    // The call outside every constant is one of the file.
    assert!(out.contains("    f (L3-3): L3\n") && out.contains("    <module>: L4\n"), "{out}");
    assert!(out.contains("src/shared.ts:f (L3)\n    imported by 1 file: src/use.ts\n    imported by 1 test file: tests/use.spec.ts\n"), "{out}");
    assert!(impact(root, "Factory", OutputFormat::Markdown).contains("imported by 1 test file: tests/use.spec.ts"));

    // The loader of the part of the graph and the whole graph agree.
    let store = GraphStore::open(root).unwrap();
    let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    for name in ["Factory", "f", "make"] {
        let part = store.load_impact_subgraph(name, 2, ripgraph::model::ImpactDirection::Callers).unwrap();
        let (part, whole) = (part.compute_impact(name, 2).unwrap(), whole.compute_impact(name, 2).unwrap());
        let text = |v: serde_json::Value| normalize_ids(&v.to_string());
        for (a, b) in [
            (serde_json::to_value(&part.all_hop1_files), serde_json::to_value(&whole.all_hop1_files)),
            (serde_json::to_value(&part.constant_users), serde_json::to_value(&whole.constant_users)),
            (serde_json::to_value(&part.hop2_callers), serde_json::to_value(&whole.hop2_callers)),
        ] {
            assert_eq!(text(a.unwrap()), text(b.unwrap()), "{name}");
        }
    }
}

#[test]
fn a_path_through_proven_links_comes_before_one_through_a_guess() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    // Only the name says that `it.finish()` is `Deep.finish`.
    write_file(root, "a_guess.py", "def alpha(it):\n    return it.finish_all()\n");
    write_file(root, "b_known.py", "from deep import Deep\n\n\ndef omega():\n    return Deep().finish_all()\n");
    write_file(root, "deep.py", "class Deep:\n    def finish_all(self):\n        return 1\n");
    write_file(root, "start.py", "from a_guess import alpha\nfrom b_known import omega\n\n\ndef origin(x):\n    alpha(x)\n    omega()\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let out = ripgraph::run_path(root, "origin", "finish_all", 4, OutputFormat::Xml, false).unwrap();
    assert!(out.find("b_known.py:omega").unwrap() < out.find("a_guess.py:alpha").unwrap(), "{out}");
    let store = GraphStore::open(root).unwrap();
    let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let (_, _, paths) = whole.find_shortest_paths("origin", "finish_all", 4).unwrap();
    let through: Vec<&str> = paths.iter().map(|p| p[1].0.name.as_str()).collect();
    assert_eq!(through, ["omega", "alpha"]);
}

#[test]
fn find_says_how_many_uses_are_calls() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "a.ts", "export class Base {}\nexport function one() {\n  return new Base();\n}\n");
    write_file(root, "b.ts", "import { Base } from './a';\nexport class Child extends Base {}\nexport function two() {\n  return new Base();\n}\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let filter = FindFilter {
        kind: None,
        path_prefix: None,
        name_contains: Some("Base"),
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 5,
    };
    let out: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
    let base = &out["items"][0];
    assert_eq!((base["prod_callers"].as_u64(), base["prod_calls"].as_u64()), (Some(4), Some(2)), "{out}");
    let store = GraphStore::open(root).unwrap();
    let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let found = whole.find_symbols_filtered(&filter);
    assert_eq!((found[0].prod_callers, found[0].prod_calls), (4, 2));
}

/// `find` orders by the callers that are sure: guesses by name and the `new X()` of a constructor come after them.
#[test]
fn find_orders_by_the_sure_callers() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "a.ts", "export class Shop {\n  constructor() {}\n  finish_all() {}\n}\nexport function used() {}\n");
    write_file(root, "b.ts", "import { Shop, used } from './a';\nexport function one() {\n  used();\n  used();\n  new Shop();\n  new Shop();\n  new Shop();\n}\n");
    // Nothing says what `it` is.
    write_file(root, "c.ts", "export function two(it) {\n  it.finish_all();\n  it.finish_all();\n  it.finish_all();\n  it.finish_all();\n}\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let filter = FindFilter {
        kind: None,
        path_prefix: Some("a.ts"),
        name_contains: None,
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 10,
    };
    let out: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
    let count = |item: &serde_json::Value, of: &str| item[of].as_u64().unwrap();
    let order: Vec<_> = out["items"].as_array().unwrap().iter()
        .map(|item| (item["symbol"]["qualified_name"].as_str().unwrap().to_string(), count(item, "prod_callers"), count(item, "sure_callers"))).collect();
    let expected = [("Shop", 4, 4), ("used", 2, 2), ("Shop::finish_all", 4, 0), ("Shop::constructor", 0, 0)];
    assert_eq!(order, expected.map(|(name, all, sure)| (name.to_string(), all, sure)));
    let store = GraphStore::open(root).unwrap();
    let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let found = whole.find_symbols_filtered(&filter);
    assert_eq!(found.iter().map(|item| (item.symbol.qualified_name.clone(), item.prod_callers as u64, item.sure_callers as u64)).collect::<Vec<_>>(), order);
    // A file that changes is counted again the same way.
    write_file(root, "c.ts", "export function two(it) {\n  it.finish_all();\n  it.finish_all();\n}\n");
    let out: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, true).unwrap()).unwrap();
    let last = &out["items"][2];
    assert_eq!((last["symbol"]["name"].as_str(), count(last, "prod_callers"), count(last, "sure_callers")), (Some("finish_all"), 2, 0), "{out}");
}

/// `find`: the `new X()` of a constructor count for the class first.
#[test]
fn find_puts_a_class_before_its_constructor() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "Cart.cs", "namespace Shop;\npublic class Cart {\n    public Cart(int size) { }\n    public void Pay() { }\n}\n");
    write_file(root, "Use.cs", "namespace Shop;\npublic class Use {\n    public void One(Cart cart) {\n        var a = new Cart(1);\n        var b = new Cart(2);\n        var c = new Cart(3);\n        cart.Pay();\n    }\n}\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let filter = FindFilter {
        kind: None,
        path_prefix: Some("Cart.cs"),
        name_contains: None,
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 10,
    };
    let out: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
    let order: Vec<_> = out["items"].as_array().unwrap().iter()
        .map(|item| (item["symbol"]["qualified_name"].as_str().unwrap(), item["prod_callers"].as_u64().unwrap(), item["sure_callers"].as_u64().unwrap())).collect();
    assert_eq!(order, [("Cart", 3, 3), ("Cart::Pay", 1, 1), ("Cart::Cart", 3, 0)]);
}

/// `find`: a call that may mean one of two overloads is a sure use, and the class name before a static method is none of
/// its own.
#[test]
fn find_counts_overloads_but_no_class_name_before_a_method() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "Files.java", "package p;\npublic class Files {\n  public static void copy(String a) {}\n  public static void copy(Integer a) {}\n  public static void move() {}\n}\n");
    write_file(root, "Use.java", "package p;\nclass Use {\n  void a(Object o) {\n    Files.copy(o.x());\n    Files.copy(o.y());\n    Files.move();\n  }\n}\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let filter = FindFilter {
        kind: None,
        path_prefix: Some("Files.java"),
        name_contains: None,
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 10,
    };
    let out: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
    let order: Vec<_> = out["items"].as_array().unwrap().iter()
        .map(|item| (item["symbol"]["name"].as_str().unwrap(), item["sure_callers"].as_u64().unwrap())).collect();
    assert_eq!(order, [("copy", 2), ("copy", 2), ("move", 1), ("Files", 0)], "{out}");
}

/// `find` is a list of what is called: four subclasses count as much as one call.
#[test]
fn find_counts_a_subclass_less_than_a_call() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "base.py", "class Many:\n    pass\nclass Few:\n    pass\ndef often():\n    pass\ndef twice():\n    pass\n");
    let mut used = String::from("from base import Many, Few, often, twice\n");
    (0..9).for_each(|at| used += &format!("class M{at}(Many):\n    pass\n"));
    (0..3).for_each(|at| used += &format!("class F{at}(Few):\n    pass\n"));
    used += "def run():\n    often()\n    often()\n    often()\n    often()\n    twice()\n    twice()\n";
    write_file(root, "use.py", &used);
    ripgraph::index_repo(root, 50, true).unwrap();
    let filter = FindFilter {
        kind: None,
        path_prefix: Some("base.py"),
        name_contains: None,
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 10,
    };
    // Each class is imported too, which is a use like a call.
    let out: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
    let order: Vec<_> = out["items"].as_array().unwrap().iter()
        .map(|item| (item["symbol"]["name"].as_str().unwrap(), item["sure_callers"].as_u64().unwrap())).collect();
    assert_eq!(order, [("often", 4), ("Many", 10), ("twice", 2), ("Few", 4)], "{out}");
}

/// `find` lists a function that another one returns, but not among the unused ones, and no local one.
#[test]
fn find_lists_a_returned_function() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "app.js", "function app () {\n  function route () { return check() }\n  function check () { return 1 }\n  return { route }\n}\nmodule.exports = app\n");
    write_file(root, "use.js", "const app = require('./app')\nconst a = app()\na.route()\na.route()\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let names = |unused_only: bool| {
        let filter = FindFilter {
            kind: None,
            path_prefix: Some("app.js"),
            name_contains: None,
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only,
            include_tests: false,
            limit: 10,
        };
        let store = GraphStore::open(root).unwrap();
        let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
        let whole: Vec<String> = whole.find_symbols_filtered(&filter).into_iter().map(|item| item.symbol.name).collect();
        let out: serde_json::Value =
            serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
        let found: Vec<String> = out["items"].as_array().unwrap().iter().map(|item| item["symbol"]["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(found, whole);
        found
    };
    assert_eq!(names(false), ["route", "app"]);
    assert!(!names(true).contains(&"route".to_string()));
}

/// `path`: of the functions of one name in the tests of a file, the first one is meant, not the one with the most calls.
#[test]
fn a_path_starts_at_the_first_test_function_of_the_name() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "a.ts", "export function check(x: string) { return x; }\n");
    let group = |name: &str, calls: &str| format!("describe('{name}', () => {{\n  const run = (x: string) => {{\n    return check(x);\n  }};\n  it('works', () => {{\n{calls}  }});\n}});\n");
    write_file(root, "a.spec.ts", &format!("import {{ check }} from './a';\n{}{}", group("one", "    run('a');\n"), group("two", "    run('b');\n    run('c');\n    run('d');\n")));
    ripgraph::index_repo(root, 50, true).unwrap();
    let out = ripgraph::run_path(root, "a.spec.ts:run", "a.ts:check", 4, OutputFormat::Json, false).unwrap();
    let out: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["paths"][0][0]["lines"], "3-5", "{out}");
}

/// JS: who calls `use_items()` has the `drop` in the object that it gives, so a change of `remove` reaches it. Where `drop`
/// is written is no call of it.
#[test]
fn a_change_reaches_those_who_have_the_object_that_calls_it() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "items.js", "function remove () {}\nfunction use_items () {\n  return { drop: () => remove() }\n}\nmodule.exports = { use_items }\n");
    write_file(root, "page.js", "const { use_items } = require('./items')\nfunction page () { return show(use_items()) }\nmodule.exports = { page }\n");
    write_file(root, "main.js", "const { page } = require('./page')\nfunction main () { page() }\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let store = GraphStore::open(root).unwrap();
    let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let part = store.load_impact_subgraph("items.js:remove", 3, ripgraph::model::ImpactDirection::Callers).unwrap();
    for graph in [&whole, &part] {
        let report = graph.compute_impact("items.js:remove", 3).unwrap();
        let names = |hops: &[ripgraph::model::ImpactCaller]| hops.iter().map(|h| h.symbol.as_ref().unwrap().name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&report.hop1_callers), ["drop"]);
        assert_eq!(names(&report.hop2_callers), ["page", "use_items"]);
        assert_eq!(names(&report.hop3_callers), ["main"]);
    }
    assert!(whole.compute_impact("items.js:drop", 1).unwrap().hop1_callers.is_empty());
    let (_, _, paths) = whole.find_shortest_paths("page.js:page", "items.js:remove", 6).unwrap();
    assert_eq!(paths[0].len(), 4);
    let filter = FindFilter {
        kind: None,
        path_prefix: None,
        name_contains: Some("drop"),
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 5,
    };
    assert_eq!(whole.find_symbols_filtered(&filter)[0].prod_callers, 0);
    let found: serde_json::Value =
        serde_json::from_str(&ripgraph::run_find(root, &filter, OutputFormat::Json, false).unwrap()).unwrap();
    assert_eq!(found["items"][0]["prod_callers"].as_u64(), Some(0), "{found}");
}

/// The names in the second hop of `impact`, which must be the same from the part that the command loads.
fn second_hop(root: &std::path::Path, target: &str) -> Vec<String> {
    let store = GraphStore::open(root).unwrap();
    let whole = CodeGraph::build(store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let part = store.load_impact_subgraph(target, 2, ripgraph::model::ImpactDirection::Callers).unwrap();
    let [whole, part] = [whole, part].map(|graph| {
        let report = graph.compute_impact(target, 2).unwrap();
        report.hop2_callers.iter().map(|h| h.symbol.as_ref().unwrap().name.clone()).collect::<Vec<_>>()
    });
    assert_eq!(whole, part);
    whole
}

/// `impact`: a file with many callers leaves the callers of the other files their second hop.
#[test]
fn the_second_hop_follows_a_caller_of_the_other_files_too() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "core.js", "function send () {}\nmodule.exports = { send }\n");
    let many: String = (0..40).map(|i| format!("function a{i} () {{ send() }}\n")).collect();
    write_file(root, "a.js", &format!("const {{ send }} = require('./core')\n{many}"));
    write_file(root, "z.js", "const { send } = require('./core')\nfunction last () { send() }\nmodule.exports = { last }\n");
    write_file(root, "main.js", "const { last } = require('./z')\nfunction main () { last() }\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    assert_eq!(second_hop(root, "core.js:send"), ["main"]);
}

/// `impact`: the callers of the other files come after those of the first calls.
#[test]
fn the_second_hop_of_the_first_calls_keeps_its_places() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "core.js", "function send () {}\nmodule.exports = { send }\n");
    let names: Vec<String> = (10..50).map(|i| format!("a{i}")).collect();
    let many: String = names.iter().map(|a| format!("function {a} () {{ send() }}\n")).collect();
    write_file(root, "a.js", &format!("const {{ send }} = require('./core')\n{many}module.exports = {{ {} }}\n", names.join(", ")));
    for a in &names {
        write_file(root, &format!("u_{a}.js"), &format!("const {{ {a} }} = require('./a')\nfunction use_{a} () {{ {a}() }}\n"));
    }
    write_file(root, "z.js", "const { send } = require('./core')\nfunction last () { send() }\nmodule.exports = { last }\n");
    write_file(root, "main.js", "const { last } = require('./z')\nfunction main () { last() }\n");
    ripgraph::index_repo(root, 50, true).unwrap();
    let second = second_hop(root, "core.js:send");
    assert_eq!(second.len(), 25);
    assert!(second[..24].iter().all(|name| name.starts_with("use_a")), "{second:?}");
    assert_eq!(second[24], "main");
}

/// `impact`: with room left, a function that calls twice shows more of its callers.
#[test]
fn the_second_hop_shows_more_callers_of_a_function_that_calls_twice() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "core.js", "function send () {}\nfunction twice () {\n  send()\n  send()\n}\nfunction one () { send() }\nfunction two () { send() }\nmodule.exports = { twice }\n");
    for i in 0..7 {
        write_file(root, &format!("u{i}.js"), &format!("const {{ twice }} = require('./core')\nfunction use{i} () {{ twice() }}\n"));
    }
    ripgraph::index_repo(root, 50, true).unwrap();
    assert_eq!(second_hop(root, "core.js:send").len(), 7);
}

/// `impact`: on the line where a function in a test starts, the callees are those of it, not those of the test.
#[test]
fn a_js_function_in_a_test_has_its_own_callees() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write_file(root, "core.js", "function start () {}\nfunction answer () {}\nmodule.exports = { start, answer }\n");
    let test = "const { start, answer } = require('./core')\ntest('gives an answer', () => {\n  start({\n    handler: (req) => {\n      answer()\n    },\n    other: () => 1\n  })\n})\n";
    write_file(root, "core.test.js", test);
    ripgraph::index_repo(root, 50, true).unwrap();
    let callees = |line: usize| {
        let query = format!("core.test.js:{line}");
        let direction = ripgraph::model::ImpactDirection::Callees;
        let options = ripgraph::graph::ImpactOptions { include_tests: true, direction, ..ripgraph::graph::ImpactOptions::new(1) };
        let answer = ripgraph::run_multi_impact_with_options(root, &[query], None, options, 10, 4000, false, ClassifierBackend::None, OutputFormat::Json, false);
        let answer: serde_json::Value = serde_json::from_str(&answer.unwrap()).unwrap();
        let answer = answer.get("report").cloned().unwrap_or(answer);
        let names: Vec<_> = answer["forward_deps"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect();
        (names, answer["callees_of"]["name"].as_str().map(str::to_string))
    };
    assert_eq!(callees(4), (vec!["answer".to_string()], Some("handler".to_string())));
    assert_eq!(callees(7), (vec![], Some("other".to_string())));
    // The line of the test, and one in the middle of the function.
    assert_eq!(callees(2), (vec!["start".to_string(), "answer".to_string()], None));
    assert_eq!(callees(5), (vec!["start".to_string(), "answer".to_string()], None));
}
