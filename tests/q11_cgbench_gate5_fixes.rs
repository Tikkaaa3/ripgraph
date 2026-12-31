//! Calls found or lost at the 99e3a9c cgbench gate, each rule with its own example and a near miss.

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

/// Call edges at `file:line` as destination `qualified_name@path`.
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

#[allow(dead_code)]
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

#[allow(dead_code)]
fn coverage(tmp: &TempDir, spec: &str) -> String {
    let out = impact(tmp, spec, ImpactDirection::Callers);
    let at = out.find("\"coverage\": \"").unwrap_or_else(|| panic!("{out}"));
    let rest = &out[at + "\"coverage\": \"".len()..];
    rest[..rest.find('"').unwrap()].to_string()
}

#[test]
fn go_element_of_a_slice_of_named_slices_keeps_the_bound_type() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "labels.go",
        "package x\n\ntype Label struct{ Name string }\n\ntype Labels []Label\n\nfunc (ls Labels) Get(name string) string {\n\treturn \"\"\n}\n",
    );
    write_file(
        &tmp,
        "use.go",
        "package x\n\nfunc use() string {\n\tvar series []Labels\n\treturn series[0].Get(\"name\")\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at5 = calls_at(&tmp, "use.go", 5);
    assert!(at5.iter().any(|c| c.starts_with("Labels::Get@")), "{at5:?}");
}

#[test]
fn go_element_of_a_named_slice_of_interfaces_is_not_the_slice() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "ast.go",
        "package x\n\ntype Node interface{ Pos() int }\n\ntype Expr interface {\n\tNode\n}\n\ntype Exprs []Expr\n\nfunc (es Exprs) Pos() int {\n\treturn es[0].Pos()\n}\n\ntype Errs []error\n\nfunc (e Errs) Error() string {\n\treturn e[0].Error()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    // The element is an `Expr`, which embeds `Node`, or a library type: never the slice itself.
    for line in [12, 18] {
        let at = calls_at(&tmp, "ast.go", line);
        assert!(!at.iter().any(|c| c.starts_with("Exprs::") || c.starts_with("Errs::")), "{line}: {at:?}");
    }
}

#[test]
fn ruby_alias_and_class_body_self_calls() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/variable.rb",
        "module M\n  class Variable\n    attr_reader :captured_by_block\n\n    alias captured_by_block? captured_by_block\n\n    def mark\n      return if captured_by_block?\n    end\n  end\nend\n",
    );
    write_file(
        &tmp,
        "lib/base.rb",
        "module M\n  class Base\n    class << self\n      attr_accessor :command_name\n    end\n  end\nend\n",
    );
    write_file(
        &tmp,
        "lib/sub.rb",
        "module M\n  class Sub < Base\n    self.command_name = :sub\n\n    def run\n      1\n    end\n  end\nend\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at8 = calls_at(&tmp, "lib/variable.rb", 8);
    assert!(at8.iter().any(|c| c.starts_with("M::Variable::captured_by_block@")), "{at8:?}");
    let at3 = calls_at(&tmp, "lib/sub.rb", 3);
    assert!(at3.iter().any(|c| c.starts_with("M::Base::command_name=@")), "{at3:?}");
}

#[test]
fn ruby_alias_belongs_to_its_own_class() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/range.rb",
        "class Range2\n  attr_reader :column\n  alias_method :last_column, :column\n\n  def span\n    last_column\n  end\nend\n\nclass Offense\n  def last_column\n    2\n  end\n\n  def size\n    last_column\n  end\nend\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "lib/range.rb", 6), ["Range2::column@lib/range.rb"]);
    assert_eq!(calls_at(&tmp, "lib/range.rb", 16), ["Offense::last_column@lib/range.rb"]);
}

#[test]
fn kotlin_class_imported_from_another_library_shadows_the_repo_class() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "okio/src/commonMain/kotlin/okio/CommonPlatform.kt",
        "package okio\n\nexpect open class IOException(message: String?) : Exception\n",
    );
    write_file(
        &tmp,
        "okio/src/jvmMain/kotlin/okio/internal/Resources.kt",
        "package okio.internal\n\nimport java.io.IOException\n\nfun fail() {\n  throw IOException(\"read-only\")\n}\n",
    );
    write_file(
        &tmp,
        "okio/src/commonMain/kotlin/okio/Use.kt",
        "package okio\n\nfun failCommon() {\n  throw IOException(\"x\")\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let jvm = calls_at(&tmp, "Resources.kt", 6);
    assert!(!jvm.iter().any(|c| c.starts_with("IOException")), "{jvm:?}");
    let common = calls_at(&tmp, "Use.kt", 4);
    assert!(common.iter().any(|c| c.starts_with("IOException")), "{common:?}");
}

#[test]
fn kotlin_import_under_another_name_does_not_hide_the_repo_class() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/Errors.kt", "package app\n\nopen class IOException(message: String?) : Exception()\n");
    write_file(
        &tmp,
        "src/Use.kt",
        "package app\n\nimport java.io.IOException as JavaIOException\n\nfun fail() {\n  throw IOException(\"x\")\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at = calls_at(&tmp, "Use.kt", 6);
    assert!(at.iter().any(|c| c.starts_with("IOException")), "{at:?}");
}

#[test]
fn kotlin_import_of_a_java_class_of_the_repo_still_links() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/main/java/com/j/Helper.java", "package com.j;\npublic class Helper {\n  public Helper(int a) {}\n}\n");
    write_file(
        &tmp,
        "src/main/kotlin/app/Use.kt",
        "package app\n\nimport com.j.Helper\n\nfun make() {\n  Helper(1)\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at = calls_at(&tmp, "Use.kt", 6);
    assert!(at.iter().any(|c| c.starts_with("Helper")), "{at:?}");
}

#[test]
fn kotlin_call_result_receiver_is_typed_from_the_inner_call() {
    let tmp = TempDir::new().unwrap();
    let d = "okio/src/commonMain/kotlin/okio";
    write_file(&tmp, &format!("{d}/Source.kt"), "package okio\n\ninterface Source {\n  fun close()\n}\n");
    write_file(
        &tmp,
        &format!("{d}/BufferedSource.kt"),
        "package okio\n\ninterface BufferedSource : Source {\n  val buffer: Buffer\n  fun peek(): BufferedSource\n}\n",
    );
    write_file(
        &tmp,
        &format!("{d}/Buffer.kt"),
        "package okio\n\nclass Buffer : BufferedSource, Source {\n  override val buffer: Buffer get() = this\n  override fun peek(): BufferedSource = this\n  override fun close() {}\n  fun buffer(): Buffer = this\n}\n",
    );
    write_file(&tmp, &format!("{d}/Okio.kt"), "package okio\n\nfun Source.buffer(): BufferedSource {\n  return RealSource(this)\n}\n");
    write_file(
        &tmp,
        &format!("{d}/Use.kt"),
        "package okio\n\nfun pipe(): BufferedSource {\n  val buffer = Buffer()\n  return (buffer as Source).buffer().peek()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at5 = calls_at(&tmp, "Use.kt", 5);
    assert!(at5.iter().any(|c| c.starts_with("BufferedSource::peek@")), "{at5:?}");
}

#[test]
fn kotlin_property_named_like_a_call_result_stays_a_property() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Pipe.kt",
        "package app\n\nclass Tape {\n  fun rewind() {}\n}\n\nclass Deck {\n  fun rewind() {}\n}\n\nclass Player(val deck: Deck) {\n  fun deck(): Tape { return Tape() }\n  fun a() {\n    this.deck.rewind()\n  }\n  fun b() {\n    this.deck().rewind()\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "Pipe.kt", 14), ["Deck::rewind@src/Pipe.kt"]);
    let b: Vec<String> = calls_at(&tmp, "Pipe.kt", 17).into_iter().filter(|c| c.contains("rewind")).collect();
    assert_eq!(b, ["Tape::rewind@src/Pipe.kt"]);
}

#[test]
fn rust_field_behind_a_reference_with_a_lifetime() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"m\"\nversion = \"0.1.0\"\n");
    write_file(&tmp, "src/lib.rs", "pub mod seeker;\npub mod view;\n");
    write_file(
        &tmp,
        "src/seeker.rs",
        "pub struct Ending {}\nimpl Ending {\n    pub fn as_code(&self) -> u8 {\n        0\n    }\n}\npub struct Seeker {}\nimpl Seeker {\n    pub fn ending_of(&self) -> Ending {\n        Ending {}\n    }\n    pub fn advance_by(&mut self) {}\n}\npub struct Failure {\n    pub seeker: Ending,\n    pub cursor: Ending,\n}\n",
    );
    write_file(
        &tmp,
        "src/view.rs",
        "use crate::seeker::{Failure, Seeker};\n\npub struct View<'a> {\n    seeker: &'a Seeker,\n    cursor: &'a mut Seeker,\n}\nimpl<'a> View<'a> {\n    fn show(&mut self, _f: Failure) {\n        self.seeker.ending_of();\n        self.cursor.advance_by();\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at9 = calls_at(&tmp, "src/view.rs", 9);
    assert_eq!(at9, ["Seeker::ending_of@src/seeker.rs"]);
    let at10 = calls_at(&tmp, "src/view.rs", 10);
    assert_eq!(at10, ["Seeker::advance_by@src/seeker.rs"]);
}

#[test]
fn rust_macro_closure_params_and_test_crate_paths() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"m\"\nversion = \"0.1.0\"\n");
    write_file(&tmp, "src/lib.rs", "pub fn lib_fn() {}\n");
    write_file(&tmp, "tests/tests.rs", "#[macro_use]\nmod macros;\nmod util;\nmod binary;\n");
    write_file(
        &tmp,
        "tests/macros.rs",
        "macro_rules! rgtest {\n    ($name:ident, $fun:expr) => {\n        #[test]\n        fn $name() {\n            let (dir, cmd) = crate::util::setup();\n            $fun(dir, cmd);\n        }\n    };\n}\n",
    );
    write_file(
        &tmp,
        "tests/util.rs",
        "pub struct Dir {}\npub struct TestCommand {\n    cmd: std::process::Command,\n}\nimpl TestCommand {\n    pub fn args(&mut self, a: &[&str]) -> &mut TestCommand {\n        self.cmd.args(a);\n        self\n    }\n}\npub fn setup() -> (Dir, TestCommand) {\n    todo!()\n}\n",
    );
    write_file(
        &tmp,
        "tests/binary.rs",
        "use crate::util::{Dir, TestCommand};\n\nrgtest!(mmap_match, |dir: Dir, mut cmd: TestCommand| {\n    cmd.args(&[\"--mmap\"]);\n});\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at4 = calls_at(&tmp, "tests/binary.rs", 4);
    assert!(at4.iter().any(|c| c == "TestCommand::args@tests/util.rs"), "{at4:?}");
    assert_eq!(coverage(&tmp, "tests/util.rs:TestCommand::args"), "exact");
}

#[test]
fn rust_default_method_of_a_trait_in_scope() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"m\"\nversion = \"0.1.0\"\n");
    write_file(
        &tmp,
        "src/lib.rs",
        "pub trait Finder {\n    fn find_at(&self, at: usize) -> usize;\n    fn find_first(&self) -> usize {\n        self.find_at(0)\n    }\n}\n",
    );
    write_file(&tmp, "tests/tests.rs", "mod util;\nmod scoped;\nmod unscoped;\n");
    write_file(
        &tmp,
        "tests/util.rs",
        "use m::Finder;\npub struct Needle {}\nimpl Finder for Needle {\n    fn find_at(&self, at: usize) -> usize {\n        at\n    }\n}\n",
    );
    write_file(
        &tmp,
        "tests/scoped.rs",
        "use m::Finder;\nuse crate::util::Needle;\n\nfn run(needle: Needle) {\n    needle.find_first();\n}\n",
    );
    // Without the trait in scope the call can't be the trait's.
    write_file(
        &tmp,
        "tests/unscoped.rs",
        "use crate::util::Needle;\n\nfn run(needle: Needle) {\n    needle.find_first();\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let scoped = calls_at(&tmp, "tests/scoped.rs", 5);
    assert!(scoped.iter().any(|c| c == "Finder::find_first@src/lib.rs"), "{scoped:?}");
    let unscoped = calls_at(&tmp, "tests/unscoped.rs", 4);
    assert!(unscoped.is_empty(), "{unscoped:?}");
}

#[test]
fn java_overload_hints_follow_the_scope_of_each_variable() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Sink.java",
        "package p;\nimport java.io.*;\npublic class Sink {\n    static void feed(InputStream in) {}\n    static void feed(Reader in) {}\n    static void feed(String[] in) {}\n    static void hold(String[][] in) {}\n    static void hold(String[] in) {}\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Use.java",
        "package p;\nimport java.io.*;\npublic class Use {\n    Reader src;\n    void a(FileInputStream src) {\n        Sink.feed(src);\n    }\n    void a() {\n        Sink.feed(src);\n    }\n    void b(String[][] rows) throws IOException {\n        Sink.hold(rows);\n        for (String[] row : rows) {\n            Sink.hold(row);\n        }\n        try (StringReader r = new StringReader(\"\")) {\n            Sink.feed(r);\n        }\n        { String r[] = {}; Sink.feed(r); }\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();
    let at = |line: usize| {
        let mut out: Vec<usize> = edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls && e.line == Some(line))
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .filter(|s| s.file_path.ends_with("Sink.java"))
            .map(|s| s.start_line)
            .collect();
        out.sort();
        out
    };
    assert_eq!(at(6), [4], "FileInputStream parameter");
    assert_eq!(at(9), [5], "the field `src`, not the other method's parameter");
    assert_eq!(at(12), [7], "String[][]");
    assert_eq!(at(14), [8], "String[] element of a String[][]");
    assert_eq!(at(17), [5], "try resource");
    assert_eq!(at(19), [6], "String r[]");
}

#[test]
fn java_static_method_is_hidden_not_overridden() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Bag.java",
        "package p;\npublic class Bag {\n    public static Bag pack(String a) {\n        return null;\n    }\n    public void shake(String a) {}\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/SortedBag.java",
        "package p;\npublic class SortedBag extends Bag {\n    public static SortedBag pack(String a) {\n        return null;\n    }\n    public void shake(String a) {}\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Use.java",
        "package p;\npublic class Use {\n    void run(Bag b) {\n        Bag.pack(\"x\");\n        b.shake(\"x\");\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "Use.java", 4), ["Bag::pack@src/main/java/p/Bag.java"]);
    assert_eq!(calls_at(&tmp, "Use.java", 5).len(), 2, "an instance method may run the override");
}

#[test]
fn java_static_overloads_in_another_source_root() {
    let tmp = TempDir::new().unwrap();
    // The class and its superclass, copied into an `android/` tree as guava does.
    for d in ["guava/src", "android/guava/src"] {
        write_file(
            &tmp,
            &format!("{d}/p/Base.java"),
            "package p;\npublic abstract class Base<E> {\n    public static <E> Base<E> copyOf(Iterable<? extends E> elements) {\n        return null;\n    }\n    public static <E> Base<E> copyOf(E[] elements) {\n        return null;\n    }\n}\n",
        );
        write_file(
            &tmp,
            &format!("{d}/p/Sorted.java"),
            "package p;\nimport java.util.Iterator;\npublic abstract class Sorted<E> extends Base<E> {\n    public static <E extends Comparable<? super E>> Sorted<E> copyOf(E[] elements) {\n        return null;\n    }\n    public static <E> Sorted<E> copyOf(Iterable<? extends E> elements) {\n        return null;\n    }\n    public static <E> Sorted<E> copyOf(Iterator<? extends E> elements) {\n        return null;\n    }\n    public static <Z> Sorted<Z> copyOf(Z[] elements) {\n        return null;\n    }\n}\n",
        );
    }
    write_file(
        &tmp,
        "guava-tests/test/p/SortedTest.java",
        "package p;\npublic class SortedTest {\n    Sorted<String> create(String[] elements) {\n        return Sorted.copyOf(elements);\n    }\n    void array() {\n        String[] array = {\"a\"};\n        Sorted.copyOf(array);\n        String items[] = {\"a\"};\n        Sorted.copyOf(items);\n    }\n    void base(String[] elements) {\n        Base.copyOf(elements);\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    // A shown `String[]` picks `copyOf(Comparable[])` of the main tree's class, ahead of the
    // superclass's overloads.
    for line in [4, 8, 10] {
        let at = calls_at(&tmp, "SortedTest.java", line);
        assert_eq!(at, vec!["Sorted::copyOf@guava/src/p/Sorted.java".to_string()], "{line}");
    }
    // A static method is hidden by a subclass's, never overridden: no fan-out to `Sorted`.
    let at13 = calls_at(&tmp, "SortedTest.java", 13);
    assert_eq!(at13, vec!["Base::copyOf@guava/src/p/Base.java".to_string()], "{at13:?}");
    // The superclass of each copy is the copy in its own tree.
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let path_of = |id: Option<i64>| {
        id.and_then(|id| symbols.iter().find(|s| s.id == id)).map(|s| s.file_path.clone()).unwrap_or_default()
    };
    let inherits: Vec<(String, String)> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| e.kind == EdgeKind::Inherits)
        .map(|e| (path_of(e.src_symbol_id), path_of(e.dst_symbol_id)))
        .collect();
    assert_eq!(inherits.len(), 2, "{inherits:?}");
    for (src, dst) in &inherits {
        assert_eq!(src.starts_with("android/"), dst.starts_with("android/"), "{inherits:?}");
    }
}

#[test]
fn java_overloads_of_the_class_come_before_the_superclass() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Cell.java",
        "package p;\npublic abstract class Cell {\n    public void store(Object v) {}\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/IntCell.java",
        "package p;\npublic class IntCell extends Cell {\n    public void store(int v) {}\n    public void store(Number v) {}\n    public static int join(int a) { return a; }\n    public static long join(long a) { return a; }\n    public static String join(String a) { return a; }\n    public static byte[] join(byte[] a) { return a; }\n}\n",
    );
    write_file(
        &tmp,
        "src/test/java/p/CellTest.java",
        "package p;\npublic class CellTest {\n    void run(IntCell c, byte[] raw) {\n        c.store(1);\n        IntCell.join(raw);\n        IntCell.join(unknown());\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "CellTest.java", 4), ["IntCell::store@src/main/java/p/IntCell.java"]);
    let by_int = impact(&tmp, "src/main/java/p/IntCell.java:L3", ImpactDirection::Callers);
    assert!(by_int.contains("CellTest.java"), "{by_int}");
    // One of four, by the array type; none of them when the argument shows nothing.
    let by_bytes = impact(&tmp, "src/main/java/p/IntCell.java:L8", ImpactDirection::Callers);
    assert!(by_bytes.contains("CellTest.java"), "{by_bytes}");
    assert!(calls_at(&tmp, "CellTest.java", 6).iter().all(|c| !c.starts_with("IntCell::join")));
}

#[test]
fn java_override_has_the_parameter_types_of_the_method_called() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Matcher.java",
        "package p;\npublic abstract class Matcher {\n    public abstract boolean fits(CharSequence a);\n    public abstract boolean fits(int[] a);\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/ExactMatcher.java",
        "package p;\npublic class ExactMatcher extends Matcher {\n    public boolean fits(CharSequence a) {\n        return true;\n    }\n    public boolean fits(int[] a) {\n        return false;\n    }\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Use.java",
        "package p;\npublic class Use {\n    boolean run(Matcher m, String s) {\n        return m.fits(s);\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at4 = calls_at(&tmp, "Use.java", 4);
    assert_eq!(at4.len(), 2, "{at4:?}");
    let other = impact(&tmp, "src/main/java/p/ExactMatcher.java:L6", ImpactDirection::Callers);
    assert!(!other.contains("Use.java"), "{other}");
}

#[test]
fn python_callees_keep_the_override_an_isinstance_check_narrows_to() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "reports.py",
        "class BaseReport:\n    def _to_json(self):\n        return {}\n\n\nclass TestReport(BaseReport):\n    pass\n",
    );
    write_file(
        &tmp,
        "subtests.py",
        "from reports import TestReport\n\n\nclass SubtestReport(TestReport):\n    def _to_json(self):\n        return {}\n\n\ndef to_serializable(report: TestReport):\n    if isinstance(report, SubtestReport):\n        return report._to_json()\n    return None\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = impact(&tmp, "subtests.py:to_serializable", ImpactDirection::Callees);
    assert!(out.contains("SubtestReport::_to_json"), "{out}");
    assert!(out.contains("BaseReport::_to_json"), "{out}");
}

#[test]
fn a_field_of_another_language_does_not_type_a_receiver() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/engine.rs",
        "pub struct RustEngine {\n    pub runner: ForeignRunner,\n}\n\npub struct ForeignRunner;\n\nimpl ForeignRunner {\n    pub fn execute_plan(&self) {}\n}\n\npub fn go(e: &RustEngine) {\n    e.runner.execute_plan();\n}\n",
    );
    write_file(&tmp, "src/real.ts", "export class TsRunner {\n  execute_plan(): void {}\n}\n");
    write_file(
        &tmp,
        "src/caller.ts",
        "import { TsRunner } from './real';\nexport function run(x: any) {\n  x.runner.execute_plan();\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let ts = calls_at(&tmp, "caller.ts", 3);
    assert!(!ts.iter().any(|c| c.contains("engine.rs")), "{ts:?}");
    let rs = calls_at(&tmp, "engine.rs", 12);
    assert_eq!(rs, ["ForeignRunner::execute_plan@src/engine.rs"]);
}

#[test]
fn an_unlinked_java_call_makes_a_kotlin_answer_partial() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/p/KotlinSvc.kt", "package p\n\nclass KotlinSvc {\n    fun ping(): Int = 1\n}\n");
    write_file(
        &tmp,
        "src/p/JavaCaller.java",
        "package p;\n\n\n\nclass JavaCaller {\n    void go(java.util.List<KotlinSvc> x) {\n        x.get(0).ping();\n    }\n}\n",
    );
    write_file(&tmp, "src/p/other.py", "def go(h):\n    return h.svc().pong()\n");
    write_file(&tmp, "src/p/Other.kt", "package p\n\nclass Other {\n    fun ping(): Int = 2\n}\n");
    write_file(&tmp, "src/p/Pong.kt", "package p\n\nclass PongSvc {\n    fun pong(): Int = 1\n}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert!(calls_at(&tmp, "JavaCaller.java", 7).iter().all(|c| !c.contains("ping")));
    assert_eq!(coverage(&tmp, "src/p/KotlinSvc.kt:L4"), "partial");
    // Python can't call the Kotlin method, so its call says nothing.
    assert_eq!(coverage(&tmp, "src/p/Pong.kt:L4"), "exact");
}

#[test]
fn go_element_of_a_slice_or_map_of_pointers_has_the_element_type() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "a.go",
        "package x\n\ntype Target struct{ n int }\n\nfunc (t *Target) hashIt() uint64 { return 0 }\n\ntype Other struct{}\n\nfunc (o *Other) hashIt() uint64 { return 1 }\n\nfunc A(targets []*Target, rest ...*Other) {\n\ttargets[0].hashIt()\n\trest[0].hashIt()\n}\n\nfunc B(fs []func() *Target) {\n\tfs[0].hashIt()\n}\n\nfunc C(byName map[[2]int]*Target, k [2]int) {\n\tbyName[k].hashIt()\n\tall := []*Other{}\n\tall[0].hashIt()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "a.go", 12), ["Target::hashIt@a.go"]);
    assert_eq!(calls_at(&tmp, "a.go", 13), ["Other::hashIt@a.go"]);
    // The element is a function: it has no methods of `Target`.
    let f = calls_at(&tmp, "a.go", 17);
    assert!(!f.iter().any(|c| c.starts_with("Target")), "{f:?}");
    assert_eq!(calls_at(&tmp, "a.go", 21), ["Target::hashIt@a.go"]);
    assert_eq!(calls_at(&tmp, "a.go", 23), ["Other::hashIt@a.go"]);
}

#[test]
fn rust_call_result_is_not_the_variable_of_that_name() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"x\"\nversion = \"0.1.0\"\n");
    write_file(
        &tmp,
        "src/lib.rs",
        "pub struct Plan;\nimpl Plan {\n    pub fn contents_of(&self) -> u8 { 0 }\n}\n\npub struct Draft;\nimpl Draft {\n    pub fn contents_of(&self) -> u8 { 1 }\n}\n\npub struct Pkg {\n    p: Plan,\n}\nimpl Pkg {\n    pub fn manifest(&self) -> &Plan { &self.p }\n}\n\npub fn draft() -> Draft { Draft }\n\npub fn go(me: &Pkg) {\n    me.manifest().contents_of();\n    let manifest = draft();\n    manifest.contents_of();\n    manifest.clone().contents_of();\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let to = |line: usize| {
        let mut v = calls_at(&tmp, "lib.rs", line);
        v.retain(|c| c.contains("contents_of"));
        v
    };
    assert_eq!(to(21), ["Plan::contents_of@src/lib.rs"]);
    assert_eq!(to(23), ["Draft::contents_of@src/lib.rs"]);
    assert_eq!(to(24), ["Draft::contents_of@src/lib.rs"]);
}

/// A parameter list longer than a stored signature: the types and names are long, the count is `n`.
fn long_params(n: usize, ty: &str) -> String {
    (0..n).map(|i| format!("{ty} aRatherLongParameterNameToFillTheHeader{i}")).collect::<Vec<_>>().join(", ")
}

#[test]
fn java_overload_with_a_long_header_keeps_its_argument_count() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/p/Builder.java",
        &format!(
            "package p;\n\npublic class Builder {{\n    public void configureAll({}) {{}}\n\n    public void configureAll(String one) {{}}\n\n    public void configureAll({}) {{}}\n}}\n",
            long_params(5, "String"),
            long_params(5, "Integer"),
        ),
    );
    write_file(
        &tmp,
        "src/p/Caller.java",
        "package p;\n\nclass Caller {\n    void go(Builder b, String s, Integer i) {\n        b.configureAll(s);\n        b.configureAll(i, i, i, i, i);\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let callers = |line: usize| impact(&tmp, &format!("src/p/Builder.java:L{line}"), ImpactDirection::Callers);
    let lists = |line: usize, site: &str| {
        let v: serde_json::Value = serde_json::from_str(&callers(line)).unwrap();
        v["report"]["all_hop1_files"].to_string().contains(site)
    };
    // One argument: only the overload of line 6. Five Integers: only the one of line 8.
    assert!(lists(6, "[5]"), "{}", callers(6));
    assert!(lists(8, "[6]"), "{}", callers(8));
    assert!(!lists(4, "Caller.java"), "{}", callers(4));
}

#[test]
fn a_long_header_keeps_its_return_type() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "a.kt",
        &format!(
            "package p\n\nclass Engine {{\n    fun igniteNow() {{}}\n}}\n\nclass Pump {{\n    fun igniteNow() {{}}\n}}\n\nclass Shop {{\n    fun makeEngine({}): Engine {{\n        return Engine()\n    }}\n\n    fun go() {{\n        makeEngine().igniteNow()\n    }}\n}}\n",
            (0..5).map(|i| format!("aRatherLongParameterNameToFillTheHeader{i}: () -> Unit = {{ }}")).collect::<Vec<_>>().join(", "),
        ),
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at17 = calls_at(&tmp, "a.kt", 17);
    assert!(at17.contains(&"Engine::igniteNow@a.kt".to_string()), "{at17:?}");
    assert!(!at17.iter().any(|c| c.starts_with("Pump")), "{at17:?}");
}

#[test]
fn sync_sees_java_overloads_that_swap_their_parameters() {
    let tmp = TempDir::new().unwrap();
    let builder = |a: &str, b: &str| {
        format!("package p;\n\npublic class Builder {{\n    public void configureAll({a} v) {{}}\n    public void configureAll({b} v) {{}}\n}}\n")
    };
    write_file(&tmp, "src/p/Builder.java", &builder("Integer", "String"));
    write_file(
        &tmp,
        "src/p/Caller.java",
        "package p;\n\nclass Caller {\n    void go(Builder b, String s) {\n        b.configureAll(s);\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let line = || {
        let store = GraphStore::open(tmp.path()).unwrap();
        let symbols = store.all_symbols().unwrap();
        let files = store.all_files().unwrap();
        let fid = files.iter().find(|f| f.path.ends_with("Caller.java")).unwrap().id;
        let mut lines: Vec<usize> = store
            .all_edges()
            .unwrap()
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls && e.src_file_id == fid)
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .map(|s| s.start_line)
            .collect();
        lines.sort_unstable();
        lines
    };
    assert_eq!(line(), [5]);
    write_file(&tmp, "src/p/Builder.java", &builder("String", "Integer"));
    ripgraph::index_repo(tmp.path(), 0, false).unwrap();
    assert_eq!(line(), [4]);
}

#[test]
fn cpp_default_arguments_of_a_member_defined_outside_its_class() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "p.cc",
        "struct Printer {\n  void OutputKeyOf(int a, int b, bool comma = true);\n  void OutputKeyOf(int a);\n  void Run();\n};\n\nvoid Printer::OutputKeyOf(int a, int b, bool comma) {}\n\nvoid Printer::OutputKeyOf(int a) {}\n\nvoid Printer::Run() {\n  OutputKeyOf(1, 2);\n  OutputKeyOf(1, 2, false);\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let to = |line: usize| {
        let mut v: Vec<usize> = store
            .all_edges()
            .unwrap()
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls && e.line == Some(line))
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .map(|s| s.start_line)
            .collect();
        v.sort_unstable();
        v
    };
    for line in [12, 13] {
        let at = to(line);
        assert!(at.contains(&7), "{line}: {at:?}");
        // One argument at most: never the target of these calls.
        assert!(!at.contains(&9), "{line}: {at:?}");
    }
}

#[test]
fn a_private_member_is_never_called_from_another_file() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/p/Golden.java",
        "package p;\n\npublic class Golden {\n    private void checkSame(Object a, Object b) {}\n    void run() {\n        checkSame(1, 2);\n    }\n    public static boolean sameKind(Object a, Object b) { return true; }\n    private static boolean sameKind(String a, Object b) { return true; }\n}\n",
    );
    write_file(
        &tmp,
        "src/p/Other.java",
        "package p;\n\nimport static org.junit.Assert.checkSame;\n\nclass Other {\n    void go(String s) {\n        checkSame(1, 2);\n        Golden.sameKind(s, s);\n    }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "Golden.java", 6), ["Golden::checkSame@src/p/Golden.java"]);
    assert_eq!(calls_at(&tmp, "Other.java", 7), [] as [&str; 0]);
    // The private overload fits the String better, but only the public one can be called here.
    let at8 = calls_at(&tmp, "Other.java", 8);
    assert!(at8.contains(&"Golden::sameKind@src/p/Golden.java".to_string()), "{at8:?}");
    let private = impact(&tmp, "src/p/Golden.java:L9", ImpactDirection::Callers);
    assert!(!private.contains("Other.java"), "{private}");
}

#[test]
fn a_private_modifier_that_leaves_the_declaration_open() {
    let tmp = TempDir::new().unwrap();
    // C#: the files of a partial class share their private members.
    write_file(&tmp, "A.cs", "namespace N;\npublic partial class Chaos\n{\n    private void RestartNow() { }\n}\n");
    write_file(&tmp, "B.cs", "namespace N;\npublic partial class Chaos\n{\n    public void Go() { RestartNow(); }\n}\n");
    // Kotlin: the primary constructor is private, the class and its other constructor are not.
    write_file(
        &tmp,
        "a.kt",
        "package p\n\nclass MediaKind private constructor(val a: String, val b: Int) {\n    constructor(a: String) : this(a, 1)\n}\n",
    );
    write_file(&tmp, "b.kt", "package p\n\nfun make() {\n    MediaKind(\"x\")\n}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "B.cs", 4), ["Chaos::RestartNow@A.cs"]);
    let kt = calls_at(&tmp, "b.kt", 4);
    assert!(kt.iter().any(|c| c.starts_with("MediaKind")), "{kt:?}");
}

/// `imports` edges of a file, as target paths.
fn imports_of(tmp: &TempDir, file: &str) -> Vec<String> {
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let path = |id: i64| files.iter().find(|f| f.id == id).unwrap().path.clone();
    let fid = files.iter().find(|f| f.path.ends_with(file)).unwrap().id;
    let mut out: Vec<String> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| e.kind == EdgeKind::Imports && e.src_file_id == fid)
        .map(|e| path(e.dst_file_id))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn an_import_is_not_a_repo_file_of_another_package() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/main/java/p/out/ByteSink.java", "package p.out;\npublic class ByteSink {\n  public void drain() {}\n}\n");
    write_file(
        &tmp,
        "src/main/java/p/Lib.java",
        "package p;\nimport java.io.ByteSink;\nclass Lib {\n  void run() { ByteSink s = make(); }\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Own.java",
        "package p;\nimport p.out.ByteSink;\nclass Own {\n  void run() { new ByteSink(); }\n}\n",
    );
    write_file(&tmp, "k/src/Trail.kt", "package q.util\n\nfun trailOf(s: String) = s\n");
    write_file(&tmp, "k/src/UseLib.kt", "package q\n\nimport java.nio.file.Trail\n\nfun a(t: Trail) = t\n");
    // Kotlin sources often leave out the common part of the package: the declaration counts.
    write_file(&tmp, "k/src/UseOwn.kt", "package q\n\nimport q.util.Trail\n\nfun b(t: Trail) = t\n");
    write_file(&tmp, "app/Screen/Failure.php", "<?php\nnamespace App\\Screen;\nclass Failure {}\n");
    write_file(&tmp, "app/A.php", "<?php\nnamespace App;\nuse Failure;\nclass A { function f() { throw new Failure(); } }\n");
    write_file(&tmp, "app/B.php", "<?php\nnamespace App;\nuse App\\Screen\\Failure;\nclass B { function f() { throw new Failure(); } }\n");
    write_file(&tmp, "cs/Docs/Telemetry.cs", "namespace Docs;\npublic class Telemetry { }\n");
    write_file(&tmp, "cs/Use.cs", "using Polly.Telemetry;\nnamespace App;\npublic class Use { }\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(imports_of(&tmp, "p/Lib.java"), Vec::<String>::new());
    assert_eq!(imports_of(&tmp, "p/Own.java"), ["src/main/java/p/out/ByteSink.java"]);
    assert_eq!(imports_of(&tmp, "UseLib.kt"), Vec::<String>::new());
    assert_eq!(imports_of(&tmp, "UseOwn.kt"), ["k/src/Trail.kt"]);
    assert_eq!(imports_of(&tmp, "app/A.php"), Vec::<String>::new());
    assert_eq!(imports_of(&tmp, "app/B.php"), ["app/Screen/Failure.php"]);
    assert_eq!(imports_of(&tmp, "cs/Use.cs"), Vec::<String>::new());
}

#[test]
fn java_static_import_links_to_the_method_of_the_named_class() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/p/Checks.java",
        "package p;\npublic class Checks extends BaseChecks {\n  public static <T> T sureOf(T t) { return t; }\n  public static <T> T sureOf(T t, String why) { return t; }\n  static class Inner {\n    static void sureOf(int k) {}\n    void begin() {}\n  }\n  public static Inner inner() { return new Inner(); }\n}\n",
    );
    write_file(&tmp, "src/p/BaseChecks.java", "package p;\npublic class BaseChecks {\n  public static void tidyUp(int k) {}\n}\n");
    write_file(&tmp, "src/p/Alt.java", "package p;\npublic class Alt {\n  public static int sureOf(int a, int b, int c) { return a; }\n}\n");
    write_file(
        &tmp,
        "src/q/Use.java",
        "package q;\nimport static p.Alt.sureOf;\nimport static p.Checks.inner;\nimport static p.Checks.sureOf;\nimport static p.Checks.tidyUp;\nclass Use {\n  void a() { sureOf(\"x\"); }\n  void b() { tidyUp(1); }\n  void c() { sureOf(1, 2, 3); }\n  void d(Runnable inner) { inner.begin(); }\n}\nclass Own {\n  void sureOf(String s) {}\n  void a() { sureOf(\"x\"); }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "q/Use.java", 7), ["Checks::sureOf@src/p/Checks.java"]);
    // Inherited static methods come with the class.
    assert_eq!(calls_at(&tmp, "q/Use.java", 8), ["BaseChecks::tidyUp@src/p/BaseChecks.java"]);
    // Two classes give the name: the arguments choose.
    assert_eq!(calls_at(&tmp, "q/Use.java", 9), ["Alt::sureOf@src/p/Alt.java"]);
    // A variable called like the imported method is no class.
    assert_eq!(calls_at(&tmp, "q/Use.java", 10), Vec::<String>::new());
    // Near miss: the calling class has the method, so the import does not count.
    assert_eq!(calls_at(&tmp, "q/Use.java", 14), ["Own::sureOf@src/q/Use.java"]);
}

#[test]
fn a_name_imported_from_a_library_is_not_the_repo_one() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Retry.kt",
        "package q\n\nclass RetryConfig {\n    fun postpone(ms: Long) {}\n}\n\nfun String.shorten(): String = this\n",
    );
    write_file(
        &tmp,
        "src/Lib.kt",
        "package r\n\nimport kotlinx.coroutines.postpone\nimport okio.lib.shorten\n\nfun a() {\n    postpone(5)\n    val s = \"abc\".shorten()\n}\n\nclass Own {\n    fun postpone(ms: Long) {}\n    fun b() {\n        postpone(5)\n    }\n}\n",
    );
    // Near miss: the import names the repo's own package.
    write_file(&tmp, "src/Repo.kt", "package r\n\nimport q.shorten\n\nfun c() {\n    val s = \"abc\".shorten()\n}\n");
    write_file(&tmp, "src/main/java/p/Spans.java", "package p;\npublic class Spans {\n  public static int onlyOne(int k) { return k; }\n}\n");
    write_file(
        &tmp,
        "src/main/java/p/UseLib.java",
        "package p;\nimport static java.util.Collections.onlyOne;\nclass UseLib {\n  void a() { onlyOne(1); }\n}\n",
    );
    write_file(&tmp, "app/Mail/Letter.php", "<?php\nnamespace App\\Mail;\nclass Letter {}\n");
    write_file(&tmp, "app/Mail/A.php", "<?php\nnamespace App\\Mail;\nuse Symfony\\Mime\\Letter;\nclass A {\n    function f() { return new Letter(); }\n}\n");
    write_file(&tmp, "app/Mail/B.php", "<?php\nnamespace App\\Mail;\nclass B {\n    function f() { return new Letter(); }\n}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "Lib.kt", 7), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "Lib.kt", 8), Vec::<String>::new());
    // A method of the calling class is proven, whatever the file imports.
    assert_eq!(calls_at(&tmp, "Lib.kt", 14), ["Own::postpone@src/Lib.kt"]);
    assert_eq!(calls_at(&tmp, "Repo.kt", 6), ["shorten@src/Retry.kt"]);
    assert_eq!(calls_at(&tmp, "UseLib.java", 4), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "Mail/A.php", 5), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "Mail/B.php", 4), ["Letter@app/Mail/Letter.php"]);
}

#[test]
fn a_receiver_of_a_library_type_does_not_reach_the_repo_class_of_that_name() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Bag.java",
        "package p;\npublic interface Bag {\n  interface Entry {\n    String fetchKey();\n  }\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Maybe.java",
        "package p;\npublic class Maybe {\n  public static Maybe ofNothing() { return null; }\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/q/UseLib.java",
        "package q;\nimport java.util.Map.Entry;\nimport java.util.Maybe;\nclass UseLib {\n  void a(Entry entry) { entry.fetchKey(); }\n  void b() { Maybe.ofNothing(); }\n  void c() { p.Maybe.ofNothing(); }\n}\n",
    );
    // Near miss: the same names, from the repo.
    write_file(
        &tmp,
        "src/main/java/q/UseRepo.java",
        "package q;\nimport p.Bag.Entry;\nimport p.Maybe;\nclass UseRepo {\n  void a(Entry entry) { entry.fetchKey(); }\n  void b() { Maybe.ofNothing(); }\n}\n",
    );
    write_file(&tmp, "src/Pipe.kt", "package r\n\nclass Pipe {\n    fun drainAll() {}\n}\n");
    write_file(
        &tmp,
        "src/UsePipe.kt",
        "package s\n\nimport kotlinx.io.Pipe\n\nfun Pipe.pourOut() {}\n\nfun a(pipe: Pipe) {\n    pipe.drainAll()\n    pipe.pourOut()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "q/UseLib.java", 5), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "q/UseLib.java", 6), Vec::<String>::new());
    // Written with its package, the class is the repo's, whatever the file imports.
    assert_eq!(calls_at(&tmp, "q/UseLib.java", 7), ["Maybe::ofNothing@src/main/java/p/Maybe.java"]);
    assert_eq!(calls_at(&tmp, "q/UseRepo.java", 5), ["Bag::Entry::fetchKey@src/main/java/p/Bag.java"]);
    assert_eq!(calls_at(&tmp, "q/UseRepo.java", 6), ["Maybe::ofNothing@src/main/java/p/Maybe.java"]);
    assert_eq!(calls_at(&tmp, "UsePipe.kt", 8), Vec::<String>::new());
    // An extension on the library type is the repo's.
    assert_eq!(calls_at(&tmp, "UsePipe.kt", 9), ["Pipe::pourOut@src/UsePipe.kt"]);
}

#[test]
fn a_base_class_imported_from_a_library_is_not_the_repo_class_of_that_name() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/Reader.java",
        "package p;\npublic class Reader {\n  public void pullAll() {}\n  public interface Entry {\n    String fetchKey();\n  }\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/q/LibReader.java",
        "package q;\nimport java.io.Reader;\nimport java.util.Map.Entry;\nclass LibReader extends Reader {\n  void a() { super.pullAll(); }\n  void b(LibReader r) { r.pullAll(); }\n}\nabstract class LibEntry implements Entry {\n  void c() { this.fetchKey(); }\n}\n",
    );
    // Near miss: the same class, from the repo.
    write_file(
        &tmp,
        "src/main/java/q/RepoReader.java",
        "package q;\nimport p.Reader;\nclass RepoReader extends Reader {\n  void a() { super.pullAll(); }\n  void b(RepoReader r) { r.pullAll(); }\n}\nabstract class RepoEntry implements Reader.Entry {\n  void c() { this.fetchKey(); }\n}\n",
    );
    write_file(
        &tmp,
        "app/Testing/BaseCase.php",
        "<?php\nnamespace App\\Testing;\nclass BaseCase {\n    function __construct() {}\n    function prepareAll() {}\n}\n",
    );
    write_file(
        &tmp,
        "tests/LibTest.php",
        "<?php\nnamespace Tests;\nuse Vendor\\Kit\\BaseCase;\nclass LibCase extends BaseCase {\n    function prepareAll() { parent::prepareAll(); }\n}\nfunction lib_case() { return new LibCase(); }\n",
    );
    write_file(
        &tmp,
        "tests/RepoTest.php",
        "<?php\nnamespace Tests;\nuse App\\Testing\\BaseCase;\nclass RepoCase extends BaseCase {\n    function prepareAll() { parent::prepareAll(); }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "q/LibReader.java", 5), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "q/LibReader.java", 6), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "q/LibReader.java", 9), Vec::<String>::new());
    let pull = ["Reader::pullAll@src/main/java/p/Reader.java"];
    assert_eq!(calls_at(&tmp, "q/RepoReader.java", 4), pull);
    assert_eq!(calls_at(&tmp, "q/RepoReader.java", 5), pull);
    assert_eq!(calls_at(&tmp, "q/RepoReader.java", 8), ["Reader::Entry::fetchKey@src/main/java/p/Reader.java"]);
    assert_eq!(calls_at(&tmp, "LibTest.php", 5), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "LibTest.php", 7), ["LibCase@tests/LibTest.php"]);
    assert_eq!(calls_at(&tmp, "RepoTest.php", 5), ["BaseCase::prepareAll@app/Testing/BaseCase.php"]);
}

#[test]
fn php_parent_is_a_class_and_a_variable_of_that_name_is_not() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "app/Link.php",
        "<?php\nnamespace App;\nclass Link {\n    protected Node $parent;\n    function a() { $this->parent->attachAll(); }\n    function b(Node $parent) { $parent->attachAll(); }\n}\n",
    );
    write_file(&tmp, "app/Node.php", "<?php\nnamespace App;\nclass Node {\n    function attachAll() {}\n    function parent(): Link { return new Link(); }\n}\n");
    write_file(
        &tmp,
        "app/Leaf.php",
        "<?php\nnamespace App;\nuse Vendor\\Kit\\Root;\nclass Leaf extends Root {\n    function attachAll() { parent::attachAll(); }\n}\nclass Twig extends Node {\n    function b() { parent::attachAll(); }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let attach = ["Node::attachAll@app/Node.php"];
    assert_eq!(calls_at(&tmp, "app/Link.php", 5), attach);
    assert_eq!(calls_at(&tmp, "app/Link.php", 6), attach);
    // The parent class is a library's: the type of some `$parent` field says nothing.
    assert_eq!(calls_at(&tmp, "app/Leaf.php", 5), Vec::<String>::new());
    assert_eq!(calls_at(&tmp, "app/Leaf.php", 8), attach);
}

#[test]
fn a_build_package_below_a_source_root_is_indexed_and_synced() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/build/Maker.java",
        "package p.build;\npublic class Maker {\n  public void makeItAll() {}\n}\n",
    );
    write_file(
        &tmp,
        "src/main/java/p/Use.java",
        "package p;\nimport p.build.Maker;\nclass Use {\n  void a(Maker m) { m.makeItAll(); }\n}\n",
    );
    // Near miss: the output folder of a project.
    write_file(&tmp, "app/build/generated/Gen.java", "package gen;\npublic class Gen {\n  void a(p.build.Maker m) { m.makeItAll(); }\n}\n");
    let output_indexed = || {
        let files = GraphStore::open(tmp.path()).unwrap().all_files().unwrap();
        files.iter().any(|f| f.path.starts_with("app/build"))
    };
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let make = ["Maker::makeItAll@src/main/java/p/build/Maker.java"];
    assert_eq!(calls_at(&tmp, "p/Use.java", 4), make);
    assert!(!output_indexed());
    // A file that appears there later is seen by a sync that is not told its name.
    write_file(
        &tmp,
        "src/main/java/p/build/Extra.java",
        "package p.build;\nclass Extra {\n  void a(Maker m) { m.makeItAll(); }\n}\n",
    );
    write_file(&tmp, "app/build/generated/Gen2.java", "package gen;\nclass Gen2 {\n  void a(p.build.Maker m) { m.makeItAll(); }\n}\n");
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(calls_at(&tmp, "build/Extra.java", 3), make);
    assert!(!output_indexed());
}

#[test]
fn java_chain_over_inherited_builder_methods_keeps_the_builder() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/p/AbstractMaker.java",
        "package p;\npublic abstract class AbstractMaker<T, B extends AbstractMaker<T, B>> {\n  public B withInput(String s) { return null; }\n  public abstract T makeIt();\n}\n",
    );
    for name in ["Lamp", "Chair"] {
        write_file(
            &tmp,
            &format!("src/main/java/p/{name}.java"),
            &format!("package p;\npublic class {name} {{\n  public static class Builder extends AbstractMaker<{name}, Builder> {{\n    public Builder setGloss(int g) {{ return this; }}\n    public {name} makeIt() {{ return null; }}\n  }}\n  public static Builder builder() {{ return new Builder(); }}\n}}\n"),
        );
    }
    write_file(
        &tmp,
        "src/main/java/q/Use.java",
        "package q;\nimport p.Chair;\nimport p.Lamp;\nclass Use {\n  void a() {\n    Lamp.builder()\n        .withInput(\"x\")\n        .setGloss(1)\n        .makeIt();\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "q/Use.java", 7), ["AbstractMaker::withInput@src/main/java/p/AbstractMaker.java"]);
    assert_eq!(calls_at(&tmp, "q/Use.java", 8), ["Lamp::Builder::setGloss@src/main/java/p/Lamp.java"]);
    assert_eq!(calls_at(&tmp, "q/Use.java", 9), ["Lamp::Builder::makeIt@src/main/java/p/Lamp.java"]);
}

fn links_of(tmp: &TempDir, from: &str) -> Vec<String> {
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let path = |id: i64| files.iter().find(|f| f.id == id).map(|f| f.path.clone()).unwrap_or_default();
    let mut out: Vec<String> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| path(e.src_file_id) == from)
        .map(|e| format!("{:?} {:?} {} {}", e.kind, e.line, path(e.dst_file_id), e.detail))
        .collect();
    out.sort();
    out
}

/// Deletes `file`, syncs, brings it back and syncs again: `from` must have the links of a fresh
/// index each time.
fn delete_and_restore(tmp: &TempDir, file: &str, from: &str) {
    let path = tmp.path().join(file);
    let text = std::fs::read_to_string(&path).unwrap();
    let named = [file.to_string()];
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let before = links_of(tmp, from);
    std::fs::remove_file(&path).unwrap();
    ripgraph::sync_files(tmp.path(), &named).unwrap();
    let synced = links_of(tmp, from);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(synced, links_of(tmp, from), "after deleting {file}");
    assert_ne!(synced, before, "{file} has no effect on {from}");
    std::fs::write(&path, text).unwrap();
    ripgraph::sync_files(tmp.path(), &named).unwrap();
    assert_eq!(links_of(tmp, from), before, "after restoring {file}");
}

#[test]
fn sync_redoes_imports_that_name_a_folder_when_its_files_come_or_go() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n");
    write_file(&tmp, "src/lib.rs", "pub mod flags;\n");
    write_file(&tmp, "src/flags/mod.rs", "pub mod config;\npub struct FlagTable;\n");
    write_file(&tmp, "src/flags/config.rs", "use super::*;\n\npub fn read(t: &FlagTable) {}\n");
    delete_and_restore(&tmp, "src/flags/mod.rs", "src/flags/config.rs");

    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "go.mod", "module example.com/demo\n\ngo 1.21\n");
    write_file(&tmp, "engine.go", "package demo\n\nfunc StartEngine() {}\n");
    write_file(&tmp, "helpers.go", "package demo\n\nfunc joinParts() {}\n");
    write_file(&tmp, "single/single.go", "package single\n\nimport \"example.com/demo\"\n\nfunc Run() { demo.StartEngine() }\n");
    delete_and_restore(&tmp, "helpers.go", "single/single.go");
}

#[test]
fn sync_redoes_imports_through_a_package_file() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "lib/__init__.py", "");
    write_file(&tmp, "lib/conf/__init__.py", "from .errors import UsageTrouble as UsageTrouble\n");
    write_file(&tmp, "lib/conf/errors.py", "class UsageTrouble(Exception):\n    pass\n");
    write_file(
        &tmp,
        "app/run.py",
        "from lib.conf import UsageTrouble\n\ndef start():\n    raise UsageTrouble('x')\n",
    );
    delete_and_restore(&tmp, "lib/conf/__init__.py", "app/run.py");
}

#[test]
fn sync_reads_c_files_again_when_a_header_with_their_macros_comes_or_goes() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/export.h", "#define WIDGET_API __declspec(dllexport)\n");
    write_file(
        &tmp,
        "src/widget.cpp",
        "#include \"export.h\"\nclass WIDGET_API Widget {\n public:\n  int size() { return 2; }\n};\nWIDGET_API int openWidget(int a) {\n  return a;\n}\n",
    );
    let header = tmp.path().join("src/export.h");
    let text = std::fs::read_to_string(&header).unwrap();
    let symbols = || {
        let store = GraphStore::open(tmp.path()).unwrap();
        let mut out: Vec<_> =
            store.all_symbols().unwrap().into_iter().map(|s| (s.qualified_name, s.start_line, s.signature)).collect();
        out.sort();
        out
    };
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let before = symbols();
    std::fs::remove_file(&header).unwrap();
    ripgraph::sync_files(tmp.path(), &["src/export.h".to_string()]).unwrap();
    let synced = symbols();
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(synced, symbols());
    std::fs::write(&header, text).unwrap();
    ripgraph::sync_files(tmp.path(), &["src/export.h".to_string()]).unwrap();
    assert_eq!(symbols(), before);
    assert_ne!(synced, before, "the macro has no effect");
}

fn git(tmp: &TempDir, args: &[&str]) {
    let run = std::process::Command::new("git")
        .arg("-C")
        .arg(tmp.path())
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
}

fn indexed(tmp: &TempDir) -> Vec<String> {
    let mut paths: Vec<String> =
        GraphStore::open(tmp.path()).unwrap().all_files().unwrap().into_iter().map(|f| f.path).collect();
    paths.sort();
    paths
}

#[test]
fn sync_sees_a_deleted_file_that_git_brings_back() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/a.py", "def first():\n    pass\n");
    write_file(&tmp, "src/b.py", "def second():\n    pass\n");
    write_file(&tmp, "src/kit.h", "#define KIT_API extern\nKIT_API int kit_open(void);\n");
    write_file(&tmp, "src/kit.c", "#include \"kit.h\"\nint kit_open(void) { return 1; }\n");
    git(&tmp, &["init", "-q"]);
    git(&tmp, &["add", "."]);
    git(&tmp, &["commit", "-q", "-m", "x"]);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let all = indexed(&tmp);
    // A header can change how other C files are read, which takes another way through sync.
    for file in ["src/a.py", "src/kit.h"] {
        std::fs::remove_file(tmp.path().join(file)).unwrap();
        ripgraph::sync_files(tmp.path(), &[]).unwrap();
        assert!(!indexed(&tmp).contains(&file.to_string()), "{file} still indexed");
        git(&tmp, &["checkout", "--", file]);
        ripgraph::sync_files(tmp.path(), &[]).unwrap();
        assert_eq!(indexed(&tmp), all, "after restoring {file}");
    }
}

#[test]
fn sync_sees_a_config_file_that_git_brings_back() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "web/tsconfig.json", "{\"compilerOptions\":{\"baseUrl\":\".\",\"paths\":{\"@kit/*\":[\"lib/*\"]}}}\n");
    write_file(&tmp, "web/lib/shapes.ts", "export function drawShape() {}\n");
    write_file(&tmp, "web/app/main.ts", "import { drawShape } from '@kit/shapes';\n\nexport function run() {\n  drawShape();\n}\n");
    git(&tmp, &["init", "-q"]);
    git(&tmp, &["add", "."]);
    git(&tmp, &["commit", "-q", "-m", "x"]);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let before = links_of(&tmp, "web/app/main.ts");
    let config = tmp.path().join("web/tsconfig.json");
    for change in ["", "{}\n"] {
        if change.is_empty() {
            std::fs::remove_file(&config).unwrap();
        } else {
            std::fs::write(&config, change).unwrap();
        }
        ripgraph::sync_files(tmp.path(), &[]).unwrap();
        assert_ne!(links_of(&tmp, "web/app/main.ts"), before);
        git(&tmp, &["checkout", "--", "web/tsconfig.json"]);
        ripgraph::sync_files(tmp.path(), &[]).unwrap();
        assert_eq!(links_of(&tmp, "web/app/main.ts"), before);
    }
}

#[test]
fn sync_redoes_calls_that_name_the_type_of_a_constructor_in_another_file() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Package.swift", "// swift-tools-version:5.5\n");
    write_file(&tmp, "Sources/Kit/ToolSheet.swift", "public struct ToolSheet {\n  var title: String\n}\n");
    write_file(
        &tmp,
        "Sources/Kit/Dump.swift",
        "extension ToolSheet {\n  init(plainName: String) {\n    self.title = plainName\n  }\n}\n",
    );
    write_file(
        &tmp,
        "Sources/Kit/Make.swift",
        "func makeSheet() -> ToolSheet {\n  return ToolSheet(plainName: \"x\")\n}\n",
    );
    delete_and_restore(&tmp, "Sources/Kit/Dump.swift", "Sources/Kit/Make.swift");
}

#[test]
fn sync_redoes_calls_on_a_type_that_comes_or_goes() {
    // `Row` is only named in a doc comment, and the call does not name it at all.
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/Row.php", "<?php\nnamespace App;\nclass Row {\n    public function trimCells() {}\n}\n");
    write_file(&tmp, "src/Other.php", "<?php\nnamespace App;\nclass Other {\n    public function trimCells() {}\n}\n");
    write_file(
        &tmp,
        "src/Sheet.php",
        "<?php\nnamespace App;\nclass Sheet {\n    /**\n     * @return \\App\\Row\n     */\n    public function headRow() {}\n}\n",
    );
    write_file(
        &tmp,
        "src/Use.php",
        "<?php\nnamespace App;\nclass UseSheet {\n    public function go(Sheet $s) {\n        $s->headRow()->trimCells();\n    }\n}\n",
    );
    delete_and_restore(&tmp, "src/Row.php", "src/Use.php");
}

#[test]
fn sync_redoes_override_links_when_a_class_between_them_comes_or_goes() {
    let tmp = TempDir::new().unwrap();
    let java = |name: &str, text: &str| write_file(&tmp, &format!("src/main/java/p/{name}.java"), &format!("package p;\n{text}"));
    java("Source", "public interface Source {\n    String fetchText();\n}\n");
    java("MiddleSource", "public abstract class MiddleSource implements Source {\n}\n");
    java("FileSource", "public class FileSource extends MiddleSource {\n    public String fetchText() { return \"\"; }\n}\n");
    java("Reader", "public class Reader {\n    String read(Source s) { return s.fetchText(); }\n}\n");
    delete_and_restore(&tmp, "src/main/java/p/MiddleSource.java", "src/main/java/p/Reader.java");
}

#[test]
fn sync_links_a_kotlin_actual_to_an_expect_that_comes_or_goes() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "lib/src/commonMain/kotlin/p/Common.kt", "package p\n\nexpect fun openLatch(): Int\n");
    write_file(&tmp, "lib/src/jvmMain/kotlin/p/Jvm.kt", "package p\n\nactual fun openLatch(): Int = 1\n");
    delete_and_restore(&tmp, "lib/src/commonMain/kotlin/p/Common.kt", "lib/src/jvmMain/kotlin/p/Jvm.kt");
}

#[test]
fn rust_call_result_named_like_a_std_module_is_no_module() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"m\"\nversion = \"0.1.0\"\n");
    write_file(
        &tmp,
        "src/lib.rs",
        "pub struct Execs { env: std::path::PathBuf }\nimpl Execs {\n    pub fn env(&mut self, k: &str) -> &mut Self { self }\n    pub fn run(&mut self) {}\n    pub fn var(&self) {}\n}\n\npub fn go(e: &mut Execs) {\n    e.env(\"A\").run();\n    std::env::var(\"A\");\n    use std::env;\n    env::var(\"A\");\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "src/lib.rs", 9), ["Execs::env@src/lib.rs", "Execs::run@src/lib.rs"]);
    // Near miss: the module itself.
    assert!(calls_at(&tmp, "src/lib.rs", 10).is_empty());
    assert!(calls_at(&tmp, "src/lib.rs", 12).is_empty());
}

#[test]
fn rust_guard_with_a_lifetime_is_the_value_it_guards() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"m\"\nversion = \"0.1.0\"\n");
    write_file(
        &tmp,
        "src/shell.rs",
        "pub struct Shell;\nimpl Shell {\n    pub fn status(&mut self) {}\n}\npub struct Process;\nimpl Process {\n    pub fn status(&self) {}\n}\n",
    );
    write_file(
        &tmp,
        "src/lib.rs",
        "pub mod shell;\nuse shell::{Process, Shell};\nuse std::sync::{Mutex, MutexGuard};\npub struct Context { shell: Mutex<Shell> }\nimpl Context {\n    pub fn shell(&self) -> MutexGuard<'_, Shell> { self.shell.lock().unwrap() }\n}\npub fn go(c: &Context, _p: &Process) {\n    c.shell().status();\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "src/lib.rs", 9), ["Context::shell@src/lib.rs", "Shell::status@src/shell.rs"]);
}

#[test]
fn python_fixture_and_context_manager_give_what_they_yield() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "pkg/patch.py",
        "from typing import Generator, Iterator\nfrom contextlib import contextmanager\nimport pytest\n\nclass Patch:\n    def undo(self): ...\n    @classmethod\n    @contextmanager\n    def scoped(cls) -> Iterator[\"Patch\"]:\n        yield cls()\n\nclass Other:\n    def undo(self): ...\n\n@pytest.fixture\ndef patcher() -> Generator[Patch, None, None]:\n    yield Patch()\n\ndef numbers() -> list[int]:\n    return []\n",
    );
    write_file(
        &tmp,
        "tests/test_patch.py",
        "from pkg.patch import Patch, Other\n\ndef test_a(patcher):\n    patcher.undo()\n\ndef test_b():\n    with Patch.scoped() as p:\n        p.undo()\n\ndef test_c(numbers):\n    numbers.undo()\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "test_patch.py", 4), ["Patch::undo@pkg/patch.py"]);
    assert_eq!(calls_at(&tmp, "test_patch.py", 8), ["Patch::undo@pkg/patch.py"]);
    // Near miss: a list is not what it holds.
    assert!(calls_at(&tmp, "test_patch.py", 11).len() != 1);
}

#[test]
fn java_constructor_of_a_nested_class_goes_by_its_outer_class() {
    let tmp = TempDir::new().unwrap();
    let java = |path: &str, text: &str| write_file(&tmp, path, text);
    java("src/main/java/p/Lists.java", "package p;\npublic class Lists {\n  public static class Builder {}\n}\n");
    java("src/main/java/p/Sets.java", "package p;\npublic class Sets {\n  public static class Builder {}\n  public static class Entry {}\n}\n");
    java("src/main/java/p/Bags.java", "package p;\npublic class Bags extends Sets {}\n");
    java(
        "src/main/java/p/Use.java",
        "package p;\nclass Use {\n  void a() {\n    new Lists.Builder();\n    new AbstractMap.Entry();\n    new Bags.Entry();\n    new p.Lists();\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let f = "src/main/java/p/Use.java";
    assert_eq!(calls_at(&tmp, f, 4), ["Lists::Builder@src/main/java/p/Lists.java"]);
    // `AbstractMap` is not in the repo, so its `Entry` is not the one of `Sets`.
    assert!(calls_at(&tmp, f, 5).is_empty());
    // `Bags` has the `Entry` of its base.
    assert_eq!(calls_at(&tmp, f, 6), ["Sets::Entry@src/main/java/p/Sets.java"]);
    assert_eq!(calls_at(&tmp, f, 7), ["Lists@src/main/java/p/Lists.java"]);
}

#[test]
fn java_test_builds_classes_of_its_package_in_the_main_folder() {
    let tmp = TempDir::new().unwrap();
    let java = |path: &str, text: &str| write_file(&tmp, path, text);
    // Two copies of one package, as in guava: a test uses the one beside it.
    for root in ["", "android/"] {
        java(&format!("{root}src/main/java/p/Bag.java"), "package p;\npublic class Bag {\n  static class Part {}\n}\n");
    }
    java("src/main/java/q/Box.java", "package q;\npublic class Box {}\n");
    java("other/src/main/java/r/Box.java", "package r;\npublic class Box {}\n");
    java(
        "src/test/java/p/BagTest.java",
        "package p;\nclass BagTest {\n  void t() {\n    new Bag();\n    new Part();\n    new Box();\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let f = "src/test/java/p/BagTest.java";
    assert_eq!(calls_at(&tmp, f, 4), ["Bag@src/main/java/p/Bag.java"]);
    // A nested class needs its outer class, and `Box` is in other packages.
    assert!(calls_at(&tmp, f, 5).is_empty());
    assert!(calls_at(&tmp, f, 6).is_empty());
}

#[test]
fn java_call_on_a_library_type_is_not_a_repo_method_of_that_name() {
    let tmp = TempDir::new().unwrap();
    let java = |path: &str, text: &str| write_file(&tmp, path, text);
    java("src/main/java/p/Bag.java", "package p;\npublic class Bag {\n  static Bag gather(Object o) { return null; }\n}\n");
    java(
        "src/main/java/q/Use.java",
        "package q;\nimport p.Bag;\nclass Use {\n  void a() {\n    EnumSet.gather(1);\n    Bag.gather(1);\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let f = "src/main/java/q/Use.java";
    assert!(calls_at(&tmp, f, 5).is_empty());
    assert_eq!(calls_at(&tmp, f, 6), ["Bag::gather@src/main/java/p/Bag.java"]);
}

#[test]
fn java_type_written_with_its_outer_class_is_that_nested_class() {
    let tmp = TempDir::new().unwrap();
    let java = |name: &str, text: &str| write_file(&tmp, &format!("src/main/java/p/{name}.java"), text);
    java("Lists", "package p;\npublic class Lists {\n  public static class Builder<E> {\n    public void add(E e) {}\n  }\n}\n");
    java("Pairs", "package p;\npublic class Pairs {\n  public static class Entry {\n    public Object getKey() { return null; }\n  }\n}\n");
    java(
        "Sorted",
        "package p;\npublic class Sorted {\n  public static class Builder<E> extends Lists.Builder<E> {\n    void go(E e) { super.add(e); }\n  }\n}\n",
    );
    java(
        "Use",
        "package p;\nimport java.util.Map;\nclass Use {\n  static class Builder { void add(Object o) {} }\n  private final Lists.Builder<String> all = null;\n  void a(Lists.Builder<String> given, Map.Entry<String, String> entry, Pairs.Entry pair, Builder own) {\n    given.add(\"\");\n    all.add(\"\");\n    own.add(\"\");\n    entry.getKey();\n    pair.getKey();\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at = |file: &str, line: usize| calls_at(&tmp, &format!("src/main/java/p/{file}.java"), line);
    let add = "Lists::Builder::add@src/main/java/p/Lists.java";
    assert_eq!(at("Use", 7), [add]);
    assert_eq!(at("Use", 8), [add]);
    assert_eq!(at("Use", 9), ["Use::Builder::add@src/main/java/p/Use.java"]);
    // `Map` is a library's, so its `Entry` is not the one of `Pairs`.
    assert!(at("Use", 10).is_empty());
    assert_eq!(at("Use", 11), ["Pairs::Entry::getKey@src/main/java/p/Pairs.java"]);
    assert_eq!(at("Sorted", 4), [add]);
}

#[test]
fn sync_relinks_a_java_class_below_a_nested_base_that_comes_back() {
    let tmp = TempDir::new().unwrap();
    let java = |name: &str, text: &str| write_file(&tmp, &format!("src/main/java/{name}.java"), text);
    java("p/Lists", "package p;\npublic class Lists {\n  public static class Builder {\n    public void add(Object e) {}\n  }\n}\n");
    java("p/Sorted", "package p;\npublic class Sorted {\n  public static class Tool extends Lists.Builder {}\n}\n");
    java("q/Use", "package q;\nimport p.Sorted;\nclass Use {\n  void a(Sorted.Tool t) {\n    t.add(1);\n  }\n}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let f = "src/main/java/q/Use.java";
    assert_eq!(calls_at(&tmp, f, 5), ["Lists::Builder::add@src/main/java/p/Lists.java"]);
    delete_and_restore(&tmp, "src/main/java/p/Lists.java", f);
    assert_eq!(calls_at(&tmp, f, 5), ["Lists::Builder::add@src/main/java/p/Lists.java"]);
}

#[test]
fn rust_local_from_a_call_chain_has_the_type_of_the_last_call() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "Cargo.toml", "[package]\nname = \"m\"\nversion = \"0.1.0\"\n");
    let library = "pub struct Context;\nimpl Context {\n    pub fn cwd(&self) {}\n    pub fn name(&self) -> Elapsed { todo!() }\n}\n\
pub struct Builder;\nimpl Builder {\n    pub fn new() -> Self { Builder }\n    pub fn env(&mut self, k: &str) -> &mut Self { self }\n    pub fn cwd(&mut self) -> &mut Self { self }\n    pub fn build(&self) -> Result<Context, String> { Ok(Context) }\n}\n";
    write_file(&tmp, "src/context.rs", library);
    write_file(
        &tmp,
        "src/lib.rs",
        "pub mod context;\nuse context::Builder;\npub fn go() -> Result<(), String> {\n    let ctx = Builder::new().env(\"A\").build()?;\n    ctx.cwd();\n    let mut raw = Builder::new().env(\"A\").clone();\n    raw.cwd();\n    let name = Builder::new().build().unwrap().name();\n    name.cwd();\n    let other = Builder::new().build().unwrap().unknown();\n    other.cwd();\n    Ok(())\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at = |line: usize| calls_at(&tmp, "src/lib.rs", line);
    assert_eq!(at(5), ["Context::cwd@src/context.rs"]);
    assert_eq!(at(7), ["Builder::cwd@src/context.rs"]);
    // Near misses: a type of a library, and a value of an unknown type.
    assert!(at(9).is_empty());
    assert!(at(11).len() != 1);

    // `build` gives something else: the caller is linked anew, though its file did not change.
    let changed = library.replace("Result<Context, String> { Ok(Context) }", "Builder { Builder }");
    write_file(&tmp, "src/context.rs", &changed);
    ripgraph::sync_files(tmp.path(), &["src/context.rs".to_string()]).unwrap();
    assert_eq!(at(5), ["Builder::cwd@src/context.rs"]);
}

#[test]
fn csharp_call_after_a_question_mark_is_a_call() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "src/Node.cs", "namespace N;\npublic class Node {\n  public Node? Next;\n  public Leaf Get() => null;\n  public void Go() {}\n}\npublic class Leaf {\n  public void Go() {}\n}\n");
    write_file(
        &tmp,
        "src/Use.cs",
        "namespace N;\npublic class Use {\n  private readonly Node? _node;\n  void A() {\n    _node?.Go();\n    _node?.Next?.Go();\n    _node?.Get().Go();\n    var x = _node?.Next;\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let at = |line: usize| calls_at(&tmp, "src/Use.cs", line);
    assert_eq!(at(5), ["Node::Go@src/Node.cs"]);
    assert_eq!(at(6), ["Node::Go@src/Node.cs"]);
    assert_eq!(at(7), ["Leaf::Go@src/Node.cs", "Node::Get@src/Node.cs"]);
    // A field is not called.
    assert!(at(8).is_empty());
}

#[test]
fn kotlin_enum_entry_is_a_value_of_its_enum() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Kind.kt",
        "package p\n\nenum class Kind {\n    Base,\n    Other;\n\n    fun label() = 1\n    fun twice() = Base.label()\n}\n\nobject Default {\n    fun label() = 2\n}\n\nenum class Mode {\n    Default;\n    fun label() = 3\n}\n",
    );
    write_file(&tmp, "src/Use.kt", "package p\n\nfun go() {\n    Kind.Base.label()\n    Default.label()\n    Mode.Default.label()\n}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "src/Kind.kt", 8), ["Kind::label@src/Kind.kt"]);
    let at = |line: usize| calls_at(&tmp, "src/Use.kt", line);
    assert_eq!(at(4), ["Kind::label@src/Kind.kt"]);
    // `Default` alone is the object, not the entry of `Mode`.
    assert_eq!(at(5), ["Default::label@src/Kind.kt"]);
    assert_eq!(at(6), ["Mode::label@src/Kind.kt"]);
}

#[test]
fn kotlin_actual_lists_the_callers_of_its_expect() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "common/src/Cache.kt", "package p\n\ninternal expect fun platformCache(size: Int): Any\n\nfun create(): Any {\n    return platformCache(3)\n}\n");
    write_file(&tmp, "jvm/src/CacheJvm.kt", "package p\n\ninternal actual fun platformCache(size: Int): Any = size\n");
    write_file(&tmp, "js/src/CacheJs.kt", "package p\n\ninternal actual fun platformCache(size: Int): Any = size\n\nfun direct() = platformCache(1)\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = impact(&tmp, "jvm/src/CacheJvm.kt:3", ImpactDirection::Both);
    assert!(out.contains("common/src/Cache.kt"), "{out}");
    // A call beside another `actual` is that one's.
    assert!(!out.contains("CacheJs.kt:5"), "{out}");
}

#[test]
fn super_in_an_anonymous_class_is_the_base_of_that_class() {
    let cases = [
        (
            "p/A.java",
            [6, 8],
            "package p;\nclass Base { void boot() {} }\nclass Model { void boot() {} }\nclass A extends Base {\n  Model make() { return new Model() {\n    void boot() { super.boot(); }\n  }; }\n  void boot() { super.boot(); }\n}\n",
        ),
        (
            "A.kt",
            [13, 15],
            "package p\n\nopen class Base {\n  open fun boot() {}\n}\n\nopen class Model {\n  open fun boot() {}\n}\n\nclass A : Base() {\n  fun make() = object : Model() {\n    override fun boot() { super.boot() }\n  }\n  override fun boot() { super.boot() }\n}\n",
        ),
        (
            "A.php",
            [6, 8],
            "<?php\nclass Base { function boot() {} }\nclass Model { function boot() {} }\nclass A extends Base {\n  function make() { return new class extends Model {\n    function boot() { parent::boot(); }\n  }; }\n  function boot() { parent::boot(); }\n}\n",
        ),
        (
            "a.ts",
            [6, 8],
            "\nclass Base { boot() {} }\nclass Model { boot() {} }\nclass A extends Base {\n  make() { return register(class extends Model {\n    boot() { super.boot(); }\n  }); }\n  boot() { super.boot(); }\n}\n",
        ),
    ];
    for (file, [anonymous, named], code) in cases {
        let tmp = TempDir::new().unwrap();
        write_file(&tmp, file, code);
        ripgraph::index_repo(tmp.path(), 0, true).unwrap();
        assert_eq!(calls_at(&tmp, file, anonymous), [format!("Model::boot@{file}")], "{file}, anonymous");
        assert_eq!(calls_at(&tmp, file, named), [format!("Base::boot@{file}")], "{file}, named");
    }
}

#[test]
fn super_in_an_anonymous_class_of_a_library_type_has_no_link() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "p/A.java",
        "package p;\nimport lib.Task;\nclass Base { void halt() {} }\nclass A extends Base {\n  Task make() { return new Task() {\n    void halt() { super.halt(); }\n  }; }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "p/A.java", 6), Vec::<String>::new());
}

#[test]
fn ruby_super_with_a_dot_is_a_call_on_its_result() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "lib/base.rb", "class Base\n  def options\n    {}\n  end\n\n  def merge(other)\n    other\n  end\nend\n");
    write_file(&tmp, "lib/other.rb", "class Other\n  def merge(other)\n    other\n  end\nend\n");
    write_file(&tmp, "lib/a.rb", "class A < Base\n  def options\n    super.merge(a: 1)\n  end\nend\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(calls_at(&tmp, "lib/a.rb", 3), Vec::<String>::new());
}
