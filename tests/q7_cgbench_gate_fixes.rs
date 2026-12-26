//! Fixes from the cgbench gate on 2fbb597: complete callee lists, Rust match-bound locals and
//! module privacy, PHP function-call receivers, Java static factory receivers, and Swift
//! closure parameters, file-level globals, test-target subfolders and closure arity.

use ripgraph::reranker::ClassifierBackend;
use ripgraph::model::{EdgeKind, ImpactDirection};
use ripgraph::packer::OutputFormat;
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

fn write_file(dir: &TempDir, rel: &str, content: &str) {
    let p = dir.path().join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

/// Calls at `file:line` as `caller -> callee` qualified names.
fn calls_at(tmp: &TempDir, file: &str, line: usize) -> Vec<String> {
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let files = store.all_files().unwrap();
    let fid = files.iter().find(|f| f.path.ends_with(file)).unwrap().id;
    let qn = |id: Option<i64>| {
        id.and_then(|id| symbols.iter().find(|s| s.id == id))
            .map(|s| s.qualified_name.clone())
            .unwrap_or_default()
    };
    let mut out: Vec<String> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_file_id == fid && e.line == Some(line))
        .map(|e| qn(e.dst_symbol_id))
        .collect();
    out.sort();
    out
}

#[test]
fn impact_callees_lists_every_direct_callee() {
    let tmp = TempDir::new().unwrap();
    let mut lib = String::new();
    for i in 0..9 {
        lib.push_str(&format!("int helper_{i}(int x) {{ return x + {i}; }}\n"));
    }
    write_file(&tmp, "lib.c", &lib);
    let mut body = String::from("int helper_0(int);\nint run(int x) {\n");
    for i in 0..9 {
        body.push_str(&format!("    x = helper_{i}(x);\n"));
    }
    body.push_str("    return x;\n}\n");
    write_file(&tmp, "main.c", &body);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = ripgraph::run_multi_impact(
        tmp.path(),
        &["run".to_string()],
        None,
        2,
        1,
        3500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
        false,
        ImpactDirection::Callees,
    )
    .unwrap();
    // More than six direct callees: none is dropped, and the count is stated.
    for i in 0..9 {
        assert!(out.contains(&format!("lib.c:helper_{i} ")), "helper_{i} missing:\n{out}");
    }
    assert!(out.contains("hop1=\"9\""), "{out}");
}

#[test]
fn rust_match_bound_local_and_private_methods_of_sibling_modules() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"x\"\nversion = \"0.1.0\"\n");
    write_file(&tmp, "src/lib.rs", "mod dir;\nmod walk;\nmod inc;\n");
    write_file(
        &tmp,
        "src/dir.rs",
        "#[derive(Clone)]\npub struct Ignore;\nimpl Ignore {\n    pub(crate) fn add_parents(&self, p: &str) -> Ignore { Ignore }\n}\n",
    );
    write_file(
        &tmp,
        "src/walk.rs",
        "pub struct Walker;\nimpl Walker {\n    fn add_parents(&mut self) -> Option<u8> { None }\n}\n",
    );
    write_file(
        &tmp,
        "src/inc.rs",
        r#"use crate::dir::Ignore;
enum RootIgnore { Unloaded(Ignore), Stdin }
pub struct Inc { ignore: RootIgnore, root: String }
impl Inc {
    fn root_ignore(&mut self) -> Option<Ignore> {
        let ignore = match self.ignore {
            RootIgnore::Unloaded(ref ignore) => ignore.clone(),
            RootIgnore::Stdin => return None,
        };
        let parents = ignore.add_parents(&self.root);
        Some(parents)
    }
}
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    // `ignore` is not a `RootIgnore` (the matched field), and the private
    // `Walker::add_parents` in the sibling module `walk` is not callable here.
    assert_eq!(calls_at(&tmp, "src/inc.rs", 10), ["Ignore::add_parents"]);
}

#[test]
fn php_function_call_receiver_uses_the_function_return_type() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Routing/Redirector.php",
        "<?php\nnamespace App\\Routing;\nclass Redirector {\n    public function route($name) { return null; }\n}\n",
    );
    write_file(
        &tmp,
        "src/Support/Uri.php",
        "<?php\nnamespace App\\Support;\nclass Uri {\n    public function redirect(): Uri { return $this; }\n}\n",
    );
    write_file(
        &tmp,
        "src/helpers.php",
        r#"<?php
use App\Routing\Redirector;
use App\Support\Uri;
function redirect($to = null): Redirector { return app('redirect'); }
function route($name) { return null; }
function to_route($name) {
    return redirect()->route($name);
}
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    // `redirect()` is the function (not `Uri::redirect`), and `->route()` is a method:
    // never the global function `route`.
    assert_eq!(calls_at(&tmp, "src/helpers.php", 7), ["Redirector::route", "redirect"]);
}

#[test]
fn java_static_factory_result_is_not_a_same_named_field() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/p/Bounded.java",
        r#"package p;
public class Bounded {
    abstract static class AbstractBuilder<T extends AbstractBuilder<T>> {
        public T setMaxCount(final long maxCount) { return null; }
    }
    public static class Builder extends AbstractBuilder<Builder> {
        public Bounded get() { return null; }
    }
    public static Builder builder() { return new Builder(); }
}
"#,
    );
    write_file(
        &tmp,
        "src/p/Other.java",
        "package p;\npublic class Other {\n    public static class Builder { public Other get() { return null; } }\n    public static Builder builder() { return new Builder(); }\n}\n",
    );
    write_file(
        &tmp,
        "src/p/Writer.java",
        "package p;\npublic class Writer {\n    private final StringBuilder builder = new StringBuilder();\n}\n",
    );
    write_file(
        &tmp,
        "src/p/Use.java",
        r#"package p;
import p.Writer;
public class Use {
    Bounded run(long limit) {
        return Bounded.builder().setMaxCount(limit).get();
    }
}
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    // `Writer.builder` is a `StringBuilder` field: no evidence for `Bounded.builder()`.
    assert!(
        calls_at(&tmp, "src/p/Use.java", 5).contains(&"Bounded::AbstractBuilder::setMaxCount".to_string()),
        "{:?}",
        calls_at(&tmp, "src/p/Use.java", 5)
    );
}

#[test]
fn swift_closure_parameters_globals_test_subfolders_and_closure_arity() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "Sources/Lib/Lib.swift",
        r#"public final class GraphResult {
    public func checkTarget(_ name: String) {}
}
public final class GraphResultXCTest {
    public func checkTarget(_ name: String) {}
}
public func GraphTester(_ graph: Int, _ result: (GraphResult) throws -> Void) rethrows {}
public final class Builder {
    public init() {}
    public func serve(_ name: String) {}
}
public final class Other {
    public func serve(_ name: String) {}
}
public func withTemp<R>(prefix: String = "", _ body: (String) throws -> R) rethrows -> R { try body("") }
public func withTemp<R>(prefix: String = "", _ body: (String, @escaping (String) -> Void) throws -> R) rethrows -> R { try body("") { _ in } }
public func withTemp<R>(dir: Int? = nil, _ body: (Int) async throws -> R) async rethrows -> R { try await body(0) }
public func withTemp<R>(dir: Int? = nil, _ body: (Int, Int) async throws -> R) async rethrows -> R { try await body(0, 0) }
public func joinPath(_ part: String) -> String { part }
public func joinPath(_ parts: String...) -> String { "" }
"#,
    );
    write_file(
        &tmp,
        "Tests/LibTests/Helpers.swift",
        "enum Graphs {\n    static func makeModule(name: String) -> Int { 0 }\n}\n",
    );
    write_file(
        &tmp,
        "Tests/LibTests/Fixtures/More.swift",
        "extension Graphs {\n    static func makeAll() -> Int {\n        self.makeModule(name: \"a\")\n    }\n}\n",
    );
    write_file(
        &tmp,
        "Tests/LibTests/LibTests.swift",
        r#"import Lib
let builder = Builder()
final class LibTests {
    func testA() {
        builder.serve("x")
    }
    func testB() {
        GraphTester(1) { result in
            result.checkTarget("Foo")
        }
        GraphTester(1) { (r: GraphResultXCTest) in
            r.checkTarget("Bar")
        }
    }
    func testC() throws {
        try withTemp { path, cleanup in
            print(path)
        }
        _ = joinPath("a")
    }
}
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let f = "Tests/LibTests/LibTests.swift";
    // A file-level `let` types its uses in the file's methods.
    assert_eq!(calls_at(&tmp, f, 5), ["Builder::serve"]);
    // A closure parameter takes the type the called function gives it; an explicit one wins.
    assert_eq!(calls_at(&tmp, f, 9), ["GraphResult::checkTarget"]);
    assert_eq!(calls_at(&tmp, f, 12), ["GraphResultXCTest::checkTarget"]);
    // Two closure parameters and no `await`: the sync overload taking two.
    let with_temp = calls_at(&tmp, f, 16);
    assert_eq!(with_temp, ["withTemp"], "{with_temp:?}");
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let files = store.all_files().unwrap();
    let fid = files.iter().find(|x| x.path.ends_with(f)).unwrap().id;
    let dst_line = |line: usize| -> Vec<usize> {
        let mut v: Vec<usize> = store
            .all_edges()
            .unwrap()
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls && e.src_file_id == fid && e.line == Some(line))
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .map(|s| s.start_line)
            .collect();
        v.sort();
        v
    };
    assert_eq!(dst_line(16), [16]);
    // A plain parameter beats a variadic one.
    assert_eq!(dst_line(19), [19]);
    // A test target's subfolder is the same module: its extension calls the type's members.
    assert_eq!(calls_at(&tmp, "Tests/LibTests/Fixtures/More.swift", 3), ["Graphs::makeModule"]);
}

#[test]
fn js_new_picks_the_class_declared_in_the_calling_test() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "test/logger.test.js",
        r#"const test = require('node:test')
class Base {}

test('first', t => {
  class MyDispatcher extends Base {
    run () {}
  }
  const d = new MyDispatcher()
  d.run()
})

test('second', t => {
  class MyDispatcher extends Base {}
  const d = new MyDispatcher()
})
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let files = store.all_files().unwrap();
    let fid = files.iter().find(|f| f.path.ends_with("logger.test.js")).unwrap().id;
    let class_lines_at = |line: usize| {
        let mut v: Vec<usize> = store
            .all_edges()
            .unwrap()
            .iter()
            .filter(|e| e.src_file_id == fid && e.line == Some(line))
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .filter(|s| s.name == "MyDispatcher")
            .map(|s| s.start_line)
            .collect();
        v.sort();
        v.dedup();
        v
    };
    assert_eq!(class_lines_at(8), vec![5]);
    assert_eq!(class_lines_at(14), vec![13]);
}
