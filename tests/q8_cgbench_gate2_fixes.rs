//! Fixes from the cgbench gate on 2a3a756: Swift type callees of same-named declarations,
//! `slice` overloads in mixed batches, Java overload callees, Rust closure return types,
//! self-rebinding and trait impls on foreign types, Ruby attribute readers, TS global
//! constructors and anonymous CommonJS exports.

use ripgraph::model::{EdgeKind, ImpactDirection};
use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

fn write_file(dir: &TempDir, rel: &str, content: &str) {
    let p = dir.path().join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

/// Calls at `file:line` as callee qualified names.
fn calls_at(tmp: &TempDir, file: &str, line: usize) -> Vec<String> {
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let files = store.all_files().unwrap();
    let fid = files.iter().find(|f| f.path.ends_with(file)).unwrap().id;
    let qn = |id: Option<i64>| {
        id.and_then(|id| symbols.iter().find(|s| s.id == id))
            .map(|s| format!("{}@{}", s.qualified_name, s.file_path))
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

fn callees(tmp: &TempDir, spec: &str) -> String {
    ripgraph::run_multi_impact_with_options(
        tmp.path(),
        &[spec.to_string()],
        None,
        ripgraph::graph::ImpactOptions { include_tests: true, direction: ImpactDirection::Callees, ..ripgraph::graph::ImpactOptions::new(1) },
        1_000_000,
        1_000_000,
        true,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap()
}

fn slice(tmp: &TempDir, specs: &[&str]) -> String {
    let specs: Vec<String> = specs.iter().map(|s| s.to_string()).collect();
    ripgraph::run_slice(tmp.path(), &specs, 100_000, OutputFormat::Json, false).unwrap()
}

#[test]
fn swift_type_callees_skip_other_declarations_of_the_same_name() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Sources/Lib/Make.swift", "func makeA() -> Int { 1 }\nfunc makeB() -> Int { 2 }\n");
    write_file(
        &tmp,
        "Tests/LibTests/ATests.swift",
        "import Lib\n\nprivate struct Foo {\n    var a = makeA()\n}\n",
    );
    write_file(
        &tmp,
        "Tests/LibTests/BTests.swift",
        "import Lib\n\nprivate struct Foo {\n    var b = makeB()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = callees(&tmp, "Tests/LibTests/ATests.swift:3");
    assert!(out.contains("makeA"), "{out}");
    assert!(!out.contains("makeB"), "another file's Foo leaked in:\n{out}");
}

#[test]
fn slice_returns_overloads_and_same_name_members_in_mixed_batches() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "Sources/Lib/Math.swift",
        "struct Average {\n    func validate() throws {\n    }\n}\n\nstruct Quantiles {\n    func validate() throws {\n    }\n}\n\nstruct Parser {\n    func parse(a: Int) {\n    }\n\n    func parse(b: String) {\n    }\n}\n\nstruct Workloads {\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    for batch in [
        vec!["Sources/Lib/Math.swift:validate"],
        vec!["Sources/Lib/Math.swift:validate", "Workloads"],
    ] {
        let out = slice(&tmp, &batch);
        assert!(out.contains("\"lines\": \"2-3\""), "{batch:?}\n{out}");
        assert!(out.contains("\"lines\": \"7-8\""), "{batch:?}\n{out}");
    }
    for batch in [
        vec!["Sources/Lib/Math.swift:Parser::parse"],
        vec!["Sources/Lib/Math.swift:Parser::parse", "Workloads"],
        vec!["Parser::parse", "Workloads"],
    ] {
        let out = slice(&tmp, &batch);
        assert!(out.contains("\"lines\": \"12-13\""), "{batch:?}\n{out}");
        assert!(out.contains("\"lines\": \"15-16\""), "{batch:?}\n{out}");
        assert!(!out.contains("\"lines\": \"2-3\""), "{batch:?}\n{out}");
    }
}

/// `slice file:name`: the functions of that name come before a variable of it.
#[test]
fn slice_shows_a_function_before_a_variable_of_its_name() {
    let tmp = TempDir::new().unwrap();
    let text = "struct Build {\n    var output: String = \"\"\n\n    func output(for name: String) -> String {\n        return name\n    }\n}\n";
    write_file(&tmp, "Sources/Lib/Build.swift", text);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = slice(&tmp, &["Sources/Lib/Build.swift:output"]);
    let at = |lines: &str| out.find(&format!("\"lines\": \"{lines}\"")).unwrap_or_else(|| panic!("{lines}\n{out}"));
    assert!(at("4-6") < at("2-2"), "{out}");
}

#[test]
fn slice_bare_name_prefers_the_called_definition() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "editor/libs/infer.js", "exports.Fn = function (name) {\n  return name;\n};\n");
    write_file(
        &tmp,
        "src/core.js",
        "export function Fn(js) {\n  return js;\n}\n",
    );
    for i in 0..3 {
        write_file(
            &tmp,
            &format!("src/use{i}.js"),
            "import { Fn } from './core.js';\n\nexport function use() {\n  return Fn(1);\n}\n",
        );
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = slice(&tmp, &["Fn"]);
    assert!(out.contains("src/core.js"), "{out}");
}

#[test]
fn java_callees_list_every_overload_at_one_call_site() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Streams.java",
        "package p;\n\nimport java.util.stream.Stream;\n\nclass Streams {\n    static <T> void forEach(Stream<T> stream) {\n        of(stream).count();\n    }\n\n    static <T> Stream<T> of(Iterable<T> values) {\n        return null;\n    }\n\n    static <T> Stream<T> of(Stream<T> stream) {\n        return stream;\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = callees(&tmp, "src/main/java/p/Streams.java:forEach");
    assert!(out.contains("Streams::of (L10-12)"), "{out}");
    assert!(out.contains("Streams::of (L14-16)"), "{out}");
}

#[test]
fn rust_closure_return_type_and_self_rebinding_keep_receiver_types() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"x\"\nversion = \"0.1.0\"\n");
    write_file(
        &tmp,
        "src/summary.rs",
        "pub struct Summary {\n    id: u32,\n}\n\nimpl Summary {\n    pub fn name(&self) -> u32 {\n        self.id\n    }\n}\n\npub struct Execs;\n\nimpl Execs {\n    pub fn run(&self) {}\n}\n",
    );
    write_file(
        &tmp,
        "src/lib.rs",
        "mod summary;\nuse crate::summary::{Execs, Summary};\n\nfn lock(summary: Summary, pair: Option<u32>) -> u32 {\n    let n = summary.name();\n    let summary = match pair {\n        Some(_) => summary,\n        None => summary,\n    };\n    n + summary.name()\n}\n\nfn t() {\n    let shallow = |c: Execs| -> Execs { c };\n    shallow(Execs).run();\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert!(calls_at(&tmp, "src/lib.rs", 5).iter().any(|c| c.starts_with("Summary::name@")));
    assert!(calls_at(&tmp, "src/lib.rs", 10).iter().any(|c| c.starts_with("Summary::name@")));
    assert!(calls_at(&tmp, "src/lib.rs", 15).iter().any(|c| c.starts_with("Execs::run@")));
}

#[test]
fn rust_trait_impl_on_a_foreign_type_in_the_callers_crate() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[workspace]\nmembers = [\"schemas\", \"app\"]\n");
    write_file(&tmp, "schemas/Cargo.toml", "[package]\nname = \"schemas\"\nversion = \"0.1.0\"\n");
    write_file(&tmp, "schemas/src/lib.rs", "pub struct Spec {\n    pub n: u32,\n}\n");
    write_file(
        &tmp,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nschemas = { path = \"../schemas\" }\n",
    );
    write_file(
        &tmp,
        "app/src/query.rs",
        "use schemas::Spec;\n\npub trait SpecQuery {\n    fn matches(&self, id: u32) -> bool;\n}\n\nimpl SpecQuery for Spec {\n    fn matches(&self, id: u32) -> bool {\n        self.n == id\n    }\n}\n",
    );
    write_file(
        &tmp,
        "app/src/lib.rs",
        "mod query;\nuse query::SpecQuery;\nuse schemas::Spec;\n\npub fn find(spec: Spec) -> bool {\n    spec.matches(1)\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let calls = calls_at(&tmp, "app/src/lib.rs", 6);
    assert!(calls.iter().any(|c| c == "Spec::matches@app/src/query.rs"), "{calls:?}");
}

#[test]
fn ruby_attribute_readers_of_the_callers_class() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/middleware/base.rb",
        "module Grape\n  module Middleware\n    class Base\n      def options\n        {}\n      end\n    end\n  end\nend\n",
    );
    write_file(
        &tmp,
        "lib/validators/base.rb",
        "module Grape\n  module Validators\n    class Base\n      def message\n        options[:message]\n      end\n\n      def full\n        scope.full_name(1)\n      end\n\n      private\n\n      attr_reader :options, :scope\n    end\n  end\nend\n",
    );
    write_file(
        &tmp,
        "lib/validators/child.rb",
        "module Grape\n  module Validators\n    class Child < Base\n      def text\n        options[:text]\n      end\n    end\n  end\nend\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(
        calls_at(&tmp, "lib/validators/base.rb", 5),
        vec!["Grape::Validators::Base::options@lib/validators/base.rb".to_string()]
    );
    let scope = calls_at(&tmp, "lib/validators/base.rb", 9);
    assert!(
        scope.contains(&"Grape::Validators::Base::scope@lib/validators/base.rb".to_string()),
        "{scope:?}"
    );
    // A subclass reads its ancestor's reader.
    assert_eq!(
        calls_at(&tmp, "lib/validators/child.rb", 5),
        vec!["Grape::Validators::Base::options@lib/validators/base.rb".to_string()]
    );
}

#[test]
fn ts_new_of_a_global_class_is_not_a_repo_function() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/dec.ts",
        "export const Response = (opts?: any) => {\n  return opts;\n};\nexport const Res = Response;\n",
    );
    write_file(&tmp, "lib/index.ts", "export * from './dec';\n");
    write_file(
        &tmp,
        "app/main.ts",
        "import { Res } from '../lib';\n\nexport class C {\n  get() {\n    return new Response('hello');\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert!(calls_at(&tmp, "app/main.ts", 5).is_empty());
}

#[test]
fn js_anonymous_module_exports_function_is_exports() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "examples/plugin.js",
        "'use strict'\n\nmodule.exports = function (fastify, opts, done) {\n  done()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    assert!(
        syms.iter()
            .any(|s| s.name == "exports" && s.file_path == "examples/plugin.js" && s.start_line == 3),
        "{:?}",
        syms.iter().map(|s| (&s.name, s.start_line)).collect::<Vec<_>>()
    );
}

#[test]
fn ruby_qualified_new_and_lexical_superclass() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/grape/request.rb",
        "module Grape\n  class Request\n    def initialize(env)\n      @env = env\n    end\n  end\nend\n",
    );
    write_file(
        &tmp,
        "lib/grape/use.rb",
        "module Grape\n  class Use\n    def rack(env)\n      Rack::Request.new(env)\n    end\n\n    def own(env)\n      Grape::Request.new(env)\n    end\n  end\nend\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    // `Rack::Request` is not `Grape::Request`.
    assert!(calls_at(&tmp, "lib/grape/use.rb", 4).is_empty(), "{:?}", calls_at(&tmp, "lib/grape/use.rb", 4));
    assert!(calls_at(&tmp, "lib/grape/use.rb", 8)
        .iter()
        .any(|c| c.starts_with("Grape::Request")));
}
