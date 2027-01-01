//! Q18: what is known about each single call: which types a file has, what a name stands for on
//! its line, and which of several functions with one name can be meant.

use ripgraph::call_result::CallResult;
use ripgraph::model::{EdgeKind, SymbolKind};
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
    // A name of its own: the index has to be closed before the folder goes, or Windows keeps the folder.
    let store = index(tmp.path(), files);
    links_in(&store, from, callee)
}

fn links_in(store: &GraphStore, from: &str, callee: &str) -> Vec<(Vec<String>, CallResult)> {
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
            .filter(|s| s.name == callee || s.name == "init")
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

#[test]
fn a_bare_name_is_the_nearest_member_in_kotlin_and_swift() {
    let kotlin = "package a
class A {
    fun walk(n: Int) {
        if (n > 0) walk(n - 1)
    }
    fun close() {
        close(null)
    }
    fun close(cause: Throwable?) {}
    object Inner {
        fun go() { walk(1) }
    }
    fun stop(force: Boolean) {
        stop()
    }
    fun other(b: B) {
        with(b) { only() }
    }
}
class B {
    fun walk(n: Int) {}
    fun close(cause: Throwable?) {}
    fun only() {}
}
fun stop() {}
";
    let files = [("A.kt", kotlin)];
    let linked = |names: &[&str]| (names.iter().map(|n| format!("A.kt:{n}")).collect::<Vec<_>>(), CallResult::Linked);
    assert_eq!(links(&files, "A.kt", "walk"), [linked(&["A::walk"]), linked(&["A::walk"])]);
    assert_eq!(links(&files, "A.kt", "close"), [linked(&["A::close"])]);
    // Two arguments too few for the member: the function of the file.
    assert_eq!(links(&files, "A.kt", "stop"), [linked(&["stop"])]);
    // The caller's type has no such member: one of another type can be meant (`with(b) { .. }`).
    assert_eq!(links(&files, "A.kt", "only"), [linked(&["B::only"])]);

    let swift = "struct A {
    func walk(n: Int) {
        if n > 0 { walk(n: n - 1) }
    }
    func close() {
        close(cause: nil)
    }
}
extension A {
    func close(cause: String?) {}
}
struct B {
    func walk(n: Int) {}
    func close(cause: String?) {}
}
";
    let files = [("A.kt", ""), ("A.swift", swift)];
    assert_eq!(link(&files, "A.swift", "walk"), ["A.swift:A::walk"]);
    assert_eq!(link(&files, "A.swift", "close"), ["A.swift:A::close"]);
}

/// The functions of a file and what each calls.
fn callers(files: &[(&str, &str)], callee: &str) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), files);
    let symbols = store.all_symbols().unwrap();
    let name = |id: Option<i64>| symbols.iter().find(|s| Some(s.id) == id).map_or("", |s| s.qualified_name.as_str());
    let edges = store.all_edges().unwrap();
    let to = edges.iter().filter(|e| e.line.is_some() && name(e.dst_symbol_id) == callee);
    to.map(|e| name(e.src_symbol_id).to_string()).collect()
}

#[test]
fn a_name_in_backticks_is_the_name_without_them() {
    let kotlin = "package a
class T {
    fun `reads all of it`() {
        go()
        `in`.close()
        `is`()
    }
    fun `is`() {}
    val `in` = B()
}
class B {
    fun close() {}
}
fun go() {}
";
    let files = [("A.kt", kotlin)];
    for callee in ["go", "B::close", "T::is"] {
        assert_eq!(callers(&files, callee), ["T::reads all of it"], "{callee}");
    }
    let swift = "struct T {
    func `reads all of it`() {
        `default`()
        `in`.close()
    }
    func `default`() {}
    let `in`: B
}
struct B {
    func close() {}
}
";
    let files = [("A.swift", swift)];
    for callee in ["T::default", "B::close"] {
        assert_eq!(callers(&files, callee), ["T::reads all of it"], "{callee}");
    }
}

#[test]
fn a_kotlin_declaration_after_an_annotation_keeps_its_name() {
    let kotlin = "package a
@Marker(B::class)
actual abstract class A {
    fun run() {}
}
@Marker(of())
annotation class M
class B
@Marker(B::class)
fun use(a: A) {
    a.run()
}
fun of() = 1
annotation class Marker(val of: Any)
";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("A.kt", kotlin)]);
    let names: Vec<String> = store.all_symbols().unwrap().into_iter().map(|s| s.qualified_name).collect();
    for name in ["A", "A::run", "M", "B", "use", "Marker"] {
        assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
    }
    // What is in the annotation is still read.
    assert_eq!(link(&[("A.kt", kotlin)], "A.kt", "of"), ["A.kt:of"]);
}

#[test]
fn a_call_on_a_literal_is_one_of_the_type_of_the_literal() {
    // The only `render` of the repo belongs to a class, and no text is of that class.
    for (path, text, callee) in [
        ("a.rs", "pub struct Page;\nimpl Page {\n    pub fn render(&self) {}\n}\nfn go() {\n    \"a\".render();\n}\n", "render"),
        ("a.py", "class Page:\n    def render(self):\n        pass\n\ndef go():\n    \"a\".render()\n", "render"),
        ("a.js", "class Page {\n  render() {}\n}\nfunction go() {\n  \"a\".render();\n}\n", "render"),
        ("a.ts", "class Page {\n  render() {}\n}\nfunction go() {\n  [1].render();\n}\n", "render"),
        ("a.rb", "class Page\n  def render\n  end\nend\ndef go\n  { a: 1 }.render\nend\n", "render"),
        ("A.java", "class Page {\n  void render() {}\n  void go() { \"a\".render(); }\n}\n", "render"),
        ("a.kt", "class Page {\n    fun render() {}\n    fun go() {\n        \"a\".render()\n    }\n}\n", "render"),
        ("a.swift", "class Page {\n    func render() {}\n    func go() {\n        \"a\".render()\n    }\n}\n", "render"),
        ("a.cs", "class Page {\n  void Render() {}\n  void Go() { \"a\".Render(); }\n}\n", "Render"),
    ] {
        assert_eq!(links(&[(path, text)], path, callee), [(vec![], CallResult::Outside)], "{path}");
        // On a value that nothing is known of, the call may reach it.
        let unknown = ["\"a\"", "[1]", "{ a: 1 }"].iter().fold(text.to_string(), |t, l| t.replace(l, "other"));
        assert_ne!(links(&[(path, &unknown)], path, callee)[0].1, CallResult::Outside, "{path} on a value");
    }
    // What the repo adds to that type is meant.
    for (path, text, target) in [
        ("a.rs", "pub trait Show {\n    fn render(&self);\n}\nimpl Show for &str {\n    fn render(&self) {}\n}\nimpl Show for u8 {\n    fn render(&self) {}\n}\nfn go() {\n    \"a\".render();\n}\n", "a.rs:str::render"),
        ("a.rb", "class String\n  def render\n  end\nend\nclass Page\n  def render\n  end\nend\ndef go\n  \"a\".render\nend\n", "a.rb:String::render"),
        ("a.swift", "extension String {\n    func render() {}\n}\nclass Page {\n    func render() {}\n    func go() {\n        \"a\".render()\n    }\n}\n", "a.swift:String::render"),
        ("a.kt", "fun String.render() {}\nclass Page {\n    fun render() {}\n    fun go() {\n        \"a\".render()\n    }\n}\n", "a.kt:render"),
        // Declared in the companion of another class: an extension of `String` all the same.
        ("a.kt", "class Page {\n    companion object {\n        fun String.render() {}\n    }\n}\nfun go() {\n    \"a\".render()\n}\n", "a.kt:Page::render"),
        ("a.kt", "class Page {\n    private infix fun String.render(to: String) {}\n    fun go() {\n        \"a\" render \"b\"\n    }\n}\n", "a.kt:Page::render"),
    ] {
        assert_eq!(link(&[(path, text)], path, "render"), [target], "{text}");
    }
}

#[test]
fn a_csharp_keyword_names_a_type_of_the_library() {
    let ext = ("E.cs", "public static class Ext {\n  public static bool IsEmpty(this Guid g) => true;\n  public static string Cut(this string s) => s;\n  public static int Parse(string s) => 1;\n}\n");
    let call = |line: &str, callee: &str| {
        let text = format!("class Use {{\n  void Go(object o, string s, Guid g) {{\n    {line}\n  }}\n}}\n");
        links(&[ext, ("U.cs", text.as_str())], "U.cs", callee)
    };
    for (line, callee) in [("string.IsEmpty(s);", "IsEmpty"), ("string.Cut(s);", "Cut"), ("int.Parse(s);", "Parse")] {
        assert_eq!(call(line, callee), [(vec![], CallResult::Outside)], "{line}");
    }
    assert_eq!(call("g.IsEmpty();", "IsEmpty")[0].0, ["E.cs:Ext::IsEmpty"]);
    // Values of such a type.
    for value in ["s", "(o as string)", "((string)o)", "string.Empty", "string.Concat(s, s)", "default(string)"] {
        assert_eq!(call(&format!("{value}.Cut();"), "Cut")[0].0, ["E.cs:Ext::Cut"], "{value}");
    }
}

#[test]
fn a_csharp_name_alone_is_no_member_of_another_class() {
    let other = ("O.cs", "public class Other {\n  public void CopyTo(int a) {}\n  public static int Only(int a) => a;\n}\n");
    let call = |class: &str, callee: &str| {
        let text = format!("class {class} {{\n  void Go() {{\n    {callee}(1);\n  }}\n}}\n");
        links(&[other, ("U.cs", text.as_str())], "U.cs", callee)
    };
    assert_eq!(call("Use", "CopyTo"), [(vec![], CallResult::NotVisible)]);
    // The base can have it.
    assert_ne!(call("Use : List<int>", "CopyTo")[0].1, CallResult::Linked);
    assert_eq!(call("Use : Other", "CopyTo")[0].0, ["O.cs:Other::CopyTo"]);
    // A `using static` of the project file.
    assert_eq!(call("Use", "Only")[0].0, ["O.cs:Other::Only"]);
    // What a property holds is called: a class is made with `new`.
    let class = ("M.cs", "public class Maker {\n  public Maker(int a) {}\n}\n");
    let text = "class Use {\n  Func<int, int> Maker { get; }\n  void Go() {\n    Maker(1);\n    new Maker(1);\n  }\n}\n";
    let made: Vec<_> = links(&[class, ("U.cs", text)], "U.cs", "Maker").into_iter().map(|(to, _)| to).collect();
    assert_eq!(made, [vec![], vec!["M.cs:Maker", "M.cs:Maker::Maker"]]);
}

#[test]
fn a_call_in_a_rust_macro_keeps_its_receiver() {
    let source = |call: &str| {
        format!(
            "mod m;\npub struct Shell;\nimpl Shell {{\n    fn out(&self) -> u8 {{ 1 }}\n}}\npub struct Other;\nimpl Other {{\n    fn out(&self) -> u8 {{ 1 }}\n}}\npub struct Ctx;\nimpl Ctx {{\n    fn shell(&self) -> Shell {{ Shell }}\n    fn out(&self) -> u8 {{ 1 }}\n    fn show(&self, other: &Other) {{\n        println!(\"{{}}\", {call});\n    }}\n}}\nfn out() -> u8 {{ 2 }}\n"
        )
    };
    for (call, target) in [
        ("self.out()", vec!["src/lib.rs:Ctx::out"]),
        ("other.out()", vec!["src/lib.rs:Other::out"]),
        ("self.shell().out()", vec!["src/lib.rs:Shell::out"]),
        ("out()", vec!["src/lib.rs:out"]),
        ("crate::out()", vec!["src/lib.rs:out"]),
        ("(1 + 2).out()", vec![]),
        ("vec![1].out()", vec![]),
        ("\"a\".out()", vec![]),
    ] {
        let source = source(call);
        let files = [("src/lib.rs", source.as_str()), ("src/m.rs", "")];
        assert_eq!(link(&files, "src/lib.rs", "out"), target, "{call}");
    }
}

#[test]
fn a_ruby_method_without_a_class_calls_itself() {
    let text = "Item = Class.new(Base) do\n  def header(key = nil)\n    header(key) if key\n  end\nend\n";
    assert_eq!(link(&[("a.rb", text)], "a.rb", "header"), ["a.rb:header"]);
}

#[test]
fn a_php_function_with_a_namespace_is_the_one_of_that_namespace() {
    let helpers = "<?php\nif (! function_exists('route')) {\n    function route($name) { return $name ? \\route('') : ''; }\n}\n";
    let support = "<?php\nnamespace App\\Support;\nfunction route($x) { return $x; }\nfunction helper($x) { return $x; }\n";
    let http = "<?php\nnamespace App\\Http;\nfunction route($x) { return $x; }\n";
    for (call, target) in [
        ("route('x')", Some("http.php")),
        ("\\route('x')", Some("helpers.php")),
        ("namespace\\route('x')", Some("http.php")),
        ("\\App\\Support\\route('x')", Some("support.php")),
        ("Support\\route('x')", Some("support.php")),
        ("Other\\route('x')", None),
        ("\\Other\\route('x')", None),
    ] {
        let user = format!("<?php\nnamespace App\\Http;\nuse App\\Support;\nclass User {{\n    public function a() {{ return {call}; }}\n}}\n");
        let files = [("helpers.php", helpers), ("support.php", support), ("http.php", http), ("User.php", user.as_str())];
        let (to, result) = links(&files, "User.php", "route").swap_remove(0);
        assert_eq!(to, target.map(|t| format!("{t}:route")).into_iter().collect::<Vec<_>>(), "{call}");
        assert_eq!(result == CallResult::Outside, target.is_none(), "{call}: {result:?}");
        assert_eq!(link(&files, "helpers.php", "route"), ["helpers.php:route"]);
    }
}

#[test]
fn a_ruby_name_without_brackets_outside_a_method_is_a_call() {
    let lib = "class Runner\n  def params\n  end\nend\n";
    let helper = "def workspace_dir\nend\n";
    let other = "describe 'other' do\n  def output\n  end\nend\n";
    let spec = |body: &str| {
        format!("class Look\n  def params\n  end\nend\ndescribe Runner do\n  let(:given) {{ 1 }}\n  def run\n  end\n  def given\n  end\n  it 'runs' do |arg|\n    {body}\n  end\nend\n")
    };
    for (body, callee, target) in [
        ("run", "run", Some("a_spec.rb:run")),
        ("expect(run).to eq(1)", "run", Some("a_spec.rb:run")),
        ("run.first", "run", Some("a_spec.rb:run")),
        ("Dir.chdir(workspace_dir)", "workspace_dir", Some("helper.rb:workspace_dir")),
        // A local, a parameter, a `let` and a word of Ruby are none.
        ("run = 1; run", "run", None),
        ("[1].each { |run| run }", "run", None),
        ("given", "given", None),
        ("private", "private", None),
    ] {
        let text = spec(body);
        let files = [("lib/runner.rb", lib), ("helper.rb", helper), ("other_spec.rb", other), ("a_spec.rb", text.as_str())];
        let calls = links(&files, "a_spec.rb", callee);
        match target {
            Some(target) => assert_eq!(calls[0].0, [target], "{body}"),
            None => assert!(calls.is_empty(), "{body}: {calls:?}"),
        }
    }
    // The local ends with its block.
    let text = spec("[1].each { |run| 1 }; run");
    assert_eq!(link(&[("a_spec.rb", text.as_str())], "a_spec.rb", "run"), ["a_spec.rb:run"]);
    // A member of a class that is not around the call, and a method in a block of another test.
    let text = spec("params; output");
    let files = [("other_spec.rb", other), ("a_spec.rb", text.as_str())];
    assert_ne!(links(&files, "a_spec.rb", "params")[0].1, CallResult::Outside);
    assert_eq!(link(&files, "a_spec.rb", "output"), [""; 0]);
}

#[test]
fn a_java_import_takes_the_nearest_copy_of_a_class() {
    let checks = "package com.a.base;\npublic class Checks {\n  public static void notNull(Object x) {}\n}\n";
    let test = "package com.a.base;\nimport static com.a.base.Checks.notNull;\nclass ChecksTest {\n  void t() { notNull(1); }\n}\n";
    let main = "lib/src/com/a/base/Checks.java";
    let copy = "android/lib/src/com/a/base/Checks.java";
    // No folder in common with either: the one nearest to the root.
    let user = "lib-tests/test/com/a/base/ChecksTest.java";
    assert_eq!(link(&[(main, checks), (copy, checks), (user, test)], user, "notNull"), [format!("{main}:Checks::notNull")]);
    // One of them is in the same tree.
    let user = "android/lib-tests/test/com/a/base/ChecksTest.java";
    assert_eq!(link(&[(main, checks), (copy, checks), (user, test)], user, "notNull"), [format!("{copy}:Checks::notNull")]);
    // Two that are equally near: it can be either.
    let (one, two) = ("one/src/com/a/base/Checks.java", "two/src/com/a/base/Checks.java");
    let user = "lib-tests/test/com/a/base/ChecksTest.java";
    assert_eq!(link(&[(one, checks), (two, checks), (user, test)], user, "notNull"), [one, two].map(|p| format!("{p}:Checks::notNull")));
}

#[test]
fn a_rust_path_leads_to_the_module_it_names() {
    let root = "pub mod ops;\nmod version;\npub mod caller;\npub use version::version;\nuse std::fs;\npub fn top() {}\npub struct Shell;\nimpl Shell {\n    pub fn top(&self) {}\n    pub fn compile(&self) {}\n}\n";
    let inline = "\nmod convert {\n    pub fn str_val() {}\n}\n";
    let repo = |file: &str, text: String| {
        let mut files = vec![
            ("Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n".to_string()),
            ("src/lib.rs", format!("{root}{inline}")),
            ("src/ops/mod.rs", "pub fn compile() {}\n".to_string()),
            ("src/version.rs", "pub fn version() {}\n".to_string()),
            ("src/caller.rs", String::new()),
            ("src/bin/tool/main.rs", "mod cli;\nmod ops;\npub fn top() {}\n".to_string()),
            ("src/bin/tool/cli.rs", String::new()),
            ("src/bin/tool/ops.rs", "pub fn compile() {}\n".to_string()),
        ];
        let at = files.iter().position(|f| f.0 == file).unwrap();
        files[at].1.push_str(&text);
        files
    };
    for (file, call, callee, target) in [
        // Of the crate, also when a type of the file has a method of that name.
        ("src/lib.rs", "crate::top()", "top", "src/lib.rs"),
        ("src/lib.rs", "self::top()", "top", "src/lib.rs"),
        ("src/lib.rs", "println!(\"{:?}\", crate::top())", "top", "src/lib.rs"),
        ("src/caller.rs", "crate::version()", "version", "src/version.rs"),
        ("src/caller.rs", "crate::ops::compile()", "compile", "src/ops/mod.rs"),
        ("src/caller.rs", "app::ops::compile()", "compile", "src/ops/mod.rs"),
        ("src/ops/mod.rs", "super::top()", "top", "src/lib.rs"),
        // A module inside a file.
        ("src/lib.rs", "convert::str_val()", "str_val", "src/lib.rs"),
        ("src/caller.rs", "crate::convert::str_val()", "str_val", "src/lib.rs"),
        // A binary has its own root.
        ("src/bin/tool/cli.rs", "crate::top()", "top", "src/bin/tool/main.rs"),
        ("src/bin/tool/cli.rs", "super::top()", "top", "src/bin/tool/main.rs"),
        ("src/bin/tool/cli.rs", "crate::ops::compile()", "compile", "src/bin/tool/ops.rs"),
        ("src/bin/tool/cli.rs", "app::ops::compile()", "compile", "src/ops/mod.rs"),
        // The library, and a name that the module does not have.
        ("src/lib.rs", "fs::copy()", "copy", ""),
        ("src/lib.rs", "std::convert::identity()", "identity", ""),
    ] {
        let files = repo(file, format!("fn go() {{\n    {call};\n}}\n"));
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let expected = if target.is_empty() { vec![] } else { vec![format!("{target}:{callee}")] };
        let (to, result) = links(&files, file, callee).swap_remove(0);
        assert_eq!(to, expected, "{call} in {file}");
        assert_eq!(result == CallResult::Outside, target.is_empty(), "{call} in {file}: {result:?}");
    }
    // `super` in a module inside a file is that file.
    let files = repo("src/caller.rs", "fn helper() {}\nstruct A;\nimpl A {\n    fn helper(&self) {}\n}\nmod tests {\n    fn t() {\n        super::helper();\n    }\n}\n".to_string());
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    assert_eq!(link(&files, "src/caller.rs", "helper"), ["src/caller.rs:helper"]);
}

#[test]
fn a_rust_crate_is_where_its_manifest_says() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"app\"\n[workspace]\nmembers = [\n  \"crates/*\",\n  \"extra/deep\",\n]\n"),
        ("src/lib.rs", "pub mod util;\npub mod low;\npub fn go() {\n    my_io::fetch();\n    my_io::Registry::get();\n    extra_deep::dig();\n}\n"),
        ("src/util.rs", "pub fn opt() {}\npub fn fetch() {}\npub fn dig() {}\n"),
        ("src/low.rs", "#[derive(Default)]\npub struct Args;\npub struct Mode;\nimpl Default for Mode {\n    fn default() -> Self { Mode }\n}\npub trait Shout {\n    fn shout() {}\n}\nimpl<T> Shout for T {}\n"),
        // The names that the root of the binary brings in.
        ("src/bin/tool/main.rs", "use app::util as prelude;\nmod run;\nmod other;\nfn main() { run::go(); }\n"),
        ("src/bin/tool/run.rs", "use crate::prelude::*;\nuse app::low::{Args, Mode, Shout};\npub fn go() {\n    opt();\n    let a = Args::default();\n    Mode::default();\n    Mode::shout();\n}\n"),
        ("src/bin/tool/other.rs", "pub fn opt() {}\n"),
        // `[lib] path` and `name`, and a member outside `crates`.
        ("crates/my-io/Cargo.toml", "[package]\nname = \"my-own-io\"\n[lib]\nname = \"my_io\"\npath = \"lib.rs\"\n"),
        ("crates/my-io/lib.rs", "pub fn fetch() {}\npub struct Registry;\nimpl Registry {\n    pub fn get() {}\n}\n"),
        ("extra/deep/Cargo.toml", "[package]\nname = \"extra-deep\"\n"),
        ("extra/deep/src/lib.rs", "pub fn dig() {}\n"),
    ];
    assert_eq!(link(&files, "src/lib.rs", "fetch"), ["crates/my-io/lib.rs:fetch"]);
    assert_eq!(link(&files, "src/lib.rs", "get"), ["crates/my-io/lib.rs:Registry::get"]);
    assert_eq!(link(&files, "src/lib.rs", "dig"), ["extra/deep/src/lib.rs:dig"]);
    let run = "src/bin/tool/run.rs";
    assert_eq!(link(&files, run, "opt"), ["src/util.rs:opt"]);
    // `derive` wrote it: no function of another type in that file.
    let calls = links(&files, run, "default");
    assert_eq!(calls[0], (vec![], CallResult::NoMember));
    assert_eq!(calls[1].0, ["src/low.rs:Mode::default"]);
    assert_eq!(link(&files, run, "shout"), ["src/low.rs:Shout::shout"]);
}

#[test]
fn a_rust_module_inside_a_file_is_that_file() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/ts\"]\n[dev-dependencies]\nts = { path = \"crates/ts\" }\n"),
        ("crates/ts/Cargo.toml", "[package]\nname = \"ts\"\n"),
        ("crates/ts/src/lib.rs", "pub fn helper() {}\npub mod prelude {\n    pub use crate::helper;\n    pub fn made() {}\n}\n"),
        ("src/lib.rs", "pub mod util;\npub mod deep;\npub fn top() {}\npub fn run() {}\n"),
        // `super` leads out of the modules of the file first.
        ("src/util.rs", "pub fn here() {}\npub fn top() {}\nmod tests {\n    use super::here as renamed;\n    fn t() {\n        renamed();\n    }\n    mod deep {\n        use super::super::*;\n        use super::super::super::run;\n        fn u() {\n            here();\n            run();\n        }\n    }\n}\n"),
        ("src/deep.rs", "mod tests {\n    use super::super::top;\n    fn t() {\n        top();\n    }\n}\n"),
        // `use crate::prelude::*` brings what `mod prelude` has, also from another crate.
        ("tests/suite/main.rs", "mod prelude {\n    pub use ts::prelude::*;\n    pub fn own() {}\n}\nmod one;\n"),
        ("tests/suite/one.rs", "use crate::prelude::*;\nfn t() {\n    helper();\n    made();\n    own();\n}\n"),
        ("src/other.rs", "pub fn helper() {}\npub fn made() {}\npub fn own() {}\n"),
    ];
    for (from, callee, target) in [
        ("src/util.rs", "here", "src/util.rs"),
        ("src/util.rs", "run", "src/lib.rs"),
        ("src/deep.rs", "top", "src/lib.rs"),
        ("tests/suite/one.rs", "helper", "crates/ts/src/lib.rs"),
        ("tests/suite/one.rs", "made", "crates/ts/src/lib.rs"),
        ("tests/suite/one.rs", "own", "tests/suite/main.rs"),
    ] {
        assert_eq!(link(&files, from, callee), [format!("{target}:{callee}")], "{callee} in {from}");
    }
    assert_eq!(links(&files, "src/util.rs", "renamed")[0].1, CallResult::Linked);
}

#[test]
fn an_import_in_a_function_is_one_of_that_function() {
    let low = "pub struct One;\nimpl One {\n    pub fn make() -> One { One }\n    pub fn go(&self) {}\n}\npub struct Two;\nimpl Two {\n    pub fn make() -> Two { Two }\n    pub fn go(&self) {}\n}\npub struct Three;\nimpl Three {\n    pub fn make() -> Three { Three }\n}\n";
    let user = "use crate::low::Three as Sep;\nfn a() {\n    use crate::low::One as Sep;\n    let x = Sep::make();\n    x.go();\n}\nfn b() {\n    use crate::low::Two as Sep;\n    let x = Sep::make();\n    let f = |s: Sep| s.go();\n}\nfn c() {\n    let x = Sep::make();\n}\nfn d() {\n    use crate::low::One as Sep;\n    let x = Sep::make();\n}\n";
    let files = [("Cargo.toml", "[package]\nname = \"app\"\n"), ("src/lib.rs", "pub mod low;\npub mod user;\n"), ("src/low.rs", low), ("src/user.rs", user)];
    let to = |callee| links(&files, "src/user.rs", callee).into_iter().flat_map(|(to, _)| to).collect::<Vec<_>>();
    assert_eq!(to("make"), ["src/low.rs:One::make", "src/low.rs:Two::make", "src/low.rs:Three::make", "src/low.rs:One::make"]);
    assert_eq!(to("go"), ["src/low.rs:One::go", "src/low.rs:Two::go"]);
    let module = "def run():\n    pass\n\nclass K:\n    def go(self):\n        pass\n";
    let user = "def one():\n    from a import run, K\n    run()\n    K().go()\n\ndef two():\n    from b import run, K\n    run()\n    k = K()\n    k.go()\n\ntry:\n    from c import run as r\nexcept ImportError:\n    from b import run as r\n";
    let files = [("a.py", module), ("b.py", module), ("user.py", user)];
    let to = |callee| links(&files, "user.py", callee).into_iter().flat_map(|(to, _)| to).collect::<Vec<_>>();
    assert_eq!(to("run"), ["a.py:run", "b.py:run"]);
    assert_eq!(to("go"), ["a.py:K::go", "b.py:K::go"]);
}

#[test]
fn a_go_field_is_no_package_of_that_name() {
    let user = "package m\n\nimport (\n\t\"example.com/ext/policy\"\n\t\"example.com/m/other\"\n\t\"example.com/m/pol\"\n\t\"go.uber.org/zap\"\n)\n\ntype Policy struct{ third *other.Third }\n\nfunc (p *Policy) Rules() {}\nfunc (p *Policy) Logger() {}\n\ntype Base struct{ pol *Policy }\ntype Logs struct{}\n\nfunc (l *Logs) Error() {}\n\ntype tc struct {\n\tpolicy *Policy\n\tBase\n\tlist []*Policy\n\tlog  *zap.Logger\n}\n\n";
    let lib = "package pol\n\ntype Box struct{ In *Box }\n\nfunc (b *Box) Rules() {}\nfunc (b *Box) Deep() {}\nfunc Rules() {}\n\nvar Default = &Box{}\n";
    for (call, callee, target) in [
        ("tt.policy.Rules()", "Rules", "a.go:Policy::Rules"),
        ("tt.pol.Rules()", "Rules", "a.go:Policy::Rules"),
        ("tt.Base.pol.Rules()", "Rules", "a.go:Policy::Rules"),
        ("tt.list[0].Rules()", "Rules", "a.go:Policy::Rules"),
        ("tt.policy.third.Deep()", "Deep", "other/o.go:Third::Deep"),
        // A package, and a variable of one.
        ("pol.Rules()", "Rules", "pol/p.go:Rules"),
        ("pol.Default.In.Deep()", "Deep", "pol/p.go:Box::Deep"),
        // Of the library, though the repo has a method `Logger`.
        ("policy.Rules()", "Rules", ""),
        ("policy.Default.Rules()", "Rules", ""),
        ("tt.log.Error()", "Error", ""),
    ] {
        let text = format!("{user}func f(tt tc) {{\n\t{call}\n}}\n");
        let files = [
            ("go.mod", "module example.com/m\n"),
            ("a.go", text.as_str()),
            ("other/o.go", "package other\n\ntype Third struct{}\n\nfunc (t *Third) Deep() {}\n"),
            ("pol/p.go", lib),
        ];
        let expected = if target.is_empty() { vec![] } else { vec![target.to_string()] };
        let (to, result) = links(&files, "a.go", callee).swap_remove(0);
        assert_eq!(to, expected, "{call}");
        assert_eq!(result == CallResult::Outside, target.is_empty(), "{call}: {result:?}");
    }
    // Two packages have a struct of that name.
    let lab = "package lab\n\ntype Labels struct{}\n\nfunc (l Labels) Check() {}\n\ntype Pair struct{ Labels Labels }\n";
    let two = "package two\n\ntype Label struct{}\n\nfunc (l Label) Check() {}\n\ntype Pair struct{ Labels Label }\n";
    let user = "package m\n\nimport \"example.com/m/lab\"\n\nfunc f(p lab.Pair) {\n\tp.Labels.Check()\n}\n";
    let files = [("go.mod", "module example.com/m\n"), ("a.go", user), ("lab/l.go", lab), ("two/t.go", two)];
    assert_eq!(link(&files, "a.go", "Check"), ["lab/l.go:Labels::Check"]);
}

#[test]
fn a_swift_module_name_leads_to_its_functions_and_types() {
    let commands = "public func build(_ n: Int) {}\npublic func build(name: String) {}\npublic struct Tool {\n  public init(path: String) {}\n  public init(size: Int) {}\n  public static func make() {}\n  public struct Inner {\n    public init(x: Int) {}\n  }\n}\nstruct Runner {\n  func build(_ n: Int) { Commands.build(n) }\n}\n";
    let other = "public func build(_ n: Int) {}\npublic func exit(_ n: Int) {}\npublic struct Tool {\n  public init(path: String) {}\n  public static func make() {}\n}\npublic struct Other {\n  public static func start() {}\n}\npublic func start() {}\n";
    let files = |call: &str| {
        vec![
            ("Sources/Commands/A.swift", commands.to_string()),
            ("Sources/Other/O.swift", other.to_string()),
            ("Sources/App/B.swift", format!("import Commands\nimport Other\nimport Glibc\nstruct Job {{ func build(_ n: Int) {{}} }}\nfunc run() {{\n  {call}\n}}\n")),
            ("Tests/CommandsTests/T.swift", "@testable import Commands\nfunc t() { Commands.build(3) }\n".to_string()),
        ]
    };
    let to = |call: &str, callee: &str, from: &str| {
        let files = files(call);
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
        links(&files, from, callee).swap_remove(0)
    };
    let app = "Sources/App/B.swift";
    for (call, callee, targets) in [
        ("Commands.build(1)", "build", &["Sources/Commands/A.swift:build"][..]),
        ("_ = Commands.Tool(path: \"a\")", "Tool", &["Sources/Commands/A.swift:Tool", "Sources/Commands/A.swift:Tool::init"]),
        ("Commands.Tool.make()", "make", &["Sources/Commands/A.swift:Tool::make"]),
        ("_ = Commands.Tool.Inner(x: 1)", "Inner", &["Sources/Commands/A.swift:Tool::Inner", "Sources/Commands/A.swift:Tool::Inner::init"]),
        // A type with the name of the module comes first.
        ("Other.start()", "start", &["Sources/Other/O.swift:Other::start"]),
        ("let Commands = Job(); Commands.build(2)", "build", &["Sources/App/B.swift:Job::build"]),
        // Not in the repo.
        ("Glibc.exit(0)", "exit", &[]),
        ("Commands.exit(0)", "exit", &[]),
    ] {
        let (found, result) = to(call, callee, app);
        assert_eq!(found, targets, "{call}");
        assert_eq!(result == CallResult::Outside, targets.is_empty(), "{call}: {result:?}");
    }
    assert_eq!(to("", "build", "Sources/Commands/A.swift").0, ["Sources/Commands/A.swift:build"]);
    assert_eq!(to("", "build", "Tests/CommandsTests/T.swift").0, ["Sources/Commands/A.swift:build"]);
}

#[test]
fn a_swift_import_takes_the_nearest_package() {
    let up = "public func newApi() {}\n";
    let down = "import Upstream\nfunc d() { Upstream.newApi() }\n";
    let files = [
        ("one/up/Sources/Upstream/U.swift", up),
        ("one/down/Sources/Down/D.swift", down),
        ("two/up/Sources/Upstream/U.swift", up),
        ("two/down/Sources/Down/D.swift", down),
        ("far/Sources/Down/D.swift", down),
    ];
    assert_eq!(link(&files, "one/down/Sources/Down/D.swift", "newApi"), ["one/up/Sources/Upstream/U.swift:newApi"]);
    assert_eq!(link(&files, "two/down/Sources/Down/D.swift", "newApi"), ["two/up/Sources/Upstream/U.swift:newApi"]);
    // Both are as near.
    assert!(link(&files, "far/Sources/Down/D.swift", "newApi").is_empty());
}

#[test]
fn a_swift_value_has_the_type_of_what_made_it() {
    let net = "public struct HTTPClientResponse {\n  public func check() {}\n}\npublic struct HTTPClient {\n  public typealias Response = HTTPClientResponse\n  public init(name: String) {}\n  public func get() -> HTTPClient.Response { HTTPClientResponse() }\n  public enum Kind {\n    case plain, named(String)\n    public func check() {}\n  }\n}\npublic typealias Reply = HTTPClient.Response\nextension HTTPClient.Response {\n  public func more() {}\n}\npublic let shared = HTTPClient(name: \"x\")\nextension StringProtocol {\n  public func wrapped() {}\n}\nextension Array where Element == HTTPClient {\n  func sorted() -> [HTTPClient] { self }\n}\n";
    let app = |call: &str| {
        format!("import Net\nstruct Response {{\n  func check() {{}}\n  func more() {{}}\n}}\nstruct Other {{\n  func check() {{}}\n  func get() -> Other {{ self }}\n  func wrapped() {{}}\n}}\nclass Runner {{\n  let client = HTTPClient(name: \"a\")\n  let list: [Other] = []\n  func get() async throws -> HTTPClient.Response {{ client.get() }}\n  func run(other: Other, r: HTTPClient.Response, q: Reply) async throws {{\n    {call}\n  }}\n}}\n")
    };
    let to = |call: &str, callee: &str| {
        let app = app(call);
        links(&[("Sources/Net/N.swift", net), ("Sources/App/A.swift", &app)], "Sources/App/A.swift", callee).swap_remove(0)
    };
    let response = "Sources/Net/N.swift:HTTPClientResponse::check";
    let kind = "Sources/Net/N.swift:HTTPClient::Kind::check";
    for (call, target) in [
        ("let x = try await self.get(); x.check()", response),
        ("let x = client.get(); x.check()", response),
        ("client.get().check()", response),
        ("if let x = try? await get() { x.check() }", response),
        ("guard let x = q as? Other, let y = x.get() else { return }; y.check()", "Sources/App/A.swift:Other::check"),
        ("let x = shared.get(); x.check()", response),
        ("let x: HTTPClient.Response = make(); x.check()", response),
        ("r.check()", response),
        ("q.check()", response),
        ("let x = HTTPClient(name: \"b\") { 1 }.get()\n    x.check()", response),
        ("let x = HTTPClient.Kind.named(\"a\"); x.check()", kind),
        ("HTTPClient.Kind.plain.check()", kind),
        // The field and not the local.
        ("let client = Other(); self.client.get().check()", response),
        ("let client = Other(); client.get().check()", "Sources/App/A.swift:Other::check"),
        ("let x = Response(); x.check()", "Sources/App/A.swift:Response::check"),
        ("other.get().check()", "Sources/App/A.swift:Other::check"),
    ] {
        assert_eq!(to(call, "check").0, [target], "{call}");
    }
    assert_eq!(to("r.more()", "more").0, ["Sources/Net/N.swift:Response::more"]);
    assert_eq!(to("let x = \"a\"; x.wrapped()", "wrapped").0, ["Sources/Net/N.swift:StringProtocol::wrapped"]);
    // Nothing says what these are.
    for call in ["let x = make(); x.check()", "list[0].check()"] {
        let result = to(call, "check").1;
        assert!(!matches!(result, CallResult::Outside | CallResult::Linked), "{call}: {result:?}");
    }
    // The one of the library.
    for call in ["let x = [1]; x.sorted()", "list.map { $0 }.sorted()"] {
        assert!(to(call, "sorted").0.is_empty(), "{call}");
    }
}

#[test]
fn a_swift_alias_as_a_base_is_the_protocol_behind_it() {
    let files = [
        ("Sources/Net/N.swift", "public protocol ClientDelegate {\n  func done()\n}\npublic protocol StoreDelegate {\n  func done()\n}\npublic class Client {\n  public typealias Delegate = ClientDelegate\n  var delegate: Delegate?\n  func run() { self.delegate?.done() }\n}\npublic class Store {\n  public typealias Delegate = StoreDelegate\n  let delegate: Delegate\n}\n"),
        ("Sources/App/A.swift", "import Net\nstruct Mine: Client.Delegate {\n  func done() {}\n}\nstruct Yours: Store.Delegate {\n  func done() {}\n}\n"),
    ];
    assert_eq!(link(&files, "Sources/Net/N.swift", "done"), ["Sources/App/A.swift:Mine::done", "Sources/Net/N.swift:ClientDelegate::done"]);
}

#[test]
fn a_header_with_much_white_space_keeps_its_return_type() {
    let app = "class Maker {\n  func run() { self.make(a: 1).check() }\n}\nstruct Other {\n  func check() {}\n}\n";
    for spaces in [10, 205, 210, 215, 220, 225, 230, 300] {
        let pad = " ".repeat(spaces);
        let net = format!("struct Response {{\n  func check() {{}}\n}}\nextension Maker {{\n  func make(a: Int,\n{pad}b: Int = 0) throws -> Response {{ Response() }}\n}}\n");
        let files = [("Sources/App/A.swift", app), ("Sources/App/N.swift", net.as_str())];
        assert_eq!(link(&files, "Sources/App/A.swift", "check"), ["Sources/App/N.swift:Response::check"], "{spaces}");
    }
}

#[test]
fn a_swift_extension_gives_a_type_the_members_of_a_protocol() {
    let net = "public protocol Provider {\n  func fetch(a: Int, b: Int)\n}\nextension Provider {\n  public func only() {}\n}\npublic class Work {}\npublic struct Outer {\n  public struct Inner {}\n}\n";
    let extensions = "import Net\nextension Work: Provider {\n  public func fetch(a: Int, b: Int) {}\n}\nextension Outer.Inner: Provider {\n  public func fetch(a: Int, b: Int) {}\n}\nextension Array: Provider {\n  public func fetch(a: Int, b: Int) {}\n}\nextension String: Provider {\n  public func fetch(a: Int, b: Int) {}\n}\n";
    let other = "public class Work {}\npublic class Other {\n  public func only() {}\n}\n";
    let to = |call: &str, callee: &str| {
        let app = format!("import Net\nfunc run(w: Work, i: Outer.Inner, p: Provider, l: [Int]) {{\n  {call}\n}}\n");
        let files = [
            ("Sources/Net/N.swift", net),
            ("Sources/App/E.swift", extensions),
            ("Sources/App/A.swift", app.as_str()),
            ("Sources/Other/O.swift", other),
        ];
        links(&files, "Sources/App/A.swift", callee).swap_remove(0)
    };
    for call in ["w.only()", "i.only()", "l.only()", "\"a\".only()", "let x = [1]; x.only()"] {
        assert_eq!(to(call, "only"), (vec!["Sources/Net/N.swift:Provider::only".to_string()], CallResult::Linked), "{call}");
    }
    assert_eq!(
        to("p.fetch(a: 1, b: 2)", "fetch").0,
        ["Sources/App/E.swift:Inner::fetch", "Sources/App/E.swift:Work::fetch", "Sources/Net/N.swift:Provider::fetch"]
    );
}

#[test]
fn a_sync_knows_what_an_unchanged_swift_extension_gives_a_type() {
    let tmp = TempDir::new().unwrap();
    let net = "public protocol Provider {}\nextension Provider {\n  public func only() {}\n}\npublic class Work {}\n";
    let extension = "import Net\nextension Work: Provider {}\n";
    let app = "import Net\nfunc run(w: Work) {\n  w.only()\n}\npublic class Other {\n  func only() {}\n}\n";
    drop(index(tmp.path(), &[("Sources/Net/N.swift", net), ("Sources/App/E.swift", extension), ("Sources/App/A.swift", app)]));
    let after = |path: &str, text: &str| {
        fs::write(tmp.path().join(path), text).unwrap();
        ripgraph::sync_files(tmp.path(), &[]).unwrap();
        links_in(&GraphStore::open(tmp.path()).unwrap(), "Sources/App/A.swift", "only").swap_remove(0).0
    };
    let provider = ["Sources/Net/N.swift:Provider::only"];
    assert_eq!(after("Sources/Net/N.swift", &format!("{net}public class More {{}}\n")), provider);
    assert_ne!(after("Sources/App/E.swift", "import Net\nextension Work {}\n"), provider);
    assert_eq!(after("Sources/App/E.swift", extension), provider);
}

#[test]
fn a_kotlin_file_sees_the_versions_of_its_own_platforms() {
    let version = |name: &str| format!("package p\nactual fun make(a: Int): Int = {name}\n");
    let sets = ["jvm", "nonJvm", "js", "wasmJs", "posix", "jvmAndPosix", "web", "linux", "darwin"];
    let seen = |caller: &str| {
        let mut files = vec![(format!("m/{caller}/src/p/Use.kt"), "package p\nfun use() {\n  make(1)\n}\n".to_string())];
        files.extend(sets.iter().map(|set| (format!("m/{set}/src/p/Make.{set}.kt"), version("1"))));
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
        let targets = link(&files, files[0].0, "make");
        let mut found: Vec<String> = targets.iter().map(|t| t.split('/').nth(1).unwrap().to_string()).collect();
        found.sort();
        found
    };
    assert_eq!(seen("js"), ["js", "nonJvm", "web"]);
    assert_eq!(seen("jvm"), ["jvm", "jvmAndPosix"]);
}

/// A name that common code uses is not the one that only the JVM has, unless that one is the `actual`
/// of an `expect`. A member is another case: it can override one that common code knows.
#[test]
fn common_kotlin_code_does_not_see_what_only_one_platform_has() {
    let files = [
        (
            "m/common/src/p/Use.kt",
            "package p\nfun use(store: Store) {\n  store.start(1)\n  make(2)\n  store.put(3)\n}\n",
        ),
        (
            "m/common/src/p/Common.kt",
            "package p\ninterface Store {\n  fun put(a: Int)\n}\nexpect fun make(a: Int): Int\nfun Store.start(a: Int): Int = a\n",
        ),
        (
            "m/jvm/src/p/Jvm.kt",
            "package p\nactual fun make(a: Int): Int = a\nfun Store.start(a: Any): Int = 0\n\
             class JvmStore : Store {\n  override fun put(a: Int) {}\n}\n",
        ),
        ("m/jvm/src/p/UseJvm.kt", "package p\nfun useJvm(store: Store) {\n  store.start(a())\n}\n"),
    ];
    let (common, jvm) = ("m/common/src/p/Common.kt", "m/jvm/src/p/Jvm.kt");
    assert_eq!(link(&files, files[0].0, "start"), [format!("{common}:Store::start")]);
    assert_eq!(link(&files, files[0].0, "make"), [format!("{common}:make"), format!("{jvm}:make")]);
    assert_eq!(link(&files, files[0].0, "put"), [format!("{common}:Store::put"), format!("{jvm}:JvmStore::put")]);
    assert_eq!(link(&files, files[3].0, "start"), [format!("{common}:Store::start"), format!("{jvm}:Store::start")]);
}

/// `actual fun` does not repeat the default values of its `expect fun`: both take as few arguments.
#[test]
fn an_actual_kotlin_function_has_the_defaults_of_its_expect() {
    let files = [
        (
            "m/common/src/p/Expect.kt",
            "package p\nexpect class Box {\n  fun fill(a: Int = 1)\n}\nexpect fun Box.load(a: Int, b: Int = 1)\n",
        ),
        (
            "m/jvm/src/p/Actual.kt",
            "package p\nactual class Box {\n  actual fun fill(a: Int) {}\n}\nactual fun Box.load(a: Int, b: Int) {}\n",
        ),
        ("m/common/src/p/Use.kt", "package p\nfun use(box: Box) {\n  box.load(1)\n  box.fill()\n}\n"),
    ];
    let both = |name: &str| [format!("m/common/src/p/Expect.kt:{name}"), format!("m/jvm/src/p/Actual.kt:{name}")];
    assert_eq!(link(&files, files[2].0, "load"), both("Box::load"));
    assert_eq!(link(&files, files[2].0, "fill"), both("Box::fill"));
}

/// A Kotlin name without a receiver means, in this order: what a class around the call declares, what
/// the file imports by name, what its package has, what it imports with `.*`. Nothing else.
#[test]
fn a_kotlin_name_means_what_the_package_and_the_imports_give() {
    let lib = "package lib\nclass Url(val text: String)\nfun parse(text: String): Int = 1\nfun interface Hook {\n  fun run()\n}\n\
               class Route {\n  class Tag(val name: String)\n}\nprivate fun parse(a: Int, b: Int) {}\n";
    let targets = |head: &str, call: &str| {
        let user = format!("package app\n{head}\nfun use() {{\n  {call}\n}}\n");
        let files = [
            ("lib/src/main/kotlin/lib/Lib.kt", lib),
            ("app/src/main/kotlin/app/Own.kt", "package app\nfun own(a: Int) {}\nclass Tag\n"),
            ("other/src/main/kotlin/other/Other.kt", "package other\nfun parse(text: String) = 2\nfun helper(a: Int) {}\n"),
            ("app/src/main/kotlin/app/Use.kt", user.as_str()),
        ];
        let name = call.split(['(', ' ']).next().unwrap();
        let short = |t: &String| t.rsplit('/').next().unwrap().to_string();
        link(&files, files[3].0, name).iter().map(short).collect::<Vec<_>>()
    };
    assert_eq!(targets("import lib.*", "parse(\"a\")"), ["Lib.kt:parse"]);
    assert_eq!(targets("import lib.*", "Url(\"a\")"), ["Lib.kt:Url"]);
    assert_eq!(targets("import lib.Url", "Url(\"a\")"), ["Lib.kt:Url"]);
    assert_eq!(targets("import lib.*", "Hook { }"), ["Lib.kt:Hook"]);
    assert_eq!(targets("", "own(1)"), ["Own.kt:own"]);
    // The name is imported, so it is not the one of the package.
    assert_eq!(targets("import lib.Route.Tag", "Tag(\"a\")"), ["Lib.kt:Route::Tag"]);
    assert_eq!(targets("import lib.*", "Tag(\"a\")"), ["Own.kt:Tag"]);
    // Not in scope: no import, the import of a library, private there.
    assert_eq!(targets("", "helper(1)"), [""; 0]);
    assert_eq!(targets("", "Url(\"a\")"), [""; 0]);
    assert_eq!(targets("import lib.*\nimport java.net.Url", "Url(\"a\")"), [""; 0]);
    assert_eq!(targets("import lib.*", "parse(1, 2)"), [""; 0]);
}

/// Two modules can use one name in the same package: each sees its own. A class of the caller comes
/// before both, and `import a.Route.*` brings the classes in `Route`.
#[test]
fn a_kotlin_file_sees_the_names_of_its_own_module_first() {
    let sink = "package p\nclass Sink(val a: Int)\n";
    let files = [
        ("m1/src/main/kotlin/p/Sink.kt", sink),
        ("m2/src/main/kotlin/p/Sink.kt", sink),
        ("m1/src/main/kotlin/p/Use.kt", "package p\nfun use() {\n  Sink(1)\n}\n"),
        ("m2/src/main/kotlin/p/In.kt", "package p\nclass Outer {\n  class Sink(val a: Int)\n  fun use() {\n    Sink(1)\n  }\n}\n"),
        ("m3/src/main/kotlin/q/Star.kt", "package q\nimport p.Outer.*\nfun use() {\n  Sink(1)\n}\n"),
    ];
    assert_eq!(link(&files, files[2].0, "Sink"), [format!("{}:Sink", files[0].0)]);
    assert_eq!(link(&files, files[3].0, "Sink"), [format!("{}:Outer::Sink", files[3].0)]);
    assert_eq!(link(&files, files[4].0, "Sink"), [format!("{}:Outer::Sink", files[3].0)]);
}

/// Brackets, quotes and comments in the arguments of an annotation are not a part of the header.
#[test]
fn a_header_starts_after_the_annotations() {
    let signature = |file: &str, text: &str, name: &str| {
        let tmp = TempDir::new().unwrap();
        let store = index(tmp.path(), &[(file, text)]);
        store.all_symbols().unwrap().into_iter().find(|s| s.name == name).unwrap().signature
    };
    assert_eq!(signature("a.kt", "@Resource(\"a/{id}\")\nclass Item(val id: Int)\n", "Item"), "class Item(val id: Int)");
    let deprecated = "@Deprecated(\"old\", ReplaceWith(\"run { block() }\"))\nexpect fun go(a: Int = 1): Int\n";
    assert_eq!(signature("b.kt", deprecated, "go"), "expect fun go(a: Int = 1): Int");
    let java = "class A {\n  @SuppressWarnings({\n    \"x\", // it doesn't matter\n  })\n  void go(int a) {}\n}\n";
    assert_eq!(signature("A.java", java, "go"), "void go(int a)");
}

/// `fun Builder(): Builder` next to `interface Builder : Base` does not take the bases of the type.
#[test]
fn a_function_named_like_a_type_leaves_the_type_its_bases() {
    let files = [
        ("a/Base.kt", "package a\ninterface Base {\n  fun entries(): Int\n}\n"),
        ("b/Builder.kt", "package b\nimport a.*\ninterface Builder : Base\nfun Builder(): Builder = TODO()\nfun use(it: Builder) {\n  it.entries()\n}\n"),
        ("b/Other.kt", "package b\nclass Other {\n  fun entries(): Int = 2\n}\n"),
    ];
    assert_eq!(links(&files, files[1].0, "entries"), [(vec!["a/Base.kt:Base::entries".to_string()], CallResult::Linked)]);
}

/// A type is the class of the package or of an `import a.*`, for a value and for a base class.
#[test]
fn a_kotlin_type_name_means_what_the_package_and_the_imports_give() {
    let files = [
        ("a/Box.kt", "package a\nclass Box {\n  fun unpack(): Int = 1\n}\n"),
        ("b/Box.kt", "package b\nopen class Box {\n  fun unpack(): Int = 2\n}\n"),
        ("c/Use.kt", "package c\nimport b.*\nclass Crate : Box()\nfun one(box: Box) {\n  box.unpack()\n}\n"),
        ("c/Near.kt", "package c\nfun two(crate: Crate) {\n  crate.unpack()\n}\n"),
        ("a/Near.kt", "package a\nimport b.*\nfun three(box: Box) {\n  box.unpack()\n}\n"),
    ];
    let to = |file: &str| vec![(vec![format!("{file}:Box::unpack")], CallResult::Linked)];
    assert_eq!(links(&files, "c/Use.kt", "unpack"), to("b/Box.kt"));
    assert_eq!(links(&files, "c/Near.kt", "unpack"), to("b/Box.kt"));
    // The package of the file comes before an `import b.*`.
    assert_eq!(links(&files, "a/Near.kt", "unpack"), to("a/Box.kt"));
}

/// The members of an `expect` class are the ones that the `actual` class declares again.
#[test]
fn a_call_of_an_actual_member_is_one_of_the_expect_member() {
    let files = [
        ("src/commonMain/kotlin/p/Pool.kt", "package p\nexpect class Pool {\n  fun recycle(a: Int)\n}\n"),
        ("src/jvmMain/kotlin/p/Pool.kt", "package p\nactual class Pool {\n  actual fun recycle(a: Int) {}\n}\n"),
        ("src/jsMain/kotlin/p/Pool.kt", "package p\nactual class Pool {\n  actual fun recycle(a: Int) {}\n}\n"),
        ("src/jvmMain/kotlin/p/Use.kt", "package p\nfun use(pool: Pool) {\n  pool.recycle(1)\n}\n"),
    ];
    let to = |file: &str| format!("{file}:Pool::recycle");
    assert_eq!(link(&files, files[3].0, "recycle"), [to(files[0].0), to(files[1].0)]);
}

/// Kotlin picks the function that takes the arguments, in every step of the search.
#[test]
fn a_kotlin_call_means_a_function_that_takes_its_arguments() {
    let one = |text: &str, callee: &str| {
        let files = [
            ("p/Box.kt", "package p\nopen class Base {\n  open fun load(a: Int, deep: Boolean = false) {}\n}\nclass Box : Base() {\n  override fun load(a: Int, deep: Boolean) {}\n  fun load(a: Int, b: Int, c: Int) {}\n  fun fill(a: Int) {}\n}\nfun Base.fill() {}\nfun Box.pad(text: String, by: Char = ',', end: String = \"),(\") {}\n"),
            ("p/Scoped.kt", "package p\ncontext(user: Int)\nfun Box.check(a: Int, b: Int) {}\nfun (() -> Unit).later(at: Int) {}\n"),
            ("p/Use.kt", text),
        ];
        links(&files, "p/Use.kt", callee).swap_remove(0)
    };
    let at = |names: &[&str]| (names.iter().map(|n| format!("p/{n}")).collect::<Vec<_>>(), CallResult::Linked);
    // An `override` has the defaults of its base.
    let call = |args: &str| format!("package p\nfun use(box: Box) {{\n  box.load({args})\n}}\n");
    assert_eq!(one(&call("1"), "load"), at(&["Box.kt:Box::load"]));
    assert_eq!(one(&call("1, true"), "load"), at(&["Box.kt:Box::load"]));
    assert_eq!(one(&call("1, 2, 3, 4"), "load").0, [""; 0]);
    // The member takes one argument, so this is the extension of the base class.
    let fill = "package p\nfun use(box: Box) {\n  box.fill()\n}\n";
    assert_eq!(one(fill, "fill"), at(&["Box.kt:Base::fill"]));
    // Commas and brackets in a text separate nothing.
    assert_eq!(one("package p\nfun use(box: Box) {\n  box.pad(\"a\")\n}\n", "pad"), at(&["Box.kt:Box::pad"]));
    // What stands before `fun` and before the name is no parameter.
    assert_eq!(one("package p\nfun use(box: Box) {\n  box.check(1, 2)\n}\n", "check"), at(&["Scoped.kt:Box::check"]));
    assert_eq!(one("package p\nfun use(box: Box) {\n  box.check(1)\n}\n", "check").0, [""; 0]);
}

/// One with other parameters in an imported file does not end the search.
#[test]
fn a_function_with_other_parameters_does_not_hide_the_one_that_is_meant() {
    let files = [
        ("a/Near.kt", "package a\nclass Client\nfun Client.href(a: Int): Int = a\n"),
        ("b/Far.kt", "package b\nfun href(a: Int, b: Int, c: Int) {}\n"),
        ("a/Use.kt", "package a\nimport b.*\nimport a.Client\nfun use() {\n  href(1, 2, 3)\n}\n"),
    ];
    assert_eq!(links(&files, files[2].0, "href"), [(vec!["b/Far.kt:href".to_string()], CallResult::Linked)]);
}

/// `Policy.Handle(1)` is the method of `Policy`, not that of `Policy<T>`. If two overloads take one
/// argument, neither is certain.
#[test]
fn a_member_of_two_c_sharp_types_of_one_name_is_that_of_the_type_that_is_named() {
    let files = [
        ("a/Policy.cs", "namespace A;\npublic class Policy {\n  public static int Handle(int a) => a;\n  public static int Handle(int a, int b) => b;\n}\n"),
        ("a/PolicyT.cs", "namespace A;\npublic class Policy<T> {\n  public static int Handle(int a) => a;\n  public static int Handle(int a, int b) => b;\n}\n"),
        ("b/Use.cs", "using A;\nclass Use {\n  void Go() {\n    Policy.Handle(1);\n  }\n}\n"),
    ];
    let one = vec!["a/Policy.cs:Policy::Handle".to_string()];
    assert_eq!(links(&files, files[2].0, "Handle"), [(one.clone(), CallResult::Linked)]);
    let two = files[0].1.replace("(int a, int b) => b", "(string a) => 1");
    let files = [(files[0].0, two.as_str()), files[1], files[2]];
    assert_eq!(links(&files, files[2].0, "Handle"), [(one, CallResult::Guessed)]);
}

/// A member wins over an extension with the same parameters, so one beside it takes other types.
#[test]
fn a_kotlin_extension_next_to_a_member_can_be_the_one_that_is_meant() {
    let files = [
        ("p/Request.kt", "package p\nopen class Request {\n  fun url(block: () -> Unit) {}\n  fun close() {}\n}\nfun Request.close() {}\n"),
        ("p/Text.kt", "package p\nfun Request.url(text: String) {}\nfun Request.stop(why: String) {}\n"),
        ("p/Use.kt", "package p\nfun use(r: Request) {\n  r.url(given())\n  r.close()\n}\nfun text(r: Request) {\n  r.url(\"a\")\n  r.url { r.close() }\n}\n"),
        ("p/Post.kt", "package p\nclass Post : Request() {\n  fun send() {\n    stop(\"a\")\n  }\n}\n"),
    ];
    let both = vec!["p/Request.kt:Request::url".to_string(), "p/Text.kt:Request::url".to_string()];
    let one = |file: &str| (vec![format!("p/{file}.kt:Request::url")], CallResult::Linked);
    assert_eq!(links(&files, "p/Use.kt", "url"), [(both, CallResult::Guessed), one("Text"), one("Request")]);
    // Without parameters both take the same: it is the member.
    assert_eq!(links(&files, "p/Use.kt", "close")[0], (vec!["p/Request.kt:Request::close".to_string()], CallResult::Linked));
    // A class calls the extensions of its bases by their name alone.
    assert_eq!(links(&files, "p/Post.kt", "stop"), [(vec!["p/Text.kt:Request::stop".to_string()], CallResult::Linked)]);
}

/// Wasm code does not see an extension that only JS has.
#[test]
fn a_kotlin_extension_of_another_platform_is_not_seen() {
    let files = [
        ("src/commonMain/kotlin/p/Reader.kt", "package p\ninterface Reader {\n  fun size(): Int\n}\n"),
        ("src/jsMain/kotlin/p/Reader.js.kt", "package p\nfun Reader.pull(a: Int) {}\n"),
        ("src/wasmJsMain/kotlin/p/Use.kt", "package p\nfun use(r: Reader) {\n  r.pull(1)\n}\n"),
        ("src/jsMain/kotlin/p/Use.kt", "package p\nfun use(r: Reader) {\n  r.pull(1)\n}\n"),
    ];
    assert_eq!(links(&files, files[2].0, "pull")[0].0, [""; 0]);
    assert_eq!(link(&files, files[3].0, "pull"), ["src/jsMain/kotlin/p/Reader.js.kt:Reader::pull"]);
}

/// Kotlin: the constructor in the header of a class, those in its body, and functions named like it.
#[test]
fn a_kotlin_constructor_has_to_take_the_arguments() {
    let files = [
        ("p/Frame.kt", "package p\nsealed class Frame {\n  class Pong(data: ByteArray) : Frame() {\n    constructor(text: String) : this(text.toByteArray())\n  }\n  class Close(reason: Int, data: ByteArray) : Frame() {\n    constructor(text: String) : this(1, text.toByteArray())\n  }\n}\n"),
        ("p/Url.kt", "package p\nclass Url internal constructor(\n  val host: String,\n  private val map: Map<String, String> = mapOf(\"a\" to \"b\"), // \")\"\n  val port: Int,\n) : Comparable<Url> {\n}\nclass Hidden private constructor(val a: Int)\nclass Bag {\n  companion object {\n    operator fun invoke(a: Int): Bag = Bag()\n  }\n}\n"),
        ("p/Make.kt", "package p\nfun Url(text: String): Url = Url(text, mapOf(), 1)\nfun Hidden(a: Int): Hidden = TODO()\n"),
        ("q/Use.kt", "package q\nimport p.*\nfun go(s: String) {\n  Frame.Pong(s)\n  Frame.Close(s)\n  Frame.Close(1, s)\n  Url(s)\n  Url(s, s, 1)\n  Hidden(1)\n  Bag(1)\n}\n"),
    ];
    let all = |callee: &str| links(&files, "q/Use.kt", callee);
    let to = |names: &[&str]| (names.iter().map(|n| format!("p/{n}")).collect::<Vec<_>>(), CallResult::Linked);
    // Which of the two constructors is not known. That it makes a `Pong` is.
    assert_eq!(all("Pong"), [to(&["Frame.kt:Frame::Pong", "Frame.kt:Frame::Pong::Pong"])]);
    assert_eq!(all("Close"), [to(&["Frame.kt:Frame::Close", "Frame.kt:Frame::Close::Close"]), to(&["Frame.kt:Frame::Close"])]);
    assert_eq!(all("Url"), [to(&["Make.kt:Url"]), to(&["Url.kt:Url"])]);
    assert_eq!(all("Hidden"), [to(&["Make.kt:Hidden"])]);
    // The `invoke` of the companion: a call of the class at least.
    assert_eq!(all("Bag"), [to(&["Url.kt:Bag"])]);
    // `this(..)` is another constructor of the class, not a function of that name.
    assert_eq!(links(&files, "p/Frame.kt", "Pong"), [to(&["Frame.kt:Frame::Pong"])]);
}

/// An `expect class` does not say which constructors the `actual` one has.
#[test]
fn a_constructor_of_an_actual_class_is_one_of_the_expect_class() {
    let files = [
        ("src/commonMain/kotlin/p/Sink.kt", "package p\nexpect class Sink\n"),
        ("src/jvmMain/kotlin/p/Sink.kt", "package p\nactual class Sink(name: String) {\n  constructor() : this(\"a\")\n}\n"),
        ("src/jvmMain/kotlin/p/Use.kt", "package p\nfun make() = Sink(\"b\")\n"),
    ];
    assert_eq!(link(&files, files[2].0, "Sink"), [files[0].0, files[1].0].map(|file| format!("{file}:Sink")));
}

/// JS names from `await import(..)`, in JS and TS files.
#[test]
fn names_from_an_awaited_import_are_imports() {
    // The names in the braces are references: only the calls count here.
    let calls = |files: &[(&str, &str)], user: &str, callee: &str| {
        let mut all = links(files, user, callee);
        all.retain(|(_, result)| *result != CallResult::Reference);
        all
    };
    let lib = ("lib.js", "export function logA() {}\nexport function logB() {}\nexport function logC() {}\n");
    let other = ("other.js", "export function logA() {}\nexport function logB() {}\nexport function logC() {}\n");
    let text = "async function go() {\n  const { logA, logB: b } = await import('./lib.js');\n  logA();\n  b();\n  const m = await import('./lib.js');\n  m.logC();\n  (await import('./lib.js')).logB();\n}\n";
    for user in ["use.js", "use.ts"] {
        let files = [lib, other, (user, text)];
        for name in ["logA", "logB", "logC"] {
            assert_eq!(calls(&files, user, name), [(vec![format!("lib.js:{name}")], CallResult::Linked)], "{user}");
        }
        // The helper shows targets named like the call, this one is `logB`.
        assert_eq!(calls(&files, user, "b"), [(vec![], CallResult::Linked)], "{user}");
    }
    // A package is not in the repo, whatever the repo has of that name.
    let outside = [lib, ("use.js", "async function go() {\n  const { logA } = await import('pkg');\n  logA();\n}\n")];
    assert_eq!(calls(&outside, "use.js", "logA"), [(vec![], CallResult::Outside)]);
    // Two functions of one file load the name from two modules: either is possible.
    let two = "async function a() {\n  const { logA } = await import('./lib.js');\n  logA();\n}\nasync function b() {\n  const { logA } = await import('./other.js');\n  logA();\n}\n";
    let both = calls(&[lib, other, ("use.js", two)], "use.js", "logA");
    assert!(both.len() == 2 && both.iter().all(|(_, result)| *result == CallResult::Guessed), "{both:?}");
}

/// `new A.B()`: `B` belongs to what `A` is here.
#[test]
fn a_new_expression_looks_at_the_owner_of_the_class() {
    let stats = "function Stats() {}\nStats.Panel = function (a) {};\nexport default Stats;\n";
    let far = ("ui/panel.js", "export function Panel() {}\n");
    let user = ("use.js", "import Stats from './stats.js';\nfunction go() {\n  new Stats.Panel(1);\n}\n");
    assert_eq!(links(&[("stats.js", stats), far, user], "use.js", "Panel"), [(vec!["stats.js:Stats::Panel".to_string()], CallResult::Linked)]);
    // Without that member an unrelated `Panel` is a guess at most.
    let bare = ("stats.js", "function Stats() {}\nexport default Stats;\n");
    assert!(links(&[bare, far, user], "use.js", "Panel").iter().all(|(_, result)| *result != CallResult::Linked));
    // A namespace, here through a file that passes the names on.
    let files = [
        ("src/mesh.js", "export class Mesh {\n  constructor() {}\n}\n"),
        ("src/all.js", "export { Mesh } from './mesh.js';\n"),
        ("old/mesh.js", "export class Mesh {\n  constructor() {}\n}\n"),
        ("use.js", "import * as THREE from './src/all.js';\nfunction go() {\n  new THREE.Mesh();\n}\n"),
    ];
    let mesh = links(&files, "use.js", "Mesh");
    assert!(mesh.len() == 1 && mesh[0].1 == CallResult::Linked && mesh[0].0.iter().all(|t| t.starts_with("src/mesh.js:")), "{mesh:?}");
    // The global `Intl` and names of packages have no class in the repo.
    let outside = [("a.js", "export class Format {}\n"), ("use.js", "import pkg from 'pkg';\nfunction go() {\n  new Intl.Format();\n  new pkg.Format();\n}\n")];
    assert_eq!(links(&outside, "use.js", "Format"), [(vec![], CallResult::Outside), (vec![], CallResult::Outside)]);
}

/// A member of an imported class is not any member of that name in its file.
#[test]
fn a_member_of_an_imported_class_is_not_that_of_a_neighbour() {
    let lib = "export class Box {}\nexport class Point {\n  onChange() {}\n}\nexport const Easing = { Bounce: { In: function (a) {} } };\n";
    let user = "import { Box, Easing } from './lib.js';\nfunction go() {\n  new Box().onChange();\n  Easing.Bounce.In(2);\n}\n";
    let files = [("lib.js", lib), ("use.js", user)];
    assert!(links(&files, "use.js", "onChange").iter().all(|(_, result)| *result != CallResult::Linked));
    let easing = links(&files, "use.js", "In");
    assert!(easing.len() == 1 && easing[0].1 == CallResult::Linked && !easing[0].0.is_empty(), "{easing:?}");
}

/// C#: a `partial` class is one class, whichever file its members and bases stand in.
#[test]
fn a_partial_class_is_the_same_class_in_all_its_files() {
    let policy = ("p/Policy.cs", "namespace P;\npublic abstract partial class Policy {\n  protected abstract void Impl(int x);\n  protected virtual void Set(int x) {}\n}\n");
    let exec = ("p/Policy.Exec.cs", "namespace P;\npublic partial class Policy : Base {\n  public void Run(int x) {\n    Impl(x);\n    this.Set(x);\n    Only(x);\n  }\n}\n");
    let make = ("p/Policy.Make.cs", "namespace P;\npublic partial class Policy {\n  static void Only(int x) {}\n  void Up() { InBase(); }\n}\n");
    let four = ("p/Policy.Four.cs", "namespace P;\npublic partial class Policy {}\n");
    // Another class of that name.
    let other = ("q/Policy.cs", "namespace Q;\npublic partial class Policy {\n  static void Only(int x) {}\n  void Impl(int x) {}\n}\n");
    let retry = ("p/Retry.cs", "namespace P;\npublic class Base { protected void InBase() {} }\npublic class Retry : Policy {\n  protected override void Impl(int x) {}\n  void Go() { Set(1); }\n  void Up() { InBase(); }\n}\n");
    let files = [policy, exec, make, four, other, retry];
    let to = |names: &[&str]| vec![(names.iter().map(|n| n.to_string()).collect::<Vec<_>>(), CallResult::Linked)];
    assert_eq!(links(&files, exec.0, "Impl"), to(&["p/Policy.cs:Policy::Impl", "p/Retry.cs:Retry::Impl"]));
    assert_eq!(links(&files, exec.0, "Set"), to(&["p/Policy.cs:Policy::Set"]));
    assert_eq!(links(&files, exec.0, "Only"), to(&["p/Policy.Make.cs:Policy::Only"]));
    assert_eq!(links(&files, make.0, "InBase"), to(&["p/Retry.cs:Base::InBase"]));
    // The class below it has all of them too.
    assert_eq!(links(&files, retry.0, "Set"), to(&["p/Policy.cs:Policy::Set"]));
    assert_eq!(links(&files, retry.0, "InBase"), to(&["p/Retry.cs:Base::InBase"]));
}

/// C#: what a method returns can stand in brackets before its name.
#[test]
fn a_csharp_tuple_is_no_parameter_list() {
    let text = "class A {\n  (int X, int? Y) Pair(int a) => (1, 2);\n  private static (int, string)[] List() => null;\n  void Where<T>(int a) where T : class {}\n  A(int a) : base(a, 1) {}\n  void Go() {\n    Pair(1);\n    List();\n    Where<A>(1);\n    Pair(1, 2);\n  }\n}\n";
    let files = [("A.cs", text)];
    let results = |callee: &str| links(&files, "A.cs", callee).into_iter().map(|(to, result)| (to.len(), result)).collect::<Vec<_>>();
    assert_eq!(results("Pair"), [(1, CallResult::Linked), (0, CallResult::NotVisible)]);
    assert_eq!(results("List"), [(1, CallResult::Linked)]);
    assert_eq!(results("Where"), [(1, CallResult::Linked)]);
}

/// C#: the code of a property and after the `=` of a field is in the class. A bare name there is
/// a member of it or of a class around it, not of another class in the file.
#[test]
fn a_bare_csharp_call_is_a_member_of_the_classes_around_it() {
    let text = "class A {\n  int x = Make(1);\n  int P => Make(2);\n  int Q { get { return Make(3); } }\n  static int Make(int a) => a;\n  class In {\n    int R => Make(4);\n  }\n}\nclass Z {\n  static int Make(int a) => a;\n  static int Far(int a) => a;\n}\nclass Y {\n  void Go() { Far(1); }\n}\n";
    let files = [("A.cs", text)];
    let make = links(&files, "A.cs", "Make");
    assert!(make.len() == 4 && make.iter().all(|l| *l == (vec!["A.cs:A::Make".to_string()], CallResult::Linked)), "{make:?}");
    assert!(links(&files, "A.cs", "Far").iter().all(|(_, result)| *result != CallResult::Linked));
}

/// C#: `NoOp()` and `NoOp<T>()` are two methods.
#[test]
fn a_csharp_call_that_names_types_means_the_method_with_so_many() {
    let plain = ("p/Policy.cs", "namespace P;\npublic partial class Policy {\n  public static void NoOp() {}\n  public object Get(int id) => null;\n  public void Two(int x) {}\n}\n");
    let generic = ("p/Policy.T.cs", "namespace P;\npublic partial class Policy {\n  public static void NoOp<TResult>() {}\n  public T Get<T>(int id) where T : class => null;\n  public void Two<A, B>(int x) {}\n  public T Echo<[Some(typeof(int), 1)] T>(T value) => value;\n}\n");
    let calls = |body: &str, callee: &str| {
        let text = format!("namespace P;\npublic class Use {{\n  void Go(Policy p) {{\n    {body}\n  }}\n}}\n");
        links(&[plain, generic, ("p/Use.cs", text.as_str())], "p/Use.cs", callee)
    };
    let to = |file: &str, name: &str| vec![(vec![format!("p/{file}:Policy::{name}")], CallResult::Linked)];
    assert_eq!(calls("Policy.NoOp();", "NoOp"), to("Policy.cs", "NoOp"));
    assert_eq!(calls("Policy.NoOp<int>();", "NoOp"), to("Policy.T.cs", "NoOp"));
    // No argument shows what `T` is, so a call without it is the other one.
    assert_eq!(calls("p.Get(1);", "Get"), to("Policy.cs", "Get"));
    assert_eq!(calls("p.Get<string>(1);", "Get"), to("Policy.T.cs", "Get"));
    assert_eq!(calls("p.Two<int, List<string>>(1);", "Two"), to("Policy.T.cs", "Two"));
    // Here the argument shows it.
    assert_eq!(calls("p.Echo(1);", "Echo"), to("Policy.T.cs", "Echo"));
    assert_eq!(calls("p.Echo<int>(1);", "Echo"), to("Policy.T.cs", "Echo"));
}

/// C#: `Box` and `Box<T>` are two classes, also in one file, with their own members and bases.
#[test]
fn csharp_classes_with_another_number_of_types_are_other_classes() {
    let one = ("p/Box.cs", "namespace P;\npublic class Box : Lid {\n  public Box(int a) {}\n  public static void Make(int a) {}\n  void Go() { Shut(); }\n}\n");
    let two = ("p/BoxT.cs", "namespace P;\npublic class Box<T> : Lid<T> {\n  public Box(int a) {}\n  public Box(T a, int b) : this(b) {}\n  public static void Make(int a) {}\n  void Go() { Shut(); }\n}\n");
    let lid = ("p/Lid.cs", "namespace P;\npublic class Lid { protected void Shut() {} }\n");
    let lid_t = ("p/LidT.cs", "namespace P;\npublic class Lid<T> { protected void Shut() {} }\n");
    let calls = |body: &str, callee: &str| {
        let text = format!("namespace P;\npublic class Use {{\n  {body}\n}}\n");
        links(&[one, two, lid, lid_t, ("p/Use.cs", text.as_str())], "p/Use.cs", callee)
    };
    let made = |file: &str| vec![(vec![format!("p/{file}:Box"), format!("p/{file}:Box::Box")], CallResult::Linked)];
    assert_eq!(calls("void Go() { new Box(1); }", "Box"), made("Box.cs"));
    assert_eq!(calls("void Go() { new Box<Map<int, int>>(1); }", "Box"), made("BoxT.cs"));
    assert_eq!(calls("Box<int> box = new(1);", "Box"), made("BoxT.cs"));
    // A class of a library, as the repo has none with two.
    assert_eq!(calls("void Go() { new Box<int, int>(1); }", "Box"), [(vec![], CallResult::NotVisible)]);
    let to = |file: &str, name: &str| vec![(vec![format!("p/{file}:{name}")], CallResult::Linked)];
    assert_eq!(calls("void Go() { Box.Make(1); }", "Make"), to("Box.cs", "Box::Make"));
    assert_eq!(calls("void Go() { Box<int>.Make(1); }", "Make"), to("BoxT.cs", "Box::Make"));
    let files = [one, two, lid, lid_t];
    assert_eq!(links(&files, one.0, "Shut"), to("Lid.cs", "Lid::Shut"));
    assert_eq!(links(&files, two.0, "Shut"), to("LidT.cs", "Lid::Shut"));
    assert_eq!(links(&files, two.0, "Box"), made("BoxT.cs"));
    // Both in one file.
    let both = format!("{}{}", one.1, two.1.trim_start_matches("namespace P;\n"));
    let files = [("p/Box.cs", both.as_str()), lid, lid_t];
    let shut = links(&files, "p/Box.cs", "Shut");
    assert_eq!(shut, [to("Lid.cs", "Lid::Shut"), to("LidT.cs", "Lid::Shut")].concat());
}

/// C#: a property can have the name of a class: `User.GetId()` is no member of the class `User`.
#[test]
fn a_csharp_receiver_named_like_a_class_can_be_a_property() {
    let user = ("User.cs", "public class User {\n  public string Name;\n}\n");
    let ext = ("Ext.cs", "public static class Claims {\n  public static int GetId(this ClaimsPrincipal user) => 1;\n}\n");
    let from = ("Use.cs", "public class Use : ControllerBase {\n  int Go() => User.GetId();\n}\n");
    let found = links(&[user, ext, from], from.0, "GetId");
    assert!(found.len() == 1 && found[0].0 == ["Ext.cs:Claims::GetId"], "{found:?}");
}

/// C#: the callers of one part of a `partial` class are those of all of them.
#[test]
fn a_part_of_a_partial_class_has_the_callers_of_the_class() {
    let files = [
        ("p/Policy.cs", "namespace P;\npublic partial class Policy {\n  public static void Run() {}\n}\n"),
        ("p/Policy.Exec.cs", "namespace P;\npublic partial class Policy {\n  public static void Exec() {}\n}\n"),
        ("p/Policy.T.cs", "namespace P;\npublic partial class Policy<T> {}\n"),
        ("q/Policy.cs", "namespace Q;\npublic partial class Policy {}\n"),
        ("p/Use.cs", "namespace P;\npublic class Use {\n  void Go() { Policy.Run(); }\n}\npublic class Retry : Policy {}\n"),
    ];
    let dir = tempfile::tempdir().unwrap();
    let store = index(dir.path(), &files);
    let used = |file: &str| {
        let query = format!("{file}:Policy");
        let graph = store.load_impact_subgraph(&query, 1, ripgraph::model::ImpactDirection::Callers).unwrap();
        let report = graph.compute_impact(&query, 1).unwrap();
        assert_eq!(report.target.file_path, file);
        let groups = report.all_hop1_files.iter().flat_map(|f| &f.groups);
        let mut lines: Vec<usize> = groups.flat_map(|g| g.call_lines.iter().chain(&g.inherit_lines)).copied().collect();
        lines.sort();
        lines
    };
    assert_eq!(used("p/Policy.cs"), [3, 5]);
    assert_eq!(used("p/Policy.Exec.cs"), [3, 5]);
    // Other classes of that name.
    assert_eq!(used("p/Policy.T.cs"), Vec::<usize>::new());
    assert_eq!(used("q/Policy.cs"), Vec::<usize>::new());
}

/// C#: a value has the type that its call returns, with its types: `Policy.HandleResult(1)` is a
/// `Builder<int>`, and what makes a `Policy<int>` is another method than what makes a `Policy`.
#[test]
fn a_csharp_value_has_the_type_its_call_returns() {
    let lib = ("p/Lib.cs", "namespace P;
public class Policy {
  public static Builder Handle<T>() => null;
  public static Builder<T> HandleResult<T>(T x) => null;
  public static Task<Policy> Load() => null;
  public static T Resolve<T>() => default;
  public void Run() {}
}
public class Builder { public Builder Or<T>() => this; }
public class Item {
  public Item Next;
  public List<Item> Kids { get; }
  public Dictionary<string, Item> ByName { get; }
  public void Run() {}
}
public static class Syntax { public static Policy Retry(this Builder b) => null; }
");
    let lib_t = ("p/LibT.cs", "namespace P;
public class Policy<R> { public R Run() => default; }
public class Builder<R> { public Builder<R> Or<T>() => this; }
public static class SyntaxT {
  public static Policy<R> Retry<R>(this Builder<R> b) => null;
  public static B Named<B>(this B b, int n) where B : class => b;
}
");
    let run = |body: &str| {
        let text = format!("using Short = P.Policy<int>;\nnamespace P;\npublic class Use {{\n  Item[] _all; Dictionary<string, Item> _map;\n  async Task Go<TItem>(List<Item> list, object o, Builder b, Builder<int> bt, TItem s) where TItem : Item {{\n    {body}\n  }}\n}}\n");
        let mut found = links(&[lib, lib_t, ("p/Use.cs", text.as_str())], "p/Use.cs", "Run");
        assert_eq!(found.len(), 1, "{body}");
        found.remove(0)
    };
    for (to, bodies) in [
        ("p/Lib.cs:Policy::Run", &[
            "Policy.Handle<E>().Retry().Run();",
            "Policy.Handle<E>().Or<F>().Retry().Run();",
            "Policy.Handle<E>().Named(1).Retry().Run();",
            "var h = Policy.Handle<E>(); var p = h.Retry(); p.Run();",
            "b.Retry().Run();",
            "var p = await Policy.Load(); p.Run();",
            "(await Policy.Load().ConfigureAwait(false)).Run();",
        ][..]),
        ("p/LibT.cs:Policy::Run", &[
            "Policy.HandleResult(1).Retry().Run();",
            "Policy.HandleResult<int>(1).Or<F>().Retry().Run();",
            "var h = Policy.HandleResult(1).Named(1); var p = h.Retry(); p.Run();",
            "bt.Retry().Run();",
            "Short p = null; p.Run();",
        ][..]),
        ("p/Lib.cs:Item::Run", &[
            "foreach (var x in list) { x.Run(); }",
            "foreach (var x in _all) x.Next.Run();",
            "foreach (var pair in _map) pair.Value.Run();",
            "list[0].Kids[1].Run();",
            "var i = _map[\"a\"].ByName[\"b\"]; i.Run();",
            "if (o is Item i) i.Run();",
            "_map.TryGetValue(\"a\", out var i); i.Run();",
            "(o as Item).Run();",
            "((Item)o).Next!.Run();",
            "s.Run();",
        ][..]),
    ] {
        for body in bodies {
            assert_eq!(run(body), (vec![to.to_string()], CallResult::Linked), "{body}");
        }
    }
    // Nothing shows the type of these.
    for body in ["var x = Far.Away(); x.Run();", "foreach (var x in Far.Away()) x.Run();", "o.Far().Run();"] {
        assert_ne!(run(body).1, CallResult::Linked, "{body}");
    }
}

/// C#: a variable of an overload has the type of that overload, and an `untyped` one is no field of
/// that name in another class.
#[test]
fn a_csharp_variable_has_the_type_of_its_own_method() {
    let lib = ("p/Lib.cs", "namespace P;\npublic class One { public void Run() {} }\npublic class Two { public void Run() {} }\npublic class Has { public One item; }\n");
    let from = ("p/Use.cs", "namespace P;\npublic class Use {\n  void Go(One item) { item.Run(); }\n  void Go(Two item) { item.Run(); }\n  void Go(int a) { var item = Far.Away(); item.Run(); }\n  void Go(object a) {\n    { var item = new One(); item.Run(); }\n    { var item = new Two(); item.Run(); }\n  }\n}\n");
    let found = links(&[lib, from], from.0, "Run");
    let one = || (vec!["p/Lib.cs:One::Run".to_string()], CallResult::Linked);
    let two = || (vec!["p/Lib.cs:Two::Run".to_string()], CallResult::Linked);
    assert_eq!(found.len(), 5);
    assert_eq!([&found[0], &found[1], &found[3], &found[4]], [&one(), &two(), &one(), &two()]);
    assert_ne!(found[2].1, CallResult::Linked);
}

/// C#: an extension belongs to the values of its type. A call of that name on a value of another
/// type is one of a library or a guess.
#[test]
fn a_csharp_extension_is_for_the_values_of_its_type() {
    let ext = ("p/Ext.cs", "namespace P;\npublic class Item {}\npublic class Other {}\npublic static class Ext {\n  public static void Fill(this Item item) {}\n  public static bool Has(this IEnumerable<string> all, string one) => true;\n}\n");
    let calls = |body: &str, callee: &str| {
        let text = format!("namespace P;\npublic class Use {{\n  void Go(Item item, Other other, HashSet<int> set) {{\n    {body}\n  }}\n}}\n");
        links(&[ext, ("p/Use.cs", text.as_str())], "p/Use.cs", callee)
    };
    assert_eq!(calls("item.Fill();", "Fill"), [(vec!["p/Ext.cs:Ext::Fill".to_string()], CallResult::Linked)]);
    assert!(calls("other.Fill();", "Fill")[0].0.is_empty());
    // A set can be an `IEnumerable`: only the names say so.
    let has = calls("set.Has(\"a\");", "Has");
    assert_eq!(has, [(vec!["p/Ext.cs:Ext::Has".to_string()], CallResult::Guessed)]);
}

/// JS: a name in a closure or a block says nothing of the calls outside of it.
#[test]
fn a_js_local_holds_only_in_its_block() {
    let lib = ("lib.js", "export function uv() { return 1; }\nexport function make() { return 2; }\nexport function pick() { return 3; }\nexport class One { go() {} }\nexport class Two { go() {} }\n");
    let calls = |body: &str, callee: &str| {
        let text = format!("import {{ uv, make, pick, One, Two }} from './lib.js';\nexport function run(items, uv0) {{\n{body}\n}}\n");
        links(&[lib, ("use.js", text.as_str())], "use.js", callee)
    };
    let to = |name: &str| (vec![format!("lib.js:{name}")], CallResult::Linked);
    let local = || (vec![], CallResult::LocalValue);
    assert_eq!(calls("  uv();\n  items.map(([uv, k]) => uv + k);", "uv"), [to("uv")]);
    assert_eq!(calls("  make();\n  items.map(make => {\n    return make();\n  });", "make"), [to("make"), local()]);
    assert_eq!(calls("  if (items) {\n    const pick = items.choose();\n    pick();\n  }\n  return pick();", "pick"), [local(), to("pick")]);
    assert_eq!(calls("  try {\n    make();\n  } catch (make) {\n    make();\n  }\n  make();", "make"), [to("make"), local(), to("make")]);
    // `var` holds in the whole function, also before its line.
    assert_eq!(calls("  if (items) {\n    var pick = items.choose();\n  }\n  pick();", "pick"), [local()]);
    let two_types = "  items.forEach(i => {\n    const it = new One();\n    it.go();\n  });\n  const it = new Two();\n  it.go();";
    assert_eq!(calls(two_types, "go"), [to("One::go"), to("Two::go")]);
    // An alias of a typed variable.
    assert_eq!(calls("  const first = new One();\n  const now = first;\n  now.go();", "go"), [to("One::go")]);
}

/// JS: `body = {}` says what `body` is after it, until the end of its block. It says nothing of the
/// class that `body` was before.
#[test]
fn an_object_for_a_js_variable_counts_from_its_line() {
    let lib = ("lib.ts", "export class Body { getStream() {} }\n");
    let from = ("use.ts", "import { Body } from './lib';\nexport function reply(body: any) {\n  if (body instanceof Body) {\n    return body.getStream();\n  }\n  if (!body) {\n    body = { getStream: 1 };\n    body.getStream();\n  }\n}\nexport function mocked(on: any) {\n  let mock;\n  if (on) {\n    mock = { getStream: () => 1 };\n  }\n  mock.getStream();\n}\n");
    let results: Vec<_> = links(&[lib, from], from.0, "getStream").into_iter().map(|(_, result)| result).collect();
    assert_ne!(results[0], CallResult::LocalValue);
    assert_eq!(results[1..], [CallResult::LocalValue, CallResult::LocalValue]);
}

/// JS: variables in the closures of a test file belong to these closures, also when two tests have
/// one name.
#[test]
fn the_variables_of_a_js_test_belong_to_it() {
    let lib = ("lib.ts", "export class One { go() {} }\nexport class Two { go() {} }\nexport function make() {}\n");
    let from = ("a.test.ts", "import { One, Two, make } from './lib';
describe('a', () => {
  let svc: One;
  const two = new Two();
  it('works', () => {
    svc.go();
    two.go();
  });
  it('makes', () => {
    const make = () => 1;
    make();
  });
  it('makes', () => {
    make();
  });
});
describe('b', () => {
  const two = new One();
  it('works', () => {
    two.go();
  });
});
");
    let to = |name: &str| (vec![format!("lib.ts:{name}")], CallResult::Linked);
    assert_eq!(links(&[lib, from], from.0, "go"), [to("One::go"), to("Two::go"), to("One::go")]);
    let own = (vec!["a.test.ts:describe:a::it(\"makes\")::make".to_string()], CallResult::Linked);
    assert_eq!(links(&[lib, from], from.0, "make"), [own, to("make")]);
}

/// JS: a function that is declared in a closure hides a variable of that name around it.
#[test]
fn a_js_function_in_a_closure_hides_the_variable_around_it() {
    let from = ("a.js", "(function() {\n  var ret = (function() {\n    function ret(f) { return f; }\n    ret(1);\n    return ret;\n  }());\n  var other = start();\n  other();\n}());\n");
    let ret = links(&[from], from.0, "ret");
    assert!(ret.len() == 2 && ret.iter().all(|link| *link == (vec!["a.js:ret".to_string()], CallResult::Linked)), "{ret:?}");
    assert_eq!(links(&[from], from.0, "other"), [(vec![], CallResult::LocalValue)]);
}

/// JS: the default value of a parameter suggests its type, but another value can come.
#[test]
fn a_js_default_value_is_a_guess() {
    let lib = ("lib.js", "export class One { go() {} }\nexport class Two { go() {} }\n");
    let from = ("use.js", "import { One } from './lib.js';\nexport function run(it = new One(), other) {\n  it.go();\n}\n");
    assert_eq!(links(&[lib, from], from.0, "go"), [(vec!["lib.js:One::go".to_string()], CallResult::Guessed)]);
}

/// Java: the type of a local holds in its block. `try (One it = ..)` says nothing of a field `it`.
#[test]
fn a_java_local_holds_only_in_its_block() {
    let one = ("One.java", "class One implements AutoCloseable {\n  void go() {}\n  public void close() {}\n}\n");
    let two = ("Two.java", "class Two {\n  void go() {}\n}\n");
    let from = ("Use.java", "class Use {
  private Two reader;
  void a(Object o, java.util.List<Two> all) {
    try (One reader = new One()) {
      reader.go();
    }
    reader.go();
    if (o instanceof One it) {
      it.go();
    }
    for (Two it : all) {
      it.go();
    }
    all.forEach(it -> {
      it.go();
    });
  }
  void b(One x) {
    x.go();
  }
  void b(Two x) {
    x.go();
  }
}
");
    let found = links(&[one, two, from], from.0, "go");
    let to = |name: &str| (vec![format!("{name}.java:{name}::go")], CallResult::Linked);
    assert_eq!(found[..4], [to("One"), to("Two"), to("One"), to("Two")]);
    assert_ne!(found[4].1, CallResult::Linked, "nothing says what the lambda gets");
    assert_eq!(found[5..], [to("One"), to("Two")]);
}

/// Kotlin: two locals of one name, two overloads, and a lambda parameter that hides a typed one.
#[test]
fn a_kotlin_local_holds_only_in_its_block() {
    let lib = ("Lib.kt", "class One { fun go() {} }\nclass Two { fun go() {} }\n");
    let from = ("Use.kt", "class Use {
  fun a(on: Boolean) {
    if (on) {
      val x = One()
      x.go()
    } else {
      val x = Two()
      x.go()
    }
  }
  fun b(x: One) {
    x.go()
  }
  fun b(x: Two) {
    x.go()
  }
  fun c(x: One, all: List<Any>) {
    all.forEach { x ->
      x.go()
    }
    x.go()
  }
}
");
    let found = links(&[lib, from], from.0, "go");
    let to = |name: &str| (vec![format!("Lib.kt:{name}::go")], CallResult::Linked);
    assert_eq!(found[..4], [to("One"), to("Two"), to("One"), to("Two")]);
    assert_ne!(found[4].1, CallResult::Linked);
    assert_eq!(found[5], to("One"));
}

/// Rust: a new `let` of a name counts from its line, `if let Some(x) = x` keeps the type, and a
/// closure parameter without a type is not the local around it.
#[test]
fn a_rust_local_holds_only_in_its_block() {
    let lib = ("lib.rs", "pub struct One;\nimpl One {\n    pub fn go(&self) {}\n    pub fn two(&self) -> Two {\n        Two\n    }\n}\npub struct Two;\nimpl Two {\n    pub fn go(&self) {}\n}\n");
    let from = ("use.rs", "use crate::{One, Two};
pub fn a(on: bool) {
    if on {
        let x = One::new();
        x.go();
    } else {
        let x = Two::new();
        x.go();
    }
}
pub fn b(x: One, all: Vec<u8>) {
    x.go();
    let x = x.two();
    x.go();
}
pub fn c(x: Option<One>, y: One, all: Vec<u8>) {
    if let Some(x) = x {
        x.go();
    }
    all.iter().map(|y| {
        y.go();
    });
    y.go();
}
");
    let found = links(&[lib, from], from.0, "go");
    let to = |name: &str| (vec![format!("lib.rs:{name}::go")], CallResult::Linked);
    assert_eq!(found[..5], [to("One"), to("Two"), to("One"), to("Two"), to("One")]);
    assert_ne!(found[5].1, CallResult::Linked);
    assert_eq!(found[6], to("One"));
}

/// Swift: the same, with `let x = x ?? other`, that keeps the type.
#[test]
fn a_swift_local_holds_only_in_its_block() {
    let lib = ("Lib.swift", "class One {\n  func go() {}\n}\nclass Two {\n  func go() {}\n}\n");
    let from = ("Use.swift", "class Use {
  func a(on: Bool) {
    if on {
      let x = One()
      x.go()
    } else {
      let x = Two()
      x.go()
    }
  }
  func b(x: One) {
    x.go()
  }
  func b(x: Two) {
    x.go()
  }
  func c(x: One?, other: One, all: [Any]) {
    let x = x ?? other
    x.go()
    all.forEach { other in
      other.go()
    }
    other.go()
  }
}
");
    let found = links(&[lib, from], from.0, "go");
    let to = |name: &str| (vec![format!("Lib.swift:{name}::go")], CallResult::Linked);
    assert_eq!(found[..5], [to("One"), to("Two"), to("One"), to("Two"), to("One")]);
    assert_ne!(found[5].1, CallResult::Linked);
    assert_eq!(found[6], to("One"));
}

/// Go: the loop variable of a test table, a type switch, every name of a `var`, and values that
/// come through fields, elements and calls.
#[test]
fn a_go_value_has_the_type_of_its_steps() {
    let lib = ("m/lib.go", "package m

type One struct{}

func (o *One) Go() {}

type Two struct{}

func (t *Two) Go() {}

type Base struct{ h *One }

type Case struct {
	Base
	list map[string][]*Two
}

func (c *Case) Next() (cases []*Case, err error) { return nil, nil }
");
    let from = ("m/use.go", "package m

func table() {
	tests := []struct {
		name string
		x    *One
	}{{\"a\", nil}}
	for _, tt := range tests {
		tt.x.Go()
	}
	others := []struct {
		x *Two
	}{{nil}}
	for _, tt := range others {
		tt.x.Go()
	}
}

func steps(v any, c *Case) {
	var a, b Case
	b.h.Go()
	a.list[\"k\"][0].Go()
	all, _ := c.Next()
	for _, one := range all {
		one.h.Go()
	}
	switch x := v.(type) {
	case *One:
		x.Go()
	case *Two:
		x.Go()
	}
	for _, x := range unknown() {
		x.Go()
	}
}
");
    let found = links(&[("go.mod", "module ex\n"), lib, from], from.0, "Go");
    let to = |name: &str| (vec![format!("m/lib.go:{name}::Go")], CallResult::Linked);
    let want = ["One", "Two", "One", "Two", "One", "One", "Two"].map(to);
    assert_eq!(found[..7], want);
    assert_ne!(found[7].1, CallResult::Linked);
}

/// Go: structs of one name with a field of one name. The one of the own package counts.
#[test]
fn a_go_field_is_that_of_the_struct_in_the_package() {
    let hist = ("hist/h.go", "package hist

type One struct{}

func (o *One) Go() {}

type Two struct{}

func (t *Two) Go() {}
");
    let a = ("a/a.go", "package a

import \"ex/hist\"

type Sample struct{ H *hist.One }

type withTime struct {
	Sample
	T int64
}

func run(s Sample, w withTime) {
	s.H.Go()
	w.H.Go()
}
");
    let b = ("b/b.go", "package b

import \"ex/hist\"

type Sample struct{ H *hist.Two }

func run(s Sample) {
	s.H.Go()
}
");
    let files = [("go.mod", "module ex\n"), hist, a, b];
    let to = |name: &str| (vec![format!("hist/h.go:{name}::Go")], CallResult::Linked);
    assert_eq!(links(&files, a.0, "Go"), [to("One"), to("One")]);
    assert_eq!(links(&files, b.0, "Go"), [to("Two")]);
}

/// Sync: a field gets another type, and a loop in a Go file that does not import the package of the
/// field runs over it.
#[test]
fn a_sync_follows_the_steps_to_the_type_of_a_go_local() {
    let types = |of: &str| format!("package a\n\nimport \"ex/b\"\n\ntype Case struct {{\n\tList []*b.{of}\n}}\n");
    let items = "package b\n\ntype One struct{}\n\nfunc (o *One) Go() {}\n\ntype Two struct{}\n\nfunc (t *Two) Go() {}\n";
    let made = "package d\n\nimport \"ex/a\"\n\nfunc Make() *a.Case { return nil }\n";
    let used = "package c\n\nimport \"ex/d\"\n\nfunc run() {\n\tfor _, it := range d.Make().List {\n\t\tit.Go()\n\t}\n}\n";
    let tmp = TempDir::new().unwrap();
    drop(index(tmp.path(), &[("go.mod", "module ex\n"), ("a/a.go", &types("One")), ("b/b.go", items), ("d/d.go", made), ("c/c.go", used)]));
    let found = || links_in(&GraphStore::open(tmp.path()).unwrap(), "c/c.go", "Go").swap_remove(0).0;
    assert_eq!(found(), ["b/b.go:One::Go"]);
    fs::write(tmp.path().join("a/a.go"), types("Two")).unwrap();
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(found(), ["b/b.go:Two::Go"]);
}

/// The class whose `load()` each line of `from` calls. `?`: only guessed, `-`: no link.
fn loaded(files: &[(&str, &str)], from: &str) -> Vec<String> {
    let class = |(targets, result): (Vec<String>, CallResult)| match targets.as_slice() {
        [target] if result == CallResult::Linked => target.split([':']).nth(1).unwrap().to_string(),
        [] => "-".to_string(),
        _ => "?".to_string(),
    };
    links(files, from, "load").into_iter().map(class).collect()
}

const PY_STORES: &str = "class Store:\n    def load(self): ...\nclass Other:\n    def load(self): ...\nclass App:\n    store: Store\n    def first(self) -> Store: ...\ndef make() -> App: ...\n";

#[test]
fn a_python_member_has_the_type_that_each_step_to_it_gives() {
    let run = |fields: &str, line: &str| {
        let used = format!(
            "import unittest\nfrom typing import Any, Final\nfrom stores import App, Other, Store, make\nclass Box:\n    def __init__(self, app: App, given):\n        {fields}\n    def run(self, store: Other, box: \"Box\", x: Any):\n        {line}\n"
        );
        loaded(&[("use.py", &used), ("stores.py", PY_STORES)], "use.py").remove(0)
    };
    let app = "self.app = app";
    for (line, class) in [
        // The parameter `store` is another value than the member `store`.
        ("self.app.store.load()", "Store"),
        ("store.load()", "Other"),
        ("self.app.first().load()", "Store"),
        ("make().store.load()", "Store"),
        ("make().first().load()", "Store"),
        ("box.app.store.load()", "Store"),
        ("unittest.TextTestRunner(1).load()", "-"),
        ("x.load()", "?"),
    ] {
        assert_eq!(run(app, line), class, "{line}");
    }
    // `Final` and `Any` say nothing of the type.
    assert_eq!(run("self.app: Final = Store()", "self.app.load()"), "Store");
    assert_eq!(run("self.app: Final = given", "self.app.load()"), "?");
    assert_eq!(run("self.app: Any = given", "self.app.load()"), "?");
}

#[test]
fn a_python_name_for_a_class_makes_one_of_it() {
    let used = "from stores import Store\ndef run():\n    Alias = Store\n    Small = Store[int]\n    Small().load()\n";
    assert_eq!(loaded(&[("use.py", used), ("stores.py", PY_STORES)], "use.py"), ["Store"]);
}

#[test]
fn a_js_member_has_the_type_that_each_step_to_it_gives() {
    let stores = "export class Store { load() {} }\nexport class Other { load() {} }\nexport class App {\n  store: Store = new Store();\n  first(): Store { return this.store }\n}\nexport function make(): App { return new App(); }\n";
    let run = |line: &str| {
        let used = format!("import {{ App, Other, Store, make }} from './stores';\nexport class Box {{\n  app: App;\n  run(store: Other) {{\n    {line}\n  }}\n}}\n");
        loaded(&[("use.ts", &used), ("stores.ts", stores)], "use.ts").remove(0)
    };
    for (line, class) in [
        ("this.app.store.load();", "Store"),
        ("store.load();", "Other"),
        ("this.app.first().load();", "Store"),
        ("make().store.load();", "Store"),
        ("new App().store.load();", "Store"),
    ] {
        assert_eq!(run(line), class, "{line}");
    }
}

const RUST_STORES: &str = "pub struct Store;\nimpl Store { pub fn load(&self) {} }\npub struct Other;\nimpl Other { pub fn load(&self) {} }\npub struct App { pub store: Store, pub cell: RefCell<Option<Store>>, pub list: Vec<Store>, pub by: HashMap<String, Store>, pub pair: (Other, Store) }\nimpl App {\n    pub fn new() -> Self { todo!() }\n    pub fn first(&self) -> CargoResult<&Store> { todo!() }\n    pub fn both(&self) -> (Other, Store) { todo!() }\n    pub fn all(&self) -> impl Iterator<Item = &Store> + '_ { self.list.iter() }\n    pub fn walk(&self) -> Walk { Walk }\n}\npub struct Walk;\nimpl Iterator for Walk {\n    type Item = Store;\n    fn next(&mut self) -> Option<Store> { None }\n}\npub fn make() -> App { App::new() }\n";

fn rust_loaded(line: &str) -> Vec<String> {
    let used = format!("mod stores;\nuse stores::{{make, App, Other, Store}};\npub struct Held {{ pub app: App }}\nimpl Held {{\n    pub fn run(&self, store: Other, app: Option<&App>) {{\n        {line}\n    }}\n}}\n");
    loaded(&[("src/lib.rs", &used), ("src/stores.rs", RUST_STORES)], "src/lib.rs")
}

#[test]
fn a_rust_member_has_the_type_that_each_step_to_it_gives() {
    for (line, class) in [
        ("self.app.store.load();", "Store"),
        ("store.load();", "Other"),
        ("make().store.load();", "Store"),
        ("App::new().store.load();", "Store"),
        ("assert!(self.app.store.load());", "Store"),
        ("self.app.first()?.load();", "Store"),
        ("app.unwrap().store.load();", "Store"),
        // What a cell, a list, a map and a tuple hold.
        ("self.app.cell.borrow().as_ref().unwrap().load();", "Store"),
        ("self.app.list[0].load();", "Store"),
        ("self.app.list.first().unwrap().load();", "Store"),
        ("self.app.by.get(\"a\").unwrap().load();", "Store"),
        ("self.app.pair.1.load();", "Store"),
        ("self.app.both().0.load();", "Other"),
        // The list itself has no such method.
        ("self.app.list.load();", "-"),
    ] {
        assert_eq!(rust_loaded(line), [class], "{line}");
    }
}

#[test]
fn a_rust_local_has_the_type_of_its_value() {
    for (line, class) in [
        ("let store = &self.app.store;\nstore.load();", "Store"),
        ("let store = make().store.clone();\nstore.load();", "Store"),
        ("let (_, store) = self.app.both();\nstore.load();", "Store"),
        ("let store = if ready() { self.app.first()? } else { return };\nstore.load();", "Store"),
        ("if let Some(app) = app { app.store.load(); }", "Store"),
        ("match self.app.first() { Ok(store) => store.load(), Err(_) => {} }", "Store"),
        ("let (.., store) = self.app.both();\nstore.load();", "?"),
        ("for store in &self.app.list { store.load(); }", "Store"),
        ("for (_, store) in self.app.by.iter() { store.load(); }", "Store"),
        ("for store in self.app.all() { store.load(); }", "Store"),
        ("for store in self.app.walk() { store.load(); }", "Store"),
        ("self.app.list.iter().for_each(|store| store.load());", "Store"),
        ("self.app.walk().filter(|store| store.load()).count();", "Store"),
    ] {
        assert_eq!(rust_loaded(line), [class], "{line}");
    }
    // After the closure the name is the parameter again.
    assert_eq!(rust_loaded("self.app.list.iter().map(|store| store.load()).count();\n        store.load();"), ["Store", "Other"]);
    // Nothing says what `other::get()` gives, and a field of that name is no evidence.
    assert_eq!(rust_loaded("let gone = other::get(); gone.load();"), ["?"]);
}

/// Functions without a declared type: what they give is what they return.
const JS_STORES: &str = "export class Store {\n  constructor() { this.next = null }\n  load() {}\n  copy(other) { return this }\n  clone() { return new this.constructor().copy(this) }\n}\nexport class Shop extends Store { sell() {} }\nexport class Other { load() {} }\nexport class App {\n  constructor() { this.store = new Store(); this.other = new Other() }\n  first() { return this.store }\n  maybe(is) { if (is) return this.store; return null }\n  either(is) { if (is) return this.store; return this.other }\n  inside(list) { list.map(function (it) { return it }); return this.store }\n  later() { return new Promise(done => done(new Store())) }\n}\nexport function make() { return new App() }\nexport const makeOne = () => new App()\n";

fn js_loaded(line: &str) -> Vec<String> {
    let used = format!("import {{ App, Other, Shop, Store, make, makeOne }} from './stores.js'\nexport async function run(given) {{\n  {line}\n}}\n");
    loaded(&[("use.js", &used), ("stores.js", JS_STORES)], "use.js")
}

#[test]
fn a_js_value_has_the_type_that_a_function_returns() {
    for (line, class) in [
        ("make().first().load()", "Store"),
        ("makeOne().first().load()", "Store"),
        ("const app = make()\n  app.first().load()", "Store"),
        ("const store = make().first()\n  store.load()", "Store"),
        ("new App().maybe(1).load()", "Store"),
        ("new App().inside([]).load()", "Store"),
        ("new Store().clone().copy(1).load()", "Store"),
        // Two types, and a value that comes later: not known.
        ("new App().either(1).load()", "?"),
        ("const it = await new App().later()\n  it.load()", "?"),
        ("const store = given.first(1, 2)\n  given.load()", "?"),
    ] {
        assert_eq!(js_loaded(line), [class], "{line}");
    }
    // `this` is what the function is called on.
    let used = "import { Shop } from './stores.js'\nexport function run(copy) {\n  copy = new Shop().clone()\n  copy.sell()\n  new Shop().clone().sell()\n}\n";
    let to = links(&[("use.js", used), ("stores.js", JS_STORES), ("other.js", "export class Far { sell() {} }\n")], "use.js", "sell");
    assert_eq!(to[1], (vec!["stores.js:Shop::sell".to_string()], CallResult::Linked));
}

#[test]
fn a_ts_call_gives_the_type_that_it_names() {
    let app = "export interface Type<T> { new (...args: any[]): T }\nexport class Base { load() {} }\nexport class Store { load() {} }\nexport class Module {}\nexport class App {\n  get<TIn = any, TOut = TIn>(token: Type<TIn> | string): TOut { return null }\n  static create<T extends Base>(module: any): Promise<T> { return null }\n}\n";
    let run = |line: &str| {
        let used = format!("import {{ App, Base, Module, Store }} from './app';\nexport async function run(app: App) {{\n  {line}\n}}\n");
        loaded(&[("use.ts", &used), ("app.ts", app)], "use.ts").remove(0)
    };
    for (line, class) in [
        ("app.get(Store).load();", "Store"),
        ("app.get<Store>('store').load();", "Store"),
        ("const store = app.get(Store);\n  store.load();", "Store"),
        ("const store = app.get<Store>('store');\n  store.load();", "Store"),
        // The module that is given says nothing of the type.
        ("const made = await App.create(Module);\n  made.load();", "Base"),
        ("const made = await App.create<Store>(Module);\n  made.load();", "Store"),
        ("const store = app.get('store');\n  store.load();", "?"),
    ] {
        assert_eq!(run(line), class, "{line}");
    }
}

#[test]
fn an_element_of_a_js_list_is_no_list() {
    let store = "export class Store { load() {} }\n";
    let used = "import { Store } from './store.js'\nexport class App {\n  constructor() { this.stores = new Array(3) }\n  run() {\n    const stores = this.stores\n    stores[0].load()\n    this.stores[1].load()\n    stores.load()\n    const first = stores[0]\n    first.load()\n  }\n}\n";
    let results: Vec<_> = links(&[("use.js", used), ("store.js", store)], "use.js", "load").into_iter().map(|(_, result)| result).collect();
    assert_ne!(results[0], CallResult::Outside);
    assert_ne!(results[1], CallResult::Outside);
    assert_eq!(results[2], CallResult::Outside);
    assert_ne!(results[3], CallResult::Outside);
    let typed = "import { Other, Store } from './store';\nexport class App {\n  stores: Store[] = [];\n  run() {\n    const stores = this.stores;\n    stores[0].load();\n    const first = this.stores[0];\n    first.load();\n  }\n}\n";
    let store = "export class Store { load() {} }\nexport class Other { load() {} }\n";
    assert_eq!(loaded(&[("use.ts", typed), ("store.ts", store)], "use.ts"), ["Store", "Store"]);
}

#[test]
fn a_python_value_has_the_type_that_a_function_returns() {
    let stores = "class Store:\n    def load(self): ...\n    def copy(self):\n        obj = Empty()\n        obj.__class__ = self.__class__\n        return obj\nclass Empty:\n    pass\nclass Shop(Store):\n    def sell(self): ...\nclass Other:\n    def load(self): ...\nclass App:\n    def __init__(self):\n        self.store = Store()\n        self.other = Other()\n    def first(self):\n        return self.store\n    @property\n    def prop(self):\n        return self.store\n    @classmethod\n    def new(cls):\n        return cls()\n    def either(self, x):\n        if x:\n            return self.store\n        return self.other\ndef make():\n    app = App()\n    return app\ndef unknown(x):\n    return x.store\n";
    let run = |line: &str| {
        let used = format!("import stores\nfrom stores import App, Other, Shop, Store, make, unknown\ndef run(given):\n    {line}\n");
        loaded(&[("use.py", &used), ("stores.py", stores)], "use.py").remove(0)
    };
    for (line, class) in [
        ("make().first().load()", "Store"),
        ("make().prop.load()", "Store"),
        ("app = make()\n    app.store.load()", "Store"),
        ("store = make().first()\n    store.load()", "Store"),
        ("store = App.new().first()\n    store.load()", "Store"),
        ("store = stores.make().first()\n    store.load()", "Store"),
        ("Shop().copy().load()", "Store"),
        ("it = App().either(1)\n    it.load()", "?"),
        ("it = unknown(given)\n    it.load()", "?"),
    ] {
        assert_eq!(run(line), class, "{line}");
    }
}

#[test]
fn a_python_function_that_an_if_replaces_is_still_used() {
    let text = "class Xml:\n    def add(self, name): ...\ndef load(config):\n    pass\ndef outer(xml: Xml, on):\n    def record(name): ...\n    if on:\n        record = xml.add\n    record(1)\n";
    assert_eq!(link(&[("a.py", text)], "a.py", "record"), ["a.py:outer::record"]);
}

#[test]
fn an_inner_java_class_sees_the_fields_around_it() {
    let stores = "package a;\npublic class Stores {\n  static class Store { void load() {} }\n  static class Other { void load() {} }\n}\n";
    let used = "package a;\nimport a.Stores.*;\nclass Use {\n  final Store store = null;\n  Store first() { return null; }\n  class Inner {\n    void run() { store.load(); first().load(); }\n  }\n  class Own {\n    final Other store = null;\n    void run() { store.load(); }\n  }\n}\n";
    let other = "package b;\nclass Far {\n  a.Stores.Other store;\n  a.Stores.Other first() { return null; }\n}\n";
    let files = [("a/Use.java", used), ("a/Stores.java", stores), ("b/Far.java", other)];
    assert_eq!(links(&files, "a/Use.java", "load").into_iter().map(|(to, _)| to).collect::<Vec<_>>()[2], ["a/Stores.java:Stores::Other::load"]);
    let inner = &links(&files, "a/Use.java", "load")[0];
    assert_eq!(*inner, (vec!["a/Stores.java:Stores::Store::load".to_string()], CallResult::Linked));
}

#[test]
fn a_type_of_another_crate_has_no_member_of_the_repo() {
    let used = "mod report;\nmod target;\nuse report::Snippet;\nuse syntax::Parser;\nuse target::Target;\npub fn run(target: &Target) {\n    Snippet::source(1).load();\n    Parser::new().load();\n    Parser::new().quiet(true).load();\n    target.load();\n}\n";
    let files = [
        ("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[dependencies]\nsyntax = \"1\"\nsnippets = \"1\"\n"),
        ("src/lib.rs", used),
        ("src/report.rs", "pub use snippets::Snippet;\n"),
        ("src/target.rs", "pub struct Target;\nimpl Target {\n    pub fn load(&self) {}\n}\n"),
    ];
    let to: Vec<_> = links(&files, "src/lib.rs", "load").into_iter().map(|(to, _)| to.len()).collect();
    assert_eq!(to, [0, 0, 0, 1]);
}

/// Sync: a function that another one returns gives another type now.
#[test]
fn a_sync_follows_what_a_function_returns() {
    let copy = |class: &str| format!("import {{ Other }} from './other.js'\nexport class Store {{\n  copy() {{ return new {class}() }}\n  clone() {{ return this.copy() }}\n  load() {{}}\n}}\n");
    let other = "export class Other { load() {} }\n";
    let app = "import { Store } from './store.js'\nexport class App {\n  constructor() { this.store = new Store() }\n  first() { return this.store.clone() }\n}\n";
    let used = "import { App } from './app.js'\nexport function run() {\n  const store = new App().first()\n  store.load()\n}\n";
    let tmp = TempDir::new().unwrap();
    drop(index(tmp.path(), &[("app.js", app), ("other.js", other), ("store.js", &copy("Store")), ("use.js", used)]));
    let found = || links_in(&GraphStore::open(tmp.path()).unwrap(), "use.js", "load").swap_remove(0).0;
    assert_eq!(found(), ["store.js:Store::load"]);
    fs::write(tmp.path().join("store.js"), copy("Other")).unwrap();
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(found(), ["other.js:Other::load"]);
}

/// Sync: an iterator gives another type now.
#[test]
fn a_sync_follows_the_items_of_a_rust_iterator() {
    let walk = |item: &str| format!("use crate::stores::{{Other, Store}};\npub struct Walk;\nimpl Iterator for Walk {{\n    type Item = {item};\n    fn next(&mut self) -> Option<Self::Item> {{ None }}\n}}\n");
    let stores = "pub struct Store;\nimpl Store { pub fn load(&self) {} }\npub struct Other;\nimpl Other { pub fn load(&self) {} }\n";
    let used = "mod stores;\nmod walk;\nuse walk::Walk;\npub fn run(walk: Walk) {\n    for store in walk {\n        store.load();\n    }\n}\n";
    let tmp = TempDir::new().unwrap();
    drop(index(tmp.path(), &[("src/lib.rs", used), ("src/stores.rs", stores), ("src/walk.rs", &walk("Store"))]));
    let found = || links_in(&GraphStore::open(tmp.path()).unwrap(), "src/lib.rs", "load").swap_remove(0).0;
    assert_eq!(found(), ["src/stores.rs:Store::load"]);
    fs::write(tmp.path().join("src/walk.rs"), walk("Other")).unwrap();
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(found(), ["src/stores.rs:Other::load"]);
}

#[test]
fn a_call_on_self_reaches_a_member_of_the_classes_below() {
    let base = "import asyncio\nclass Conn(asyncio.Protocol):\n    def made(self):\n        self.on_open()\n    def done(self):\n        self.close()\n    def on_done(self): ...\n";
    let below = "from base import Conn\nclass Events:\n    def on_open(self): ...\nclass Peer(Events, Conn):\n    pass\nclass Node(Conn):\n    def on_open(self): ...\nclass Other:\n    def on_open(self): ...\n    def close(self): ...\n";
    let files = [("base.py", base), ("below.py", below)];
    let (mut to, result) = links(&files, "base.py", "on_open").remove(0);
    to.sort();
    assert_eq!((to, result), (vec!["below.py:Events::on_open".to_string(), "below.py:Node::on_open".to_string()], CallResult::Guessed));
    // No class below has it: it is a member of the library base.
    assert_eq!(links(&files, "base.py", "close"), [(vec![], CallResult::LibraryMember)]);
    let php = "<?php\ntrait Counts {\n    public function total() { return $this->rows(); }\n}\nclass Table {\n    use Counts;\n    public function rows() { return 1; }\n}\nclass Far {\n    public function rows() { return 2; }\n}\n";
    assert_eq!(link(&[("a.php", php)], "a.php", "rows"), ["a.php:Table::rows"]);
}

const RUST_UNIT: &str = "use std::ops::Deref;\nuse crate::target::Target;\npub struct Inner { pub target: Target }\nimpl Inner {\n    pub fn load(&self) {}\n    pub fn own(&self) {}\n}\npub struct Unit { inner: Inner }\nimpl Deref for Unit {\n    type Target = Inner;\n    fn deref(&self) -> &Inner { &self.inner }\n}\nimpl Unit {\n    pub fn all(&self) { self.load(); }\n    pub fn own(&self) {}\n}\n";
const RUST_TARGET: &str = "pub struct Target;\nimpl Target { pub fn load(&self) {} }\npub struct Far;\nimpl Far { pub fn load(&self) {} }\n";

#[test]
fn a_rust_value_has_the_members_of_what_it_points_to() {
    let used = "mod target;\nmod unit;\nuse unit::Unit;\npub fn run(unit: &Unit) {\n    unit.load();\n    unit.target.load();\n    unit.own();\n}\n";
    let files = [("src/lib.rs", used), ("src/unit.rs", RUST_UNIT), ("src/target.rs", RUST_TARGET)];
    let to = |file: &str, name: &str| links(&files, file, name).into_iter().flat_map(|(to, _)| to).collect::<Vec<_>>();
    assert_eq!(to("src/lib.rs", "load"), ["src/unit.rs:Inner::load", "src/target.rs:Target::load"]);
    assert_eq!(to("src/unit.rs", "load"), ["src/unit.rs:Inner::load"]);
    assert_eq!(to("src/lib.rs", "own"), ["src/unit.rs:Unit::own"]);
}

/// Sync: a value points to another type now.
#[test]
fn a_sync_follows_what_a_rust_value_points_to() {
    let used = "mod target;\nmod unit;\nuse unit::Unit;\npub fn run(unit: &Unit) {\n    unit.load();\n}\n";
    let tmp = TempDir::new().unwrap();
    drop(index(tmp.path(), &[("src/lib.rs", used), ("src/unit.rs", RUST_UNIT), ("src/target.rs", RUST_TARGET)]));
    let found = || links_in(&GraphStore::open(tmp.path()).unwrap(), "src/lib.rs", "load").swap_remove(0).0;
    assert_eq!(found(), ["src/unit.rs:Inner::load"]);
    fs::write(tmp.path().join("src/unit.rs"), RUST_UNIT.replace("type Target = Inner;", "type Target = Target;")).unwrap();
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(found(), ["src/target.rs:Target::load"]);
}

/// Sync: a new class below has the member that the class calls on itself.
#[test]
fn a_sync_sees_a_new_class_below_with_the_member() {
    let base = "class Conn:\n    def made(self):\n        self.on_open()\n";
    let below = "from base import Conn\nclass Peer(Conn):\n    pass\n";
    let tmp = TempDir::new().unwrap();
    drop(index(tmp.path(), &[("base.py", base), ("below.py", below), ("events.py", "class Events:\n    def on_open(self): ...\n")]));
    let found = || links_in(&GraphStore::open(tmp.path()).unwrap(), "base.py", "on_open").swap_remove(0).0;
    assert_eq!(found(), Vec::<String>::new());
    let with_events = "from base import Conn\nfrom events import Events\nclass Peer(Events, Conn):\n    pass\n";
    fs::write(tmp.path().join("below.py"), with_events).unwrap();
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(found(), ["events.py:Events::on_open"]);
    fs::write(tmp.path().join("below.py"), below).unwrap();
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(found(), Vec::<String>::new());
}

/// `mod values;` without its file (another build makes it) is no other crate.
#[test]
fn a_rust_module_without_a_file_is_no_other_crate() {
    let values = "pub struct Values;\nimpl Values {\n    pub fn new(n: u8) -> Values { Values }\n    pub fn line(self) -> Values { self }\n}\n";
    let files = [
        ("src/lib.rs", "mod used;\nmod values;\n"),
        ("src/used.rs", "use crate::{values::{self}};\npub fn run() {\n    values::Values::new(1).line();\n}\n"),
        ("src/gen/moved.rs", values),
    ];
    assert_eq!(link(&files, "src/used.rs", "line"), ["src/gen/moved.rs:Values::line"]);
}

#[test]
fn a_cpp_scope_is_the_class_and_not_a_field_of_that_name() {
    let os = "namespace fmt {\nclass file {\n public:\n  static file dup(int fd);\n  int read(int n);\n};\n}\n";
    let used = "#include \"os.h\"\nstruct Other { int dup(int fd) { return fd; } };\nstruct Part { Other file; };\nusing fmt::file;\nint run(int fd, Part part) {\n  file copy = file::dup(fd);\n  part.file.dup(fd);\n  return copy.read(1);\n}\n";
    let files = [("os.h", os), ("os.cc", "#include \"os.h\"\nnamespace fmt {\nfile file::dup(int fd) { return file(); }\nint file::read(int n) { return n; }\n}\n"), ("use.cc", used)];
    let to: Vec<_> = links(&files, "use.cc", "dup").into_iter().flat_map(|(to, _)| to).collect();
    assert_eq!(to, ["os.cc:fmt::file::dup", "use.cc:Other::dup"]);
}

#[test]
fn a_cpp_library_call_gives_the_type_that_it_names() {
    let edits = "class AddressEdit {\n public:\n  void setText(int text) {}\n};\nclass AmountEdit {\n public:\n  void setText(int text) {}\n};\n";
    let used = "#include \"edits.h\"\n#include <QDialog>\nvoid run(QDialog* dialog) {\n  dialog->findChild<AddressEdit*>(\"address\")->setText(1);\n  auto* amount = dialog->findChild<AmountEdit*>(\"amount\");\n  amount->setText(2);\n  dialog->findChild<QLineEdit*>(\"label\")->setText(4);\n}\n";
    let to: Vec<_> = links(&[("edits.h", edits), ("use.cpp", used)], "use.cpp", "setText").into_iter().map(|(to, _)| to.join(" ")).collect();
    assert_eq!(to, ["edits.h:AddressEdit::setText", "edits.h:AmountEdit::setText", ""]);
}

#[test]
fn a_java_argument_has_the_type_of_the_method_that_gives_it() {
    let times = "package a;\nimport java.time.Instant;\nclass Times {\n  static long to(java.util.Date date) { return 1; }\n  static long to(Instant time) { return 2; }\n  static long to(String text) { return 3; }\n  static long to(long millis) { return 4; }\n  static Instant at(long n) { return null; }\n  static String text(int n) { return null; }\n  static byte[] text(long n) { return null; }\n}\n";
    let used = "package a;\nimport java.time.Instant;\nclass Use {\n  Instant now() { return null; }\n  void run() {\n    Times.to(Times.at(1).toEpochMilli());\n    Times.to(Times.at(1));\n    Times.to(now());\n    Times.to(Times.text(1));\n  }\n}\n";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("a/Times.java", times), ("a/Use.java", used)]);
    let at = |line: usize| {
        let lines = store.all_symbols().unwrap().into_iter().map(|s| (s.id, s.start_line)).collect::<std::collections::HashMap<_, _>>();
        let edges = store.all_edges().unwrap();
        let to = edges.iter().filter(|e| e.line == Some(line) && e.kind == ripgraph::model::EdgeKind::Calls);
        let mut to: Vec<usize> = to.filter_map(|e| lines.get(&e.dst_symbol_id?).copied()).collect();
        to.sort_unstable();
        to
    };
    // `to(long)` and `at`, `to(Instant)` and `at`, `to(Instant)` and `now`.
    assert_eq!(at(6), [7, 8]);
    assert_eq!(at(7), [5, 8]);
    assert!(at(8).contains(&5), "{:?}", at(8));
    // `text` gives a `String` or a `byte[]`: not known.
    assert!(!at(9).contains(&6), "{:?}", at(9));
}

/// C++: a function of the file is not the only overload of its name. One in the header, or in the
/// source file of that header, takes as many arguments and may be the one called.
#[test]
fn a_cpp_overload_of_the_file_is_not_the_only_one() {
    let header = "#include <string>\nstd::string HexStr(Bytes s);\ninline std::string HexStr(Chars s) { return HexStr(ToBytes(s)); }\ninline char ToUpper(char c) { return c; }\nstd::string ToUpper(View str);\n";
    let source = "#include \"hex.h\"\nstd::string HexStr(Bytes s) { return {}; }\nstd::string ToUpper(View str) {\n  std::string r;\n  for (auto ch : str) r += ToUpper(ch);\n  return r;\n}\nstd::string Capitalize(std::string str) {\n  str[0] = ToUpper(str.front());\n  return str;\n}\n";
    // `hex.h` has its source file beside it: another `hex.cpp` defines nothing of it.
    let elsewhere = "#include \"../hex.h\"\nstd::string HexStr(int s) { return {}; }\nstd::string ToUpper(int s) { return {}; }\n";
    let helper = "#include \"hex.h\"\nstatic std::string HexStr(Hash s) { return {}; }\nvoid Show(Hash h) {\n  HexStr(h);\n}\n";
    let alone = "static std::string HexStr(Hash s) { return {}; }\nvoid Show(Hash h) {\n  HexStr(h);\n}\n";
    let files = [("hex.h", header), ("hex.cpp", source), ("old/hex.cpp", elsewhere), ("helper.cpp", helper), ("alone.cpp", alone)];
    let of = |from: &str, callee: &str| {
        let mut calls = links(&files, from, callee);
        calls.iter_mut().for_each(|(to, _)| to.sort());
        calls
    };
    let both = |name: &str| (vec![format!("hex.cpp:{name}"), format!("hex.h:{name}")], CallResult::Linked);
    // Each run of the one in the header makes this call, so that is the other one.
    assert_eq!(of("hex.h", "HexStr"), [(vec!["hex.cpp:HexStr".to_owned()], CallResult::Linked)]);
    assert_eq!(of("hex.cpp", "ToUpper"), [both("ToUpper"), both("ToUpper")]);
    // A `static` helper is likely the one meant, and the others know that they may be.
    assert_eq!(of("helper.cpp", "HexStr"), [(vec!["helper.cpp:HexStr".to_owned()], CallResult::Capped)]);
    assert_eq!(of("alone.cpp", "HexStr"), [(vec!["alone.cpp:HexStr".to_owned()], CallResult::Linked)]);
}

/// C++: `Box a(1);`, `Box b{x, 2};` and `Box{1, x}` call the constructor. So does `Box c(x);` where
/// `x` is a variable; without one it declares a function.
#[test]
fn a_cpp_object_is_made_without_new() {
    let header = "class Box {\n public:\n  Box(int a);\n  Box(int a, int b);\n};\nstruct Plain { int a; int b; };\nenum class Kind { One, Two };\nint count(int n);\n";
    let source = "#include \"box.h\"\nBox::Box(int a) {}\nBox::Box(int a, int b) {}\nint count(int n) { return n; }\n";
    let used = "#include \"box.h\"\nusing Crate = Box;\nBox make(Plain);\nvoid run(const int& x, int* z) {\n  Box a(1);\n  Box b{x, 2};\n  Box c(x);\n  Box d();\n  Box e(int);\n  Box f(Plain);\n  Box g = Box(1);\n  Box h(1), i{x, 2};\n  auto j = Box{1, x};\n  Box k(count(x));\n  Plain l{1, 2};\n  Crate m(1, 2);\n  Kind n{Kind::One};\n  for (int o = 0; o < 3; o++) {\n    Box p(o);\n  }\n  Box q(late);\n  int late = 1;\n}\n";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("box.h", header), ("box.cpp", source), ("use.cpp", used)]);
    let symbols = store.all_symbols().unwrap();
    let lines = symbols.iter().map(|s| (s.id, (s.qualified_name.clone(), s.start_line))).collect::<std::collections::HashMap<_, _>>();
    let edges = store.all_edges().unwrap();
    let at = |line: usize| {
        let to = edges.iter().filter(|e| e.line == Some(line) && e.kind == ripgraph::model::EdgeKind::Calls);
        let mut to: Vec<_> = to.filter_map(|e| lines.get(&e.dst_symbol_id?)).map(|(name, line)| format!("{name}:{line}")).collect();
        to.sort();
        to.join(" ")
    };
    let (one, two) = ("Box:1 Box::Box:2", "Box:1 Box::Box:3");
    for (line, made) in [(5, one), (6, two), (7, one), (11, one), (13, two), (16, two), (19, one)] {
        assert_eq!(at(line), made, "line {line}");
    }
    assert_eq!(at(12), "Box:1 Box::Box:2 Box::Box:3");
    assert_eq!(at(14), "Box:1 Box::Box:2 count:4");
    assert_eq!(at(15), "Plain:6");
    assert_eq!(at(17), "Kind:7");
    // Functions, and a name that is no variable yet.
    for line in [3, 8, 9, 10, 21] {
        assert_eq!(at(line), "", "line {line}");
    }
}

/// A class with many constructors that fit: none is linked, and each knows of the call.
#[test]
fn a_cpp_class_with_many_constructors_keeps_the_call_open() {
    let made: String = ('A'..='G').map(|ty| format!("  Any({ty} value) {{}}\n")).collect();
    let header = format!("class Any {{\n public:\n{made}}};\n");
    let calls = links(&[("any.h", &header), ("use.cpp", "#include \"any.h\"\nvoid run(int x) {\n  Any a(x);\n}\n")], "use.cpp", "Any");
    assert_eq!(calls, [(vec!["any.h:Any".to_owned()], CallResult::Capped)]);
}

/// C++: `a + b`, `a[i]`, `os << a`, `!a` and `a(b)` call the operator of the class of a variable.
#[test]
fn a_cpp_operator_on_an_object_is_a_call() {
    let header = "#include <ostream>\nclass Fee {\n public:\n  Fee& operator+=(const Fee& o);\n  int operator[](int i) const;\n  bool operator()(const Fee& a, const Fee& b) const;\n  Fee operator-() const;\n  Fee& operator++();\n  Fee operator++(int);\n  Fee& operator=(const Fee& o);\n};\nFee operator+(const Fee& a, const Fee& b);\nFee operator+(const Other& a, const Other& b);\nstd::ostream& operator <<(std::ostream& os, const Fee& f);\nstruct Big : Fee {};\n";
    let source = "#include \"fee.h\"\nFee& Fee::operator+=(const Fee& o) { return *this; }\nint Fee::operator[](int i) const { return 1; }\nbool Fee::operator()(const Fee& a, const Fee& b) const { return true; }\nFee Fee::operator-() const { return *this; }\nFee& Fee::operator++() { return *this; }\nFee Fee::operator++(int) { return *this; }\nFee& Fee::operator=(const Fee& o) { return *this; }\nbool operator==(const Fee& a, const Fee& b) { return true; }\nFee operator+(const Fee& a, const Fee& b) { return a; }\nFee operator+(const Other& a, const Other& b) { return {}; }\nstd::ostream& operator<<(std::ostream& os, const Fee& f) { return os; }\n";
    let used = "#include \"fee.h\"\nvoid run(const Fee& a, Fee b, Fee* p, Fee** pp, int i, std::ostream& os, Big big) {\n  a + b;\n  b += a;\n  a[1];\n  a(b, *p);\n  -a;\n  ++b;\n  b++;\n  b = a;\n  a != b;\n  os << \"x\" << a << i;\n  *p + a;\n  big += a;\n  i + 1;\n  p + 1;\n  p[1];\n  p == &b;\n  *pp = nullptr;\n  big = {};\n  a && b;\n}\n";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("fee.h", header), ("fee.cpp", source), ("use.cpp", used)]);
    let symbols = store.all_symbols().unwrap();
    let names = symbols.iter().map(|s| (s.id, format!("{}:{}", s.qualified_name, s.start_line))).collect::<std::collections::HashMap<_, _>>();
    let used_in = store.all_files().unwrap().into_iter().find(|f| f.path == "use.cpp").unwrap().id;
    let edges = store.all_edges().unwrap();
    let calls = edges.iter().filter(|e| e.src_file_id == used_in && e.kind == ripgraph::model::EdgeKind::Calls);
    let mut at: Vec<(usize, &str)> = calls.filter_map(|e| Some((e.line?, names.get(&e.dst_symbol_id?)?.as_str()))).collect();
    at.sort();
    let expected = [
        (3, "operator+:10"),
        (4, "Fee::operator+=:2"),
        (5, "Fee::operator[]:3"),
        (6, "Fee::operator():4"),
        (7, "Fee::operator-:5"),
        (8, "Fee::operator++:6"),
        (9, "Fee::operator++:7"),
        (10, "Fee::operator=:8"),
        (11, "operator==:9"),
        (12, "operator<<:12"),
        (13, "operator+:10"),
        (14, "Fee::operator+=:2"),
    ];
    assert_eq!(at, expected);
}

/// Python: `forms.Select()` makes the class that the package `forms` has from another file.
#[test]
fn a_python_class_that_a_package_exports_gives_its_type() {
    let files = [
        ("lib/__init__.py", ""),
        ("lib/forms/__init__.py", "from lib.forms.widgets import *\nfrom lib.forms.boxes import Crate as Case, make_crate\n"),
        ("lib/forms/widgets.py", "class Widget:\n    def render(self): pass\n\nclass Select(Widget):\n    pass\n"),
        ("lib/forms/boxes.py", "class Crate:\n    def render(self): pass\n\ndef make_crate() -> Crate:\n    return Crate()\n"),
        ("lib/other.py", "class Page:\n    def render(self): pass\n"),
        ("use.py", "import lib.forms\nfrom lib import forms\n\ndef run():\n    forms.Select(1).render()\n    forms.Case().render()\n    forms.make_crate().render()\n    lib.forms.Select(1).render()\n    forms.Unknown().render()\n"),
    ];
    let found = links(&files, "use.py", "render").into_iter().map(|(to, _)| to).collect::<Vec<_>>();
    let (widget, of_crate) = (vec!["lib/forms/widgets.py:Widget::render".to_owned()], vec!["lib/forms/boxes.py:Crate::render".to_owned()]);
    assert_eq!(found, [widget.clone(), of_crate.clone(), of_crate, widget, vec![]]);
}

/// Go: `Open()` is the function of the own package, `store.Open()` the one of that package.
#[test]
fn a_go_function_gives_the_type_of_its_package() {
    let agent = "package agent\n\ntype DB struct {\n\tseries *stripes\n}\n\ntype stripes struct{}\n\ntype memSeries struct{}\n\nfunc Open() (*DB, error) { return nil, nil }\n\nfunc (s *stripes) Get(id int) *memSeries { return nil }\n\nfunc (m *memSeries) Name() string { return \"\" }\n";
    let store = "package store\n\ntype Log struct{}\n\ntype stripes struct{}\n\ntype headSeries struct{}\n\nfunc Open() (*Log, error) { return nil, nil }\n\nfunc (l *Log) Name() string { return \"\" }\n\nfunc (s *stripes) Get(id int) *headSeries { return nil }\n\nfunc (h *headSeries) Name() string { return \"\" }\n";
    let used = "package agent\n\nimport \"example.com/app/store\"\n\nfunc run() {\n\tdb, _ := Open()\n\tfor i := range 3 {\n\t\ts := db.series.Get(i)\n\t\ts.Name()\n\t}\n\tlog, _ := store.Open()\n\tlog.Name()\n}\n";
    let files = [("go.mod", "module example.com/app\n"), ("agent/db.go", agent), ("store/log.go", store), ("agent/use.go", used)];
    let found = links(&files, "agent/use.go", "Name").into_iter().map(|(to, _)| to).collect::<Vec<_>>();
    assert_eq!(found, [["agent/db.go:memSeries::Name"], ["store/log.go:Log::Name"]]);
}

/// JS: the value of a parameter does not know the names of the body.
#[test]
fn a_js_name_of_the_body_does_not_hold_in_the_parameters() {
    let used = "import { uv } from './uv.js';\nimport { Fn } from './fn.js';\n\nexport const checker = Fn( ( [ coord = uv() ] ) => {\n\n\tconst uv = coord.mul( 2 );\n\treturn uv();\n\n} );\n\nexport function mix( at = uv() ) {\n\tconst uv = at.x;\n\treturn uv();\n}\n\nexport function same( uv = 1 ) {\n\treturn uv();\n}\n";
    let files = [("uv.js", "export const uv = () => 1;\n"), ("fn.js", "export function Fn( body ) { return body; }\n"), ("use.js", used)];
    let found = links(&files, "use.js", "uv").into_iter().map(|(to, _)| to.len()).collect::<Vec<_>>();
    assert_eq!(found, [1, 0, 1, 0, 0]);
}

/// Kotlin: `object : T() { .. }` is a `T`.
#[test]
fn a_kotlin_object_of_a_type_has_its_members() {
    let timeout = "package okio\nopen class AsyncTimeout {\n    fun enter() {}\n    open fun timedOut() {}\n}\nclass Door {\n    fun enter() {}\n}\n";
    let used = "package okio\ninterface Sink {\n    fun flush()\n    fun timeout(): AsyncTimeout\n}\nclass Holder {\n    class Writing : Sink {\n        val timeout = object : AsyncTimeout() {\n            override fun timedOut() {}\n        }\n        override fun flush() {\n            timeout.enter()\n        }\n        override fun timeout() = timeout\n    }\n    fun local() {\n        val own = object : AsyncTimeout() {}\n        own.enter()\n    }\n}\n";
    let files = [("Timeout.kt", timeout), ("Use.kt", used)];
    let found = links(&files, "Use.kt", "enter");
    println!("{found:?}");
    assert!(found.iter().all(|(to, result)| *to == ["Timeout.kt:AsyncTimeout::enter"] && *result == CallResult::Linked));
}

/// Kotlin: `pipe.sink.timeout()` has the type that the type of `sink` gives, whatever else has a `timeout()`.
#[test]
fn a_kotlin_property_that_is_an_object_types_what_follows() {
    let base = "package okio\nopen class Timeout {\n    open fun clear() {}\n}\nclass AsyncTimeout : Timeout() {\n    fun enter() {}\n}\ninterface Sink {\n    fun timeout(): Timeout\n}\nclass Pipe {\n    val sink = object : Sink {\n        private val timeout = Timeout()\n        override fun timeout(): Timeout = timeout\n    }\n}\n";
    let used = "package okio\nclass Test {\n    class Own : Sink {\n        val timeout = object : AsyncTimeout() {}\n        override fun timeout() = timeout\n    }\n    val all by suite {\n        test(\"one\") {\n            val pipe = Pipe()\n            pipe.sink.timeout().clear()\n        }\n    }\n    fun two(pipe: Pipe) {\n        pipe.sink.timeout().clear()\n    }\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "clear");
    assert_eq!(found, vec![(vec!["Base.kt:Timeout::clear".to_string()], CallResult::Linked); 2]);
}

/// Kotlin: a name in backticks can be a sentence, also where it is called.
#[test]
fn a_kotlin_call_of_a_name_in_backticks_is_a_call() {
    let suite = "package a\nopen class Suite {\n    open fun `keeps the length`() {}\n    fun `it runs`(times: Int) {}\n}\n";
    let used = "package a\nclass Use : Suite() {\n    override fun `keeps the length`() {\n        super.`keeps the length`()\n        `it runs`(2)\n        check { this.`it runs`(3) }\n    }\n}\n";
    let files = [("Suite.kt", suite), ("Use.kt", used)];
    assert_eq!(links(&files, "Use.kt", "keeps the length"), [(vec!["Suite.kt:Suite::keeps the length".to_string()], CallResult::Linked)]);
    let runs = links(&files, "Use.kt", "it runs");
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|(to, _)| *to == ["Suite.kt:Suite::it runs"]));
}

/// Kotlin: a name with its whole package is that one, whatever is nearer.
#[test]
fn a_kotlin_name_with_its_package_is_the_one_of_that_package() {
    let util = "package io.app.util\ninternal fun start() {}\nclass Buffer(val size: Int)\n";
    let tests = "package io.app.tests\nfun start() = io.app.util.start()\nclass Timer {\n    fun cancel() {}\n}\nfun use() {\n    io.app.util.Buffer(1)\n    java.util.Timer()\n    kotlinx.io.Buffer()\n    java.util.Timer.cancel()\n}\n";
    let chain = "package io.app.tests\nclass Holder(val io: Io)\nclass Io(val app: App)\nclass App {\n    fun start() {}\n}\nfun run(io: Io) {\n    io.app.start()\n}\n";
    let files = [("src/Util.kt", util), ("src/Tests.kt", tests), ("src/Chain.kt", chain)];
    let to = |name: &str| vec![name.to_string()];
    assert_eq!(links(&files, "src/Tests.kt", "start"), [(to("src/Util.kt:start"), CallResult::Linked)]);
    assert_eq!(links(&files, "src/Tests.kt", "Buffer"), [(to("src/Util.kt:Buffer"), CallResult::Linked), (vec![], CallResult::Outside)]);
    assert_eq!(links(&files, "src/Tests.kt", "Timer"), [(vec![], CallResult::Outside)]);
    assert_eq!(links(&files, "src/Tests.kt", "cancel"), [(vec![], CallResult::Outside)]);
    assert_eq!(links(&files, "src/Chain.kt", "start"), [(to("src/Chain.kt:App::start"), CallResult::Linked)]);
}

/// Kotlin: a local of a lambda that is in no function holds to the end of that lambda.
#[test]
fn a_kotlin_local_of_a_loose_lambda_has_its_type() {
    let base = "package a\nclass Pipe(val size: Int) {\n    fun shut() {}\n}\nclass Door {\n    fun shut() {}\n}\nfun suite(body: () -> Unit) {}\n";
    let used = "package a\nval pipeTest by suite {\n    test(\"one\") {\n        val it1 = Pipe(4)\n        it1.shut()\n    }\n    test(\"two\") {\n        val it1 = Door()\n        it1.shut()\n    }\n    other.forEach { door: Door -> door.shut() }\n}\nclass Holder {\n    val it1 = make()\n    val all = suite { it1.shut() }\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "shut");
    let to = |name: &str| (vec![format!("Base.kt:{name}::shut")], CallResult::Linked);
    assert_eq!(found[..3], [to("Pipe"), to("Door"), to("Door")]);
    assert_ne!(found[3].1, CallResult::Linked);
}

/// Kotlin: `fun make(): Zip = load()` gives a `Zip`.
#[test]
fn a_kotlin_function_with_a_value_gives_the_type_that_it_declares() {
    let base = "package a\nclass Zip {\n    fun open() {}\n    fun next(at: Int = first(1)): Zip? = find(at)\n}\nclass Door {\n    fun open() {}\n}\nfun load(name: String): Zip = Zip()\n";
    let used = "package a\nfun use(zip: Zip) {\n    zip.next(2)?.open()\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "open");
    assert_eq!(found, [(vec!["Base.kt:Zip::open".to_string()], CallResult::Linked)]);
}

/// Kotlin: `it` or `body` is a value, whatever a function of that name returns.
#[test]
fn a_kotlin_name_does_not_stand_for_a_function() {
    let base = "package a\nclass Zip {\n    fun open() {}\n}\nclass Door {\n    fun open() {}\n}\nclass Maker {\n    fun body(): Zip = Zip()\n}\nval pool: Door = Door()\n";
    let used = "package a\nfun use(maker: Maker) {\n    run { body -> body.open() }\n    pool.open()\n    maker.body().open()\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "open");
    assert!(found[0].0.is_empty());
    assert_eq!(found[1].0, ["Base.kt:Door::open"]);
    assert_eq!(found[2].0, ["Base.kt:Zip::open"]);
}

/// Java, Kotlin: a name that stands for a type and for one below it has the members of the first.
#[test]
fn a_name_with_a_type_and_one_below_it_is_the_wider_one() {
    let base = "package a\nopen class Timeout {\n    open fun clear() {}\n}\nclass AsyncTimeout : Timeout() {\n    fun enter() {}\n}\nclass Door {\n    fun clear() {}\n}\nclass One {\n    val wait = Timeout()\n    val own = Door()\n}\nclass Two {\n    val wait = AsyncTimeout()\n    val own = Timeout()\n}\n";
    let used = "package a\nfun use(x: Unknown) {\n    x.wait.clear()\n    x.own.clear()\n    x.wait.enter()\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "clear");
    assert_eq!(found[0].0, ["Base.kt:Timeout::clear"]);
    assert!(found[1].0.is_empty() && found[1].1 != CallResult::Linked);
    // Only the type below has it.
    assert_eq!(link(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "enter"), ["Base.kt:AsyncTimeout::enter"]);
}

/// Kotlin: an extension of a library type can be called on what may extend that type. The file has this one in its
/// package, and `Socket` is not known to have such a member.
#[test]
fn a_kotlin_extension_of_a_library_type_holds_below_it() {
    let base = "package a\nimport java.io.InputStream\nimport java.io.OutputStream\nfun InputStream.readAll(size: Int) {}\nfun OutputStream.writeAll() {}\n";
    let used = "package a\nimport java.io.ByteArrayInputStream\nimport java.net.Socket\nfun use(input: ByteArrayInputStream, socket: Socket, bytes: ByteArray) {\n    input.readAll(1)\n    socket.readAll(1)\n    bytes.writeAll()\n}\n";
    let files = [("Base.kt", base), ("Use.kt", used)];
    let reads = links(&files, "Use.kt", "readAll");
    assert_eq!(reads[0].0, ["Base.kt:InputStream::readAll"]);
    assert_eq!(reads[1].0, ["Base.kt:InputStream::readAll"]);
    let far = [("Base.kt", base), ("Use.kt", &used.replace("package a\n", "package b\nimport a.*\n"))];
    assert_eq!(links(&far, "Use.kt", "readAll")[1].1, CallResult::Guessed);
    assert_eq!(links(&files, "Use.kt", "writeAll"), [(vec![], CallResult::Outside)]);
}

/// Kotlin: what a builder gives is not the builder.
#[test]
fn a_kotlin_value_that_a_chain_makes_has_the_type_of_its_last_step() {
    let base = "package a\nclass Zip {\n    fun open() {}\n}\nopen class Maker {\n    fun build(): Zip = Zip()\n}\nclass ZipBuilder(val name: String) : Maker() {\n    fun add(size: Int): ZipBuilder = this\n    fun made() = load()\n    fun open() {}\n}\n";
    let used = "package a\nfun use() {\n    val zip = ZipBuilder(\"a\").add(1).build()\n    zip.open()\n    val one = ZipBuilder(\"a\").apply { add(1) }\n    one.open()\n    val two = a.ZipBuilder(\"a\") { 1 }\n    two.open()\n    val three = ZipBuilder(\"a\")\n        .add(1)\n    three.open()\n    val last = ZipBuilder(\"a\").made()\n    last.open()\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "open");
    let to = |name: &str| (vec![format!("Base.kt:{name}::open")], CallResult::Linked);
    assert_eq!(found[..4], [to("Zip"), to("ZipBuilder"), to("ZipBuilder"), to("ZipBuilder")]);
    assert_ne!(found[4].1, CallResult::Linked);
}

/// Kotlin: `val sink = files.sink(path)` has the type that `sink()` gives there.
#[test]
fn a_kotlin_value_has_the_type_of_the_function_that_gives_it() {
    let base = "package a\nclass Sink {\n    fun shut() {}\n    fun buffer(): Buffer = Buffer()\n}\nclass Buffer {\n    fun shut() {}\n}\nclass Files(val main: Sink) {\n    fun sink(path: String): Sink = main\n}\nclass Other {\n    fun sink(path: String): Buffer = Buffer()\n}\nfun open(): Files? = null\n";
    let used = "package a\nclass Use(val files: Files) {\n    fun use(any: Unknown, x: Any) {\n        val one = files.sink(\"a\")\n        one.shut()\n        val two = this.files.main.buffer()\n        two.shut()\n        val three = open() ?: return\n        val four = three.sink(\"a\")!!\n        four.shut()\n        val five = x as Buffer\n        five.shut()\n        val six = any.sink(\"a\")\n        six.shut()\n        val seven = files.sink(\"a\").let { 1 }\n        seven.shut()\n    }\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "shut");
    let to = |name: &str| (vec![format!("Base.kt:{name}::shut")], CallResult::Linked);
    assert_eq!(found[..4], [to("Sink"), to("Buffer"), to("Sink"), to("Buffer")]);
    assert!(found[4..].iter().all(|(_, result)| *result != CallResult::Linked));
}

/// Swift, Kotlin: a function in another function sees the locals around it.
#[test]
fn a_function_in_a_function_sees_the_locals_around_it() {
    let base = "class Zip {\n    func shut() {}\n    func part() -> Zip { return self }\n}\nclass Door {\n    func shut() {}\n}\n";
    let used = "class Use {\n    let one = Door()\n    func testA() {\n        let one = Zip()\n        let two = one.part()\n        func check(x: Int) {\n            one.shut()\n            two.shut()\n            func deep() { one.shut() }\n        }\n        func own(one: Door) { one.shut() }\n        struct Part {\n            let one: Door\n            func run() { one.shut() }\n        }\n    }\n    func testB() {\n        let one = Door()\n        func check(x: Int) { one.shut() }\n    }\n    func last() { one.shut() }\n}\n";
    let found = links(&[("Base.swift", base), ("Use.swift", used)], "Use.swift", "shut");
    let to = |name: &str| vec![format!("Base.swift:{name}::shut")];
    let found: Vec<_> = found.into_iter().map(|(to, _)| to).collect();
    assert_eq!(found, [to("Zip"), to("Zip"), to("Zip"), to("Door"), to("Door"), to("Door"), to("Door")]);

    let base = "package a\nclass Zip {\n    fun shut() {}\n    fun part(): Zip = this\n}\nclass Door {\n    fun shut() {}\n}\ninterface Done {\n    fun done()\n}\n";
    let used = "package a\nclass Use {\n    fun testA(items: List<Any>) {\n        val one = Zip()\n        val two = one.part()\n        fun check(x: Int) {\n            one.shut()\n            two.shut()\n        }\n        fun own(one: Door) = one.shut()\n        val a = object : Done {\n            override fun done() { one.shut() }\n        }\n        val b = object : Done {\n            val one = Door()\n            override fun done() { one.shut() }\n        }\n        fun some() = items.forEach { one -> one.shut() }\n    }\n    fun testB() {\n        run {\n            val one = Zip()\n        }\n        fun check(x: Int) { one.shut() }\n    }\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "shut");
    let to = |name: &str| vec![format!("Base.kt:{name}::shut")];
    let sure: Vec<_> = found.iter().map(|(to, _)| to.clone()).collect();
    assert_eq!(sure[..5], [to("Zip"), to("Zip"), to("Door"), to("Zip"), to("Door")]);
    assert!(found[5..].iter().all(|(_, result)| *result != CallResult::Linked), "{found:?}");
}

/// Kotlin: `is Zip ->`, `if (x is Zip)` and `if (x !is Zip) return` give the variable a type, on
/// the lines where the check holds.
#[test]
fn a_variable_has_the_type_that_a_check_gives_it() {
    let base = "package a\nclass Zip {\n    fun shut() {}\n}\nclass Zap {\n    fun shut() {}\n}\n";
    let used = "package a
class Use {
    fun one(v: Any) {
        when (v) {
            is Zip -> v.shut()
            is Zap -> {
                v.shut()
            }
        }
    }
    fun two(v: Any, w: Any) {
        if (v is Zip && (w is Zap)) {
            v.shut()
            w.shut()
        }
    }
    fun three(v: Any): Boolean {
        if (v !is Zip) return false
        v.shut()
        return true
    }
    fun four(v: Any) = v is Zip && v.shut()
    fun five(v: Any) = when {
        v is Zap -> v.shut()
        else -> null
    }
    fun six(v: Any?): Any? = when (v) {
        is Zip -> object : Runnable { override fun run() { v.shut() } }
        else -> null
    }
}
";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "shut");
    let to = |name: &str| vec![format!("Base.kt:{name}::shut")];
    let found: Vec<_> = found.into_iter().map(|(to, _)| to).collect();
    assert_eq!(found, ["Zip", "Zap", "Zip", "Zap", "Zip", "Zip", "Zap", "Zip"].map(to));

    // It says nothing about the calls after it.
    let used = "package a\nclass Use {\n    fun one() {\n        val v = some()\n        if (v is Zip) {\n            v.shut()\n        }\n        v.shut()\n    }\n}\n";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "shut");
    assert_eq!(found[0].0, to("Zip"));
    assert_eq!(found[1].1, CallResult::Guessed, "{found:?}");

    // The check does not hold for these calls: a guess, and not a call of something outside.
    let used = "package a
class Use {
    fun one(v: Any) {
        when (v) {
            is Zip, is Zap -> v.shut()
            !is Zip -> v.shut()
            else -> v.shut()
        }
    }
    fun two(v: Any) {
        if (v is Zip) {
            println()
        } else {
            v.shut()
        }
        v.shut()
    }
    fun three(v: Any, w: Any) {
        if (v !is Zip) {
            println()
        }
        v.shut()
        if (v is Zip || w is Zap) {
            v.shut()
        }
    }
}
";
    let found = links(&[("Base.kt", base), ("Use.kt", used)], "Use.kt", "shut");
    assert_eq!(found.len(), 7);
    assert!(found.iter().all(|(_, result)| *result == CallResult::Guessed), "{found:?}");
}

/// Rust: `self.open()` can be each of the versions that `#[cfg]` picks from, like `door.open()`.
#[test]
fn a_call_on_self_reaches_each_version_of_the_method() {
    let door = "struct Door;
impl Door {
    #[cfg(unix)]
    fn open(&self) {}
    #[cfg(windows)]
    fn open(&self) {}
    fn shut(&self) {}
    fn enter(&self) {
        self.open();
        self.shut();
        Self::open(self);
    }
}
fn walk(door: &Door) {
    door.open();
}
";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("src/lib.rs", door)]);
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();
    let versions = |line| {
        let to = edges.iter().filter(|e| e.line == Some(line)).filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id));
        let mut to: Vec<_> = to.filter(|s| s.name == "open").map(|s| s.start_line).collect();
        to.sort();
        to
    };
    let lines: Vec<_> = links_in(&store, "src/lib.rs", "open").into_iter().map(|(_, result)| result).collect();
    assert_eq!(lines, [CallResult::Linked; 3]);
    let both = versions(15);
    assert_eq!(both.len(), 2, "{both:?}");
    assert_eq!((versions(9), versions(11)), (both.clone(), both));
}

/// Python: the name of a class or function in a function holds only there, and hides others.
#[test]
fn a_python_name_in_a_function_holds_only_there() {
    let base = "class Form:\n    def save(self):\n        pass\n\n    def clean(self):\n        pass\n";
    let used = "from base import Form\n\n\ndef helper(x):\n    pass\n\n\nclass Tests:\n    def test_one(self):\n        class Price(Form):\n            def clean(self):\n                self.save()\n\n        def helper(x):\n            pass\n\n        helper(1)\n        form = Price()\n        form.clean()\n        form.save()\n\n    def test_two(self):\n        class Price(Form):\n            pass\n\n        helper(2)\n        form = Price()\n        form.clean()\n\n    def test_three(self):\n        helper(3)\n        form = Price()\n";
    let files = [("base.py", base), ("test_use.py", used)];
    let to = |callee: &str| links(&files, "test_use.py", callee).into_iter().map(|(to, _)| to).collect::<Vec<_>>();
    assert_eq!(to("helper"), [vec!["test_use.py:Tests::test_one::helper"], vec!["test_use.py:helper"], vec!["test_use.py:helper"]]);
    assert_eq!(to("Price"), [vec!["test_use.py:Tests::test_one::Price"], vec!["test_use.py:Tests::test_two::Price"], vec![]]);
    assert_eq!(to("clean"), [vec!["test_use.py:Tests::test_one::Price::clean"], vec!["base.py:Form::clean"]]);
    assert_eq!(to("save"), [vec!["base.py:Form::save"], vec!["base.py:Form::save"]]);
}

/// Python: a class that a function defines twice. Each has its own members, and both have the bases.
#[test]
fn a_python_class_that_a_function_defines_twice() {
    let used = "class Base:\n    def check(self):\n        pass\n\n\nclass Tests:\n    def test_steps(self):\n        class Admin(Base):\n            def one(self):\n                pass\n\n        ma = Admin()\n        ma.check()\n        ma.one()\n\n        class Admin(Base):\n            def one(self):\n                pass\n\n            def check(self):\n                pass\n\n        ma = Admin()\n        ma.check()\n        ma.one()\n";
    let files = [("test_use.py", used)];
    let found = links(&files, "test_use.py", "check");
    assert_eq!(found[0].0, ["test_use.py:Base::check"]);
    assert_eq!(found[1].0, ["test_use.py:Tests::test_steps::Admin::check"]);
    let found = links(&files, "test_use.py", "one");
    assert!(found.iter().all(|(to, _)| *to == ["test_use.py:Tests::test_steps::Admin::one"]), "{found:?}");
}

/// Kotlin: `fun codec() = Codec(..)` declares no type, but its value tells it.
#[test]
fn a_kotlin_function_that_makes_a_value_gives_its_type() {
    let codec = "class Codec(val key: Int) {\n    fun encode() {}\n}\nclass Pipe {\n    fun encode() {}\n}\nfun size() = 4\n";
    let used = "class CodecTest {\n    private fun codec(key: Int = size()) = Codec(key)\n    private fun other() = size()\n    fun test() {\n        codec().encode()\n        codec(2).encode()\n        val made = codec()\n        made.encode()\n        \"a\".pipe().encode()\n        other().encode()\n    }\n}\nfun String.pipe() = Pipe()\n";
    let files = [("Codec.kt", codec), ("CodecTest.kt", used)];
    let found: Vec<_> = links(&files, "CodecTest.kt", "encode").into_iter().map(|(to, _)| to).collect();
    let made = vec!["Codec.kt:Codec::encode".to_string()];
    assert_eq!(found[..4], [made.clone(), made.clone(), made, vec!["Codec.kt:Pipe::encode".to_string()]]);
    assert!(found[4].len() != 1, "{found:?}");
}

/// Kotlin: the lambda of a call is no part of what the next call is made on.
#[test]
fn a_kotlin_call_behind_a_lambda_is_on_the_call_that_takes_it() {
    let client = "class Reply {\n    fun body() {}\n    fun trim(): Reply = this\n}\nclass Client {\n    fun get(path: String, build: () -> Unit = {}): Reply = Reply()\n    fun open(build: () -> Unit): Reply = Reply()\n    fun <T> wrap(from: T, build: (T) -> T): Reply = Reply()\n    fun other(): Client? = this\n    fun body() {}\n}\nclass Page {\n    fun body() {}\n    fun mark(): Page = this\n}\n";
    let used = "fun run(client: Client, page: Page) {\n    client.get(\"/a\") { page.mark() }.body()\n    client.open { page.mark() }.body()\n    client.apply { page.mark() }.body()\n    client.open {\n        page.mark()\n    }.trim().body()\n    client.get(\"{\") { page.mark() }?.body()\n    page.mark().body()\n    client.wrap<Page>(page) { it }.body()\n    (client.other()!!).body()\n    page.takeIf { client.isOpen(it) }?.body()\n}\n";
    let files = [("Client.kt", client), ("Run.kt", used)];
    let found: Vec<_> = links(&files, "Run.kt", "body").into_iter().map(|(to, _)| to.join(",")).collect();
    let reply = "Client.kt:Reply::body";
    let (client, page) = ("Client.kt:Client::body", "Client.kt:Page::body");
    assert_eq!(found, [reply, reply, client, reply, reply, page, reply, client, page]);
}

/// Kotlin: a call on the result of several steps, each of which is known.
#[test]
fn a_kotlin_call_on_a_chain_has_the_type_of_the_whole_chain() {
    let client = "class Page {\n    fun show() {}\n    fun next(): Page = this\n}\nclass Reply {\n    val page = Page()\n    fun next(): Reply = this\n    fun <T> read(): T = TODO()\n    fun show() {}\n}\nclass Client {\n    fun open(path: String): Reply = Reply()\n    fun next(): Client = this\n    fun <T> check(name: String): Reply = Reply()\n    fun show() {}\n}\n";
    let used = "fun run(client: Client, other: Lost) {\n    client.open(\"a\").next().show()\n    client.next().open(\"a\").page.next().show()\n    client.next().next().show()\n    client.open(\"a\").read<Page>().show()\n    client.next().check<Page>(\"a\").show()\n    val page = client.open(\"a\").read<Page>()\n    page.show()\n    lost<Page>().show()\n    other.a().b().show()\n}\n";
    let files = [("Client.kt", client), ("Run.kt", used)];
    let found: Vec<_> = links(&files, "Run.kt", "show").into_iter().map(|(to, _)| to.join(",")).collect();
    let (client, page, reply) = ("Client.kt:Client::show", "Client.kt:Page::show", "Client.kt:Reply::show");
    assert_eq!(found[..8], [reply, page, client, page, reply, page, page, ""]);
}

/// Kotlin: a lambda gets what the function says that takes it, and `let` and `use` hand over what they are called on.
#[test]
fn a_kotlin_lambda_gets_what_its_function_hands_over() {
    let client = "class Page { fun show() {} }\nclass Reply { fun show() {} }\nclass Call { fun show() {} }\nclass Request {\n    fun <T> send(block: suspend (reply: Reply) -> T): T = TODO()\n    fun both(name: String, block: (Page, Reply) -> Unit) {}\n    fun show() {}\n}\nclass Other {\n    fun send(block: (Page) -> Unit) {}\n    fun start(block: (Page) -> Unit) {}\n    fun show() {}\n}\nfun <T : Any, R> T.keep(block: (T) -> R): R = TODO()\nfun Request.onCall(block: (Call) -> Unit) {}\nfun start(block: (Request) -> Unit) {}\nfun quiet(block: () -> Unit) {}\n";
    let used = "fun run(request: Request, other: Other) {\n    request.send { reply -> reply.show() }\n    other.send { page -> page.show() }\n    request.both(\"a\") { page, reply ->\n        page.show()\n        reply.show()\n    }\n    request.onCall { it.show() }\n    start { made -> made.show() }\n    start {\n        it.show()\n        other.send { it.show() }\n        it.show()\n    }\n    request.let { it.show() }\n    other.keep { kept -> kept.show() }\n    request.send { reply: Page -> reply.show() }\n    quiet { it.show() }\n    unknown { it.show() }\n}\n";
    let files = [("Client.kt", client), ("Run.kt", used)];
    let found: Vec<_> = links(&files, "Run.kt", "show").into_iter().map(|(to, _)| to.join(",")).collect();
    let of = |class: &str| format!("Client.kt:{class}::show");
    let wanted = ["Reply", "Page", "Page", "Reply", "Call", "Request", "Request", "Page", "Request", "Request", "Other", "Page"].map(of);
    assert_eq!(found[..12], wanted);
    assert_eq!(found[12..], ["", ""]);
}

/// Kotlin: a `typealias` has the members of the type that it stands for.
#[test]
fn a_kotlin_typealias_is_the_type_it_stands_for() {
    let server = "package server\nopen class ApplicationCall { fun reply() {} }\nclass Other { fun reply() {} }\ntypealias PipelineCall = ApplicationCall\ntypealias Mixed = ApplicationCall\ntypealias Later = () -> Unit\nfun onCall(block: (PipelineCall) -> Unit) {}\nfun current(): PipelineCall = TODO()\nfun PipelineCall.close(): PipelineCall = this\n";
    let more = "package more\nclass Mixed { fun reply() {} }\n";
    let used = "package server\nclass Page(val call: PipelineCall) {\n    fun show(given: PipelineCall, mixed: Mixed) {\n        call.reply()\n        given.reply()\n        current().reply()\n        onCall { made -> made.reply() }\n        mixed.reply()\n        given.close().reply()\n    }\n}\nclass Own : PipelineCall() {\n    fun show() { this.reply() }\n}\n";
    let files = [("Server.kt", server), ("More.kt", more), ("Use.kt", used)];
    let found: Vec<_> = links(&files, "Use.kt", "reply").into_iter().map(|(to, _)| to.join(",")).collect();
    let call = "Server.kt:ApplicationCall::reply";
    assert_eq!(found[..4], [call; 4]);
    assert_eq!(found[5..], [call; 2]);
    assert_eq!(links(&files, "Use.kt", "close")[0].0, ["Server.kt:PipelineCall::close"]);
}

/// Kotlin: a name in a lambda is a property of what the lambda runs on, when that has one.
#[test]
fn a_kotlin_name_in_a_lambda_belongs_to_what_the_lambda_runs_on() {
    let host = "package host\nclass Client {\n    fun send() {}\n    fun open(): Reply = Reply()\n}\nclass Reply { fun send() {} }\nclass Call { fun send() {} }\nclass Other { fun send() {} }\ninterface Provider { val client: Client }\nclass Builder : Provider {\n    override val client by lazy { Client() }\n    fun make(): Client = client\n}\nclass Context(val call: Call)\nopen class Route\nclass Routing : Route()\nclass Docs { class Routing }\nclass Request(val config: Settings) {\n    val call: Other = Other()\n}\nclass Plugin<Settings>(val config: Settings)\ntypealias Handler = suspend Context.() -> Unit\nfun Route.get(path: String, body: Handler) {}\nfun Client.get(path: String, block: Request.() -> Unit) {}\nfun Builder.routing(block: Routing.() -> Unit) {}\nfun host(block: suspend Builder.() -> Unit) {}\nfun plugin(block: Plugin<Client>.() -> Unit) {}\nfun quiet(block: () -> Unit) {}\n";
    let used = "package host\nclass Use(val call: Other, val config: Client) {\n    fun run(builder: Builder) = host {\n        client.send()\n        quiet { client.send() }\n        client.open().send()\n        make().send()\n        val made = client\n        made.send()\n        routing {\n            get(\"/\") { call.send() }\n            get(\"/\") {\n                client.send()\n            }\n        }\n        client.get(\"/\") { call.send() }\n        call.send()\n        builder.apply { client.send() }\n        with(builder) { client.send() }\n        val call = client.open()\n        call.send()\n    }\n    fun other(client: Other) = host {\n        client.send()\n        call.send()\n        quiet { call.send() }\n        plugin { config.send() }\n    }\n}\n";
    let files = [("Host.kt", host), ("Use.kt", used)];
    let found: Vec<_> = links(&files, "Use.kt", "send").into_iter().map(|(to, _)| to.join(",")).collect();
    let of = |class: &str| format!("Host.kt:{class}::send");
    let run = ["Client", "Client", "Reply", "Client", "Client", "Call", "Client", "Other", "Other", "Client", "Client", "Reply"].map(of);
    assert_eq!(found[..12], run);
    assert_eq!(found[12..], ["Other", "Other", "Other", "Client"].map(of));
}

/// Python: a function in a function that other code gets keeps its name there: returned, or in an object.
#[test]
fn a_python_function_that_another_one_returns_can_be_called() {
    let used = "from types import SimpleNamespace\n\n\nclass Tests:\n    def checker(self, loader):\n        def check(path):\n            self.show()\n\n        return check\n\n    def opened(self):\n        def look(path):\n            pass\n\n        yield look\n\n    def make(self):\n        def make(name):\n            pass\n\n        return make\n\n    def show(self):\n        pass\n\n    def test_one(self, make):\n        check = self.checker(1)\n        check(1)\n        with self.opened() as look:\n            look(1)\n        make(1)\n\n    def test_two(self, form):\n        def keep():\n            self.show()\n\n        def save_all():\n            pass\n\n        form.save_all = save_all\n        run(keep)\n        for check in form.checks:\n            check(2)\n\n    def test_three(self, form):\n        form.save_all()\n        form.keep()\n        check = form.other()\n        check(3)\n\n\ndef scorer():\n    def rank(x):\n        pass\n\n    def low(x):\n        return rank(x)\n\n    return SimpleNamespace(rank=rank)\n\n\nsc = scorer()\n";
    // The first of some is where the function is handed out.
    let more = "import used\n\n\ndef test_rank():\n    used.sc.rank(1)\n    used.sc.low(1)\n";
    let files = [("used.py", used), ("test_more.py", more)];
    let to = |file: &str, callee: &str| links(&files, file, callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("used.py", "check"), ["used.py:Tests::checker::check", "used.py:Tests::checker::check", "", ""]);
    assert_eq!(to("used.py", "look"), ["used.py:Tests::opened::look"]);
    assert_eq!(to("used.py", "make"), ["used.py:Tests::make::make"; 2]);
    assert_eq!(to("used.py", "show"), ["used.py:Tests::show"; 2]);
    assert_eq!(to("used.py", "save_all"), ["used.py:Tests::test_two::save_all"; 3]);
    assert_eq!(to("used.py", "keep"), ["used.py:Tests::test_two::keep", ""]);
    assert_eq!(to("used.py", "rank"), ["used.py:scorer::rank"; 2]);
    assert_eq!(to("test_more.py", "rank"), ["used.py:scorer::rank"]);
    assert_eq!(to("test_more.py", "low"), [""]);
}

/// C++: `Box box(file);` makes a `Box` also when `file` is declared between `#if` and `#endif`.
#[test]
fn a_cpp_object_is_made_from_a_variable_of_an_if_branch() {
    let used = "#include \"box.h\"\nBox open(int fd) {\n#if defined(WINDOWS) && defined(POSIX)\n  File* file = ::fdopen(fd);\n#else\n  File* file = CALL(fdopen(fd));\n#endif\n  Box box(file);\n  Box other(File);\n  return box;\n}\n";
    let files = [("box.h", "struct File {};\nclass Box {\n public:\n  explicit Box(File* f) {}\n};\n"), ("use.cc", used)];
    let found: Vec<_> = links(&files, "use.cc", "Box").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(found, ["box.h:Box,box.h:Box::Box"]);
}

/// C++: `int count GUARDED_BY(mutex){0}; // text` is a field with a macro, and defines no function of that name.
#[test]
fn a_cpp_field_with_a_macro_has_its_type() {
    let header = "#define GUARDED_BY(x) __attribute__((guarded_by(x)))\nclass Row { public: void show(); };\nclass Page { public: void show(); };\nclass Table {\n  int count GUARDED_BY(mutex){0}; // how many\n  Row* row GUARDED_BY(mutex);\n  void run() { row->show(); }\n};\n";
    let files = [("table.h", header), ("table.cc", "#include \"table.h\"\nvoid Row::show() {}\nvoid Page::show() {}\n")];
    assert_eq!(links(&files, "table.h", "show")[0].0, ["table.cc:Row::show"]);
}

/// C++: a pure virtual method is a method: no other place defines it.
#[test]
fn a_cpp_pure_virtual_method_is_a_method() {
    let header = "class Shape {\n public:\n  virtual ~Shape() = default;\n  virtual int area() const = 0;\n  virtual Shape* next(int by) noexcept = 0;\n  virtual int measure_all() = 0;\n  int size = 0;\n  int (*hook)(int) = 0;\n  int plain(int a);\n};\nclass Circle : public Shape {\n public:\n  int area() const override { return 1; }\n  int measure_all() override { return 1; }\n};\nclass Other { public: int area() { return 2; } };\n";
    let used = "#include \"shape.h\"\nint run(Shape& shape, Circle* circle, Unknown& some) {\n  circle->area();\n  shape.next(1)->area();\n  some.make()->measure_all();\n  return shape.area();\n}\n";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("shape.h", header), ("use.cc", used)]);
    let mut names: Vec<_> = store.all_symbols().unwrap().into_iter().filter(|s| s.qualified_name.starts_with("Shape::")).map(|s| (s.start_line, s.name)).collect();
    names.sort();
    assert_eq!(names, [(3, "~Shape"), (4, "area"), (5, "next"), (6, "measure_all")].map(|(line, name)| (line, name.to_string())));
    let files = [("shape.h", header), ("use.cc", used)];
    let to = |callee: &str| links(&files, "use.cc", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    let both = "shape.h:Circle::area,shape.h:Shape::area";
    assert_eq!(to("area"), ["shape.h:Circle::area", both, both]);
    assert_eq!(to("next"), ["shape.h:Shape::next"]);
    // The type of `make()` is not known, and one method and what overrides it have the name.
    assert_eq!(to("measure_all"), ["shape.h:Circle::measure_all,shape.h:Shape::measure_all"]);
}

/// Go: a type with its package is the one of that package, though the own package or another one has the name too.
#[test]
fn a_go_type_is_that_of_its_package() {
    let files = [
        ("go.mod", "module example.com/app\n"),
        ("web/web.go", "package web\n\ntype Handler interface { ServeHTTP(n int) error }\n\ntype Table struct{}\n\nfunc (t *Table) Show() {}\n\nfunc Open() *Table { return nil }\n"),
        ("agent/table.go", "package agent\n\ntype Table struct{}\n\nfunc (t *Table) Show() {}\n"),
        ("store/store.go", "package store\n\nimport \"example.com/app/web\"\n\ntype Store struct {\n\t*web.Table\n}\n\nfunc New() *Store { return nil }\n"),
        ("push/push.go", concat!(
            "package push\n\nimport (\n\t\"net/http\"\n\t\"example.com/app/agent\"\n\t\"example.com/app/store\"\n\t\"example.com/app/web\"\n)\n\n",
            "type Handler struct{}\ntype Table struct{}\n\nfunc (t *Table) Show() {}\n\n",
            "func (h Handler) ServeHTTP(n int, next web.Handler) error { return next.ServeHTTP(n) }\n",
            "func (h Handler) Flush(next http.Handler) { next.Flush() }\n",
            "func run(a *web.Table, b []*agent.Table, c Table) {\n\ta.Show()\n\tb[0].Show()\n\tc.Show()\n\tweb.Open().Show()\n\td := web.Open()\n\td.Show()\n\te := &agent.Table{}\n\te.Show()\n\tstore.New().Show()\n}\n",
        )),
    ];
    let none: Vec<String> = Vec::new();
    let to = |callee: &str| links(&files, "push/push.go", callee).into_iter().map(|(to, _)| to).collect::<Vec<_>>();
    let (web, agent, own) = ("web/web.go:Table::Show", "agent/table.go:Table::Show", "push/push.go:Table::Show");
    assert_eq!(to("Show"), [web, agent, own, web, web, agent, web].map(|to| vec![to.to_string()]));
    assert_eq!(to("ServeHTTP"), [["web/web.go:Handler::ServeHTTP"]]);
    assert_eq!(to("Flush"), [none]);
}

/// Go: `type Kind uint8` has methods, and is not the struct of that name elsewhere.
#[test]
fn a_go_type_of_a_number_has_its_methods() {
    let files = [
        ("go.mod", "module example.com/app\n"),
        ("rec/rec.go", "package rec\n\ntype Kind uint8\n\nfunc (k Kind) String() string { return \"\" }\n\ntype Decoder struct{}\n\nfunc (d *Decoder) Kind() Kind { return 1 }\n"),
        ("other/other_test.go", "package other\n\ntype Kind struct{}\n\ntype Show struct{}\n\nfunc (s Show) String() string { return \"\" }\n"),
        ("cmd/cmd.go", "package cmd\n\nimport \"example.com/app/rec\"\n\nfunc run(dec rec.Decoder, kind rec.Kind) {\n\tdec.Kind().String()\n\tkind.String()\n}\n"),
    ];
    let to = |callee: &str| links(&files, "cmd/cmd.go", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("String"), ["rec/rec.go:Kind::String", "rec/rec.go:Kind::String"]);
}

/// Go: what a loop over an iterator gives, and what the functions of `slices` and `maps` hand on.
#[test]
fn a_go_iterator_gives_the_elements_of_its_list() {
    let types = "package app\n\ntype Route struct{}\n\nfunc (r *Route) Show() {}\n\ntype Other struct{}\n\nfunc (o *Other) Show() {}\n";
    let app = "package app\n\nimport (\n\t\"iter\"\n\t\"maps\"\n\t\"slices\"\n)\n\nfunc run(routes []*Route, named map[string]*Other, each iter.Seq[*Route], pairs iter.Seq2[int, *Other]) {\n\tfor _, a := range slices.Backward(routes) {\n\t\ta.Show()\n\t}\n\tfor b := range slices.Values(routes) {\n\t\tb.Show()\n\t}\n\tfor c := range maps.Values(named) {\n\t\tc.Show()\n\t}\n\tfor d := range each {\n\t\td.Show()\n\t}\n\tfor _, e := range pairs {\n\t\te.Show()\n\t}\n\tslices.Clone(routes)[0].Show()\n\tslices.MaxFunc(routes, nil).Show()\n\tslices.Collect(maps.Values(named))[0].Show()\n}\n";
    // A package of the repo with that name.
    let own = "package app\n\nimport \"example.com/app/slices\"\n\nfunc own(routes []*Route) {\n\tslices.Max(routes).Show()\n}\n";
    let slices = "package slices\n\ntype Item struct{}\n\nfunc (i Item) Show() {}\n\nfunc Max(all any) Item { return Item{} }\n";
    let files = [("go.mod", "module example.com/app\n"), ("types.go", types), ("app.go", app), ("own.go", own), ("slices/slices.go", slices)];
    let to = |file: &str| links(&files, file, "Show").into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    let (route, other) = ("types.go:Route::Show", "types.go:Other::Show");
    assert_eq!(to("app.go"), [route, route, other, route, other, route, route, other]);
    assert_eq!(to("own.go"), ["slices/slices.go:Item::Show"]);
}

/// Go: the parameters of a function literal hold in its body, also outside of all functions.
#[test]
fn a_go_literal_has_its_own_parameters() {
    let app = "package app\n\ntype Route struct{}\n\nfunc (r *Route) Show() {}\n\nfunc (r *Route) each(run func(r *Other)) {}\n\ntype Other struct{}\n\nfunc (o *Other) Show() {}\n\nfunc (o *Other) each() {}\n\nvar show = func(r *Route) {\n\tr.Show()\n}\n\nvar shows = map[string]func(r *Other){\n\t\"a\": func(r *Other) { r.Show() },\n\t\"b\": func(r *Other) {\n\t\tnext := &Route{}\n\t\tnext.Show()\n\t\tr.Show()\n\t},\n}\n\nfunc run(r *Route) {\n\tr.each(func(r *Other) {\n\t\tr.Show()\n\t})\n\tr.Show()\n}\n";
    let files = [("go.mod", "module example.com/app\n"), ("app.go", app)];
    let to = |callee: &str| links(&files, "app.go", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    let (route, other) = ("app.go:Route::Show", "app.go:Other::Show");
    assert_eq!(to("Show"), [route, other, route, other, other, route]);
    assert_eq!(to("each"), ["app.go:Route::each"]);
}

/// Go: a type in a struct is nearer than a field of that name in another one beside it.
#[test]
fn a_go_type_in_a_struct_is_nearer_than_a_field_of_another() {
    let app = "package app\n\ntype Family struct {\n\tMetric []*Other\n\tOwner *Other\n}\n\ntype Metric struct{}\n\nfunc (m *Metric) Show() {}\n\ntype Other struct{}\n\nfunc (o *Other) Show() {}\n\ntype Decoder struct {\n\t*Family\n\t*Metric\n}\n\nfunc run(d *Decoder) {\n\td.Metric.Show()\n\td.Owner.Show()\n}\n";
    let files = [("go.mod", "module example.com/app\n"), ("app.go", app)];
    let found: Vec<_> = links(&files, "app.go", "Show").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(found, ["app.go:Metric::Show", "app.go:Other::Show"]);
}

/// Go: only a `_test.go` file is none of its package. A helper for tests with another name is a part that others import.
#[test]
fn a_go_helper_for_tests_is_part_of_its_package() {
    let files = [
        ("go.mod", "module example.com/app\n"),
        ("labels/labels.go", "package labels\n\nfunc New() int { return Seed() }\n\nfunc Name() int { return only() }\n"),
        ("labels/test_utils.go", "package labels\n\nfunc Seed() int { return 1 }\n\nfunc Read() int { return 1 }\n"),
        ("labels/labels_test.go", "package labels\n\nfunc Only() int { return Seed() }\n\nfunc only() int { return 1 }\n"),
        ("app/app.go", "package app\n\nimport \"example.com/app/labels\"\n\nfunc run() {\n\tlabels.Read()\n\tlabels.Only()\n}\n"),
    ];
    let to = |file: &str, callee: &str| links(&files, file, callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("labels/labels.go", "Seed"), ["labels/test_utils.go:Seed"]);
    assert_eq!(to("labels/labels_test.go", "Seed"), ["labels/test_utils.go:Seed"]);
    assert_eq!(to("app/app.go", "Read"), ["labels/test_utils.go:Read"]);
    assert_eq!(to("app/app.go", "Only"), [""]);
    assert_eq!(to("labels/labels.go", "only"), [""]);
}

/// Go: a call on an interface of the repo leads to the types with all its methods, and not to others with one of them.
#[test]
fn a_go_interface_leads_to_the_types_with_all_its_methods() {
    let files = [
        ("go.mod", "module example.com/app\n"),
        ("conf/conf.go", "package conf\n\ntype Adapter interface {\n\tAdapt(n int)\n\tLoad(n int)\n}\n\nfunc Get() Adapter { return nil }\n"),
        ("file/file.go", "package file\n\ntype Adapter struct{}\n\nfunc (a Adapter) Adapt(n int) {}\nfunc (a Adapter) Load(n int) {}\n"),
        ("json/json.go", "package json\n\ntype Reader struct{}\n\nfunc (r Reader) Load(n int) {}\n"),
        ("cmd/cmd.go", "package cmd\n\nimport \"example.com/app/conf\"\n\nfunc run(some conf.Adapter) {\n\tsome.Adapt(1)\n\tsome.Load(1)\n\tother := conf.Get()\n\tother.Adapt(1)\n}\n"),
    ];
    let to = |callee: &str| links(&files, "cmd/cmd.go", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("Adapt"), ["conf/conf.go:Adapter::Adapt,file/file.go:Adapter::Adapt"; 2]);
    assert_eq!(to("Load"), ["conf/conf.go:Adapter::Load,file/file.go:Adapter::Load"]);
}

/// Go: a type in a signature or a literal is the one of its package too.
#[test]
fn a_go_type_reference_is_that_of_its_package() {
    let files = [
        ("go.mod", "module example.com/app\n"),
        ("web/web.go", "package web\n\ntype Handler interface { ServeHTTP(n int) error }\n\ntype Table struct{}\n"),
        ("push/push.go", concat!(
            "package push\n\nimport (\n\t\"net/http\"\n\t\"example.com/app/web\"\n)\n\n",
            "type Handler struct{}\ntype Table struct{}\n\n",
            "func one(next web.Handler) {}\n",
            "func two(next http.Handler) {}\n",
            "func three(next Handler) {}\n",
            "func four() any { return web.Table{} }\n",
            "func five() any { return Table{} }\n",
        )),
    ];
    let to = |callee: &str| links(&files, "push/push.go", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("Handler"), ["web/web.go:Handler", "", "push/push.go:Handler"]);
    assert_eq!(to("Table"), ["web/web.go:Table", "push/push.go:Table"]);
}

/// Kotlin: `fun Source.buffer()` keeps its name where the syntax tree has none (it reads `Source.buffer` as the type, but
/// only behind all of this), and `fun <S : Sink> S.drain()` is one of `Sink`.
#[test]
fn a_kotlin_extension_has_its_name_and_the_bound_of_its_type() {
    let source = "class Buffer { fun buffer(): Buffer = this }\ninterface Source\nopen class Buffered : Source {\n    val buffer: Buffer = Buffer()\n    open fun close() {}\n}\nclass Real : Buffered() {\n    fun buffer(): Buffer = Buffer()\n    override fun close() {}\n}\nfun Source.buffer(): Buffered = Buffered()\nfun Source.flush() {}\n";
    let sink = "interface Sink\nclass File : Sink\nfun <S : Sink> S.drain(): S = this\n";
    let used = "fun run(source: Source, sink: Sink) {\n    source.buffer()\n    sink.drain()\n}\n";
    let files = [("Source.kt", source), ("Sink.kt", sink), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee);
    assert!(to("buffer")[0].0.contains(&"Source.kt:Source::buffer".to_string()));
    assert_eq!(to("drain"), [(vec!["Sink.kt:Sink::drain".to_string()], CallResult::Linked)]);
}

/// Kotlin: `post("/users")` means the overload that takes a text, and `post { .. }` the one that takes a function.
#[test]
fn a_kotlin_overload_is_the_one_that_takes_what_the_arguments_show() {
    let text = "package web\nclass Client\nclass Url\nclass Builder\ninterface Named\nfun Client.post(url: String, block: Builder.() -> Unit = {}) {}\n";
    let files = [
        ("Text.kt", text),
        ("Address.kt", "package web\nfun Client.post(url: Url, block: Builder.() -> Unit = {}) {}\n"),
        ("Built.kt", "package web\nfun Client.post(builder: Builder) {}\n"),
        ("Block.kt", "package web\nfun Client.post(block: Builder.() -> Unit) {}\n"),
        ("Item.kt", "package web\nfun <T> Client.post(item: T, block: Builder.() -> Unit = {}) {}\n"),
        ("Queue.kt", "package web\nclass E\ntypealias Name = String\nclass Queue<E> {\n    fun add(item: E) {}\n    fun add(item: E, at: Int) {}\n}\nfun load(name: Name) {}\n"),
        ("Number.kt", "package web\nfun load(id: Int) {}\n"),
        ("Use.kt", "package web\nfun run(client: Client, url: Url, queue: Queue<String>, name: Name) {\n    client.post(\"/users\") { url.toString() }\n    client.post(\"/users\")\n    client.post { url.toString() }\n    client.post(builder = made(url))\n    client.post(item = url)\n    client.post(name)\n    client.post(web.Url())\n    client.post(Other(1))\n    queue.add(\"a\")\n    load(\"a\")\n    load(1)\n    load(name)\n}\n"),
    ];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    let post = |file: &str| format!("{file}.kt:Client::post");
    // `Name` is another name for some type, and too many take one argument. A class can be below another one, but no text.
    assert_eq!(to("post"), [post("Text"), post("Text"), post("Block"), post("Built"), post("Item"), String::new(), post("Address"), format!("{},{},{}", post("Address"), post("Built"), post("Item"))]);
    assert_eq!(to("add"), ["Queue.kt:Queue::add"]);
    assert_eq!(to("load"), ["Queue.kt:load", "Number.kt:load", "Number.kt:load,Queue.kt:load"]);
}

/// Kotlin: `sink.write(content)` gives a `Bytes` when `content` is declared as one. An `Array<String>` is no text, a
/// function is not what it runs on, and many texts are not one.
#[test]
fn a_kotlin_variable_shows_which_overload_is_meant() {
    let used = "package io\nfun run(sink: Sink, content: Bytes, text: String?, args: Array<String>, configure: Config.() -> Unit, config: Config, vararg names: String) {\n    sink.write(content)\n    sink.write(text)\n    start(args)\n    start(config)\n    session(\"a\", configure)\n    session(\"a\", config)\n    start(names)\n}\n";
    let files = [
        ("Io.kt", "package io\nclass Bytes\nclass Config\nclass Sink\n"),
        ("Text.kt", "package io\nfun Sink.write(text: String) {}\nfun start(text: String) {}\n"),
        ("Bytes.kt", "package io\nfun Sink.write(bytes: Bytes) {}\n"),
        ("Array.kt", "package io\nfun start(args: Array<String>) {}\n"),
        ("Config.kt", "package io\nfun start(config: Config) {}\nfun session(name: String, config: Config) {}\n"),
        ("Block.kt", "package io\nfun session(name: String, configure: Config.() -> Unit) {}\n"),
        ("Use.kt", used),
    ];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("write"), ["Bytes.kt:Sink::write", "Text.kt:Sink::write"]);
    assert_eq!(to("start"), ["Array.kt:start", "Config.kt:start", "Array.kt:start,Config.kt:start,Text.kt:start"]);
    assert_eq!(to("session"), ["Block.kt:session,Config.kt:session", "Config.kt:session"]);
}

/// Kotlin: of the overloads that an `expect` class declares, one that cannot take the argument is not meant either.
#[test]
fn a_kotlin_argument_picks_the_overload_of_the_expect_class_too() {
    let common = "package io\nclass Bytes\nexpect class Sink {\n    fun write(bytes: Bytes)\n    fun write(raw: ByteArray)\n}\n";
    let jvm = "package io\nactual class Sink {\n    actual fun write(bytes: Bytes) {}\n    actual fun write(raw: ByteArray) {}\n}\n";
    let used = "package io\nfun run(sink: Sink, content: Bytes) {\n    sink.write(content)\n}\n";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("m/common/src/io/Sink.kt", common), ("m/jvm/src/io/Sink.kt", jvm), ("m/jvm/src/io/Use.kt", used)]);
    let symbols = store.all_symbols().unwrap();
    let to = store.all_edges().unwrap().into_iter().filter(|e| e.kind == EdgeKind::Calls && e.line == Some(3));
    let to = to.filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id)).map(|s| s.signature.clone()).collect::<Vec<_>>();
    assert!(!to.is_empty() && to.iter().all(|signature| signature.contains("Bytes")), "{to:?}");
}

/// Kotlin: of two overloads with the same types, the one that needs no default value is meant.
#[test]
fn a_kotlin_call_takes_the_overload_without_default_values() {
    let short = "package io\nfun visit(path: String) {}\nfun visit(path: String, port: Int, more: Any) {}\nfun digest(path: String, limit: Int) {}\n";
    let long = "package io\nfun visit(host: String? = null, port: Int? = null, block: () -> Unit = {}) {}\nfun digest(path: Any, limit: Int = 1, all: Boolean = true) {}\n";
    let used = "package io\nfun run(path: String, some: Any) {\n    visit(path)\n    visit(path, 80)\n    visit(given())\n    visit(path, 80, some)\n    digest(path)\n}\n";
    let files = [("Short.kt", short), ("Long.kt", long), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("visit"), ["Short.kt:visit", "Long.kt:visit", "Long.kt:visit,Short.kt:visit", "Short.kt:visit"]);
    assert_eq!(to("digest"), ["Long.kt:digest"]);
    // The old function calls the new one, not itself.
    let old = "package io\n@Deprecated(\"\", level = DeprecationLevel.HIDDEN)\nfun fetch(path: String): Int = fetch(path)\nfun fetch(path: String, limit: Int = 1): Int = limit\n";
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("Old.kt", old)]);
    let new = store.all_symbols().unwrap().into_iter().find(|s| s.start_line == 4).unwrap().id;
    assert!(store.all_edges().unwrap().iter().any(|e| e.line == Some(3) && e.dst_symbol_id == Some(new)));
}

/// Kotlin: a function that cannot take the arguments is not called, even if no other one has the name.
#[test]
fn a_guess_by_name_takes_the_arguments_too() {
    let own = "package a\ninternal fun smaller(a: Long, b: Int): Long = a\ninternal fun smaller(a: Int, b: Long): Long = b\n";
    let used = "package a\nfun run(count: Long) {\n    smaller(count, 1L)\n    smaller(count, 1)\n}\n";
    let found = links(&[("a/Own.kt", own), ("b/Use.kt", used)], "b/Use.kt", "smaller");
    assert_eq!(found[0].0, Vec::<String>::new());
    assert_eq!(found[1].0, ["a/Own.kt:smaller"]);
}

/// JS: a parameter `{ get }` is not the `get` of an object that an imported function gives. A value that is taken apart is.
#[test]
fn a_js_parameter_is_no_function_of_some_object() {
    let store = "export function make() {\n  return { pickName: (name) => name }\n}\n";
    let used = "import { make } from './store.js'\nfunction show({ pickName }) {\n  return pickName('a')\n}\nfunction run() {\n  const { pickName } = make()\n  pickName('b')\n  return show({ other: 1 })\n}\nexport { run }\n";
    let found = links(&[("store.js", store), ("use.js", used)], "use.js", "pickName");
    assert_eq!(found.iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>(), ["", "", "store.js:make::pickName"]);
}

/// Kotlin: `source.buffer()` calls the function and not the property `source.buffer`. An extension has no overrides.
/// The syntax tree has no name for this one: the type is `Source.buffer`.
#[test]
fn a_kotlin_call_means_a_function_before_a_property() {
    let source = "package io\nclass Buffer { fun buffer(): Buffer = this }\ninterface Source\nopen class Buffered : Source {\n    val buffer: Buffer = Buffer()\n    open fun close() {}\n}\nclass Real : Buffered() {\n    fun buffer(): Buffer = Buffer()\n    fun flush() {}\n    override fun close() {}\n}\nfun Source.buffer(): Buffered = Buffered()\nfun Source.flush() {}\n";
    let used = "package io\nfun run(source: Source, buffered: Buffered, real: Real) {\n    source.buffer()\n    buffered.buffer()\n    real.buffer()\n    source.flush()\n    buffered.close()\n}\n";
    let files = [("Source.kt", source), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("buffer"), ["Source.kt:Source::buffer", "Source.kt:Source::buffer", "Source.kt:Real::buffer"]);
    assert_eq!(to("flush"), ["Source.kt:Source::flush"]);
    assert_eq!(to("close"), ["Source.kt:Buffered::close,Source.kt:Real::close"]);
}

/// Kotlin: in `install(CallId) { generate { .. } }` the lambda runs on what the plugin says. The only class in reach
/// that has the member is a guess.
#[test]
fn a_kotlin_call_in_a_lambda_of_unknown_type_leads_to_the_only_member_in_reach() {
    let host = "package host\ninterface Plugin<C>\nfun <C> install(plugin: Plugin<C>, configure: C.() -> Unit) {}\n";
    let ids = "package ids\nimport host.*\nclass IdConfig {\n    fun generate(make: () -> String) {}\n    fun limit(size: Int) {}\n    fun check() {}\n}\nobject Ids : Plugin<IdConfig>\n";
    let logs = "package logs\nimport host.*\nclass LogConfig { fun limit(size: Int) {} }\nobject Logs : Plugin<LogConfig>\nfun LogConfig.check() {}\n";
    let used = "package app\nimport host.*\nimport ids.*\nimport logs.*\nfun run() {\n    install(Ids) {\n        generate { \"a\" }\n        generate(1, 2)\n        limit(1)\n        check()\n    }\n}\n";
    let files = [("Host.kt", host), ("Ids.kt", ids), ("Logs.kt", logs), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("generate"), ["Ids.kt:IdConfig::generate", ""]);
    assert_eq!(to("limit"), ["Ids.kt:IdConfig::limit,Logs.kt:LogConfig::limit"]);
    assert_eq!(to("check"), ["Logs.kt:LogConfig::check"]);
}

/// Kotlin: `{ _, _ -> .. }` is no `Handler`, which runs on a `Route` and has no parameter. Where nothing tells what
/// `x.get("a")` is called on, an extension that takes a text is no better than one that does not.
#[test]
fn a_kotlin_lambda_with_two_names_is_for_a_function_with_two_parameters() {
    let web = "package web\nclass Route\nclass Client\ntypealias Handler = suspend Route.() -> Unit\nfun Route.options(body: Handler) {}\nfun Client.options(block: Client.() -> Unit) {}\nfun Client.fetch(url: String) {}\nfun Route.fetch(body: Handler) {}\n";
    let host = "package host\nimport web.*\ninterface Plugin<C>\nfun <C> install(plugin: Plugin<C>, configure: C.() -> Unit) {}\nfun install(name: String, configure: Route.() -> Unit) {}\n";
    let cache = "package cache\nimport host.*\nclass CacheConfig { fun options(provider: (Int, Int) -> Unit) {} }\nobject Cache : Plugin<CacheConfig>\n";
    let used = "package app\nimport web.*\nimport host.*\nimport cache.*\nfun run(all: Unknown) {\n    install(Cache) {\n        options { _, _ -> 1 }\n    }\n    all.first().fetch(\"a\")\n}\n";
    let files = [("Web.kt", web), ("Host.kt", host), ("Cache.kt", cache), ("Use.kt", used)];
    assert_eq!(links(&files, "Use.kt", "options"), [(vec!["Cache.kt:CacheConfig::options".to_string()], CallResult::Guessed)]);
    assert_eq!(links(&files, "Use.kt", "fetch"), [(Vec::new(), CallResult::NoType)]);
}

/// Kotlin: a class with many functions of a name that take the arguments: no extension of another class is meant.
#[test]
fn a_kotlin_lambda_on_a_class_with_many_overloads_means_none_of_another_class() {
    let form = "package form\nclass Provider\nclass Form {\n    fun add(key: String, value: String) {}\n    fun add(key: String, value: Int) {}\n    fun add(key: String, value: Long) {}\n    fun add(key: String, value: Provider) {}\n    fun add(key: String, value: List<String>) {}\n}\nfun form(build: Form.() -> Unit) {}\n";
    let other = "package form\nclass Values\nfun Values.add(key: String, value: Values) {}\n";
    let used = "package form\nfun run() {\n    form {\n        add(\"a\", some())\n        add(\"a\", Provider())\n        add(\"a\", \"b\")\n    }\n}\n";
    let found = links(&[("Form.kt", form), ("Values.kt", other), ("Use.kt", used)], "Use.kt", "add");
    let one = |to: usize| (vec!["Form.kt:Form::add".to_string(); to], CallResult::Linked);
    assert_eq!(found, [(Vec::new(), CallResult::Capped), one(1), one(1)]);
}

/// Kotlin: a method of an object sees the locals of the function around it, also in a lambda.
#[test]
fn a_kotlin_object_sees_the_locals_of_the_function_around_it() {
    let source = "package io\ninterface Source { fun read() }\ninterface Sink { fun read() }\nfun <T> limited(block: () -> T): T = block()\nclass Slow {\n    fun source(from: Source): Source {\n        return object : Source {\n            override fun read() {\n                limited { from.read() }\n            }\n        }\n    }\n    fun sink(from: Sink): Sink {\n        return object : Sink {\n            override fun read() {\n                limited { from.read() }\n            }\n        }\n    }\n}\n";
    let found: Vec<_> = links(&[("Slow.kt", source)], "Slow.kt", "read").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(found, ["Slow.kt:Source::read", "Slow.kt:Sink::read"]);
}

/// Kotlin: `pipe.source` has the type that the `Pipe` in scope gives it, not the class of that name in a test.
#[test]
fn a_kotlin_property_is_that_of_the_class_in_scope() {
    let pipe = "package io\ninterface Source { fun read() }\nclass Buffered { fun read() {} }\nclass Pipe(size: Long) {\n    val source: Source = object : Source { override fun read() {} }\n}\n";
    let factory = "package io\nclass FactoryTest {\n    class Pipe(var source: Buffered)\n    fun make(pipe: Pipe) { pipe.source.read() }\n}\n";
    let used = "package io\nclass PipeTest {\n    fun test() {\n        val pipe = Pipe(6)\n        val source = pipe.source\n        source.read()\n    }\n}\n";
    let files = [("src/Pipe.kt", pipe), ("src/test/FactoryTest.kt", factory), ("src/test/PipeTest.kt", used)];
    assert_eq!(link(&files, "src/test/PipeTest.kt", "read"), ["src/Pipe.kt:Source::read"]);
    assert_eq!(link(&files, "src/test/FactoryTest.kt", "read"), ["src/Pipe.kt:Buffered::read"]);
}

/// Kotlin: the type of a name in a test says nothing about that name in other code. A library's type can have an
/// extension under another name.
#[test]
fn a_kotlin_name_in_a_test_gives_no_type_to_other_code() {
    let files = [
        ("src/Files.kt", "package files\nopen class Files { open fun find() {} }\nclass Resources(private val roots: List<Pair<Files, Int>>) : Files() {\n    override fun find() {\n        for ((files, base) in roots) {\n            files.find()\n        }\n    }\n}\n"),
        ("src/Disk.kt", "package disk\nimport files.*\nclass Disk(val files: Files)\n"),
        ("src/test/ResourcesTest.kt", "package files\nclass ResourcesTest {\n    private val files = make() as Resources\n    fun test() { files.find() }\n}\n"),
        ("src/Sockets.kt", "package net\nimport java.net.Socket\nfun Socket.opened() {}\n"),
        ("src/Socket.kt", "package net\ninterface Socket\n"),
        ("src/Use.kt", "package net\nimport java.net.Socket as JavaSocket\nfun run(java: JavaSocket, own: Socket) {\n    java.opened()\n}\n"),
    ];
    assert_eq!(link(&files, "src/Files.kt", "find"), ["src/Files.kt:Files::find"]);
    assert_eq!(link(&files, "src/test/ResourcesTest.kt", "find"), ["src/Files.kt:Resources::find"]);
    assert_eq!(link(&files, "src/Use.kt", "opened"), ["src/Sockets.kt:Socket::opened"]);
}

/// Kotlin: a property without a written type has the type of its value, and overloads that give different types are
/// told apart by the member that is called next. Two classes with a member of the name prove nothing.
#[test]
fn a_kotlin_value_has_the_type_that_its_value_and_the_next_member_show() {
    let util = "package io.util\nimport io.*\nobject Util {\n    fun randomSource(size: Int): Source = Buffer()\n}\n";
    let io = concat!(
        "package io\ninterface Source { fun read() }\ninterface Sink { fun read() }\nclass Bytes { fun read() {} }\n",
        "class Buffer {\n    fun read() {}\n    fun write(from: Bytes): Buffer = this\n    fun write(from: Bytes, start: Int, end: Int): Bytes = from\n    fun flush() {}\n}\n",
        "class Engine { fun ignite() {}\n fun cool() {} }\nclass Turbine { fun brake() {}\n fun cool() {} }\n",
        "class Machine { val drive: Engine = Engine() }\nclass Plant { val drive: Turbine = Turbine() }\n",
        "fun <T> limited(block: () -> T): T = block()\nfun other(): Sink? = null\n",
    );
    let used = concat!(
        "package app\nimport io.*\nimport io.util.Util.randomSource\nclass Reader(private val machines: Machines) {\n",
        "    private val source = randomSource(4)\n    private val sink = missing(4)\n",
        "    fun values() {\n        source.read()\n        sink.read()\n    }\n",
        "    fun overloads(from: Bytes) {\n        Buffer().write(from).flush()\n        Buffer().write(from).read()\n        val made = Buffer().write(from)\n        made.flush()\n    }\n",
        "    fun likely() {\n        machines.first().drive.ignite()\n        machines.first().drive.cool()\n    }\n",
        "    fun locals() {\n        limited {\n            val source = other()\n            source.read()\n        }\n        limited { source.read() }\n    }\n}\n",
    );
    let files = [("Util.kt", util), ("Io.kt", io), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("read"), ["Io.kt:Source::read", "", "", "Io.kt:Sink::read", "Io.kt:Source::read"]);
    assert_eq!(to("flush"), ["Io.kt:Buffer::flush", "Io.kt:Buffer::flush"]);
    assert_eq!(to("ignite"), ["Io.kt:Engine::ignite"]);
    assert_eq!(to("cool"), [""]);
}

/// Kotlin: a plain call in an extension means a member of the type, also of one that it inherits from in another file,
/// or another extension of them. `fun <S : Page> S.show()` is one of `Page`.
#[test]
fn a_kotlin_extension_calls_the_members_of_its_type_by_their_name() {
    let page = "package web\nopen class Header {\n    fun part(name: String) {}\n    fun close() {}\n}\nclass Page : Header() {\n    fun show() {}\n}\nclass Other {\n    fun part(name: String) {}\n    fun close() {}\n    fun stray() {}\n}\nfun Header.charset() {}\nfun Other.charset() {}\n";
    let used = "package app\nimport web.*\nfun Page.render() {\n    part(\"a\")\n    close()\n    charset()\n    show()\n    stray()\n}\nfun <P : Page> P.print() { show() }\nfun run(page: Page) { page.print() }\n";
    let files = [("web/Page.kt", page), ("app/Use.kt", used)];
    let to = |callee: &str| links(&files, "app/Use.kt", callee).into_iter().map(|(to, result)| (to.join(","), result == CallResult::Linked)).collect::<Vec<_>>();
    let sure = |name: &str| (format!("web/Page.kt:{name}"), true);
    assert_eq!(to("part"), [sure("Header::part")]);
    assert_eq!(to("close"), [sure("Header::close")]);
    assert_eq!(to("charset"), [sure("Header::charset")]);
    assert_eq!(to("show"), [sure("Page::show"), sure("Page::show")]);
    assert_eq!(to("print"), [("app/Use.kt:Page::print".to_string(), true)]);
    // No member of another class is meant, the only one of its name or not.
    assert!(!to("stray")[0].1);
}

/// Kotlin: `import web.Hash.Companion.sha` brings a member of the companion, which a plain call then means.
#[test]
fn a_kotlin_member_that_is_imported_is_called_by_its_name() {
    let hash = "package web\nclass Hash {\n    companion object {\n        fun sha(text: String) {}\n        fun md(text: String) {}\n    }\n}\nclass Sum {\n    companion object { fun sha(text: String) {} }\n}\n";
    let used = "package app\nimport web.Hash.Companion.sha\nimport web.Sum\nfun run() { sha(\"a\") }\n";
    assert_eq!(links(&[("Hash.kt", hash), ("Use.kt", used)], "Use.kt", "sha"), [(vec!["Hash.kt:Hash::sha".to_string()], CallResult::Linked)]);
}

/// Kotlin: `this` in `when (this) { is Text -> .. }` is a `Text`, and in the value of a property it is an object of the
/// class around it or of the type that the property extends. An extension in a class sees the class too.
#[test]
fn a_kotlin_check_and_a_property_say_what_this_is() {
    let body = "package web\nopen class Body {\n    class Text : Body() {\n        fun read() {}\n        fun size() {}\n    }\n    class File : Body() {\n        fun read() {}\n        fun size() {}\n    }\n}\nclass Copy { fun read() {}\n fun size() {}\n fun head() {} }\nopen class Site { fun head() {} }\n";
    let used = concat!(
        "package app\nimport web.*\nfun Body.load() {\n    when (this) {\n        is Body.Text -> read()\n        is Body.File -> launch { read() }\n    }\n",
        "    if (this is Body.Text) { size() } else { size() }\n}\n",
        "class Home : Site() {\n    val top = head()\n    val low get() = head()\n    init { head() }\n    val String.title get() = head()\n    fun show() {}\n    fun String.print() { show() }\n}\n",
        "val Home.first get() = show()\n",
    );
    let files = [("Body.kt", body), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, result)| if result == CallResult::Linked { to.join(",") } else { "?".to_string() }).collect::<Vec<_>>();
    assert_eq!(to("read"), ["Body.kt:Body::Text::read", "Body.kt:Body::File::read"]);
    assert_eq!(to("size"), ["Body.kt:Body::Text::size", "?"]);
    assert_eq!(to("head")[..3], ["Body.kt:Site::head", "Body.kt:Site::head", "Body.kt:Site::head"]);
    assert_eq!(to("show"), ["Use.kt:Home::show", "Use.kt:Home::show"]);
}

/// Kotlin: a plain call in a lambda means a member of what the lambda runs on before one of the class around it. The
/// signature of `build: Site.() -> Unit = {}` is cut at the brace. `forEach` runs on nothing.
#[test]
fn a_kotlin_call_in_a_lambda_is_on_what_the_lambda_runs_on() {
    let site = "package web\nclass Site {\n    fun add(name: String) {}\n    fun drop(name: String) {}\n}\nclass Pipe { fun flush() {}\n fun close() {} }\nfun site(name: String, build: Site.() -> Unit = {}) {}\nfun plain(block: () -> Unit) {}\n";
    let used = concat!(
        "package app\nimport web.*\nclass SiteTest {\n    fun add(name: String) {}\n    fun flush() {}\n",
        "    fun run(names: List<String>, pipe: Pipe) {\n        site(\"a\") { add(\"b\") }\n        site(\"a\") {\n            val made = drop(\"b\")\n            names.forEach { drop(it) }\n        }\n",
        "        plain { add(\"b\") }\n        add(\"b\")\n        pipe.apply { flush() }\n        with(pipe) { flush() }\n        pipe.let { flush() }\n    }\n}\n",
    );
    let files = [("Site.kt", site), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee).into_iter().map(|(to, result)| if result == CallResult::Linked { to.join(",") } else { "?".to_string() }).collect::<Vec<_>>();
    assert_eq!(to("add"), ["Site.kt:Site::add", "Use.kt:SiteTest::add", "Use.kt:SiteTest::add"]);
    assert_eq!(to("drop"), ["Site.kt:Site::drop", "Site.kt:Site::drop"]);
    assert_eq!(to("flush"), ["Site.kt:Pipe::flush", "Site.kt:Pipe::flush", "Use.kt:SiteTest::flush"]);
}

/// Kotlin: a plain call in an extension reaches the overrides, as `sink.close()` does. In the class itself it is its own.
#[test]
fn a_kotlin_call_in_an_extension_reaches_the_overrides() {
    let sink = "package io\ninterface Sink { fun close() }\nclass FileSink : Sink {\n    override fun close() {}\n    fun stop() { close() }\n}\n";
    let used = "package io\nfun Sink.done() { close() }\nfun end(sink: Sink) { sink.close() }\n";
    let files = [("Sink.kt", sink), ("Use.kt", used)];
    let both = (vec!["Sink.kt:FileSink::close".to_string(), "Sink.kt:Sink::close".to_string()], CallResult::Linked);
    assert_eq!(links(&files, "Use.kt", "close"), [both.clone(), both]);
    assert_eq!(links(&files, "Sink.kt", "close"), [(vec!["Sink.kt:FileSink::close".to_string()], CallResult::Linked)]);
}

/// Kotlin: `Token.Config` is not the `Config` of another class, and what the lambda of another `install` runs on is no
/// type for this one when the file does not import it.
#[test]
fn a_kotlin_lambda_runs_on_the_class_of_the_whole_name() {
    let token = "package auth\nclass Token {\n    class Config {\n        fun scheme(name: String) {}\n    }\n}\nclass Basic {\n    class Config {\n        fun scheme(name: String) {}\n    }\n}\nfun token(build: Token.Config.() -> Unit) {}\n";
    let host = "package host\ninterface Plugin<C>\nfun <C> install(plugin: Plugin<C>, configure: C.() -> Unit = {}) {}\n";
    let json = "package json\nclass JsonConfig { fun ignore(name: String) {} }\nclass Json { fun install(name: String, configure: JsonConfig.() -> Unit = {}) {} }\n";
    let text = "package text\nimport host.*\nclass TextConfig { fun ignore(name: String) {} }\nobject Text : Plugin<TextConfig>\n";
    let used = "package app\nimport auth.*\nimport host.*\nimport text.*\nfun run() {\n    token { scheme(\"a\") }\n    install(Text) { ignore(\"a\") }\n}\n";
    let files = [("Auth.kt", token), ("Host.kt", host), ("Json.kt", json), ("Text.kt", text), ("Use.kt", used)];
    assert_eq!(links(&files, "Use.kt", "scheme"), [(vec!["Auth.kt:Token::Config::scheme".to_string()], CallResult::Linked)]);
    assert_eq!(links(&files, "Use.kt", "ignore"), [(vec!["Text.kt:TextConfig::ignore".to_string()], CallResult::Guessed)]);
}

/// Kotlin: `sink` in `class Zip(sink: Sink) { val sink = Buffered(sink) }` is the property, also in `init { .. }`.
#[test]
fn a_kotlin_property_hides_the_parameter_that_it_is_made_of() {
    let io = "package io\ninterface Sink { fun close() }\nclass Buffer { fun put(a: Int) {} }\nclass Other { fun put(a: Int) {} }\nclass Buffered(val from: Sink) {\n    val buffer: Buffer = Buffer()\n    fun close() {}\n}\n";
    let zip = "package io\nclass Zip(sink: Sink, val last: Sink) {\n    private val sink = Buffered(sink)\n    init {\n        this.sink.buffer.apply { put(1) }\n    }\n    fun end() {\n        sink.close()\n        last.close()\n    }\n}\n";
    let files = [("Io.kt", io), ("Zip.kt", zip)];
    let to = |callee: &str| links(&files, "Zip.kt", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("close"), ["Io.kt:Buffered::close", "Io.kt:Sink::close"]);
    assert_eq!(to("put"), ["Io.kt:Buffer::put"]);
}

/// Kotlin: `reply` in a lambda is the local of its own overload, whatever another overload of the function has.
#[test]
fn a_kotlin_local_in_a_lambda_is_that_of_its_own_overload() {
    let web = "package web\nclass Reply\nfun Reply.body(): Int = 1\nfun wrap(block: () -> Int): Int = block()\n";
    let page = concat!(
        "package web\nclass Page {\n    fun open(): Reply = Reply()\n    fun body(): Int {\n        val reply = open()\n        return 1\n    }\n",
        "    fun body(size: Int): Int {\n        val reply: Reply = open()\n        return wrap { reply.body() }\n    }\n",
        "    fun body(size: Int, last: Int): Int {\n        return wrap { body(size) }\n    }\n}\n",
    );
    let to: Vec<_> = links(&[("Web.kt", web), ("Page.kt", page)], "Page.kt", "body").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(to, ["Web.kt:Reply::body", "Page.kt:Page::body"]);
}

/// Kotlin: `broken.inflate()` gives what `fun Source.inflate(): Buffer` says when the class is a `Source` and has no
/// `inflate` of its own.
#[test]
fn a_kotlin_class_has_the_extensions_of_its_base() {
    let io = "package io\ninterface Source\nclass Buffer { fun take() {} }\nclass Other { fun take() {} }\nfun Source.inflate(): Buffer = Buffer()\nclass Broken : Source\nclass Own : Source { fun inflate(): Other = Other() }\n";
    let used = "package io\nfun run() {\n    val broken = Broken()\n    val first = broken.inflate()\n    first.take()\n    val own = Own()\n    own.inflate().take()\n}\n";
    let to: Vec<_> = links(&[("Io.kt", io), ("Use.kt", used)], "Use.kt", "take").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(to, ["Io.kt:Buffer::take", "Io.kt:Other::take"]);
}

/// Kotlin: `build` in `fun Route.route(build: Route.() -> Unit)` runs on a `Route`, also when nothing says what `route` is
/// called on. In `fun <T> T.tap(build: (T) -> Unit)` it gets what `tap` is called on.
#[test]
fn a_kotlin_lambda_runs_on_the_type_that_the_function_extends() {
    let web = concat!(
        "package web\nopen class Pipe\nclass App : Pipe()\ninterface Route {\n    fun install(name: String)\n}\nclass Desk {\n    fun install(name: String) {}\n}\nfun Pipe.install(name: String) {}\n",
        "fun App.routing(build: Route.() -> Unit) {}\nfun Route.route(path: String, build: Route.() -> Unit) {}\nfun <T> T.tap(build: (T) -> Unit) {}\n",
    );
    let used = "package web\nfun App.start(desk: Desk) {\n    install(\"a\")\n    routing {\n        route(\"/a\") {\n            route(\"/b\") { install(\"b\") }\n        }\n    }\n    desk.tap { it.install(\"c\") }\n}\n";
    let to: Vec<_> = links(&[("Web.kt", web), ("Use.kt", used)], "Use.kt", "install").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(to, ["Web.kt:Pipe::install", "Web.kt:Route::install", "Web.kt:Desk::install"]);
}

/// Kotlin: how two classes of a library are related is not known. The extension that the file has in its package is
/// meant when it is one of a library type, not when it is one of a class of the repo or of several types.
#[test]
fn a_kotlin_library_class_has_the_extension_of_the_package() {
    let io = concat!(
        "package io\nimport java.io.File\nimport java.io.InputStream\nactual typealias Closeable = java.io.Closeable\nclass Sink\n",
        "fun <T : Closeable?, R> T.use(block: (T) -> R): R = block(this)\nfun Sink.drain() {}\n",
        "fun File.source(): Int = 1\nfun InputStream.source(): Int = 1\nfun File.sink(): Int = 1\nfun InputStream.sink(): Int = 1\n",
    );
    let used = concat!(
        "package io\nimport java.io.ByteArrayInputStream\nimport java.util.zip.ZipOutputStream\nfun run(out: java.io.OutputStream, bytes: ByteArray) {\n",
        "    ZipOutputStream(out).use { it.close() }\n    ZipOutputStream(out).drain()\n    ByteArrayInputStream(bytes).source()\n    ZipOutputStream(out).sink()\n}\n",
    );
    let files = [("Io.kt", io), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee)[0].0.join(",");
    assert_eq!(to("use"), "Io.kt:Closeable::use");
    assert_eq!(to("source"), "Io.kt:InputStream::source");
    assert_eq!((to("drain"), to("sink")), (String::new(), String::new()));
}

/// Kotlin: `messages[0].text()` is on an element, not on the list, and no extension is meant by its name alone.
#[test]
fn a_kotlin_element_has_not_the_type_of_its_list() {
    let mail = "package mail\nclass Message { fun text(): Int = 1 }\nclass Box { fun size(): Int = 1\n    operator fun get(at: Int): Message = Message() }\nclass Queue\nfun Queue.join() {}\nfun read(): List<Message> = listOf()\n";
    let used = "package mail\nfun run(box: Box, jobs: List<Any>) {\n    val messages = read()\n    messages[0].text()\n    box[0].size()\n    box.size()\n    jobs[0].join()\n}\n";
    let files = [("Mail.kt", mail), ("Use.kt", used)];
    let to = |callee: &str| links(&files, "Use.kt", callee);
    assert_eq!(to("text")[0].0, ["Mail.kt:Message::text"]);
    assert_eq!(to("size")[1], (vec!["Mail.kt:Box::size".to_string()], CallResult::Linked));
    assert_ne!(to("size")[0].1, CallResult::Linked);
    assert!(to("join")[0].0.is_empty());
}

/// C++: of two functions of a name in the included headers a call means the one that takes its arguments, so
/// `pool.Get(1).Hash()` still has a type. When both do, it can be each of them.
#[test]
fn a_cpp_name_in_two_headers_is_the_one_that_takes_the_arguments() {
    let pool = "#pragma once\nstruct Tx { int Hash() { return 1; } };\nstruct Pool {\n    Tx Get(int id) { return Tx(); }\n    Tx Put(int id) { return Tx(); }\n};\n";
    let orphans = "#pragma once\n#include \"pool.h\"\nstruct Orphans { virtual int Get(int id, int peer) = 0; virtual int Put(int id) = 0; };\n";
    let used = "#include \"pool.h\"\n#include \"orphans.h\"\nvoid run() {\n    access(1)->Get(1);\n    access(1)->Put(1);\n}\n";
    let files = [("pool.h", pool), ("orphans.h", orphans), ("use.cpp", used)];
    let to = |callee: &str| links(&files, "use.cpp", callee)[0].0.clone();
    assert_eq!(to("Get"), ["pool.h:Pool::Get"]);
    assert_eq!(to("Put"), ["orphans.h:Orphans::Put", "pool.h:Pool::Put"]);
}

/// JS: two tests have their own `function done() {}`, and each call means the one of its own block. One inside of it
/// is recursive, and one outside of both means the function of the file.
#[test]
fn a_js_function_in_a_block_is_that_of_the_block() {
    let source = concat!(
        "function done () {}\ntest('a', () => {\n  function done () {\n    done()\n  }\n  run(() => {\n    done()\n  })\n  list([done])\n})\n",
        "test('b', () => {\n  function done () {}\n  done()\n})\ntest('c', () => {\n  done()\n})\n",
    );
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("a.test.js", source)]);
    let symbols = store.all_symbols().unwrap();
    let mut to: Vec<_> = store.all_edges().unwrap().into_iter().filter(|e| e.src_file_id == e.dst_file_id && e.dst_symbol_id.is_some())
        .map(|e| (e.line.unwrap(), symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id).unwrap().start_line)).collect();
    to.sort();
    to.dedup();
    assert_eq!(to, [(4, 3), (7, 3), (9, 3), (13, 12), (16, 1)]);
}

/// JS: the `get()` of a property is no `app.get()`. An object that a function gives has a real `get()`.
#[test]
fn a_js_getter_of_a_property_is_no_method_of_the_object() {
    let app = "function app () {\n  const app = { ready () {} }\n  Object.defineProperties(app, {\n    port: { get () { return 1 } },\n    host: { get () { return 2 } },\n    path: { get () { return 3 } }\n  })\n  Object.defineProperty(app, 'url', { get () { return 4 } })\n  new Proxy(app, { get (from, name) { return from[name] } })\n  return app\n}\nmodule.exports = app\n";
    let used = "const app = require('./app')\napp.get('/')\napp.ready()\n";
    let store = "function store () {\n  return { get () { return 1 } }\n}\nmodule.exports = store\n";
    let read = "const store = require('./store')\nstore().get()\n";
    let files = [("app.js", app), ("use.js", used), ("store.js", store), ("read.js", read)];
    assert!(links(&files, "use.js", "get")[0].0.is_empty());
    assert_eq!(links(&files, "read.js", "get")[0].0, ["store.js:store::get"]);
    assert_eq!(links(&files, "use.js", "ready")[0].0, ["app.js:app::app::ready"]);
    // Where it is written is no use of it.
    let class = "class Pass {\n  constructor () {\n    Object.defineProperty(this, 'on', {\n      set (on) { this._on = on }\n    })\n  }\n}\nmodule.exports = Pass\n";
    assert_eq!(callers(&[("pass.js", class)], "Pass::constructor::set"), Vec::<String>::new());
}

/// JS: `get: function _get () {}` in an object that a function gives is `app.get()`, as `get () {}` is. One in the options
/// of a call, or in an object that stays in the function, is not found by its name.
#[test]
fn a_js_function_in_an_entry_of_an_object_is_its_method() {
    let app = "function app () {\n  const app = {\n    get: function _get () { return load() },\n    post: () => 1,\n    size: 1\n  }\n  const own = { stop: () => 4 }\n  listen({ close: () => 2 })\n  return app\n}\nfunction load () {}\nfunction send (mail) { mail.post() }\nconst make = () => ({ open: () => 3 })\nfunction late () {\n  const api = { halt: () => 5 }\n  if (load()) {\n    return api\n  }\n  api.halt()\n  post()\n}\nmodule.exports = app\n";
    let used = "const app = require('./app')\napp().get('/')\napp().post('/')\napp().close()\npost()\n";
    let files = [("app.js", app), ("use.js", used)];
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &files);
    let mut names: Vec<_> = store.all_symbols().unwrap().into_iter().filter(|s| s.kind == SymbolKind::Method).map(|s| s.qualified_name).collect();
    names.sort();
    assert_eq!(names, ["app::app::get", "app::app::post", "app::close", "app::own::stop", "late::api::halt", "make::open"]);
    assert_eq!(links_in(&store, "app.js", "halt")[0].0, ["app.js:late::api::halt"]);
    assert_eq!(links_in(&store, "use.js", "get")[0].0, ["app.js:app::app::get"]);
    assert_eq!(links_in(&store, "use.js", "post")[0].0, ["app.js:app::app::post"]);
    assert!(links_in(&store, "use.js", "close")[0].0.is_empty());
    // Nothing says that `mail` is an `app()`, and `post()` is called on nothing.
    assert!(links_in(&store, "app.js", "post").iter().all(|(to, _)| to.is_empty()));
    assert!(links_in(&store, "use.js", "post")[1].0.is_empty());
    assert_eq!(callers(&files, "load"), ["app::app::get", "late"]);
}

/// JS: `api.stop()` in the function that names the object is the `stop` in it, but `api[key].stop()` is on something else.
#[test]
fn a_js_object_is_known_where_it_is_made() {
    let made = "const key = 1\nfunction made () {\n  const api = { stop: () => 5, quit () {}, [key]: new Set() }\n  api.stop()\n  api.quit()\n  api[key].stop()\n  on(() => { api.stop() })\n  return api\n}\n";
    let files = [("made.js", made)];
    let to = |callee: &str| links(&files, "made.js", callee).into_iter().map(|(to, _)| to.join(",")).collect::<Vec<_>>();
    assert_eq!(to("stop"), ["made.js:made::api::stop", "", "made.js:made::api::stop"]);
    assert_eq!(to("quit"), ["made.js:made::api::quit"]);
}

/// JS: `const app = make()` is the object that the function `make` gives. With a declared type it is one of that type.
#[test]
fn a_js_value_is_what_the_function_that_made_it_gives() {
    let app = "function app () {\n  const app = { get: function _get () {}, ready () {} }\n  return app\n}\nmodule.exports = app\n";
    let other = "class Cache {\n  get () {}\n}\nmodule.exports = Cache\n";
    let used = "const make = require('./app')\nconst Cache = require('./cache')\nfunction run (map) {\n  const app = make({ a: 1 })\n  app.get('/')\n  make().get('/')\n  map.get(1)\n  new Cache().get()\n}\n";
    let typed = "interface Shown { get(): void }\nfunction made(): Shown {\n  return { get() {} }\n}\nconst it = made()\nit.get()\n";
    let files = [("app.js", app), ("cache.js", other), ("use.js", used), ("typed.ts", typed)];
    let to: Vec<_> = links(&files, "use.js", "get").into_iter().map(|(to, _)| to.join(",")).collect();
    assert_eq!(to, ["app.js:app::app::get", "app.js:app::app::get", "", "cache.js:Cache::get"]);
    assert_eq!(links(&files, "typed.ts", "get")[0].0, ["typed.ts:Shown::get", "typed.ts:made::get"]);
}

/// JS: `require('..')` opens the `main` of the `package.json` there, `require('./part')` first of all the file `part.js`.
#[test]
fn a_js_folder_is_the_main_file_of_its_package() {
    let give = |name: &str| format!("function {name} () {{}}\nmodule.exports = {{ {name} }}\n");
    let (app, index, part, inner, built) = (give("start"), give("start"), give("cut"), give("cut"), give("pack"));
    let files = [
        ("package.json", "{\"main\": \"lib/app.js\"}"),
        ("lib/app.js", app.as_str()),
        ("index.js", index.as_str()),
        ("part/package.json", "{\"main\": \"inner\"}"),
        ("part/inner.js", inner.as_str()),
        ("part.js", part.as_str()),
        ("built/package.json", "{\"main\": \"./dist/pack.js\"}"),
        ("built/src/pack.js", built.as_str()),
        ("test/a.js", "const { start } = require('..')\nconst { cut } = require('../part')\nconst { pack } = require('../built')\nstart()\ncut()\npack()\n"),
    ];
    let to = |name: &str| links(&files, "test/a.js", name)[0].0.join(",");
    assert_eq!([to("start"), to("cut"), to("pack")], ["lib/app.js:start", "part.js:cut", "built/src/pack.js:pack"]);
    // Without a `package.json` it is the `index.js`.
    assert_eq!(links(&files[2..], "test/a.js", "start")[0].0, ["index.js:start"]);
}

/// Ruby: a base with its path is no class of that last name elsewhere. A base from outside the repo is none at all.
#[test]
fn a_ruby_base_is_the_class_of_its_whole_path() {
    let files = [
        ("lib/grape/api.rb", "module Grape\n  class API\n    def mount\n    end\n  end\n  class Base\n    def close\n    end\n  end\nend\n"),
        ("bench/a.rb", "class API < Grape::API\n  def run\n    mount\n  end\nend\n"),
        ("bench/b.rb", "class API < Grape::API\nend\nclass Row < ActiveRecord::Base\n  def run\n    close\n  end\nend\nmodule Grape\n  class Own < Base\n    def run\n      close\n    end\n  end\nend\n"),
    ];
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &files);
    let (files, symbols) = (store.all_files().unwrap(), store.all_symbols().unwrap());
    let name = |id: Option<i64>| {
        let symbol = symbols.iter().find(|s| Some(s.id) == id).unwrap();
        format!("{}:{}", files.iter().find(|f| f.id == symbol.file_id).unwrap().path, symbol.qualified_name)
    };
    let edges = store.all_edges().unwrap();
    let mut bases: Vec<_> = edges.iter().filter(|e| e.kind == EdgeKind::Inherits).map(|e| (name(e.src_symbol_id), name(e.dst_symbol_id))).collect();
    bases.sort();
    let api = "lib/grape/api.rb:Grape::API".to_string();
    assert_eq!(bases, [
        ("bench/a.rb:API".to_string(), api.clone()),
        ("bench/b.rb:API".to_string(), api),
        ("bench/b.rb:Grape::Own".to_string(), "lib/grape/api.rb:Grape::Base".to_string()),
    ]);
    let close = links_in(&store, "bench/b.rb", "close");
    assert!(close[0].0.is_empty() && close[1].0 == ["lib/grape/api.rb:Grape::Base::close"], "{close:?}");
}

/// Ruby: `Hash.new` is that of Ruby where no class of that name can be seen.
#[test]
fn a_ruby_class_of_the_language_is_none_of_another_namespace() {
    let files = [
        ("lib/params/hash.rb", "module Grape\n  module Params\n    class Hash\n    end\n    class Row\n    end\n  end\nend\n"),
        ("lib/types.rb", "module Grape\n  class Types\n    def all\n      Hash.new { 1 }\n    end\n    def row\n      Row.new\n    end\n  end\nend\n"),
        ("lib/params/use.rb", "module Grape\n  module Params\n    class Use\n      def all\n        Hash.new\n      end\n    end\n  end\nend\n"),
        ("lib/below.rb", "class Below\n  include Grape::Params\n  def all\n    Hash.new\n  end\nend\n"),
    ];
    let hash = vec!["lib/params/hash.rb:Grape::Params::Hash".to_string()];
    assert_eq!(links(&files, "lib/types.rb", "Hash"), [(vec![], CallResult::Outside)]);
    assert_eq!(links(&files, "lib/types.rb", "Row")[0].0, ["lib/params/hash.rb:Grape::Params::Row"]);
    assert_eq!(links(&files, "lib/params/use.rb", "Hash")[0].0, hash);
    assert_eq!(links(&files, "lib/below.rb", "Hash")[0].0, hash);
}

/// Ruby: `new` in a method of a class makes an object of it.
#[test]
fn a_ruby_new_without_a_class_is_that_of_the_class_around_it() {
    let files = [
        ("lib/row.rb", "class Row\n  def self.of(x)\n    new(x)\n  end\n  def initialize(x)\n    @x = x\n  end\nend\n"),
        ("lib/again.rb", "class Row\n  def self.empty\n    row = new\n    row\n  end\n  def copy\n    self.class.new(1)\n  end\nend\n"),
        ("lib/below.rb", "class Below < Row\n  class << self\n    def of(x)\n      self.new(x)\n    end\n  end\nend\n"),
        ("lib/plain.rb", "class Plain\n  def self.of\n    new\n  end\nend\n"),
        ("lib/change.rb", "class Change\n  attr_reader :new\n  def initialize(new)\n    @new = new\n  end\n  def show\n    new\n  end\nend\n"),
        ("lib/helper.rb", "module Helper\n  def make\n    new\n  end\nend\n"),
    ];
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &files);
    let (paths, symbols, edges) = (store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let made = |from: &str, line| {
        let from = paths.iter().find(|f| f.path == from).unwrap().id;
        let to = edges.iter().filter(|e| e.kind == EdgeKind::Calls && e.src_file_id == from && e.line == Some(line));
        let mut to: Vec<_> = to.map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id).unwrap().qualified_name.as_str()).collect();
        to.sort();
        to
    };
    assert_eq!(made("lib/row.rb", 3), ["Row", "Row::initialize"]);
    assert_eq!(made("lib/again.rb", 3), ["Row", "Row::initialize"]);
    assert_eq!(made("lib/again.rb", 7), ["Row", "Row::initialize"]);
    assert_eq!(made("lib/below.rb", 4), ["Below", "Row::initialize"]);
    assert_eq!(made("lib/plain.rb", 3), ["Plain"]);
    assert_eq!(made("lib/change.rb", 7), ["Change::new"]);
    assert_eq!(made("lib/helper.rb", 3), Vec::<&str>::new());
}

/// Ruby: a class with its own `def self.new` is made by that, and by `super` in it. The `def new` of a controller is no such method.
#[test]
fn a_ruby_class_with_its_own_new_is_made_by_it() {
    let files = [
        ("lib/team.rb", "class Team\n  def self.new(x)\n    super\n  end\n  def self.of(x)\n    new(x)\n  end\n  def initialize(x)\n  end\n  def copy\n    self.class.new(1)\n  end\nend\n"),
        ("lib/below.rb", "class Below < Team\n  def self.of\n    new(2)\n  end\nend\n"),
        ("lib/small.rb", "class Small < Team\n  def initialize(x)\n  end\nend\n"),
        ("lib/use.rb", "class Use\n  def all\n    Team.new(1)\n    Below.new(1)\n    Guard.new(1)\n    Page.new(1)\n    App.new(1)\n    Plug.new(1)\n    Small.new(1)\n  end\nend\n"),
        ("lib/guard.rb", "module Guard\n  def self.new(app)\n    app\n  end\nend\n"),
        ("lib/page.rb", "class Page\n  def initialize(x)\n  end\n  def new\n  end\nend\n"),
        ("lib/app.rb", "class App\n  def initialize(x)\n  end\n  class << self\n    alias new! new\n    def new(x)\n      new!(x)\n    end\n  end\nend\n"),
        ("lib/plug.rb", "class Plug\n  include Guard\n  def initialize(x)\n  end\nend\n"),
    ];
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &files);
    let (paths, symbols, edges) = (store.all_files().unwrap(), store.all_symbols().unwrap(), store.all_edges().unwrap());
    let made = |from: &str, line| {
        let from = paths.iter().find(|f| f.path == from).unwrap().id;
        let to = edges.iter().filter(|e| e.kind == EdgeKind::Calls && e.src_file_id == from && e.line == Some(line));
        let mut to: Vec<_> = to.map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id).unwrap().qualified_name.as_str()).collect();
        to.sort();
        to
    };
    assert_eq!(made("lib/team.rb", 6), ["Team::new"]);
    assert_eq!(made("lib/team.rb", 3), ["Team::initialize"]);
    assert_eq!(made("lib/team.rb", 11), ["Team::new"]);
    assert_eq!(made("lib/below.rb", 3), ["Team::new"]);
    assert_eq!(made("lib/use.rb", 3), ["Team", "Team::new"]);
    assert_eq!(made("lib/use.rb", 4), ["Below", "Team::new"]);
    assert_eq!(made("lib/use.rb", 5), ["Guard::new"]);
    assert_eq!(made("lib/use.rb", 6), ["Page", "Page::initialize"]);
    assert_eq!(made("lib/use.rb", 7), ["App", "App::new"]);
    assert_eq!(made("lib/app.rb", 7), ["App::initialize"]);
    assert_eq!(made("lib/use.rb", 8), ["Plug", "Plug::initialize"]);
    assert_eq!(made("lib/use.rb", 9), ["Small", "Small::initialize", "Team::new"]);
}

/// Ruby: two groups of a spec have their own `def add`, and a call means the one of the nearest group around it.
#[test]
fn a_ruby_method_in_a_block_is_that_of_the_block() {
    let source = concat!(
        "describe 'a' do\n  def add(x)\n    x\n  end\n  it 'adds' do\n    add(1)\n  end\n",
        "  context 'b' do\n    def add(x)\n      add(x - 1) if x > 0\n    end\n    it 'adds' do\n      add(2)\n    end\n  end\nend\n",
        "describe 'c' do\n  def add(x)\n  end\n  it 'adds' do\n    add(3)\n  end\nend\n",
    );
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("a_spec.rb", source)]);
    let symbols = store.all_symbols().unwrap();
    let mut to: Vec<_> = store.all_edges().unwrap().into_iter().filter(|e| e.kind == EdgeKind::Calls)
        .map(|e| (e.line.unwrap(), symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id).unwrap().start_line)).collect();
    to.sort();
    assert_eq!(to, [(6, 2), (10, 9), (13, 9), (21, 18)]);
}

/// A class of a script in Python makes no class of the Rust type with its name. TypeScript and JavaScript share theirs.
#[test]
fn a_class_of_another_language_is_no_class_here() {
    let rust = concat!(
        "use std::process::Command;\npub struct TestCommand {\n    cmd: Command,\n}\nimpl TestCommand {\n",
        "    pub fn stdout(&mut self) -> String {\n        self.cmd.stdout(1);\n        String::new()\n    }\n}\n",
    );
    let python = ("bench/run.py", "class Command:\n    def add(self):\n        pass\n");
    for files in [vec![("src/util.rs", rust)], vec![("src/util.rs", rust), python]] {
        assert_eq!(links(&files, "src/util.rs", "stdout"), [(vec![], CallResult::Outside)], "{}", files.len());
    }
    let js = [
        ("store.ts", "export class Store {\n  open() {}\n}\n"),
        ("use.js", "import { Store } from './store';\nconst store = new Store();\nstore.open();\n"),
    ];
    assert_eq!(links(&js, "use.js", "open")[0].0, ["store.ts:Store::open"]);
}

/// A JS parameter with a capital letter is likely the class of its name, but it can also be a module.
#[test]
fn a_js_parameter_with_a_capital_letter_may_be_the_class_of_its_name() {
    let files = [
        ("tangents.js", "export function generate(a) {\n  return a;\n}\n"),
        ("editor.js", "export class Editor {\n  static make() {}\n}\n"),
        ("use.js", "function compute(geometry, Mikk) {\n  return Mikk.generate(geometry);\n}\nfunction add(Editor) {\n  Editor.make();\n  mixin(Editor);\n}\n"),
    ];
    let found = links(&files, "use.js", "generate");
    assert!(found[0].0.is_empty() && !matches!(found[0].1, CallResult::Outside), "{found:?}");
    assert_eq!(links(&files, "use.js", "make")[0].0, ["editor.js:Editor::make"]);
}
