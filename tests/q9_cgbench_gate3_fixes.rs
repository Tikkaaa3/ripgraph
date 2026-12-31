//! Fixes from the cgbench gate on 34c3313: C# classes asked by `file:name`, local functions,
//! attributes and extension methods on receivers of unknown type; Kotlin supertype
//! constructors, infix and extension calls, DSL lambda receivers, package visibility and
//! `expect` declarations; Swift `.init(..)` of an unnamed type; and `impact` coverage that
//! counts calls in files seeing the target through a package, namespace or module.

use ripgraph::model::EdgeKind;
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

fn callers(tmp: &TempDir, spec: &str) -> String {
    ripgraph::run_multi_impact_with_options(
        tmp.path(),
        &[spec.to_string()],
        None,
        ripgraph::graph::ImpactOptions { include_tests: true, ..ripgraph::graph::ImpactOptions::new(1) },
        1_000_000,
        1_000_000,
        true,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap()
}

fn coverage(tmp: &TempDir, spec: &str) -> String {
    let out = callers(tmp, spec);
    let at = out.find("\"coverage\": \"").unwrap_or_else(|| panic!("{out}"));
    let rest = &out[at + "\"coverage\": \"".len()..];
    rest[..rest.find('"').unwrap()].to_string()
}

fn slice(tmp: &TempDir, specs: &[&str]) -> String {
    let specs: Vec<String> = specs.iter().map(|s| s.to_string()).collect();
    ripgraph::run_slice(tmp.path(), &specs, 100_000, OutputFormat::Json, false).unwrap()
}

#[test]
fn csharp_class_by_file_name_is_the_class_not_its_constructors() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Model.cs",
        "namespace App;\n\npublic class Harness\n{\n    public Harness() { }\n\n    public Harness(int n) { }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    for spec in ["src/Model.cs:Harness", "Harness"] {
        let out = slice(&tmp, &[spec]);
        assert!(out.contains("\"lines\": \"3-8\""), "{spec}\n{out}");
        assert!(!out.contains("\"lines\": \"5-5\""), "{spec}\n{out}");
    }
}

#[test]
fn csharp_local_functions_attributes_and_untyped_extension_receivers() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Ext.cs",
        "using System.Security.Claims;\nnamespace App;\n\npublic static class ClaimsExtensions\n{\n    public static string GetUserId(this ClaimsPrincipal user) => \"\";\n}\n",
    );
    write_file(
        &tmp,
        "src/Attr.cs",
        "using System;\nnamespace App;\n\npublic class ParameterObsoleteAttribute : Attribute\n{\n}\n",
    );
    write_file(
        &tmp,
        "src/Ctrl.cs",
        "namespace App;\n\npublic class Ctrl\n{\n    [ParameterObsolete]\n    public string Run(Context context)\n    {\n        return Local(context.User.GetUserId());\n\n        static string Local(string s) => s;\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let ext = calls_at(&tmp, "src/Ctrl.cs", 8);
    assert!(ext.iter().any(|c| c.starts_with("ClaimsExtensions::GetUserId@")), "{ext:?}");
    assert!(ext.iter().any(|c| c.starts_with("Ctrl::Run::Local@")), "{ext:?}");
    let attr = calls_at(&tmp, "src/Ctrl.cs", 5);
    assert!(attr.iter().any(|c| c.starts_with("ParameterObsoleteAttribute@")), "{attr:?}");
}

#[test]
fn kotlin_supertype_constructor_infix_and_receiver_extension_calls() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/src/main/kotlin/okio/Util.kt",
        "package okio\n\ninfix fun Byte.and(other: Int): Int = toInt() and other\n\nopen class ForwardingSink(val delegate: Sink)\n\nclass Sink\n\nfun Sink.buffer(): Sink = this\n",
    );
    write_file(
        &tmp,
        "lib/src/main/kotlin/okio/Use.kt",
        "package okio\n\nclass Use {\n    fun run(b: Byte, s: Sink) {\n        val x = b and 0xff\n        val f = object : ForwardingSink(s) {}\n        s.buffer()\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let infix = calls_at(&tmp, "okio/Use.kt", 5);
    // The left operand's type is unknown and the standard library has `and` for the other
    // types: no link, so impact on `Byte.and` says its coverage is partial.
    assert!(!infix.iter().any(|c| c.starts_with("and@")), "{infix:?}");
    let sup = calls_at(&tmp, "okio/Use.kt", 6);
    assert!(sup.iter().any(|c| c.starts_with("ForwardingSink@")), "{sup:?}");
    let ext = calls_at(&tmp, "okio/Use.kt", 7);
    assert!(ext.iter().any(|c| c.starts_with("Sink::buffer@")), "{ext:?}");
}

#[test]
fn kotlin_dsl_lambda_receivers_pick_the_extension_of_that_receiver() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "server/src/io/ktor/server/routing/Routing.kt",
        "package io.ktor.server.routing\n\nopen class Route\nclass Routing : Route()\nclass Application\n\nfun Application.routing(configuration: Routing.() -> Unit) {}\nfun Route.param(name: String, build: Route.() -> Unit): Route = this\nfun Route.get(body: () -> Unit): Route = this\n",
    );
    write_file(
        &tmp,
        "client/src/io/ktor/client/request/Builders.kt",
        "package io.ktor.client.request\n\nclass HttpClient\n\nfun HttpClient.get(block: () -> Unit) {}\n",
    );
    write_file(
        &tmp,
        "tests/src/app/AppTest.kt",
        "package app\n\nimport io.ktor.server.routing.*\nimport io.ktor.client.request.*\n\nfun Application.module() {\n    routing {\n        param(\"x\") {\n            get {\n            }\n        }\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let got = calls_at(&tmp, "app/AppTest.kt", 9);
    assert_eq!(got, vec!["Route::get@server/src/io/ktor/server/routing/Routing.kt".to_string()]);
}

#[test]
fn kotlin_property_receivers_visible_packages_and_expect_declarations() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "io/common/src/io/ktor/pool/Pool.kt",
        "package io.ktor.pool\n\ninterface ObjectPool<T>\n\ninline fun <T : Any, R> ObjectPool<T>.useInstance(block: (T) -> R): R = TODO()\n\nval ByteArrayPool: ObjectPool<ByteArray> = TODO()\n",
    );
    write_file(&tmp, "tests/common/src/io/ktor/tests/utils/Gen.kt", "package io.ktor.tests.utils\n\nfun makeString(size: Int): String = \"\"\n");
    write_file(&tmp, "server/src/main/kotlin/ServerUtils.kt", "package test.server\n\nfun makeString(size: Int): String = \"x\"\n");
    write_file(&tmp, "lib/src/commonMain/kotlin/okio/Time.kt", "package okio\n\nexpect fun <T> withUtc(block: () -> T): T\n");
    write_file(&tmp, "lib/src/jvmMain/kotlin/okio/TimeJvm.kt", "package okio\n\nactual fun <T> withUtc(block: () -> T): T = block()\n");
    write_file(
        &tmp,
        "tests/common/src/io/ktor/tests/ContentTest.kt",
        "package io.ktor.tests\n\nimport io.ktor.pool.*\nimport io.ktor.tests.utils.*\nimport okio.withUtc\n\nfun check() {\n    ByteArrayPool.useInstance { it }\n    makeString(3)\n    withUtc { 1 }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let pool = calls_at(&tmp, "tests/ContentTest.kt", 8);
    assert!(pool.iter().any(|c| c.starts_with("ObjectPool::useInstance@")), "{pool:?}");
    let make = calls_at(&tmp, "tests/ContentTest.kt", 9);
    assert_eq!(make, vec!["makeString@tests/common/src/io/ktor/tests/utils/Gen.kt".to_string()]);
    let utc = calls_at(&tmp, "tests/ContentTest.kt", 10);
    // The expect declaration and each platform's actual one.
    assert!(utc.contains(&"withUtc@lib/src/commonMain/kotlin/okio/Time.kt".to_string()), "{utc:?}");
    assert!(utc.contains(&"withUtc@lib/src/jvmMain/kotlin/okio/TimeJvm.kt".to_string()), "{utc:?}");
}

#[test]
fn swift_implicit_init_resolves_by_argument_labels() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "Sources/Lib/Loc.swift",
        "struct SourceLocation {\n    var line: Int\n    init(path: String, line: Int) {\n        self.line = line\n    }\n}\n\nstruct Other {\n    init(name: String) {}\n}\n",
    );
    write_file(
        &tmp,
        "Sources/Lib/Use.swift",
        "func report(at location: SourceLocation) {}\n\nfunc use() {\n    report(at: .init(path: \"a\", line: 1))\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let got = calls_at(&tmp, "Sources/Lib/Use.swift", 4);
    assert!(got.iter().any(|c| c.starts_with("SourceLocation::init@")), "{got:?}");
    assert!(got.iter().any(|c| c.starts_with("SourceLocation@")), "{got:?}");
    assert!(!got.iter().any(|c| c.starts_with("Other")), "{got:?}");
}

#[test]
fn coverage_counts_calls_from_files_that_see_the_target_through_a_package() {
    // Kotlin: a star import of the target's package.
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "a/src/io/ktor/routing/Route.kt",
        "package io.ktor.routing\n\nclass Route {\n    fun handle(body: () -> Unit) {}\n}\n",
    );
    write_file(
        &tmp,
        "b/src/app/App.kt",
        "package app\n\nimport io.ktor.routing.*\n\nfun run(r: Any) {\n    unknown().handle { }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(coverage(&tmp, "a/src/io/ktor/routing/Route.kt:Route::handle"), "partial");

    // Swift: an `.init(x)` the resolver cannot type, in the type's module.
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Sources/Lib/Env.swift", "struct Environment {\n    init(_ values: [String: String]) {}\n}\n");
    write_file(
        &tmp,
        "Sources/Lib/Use.swift",
        "func run(environment: Environment) {}\n\nfunc use(env: [String: String]) {\n    run(environment: .init(env))\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(coverage(&tmp, "Sources/Lib/Env.swift:Environment"), "partial");

    // C#: a `using` of the target's namespace.
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Ext/ItemExtensions.cs",
        "namespace App.Ext;\n\npublic static class ItemExtensions\n{\n    public static bool HasKey(this object item, string key) => true;\n}\n",
    );
    write_file(
        &tmp,
        "src/Use/User.cs",
        "using App.Ext;\nnamespace App.Use;\n\npublic class User\n{\n    public bool Run(dynamic item) => Lookup().HasKey(\"k\", 1, 2);\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(coverage(&tmp, "src/Ext/ItemExtensions.cs:ItemExtensions::HasKey"), "partial");
}
