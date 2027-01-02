//! Q20: what the commands print of the things the index knows.

use ripgraph::graph::ImpactOptions;
use ripgraph::model::ImpactDirection;
use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use serde_json::Value;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn index(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    tmp
}

fn dead(root: &Path, include_exported: bool) -> Value {
    let answer = ripgraph::run_dead_with_limit(root, None, include_exported, None, 0, OutputFormat::Json, false).unwrap();
    serde_json::from_str(&answer).unwrap()
}

/// The names in a list of `dead`.
fn listed(answer: &Value, list: &str) -> Vec<String> {
    let mut names: Vec<String> =
        answer[list].as_array().unwrap().iter().map(|e| e["symbol"]["qualified_name"].as_str().unwrap().to_string()).collect();
    names.sort();
    names
}

#[test]
fn unused_exported_code_is_a_list_of_its_own() {
    let tmp = index(&[
        (
            "src/Tools.cs",
            "public class Tools {\n    public int Used() { return Hidden2(); }\n    public int Spare() { return 2; }\n    private int Hidden() { return 3; }\n    private int Hidden2() { return 3; }\n    public int OnlyTested() { return 4; }\n}\n",
        ),
        ("src/Program.cs", "new Tools().Used();\n"),
        ("tests/ToolsTests.cs", "class ToolsTests {\n    void Works() { new Tools().OnlyTested(); }\n}\n"),
    ]);
    let answer = dead(tmp.path(), false);
    assert_eq!(listed(&answer, "unused"), ["Tools::Hidden"]);
    assert_eq!(listed(&answer, "exported_unused"), ["Tools::Spare"]);
    assert_eq!(listed(&answer, "test_only"), [""; 0]);

    // Asked for, they are like all others.
    let answer = dead(tmp.path(), true);
    assert_eq!(listed(&answer, "unused"), ["Tools::Hidden", "Tools::Spare"]);
    assert_eq!(listed(&answer, "exported_unused"), [""; 0]);
    assert_eq!(listed(&answer, "test_only"), ["Tools::OnlyTested"]);

    let text = |format| ripgraph::run_dead(tmp.path(), None, false, None, format, false).unwrap();
    let xml = text(OutputFormat::Xml);
    assert!(xml.contains("exported_unused=\"1\""), "{xml}");
    let (_, section) = xml.split_once("<exported_unused ").unwrap();
    assert!(section.split_once("</exported_unused>").unwrap().0.contains("Tools::Spare (method)"), "{xml}");
    assert!(text(OutputFormat::Markdown).contains("### Exported, but Nothing in This Repository Uses It (showing 1/1)\n- `src/Tools.cs:L3-3` `Tools::Spare` (method)"));
}

#[test]
fn code_that_is_used_without_its_name_is_not_called_unused() {
    let tmp = index(&[
        (
            "src/box.hpp",
            "struct Box {\n  ~Box() { }\n  operator bool() const { return true; }\n  bool operator==(const Box& o) const { return true; }\n  int spare() { return 1; }\n};\ninline int use() { Box b; return b ? 1 : 0; }\n",
        ),
        ("src/meter.c", "typedef struct Meter_ {\n  int a;\n} Meter;\nstruct Gauge {\n  int b;\n};\nint read_it(Meter* m) { return m->a; }\n"),
        (
            "src/Texts.cs",
            "public static class Texts {\n    public static string Loud(this string s) { return s; }\n}\npublic static class Numbers {\n    public static int Twice(this int n) { return n; }\n}\npublic class Shop {\n    public string Name() { return \"a\".Loud(); }\n}\n",
        ),
        ("src/Program.cs", "class Program {\n    static void Main() { }\n}\n"),
        ("src/Empty.java", "class Empty {\n    private Object readResolve() { return null; }\n    private Object readAgain() { return null; }\n}\n"),
        ("src/Bag.php", "<?php\nclass Bag {\n    public function __get($name) { return 1; }\n    public function get2($name) { return 1; }\n}\n"),
        ("src/Lines.swift", "@resultBuilder struct Lines {\n    static func buildBlock(_ lines: String...) -> String { \"\" }\n    static func buildLine(_ line: String) -> String { \"\" }\n}\n"),
    ]);
    let answer = dead(tmp.path(), false);
    let mut names = listed(&answer, "unused");
    names.extend(listed(&answer, "exported_unused"));
    // A destructor, a conversion, an operator, the tag of a typedef, a class whose extension method is called, the class
    // that the program starts in, methods that the language looks for.
    let in_cpp = ["Box::~Box", "Box::operator bool() const", "Box::operator==", "Meter_"];
    for used in in_cpp.iter().chain(&["Texts", "Texts::Loud", "Program", "Empty::readResolve", "Bag::__get", "Lines::buildBlock"]) {
        assert!(!names.contains(&used.to_string()), "{used} in {names:?}");
    }
    let named_alike = ["Empty::readAgain", "Bag::get2", "Lines::buildLine"];
    for unused in ["Box::spare", "Gauge", "Numbers", "Numbers::Twice", "Shop::Name"].iter().chain(&named_alike) {
        assert!(names.contains(&unused.to_string()), "{unused} not in {names:?}");
    }
}

#[test]
fn an_enum_is_not_written_with_its_own_methods() {
    let tmp = index(&[
        ("src/Mode.java", "enum Mode {\n    ON;\n    private Object readResolve() { return null; }\n}\n"),
        ("src/Level.kt", "enum class Level {\n    LOW;\n    private fun writeReplace(): Any = LOW\n}\n"),
        ("src/Sound.java", "class Sound {\n    enum Kind { A }\n    private void readObject(Object in) { }\n}\n"),
    ]);
    assert_eq!(listed(&dead(tmp.path(), true), "unused"), ["Level", "Level::writeReplace", "Mode", "Mode::readResolve", "Sound", "Sound::Kind"]);
}

#[test]
fn what_no_code_can_call_is_not_called_unused() {
    let tmp = index(&[
        (
            "src/box_cases.cc",
            "TYPED_TEST_P(BoxTest, IsFull) {\n  int a = 1;\n}\nBENCHMARK_DEFINE_F(BoxMark, Fill)(State& state) {\n  int b = 1;\n}\nstatic int LOUD(int a) { return a; }\n",
        ),
        ("src/box.hpp", "struct Box {\n  static int size(int a) = delete; // unused\n  static int width(int a) =delete;\n  static int depth(int a) { return a; }\n};\n"),
    ]);
    assert_eq!(listed(&dead(tmp.path(), true), "unused"), ["Box", "Box::depth", "LOUD"]);
}

#[test]
fn a_function_that_is_given_to_other_code_is_not_called_unused() {
    let tmp = index(&[
        (
            "src/conn.rs",
            "pub struct Conn;\n\n#[uniffi::export(\n    async_runtime = \"tokio\",\n)]\nimpl Conn {\n    /// Tells it.\n    pub fn register_observer(&self) {}\n}\n\nimpl Conn {\n    #[inline]\n    pub fn spare(&self) {}\n}\n\n#[pyfunction]\nfn add_it() {}\n\n#[no_mangle]\npub extern \"C\" fn conn_open() {}\n\n#[must_use]\n#[tracing::instrument]\nfn left() -> i32 { 1 }\n\n#[tauri::command]\nfn greet() {}\n",
        ),
        ("src/tests.rs", "#[test]\nfn greets() {\n    crate::conn::greet();\n}\n"),
        (
            "src/Conf.java",
            "class Conf {\n    @Bean(\"main\") Object source() { return null; }\n    @DoNotCall(\"Only for scripts.\")\n    @JsMethod(name = \"of\")\n    static int jsOf(int a) { return a; }\n    @org.acme.GetMapping(\"/a\") Object page() { return null; }\n    @Nullable @VisibleForTesting Object peek() { return null; }\n    Object last() {\n        return new Object() { @Subscribe void on() {} };\n    }\n}\n",
        ),
        ("src/Api.kt", "@JsExport\nfun shown(): Int = 1\n\n@Deprecated(\"old\")\nfun hidden(): Int = 1\n"),
    ]);
    let answer = dead(tmp.path(), true);
    assert_eq!(listed(&answer, "unused"), ["Conf", "Conf::last", "Conf::peek", "Conn::spare", "hidden", "left"]);
    assert_eq!(listed(&answer, "test_only"), [""; 0]);
    // The same for a part of the repository.
    let part = ripgraph::run_dead_with_limit(tmp.path(), Some("src/conn.rs"), true, None, 0, OutputFormat::Json, false).unwrap();
    assert_eq!(listed(&serde_json::from_str(&part).unwrap(), "unused"), ["Conn::spare", "left"]);
}

#[test]
fn a_use_that_no_parser_sees_counts() {
    let long_spec = format!("describe Api do\n{}  it do\n    use Chunked\n  end\nend\n", "  it { expect(1).to eq(1) }\n".repeat(400));
    let tmp = index(&[
        ("web/player.ts", "export function usePlayer() {\n  return 1;\n}\nexport function useOther() {\n  return 2;\n}\n"),
        ("web/Player.vue", "<script setup>\nimport { usePlayer } from './player'\nconst p = usePlayer()\n</script>\n"),
        ("lib/chunked.rb", "class Chunked\nend\n"),
        ("spec/api_spec.rb", &long_spec),
        ("README.md", "Call `useOther()`.\n"),
        ("web/notes.ts", "/**\n * {@link useOther} is the best.\n */\nexport const x = 1; // useOther\n"),
    ]);
    // A template, and a test far down in a large file. The README and comments only talk about it.
    assert_eq!(listed(&dead(tmp.path(), false), "exported_unused"), ["useOther"]);
}

#[test]
fn another_function_with_the_name_is_no_use() {
    let cache = "class Cache {\n    int size() { return count(); }\n    private static RuntimeException failed() { return null; }\n    private static int count() { return 1; }\n    private Object onLoad() { return null; }\n}\n";
    let tmp = index(&[
        ("src/Cache.java", cache),
        ("src/Table.java", &cache.replace("Cache", "Table")),
        ("src/Texts.kt", "fun String.shorten(): String = this\nfun stub() = 1\nfun twice(n: Int) = twice(n, 2)\n"),
        ("src/Lists.kt", "fun List<Int>.shorten(): Int = 1\nfun stub() = 2\nfun twice(n: Int, m: Int) = n * m\n"),
        ("migrations/one.ts", "export function upgrade() {\n  return step();\n}\nfunction step() {\n  return 1;\n}\nfunction never() {\n  return 1;\n}\n"),
        ("migrations/two.ts", "export function upgrade() {\n  return 1;\n}\nfunction never() {\n  return 2;\n}\n"),
    ]);
    let answer = dead(tmp.path(), true);
    let mut names = listed(&answer, "unused");
    names.retain(|n| !["Cache", "Table", "Cache::size", "Table::size"].contains(&n.as_str()));
    // Something outside can ask each class for its `onLoad` and each file for its `upgrade`.
    assert_eq!(names, ["Cache::failed", "List::shorten", "Table::failed", "never", "never", "shorten", "stub", "stub", "twice"]);
}

#[test]
fn minified_code_is_not_audited() {
    let bundle = format!("function aa(){{return 1}}{}\n", "var b=1;".repeat(400));
    let tmp = index(&[("lib/bundle.js", &bundle), ("lib/plain.js", "function aa2() {\n  return 1;\n}\n")]);
    let answer = dead(tmp.path(), false);
    assert_eq!(listed(&answer, "unused"), ["aa2"]);
}

fn impact(root: &Path, symbol: &str, direction: ImpactDirection, include_tests: bool, format: OutputFormat) -> String {
    let symbols = [symbol.to_string()];
    let none = ClassifierBackend::None;
    ripgraph::run_multi_impact(root, &symbols, None, 1, 10, 100_000, none, format, false, include_tests, direction).unwrap()
}

/// The direct callees as `line name`.
fn callees(root: &Path, symbol: &str, include_tests: bool) -> Vec<String> {
    let answer: Value = serde_json::from_str(&impact(root, symbol, ImpactDirection::Callees, include_tests, OutputFormat::Json)).unwrap();
    let chains = answer["report"]["forward_chains"].as_array().unwrap();
    let mut found: Vec<String> = chains
        .iter()
        .map(|chain| {
            let (from, to) = chain.as_str().unwrap().split_once(" -> ").unwrap();
            let name = to.split_once(" (").unwrap().0.split_once(':').unwrap().1;
            format!("{} {name}", from.rsplit_once(":L").unwrap().1)
        })
        .collect();
    found.sort();
    let names: std::collections::HashSet<&str> = found.iter().map(|c| c.split_once(' ').unwrap().1).collect();
    assert_eq!(answer["report"]["forward_hop1"], names.len());
    found
}

#[test]
fn the_related_types_are_the_same_each_time() {
    let tmp = index(&[(
        "a.swift",
        "struct One {\n  enum Kind { case a }\n}\nstruct Two {\n  enum Kind { case b }\n}\nstruct Three {\n  enum Kind { case c }\n}\nfunc use(k: Kind) { }\n",
    )]);
    let answer = || impact(tmp.path(), "use", ImpactDirection::Callers, false, OutputFormat::Json);
    let first = answer();
    assert!(first.contains("\"One::Kind\""), "{first}");
    assert!((0..20).all(|_| answer() == first));
}

#[test]
fn callees_in_tests_are_listed_or_counted() {
    let tmp = index(&[
        ("src/app.py", "from tests.helper import fake\n\ndef run():\n    fake()\n    real()\n\ndef real():\n    pass\n"),
        ("tests/helper.py", "def fake():\n    pass\n"),
        ("tests/test_app.py", "from tests.helper import fake\n\ndef test_run():\n    fake()\n"),
    ]);
    let of_run = |include_tests| callees(tmp.path(), "src/app.py:run", include_tests);
    assert_eq!(of_run(false), ["5 real"]);
    assert_eq!(of_run(true), ["4 fake", "5 real"]);
    assert_eq!(callees(tmp.path(), "tests/test_app.py:test_run", false), ["4 fake"]);

    let text = |include_tests| impact(tmp.path(), "src/app.py:run", ImpactDirection::Callees, include_tests, OutputFormat::Xml);
    assert!(text(false).contains("(+1 direct callees in test code; pass --include-tests to list them)"), "{}", text(false));
    assert!(!text(true).contains("in test code"), "{}", text(true));
}

#[test]
fn the_callees_of_a_type_in_several_files_are_in_the_order_of_the_files() {
    let part = |name: &str| format!("extension Page {{\n  var {name}: Int {{ make{name}() }}\n}}\nfunc make{name}() -> Int {{ 1 }}\n");
    let tmp = index(&[("page.swift", "struct Page {\n}\n"), ("one.swift", &part("One")), ("two.swift", &part("Two"))]);
    // `one.swift` gets another place in the index.
    for text in [format!("{}// more\n", part("One")), part("One")] {
        fs::write(tmp.path().join("one.swift"), text).unwrap();
        ripgraph::index_repo(tmp.path(), 0, false).unwrap();
    }
    let answer: Value = serde_json::from_str(&impact(tmp.path(), "Page", ImpactDirection::Callees, false, OutputFormat::Json)).unwrap();
    let of = |file, name| format!("[hop1] {file}:Page::{name}:L2 -> {file}:make{name} (L4-4)");
    assert_eq!(answer["report"]["forward_chains"], serde_json::json!([of("one.swift", "One"), of("two.swift", "Two")]));
}

#[test]
fn a_call_in_a_part_of_a_class_has_the_file_of_the_part() {
    let tool = "static class Tool {\n    public static int One() { return 1; }\n    public static int Two() { return 2; }\n}\n";
    let tmp = index(&[
        ("src/Tool.cs", tool),
        ("src/Page.cs", "partial class Page {\n    int a = 1;\n    int b = Tool.One();\n}\n"),
        ("src/Page.More.cs", "partial class Page {\n    int c = Tool.Two();\n    int d = Tool.One();\n    int Run() { return Tool.Two(); }\n}\n"),
    ]);
    let answer: Value = serde_json::from_str(&impact(tmp.path(), "src/Page.cs:Page", ImpactDirection::Callees, false, OutputFormat::Json)).unwrap();
    let of = |file, line, name, at| format!("[hop1] {file}:Page:L{line} -> src/Tool.cs:Tool::{name} (L{at}-{at})");
    // Both files have a call on line 3.
    let calls = [of("src/Page.More.cs", 2, "Two", 3), of("src/Page.More.cs", 3, "One", 2), of("src/Page.cs", 3, "One", 2)];
    assert_eq!(answer["report"]["forward_chains"], serde_json::json!(calls));
}

#[test]
fn a_class_in_a_function_has_its_own_callees() {
    let tmp = index(&[
        (
            "tests_of.py",
            "def make(n):\n    return n\n\ndef mark(c):\n    return c\n\ndef outer():\n    make(1)\n\n    @mark\n    class Shelf:\n        a = make(2)\n\n        def go(self):\n            return make(3)\n\n    make(4)\n    return Shelf\n",
        ),
        ("desk.ts", "function make(n: number) {\n  return n;\n}\nexport function outer2() {\n  make(1);\n  class Desk {\n    a = make(2);\n    go() {\n      return make(3);\n    }\n  }\n  return make(4) ? Desk : null;\n}\n"),
    ]);
    assert_eq!(callees(tmp.path(), "Shelf", false), ["10 mark", "12 make"]);
    assert_eq!(callees(tmp.path(), "Desk", false), ["7 make"]);
    // The function runs them too, when it makes the class.
    assert_eq!(callees(tmp.path(), "outer", false), ["10 mark", "12 make", "17 make", "8 make"]);
}

#[test]
fn what_is_behind_the_body_of_a_c_type_is_no_code_of_it() {
    let tmp = index(&[
        ("src/pairs.c", "int *make(int n) { return 0; }\nvoid fill(void) {\n  struct Pair {\n    int a;\n  } *pairs = make(2);\n}\n"),
        ("src/local.cc", "int give(int n) { return n; }\nint run() {\n  struct Local {\n    int a = give(1);\n  } local = {give(2)};\n  return local.a;\n}\n"),
    ]);
    assert_eq!(callees(tmp.path(), "Pair", false), [""; 0]);
    assert_eq!(callees(tmp.path(), "fill", false), ["5 make"]);
    assert_eq!(callees(tmp.path(), "Local", false), ["4 give"]);
}

#[test]
fn a_function_that_calls_itself_is_its_own_callee() {
    let tmp = index(&[("a.py", "def walk(n):\n    if n:\n        walk(n - 1)\n    stop()\n\ndef stop():\n    pass\n")]);
    assert_eq!(callees(tmp.path(), "walk", false), ["3 walk", "4 stop"]);
    assert_eq!(callees(tmp.path(), "stop", false), [""; 0]);
}

#[test]
fn a_class_has_the_callees_of_its_constructors_and_fields() {
    let tmp = index(&[
        (
            "A.java",
            "class Page {\n    static final Page ONE = new Page();\n    Tool tool = Tool.make();\n    { Tool.block(); }\n    Page() { Tool.start(); }\n    void run() { Tool.run(); }\n    static class Inner { Tool t = Tool.inner(); }\n}\nclass Tool {\n    static Tool make() { return null; }\n    static void block() { }\n    static void start() { }\n    static void run() { }\n    static Tool inner() { return null; }\n}\n",
        ),
        ("other/A.java", "package other;\nclass Page {\n    Page() { Other.stop(); }\n}\nclass Other { static void stop() { } }\n"),
        ("b.hpp", "int make();\nint run();\nstruct Box {\n  Box();\n  int a = make();\n  int go() { return run(); }\n};\n"),
        ("b.cpp", "#include \"b.hpp\"\nint make() { return 1; }\nint run() { return 1; }\nint start() { return 1; }\nBox::Box() { start(); }\n"),
        ("c.php", "<?php\nclass Cart {\n    public function __construct() { $this->load(); }\n    private function load() { $this->read(); }\n    private function read() {}\n}\n"),
        ("d.ts", "import { Mark, make, run } from './e';\nmake();\n@Mark({\n  of: make(),\n})\nexport class Desk {\n  a = make();\n  constructor() { make(); }\n  @Mark(1)\n  go() { run(); }\n}\nexport const desk = make();\n"),
        ("e.ts", "export function Mark(o: any) { return (c: any) => c; }\nexport function make() { return 1; }\nexport function run() { return 1; }\n"),
        ("g.py", "import lib\n\n@lib.of.cases([1])\ndef check():\n    pass\n"),
        ("h.py", "class Suite:\n    def cases(self):\n        pass\n"),
        ("f.py", "def mark(c):\n    return c\n\ndef make():\n    return 1\n\n@mark\nclass Shelf:\n    a = make()\n\n    @mark\n    def __init__(self):\n        make()\n"),
    ]);
    let of = |class: &str| callees(tmp.path(), class, false);
    assert_eq!(of("A.java:Page"), ["2 Page", "2 Page::Page", "3 Tool::make", "4 Tool::block", "5 Tool::start"]);
    assert_eq!(of("other/A.java:Page"), ["3 Other::stop"]);
    assert_eq!(of("b.hpp:Box"), ["5 make", "5 start"]);
    assert_eq!(of("c.php:Cart"), ["3 Cart::load"]);
    assert_eq!(of("d.ts:Desk"), ["3 Mark", "4 make", "7 make", "8 make"]);
    assert_eq!(of("d.ts:desk"), ["12 make"]);
    assert_eq!(of("f.py:Shelf"), ["7 mark", "9 make"]);
    // The decorators of a method are its own. One that only shares its name with a method is not listed.
    assert_eq!(of("d.ts:Desk::go"), ["10 run", "9 Mark"]);
    assert_eq!(of("f.py:Shelf::__init__"), ["11 mark", "13 make"]);
    assert_eq!(of("g.py:check"), [""; 0]);

    let text = |class, direction| impact(tmp.path(), class, direction, false, OutputFormat::Xml);
    let line = "Callees of the constructors and of the code outside of the methods. Ask for a method to get its own.";
    assert!(text("A.java:Page", ImpactDirection::Callees).contains(line));
    assert!(text("f.py:Shelf", ImpactDirection::Callees).contains("Callees of the code outside of the methods. Ask"));
    assert!(text("A.java:Tool", ImpactDirection::Callees).contains("outside of the methods: none found."));
    assert!(!text("A.java:Page", ImpactDirection::Callers).contains("Callees"));
}

/// The functions of each circle, and the calls of the shortest one.
fn call_cycles(root: &Path, include_tests: bool) -> Vec<(Vec<String>, Vec<String>)> {
    let answer: Value = serde_json::from_str(&ripgraph::run_call_cycles(root, include_tests, OutputFormat::Json, false).unwrap()).unwrap();
    let texts = |list: &Value, text: fn(&Value) -> String| list.as_array().unwrap().iter().map(text).collect();
    let function = |f: &Value| format!("{}:{} {}", f["file"].as_str().unwrap(), f["line"], f["symbol"].as_str().unwrap());
    let step = |s: &Value| format!("{} -> {} at {}", s["from"].as_str().unwrap(), s["to"].as_str().unwrap(), s["line"]);
    let cycles = answer["cycles"].as_array().unwrap();
    assert_eq!(answer["count"], cycles.len());
    cycles.iter().map(|c| (texts(&c["functions"], function), texts(&c["shortest_circle"], step))).collect()
}

fn functions_in_cycles(files: &[(&str, &str)]) -> Vec<Vec<String>> {
    call_cycles(index(files).path(), false).into_iter().map(|(functions, _)| functions).collect()
}

#[test]
fn functions_that_call_each_other_in_a_circle() {
    let tmp = index(&[
        ("a.py", "from b import atom\n\ndef expr(s):\n    expr(s)\n    return term(s)\n\ndef term(s):\n    return atom(s) or atom(s)\n"),
        ("b.py", "import a\nfrom a import expr, term\n\ndef atom(s):\n    if s:\n        return expr(s)\n    return term(s)\n"),
        ("c.py", "from a import expr\n\ndef parse(s):\n    return expr(s)\n\ndef walk(n):\n    walk(n - 1)\n"),
        ("test_a.py", "def test_one():\n    test_two()\n\ndef test_two():\n    test_one()\n"),
    ]);
    let circle = (
        ["a.py:3 expr", "a.py:7 term", "b.py:4 atom"].map(String::from).to_vec(),
        ["term -> atom at 8", "atom -> term at 7"].map(String::from).to_vec(),
    );
    // `parse` only leads there, and `walk` calls only itself.
    assert_eq!(call_cycles(tmp.path(), false), [circle.clone()]);
    let with_tests = call_cycles(tmp.path(), true);
    assert_eq!(with_tests.len(), 2);
    assert_eq!(with_tests[0], circle);
    assert_eq!(with_tests[1].0, ["test_a.py:1 test_one", "test_a.py:4 test_two"]);

    let text = |format| ripgraph::run_cycles(tmp.path(), "function", format, false).unwrap();
    assert!(text(OutputFormat::Xml).contains("circle=\"term:8 -> atom:7 -> term\">\n    a.py:3 expr\n"), "{}", text(OutputFormat::Xml));
    assert!(text(OutputFormat::Markdown).contains("1. (3 functions) `term:8 -> atom:7 -> term`\n"), "{}", text(OutputFormat::Markdown));
}

#[test]
fn a_call_that_fits_several_overloads_closes_no_circle() {
    let copy = "class Copy {\n  static long copy(In in, Out out) { return copy(in, out, 8); }\n  static long copy(In in, Out out, int size) { return copy(in, out, new byte[size]); }\n  static long copy(In in, Out out, byte[] buffer) { return in.read(buffer); }\n}\n";
    assert!(functions_in_cycles(&[("Copy.java", copy)]).is_empty());
    let filter = "abstract class Filter {\n  boolean accept(File file) { return accept(file.getParentFile(), file.getName()); }\n  boolean accept(File dir, String name) { return accept(new File(dir, name)); }\n}\n";
    assert_eq!(functions_in_cycles(&[("Filter.java", filter)]), [["Filter.java:2 Filter::accept", "Filter.java:3 Filter::accept"]]);
}

#[test]
fn two_overloads_that_call_each_other_each_time_close_no_circle() {
    // The `min` of two `Long`s is none of the repo.
    let kotlin = "package app\n\nimport lib.*\n\nfun least(a: Long, b: Int): Long = least(a, b.toLong())\n\nfun least(a: Int, b: Long): Long = least(a.toLong(), b)\n\nfun use(): Long = least(1, 2L)\n";
    // Both go to a third, which is in the library.
    let swift = "import Library\n\nextension FileSystem {\n    func create(at root: RootPath, files: String...) {\n        self.create(at: LibraryPath(root), files: files)\n    }\n    func create(at root: RootPath, files: [String]) {\n        self.create(at: LibraryPath(root), files: files)\n    }\n}\n";
    // By the number of their arguments each of these two can only mean the other: a subclass has one of them.
    let java = "abstract class Filter {\n  boolean accept(File file) { return accept(file.getParentFile(), file.getName()); }\n  boolean accept(File dir, String name) { return accept(new File(dir, name)); }\n  long size(File file) { return size(file.toPath()); }\n  long size(Path path) { return path.length(); }\n}\n";
    // No overloads: one is of the class and one of its objects.
    let ruby = "class Endpoint\n  def self.call(env)\n    compile!.call(env)\n  end\n\n  def call(env)\n    @app.call(env)\n  end\nend\n";
    let tmp = index(&[("src/Least.kt", kotlin), ("Sources/App/Files.swift", swift), ("src/Filter.java", java), ("lib/endpoint.rb", ruby)]);
    let circles: Vec<Vec<String>> = call_cycles(tmp.path(), false).into_iter().map(|(functions, _)| functions).filter(|f| !f[0].starts_with("lib/")).collect();
    assert_eq!(circles, [["src/Filter.java:2 Filter::accept", "src/Filter.java:3 Filter::accept"]]);

    let text = |symbol: &str| impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Xml);
    let possible = [
        ("src/Least.kt:5", "least (L7-7): L7 [match=name]\n"),
        ("src/Least.kt:7", "least (L5-5): L5 [match=name]\n"),
        ("Sources/App/Files.swift:4", "FileSystem::create (L7-9): L8 [match=name]\n"),
        ("Sources/App/Files.swift:7", "FileSystem::create (L4-6): L5 [match=name]\n"),
    ];
    // `size` of a path calls nothing, and a class method of Ruby is no overload.
    let sure = [("src/Filter.java:5", "Filter::size (L4-4): L4\n"), ("lib/endpoint.rb:6", "Endpoint::call (L2-4): L3\n")];
    for (symbol, caller) in possible.into_iter().chain(sure) {
        assert!(text(symbol).contains(caller), "{}", text(symbol));
    }
}

#[test]
fn a_guess_by_the_name_closes_no_circle() {
    let ruby = "class Error\n  def call(env)\n    respond(env)\n  end\n\n  def respond(env)\n    @app.call(env)\n  end\n\n  def one\n    two\n  end\n\n  def two\n    self.one\n  end\nend\n";
    assert_eq!(functions_in_cycles(&[("error.rb", ruby)]), [["error.rb:10 Error::one", "error.rb:14 Error::two"]]);
}

#[test]
fn a_circle_in_c_goes_through_the_function_of_each_platform() {
    let files = [
        ("step.h", "int eval_node(int n);\nint reduce_node(int n);\n"),
        ("eval.c", "#include \"step.h\"\nint eval_node(int n) {\n  return reduce_node(n);\n}\n"),
        (
            "reduce.c",
            "#include \"step.h\"\n#ifdef __linux__\nstatic int step(int n) {\n  return eval_node(n - 1);\n}\n#else\nstatic int step(int n) {\n  return eval_node(n - 2);\n}\n#endif\nint reduce_node(int n) {\n  return n ? step(n) : 0;\n}\n",
        ),
    ];
    // `eval_node` and `reduce_node` are in another file each, where only their name leads: it is the only one.
    assert_eq!(functions_in_cycles(&files), [["eval.c:2 eval_node", "reduce.c:3 step", "reduce.c:7 step", "reduce.c:11 reduce_node"]]);
}

#[test]
fn constructors_on_one_line_are_not_the_same_function() {
    let php = "<?php\nclass A {\n  function __construct($b) { $b->run(); }\n}\nclass B {\n  function __construct() { $this->run(); }\n  function run() { return new A(new B()); }\n}\n";
    assert_eq!(functions_in_cycles(&[("a.php", php)]), [["a.php:6 B::__construct", "a.php:7 B::run"]]);
}

/// `target` with 30 callers in one file, each with a caller in a file of its own, and tests that reach it by a helper.
fn many_callers() -> TempDir {
    let functions: String = (0..30).map(|i| format!("def middle{i}():\n    target()\n\n")).collect();
    let middle = format!("from core import target\n\n{functions}");
    let top: Vec<(String, String)> = (0..30).map(|i| (format!("top{i}.py"), format!("import middle\n\ndef top{i}():\n    middle.middle{i}()\n"))).collect();
    let mut files: Vec<(&str, &str)> = top.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    files.extend([
        ("core.py", "def target():\n    pass\n\ndef lonely():\n    pass\n\ndef user():\n    lonely()\n"),
        ("middle.py", &middle),
        ("main.py", "import middle\nimport top1\n\nmiddle.middle29()\n\ndef both():\n    middle.middle1()\n    top1.top1()\n"),
        ("tests/helper.py", "import middle\n\ndef prepare():\n    middle.middle28()\n"),
        ("tests/test_core.py", "from helper import prepare\n\ndef test_core():\n    prepare()\n"),
    ]);
    index(&files)
}

fn full_impact(root: &Path, symbol: &str, full: bool, budget: usize, format: OutputFormat) -> String {
    let options = ImpactOptions { full, ..ImpactOptions::new(3) };
    ripgraph::run_multi_impact_with_options(root, &[symbol.to_string()], None, options, 10, budget, false, ClassifierBackend::None, format, false).unwrap()
}

/// The rows of the caller list: the function, its lines, and the lines of its calls.
fn caller_rows(root: &Path, symbol: &str) -> Vec<String> {
    let answer: Value = serde_json::from_str(&impact(root, symbol, ImpactDirection::Callers, false, OutputFormat::Json)).unwrap();
    let files = answer["report"]["all_hop1_files"].as_array().unwrap().iter();
    let rows = files.flat_map(|file| file["groups"].as_array().unwrap());
    rows.map(|row| format!("{} {} {}", row["caller_qname"].as_str().unwrap(), row["def_lines"], row["call_lines"])).collect()
}

#[test]
fn each_calling_function_has_a_row_of_its_own() {
    let tmp = index(&[
        ("Log.java", "class Log {\n    static void write(int n) {}\n}\n"),
        ("Copier.java", "class Copier {\n    static void copy(int a) {\n        Log.write(a);\n        Log.write(1);\n    }\n    static void copy(int a, int b) { Log.write(b); }\n}\n"),
        ("core.py", "class Core:\n    pass\n"),
        ("main.py", "from core import Core\n\ndef start():\n    return 1\n"),
        ("more.py", "import core\n\ncore.Core()\n\ndef start():\n    return core.Core()\n\ncore.Core()\n"),
    ]);
    assert_eq!(caller_rows(tmp.path(), "Log::write"), ["Copier::copy [2,5] [3,4]", "Copier::copy [6,6] [6]"]);
    assert_eq!(caller_rows(tmp.path(), "Core"), ["<import> null [1]", "<module> null [3,8]", "start [5,6] [6]"]);
}

#[test]
fn a_function_is_one_of_its_own_callers() {
    let tmp = index(&[
        (
            "src/walk.js",
            "export function walk(n) {\n  const next = () => walk(n - 1);\n  return n > 2 ? next() : walk(0);\n}\nexport function start() {\n  return walk(3);\n}\n",
        ),
        ("tests/fold.test.js", "function fold(n) {\n  return n ? fold(n - 1) : 0;\n}\nfunction twice(n) {\n  return fold(n) + fold(n);\n}\n"),
        ("src/test/java/KindTest.java", "class KindTest {\n    enum Kind {\n        ONE(1), TWO(2);\n        Kind(int n) {}\n    }\n}\n"),
    ]);
    let text = |symbol| impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Xml);
    let rows = |symbol| text(symbol).split_once("</all_caller_files>").unwrap().0.split_once("<all_caller_files").unwrap().1.split_once('\n').unwrap().1.to_string();
    assert_eq!(rows("walk"), "  src/walk.js\n    walk::next (L2-2): L2 [recursive]\n    walk (L1-4): L3 [recursive]\n    start (L5-7): L6\n");
    assert_eq!(rows("fold"), "  tests/fold.test.js [test]\n    fold (L1-3): L2 [recursive]\n    twice (L4-6): L5\n");
    assert_eq!(rows("src/test/java/KindTest.java:2"), "  src/test/java/KindTest.java [test]\n    KindTest::Kind (L2-5): L3\n");

    let report = |symbol| -> Value { serde_json::from_str(&impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Json)).unwrap() };
    let names = |list: &Value| -> Vec<String> { list.as_array().unwrap().iter().map(|s| s["qualified_name"].as_str().unwrap().to_string()).collect() };
    assert_eq!(names(&report("fold")["report"]["tests"]), ["twice"]);
}

#[test]
fn a_function_does_not_call_itself_each_time_it_runs() {
    let tmp = index(&[
        (
            "src/Shop.cs",
            "class Shop {\n    int Sum(int n) { return Sum(\"\" + n); }\n    int Sum(string s) { return 1; }\n    int Tax(int n) { return n > 1 ? Tax(n - 1) : 0; }\n}\n",
        ),
        ("src/Reader.java", "class Reader {\n    int depth(Object o) { if (o == null) return 0; return depth(o); }\n    void later() { run(() -> later()); }\n}\n"),
        // A block in front of the call ends the function only by a word like `return`.
        (
            "src/Cart.java",
            "class Cart {\n    int total(List<Item> items) { int sum = 0; for (Item i : items) { if (i.free) continue; sum += i.price; } return total(sum, 1); }\n    int total(int sum, int rate) { return sum * rate; }\n    int left(int n) { for (int i = 0; i < n; i++) { if (i > 3) return i; } return left(n - 1); }\n    int left(int n, int m) { return n - m; }\n    int next(int n) { switch (n) { case 0: break; default: next(n - 1); } return n; }\n}\n",
        ),
        (
            "src/tool.rs",
            "pub struct Tool { n: u32 }\nimpl Tool {\n    pub fn env(&mut self, k: &str) -> &mut Self { self }\n}\npub trait Env { fn env(&mut self, k: &str) -> &mut Self; }\nimpl Env for Tool {\n    fn env(&mut self, k: &str) -> &mut Self { self.env(k) }\n}\npub fn hard_link(a: &str) { use std::fs::hard_link; hard_link(a); }\npub fn fact(n: u32) -> u32 { match n { 0 => 1, _ => n * fact(n - 1) } }\n",
        ),
        (
            "src/steps.cpp",
            "template <int N> struct Steps {\n  static int run(int x) { return Steps<N - 1>::run(x); }\n};\ntemplate <> struct Steps<0> { static int run(int x) { return x; } };\ntemplate <typename T> struct Show {\n  static int text(T x) { return 1; }\n};\ntemplate <> struct Show<char> {\n  static int text(char x) { return Show<int>::text(x); }\n};\n",
        ),
        ("src/issuer.go", "package issuer\n\nimport \"example.com/lib\"\n\ntype Issuer struct{ issuer *lib.Issuer }\n\nfunc (iss Issuer) Issue() int { return iss.issuer.Issue() }\n"),
        ("src/conn.py", "class Conn:\n    def close(self):\n        self.socket.close()\n    def spin(self):\n        self.spin()\n"),
        (
            "src/Channel.kt",
            "interface Channel\nfun Channel(bytes: ByteArray, from: Int = 0): Channel = Channel(bytes.source())\nfun Channel(text: String, size: Int = 0): Channel = TextChannel(text)\nfun Channel(source: Source): Channel = SourceChannel(source)\nfun Channel(raw: RawSource, limit: Int = 1): Channel = RawChannel(raw)\n",
        ),
        (
            "src/Tree.java",
            "class Tree {\n    int size() { return 1 + below.stream().mapToInt(Tree::size).sum(); }\n    void walk(Tree tree) { tree.below.forEach(this::walk); }\n    void add(Tree... all) { Stream.of(all).forEach(this::add); }\n    void add(Tree one) { below.add(one); }\n    void close() { sockets.forEach(Socket::close); }\n}\nclass Socket {\n    void close() {}\n}\n",
        ),
        ("src/Branch.kt", "class Branch {\n    fun visit(branch: Branch) { branch.below.forEach(::visit) }\n    fun put(vararg all: Branch) { all.forEach(::put) }\n    fun put(one: Branch) { below.add(one) }\n}\n"),
        ("Sources/App/Disk.swift", "import Library\n\nextension FileSystem {\n    func isFile(_ path: Path) -> Bool {\n        self.isFile(path.text)\n    }\n}\n\nclass Memory: FileSystem {\n    func isFile(_ path: String) -> Bool { true }\n}\n"),
        ("Sources/App/Store.swift", "protocol Store {\n    func get(name: String, log: Log) -> Int\n}\n\nclass Files: Store {\n    func get(name: String, log: Log) -> Int { 1 }\n}\n"),
        ("Tests/AppTests/StoreTests.swift", "@testable import App\n\nextension Store {\n    func get(name: String) -> Int {\n        self.get(name: name, log: none)\n    }\n}\n"),
    ]);
    let text = |symbol: &str| impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Xml);
    // An overload, the method of the type next to that of a trait, a function of a library, the template for another type and a
    // method of another object.
    for symbol in ["src/Shop.cs:2", "src/tool.rs:7", "src/tool.rs:9", "src/steps.cpp:9", "src/issuer.go:7", "src/conn.py:2", "src/Cart.java:2"] {
        assert!(!text(symbol).contains("[recursive]"), "{}", text(symbol));
    }
    assert!(text("src/Shop.cs:3").contains("Shop::Sum (L2-2): L2\n"), "{}", text("src/Shop.cs:3"));
    assert!(text("src/tool.rs:3").contains("Tool::env (L7-7): L7\n"), "{}", text("src/tool.rs:3"));
    assert!(text("src/steps.cpp:6").contains("Show::text (L9-9): L9\n"), "{}", text("src/steps.cpp:6"));
    // `self.socket.close()` may be one of any `close`, but not of the one it is in.
    assert!(text("src/conn.py:2").contains("coverage=\"exact\""), "{}", text("src/conn.py:2"));
    // `this::add` is the other `add`, `this::walk` the only one.
    for (symbol, caller) in [("src/Tree.java:5", "Tree::add (L4-4): L4\n"), ("src/Tree.java:9", "Tree::close (L6-6): L6\n"), ("src/Branch.kt:4", "Branch::put (L3-3): L3\n")] {
        assert!(text(symbol).contains(caller), "{}", text(symbol));
    }
    for symbol in ["src/Tree.java:4", "src/Tree.java:6", "src/Branch.kt:3"] {
        assert!(!text(symbol).contains("[recursive]"), "{}", text(symbol));
    }
    // Behind a condition, in a closure, in a step of a template, handed over, and where a class has one method of a name.
    for symbol in ["src/Tree.java:2", "src/Tree.java:3", "src/Branch.kt:2"] {
        assert!(text(symbol).contains("[recursive]"), "{}", text(symbol));
    }
    for symbol in ["src/Shop.cs:4", "src/Reader.java:2", "src/Reader.java:3", "src/Cart.java:4", "src/Cart.java:6", "src/tool.rs:10", "src/steps.cpp:2", "src/conn.py:4"] {
        assert!(text(symbol).contains("[recursive]"), "{}", text(symbol));
    }
    // Swift: in an extension of a protocol, also of a library's, it is the method of each type that has the protocol.
    assert!(text("Sources/App/Disk.swift:10").contains("FileSystem::isFile (L4-6): L5"), "{}", text("Sources/App/Disk.swift:10"));
    assert!(text("Sources/App/Store.swift:6").contains("Store::get (L4-6): L5"), "{}", text("Sources/App/Store.swift:6"));
    for symbol in ["Sources/App/Disk.swift:4", "Tests/AppTests/StoreTests.swift:4"] {
        assert!(!text(symbol).contains("[recursive]"), "{}", text(symbol));
    }
    // Of more than three functions none is guessed, also when one of them is the caller.
    for symbol in ["src/Channel.kt:3", "src/Channel.kt:4", "src/Channel.kt:5"] {
        assert!(text(symbol).contains("coverage=\"partial\"") && !text(symbol).contains("): L2"), "{}", text(symbol));
    }
}

#[test]
fn a_swift_value_in_front_of_a_subscript_is_not_called() {
    let tmp = index(&[(
        "Sources/App/Table.swift",
        "enum Settings {\n    static subscript(key: String) -> Int { 1 }\n}\n\nstruct Table {\n    let rows: [Int]\n    func rows(from index: Int) -> Int { rows[index] }\n    func last() -> Int { 1 + self.rows[9] + Settings[\"size\"] }\n    func all() -> Int { self.rows(from: 0) }\n}\n",
    )]);
    let text = |symbol: &str| impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Xml);
    let rows = text("Sources/App/Table.swift:7");
    assert!(rows.contains("Table::all (L9-9): L9\n") && !rows.contains("L8") && !rows.contains("[recursive]"), "{rows}");
    // A type has code of its own for it.
    assert!(text("Settings").contains("Table::last (L8-8): L8"), "{}", text("Settings"));
}

#[test]
fn a_call_on_the_own_object_is_none_of_a_class_beside_it() {
    let tmp = index(&[
        ("src/p/Base.java", "package p;\nabstract class Base {\n  void step() {}\n}\n"),
        ("src/p/One.java", "package p;\nclass One extends Base {\n  void run() { step(); }\n}\n"),
        ("src/p/Below.java", "package p;\nclass Below extends One {\n  void step() {}\n}\n"),
        ("src/p/Beside.java", "package p;\nclass Beside extends Base {\n  void step() {}\n}\n"),
        // A class below `Plan` has its `open` from another base.
        ("src/p/Opens.java", "package p;\ninterface Opens {\n  void open();\n}\n"),
        ("src/p/Plan.java", "package p;\ninterface Plan extends Opens {\n  default void go() { open(); }\n}\n"),
        ("src/p/Opener.java", "package p;\nclass Opener implements Opens {\n  public void open() {}\n}\n"),
        ("src/p/Trip.java", "package p;\nclass Trip extends Opener implements Plan {}\n"),
        ("src/app/Base.kt", "package app\nopen class Root {\n    open fun tick() {}\n}\nclass Left : Root() {\n    fun run() { tick() }\n}\nclass Right : Root() {\n    override fun tick() {}\n}\n"),
    ]);
    let text = |symbol: &str| impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Xml);
    for (symbol, caller) in [("src/p/Base.java:3", "One::run"), ("src/p/Below.java:3", "One::run"), ("src/p/Opener.java:3", "Plan::go"), ("src/app/Base.kt:3", "Left::run")] {
        assert!(text(symbol).contains(caller), "{}", text(symbol));
    }
    for symbol in ["src/p/Beside.java:3", "src/app/Base.kt:9"] {
        assert!(!text(symbol).contains("::run"), "{}", text(symbol));
    }
}

#[test]
fn a_listed_place_is_not_open_too_in_a_file_with_tests() {
    let class = |name: &str| format!("pub struct {name};\nimpl {name} {{\n    pub fn label_of(&self) {{}}\n}}\n");
    let tmp = index(&[
        ("src/size.rs", class("Size").as_str()),
        ("src/color.rs", class("Color").as_str()),
        (
            "src/lib.rs",
            "mod color;\nmod size;\nuse color::Color;\nuse size::Size;\npub fn show() {\n    for f in other::all() { f.label_of(); }\n}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    fn t(size: &Size) { size.label_of(); }\n}\n",
        ),
    ]);
    let answer = impact(tmp.path(), "src/size.rs:3", ImpactDirection::Callers, true, OutputFormat::Xml);
    assert!(answer.contains("show (L5-7): L6") && answer.contains("t (L11-11): L11"), "{answer}");
    assert!(answer.contains("coverage=\"complete\"") && !answer.contains("<unresolved_same_name"), "{answer}");
}

#[test]
fn the_count_of_callers_is_that_of_the_list() {
    let tmp = index(&[
        ("base.py", "class Base:\n    pass\n\nclass Shape:\n    pass\n"),
        ("more.py", "from base import Base, Shape\n\nclass One(Base):\n    pass\n\nclass Two(Base):\n    def copy(self):\n        return Base(), Shape()\n"),
        ("names.py", "from base import Base\n"),
        ("tests/test_base.py", "from base import Base, Shape\n\ndef test_base():\n    Base()\n\nclass Third(Shape):\n    pass\n"),
        ("tests/test_more.py", "from more import One\n\ndef test_one():\n    One()\n"),
        ("open.py", "class Plain:\n    pass\n\nclass Child(Plain):\n    pass\n"),
        ("tests/test_open.py", "from open import Plain\n\ndef test_plain():\n    Plain()\n"),
    ]);
    let counts = |symbol: &str, cap: usize| -> Value {
        let answer = ripgraph::run_multi_impact(tmp.path(), &[symbol.to_string()], None, 1, cap, 100_000, ClassifierBackend::None, OutputFormat::Json, false, true, ImpactDirection::Callers).unwrap();
        let report = &serde_json::from_str::<Value>(&answer).unwrap()["report"];
        serde_json::json!([report["prod_hop1_count"], report["test_hop1_count"], report["prod_subclasses"], report["hop1_truncated"]])
    };
    // `names.py` only imports it. The two subclasses are no callers, and an import line in the list is not left out of it.
    assert_eq!(counts("Base", 10), serde_json::json!([2, 1, 2, 0]));
    assert_eq!(counts("Base", 3), serde_json::json!([2, 1, 2, 2]));
    assert_eq!(counts("Shape", 10), serde_json::json!([1, 0, null, 0]));
    let text = |symbol| impact(tmp.path(), symbol, ImpactDirection::Callers, true, OutputFormat::Xml);
    assert!(text("Base").contains(" prod_hop1=\"2\" prod_subclasses=\"2\" hop1_truncated=\"0\" test_hop1=\"1\" hop2="), "{}", text("Base"));
    // A subclass outside of tests is a use as well.
    assert!(text("Plain").contains(" prod_hop1=\"0\" prod_subclasses=\"1\" hop1_truncated=\"0\" test_hop1=\"1\" hop2="), "{}", text("Plain"));
    assert!(text("One").contains(" prod_hop1=\"0\" hop1_truncated=\"0\" test_hop1=\"1\" test_only=\"true\" hop2="), "{}", text("One"));
}

#[test]
fn full_impact_has_every_caller() {
    let tmp = many_callers();
    let report = |full| -> Value {
        let answer: Value = serde_json::from_str(&full_impact(tmp.path(), "target", full, 3500, OutputFormat::Json)).unwrap();
        answer["report"].clone()
    };
    let names = |list: &Value| -> Vec<String> {
        let name = |c: &Value| c["symbol"]["name"].as_str().or(c["name"].as_str()).map_or_else(|| c["file_path"].as_str().unwrap().to_string(), str::to_string);
        let mut names: Vec<String> = list.as_array().unwrap().iter().map(name).collect();
        names.sort();
        names
    };
    let short = report(false);
    assert_eq!(short["cut_steps"], serde_json::json!({ "followed": 24, "callers": 30 }));
    assert!(short["hop2_callers"].as_array().unwrap().len() < 24);

    let full = report(true);
    assert_eq!((&full["full"], full.get("cut_steps")), (&Value::Bool(true), None));
    assert_eq!(full["hop1_callers"].as_array().unwrap().len(), 30);
    // The code of `main.py` outside of functions, `both` once and on the shorter way, and the helper of the tests.
    let mut second: Vec<String> = (0..30).map(|i| format!("top{i}")).chain(["both", "main.py", "prepare"].map(String::from)).collect();
    second.sort();
    assert_eq!(names(&full["hop2_callers"]), second);
    assert_eq!(names(&full["hop3_callers"]), ["test_core"]);
    assert_eq!(names(&full["tests"]), ["prepare", "test_core"]);
}

#[test]
fn full_impact_shows_the_same_way_each_time() {
    let step = |name: &str| format!("import {{ target }} from './core';\nexport function {name}(n: number) {{\n  return target(n);\n}}\n");
    let one = step("one");
    let tmp = index(&[
        ("core.ts", "export function target(n: number) {\n  return n;\n}\n"),
        ("one.ts", &one),
        ("two.ts", &step("two")),
        ("top.ts", "import { one } from './one';\nimport { two } from './two';\nexport function top() {\n  return one(two(1));\n}\n"),
    ]);
    let ways = || -> Vec<String> {
        let answer: Value = serde_json::from_str(&full_impact(tmp.path(), "target", true, 3500, OutputFormat::Json)).unwrap();
        answer["report"]["hop2_callers"].as_array().unwrap().iter().map(|c| c["call_path"].as_str().unwrap().to_string()).collect()
    };
    let before = ways();
    assert_eq!(before, ["top.ts:top:L4 -> one.ts:one:3 -> core.ts:target"]);
    // `one` gets another place in the index.
    for text in [format!("{one}// more\n"), one] {
        fs::write(tmp.path().join("one.ts"), text).unwrap();
        ripgraph::index_repo(tmp.path(), 0, false).unwrap();
    }
    assert_eq!(ways(), before);
}

#[test]
fn the_text_of_impact_says_what_it_leaves_out() {
    let tmp = many_callers();
    let text = |symbol, full, budget| full_impact(tmp.path(), symbol, full, budget, OutputFormat::Xml);
    assert!(text("target", false, 9000).contains("a few callers of 24 of the 30 functions above; --full lists all"), "{}", text("target", false, 9000));
    assert!(!text("lonely", false, 9000).contains("--full"), "{}", text("lonely", false, 9000));

    let full = text("target", true, 9000);
    assert!(full.contains("<hop2_callers total=\"33\" files=\"32\" test_files=\"1\">\n  main.py: <module> L4, both L7\n  top0.py: top0 L4\n"), "{full}");
    assert!(full.contains("  tests/helper.py [test]: prepare L4\n</hop2_callers>"), "{full}");
    assert!(full.contains("<hop3_callers total=\"1\" files=\"1\" test_files=\"1\">\n  tests/test_core.py [test]: test_core L4\n"), "{full}");
    let small = text("target", true, 600);
    assert!(small.contains(" more files; a larger --budget or --format json has all)\n</hop2_callers>"), "{small}");
    // The direct callers are cut as well, and a list says how long it is when nothing of it fits.
    let smallest = text("target", true, 400);
    assert!(smallest.contains(" more functions; a larger --budget has them)\n</all_caller_files>"), "{smallest}");
    assert!(smallest.contains("files=\"1\" test_files=\"1\">\n  ... (+1 more files; a larger --budget or --format json has all)\n</hop3_callers>"), "{smallest}");
}

/// The best way of `path`: `run -> Shop@2 -> Shop::constructor (constructor) -> open@5`. Empty when there is none.
fn path(root: &Path, from: &str, to: &str) -> String {
    let answer = ripgraph::run_path(root, from, to, 6, OutputFormat::Json, false).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    let Some(way) = answer["paths"].get(0).and_then(Value::as_array) else { return String::new() };
    let steps = way.iter().skip(1).filter(|node| node["via"].is_null()).count();
    assert_eq!(answer["hops"], steps, "{answer}");
    let node = |node: &Value| {
        let name = node["symbol"].as_str().unwrap();
        match (node["via"].as_str(), node["call_line"].as_i64()) {
            (Some(via), None) => format!("{name} ({via})"),
            (None, Some(line)) => format!("{name}@{line}"),
            (None, None) => name.to_string(),
            _ => panic!("{node}"),
        }
    };
    way.iter().map(node).collect::<Vec<_>>().join(" -> ")
}

#[test]
fn a_path_goes_through_the_constructor_of_a_class() {
    let tmp = index(&[
        (
            "a.ts",
            "export class Shop {\n  stock = load();\n  constructor() {\n    this.open();\n  }\n  open() {}\n  static title() {}\n}\nexport class Kiosk extends Shop {}\nfunction load() {}\nexport function build() {\n  return new Kiosk();\n}\nexport function show(shop: Shop) {\n  return shop instanceof Shop && Shop.title();\n}\n",
        ),
        (
            "b.py",
            "class Base:\n    def __init__(self):\n        self.fill()\n\n    def fill(self):\n        pass\n\n\nclass Crate(Base):\n    pass\n\n\nclass Box(Base):\n    def __init__(self):\n        pass\n\n\ndef crate():\n    return Crate()\n\n\ndef box():\n    return Box()\n\n\ndef check(it):\n    return isinstance(it, Crate)\n",
        ),
    ]);
    let way = |from, to| path(tmp.path(), from, to);
    assert_eq!(way("Shop", "Shop::open"), "Shop -> Shop::constructor (constructor) -> Shop::open@4");
    assert_eq!(way("Shop", "load"), "Shop -> load@2");
    // The constructor of the nearest class above that has one.
    assert_eq!(way("build", "Shop::open"), "build -> Kiosk@12 -> Shop::constructor (constructor) -> Shop::open@4");
    assert_eq!(way("crate", "fill"), "crate -> Crate@19 -> Base::__init__ (constructor) -> Base::fill@3");
    // `Box` has its own, which does not call the other. To name a class is not to build it.
    assert_eq!(way("box", "fill"), "");
    assert_eq!(way("check", "fill"), "");
    assert_eq!(way("show", "Shop::open"), "");
}

#[test]
fn a_path_goes_through_an_override() {
    // The index has no links to so many.
    let mut files = vec![(
        "src/Job.java".to_string(),
        "interface Job {\n  void run();\n}\nclass Runner {\n  void all(Job job) { job.run(); }\n}\nclass Base implements Job {\n  public void run() { }\n}\nclass Near extends Base { }\nclass User {\n  void go(Near near) { near.run(); }\n}\n".to_string(),
    )];
    for n in 1..=11 {
        files.push((
            format!("src/Job{n}.java"),
            format!("class Job{n} extends Base {{\n  public void run() {{ super.run(); step{n}(); }}\n  public void run(int times) {{ more{n}(); }}\n  void step{n}() {{ }}\n  void more{n}() {{ }}\n}}\n"),
        ));
    }
    files.push((
        "b.php".to_string(),
        "<?php\nclass Task {\n    public function start() {}\n}\nclass Loud extends Task {\n    public function start() { ring(); }\n}\nclass Maker extends Task {\n    public function make() {\n        return new class {\n            public function start() { hide(); }\n        };\n    }\n}\nfunction ring() {}\nfunction hide() {}\nfunction begin(Task $task) { $task->start(); }\n".to_string(),
    ));
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let tmp = index(&files);
    let way = |from, to| path(tmp.path(), from, to);
    assert_eq!(way("Runner::all", "step7"), "Runner::all -> Job::run@5 -> Job7::run (override) -> Job7::step7@2");
    assert_eq!(way("src/Job.java:Job::run", "step7"), "Job::run -> Job7::run (override) -> Job7::step7@2");
    // Another overload, a call of the method above from `super`, and an object of a class beside it.
    assert_eq!(way("Runner::all", "more7"), "");
    assert_eq!(way("src/Job3.java:2", "step7"), "");
    assert_eq!(way("User::go", "step7"), "");
    // `Maker` has no `start`: it makes an object with one.
    assert_eq!(way("Task::start", "ring"), "Task::start -> Loud::start (override) -> ring@6");
    assert_eq!(way("Task::start", "hide"), "");
}

/// Go never says which types implement an interface: they have all its methods.
#[test]
fn a_go_path_goes_through_an_interface() {
    let store = "package store\n\ntype Series interface {\n\tNext() bool\n\tErr() error\n}\n\ntype List interface {\n\tSeries\n}\n\nfunc Drain(s Series) { s.Next() }\n\nfunc Each(list List) { list.Next() }\n\nfunc Open(p *Part) { p.Next() }\n\ntype Base struct{}\n\nfunc (b *Base) Err() error { return nil }\n\nfunc (b *Base) Close() { base() }\n\ntype Part struct {\n\tBase\n}\n\nfunc (p *Part) Next() bool { return part() }\n\nfunc (p *Part) Close() { closed() }\n\ntype Half struct{}\n\nfunc (h *Half) Next() bool { return half() }\n\ntype Other struct {\n\tBase\n}\n\nfunc (o *Other) Next() int { return other() }\n\nfunc stop(b *Base) { b.Close() }\n\nfunc part() bool { return true }\n\nfunc half() bool { return true }\n\nfunc other() int { return 1 }\n\nfunc base() {}\n\nfunc closed() {}\n";
    let mut files = vec![("go.mod".to_string(), "module example.com/app\n".to_string()), ("store/store.go".to_string(), store.to_string())];
    // The index has no links to so many.
    for n in 1..=11 {
        let text = format!("package mem{n}\n\ntype Reader struct{{}}\n\nfunc (r *Reader) Next() bool {{ return step{n}() }}\n\nfunc (r *Reader) Err() error {{ return nil }}\n\nfunc step{n}() bool {{ return true }}\n");
        files.push((format!("mem{n}/mem.go"), text));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let tmp = index(&files);
    let way = |from, to| path(tmp.path(), from, to);
    assert_eq!(way("Drain", "step7"), "Drain -> Series::Next@12 -> Reader::Next (override) -> step7@5");
    assert_eq!(way("Series::Next", "step7"), "Series::Next -> Reader::Next (override) -> step7@5");
    // With a method that comes from the type in it.
    assert_eq!(way("Each", "part"), "Each -> Series::Next@14 -> Part::Next (override) -> part@28");
    assert_eq!(way("Open", "part"), "Open -> Part::Next@16 -> part@28");
    // One method is missing, another gives a number, and a type around another one overrides nothing.
    assert_eq!(way("Drain", "half"), "");
    assert_eq!(way("Drain", "other"), "");
    assert_eq!(way("stop", "base"), "stop -> Base::Close@42 -> base@22");
    assert_eq!(way("stop", "closed"), "");
}

#[test]
fn a_rust_path_goes_through_a_trait() {
    let lib = "mod far;\n\npub trait Stage {\n    fn run(&self);\n    fn twice(&self) {\n        self.run();\n    }\n}\n\npub struct Twin;\n\nimpl Stage for Twin {\n    fn run(&self) {\n        near();\n    }\n}\n\nfn start(stage: &dyn Stage) {\n    stage.run();\n}\n\nfn of<S: Stage>(stage: S) {\n    stage.twice();\n}\n\nfn on(twin: &Twin) {\n    twin.twice();\n}\n\nfn near() {}\n";
    let mut files = vec![
        ("Cargo.toml".to_string(), "[package]\nname = \"app\"\n".to_string()),
        ("src/lib.rs".to_string(), lib.to_string()),
        ("src/far.rs".to_string(), "pub struct Twin;\n\nimpl Twin {\n    fn run(&self) {\n        hidden();\n    }\n}\n\nfn hidden() {}\n".to_string()),
    ];
    // The index has no links to so many.
    for n in 1..=11 {
        let text = format!("use crate::Stage;\n\npub struct Job{n};\n\nimpl Stage for Job{n} {{\n    fn run(&self) {{\n        step{n}();\n    }}\n}}\n\nfn step{n}() {{}}\n");
        files.push((format!("src/job{n}.rs"), text));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let tmp = index(&files);
    let way = |from, to| path(tmp.path(), from, to);
    assert_eq!(way("start", "step7"), "start -> Stage::run@19 -> Job7::run (override) -> step7@7");
    assert_eq!(way("of", "step7"), "of -> Stage::twice@23 -> Stage::run@6 -> Job7::run (override) -> step7@7");
    assert_eq!(way("start", "near"), "start -> Stage::run@19 -> Twin::run (override) -> near@14");
    // A type of that name in another file does not have the trait.
    assert_eq!(way("start", "hidden"), "");
}

#[test]
fn an_override_has_the_same_parameters() {
    let long = "string pathOfTheSourceFile, string pathOfTheTargetFile, IReadOnlyList<string> allowedExtensions, bool withCaseOfTheExtensions, bool withLinksToOtherFolders, bool deep";
    let tmp = index(&[
        (
            "Disk.cs",
            &format!(
                "interface IDisk {{\n  void List(string path, bool deep);\n  void Copy({long});\n}}\nclass Disk : IDisk {{\n  public void List(string path, bool deep) {{ One(); }}\n  public virtual void List({long}) {{ Two(); }}\n  public virtual async void Copy({long}) {{ Three(); }}\n  void One() {{ }}\n  void Two() {{ }}\n  void Three() {{ }}\n}}\n"
            ),
        ),
        (
            "Box.java",
            "class Box<E> {\n  void fill(E... all) { List<E> list = null; fill(list); }\n  void fill(List<E> all) { }\n  void put(E one) { }\n  void take(E[] some) { }\n}\nclass Names extends Box<String> {\n  void fill(List<String> all) { full(); }\n  void put(String one) { in(); }\n  void take(String[] some) { out(); }\n  void full() { }\n  void in() { }\n  void out() { }\n}\nclass User {\n  void go(Box<String> box) { box.fill(\"a\", \"b\"); }\n}\n",
        ),
    ]);
    let way = |from, to| path(tmp.path(), from, to);
    // The index keeps only the start of a long signature.
    assert_eq!(way("Disk.cs:2", "One"), "IDisk::List -> Disk::List (override) -> Disk::One@6");
    assert_eq!(way("Disk.cs:2", "Two"), "");
    assert_eq!(way("Disk.cs:3", "Three"), "IDisk::Copy -> Disk::Copy (override) -> Disk::Three@8");
    // `E` can be any type, `E...` is a list of them.
    assert_eq!(way("User::go", "Names::full"), "User::go -> Box::fill@16 -> Names::fill@2 -> Names::full@8");
    assert_eq!(way("Box.java:4", "Names::in"), "Box::put -> Names::put (override) -> Names::in@9");
    assert_eq!(way("Box.java:5", "Names::out"), "Box::take -> Names::take (override) -> Names::out@10");
}

#[test]
fn a_path_starts_at_a_constant_or_a_decorated_function() {
    let tmp = index(&[
        ("a.go", "package a\n\nvar cache = newCache()\n\nfunc newCache() int { return size() }\n\nfunc size() int { return 1 }\n\nfunc read() int { return cache }\n"),
        ("b.py", "def hook(f):\n    return wrap(f)\n\n\ndef wrap(f):\n    return f\n\n\n@hook\ndef load():\n    pass\n"),
    ]);
    assert_eq!(path(tmp.path(), "cache", "size"), "cache -> newCache@3 -> size@5");
    assert_eq!(path(tmp.path(), "load", "wrap"), "load -> hook@9 -> wrap@2");
    assert_eq!(path(tmp.path(), "size", "cache"), "");
}

#[test]
fn a_path_from_a_class_can_be_one_from_its_methods() {
    let tmp = index(&[(
        "A.java",
        "class Shop {\n  void open() { Lamp.on(); }\n  void close() { }\n}\nclass Lamp {\n  static void on() { }\n}\nclass Guest {\n  void visit(Shop shop) { shop.close(); }\n}\n",
    )]);
    let way = |from, to| path(tmp.path(), from, to);
    assert_eq!(way("Shop", "Lamp::on"), "Shop -> Shop::open (member) -> Lamp::on@2");
    assert_eq!(way("Guest::visit", "Shop"), "Guest::visit -> Shop::close@9 -> Shop (type)");
    assert_eq!(way("Shop::open", "Shop"), "Shop::open -> Shop (type)");
    assert_eq!(way("Shop", "Shop::open"), "Shop -> Shop::open (member)");
    // Only at the ends: who calls `close` does not call `open`.
    assert_eq!(way("Guest::visit", "Lamp::on"), "");

    let text = |format| ripgraph::run_path(tmp.path(), "Shop", "Lamp::on", 6, format, false).unwrap();
    assert!(text(OutputFormat::Xml).contains("hops=\"1\">A.java:Shop (L1-4) -> A.java:Shop::open (member) -> A.java:Lamp::on (via L2)</path>"), "{}", text(OutputFormat::Xml));
    assert!(text(OutputFormat::Markdown).contains("1. (1 hops) `A.java:Shop` → `A.java:Shop::open` (member) → `A.java:Lamp::on` (L2)"), "{}", text(OutputFormat::Markdown));
}

#[test]
fn a_path_asked_by_line_is_about_what_starts_there() {
    let tmp = index(&[
        ("A.java", "class Shop {\n  void open() {\n    Lamp.on();\n  }\n  void close() { }\n}\nclass Lamp {\n  static void on() { }\n}\n"),
        ("B.java", "class Kiosk { void shut() { } void light() { Lamp.on(); } }\n"),
    ]);
    let way = |from, to| path(tmp.path(), from, to);
    // `close` calls nothing: another method of the class does.
    assert_eq!(way("A.java:5", "A.java:8"), "");
    assert_eq!(way("A.java:1", "A.java:8"), "Shop -> Shop::open (member) -> Lamp::on@3");
    // Nothing starts in a line of a body.
    assert_eq!(way("A.java:3", "A.java:8"), "Shop::open -> Lamp::on@3");
    assert_eq!(way("B.java:1", "A.java:8"), "Kiosk::light -> Lamp::on@1");
}

#[test]
fn of_two_short_paths_the_one_of_calls_comes_first() {
    let tmp = index(&[
        ("src/Abc.java", "class Abc {\n  static final int SIZE = Zed.make();\n  static int first() { return Zed.make(); }\n}\nclass Zed {\n  static int make() { return 1; }\n}\n"),
        ("src/User.java", "class User {\n  int go() { return Abc.first(); }\n}\n"),
    ]);
    assert_eq!(path(tmp.path(), "User::go", "make"), "User::go -> Abc::first@2 -> Zed::make@3");
}

#[test]
fn to_name_a_class_is_no_way_to_its_constructor() {
    let tmp = index(&[
        ("src/Range.java", "class Range extends Base {\n  static final Range ALL = new Range(0);\n  static int compare(int a) { return a; }\n  Range(int a) { }\n}\nclass Base { }\n"),
        ("src/Cut.java", "class Cut {\n  int go() { return Range.compare(1); }\n  Object make() { return new Range(2); }\n}\n"),
        ("Color.kt", "class Shade(val code: Int) {\n    constructor(name: String) : this(name.length)\n    companion object {\n        val RED = Shade(\"red\")\n        fun size() = 1\n    }\n}\nfun count() = Shade.size()\n"),
    ]);
    let way = |from, to| path(tmp.path(), from, to);
    assert_eq!(way("Cut::go", "src/Range.java:4"), "");
    assert_eq!(way("Cut::make", "src/Range.java:4"), "Cut::make -> Range::Range@3");
    assert_eq!(way("src/Range.java:1", "src/Range.java:4"), "Range -> Range::Range@2");
    // The class it names has one above it.
    assert_eq!(way("Cut::go", "Base"), "Cut::go -> Range@2 -> Base@1");
    assert_eq!(way("count", "Color.kt:2"), "");
}

#[test]
fn an_answer_saved_by_another_version_is_not_used() {
    let tmp = index(&[("a.py", "def f():\n    pass\n")]);
    let store = GraphStore::open(tmp.path()).unwrap();
    store.put_cmd_cache("dead|x", "answer").unwrap();
    assert_eq!(store.get_cmd_cache("dead|x").unwrap().as_deref(), Some("answer"));
    let other = rusqlite::Connection::open(&store.db_path).unwrap();
    other.execute("UPDATE cmd_cache SET key = replace(key, ?1, '0.0.1')", [env!("CARGO_PKG_VERSION")]).unwrap();
    assert_eq!(store.get_cmd_cache("dead|x").unwrap(), None);
}

#[test]
fn the_list_of_open_calls_is_whole_or_says_what_it_leaves_out() {
    let mut files = vec![
        ("go.mod".to_string(), "module ex.com/app\n\ngo 1.22\n".to_string()),
        ("bad.go".to_string(), "package app\n\ntype bad struct{}\n\nfunc (b *bad) Error() string { return \"\" }\n".to_string()),
    ];
    // Any of these errors can be the one above.
    files.extend((10..35).map(|n| (format!("f{n}.go"), format!("package app\n\nfunc show{n}(err error) string {{ return err.Error() }}\n"))));
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let tmp = index(&files);
    for format in [OutputFormat::Xml, OutputFormat::Markdown] {
        let text = |full, budget| full_impact(tmp.path(), "bad.go:5", full, budget, format);
        let listed = |text: &str| (10..35).filter(|n| text.contains(&format!("  f{n}.go: L3\n"))).count();
        let (all, short, small) = (text(true, 9000), text(false, 9000), text(true, 400));
        assert!(listed(&all) == 25 && !all.contains("more files"), "{all}");
        assert!(listed(&short) == 20 && short.contains("  ... (+5 more files; --full or --format json has all)\n"), "{short}");
        let rest = format!("  ... (+{} more files; a larger --budget or --format json has all)\n", 25 - listed(&small));
        assert!(listed(&small) < 25 && small.contains(&rest), "{small}");
    }
}
