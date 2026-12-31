//! Q20: what the commands print of the things the index knows.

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
    ]);
    let answer = dead(tmp.path(), false);
    let mut names = listed(&answer, "unused");
    names.extend(listed(&answer, "exported_unused"));
    // A destructor, a conversion, an operator, the tag of a typedef, a class whose extension method is called, the class
    // that the program starts in.
    for used in ["Box::~Box", "Box::operator bool() const", "Box::operator==", "Meter_", "Texts", "Texts::Loud", "Program"] {
        assert!(!names.contains(&used.to_string()), "{used} in {names:?}");
    }
    for unused in ["Box::spare", "Gauge", "Numbers", "Numbers::Twice", "Shop::Name"] {
        assert!(names.contains(&unused.to_string()), "{unused} not in {names:?}");
    }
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
