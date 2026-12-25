use ripgraph::graph::{apply_impact_caps, CodeGraph, FindFilter};
use ripgraph::model::EdgeKind;
use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

fn write_file(dir: &TempDir, rel: &str, content: &str) {
    let p = dir.path().join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

#[test]
fn q1_call_line_is_callee_name_row_in_multiline_chains() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "pkg/Tester.java",
        "package pkg;\npublic class Tester {\n    public Tester testForwarding() { return this; }\n}\n",
    );
    write_file(
        &tmp,
        "pkg/Run.java",
        "package pkg;\npublic class Run {\n    public void go() {\n        Tester t = new Tester();\n        t\n            .testForwarding();\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let edges = store.all_edges().unwrap();
    let syms = store.all_symbols().unwrap();
    let tf = syms.iter().find(|s| s.name == "testForwarding").unwrap();
    let call_edge = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(tf.id))
        .expect("expected call edge to testForwarding");
    assert_eq!(
        call_edge.line,
        Some(6),
        "chained call must report line of .testForwarding() (L6), not receiver line (L5)"
    );
}

#[test]
fn q1_path_no_self_path_no_substring_fallback_and_skips_nested_def() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/hooks.ts",
        "export function Hooks() { return 1; }\nexport function buildHooks() {\n  function innerHelper() { return 2; }\n  return innerHelper();\n}\nexport function copy() { return 3; }\nexport function copyLarge() { return 4; }\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();

    // buildHooks -> Hooks must NOT fall back to a 0-hop Hooks -> Hooks self-path.
    let out = ripgraph::run_path(
        tmp.path(),
        "buildHooks",
        "Hooks",
        5,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["paths"].as_array().unwrap().len(),
        0,
        "disconnected buildHooks -> Hooks must return 0 paths, not 0-hop self-path: {out}"
    );

    // copy -> copyLarge must NOT fall back from exact `copy` to `copyLarge`.
    let out2 = ripgraph::run_path(
        tmp.path(),
        "copy",
        "copyLarge",
        5,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v2: serde_json::Value = serde_json::from_str(&out2).unwrap();
    assert_eq!(v2["paths"].as_array().unwrap().len(), 0);

    // nested_def edges must NOT be traversed as call paths.
    write_file(
        &tmp,
        "src/nested_only.ts",
        "export function outerUnused() {\n  function innerNeverCalled() { return 9; }\n  return 0;\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out3 = ripgraph::run_path(
        tmp.path(),
        "outerUnused",
        "innerNeverCalled",
        5,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v3: serde_json::Value = serde_json::from_str(&out3).unwrap();
    assert_eq!(
        v3["paths"].as_array().unwrap().len(),
        0,
        "path must not traverse nested_def edges: {out3}"
    );
}

#[test]
fn q1_find_and_slice_rank_exact_code_impl_before_markdown_and_dts() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "docs/guide.md", "# Router\n\nDocs for Router.\n");
    write_file(
        &tmp,
        "types/router.d.ts",
        "export declare function Router(): void;\n",
    );
    write_file(
        &tmp,
        "src/router.ts",
        "export function Router() { return 1; }\nexport function RouterFactory() { return Router(); }\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();

    let find_json = ripgraph::run_find(
        tmp.path(),
        &FindFilter {
            kind: None,
            path_prefix: None,
            name_contains: Some("Router"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: true,
            limit: 10,
        },
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let fv: serde_json::Value = serde_json::from_str(&find_json).unwrap();
    let results = fv["items"].as_array().unwrap();
    assert_eq!(
        results[0]["symbol"]["file_path"], "src/router.ts",
        "exact code impl must rank #1 ahead of .d.ts, markdown, and prefix match: {find_json}"
    );
    assert_eq!(results[0]["symbol"]["name"], "Router");

    // `slice Router` should also pick `src/router.ts` over `types/router.d.ts`
    let slice_out = ripgraph::run_slice(
        tmp.path(),
        &["Router".to_string()],
        2000,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let sv: serde_json::Value = serde_json::from_str(&slice_out).unwrap();
    let slice_path = sv["slices"][0]["file_path"]
        .as_str()
        .or_else(|| sv["slices"][0]["path"].as_str())
        .unwrap_or("");
    assert_eq!(
        slice_path, "src/router.ts",
        "slice Router must prefer impl over .d.ts: {slice_out}"
    );
}

#[test]
fn q1_outline_short_name_nested_rows_clean_java_sig_and_no_test_blocks() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Service.java",
        "package demo;\npublic class Service {\n    @Override\n    @SuppressWarnings({\"unchecked\", \"rawtypes\"})\n    // important comment\n    public String compute(int x) {\n        return String.valueOf(x);\n    }\n}\n",
    );
    write_file(
        &tmp,
        "test/app.test.js",
        "function helperFn() {\n  function innerFn() { return 1; }\n  return innerFn();\n}\ndescribe('suite', () => {\n  test('should work', () => { helperFn(); });\n});\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();

    let ol_java = ripgraph::run_outline(
        tmp.path(),
        &["src/Service.java".to_string()],
        4000,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let jv: serde_json::Value = serde_json::from_str(&ol_java).unwrap();
    let syms = jv["files"][0]["symbols"].as_array().unwrap();
    let compute = syms
        .iter()
        .find(|s| s["name"] == "compute")
        .expect("expected short name `compute` in outline JSON");
    assert_eq!(compute["qualified_name"], "Service::compute");
    let sig = compute["signature"].as_str().unwrap();
    assert!(
        sig.contains("compute") && !sig.contains("SuppressWarnings") && !sig.contains("//"),
        "Java signature must strip annotations/comments and contain method name, got: {sig}"
    );

    let ol_js = ripgraph::run_outline(
        tmp.path(),
        &["test/app.test.js".to_string()],
        4000,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let jsv: serde_json::Value = serde_json::from_str(&ol_js).unwrap();
    let js_syms = jsv["files"][0]["symbols"].as_array().unwrap();
    assert!(
        !js_syms
            .iter()
            .any(|s| s["name"].as_str().unwrap_or("").starts_with("test(")),
        "synthetic test() blocks must be omitted from slice --outline: {ol_js}"
    );
    assert!(
        js_syms
            .iter()
            .any(|s| s["name"] == "innerFn" && s["nested"] == true),
        "nested function must appear as full row with nested: true: {ol_js}"
    );
}

#[test]
fn q1_noise_list_per_language_and_recursive_edges_and_include_literal_and_hop1_truncated() {
    let tmp = TempDir::new().unwrap();
    // PHP `expect` must NOT be dropped as noise
    write_file(
        &tmp,
        "src/TokenStream.php",
        "<?php\nclass TokenStream {\n    public function expect($type) { return $type; }\n    public function parse() { return $this->expect(1); }\n}\n",
    );
    // Recursive function must have `"recursive"` Calls edge, still count as dead, and NOT create a cycle
    write_file(
        &tmp,
        "src/rec.rs",
        "fn dead_fact(n: u32) -> u32 {\n    if n <= 1 { 1 } else { n * dead_fact(n - 1) }\n}\n",
    );
    // C++ `#include "shared.hpp"` must not become a route literal
    write_file(&tmp, "src/a.cpp", "#include \"/api/shared.hpp\"\nint fa() { return 1; }\n");
    write_file(&tmp, "src/b.cpp", "#include \"/api/shared.hpp\"\nint fb() { return 2; }\n");
    // Target with 1 prod caller and 15 test callers to verify hop1_truncated at hub_cap=5
    write_file(&tmp, "src/hub.py", "def hub_fn(x):\n    return x + 1\n");
    write_file(&tmp, "src/caller.py", "from hub import hub_fn\ndef p():\n    return hub_fn(1)\n");
    let mut test_py = String::from("from hub import hub_fn\n");
    for i in 0..15 {
        test_py.push_str(&format!("def test_c{i}():\n    return hub_fn({i})\n"));
    }
    write_file(&tmp, "tests/test_hub.py", &test_py);

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let graph = CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    );

    // 1. PHP expect call edge exists
    let php_expect = graph
        .symbols
        .values()
        .find(|s| s.qualified_name == "TokenStream::expect")
        .unwrap();
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(php_expect.id)),
        "PHP TokenStream::expect must not be filtered by noise-call list"
    );

    // 2. Recursive edge exists, dead_fact is still dead, 0 cycles
    let dead_fact = graph
        .symbols
        .values()
        .find(|s| s.name == "dead_fact")
        .unwrap();
    assert!(
        graph.edges.iter().any(|e| e.kind == EdgeKind::Calls
            && e.src_symbol_id == Some(dead_fact.id)
            && e.dst_symbol_id == Some(dead_fact.id)
            && e.detail.as_ref() == "recursive"),
        "recursive call must be emitted with detail `recursive`"
    );
    let dead = graph.find_dead_symbols(None, false, None);
    assert!(
        dead.unused.iter().any(|d| d.symbol.name == "dead_fact"),
        "unreferenced recursive function must still be reported as dead"
    );
    let cyc = ripgraph::run_cycles_with_options(
        tmp.path(),
        "file",
        false,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let cyc_v: serde_json::Value = serde_json::from_str(&cyc).unwrap();
    assert_eq!(cyc_v["cycles"].as_array().unwrap().len(), 0);

    // 3. No route_link edge between a.cpp and b.cpp from #include
    assert!(
        !graph.edges.iter().any(|e| e.kind == EdgeKind::RouteLink),
        "#include strings must not create route_link edges"
    );

    // 4. hop1_truncated accurately reflects truncation at hub_cap=5 (16 total - 5 kept = 11)
    let mut rep = graph.compute_impact("src/hub.py:hub_fn", 1).unwrap();
    assert_eq!(rep.hop1_callers.len(), 16);
    apply_impact_caps(&mut rep, 5, 11);
    assert_eq!(rep.hop1_callers.len(), 5);
    assert_eq!(rep.hop1_truncated, 11);
}

#[test]
fn rerun3_java_overload_arity_untyped_size_and_import_references() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "pkg/Preconditions.java",
        "package pkg;\npublic class Preconditions {\n    public static void checkArgument(boolean expr) {}\n    public static void checkArgument(boolean expr, String msg) {}\n    public static void checkArgument(boolean expr, String tmpl, Object... args) {}\n}\n",
    );
    write_file(
        &tmp,
        "pkg/Ints.java",
        "package pkg;\npublic class Ints {\n    public int size() { return 0; }\n}\n",
    );
    write_file(
        &tmp,
        "pkg/AnEnum.java",
        "package pkg;\npublic enum AnEnum { A, B }\n",
    );
    write_file(
        &tmp,
        "pkg/Use.java",
        "package pkg;\nimport pkg.AnEnum;\nimport pkg.Ints;\nimport pkg.Preconditions;\npublic class Use {\n    public void run(Object collection) {\n        Preconditions.checkArgument(true, \"msg\");\n        collection.size();\n    }\n    public void testSort() {}\n    public void testSort(int cmp) {}\n    public void driver() { testSort(1); }\n}\n",
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let graph = CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    );

    // 1. Preconditions.checkArgument(true, "msg") (2 args) must NOT link to 1-arg overload (L3),
    //    and MUST link to the 2-arg overload (L4) and 2-arg+varargs overload (L5).
    let check_1 = graph
        .symbols
        .values()
        .find(|s| s.name == "checkArgument" && s.start_line == 3)
        .unwrap();
    let check_2 = graph
        .symbols
        .values()
        .find(|s| s.name == "checkArgument" && s.start_line == 4)
        .unwrap();
    let check_varargs = graph
        .symbols
        .values()
        .find(|s| s.name == "checkArgument" && s.start_line == 5)
        .unwrap();
    assert!(
        !graph
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(check_1.id)),
        "2-arg call must not link to 1-arg overload"
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(check_2.id)),
        "2-arg call must link to 2-arg overload"
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(check_varargs.id)),
        "2-arg call must link to (2 + varargs) overload"
    );

    // 2. testSort(1) must link to 1-arg testSort, NOT 0-arg testSort
    let sort_0 = graph
        .symbols
        .values()
        .find(|s| s.name == "testSort" && s.start_line == 10)
        .unwrap();
    let sort_1 = graph
        .symbols
        .values()
        .find(|s| s.name == "testSort" && s.start_line == 11)
        .unwrap();
    assert!(!graph
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(sort_0.id)));
    assert!(graph
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(sort_1.id)));

    // 3. Untyped collection.size() must NOT link to Ints.size
    let ints_size = graph
        .symbols
        .values()
        .find(|s| s.qualified_name == "Ints::size")
        .unwrap();
    assert!(
        !graph
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(ints_size.id)),
        "untyped collection.size() must not fan out to Ints.size"
    );

    // 4. `import pkg.AnEnum;` must NOT appear as a T2 reference/caller in impact
    let imp_enum = ripgraph::run_impact(
        tmp.path(),
        "pkg/AnEnum.java:AnEnum",
        None,
        1,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let ev: serde_json::Value = serde_json::from_str(&imp_enum).unwrap();
    // Only the constants `A, B` build the enum
    let callers = ev["report"]["hop1_callers"].as_array().unwrap();
    assert!(
        !callers.is_empty() && !callers.iter().any(|c| c.to_string().contains("Use.java")),
        "Java import statement must not be credited as a T2 reference: {imp_enum}"
    );
}

#[test]
fn guava_t0261_chained_size_uses_factory_receiver_and_callee_line() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "pkg/ContiguousSet.java",
        r#"package pkg;
public class ContiguousSet {
    public static ContiguousSet create(Object range, Object domain) { return new ContiguousSet(); }
    public int size() { return 1; }
}
"#,
    );
    write_file(
        &tmp,
        "pkg/Ints.java",
        "package pkg; public class Ints { public int size() { return 2; } }\n",
    );
    write_file(
        &tmp,
        "pkg/ImmutableRangeSet.java",
        r#"package pkg;
import pkg.Ints;
public class ImmutableRangeSet {
    public int count(Object range, Object domain) {
        return ContiguousSet.create(range, domain)
            .size();
    }
}
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let id = |name: &str| {
        symbols
            .iter()
            .find(|s| s.qualified_name == name)
            .unwrap()
            .id
    };
    let calls: Vec<_> = store
        .all_edges()
        .unwrap()
        .into_iter()
        .filter(|e| {
            e.kind == EdgeKind::Calls && e.src_symbol_id == Some(id("ImmutableRangeSet::count"))
        })
        .map(|e| (e.dst_symbol_id, e.line))
        .collect();
    assert!(
        calls.contains(&(Some(id("ContiguousSet::create")), Some(5))),
        "{calls:?}"
    );
    assert!(
        calls.contains(&(Some(id("ContiguousSet::size")), Some(6))),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|(dst, _)| *dst == Some(id("Ints::size"))));
}
