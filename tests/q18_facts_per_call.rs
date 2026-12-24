//! Q18: what is known about each single call: which types a file has, what a name stands for on
//! its line, and which of several functions with one name can be meant.

use ripgraph::call_result::CallResult;
use ripgraph::store::GraphStore;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn index(root: &Path, files: &[(&str, &str)]) -> GraphStore {
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    ripgraph::index_repo(root, 0, true).unwrap();
    GraphStore::open(root).unwrap()
}

/// Every call of `callee` in `from`, by line: what it links to (`file:name`), and its result.
fn links(files: &[(&str, &str)], from: &str, callee: &str) -> Vec<(Vec<String>, CallResult)> {
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), files);
    let files = store.all_files().unwrap();
    let from = files.iter().find(|f| f.path == from).unwrap().id;
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();
    let mut calls: Vec<_> =
        store.raw_calls().unwrap().into_iter().filter(|c| c.file_id == from && c.callee == callee).collect();
    calls.sort_by_key(|c| c.line);
    let targets = |line| {
        let mut out: Vec<String> = edges
            .iter()
            .filter(|e| e.src_file_id == from && e.line == Some(line))
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .filter(|s| s.name == callee)
            .map(|s| format!("{}:{}", files.iter().find(|f| f.id == s.file_id).unwrap().path, s.qualified_name))
            .collect();
        out.sort();
        out.dedup();
        out
    };
    calls.into_iter().map(|c| (targets(c.line), c.result)).collect()
}

/// The targets of the first call.
fn link(files: &[(&str, &str)], from: &str, callee: &str) -> Vec<String> {
    links(files, from, callee).swap_remove(0).0
}

#[test]
fn a_private_function_of_another_file_does_not_hide_the_one_that_is_meant() {
    let pipeline = "package a.pipe\nclass Pipeline<A> {\n    fun add() {}\n}\nfun <A> Pipeline<A>.execute(context: A, subject: A) {}\n";
    let user = "package a.util\nimport a.pipe.*\nclass T {\n    fun one(p: Pipeline<Int>) {\n        p.execute(1, 2)\n    }\n}\n";
    let other = |visibility: &str| format!("package a.util\nimport a.pipe.*\nclass U {{\n    {visibility}fun Pipeline<Int>.execute(a: Int, b: Int) {{}}\n    fun two(p: Pipeline<Int>) {{\n        p.execute(1, 2)\n    }}\n}}\n");
    let private = other("private ");
    let files = [("P.kt", pipeline), ("T.kt", user), ("U.kt", private.as_str())];
    assert_eq!(link(&files, "T.kt", "execute"), ["P.kt:Pipeline::execute"]);
    // In its own file the private one is the one that is meant.
    assert_eq!(link(&files, "U.kt", "execute"), ["U.kt:Pipeline::execute"]);
}

#[test]
fn a_kotlin_class_with_a_version_per_platform_is_one_class() {
    let server = |word: &str, body: &str| format!("package a\n{word} open class Server {{\n    {word} fun start(wait: Boolean){body}\n}}\n");
    let (expect, actual) = (server("expect", "").replace("    expect fun", "    fun"), server("actual", " {}"));
    let files = |main: &'static str| {
        vec![
            ("src/commonMain/kotlin/Server.kt", expect.clone()),
            ("src/jvmMain/kotlin/Server.kt", actual.clone()),
            ("src/linuxMain/kotlin/Server.kt", actual.clone()),
            ("src/macosMain/kotlin/Server.kt", actual.clone()),
            ("src/jsMain/kotlin/Server.kt", actual.clone()),
            ("src/commonMain/kotlin/Main.kt", format!("package a\n{main}")),
        ]
    };
    for main in ["fun main(s: Server) {\n    s.start(true)\n}\n", "class Test : Server() {\n    fun main() {\n        start(true)\n    }\n}\n"] {
        let files = files(main);
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let to = link(&files, "src/commonMain/kotlin/Main.kt", "start");
        assert!(to.contains(&"src/commonMain/kotlin/Server.kt:Server::start".to_string()), "{main}: {to:?}");
    }
    // Four classes with that name and no `actual`: which one is meant is not known.
    let files: Vec<(String, String)> = (0..4).map(|i| (format!("p{i}/S.kt"), format!("package p{i}\nclass Server {{\n    fun start(wait: Boolean) {{}}\n}}\n"))).collect();
    let mut files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    files.push(("Main.kt", "package a\nfun main(s: Server) {\n    s.start(true)\n}\n"));
    assert_eq!(link(&files, "Main.kt", "start"), [""; 0]);
}
