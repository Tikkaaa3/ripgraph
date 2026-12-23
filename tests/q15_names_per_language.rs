//! Q15: names that say nothing about what a call means belong to a language. A name of one
//! language's library hides no links of another. Each case with a near miss.

use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

/// What the calls of `callee` in the first file link to.
fn links(files: &[(&str, &str)], callee: &str) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let from = store.all_files().unwrap().iter().find(|f| f.path == files[0].0).unwrap().id;
    let symbols = store.all_symbols().unwrap();
    let mut out: Vec<String> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| e.src_file_id == from && e.kind == ripgraph::model::EdgeKind::Calls)
        .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
        .filter(|s| s.name == callee)
        .map(|s| s.qualified_name.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn php_has_no_names_of_rust_traits() {
    let run = |method: &str| {
        let used = format!("<?php\nnamespace App;\nuse App\\Query;\nfunction go($query) {{ $query->{method}('users'); }}\n");
        let query = format!("<?php\nnamespace App;\nclass Query {{\n    public function {method}($table) {{}}\n}}\n");
        links(&[("src/use.php", &used), ("src/Query.php", &query)], method)
    };
    assert_eq!(run("from"), vec!["Query::from"]);
    assert_eq!(run("concat"), vec!["Query::concat"]);
    // In every language.
    assert_eq!(run("push"), Vec::<String>::new());
}

#[test]
fn a_rust_trait_method_says_nothing_about_the_type() {
    let run = |method: &str| {
        let lib = format!("pub struct Index;\nimpl Index {{\n    pub fn {method}(&self) {{}}\n}}\npub fn go(all: &[Index]) {{\n    all.each(|one| {{ one.{method}(); }});\n}}\n");
        links(&[("src/lib.rs", &lib)], method)
    };
    assert_eq!(run("partial_cmp"), Vec::<String>::new());
    assert_eq!(run("compare"), vec!["Index::compare"]);
}

#[test]
fn kotlin_uses_the_names_of_java_objects() {
    let run = |method: &str| {
        let used = format!("package p\n\nfun go(all: List<Any>) {{\n    all.each {{ one -> one.{method}() }}\n}}\n\nclass Header {{\n    fun {method}(): Int = 1\n}}\n");
        links(&[("src/p/Use.kt", &used)], method)
    };
    assert_eq!(run("hashCode"), Vec::<String>::new());
    assert_eq!(run("canonicalize"), vec!["Header::canonicalize"]);
}
