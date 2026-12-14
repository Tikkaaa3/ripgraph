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
        Language::Kotlin => (
            "Sample.kt",
            "package demo\nfun ktLeaf(): Int = 1\nfun ktCaller(): Int = ktLeaf()\n",
            "\nfun ktAdded(): Int = ktLeaf()\n",
        ),
        Language::Swift => (
            "Sample.swift",
            "func swiftLeaf() -> Int { return 1 }\nfunc swiftCaller() -> Int { return swiftLeaf() }\n",
            "\nfunc swiftAdded() -> Int { return swiftLeaf() }\n",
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

/// Q7.2: Node-kind and field contract test across every registered tree-sitter grammar.
/// Catches silent grammar AST drift immediately when upgrading tree-sitter or grammar crates.
#[test]
fn grammar_node_kind_and_field_contracts() {
    let contracts: &[(Language, &[&str], &[&str])] = &[
        (
            Language::Rust,
            &[
                "function_item",
                "struct_item",
                "enum_item",
                "trait_item",
                "type_item",
                "const_item",
                "static_item",
                "macro_definition",
                "impl_item",
                "use_declaration",
                "mod_item",
                "call_expression",
                "macro_invocation",
                "field_declaration",
                "let_declaration",
            ],
            &["name", "body", "function", "arguments", "type", "field", "path"],
        ),
        (
            Language::TypeScript,
            &[
                "function_declaration",
                "class_declaration",
                "interface_declaration",
                "type_alias_declaration",
                "enum_declaration",
                "method_definition",
                "public_field_definition",
                "import_statement",
                "export_statement",
                "call_expression",
                "new_expression",
                "variable_declarator",
            ],
            &["name", "body", "function", "arguments", "property", "object", "value", "constructor"],
        ),
        (
            Language::JavaScript,
            &[
                "function_declaration",
                "class_declaration",
                "method_definition",
                "field_definition",
                "import_statement",
                "export_statement",
                "call_expression",
                "new_expression",
                "variable_declarator",
                "assignment_expression",
            ],
            &["name", "body", "function", "arguments", "property", "object", "value", "left", "right"],
        ),
        (
            Language::Python,
            &[
                "function_definition",
                "class_definition",
                "import_statement",
                "import_from_statement",
                "call",
                "attribute",
                "assignment",
                "decorated_definition",
            ],
            &["name", "body", "function", "arguments", "object", "attribute", "superclasses"],
        ),
        (
            Language::Go,
            &[
                "function_declaration",
                "method_declaration",
                "type_spec",
                "const_spec",
                "var_spec",
                "import_spec",
                "call_expression",
                "selector_expression",
                "field_declaration",
            ],
            &["name", "body", "function", "arguments", "operand", "field", "type", "path"],
        ),
        (
            Language::Java,
            &[
                "class_declaration",
                "record_declaration",
                "interface_declaration",
                "enum_declaration",
                "annotation_type_declaration",
                "method_declaration",
                "constructor_declaration",
                "field_declaration",
                "enum_constant",
                "import_declaration",
                "method_invocation",
                "object_creation_expression",
                "explicit_constructor_invocation",
                "method_reference",
                "local_variable_declaration",
                "formal_parameter",
                "enhanced_for_statement",
            ],
            &["name", "body", "object", "arguments", "type", "declarator", "superclass", "interfaces", "parameters", "constructor"],
        ),
        (
            Language::CSharp,
            &[
                "class_declaration",
                "record_declaration",
                "struct_declaration",
                "interface_declaration",
                "enum_declaration",
                "method_declaration",
                "constructor_declaration",
                "field_declaration",
                "property_declaration",
                "event_declaration",
                "delegate_declaration",
                "enum_member_declaration",
                "indexer_declaration",
                "operator_declaration",
                "using_directive",
                "invocation_expression",
                "member_access_expression",
                "object_creation_expression",
                "implicit_object_creation_expression",
                "constructor_initializer",
                "variable_declaration",
                "parameter",
                "foreach_statement",
                "catch_declaration",
                "base_list",
            ],
            &["name", "body", "function", "arguments", "expression", "type", "left", "operator"],
        ),
        (
            Language::C,
            &[
                "function_definition",
                "struct_specifier",
                "enum_specifier",
                "preproc_include",
                "call_expression",
                "field_expression",
                "declaration",
                "parameter_declaration",
                "field_declaration",
            ],
            &["declarator", "body", "function", "arguments", "argument", "field", "type"],
        ),
        (
            Language::Cpp,
            &[
                "function_definition",
                "struct_specifier",
                "class_specifier",
                "enum_specifier",
                "namespace_definition",
                "preproc_include",
                "call_expression",
                "new_expression",
                "field_expression",
                "qualified_identifier",
                "template_function",
                "template_method",
                "base_class_clause",
            ],
            &["declarator", "name", "body", "function", "arguments", "argument", "field", "scope", "type"],
        ),
        (
            Language::Php,
            &[
                "class_declaration",
                "interface_declaration",
                "trait_declaration",
                "enum_declaration",
                "function_definition",
                "method_declaration",
                "property_declaration",
                "property_element",
                "property_promotion_parameter",
                "const_declaration",
                "enum_case",
                "namespace_use_declaration",
                "function_call_expression",
                "member_call_expression",
                "nullsafe_member_call_expression",
                "scoped_call_expression",
                "object_creation_expression",
                "base_clause",
                "class_interface_clause",
                "use_declaration",
            ],
            &["name", "body", "function", "object", "scope", "arguments", "type"],
        ),
        (
            Language::Ruby,
            &[
                "class",
                "module",
                "method",
                "singleton_method",
                "call",
                "identifier",
                "assignment",
                "method_parameters",
                "block_parameters",
                "rescue",
                "constant",
            ],
            &["name", "superclass", "method", "receiver", "arguments", "left", "right"],
        ),
        (
            Language::Kotlin,
            &[
                "class_declaration",
                "object_declaration",
                "companion_object",
                "function_declaration",
                "secondary_constructor",
                "property_declaration",
                "enum_entry",
                "type_alias",
                "package_header",
                "import",
                "delegation_specifiers",
                "call_expression",
                "navigation_expression",
                "callable_reference",
                "constructor_delegation_call",
            ],
            &["name"],
        ),
        (
            Language::Swift,
            &[
                "class_declaration",
                "protocol_declaration",
                "function_declaration",
                "protocol_function_declaration",
                "init_declaration",
                "deinit_declaration",
                "subscript_declaration",
                "property_declaration",
                "protocol_property_declaration",
                "enum_entry",
                "typealias_declaration",
                "associatedtype_declaration",
                "import_declaration",
                "inheritance_specifier",
                "call_expression",
                "navigation_expression",
                "navigation_suffix",
                "constructor_expression",
                "attribute",
            ],
            &[
                "name",
                "body",
                "declaration_kind",
                "target",
                "suffix",
                "inherits_from",
                "constructed_type",
            ],
        ),
    ];

    for &(lang, kinds, fields) in contracts {
        let ts_lang = ts_language(lang)
            .unwrap_or_else(|| panic!("expected tree-sitter grammar for {:?}", lang));
        for &kind in kinds {
            assert_ne!(
                ts_lang.id_for_node_kind(kind, true),
                0,
                "grammar {:?} missing expected named node kind {:?}",
                lang,
                kind
            );
        }
        for &field in fields {
            assert!(
                ts_lang.field_id_for_name(field).is_some(),
                "grammar {:?} missing expected field {:?}",
                lang,
                field
            );
        }
    }
}
