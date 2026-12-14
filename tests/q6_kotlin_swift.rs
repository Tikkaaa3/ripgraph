use ripgraph::graph::FindFilter;
use ripgraph::model::{EdgeKind, Language, SymbolKind};
use ripgraph::packer::OutputFormat;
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
fn q6_kotlin_packages_extensions_companion_expect_actual_java_interop_and_tests() {
    let tmp = TempDir::new().unwrap();
    // Skip .kts Gradle build scripts
    write_file(
        &tmp,
        "build.gradle.kts",
        "plugins { kotlin(\"multiplatform\") }\n",
    );
    // Common expect declaration
    write_file(
        &tmp,
        "okio/src/commonMain/kotlin/okio/Buffer.kt",
        r#"package okio

interface Sink {
    fun flush()
}

expect class FileSystem {
    fun openReadOnly(path: String): Buffer
}

class Buffer : Sink {
    val size: Long = 0
    constructor(cap: Int) : this()
    constructor()

    override fun flush() {}

    companion object {
        fun empty(): Buffer = Buffer()
    }
}
"#,
    );
    // Extension function in same package
    write_file(
        &tmp,
        "okio/src/commonMain/kotlin/okio/BufferInternal.kt",
        r#"package okio

fun Buffer.commonCopyTo(out: Buffer) {
    this.flush()
    out.flush()
}
"#,
    );
    // JVM actual implementation + caller
    write_file(
        &tmp,
        "okio/src/jvmMain/kotlin/okio/JvmFileSystem.kt",
        r#"package okio

actual class FileSystem {
    actual fun openReadOnly(path: String): Buffer = Buffer.empty()
}

class Runner(val buf: Buffer) {
    fun runAll(fs: FileSystem) {
        val localBuf = Buffer(16)
        localBuf.commonCopyTo(buf)
        fs.openReadOnly("a.txt")
    }
}
"#,
    );
    // Java file calling Kotlin Buffer (JVM language-family interop)
    write_file(
        &tmp,
        "okio/src/jvmMain/java/okio/JavaBridge.java",
        r#"package okio;
public class JavaBridge {
    public void bridge(Buffer b) {
        b.flush();
    }
}
"#,
    );
    // Kotlin Multiplatform test path
    write_file(
        &tmp,
        "okio/src/commonTest/kotlin/okio/BufferTest.kt",
        r#"package okio
class BufferTest {
    fun testCopy() {
        val b = Buffer()
        b.commonCopyTo(b)
    }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // `.kts` must be skipped, `.kt` indexed as Kotlin, `commonTest` marked is_test=true
    assert!(
        !files.iter().any(|f| f.path == "build.gradle.kts"),
        ".kts scripts must be skipped"
    );
    let buf_f = files
        .iter()
        .find(|f| f.path.ends_with("Buffer.kt"))
        .unwrap();
    assert_eq!(buf_f.language, Language::Kotlin);
    assert!(!buf_f.is_test);
    let test_f = files
        .iter()
        .find(|f| f.path.ends_with("BufferTest.kt"))
        .unwrap();
    assert!(
        test_f.is_test,
        "commonTest/*.kt must be classified as test file"
    );

    // Companion object method qualifies directly as `Buffer::empty` (no Companion scope)
    let empty_fn = syms
        .iter()
        .find(|s| s.qualified_name == "Buffer::empty")
        .expect("companion object method must qualify as Buffer::empty without Companion segment");
    assert_eq!(empty_fn.kind, SymbolKind::Method);

    // Extension function qualifies as `Buffer::commonCopyTo`
    let ext_fn = syms
        .iter()
        .find(|s| s.qualified_name == "Buffer::commonCopyTo")
        .expect("extension fun Buffer.commonCopyTo must qualify as Buffer::commonCopyTo");
    assert_eq!(ext_fn.kind, SymbolKind::Method);

    // `actual class FileSystem` has `Inherits` edge (`detail: "kt_actual"`) to `expect class FileSystem`
    let expect_fs = syms
        .iter()
        .find(|s| s.name == "FileSystem" && s.signature.starts_with("expect "))
        .unwrap();
    let actual_fs = syms
        .iter()
        .find(|s| s.name == "FileSystem" && s.signature.starts_with("actual "))
        .unwrap();
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Inherits
                && e.src_symbol_id == Some(actual_fs.id)
                && e.dst_symbol_id == Some(expect_fs.id)
                && e.detail == "kt_actual"
        }),
        "actual FileSystem must link to expect FileSystem with Inherits detail kt_actual"
    );

    // `find --name FileSystem` ranks `expect` ahead of `actual`
    let filter = FindFilter {
        kind: None,
        path_prefix: None,
        name_contains: Some("FileSystem"),
        exported_only: false,
        unused_only: false,
        min_callers: None,
        max_callers: None,
        include_tests: false,
        limit: 10,
    };
    let find_json = ripgraph::run_find(tmp.path(), &filter, OutputFormat::Json, false).unwrap();
    let fv: serde_json::Value = serde_json::from_str(&find_json).unwrap();
    let first_path = fv["items"][0]["symbol"]["file_path"].as_str().unwrap();
    assert!(
        first_path.ends_with("Buffer.kt"),
        "expect declaration must rank first in find --name FileSystem; got {first_path}"
    );

    // Calls inside `Runner::runAll`: `Buffer(16)` -> Buffer, `localBuf.commonCopyTo(buf)` -> `Buffer::commonCopyTo`
    let run_all = syms
        .iter()
        .find(|s| s.qualified_name == "Runner::runAll")
        .unwrap();
    let buffer_ctor = syms
        .iter()
        .find(|s| s.qualified_name == "Buffer::Buffer" && s.signature.contains("cap"))
        .unwrap();
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Calls
        && e.src_symbol_id == Some(run_all.id)
        && e.dst_symbol_id == Some(buffer_ctor.id)));
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(run_all.id)
                && e.dst_symbol_id == Some(ext_fn.id)
        }),
        "localBuf.commonCopyTo(buf) must resolve to extension Buffer::commonCopyTo"
    );

    // `Buffer.empty()` inside `actual fun openReadOnly` resolves to `Buffer::empty`
    let actual_open = syms
        .iter()
        .find(|s| {
            s.qualified_name == "FileSystem::openReadOnly" && s.signature.starts_with("actual ")
        })
        .unwrap();
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(actual_open.id)
                && e.dst_symbol_id == Some(empty_fn.id)
        }),
        "Buffer.empty() must resolve to companion method Buffer::empty"
    );

    // Java -> Kotlin interop: `JavaBridge::bridge` -> `Buffer::flush`
    let bridge = syms
        .iter()
        .find(|s| s.qualified_name == "JavaBridge::bridge")
        .unwrap();
    let flush = syms
        .iter()
        .find(|s| s.qualified_name == "Buffer::flush")
        .unwrap();
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(bridge.id)
                && e.dst_symbol_id == Some(flush.id)
        }),
        "JavaBridge.bridge(Buffer b) calling b.flush() must resolve to Kotlin Buffer::flush"
    );
}

#[test]
fn q6_swift_targets_extensions_protocols_inits_attributes_run_and_swift6() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "Sources/ArgumentParser/ParsableCommand.swift",
        r#"public protocol ParsableCommand {
    associatedtype Config
    mutating func run() throws
}

@propertyWrapper
public struct Option<Value> {
    public var wrappedValue: Value
    public init(wrappedValue: Value) {
        self.wrappedValue = wrappedValue
    }
}

public enum ParseError: Error {
    case invalidInput
    case missingFlag
}

public struct Parser: ParsableCommand {
    public typealias Config = Int
    public let name: String

    public init(name: String) {
        self.name = name
    }

    public mutating func run() throws {
        try parseTyped()
    }
}
"#,
    );
    // Swift extension in a separate file of the SAME target (`Sources/ArgumentParser/`)
    // plus Swift 6 typed throws `throws(ParseError)` and `#macro(...)`!
    write_file(
        &tmp,
        "Sources/ArgumentParser/Parser+Helpers.swift",
        r#"extension Parser {
    public func parseTyped() throws(ParseError) {
        let _ = #line
        #expect(true)
        self.finish()
    }

    public func finish() {}
}
"#,
    );
    // Consumer target importing `ArgumentParser`, using `@Option` property wrapper, `Parser(...)`, and `.run()`!
    write_file(
        &tmp,
        "Sources/App/Main.swift",
        r#"import ArgumentParser

public struct CliTool {
    @Option() var count: Int = 1

    public func start() throws {
        var p = Parser(name: "demo")
        try p.run()
    }
}
"#,
    );
    write_file(
        &tmp,
        "Tests/AppTests/CliTests.swift",
        r#"import ArgumentParser
import App

final class CliTests {
    func testStart() throws {
        let tool = CliTool()
        try tool.start()
    }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Swift 6 typed `throws(ParseError)` parses with zero parse errors!
    let ext_file = files
        .iter()
        .find(|f| f.path.ends_with("Parser+Helpers.swift"))
        .unwrap();
    assert_eq!(ext_file.language, Language::Swift);
    let st_json = ripgraph::collect_stats_json(tmp.path()).unwrap();
    assert!(
        st_json["parse_errors_by_language"].get("swift").is_none(),
        "tree-sitter-swift 0.7.x must parse Swift 6 `throws(ParseError)` cleanly with zero parse errors: {st_json}"
    );
    let test_file = files
        .iter()
        .find(|f| f.path.ends_with("CliTests.swift"))
        .unwrap();
    assert!(
        test_file.is_test,
        "Tests/AppTests/CliTests.swift must be classified as test file"
    );

    // `extension Parser` must NOT create a duplicate `Parser` struct/class symbol!
    let parser_types: Vec<_> = syms
        .iter()
        .filter(|s| s.name == "Parser" && matches!(s.kind, SymbolKind::Struct | SymbolKind::Class))
        .collect();
    assert_eq!(
        parser_types.len(),
        1,
        "extension Parser must be scope-only and not duplicate Parser type: {parser_types:?}"
    );

    // Outline members: protocol, associatedtype, typealias, enum_entry, property, init, extension methods
    assert!(syms
        .iter()
        .any(|s| s.name == "ParsableCommand" && s.kind == SymbolKind::Interface));
    assert!(syms
        .iter()
        .any(|s| s.qualified_name == "ParsableCommand::Config" && s.kind == SymbolKind::TypeAlias));
    assert!(syms
        .iter()
        .any(|s| s.qualified_name == "Parser::Config" && s.kind == SymbolKind::TypeAlias));
    assert!(syms
        .iter()
        .any(|s| s.qualified_name == "ParseError::invalidInput" && s.kind == SymbolKind::Field));
    assert!(syms
        .iter()
        .any(|s| s.qualified_name == "Parser::name" && s.kind == SymbolKind::Property));
    let parser_init = syms
        .iter()
        .find(|s| s.qualified_name == "Parser::init")
        .expect("Parser::init must be indexed");
    let parser_run = syms
        .iter()
        .find(|s| s.qualified_name == "Parser::run")
        .expect("Parser::run must be indexed");
    let parse_typed = syms
        .iter()
        .find(|s| s.qualified_name == "Parser::parseTyped")
        .expect("extension Parser { func parseTyped() } must qualify as Parser::parseTyped");
    let finish = syms
        .iter()
        .find(|s| s.qualified_name == "Parser::finish")
        .expect("extension Parser { func finish() } must qualify as Parser::finish");

    // Cross-file same-target call from `Parser::run` -> `extension Parser { parseTyped() }`
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(parser_run.id)
                && e.dst_symbol_id == Some(parse_typed.id)
        }),
        "Parser::run calling parseTyped() across same-target extension file must resolve"
    );
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(parse_typed.id)
                && e.dst_symbol_id == Some(finish.id)
        }),
        "self.finish() inside extension Parser must resolve to Parser::finish"
    );

    // Cross-target `import ArgumentParser`: `Parser(name: "demo")` -> `Parser::init`, `p.run()` -> `Parser::run` (NEVER dropped as noise!)
    let start_fn = syms
        .iter()
        .find(|s| s.qualified_name == "CliTool::start")
        .unwrap();
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(start_fn.id)
                && e.dst_symbol_id == Some(parser_init.id)
        }),
        "Parser(name: \"demo\") must resolve to Parser::init"
    );
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(start_fn.id)
                && e.dst_symbol_id == Some(parser_run.id)
        }),
        "p.run() MUST resolve to Parser::run (Swift noise list must never drop `run`)"
    );

    // `@Option` property wrapper attribute -> `Option` / `Option::init`
    let option_struct = syms
        .iter()
        .find(|s| s.name == "Option" && s.kind == SymbolKind::Struct)
        .unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(option_struct.id)),
        "@Option property wrapper must emit edge to Option struct"
    );
}

#[test]
fn kotlin_actual_links_only_to_its_own_package() {
    let tmp = TempDir::new().unwrap();
    for pkg in ["alpha", "beta"] {
        write_file(
            &tmp,
            &format!("common/{pkg}/Clock.kt"),
            &format!("package {pkg}\nexpect class Clock\n"),
        );
    }
    write_file(
        &tmp,
        "jvm/alpha/Clock.kt",
        "package alpha\nactual class Clock\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let expected = symbols
        .iter()
        .find(|s| s.file_path == "common/alpha/Clock.kt")
        .unwrap();
    let actual = symbols
        .iter()
        .find(|s| s.file_path == "jvm/alpha/Clock.kt")
        .unwrap();
    let links: Vec<_> = store
        .all_edges()
        .unwrap()
        .into_iter()
        .filter(|e| e.detail == "kt_actual" && e.src_symbol_id == Some(actual.id))
        .map(|e| e.dst_symbol_id)
        .collect();
    assert_eq!(links, [Some(expected.id)]);
}

#[test]
fn swift_extensions_stay_in_their_package_when_targets_share_a_name() {
    let tmp = TempDir::new().unwrap();
    for pkg in ["alpha", "beta"] {
        write_file(
            &tmp,
            &format!("{pkg}/Sources/Core/Clock.swift"),
            "struct Clock { func tick() { self.advance() } }\n",
        );
        write_file(
            &tmp,
            &format!("{pkg}/Sources/Core/Helpers.swift"),
            "extension Clock { func advance() {} }\n",
        );
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();
    for caller in symbols.iter().filter(|s| s.name == "tick") {
        let callee = symbols
            .iter()
            .find(|s| {
                s.name == "advance"
                    && s.file_path.split('/').next() == caller.file_path.split('/').next()
            })
            .unwrap();
        let calls: Vec<_> = edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(caller.id))
            .map(|e| e.dst_symbol_id)
            .collect();
        assert_eq!(calls, [Some(callee.id)]);
    }
    assert_eq!(symbols.iter().filter(|s| s.name == "tick").count(), 2);
}

#[test]
fn swift_ambiguous_initializers_only_link_the_type() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "Sources/App/Foo.swift",
        r#"struct Foo {
    init(count: Int) {}
    init(label: String) {}
}
func makeFoo() { let _ = Foo(count: 1) }
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let caller = symbols.iter().find(|s| s.name == "makeFoo").unwrap();
    let ty = symbols.iter().find(|s| s.name == "Foo").unwrap();
    assert_eq!(
        symbols
            .iter()
            .filter(|s| s.qualified_name == "Foo::init")
            .count(),
        2
    );
    let links: Vec<_> = store
        .all_edges()
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(caller.id))
        .map(|e| e.dst_symbol_id)
        .collect();
    assert_eq!(links, [Some(ty.id)]);
}
