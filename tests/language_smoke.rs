use ripgraph::graph::CodeGraph;
use ripgraph::model::Language;
use ripgraph::parser::{grammar_statuses, ts_language};
use ripgraph::store::GraphStore;
use std::collections::HashMap;
use std::fs;
use tempfile::TempDir;
use tree_sitter::Parser;

fn load_graph(store: &GraphStore) -> CodeGraph {
    CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    )
}

fn sample_snippet(lang: Language) -> (&'static str, &'static str, &'static str) {
    // (filename, initial_content, appended_symbol_edit)
    match lang {
        Language::Rust => (
            "sample.rs",
            "pub fn rs_leaf() -> i32 { 1 }\npub fn rs_caller() -> i32 { rs_leaf() }\n",
            "\npub fn rs_added() -> i32 { rs_leaf() }\n",
        ),
        Language::TypeScript => (
            "sample.ts",
            "export function tsLeaf(): number { return 1; }\nexport function tsCaller(): number { return tsLeaf(); }\n",
            "\nexport function tsAdded(): number { return tsLeaf(); }\n",
        ),
        Language::Tsx => (
            "sample.tsx",
            "export function TsxLeaf() { return <div />; }\nexport function TsxCaller() { return <TsxLeaf />; }\n",
            "\nexport function TsxAdded() { return <TsxLeaf />; }\n",
        ),
        Language::JavaScript => (
            "sample.js",
            "function jsLeaf() { return 1; }\nfunction jsCaller() { return jsLeaf(); }\n",
            "\nfunction jsAdded() { return jsLeaf(); }\n",
        ),
        Language::Python => (
            "sample.py",
            "def py_leaf():\n    return 1\n\ndef py_caller():\n    return py_leaf()\n",
            "\ndef py_added():\n    return py_leaf()\n",
        ),
        Language::Go => (
            "sample.go",
            "package sample\n\nfunc goLeaf() int { return 1 }\nfunc goCaller() int { return goLeaf() }\n",
            "\nfunc goAdded() int { return goLeaf() }\n",
        ),
        Language::CSharp => (
            "Sample.cs",
            "namespace Demo {\n    public class CsService {\n        public int CsLeaf() { return 1; }\n        public int CsCaller() { return CsLeaf(); }\n    }\n}\n",
            "\nnamespace Demo {\n    public class CsExtra {\n        public int CsAdded() { return 2; }\n    }\n}\n",
        ),
        Language::Java => (
            "Sample.java",
            "package demo;\npublic class JavaService {\n    public int javaLeaf() { return 1; }\n    public int javaCaller() { return javaLeaf(); }\n}\n",
            "\nclass JavaExtra {\n    int javaAdded() { return 2; }\n}\n",
        ),
        Language::C => (
            "sample.c",
            "int c_leaf(void) { return 1; }\nint c_caller(void) { return c_leaf(); }\n",
            "\nint c_added(void) { return c_leaf(); }\n",
        ),
        Language::Cpp => (
            "sample.cpp",
            "int cpp_leaf() { return 1; }\nint cpp_caller() { return cpp_leaf(); }\n",
            "\nint cpp_added() { return cpp_leaf(); }\n",
        ),
        Language::Ruby => (
            "sample.rb",
            "def rb_leaf\n  1\nend\n\ndef rb_caller\n  rb_leaf()\nend\n",
            "\ndef rb_added\n  rb_leaf()\nend\n",
        ),
        Language::Php => (
            "sample.php",
            "<?php\nfunction php_leaf() { return 1; }\nfunction php_caller() { return php_leaf(); }\n",
            "\nfunction php_added() { return php_leaf(); }\n",
        ),
        Language::PowerShell => (
            "sample.ps1",
            "function Invoke-PsLeaf { return 1 }\nfunction Invoke-PsCaller { Invoke-PsLeaf }\n",
            "\nfunction Invoke-PsAdded { Invoke-PsLeaf }\n",
        ),
        Language::Shell => (
            "sample.sh",
            "sh_leaf() {\n  echo 1\n}\nsh_caller() {\n  sh_leaf\n}\n",
            "\nsh_added() {\n  sh_leaf\n}\n",
        ),
        Language::Sql => (
            "sample.sql",
            "CREATE TABLE orders (id INT PRIMARY KEY);\nCREATE VIEW active_orders AS SELECT id FROM orders;\n",
            "\nCREATE FUNCTION get_order_count() RETURNS INT AS $$ SELECT COUNT(*) FROM orders; $$ LANGUAGE SQL;\n",
        ),
        Language::Markdown => (
            "sample.md",
            "# Overview\n\nIntro text.\n\n## Details\n\nMore text.\n",
            "\n## Added Section\n\nExtra text.\n",
        ),
        Language::Unknown => unreachable!(),
    }
}

#[test]
fn all_tree_sitter_grammars_load_and_parse_cleanly() {
    let statuses = grammar_statuses();
    assert!(!statuses.is_empty(), "expected tree-sitter grammars to be registered");
    assert!(
        statuses.iter().any(|s| s.language == "csharp" && s.ok),
        "C# grammar must load cleanly (ABI 14): {:?}",
        statuses
    );
    for status in &statuses {
        assert!(
            status.ok,
            "grammar {} failed to load (ABI {:?}): {:?}",
            status.language, status.abi_version, status.error
        );
    }

    for &lang in Language::ALL {
        let Some(ts_lang) = ts_language(lang) else {
            continue;
        };
        let mut parser = Parser::new();
        parser
            .set_language(&ts_lang)
            .unwrap_or_else(|e| panic!("failed to set language for {}: {}", lang.as_str(), e));
        let (_, code, _) = sample_snippet(lang);
        let tree = parser
            .parse(code, None)
            .unwrap_or_else(|| panic!("parser returned None for {}", lang.as_str()));
        assert!(
            !tree.root_node().has_error(),
            "unexpected ERROR node when parsing {} snippet:\n{}",
            lang.as_str(),
            tree.root_node().to_sexp()
        );
    }
}

#[test]
fn all_languages_index_and_sync_smoke() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let mut files_by_lang = Vec::new();
    for &lang in Language::ALL {
        let (name, initial, edit) = sample_snippet(lang);
        fs::write(root.join(name), initial).unwrap();
        files_by_lang.push((lang, name, edit));
    }

    let stats = ripgraph::index_repo(root, 0, true).unwrap();
    assert_eq!(
        stats.files_total,
        Language::ALL.len(),
        "every supported language file must be indexed"
    );
    assert_eq!(
        stats.skipped.unexpected_total(),
        0,
        "no smoke file should be skipped: {:?}",
        stats.skipped
    );

    let stats_json = ripgraph::collect_stats_json(root).unwrap();
    let parse_errs = stats_json["parse_errors_by_language"].as_object().unwrap();
    assert!(
        parse_errs.is_empty(),
        "clean smoke snippets should have 0 parse errors: {:?}",
        parse_errs
    );

    let store = GraphStore::open(root).unwrap();
    let graph = load_graph(&store);
    let mut initial_sym_counts: HashMap<String, usize> = HashMap::new();
    for sym in graph.symbols.values() {
        *initial_sym_counts.entry(sym.file_path.clone()).or_insert(0) += 1;
    }

    for &(lang, name, _) in &files_by_lang {
        let count = initial_sym_counts.get(name).copied().unwrap_or(0);
        assert!(
            count >= 2,
            "expected >= 2 symbols for {} ({}), got {}",
            lang.as_str(),
            name,
            count
        );
    }

    // Verify C# specifically produced symbols and at least one call edge (Bug 3 regression guard).
    let cs_syms: Vec<_> = graph
        .symbols
        .values()
        .filter(|s| s.file_path == "Sample.cs")
        .collect();
    assert!(
        cs_syms.iter().any(|s| s.name == "CsLeaf") && cs_syms.iter().any(|s| s.name == "CsCaller"),
        "expected CsLeaf and CsCaller in Sample.cs, got {:?}",
        cs_syms.iter().map(|s| &s.qualified_name).collect::<Vec<_>>()
    );
    let cs_has_call_edge = graph.edges.iter().any(|e| {
        e.kind == ripgraph::model::EdgeKind::Calls
            && e.src_symbol_id
                .and_then(|id| graph.symbols.get(&id))
                .map(|s| s.file_path == "Sample.cs")
                .unwrap_or(false)
    });
    assert!(cs_has_call_edge, "expected at least one call edge in Sample.cs");
    drop(store);

    // Edit every file and verify incremental sync picks up the new symbol in every language.
    let mut sync_paths = Vec::new();
    for &(_, name, edit) in &files_by_lang {
        let p = root.join(name);
        let mut content = fs::read_to_string(&p).unwrap();
        content.push_str(edit);
        fs::write(&p, content).unwrap();
        sync_paths.push(name.to_string());
    }

    let sync_stats = ripgraph::sync_files(root, &sync_paths).unwrap();
    assert_eq!(sync_stats.files_parsed, Language::ALL.len());
    assert_eq!(sync_stats.skipped.unexpected_total(), 0);

    let store = GraphStore::open(root).unwrap();
    let graph = load_graph(&store);
    let mut updated_sym_counts: HashMap<String, usize> = HashMap::new();
    for sym in graph.symbols.values() {
        *updated_sym_counts.entry(sym.file_path.clone()).or_insert(0) += 1;
    }
    for &(lang, name, _) in &files_by_lang {
        let before = initial_sym_counts[name];
        let after = updated_sym_counts.get(name).copied().unwrap_or(0);
        assert!(
            after > before,
            "sync did not add new symbol(s) for {} ({}): before={}, after={}",
            lang.as_str(),
            name,
            before,
            after
        );
    }
}

#[test]
fn skipped_files_doctor_stats_and_sync_resilience() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::write(root.join("ok.py"), "def alpha():\n    return 1\n").unwrap();
    fs::write(root.join("broken.rs"), "pub fn broken( { {\n").unwrap();
    fs::write(root.join("notes.xyz"), "unsupported extension").unwrap();
    // > 1.5 MB oversized JS file
    let huge = "// x\n".repeat(320_000);
    assert!(huge.len() > 1_500_000);
    fs::write(root.join("huge.js"), &huge).unwrap();

    let stats = ripgraph::index_repo(root, 0, true).unwrap();
    assert_eq!(stats.files_total, 2, "ok.py and broken.rs should be indexed");
    assert_eq!(stats.skipped.by_reason.get("too_large"), Some(&1));
    assert_eq!(stats.skipped.by_reason.get("unsupported_extension"), Some(&1));
    assert_eq!(stats.skipped.by_language.get("javascript"), Some(&1));
    assert!(
        stats.skipped.sample_paths.iter().any(|p| p == "huge.js"),
        "expected huge.js in sample_paths: {:?}",
        stats.skipped.sample_paths
    );

    let doc = ripgraph::setup::run_doctor(root).unwrap();
    assert_eq!(doc["grammars"]["all_ok"], serde_json::json!(true));
    assert_eq!(doc["index"]["last_skipped"]["total"], serde_json::json!(2));

    let st_json = ripgraph::collect_stats_json(root).unwrap();
    assert_eq!(st_json["parse_errors_by_language"]["rust"], serde_json::json!(1));

    // Syncing an oversized/unreadable file alongside a valid edit must skip the bad file
    // without aborting sync or losing valid updates.
    fs::write(root.join("huge2.cs"), &huge).unwrap();
    fs::write(
        root.join("ok.py"),
        "def alpha():\n    return 1\n\ndef beta():\n    return alpha()\n",
    )
    .unwrap();
    let sync_stats =
        ripgraph::sync_files(root, &["huge2.cs".to_string(), "ok.py".to_string()]).unwrap();
    assert_eq!(sync_stats.files_parsed, 1);
    assert_eq!(sync_stats.skipped.by_reason.get("too_large"), Some(&1));

    let store = GraphStore::open(root).unwrap();
    let graph = load_graph(&store);
    assert!(graph.symbols.values().any(|s| s.name == "beta"));
}
