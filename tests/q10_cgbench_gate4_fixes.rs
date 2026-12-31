//! Fixes from the cgbench gate on aab3c2a: Java nested supertypes inherited from an enclosing
//! class's supertype, instance call chains typed from their root, generic return types and
//! overloads picked by argument types; Go element receivers (`routes[i].M()`) and type
//! assertions; copies of one Java class in several source trees; Kotlin `nonJvm` source sets;
//! static class references naming the receiver's class; and `impact` coverage that no longer
//! counts delegation in the target's own body, more specific guesses or method calls on values
//! as missed callers.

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

/// Edges of `kind` at `file:line` as destination `qualified_name@path`.
fn edges_at(tmp: &TempDir, kind: EdgeKind, file: &str, line: usize) -> Vec<String> {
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
        .filter(|e| e.kind == kind && e.src_file_id == fid && e.line == Some(line))
        .map(|e| qn(e.dst_symbol_id))
        .collect();
    out.sort();
    out
}

fn calls_at(tmp: &TempDir, file: &str, line: usize) -> Vec<String> {
    edges_at(tmp, EdgeKind::Calls, file, line)
}

fn impact(tmp: &TempDir, spec: &str, direction: ImpactDirection) -> String {
    ripgraph::run_multi_impact_with_options(
        tmp.path(),
        &[spec.to_string()],
        None,
        ripgraph::graph::ImpactOptions { include_tests: true, direction, ..ripgraph::graph::ImpactOptions::new(1) },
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
    let out = impact(tmp, spec, ImpactDirection::Callers);
    let at = out.find("\"coverage\": \"").unwrap_or_else(|| panic!("{out}"));
    let rest = &out[at + "\"coverage\": \"".len()..];
    rest[..rest.find('"').unwrap()].to_string()
}

#[test]
fn java_nested_supertype_inherited_from_the_enclosing_class_supertype() {
    let tmp = TempDir::new().unwrap();
    let d = "src/main/java/p";
    write_file(
        &tmp,
        &format!("{d}/SimpleVisitor.java"),
        "package p;\npublic class SimpleVisitor {\n    public abstract static class AbstractBuilder<T, B> {\n        public B setFilter(final Object f) {\n            return null;\n        }\n    }\n}\n",
    );
    write_file(
        &tmp,
        &format!("{d}/CountingVisitor.java"),
        "package p;\npublic class CountingVisitor extends SimpleVisitor {\n    public abstract static class AbstractBuilder<T, B> extends SimpleVisitor.AbstractBuilder<T, B> {\n        public B setPathCounters(final Object c) {\n            return null;\n        }\n    }\n}\n",
    );
    write_file(
        &tmp,
        &format!("{d}/AccumulatorVisitor.java"),
        "package p;\npublic class AccumulatorVisitor extends CountingVisitor {\n    public static class Builder extends AbstractBuilder<AccumulatorVisitor, Builder> {\n        public AccumulatorVisitor get() {\n            return null;\n        }\n    }\n\n    public static Builder builder() {\n        return new Builder();\n    }\n\n    public static AccumulatorVisitor withCounters() {\n        return builder().setPathCounters(null).get();\n    }\n\n    public static AccumulatorVisitor withFilter() {\n        return builder().setFilter(null).get();\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at14 = calls_at(&tmp, "AccumulatorVisitor.java", 14);
    assert!(
        at14.iter().any(|c| c.starts_with("CountingVisitor::AbstractBuilder::setPathCounters@")),
        "{at14:?}"
    );
    let at18 = calls_at(&tmp, "AccumulatorVisitor.java", 18);
    assert!(at18.iter().any(|c| c.starts_with("SimpleVisitor::AbstractBuilder::setFilter@")), "{at18:?}");
    assert_eq!(coverage(&tmp, "CountingVisitor.java:AbstractBuilder::setPathCounters"), "exact");
}

#[test]
fn java_instance_chain_typed_from_field_and_generic_return_type() {
    let tmp = TempDir::new().unwrap();
    let d = "src/main/java/p";
    write_file(
        &tmp,
        &format!("{d}/IOComparator.java"),
        "package p;\nimport java.util.Comparator;\npublic interface IOComparator<T> {\n    int compare(T t, T u);\n    default Comparator<T> asComparator() {\n        return null;\n    }\n}\n",
    );
    write_file(
        &tmp,
        &format!("{d}/IOSpliterator.java"),
        "package p;\npublic interface IOSpliterator<T> {\n    default IOComparator<? super T> getComparator() {\n        return null;\n    }\n}\n",
    );
    write_file(
        &tmp,
        &format!("{d}/UncheckedIOSpliterator.java"),
        "package p;\nimport java.util.Comparator;\nfinal class UncheckedIOSpliterator<T> {\n    private final IOSpliterator<T> delegate;\n    UncheckedIOSpliterator(final IOSpliterator<T> delegate) {\n        this.delegate = delegate;\n    }\n    public Comparator<? super T> getComparator() {\n        return delegate.getComparator().asComparator();\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at9 = calls_at(&tmp, "UncheckedIOSpliterator.java", 9);
    assert!(at9.iter().any(|c| c.starts_with("IOComparator::asComparator@")), "{at9:?}");
    assert!(at9.iter().any(|c| c.starts_with("IOSpliterator::getComparator@")), "{at9:?}");
    assert!(!at9.iter().any(|c| c.starts_with("UncheckedIOSpliterator::")), "{at9:?}");
}

#[test]
fn java_overload_picked_by_argument_types() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Digest.java",
        "package p;\nimport java.security.MessageDigest;\npublic class Digest {\n    public Digest setMessageDigest(final MessageDigest md) {\n        return this;\n    }\n    public Digest setMessageDigest(final String algorithm) {\n        return this;\n    }\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Use.java",
        "package p;\nimport java.security.MessageDigest;\npublic class Use {\n    void a(Digest d, String name) throws Exception {\n        d.setMessageDigest(MessageDigest.getInstance(\"SHA-512\"));\n        d.setMessageDigest(\"SHA-512\");\n        d.setMessageDigest(name);\n        d.setMessageDigest(pick());\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let by_object = calls_at(&tmp, "Use.java", 5);
    assert_eq!(by_object.iter().filter(|c| c.starts_with("Digest::setMessageDigest@")).count(), 1, "{by_object:?}");
    let by_string = calls_at(&tmp, "Use.java", 6);
    assert_eq!(by_string.iter().filter(|c| c.starts_with("Digest::setMessageDigest@")).count(), 1, "{by_string:?}");
    // A parameter shows its declared type (`String name`).
    let by_param = calls_at(&tmp, "Use.java", 7);
    assert_eq!(by_param.iter().filter(|c| c.starts_with("Digest::setMessageDigest@")).count(), 1, "{by_param:?}");
    // The argument's type is not shown: both overloads stay, marked ambiguous.
    let unknown = calls_at(&tmp, "Use.java", 8);
    assert_eq!(unknown.iter().filter(|c| c.starts_with("Digest::setMessageDigest@")).count(), 2, "{unknown:?}");
    let by_name = impact(&tmp, "Digest.java:L7", ImpactDirection::Callers);
    assert!(by_name.contains("\"line\": 7"), "{by_name}");
    let first = impact(&tmp, "Digest.java:L4", ImpactDirection::Callers);
    assert!(first.contains("\"line\": 5"), "{first}");
    assert!(!first.contains("\"line\": 6,"), "{first}");
}

#[test]
fn java_copies_of_one_class_link_the_main_tree_copy() {
    let tmp = TempDir::new().unwrap();
    for d in ["guava/src", "android/guava/src", "guava-gwt/src-super/com/google/common/collect/super"] {
        write_file(
            &tmp,
            &format!("{d}/com/google/common/collect/ImmutableMap.java"),
            "package com.google.common.collect;\npublic class ImmutableMap<K, V> {\n    public static <K, V> Builder<K, V> builder() {\n        return new Builder<K, V>();\n    }\n    public static class Builder<K, V> {\n        public ImmutableMap<K, V> build() {\n            return null;\n        }\n    }\n}\n",
        );
    }
    write_file(
        &tmp,
        "guava-tests/test/com/google/common/cache/EmptyCachesTest.java",
        "package com.google.common.cache;\nimport com.google.common.collect.ImmutableMap;\npublic class EmptyCachesTest {\n    public void testIt() {\n        ImmutableMap.Builder<String, String> builder = ImmutableMap.builder();\n        builder.build();\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    for line in [5, 6] {
        let at = calls_at(&tmp, "EmptyCachesTest.java", line);
        assert_eq!(at.len(), 1, "{line}: {at:?}");
        assert!(at[0].ends_with("@guava/src/com/google/common/collect/ImmutableMap.java"), "{at:?}");
    }
}

#[test]
fn go_element_receiver_and_type_assertion() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "go.mod", "module example.com/x\ngo 1.21\n");
    write_file(
        &tmp,
        "routes.go",
        "package x\n\ntype Route struct{ n int }\n\ntype RouteList []Route\n\nfunc (r *Route) ProvisionHandlers(ctx int) error {\n\treturn nil\n}\n\nfunc (routes RouteList) ProvisionHandlers(ctx int) error {\n\tfor i := range routes {\n\t\terr := routes[i].ProvisionHandlers(ctx)\n\t\tif err != nil {\n\t\t\treturn err\n\t\t}\n\t}\n\treturn nil\n}\n",
    );
    write_file(
        &tmp,
        "loader.go",
        "package x\n\ntype ConfigLoader interface {\n\tLoadConfig(ctx int) ([]byte, error)\n}\n\nfunc run(val any) {\n\t_, _ = val.(ConfigLoader).LoadConfig(1)\n}\n",
    );
    write_file(
        &tmp,
        "cmd/main.go",
        "package cmd\n\nfunc LoadConfig(configFile string) ([]byte, error) {\n\treturn nil, nil\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at13 = calls_at(&tmp, "routes.go", 13);
    assert_eq!(at13, vec!["Route::ProvisionHandlers@routes.go".to_string()]);
    // A method call on an asserted value is no missed caller of a free function.
    assert_eq!(coverage(&tmp, "cmd/main.go:LoadConfig"), "exact");
}

#[test]
fn kotlin_jvm_caller_never_links_a_non_jvm_source_set() {
    let tmp = TempDir::new().unwrap();
    for (set, body) in [
        ("commonMain", "expect interface BufferedSink {\n    fun writeUtf8(s: String): BufferedSink\n}\n"),
        ("jvmMain", "actual interface BufferedSink {\n    actual fun writeUtf8(s: String): BufferedSink\n}\n"),
        ("nonJvmMain", "actual interface BufferedSink {\n    actual fun writeUtf8(s: String): BufferedSink\n}\n"),
    ] {
        write_file(&tmp, &format!("okio/src/{set}/kotlin/okio/BufferedSink.kt"), &format!("package okio\n\n{body}"));
    }
    write_file(
        &tmp,
        "okio/src/jvmTest/kotlin/okio/RoundTripTest.kt",
        "package okio\n\nfun use(sink: BufferedSink) {\n    sink.writeUtf8(\"a\")\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at4 = calls_at(&tmp, "RoundTripTest.kt", 4);
    assert!(!at4.iter().any(|c| c.contains("nonJvmMain")), "{at4:?}");
    assert!(!at4.is_empty(), "{at4:?}");
}

#[test]
fn coverage_ignores_delegation_in_the_target_body() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "go.mod", "module example.com/x\ngo 1.21\n");
    write_file(
        &tmp,
        "fs.go",
        "package x\n\nimport \"os\"\n\ntype OsFS struct{}\n\nfunc (OsFS) Open(name string) (*os.File, error) { return os.Open(name) }\n",
    );
    write_file(&tmp, "use.go", "package x\n\nfunc use() {\n\t_, _ = OsFS{}.Open(\"a\")\n}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(coverage(&tmp, "fs.go:OsFS::Open"), "exact");
}

#[test]
fn callees_list_the_static_method_not_every_override() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Connection.java",
        "package p;\npublic class Connection {\n    public Object getSchemaBuilder() {\n        return null;\n    }\n}\n",
    );
    for sub in ["MySqlConnection", "SqliteConnection"] {
        write_file(
            &tmp,
            &format!("src/main/java/p/{sub}.java"),
            &format!("package p;\npublic class {sub} extends Connection {{\n    public Object getSchemaBuilder() {{\n        return null;\n    }}\n}}\n"),
        );
    }
    write_file(
        &tmp,
        "src/main/java/p/Use.java",
        "package p;\npublic class Use {\n    void run(Connection c) {\n        c.getSchemaBuilder();\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = impact(&tmp, "Use::run", ImpactDirection::Callees);
    assert!(out.contains("Connection::getSchemaBuilder"), "{out}");
    assert!(!out.contains("MySqlConnection::getSchemaBuilder"), "{out}");
    assert!(!out.contains("SqliteConnection::getSchemaBuilder"), "{out}");
}
