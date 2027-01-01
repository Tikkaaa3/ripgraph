//! Q17: what a file sees of the others: C/C++ headers and their source files, Go test files, the
//! repo's own package.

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

/// What the first call of `callee` in `from` links to (`file:name`), and its result.
fn link(files: &[(&str, &str)], from: &str, callee: &str) -> (Vec<String>, CallResult) {
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), files);
    let files = store.all_files().unwrap();
    let from = files.iter().find(|f| f.path == from).unwrap().id;
    let call = store.raw_calls().unwrap().into_iter().find(|c| c.file_id == from && c.callee == callee).unwrap();
    let symbols = store.all_symbols().unwrap();
    let mut out: Vec<String> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| e.src_file_id == from && e.line == Some(call.line))
        .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
        .filter(|s| s.name == callee)
        .map(|s| format!("{}:{}", files.iter().find(|f| f.id == s.file_id).unwrap().path, s.qualified_name))
        .collect();
    out.sort();
    out.dedup();
    (out, call.result)
}

fn names(files: &[(&str, &str)]) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    let mut names: Vec<String> = index(tmp.path(), files).all_symbols().unwrap().into_iter().map(|s| s.name).collect();
    names.sort();
    names
}

#[test]
fn a_macro_on_its_own_line_is_not_a_function() {
    let macros = "#if defined(__clang__)\n#define LOCKS_REQUIRED(...) __attribute__((requires_capability(__VA_ARGS__)))\n#else\n#define LOCKS_REQUIRED(...)\n#endif\n";
    // One use goes on from the line above, one follows `)` and one `const`.
    let class = "#include \"macros.h\"\nclass Chain {\npublic:\n    int Tip() const LOCKS_REQUIRED(m) { return 1; }\n    int Height(int a,\n        int b) LOCKS_REQUIRED(m)\n    {\n        return 2;\n    }\n    int Work()\n        const LOCKS_REQUIRED(m)\n    {\n        return 3;\n    }\n    int Size()\n        LOCKS_REQUIRED(m)\n    {\n        return 4;\n    }\n};\n";
    assert_eq!(names(&[("macros.h", macros), ("chain.h", class)]), ["Chain", "Height", "Size", "Tip", "Work"]);
    // A function that a build without the feature replaces by an empty macro keeps its name.
    let mouse = "#ifdef HAVE_MOUSE\nstatic void CRT_setMouse(bool enabled) {\n    use(enabled);\n}\n#else\n#define CRT_setMouse(enabled)\n#endif\n";
    assert_eq!(names(&[("crt.c", mouse)]), ["CRT_setMouse"]);
}

#[test]
fn every_run_sees_the_same_headers() {
    // More headers than the limit, each with the function: which ones are cut must not change.
    let mut files: Vec<(String, String)> = Vec::new();
    let mut all = String::new();
    for i in 0..400 {
        files.push((format!("h/part{i}.h"), format!("inline int part{i}() {{ return {i}; }}\n")));
        all.push_str(&format!("#include \"part{i}.h\"\n"));
    }
    files.push(("h/all.h".into(), all));
    let calls: String = (0..400).map(|i| format!("    part{i}();\n")).collect();
    files.push(("main.cpp".into(), format!("#include \"h/all.h\"\nint main() {{\n{calls}}}\n")));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let links = || {
        let tmp = TempDir::new().unwrap();
        let store = index(tmp.path(), &files);
        let mut rows: Vec<String> = store.all_edges().unwrap().iter().map(|e| format!("{:?} {}", e.line, e.detail)).collect();
        rows.sort();
        rows
    };
    let first = links();
    assert!(first.iter().any(|row| row.contains("imported_file")), "{first:?}");
    assert_eq!(first, links());
}

#[test]
fn a_go_test_file_sees_the_other_test_files_of_its_folder() {
    let helper = "package a\n\nfunc newMock(t *testing.T) *Mock { return &Mock{} }\n";
    let test = "package a\n\nfunc TestIt(t *testing.T) { newMock(t) }\n";
    let code = "package a\n\nfunc run() { newMock(nil) }\n";
    let files = [("a/mock_test.go", helper), ("b/mock_test.go", helper), ("c/mock_test.go", helper), ("a/a_test.go", test), ("a/a.go", code)];
    assert_eq!(link(&files, "a/a_test.go", "newMock"), (vec!["a/mock_test.go:newMock".into()], CallResult::Linked));
    // Code that is not a test never sees them.
    assert_eq!(link(&files, "a/a.go", "newMock").0, Vec::<String>::new());
}

const HASHES: &str = "class Header {\npublic:\n    int GetHash() const;\n};\nclass Block : public Header {\npublic:\n    int size() const { return 1; }\n};\nclass Tx {\npublic:\n    int GetHash() const { return 2; }\n    int size() const { return 3; }\n    void reset() {}\n};\nusing TxRef = std::shared_ptr<const Tx>;\nextern Block gBlock;\n";
const HASHES_CPP: &str = "#include \"hashes.h\"\nint Header::GetHash() const { return 1; }\n";

/// The link of `callee` in a function of `use.cpp` with these parameters.
fn cpp(params: &str, body: &str, callee: &str) -> (Vec<String>, CallResult) {
    let text = format!("#include \"hashes.h\"\nvoid go({params}) {{\n    {body}\n}}\n");
    link(&[("hashes.h", HASHES), ("hashes.cpp", HASHES_CPP), ("use.cpp", &text)], "use.cpp", callee)
}

#[test]
fn a_cpp_member_defined_outside_its_class_is_inherited() {
    let header = (vec!["hashes.cpp:Header::GetHash".to_string()], CallResult::Linked);
    assert_eq!(cpp("const Block& b", "b.GetHash();", "GetHash"), header);
    assert_eq!(cpp("const Header& b", "b.GetHash();", "GetHash"), header);
    assert_eq!(cpp("const Tx& b", "b.GetHash();", "GetHash").0, ["hashes.h:Tx::GetHash"]);
}

#[test]
fn a_cpp_pointer_gives_what_it_points_to() {
    let header = (vec!["hashes.cpp:Header::GetHash".to_string()], CallResult::Linked);
    assert_eq!(cpp("const std::shared_ptr<const Block>& b", "b->GetHash();", "GetHash"), header);
    assert_eq!(cpp("", "auto b = std::make_unique<Block>(); b->GetHash();", "GetHash"), header);
    assert_eq!(cpp("TxRef t", "t->GetHash();", "GetHash").0, ["hashes.h:Tx::GetHash"]);
    // A member of the pointer itself, and a class that holds many.
    assert_eq!(cpp("std::shared_ptr<Tx> t", "t.reset();", "reset"), (vec![], CallResult::OutsideGuess));
    assert_eq!(cpp("std::vector<Tx> all", "all.size();", "size").0, Vec::<String>::new());
}

#[test]
fn a_cpp_global_has_the_type_its_header_declares() {
    assert_eq!(cpp("", "gBlock.GetHash();", "GetHash").0, ["hashes.cpp:Header::GetHash"]);
    // A local of that name is another value.
    assert_eq!(cpp("Tx gBlock", "gBlock.GetHash();", "GetHash").0, ["hashes.h:Tx::GetHash"]);
}

const RATES: &str = "class Rate {\npublic:\n    Rate();\n    explicit Rate(int sats);\n    int GetFee() const;\n};\nstruct Entry {\n    Rate rate;\n    std::vector<Rate> rates;\n};\nclass Pool {\npublic:\n    int GetFee() const;\n    Entry entry;\n};\nconst Rate& Params();\nnamespace outer { struct Params {}; }\nint Sum(int a, int b = 0);\nint Sum(const Rate& r);\nnamespace util { int Pick(int a); }\n";
const RATES_CPP: &str = "#include \"rates.h\"\nRate::Rate() : Rate(1) {}\nRate::Rate(int sats) {}\nint Rate::GetFee() const { return 1; }\nint Pool::GetFee() const { return 2; }\nint Sum(int a, int b) { return a + b; }\nint Sum(const Rate& r) { return 3; }\nnamespace util { int Pick(int a) { return a; } }\n";
const OTHER: &str = "class Other {\npublic:\n    int Sum(int a) { return a; }\n    int Pick(int a) { return a; }\n};\nnamespace deep { int Pick(int a) { return a; } }\n";

fn rates(body: &str, callee: &str) -> Vec<String> {
    let text = format!("#include \"rates.h\"\n#include \"other.h\"\nvoid go(const Pool& pool, const std::vector<Rate>& all) {{\n    {body}\n}}\n");
    link(&[("rates.h", RATES), ("rates.cpp", RATES_CPP), ("other.h", OTHER), ("use.cpp", &text)], "use.cpp", callee).0
}

#[test]
fn a_cpp_receiver_keeps_what_it_is() {
    let fee = ["rates.cpp:Rate::GetFee"];
    assert_eq!(rates("pool.entry.rate.GetFee();", "GetFee"), fee);
    assert_eq!(rates("all[0].GetFee();", "GetFee"), fee);
    assert_eq!(rates("for (const Rate& r : all) { r.GetFee(); }", "GetFee"), fee);
    // The function of the header, not the struct `outer::Params`.
    assert_eq!(rates("Params().GetFee();", "GetFee"), fee);
    assert_eq!(rates("pool.GetFee();", "GetFee"), ["rates.cpp:Pool::GetFee"]);
}

#[test]
fn a_cpp_call_finds_the_definition_of_what_a_header_declares() {
    // The default argument stands in the header. A method of an unrelated class is never meant.
    assert_eq!(rates("Sum(1, 2);", "Sum"), ["rates.cpp:Sum"]);
    assert_eq!(rates("Sum(1);", "Sum"), ["rates.cpp:Sum"]);
    assert_eq!(rates("util::Pick(1);", "Pick"), ["rates.cpp:util::Pick"]);
    assert_eq!(rates("std::Pick(1);", "Pick"), Vec::<String>::new());
}

#[test]
fn a_cpp_object_is_built_by_its_constructor() {
    assert_eq!(rates("Rate(5);", "Rate"), ["rates.cpp:Rate::Rate", "rates.h:Rate"]);
    // `Rate::Rate() : Rate(1)`
    let files = [("rates.h", RATES), ("rates.cpp", RATES_CPP)];
    assert_eq!(link(&files, "rates.cpp", "Rate").0, ["rates.cpp:Rate::Rate", "rates.h:Rate"]);
}

#[test]
fn a_php_call_finds_the_function_of_its_namespace_or_the_global_one() {
    let global = "<?php\nif (! function_exists('value')) {\n    function value($v) { return $v; }\n}\nfunction e($v) { return $v; }\n";
    let spaced = "<?php\nnamespace App\\Log;\nfunction log($m) { return $m; }\nfunction e($v) { return $v; }\n";
    let class = "<?php\nnamespace App;\nclass Box { public function tap($v) { return $v; } }\n";
    let call = |ns: &str, callee: &str| {
        let text = format!("<?php\nnamespace {ns};\nclass Use {{\n    public function go() {{ return {callee}(1); }}\n}}\n");
        let files = [("global.php", global), ("log.php", spaced), ("box.php", class), ("use.php", text.as_str())];
        link(&files, "use.php", callee)
    };
    assert_eq!(call("App", "value"), (vec!["global.php:value".into()], CallResult::Linked));
    assert_eq!(call("App", "e").0, ["global.php:e"]);
    assert_eq!(call("App\\Log", "e").0, ["log.php:e"]);
    // The function of another namespace (this is PHP's own `log`), and a method of another class.
    assert_eq!(call("App", "log"), (vec![], CallResult::NotVisible));
    assert_eq!(call("App", "tap"), (vec![], CallResult::NotVisible));
}

#[test]
fn a_c_function_with_a_version_per_system_may_be_the_one_called() {
    let version = "void Platform_getUptime(void) {}\nstatic void helper(void) {}\n";
    let main = "void go(void) {\n    Platform_getUptime();\n    helper();\n}\n";
    let files = [("linux.c", version), ("bsd.c", version), ("mac.c", version), ("sun.c", version), ("main.c", main)];
    assert_eq!(link(&files, "main.c", "Platform_getUptime"), (vec![], CallResult::Capped));
    // `static` keeps a function in its own file.
    assert_eq!(link(&files, "main.c", "helper"), (vec![], CallResult::NotVisible));
}

#[test]
fn a_repo_that_imports_itself_by_name_finds_its_sources() {
    let package = r#"{"name": "tree", "exports": {".": "./build/tree.module.js", "./gpu": "./build/tree.gpu.js", "./gone": "./build/gone.js"}}"#;
    let call = |module: &str| {
        let text = format!("import {{ Renderer }} from '{module}';\nexport function go() {{ return new Renderer(); }}\n");
        let files = [
            ("package.json", package),
            ("src/Tree.js", "export { Renderer } from './Renderer.js';\n"),
            ("src/Tree.GPU.js", "export { default as Renderer } from './gpu/Renderer.js';\n"),
            ("src/Renderer.js", "export class Renderer {}\n"),
            ("src/gpu/Renderer.js", "class Renderer {}\nexport default Renderer;\n"),
            ("examples/use.js", text.as_str()),
        ];
        link(&files, "examples/use.js", "Renderer")
    };
    assert_eq!(call("tree").0, ["src/Renderer.js:Renderer"]);
    assert_eq!(call("tree/gpu").0, ["src/gpu/Renderer.js:Renderer"]);
    // No source has the name of that file: the class may still be one of the repo.
    assert_eq!(call("tree/gone"), (vec![], CallResult::OutsideGuess));
    assert_eq!(call("forest"), (vec![], CallResult::Outside));
}

#[test]
fn a_rust_call_result_has_the_type_that_its_method_returns() {
    let types = "pub struct Term;\nimpl Term { pub fn as_bytes(&self) -> u8 { 1 } }\npub struct Slot;\nimpl Slot { pub fn as_bytes(&self) -> u8 { 2 } }\npub struct Searcher;\nimpl Searcher { pub fn term(&self) -> Term { Term } }\npub struct Matcher;\nimpl Matcher { pub fn term(&self) -> Slot { Slot } }\n";
    let call = |param: &str| {
        let text = format!("use crate::types::*;\npub fn go({param}) {{ s.term().as_bytes(); }}\n");
        let files = [("Cargo.toml", "[package]\nname = \"a\"\n"), ("src/lib.rs", "pub mod types;\npub mod run;\n"), ("src/types.rs", types), ("src/run.rs", text.as_str())];
        link(&files, "src/run.rs", "as_bytes").0
    };
    assert_eq!(call("s: &Searcher"), ["src/types.rs:Term::as_bytes"]);
    assert_eq!(call("s: &Matcher"), ["src/types.rs:Slot::as_bytes"]);
    // A receiver from outside the repo gives no type.
    assert_eq!(call("s: &std::fs::File"), Vec::<String>::new());
}

#[test]
fn a_cpp_call_leaves_out_what_the_prototype_has_a_default_for() {
    let coins = "int Add(int value, int depth, int out);\nint Add(int pool, int wallet, int value, int fee = 0);\nint Open(int a, int flags = 0);\n";
    let code = "#include \"coins.h\"\nint Add(int value, int depth, int out) { return 1; }\nint Open(int a, int flags) { return 2; }\nnamespace own { int Add(int pool, int wallet, int value, int fee = 0) { return 3; } }\n";
    let call = |body: &str, callee: &str| link(&[("coins.h", coins), ("coins.cpp", &format!("{code}void go() {{ {body} }}\n"))], "coins.cpp", callee).0;
    // Both take three as they are written; only one takes four.
    assert_eq!(call("Add(1, 2, 3);", "Add"), ["coins.cpp:Add", "coins.cpp:own::Add"]);
    assert_eq!(call("Add(1, 2, 3, 4);", "Add"), ["coins.cpp:own::Add"]);
    // The header gives the argument that is left out. Nothing takes more than there are, or fewer
    // than the header says.
    assert_eq!(call("Open(1);", "Open"), ["coins.cpp:Open"]);
    assert_eq!(call("Open();", "Open"), Vec::<String>::new());
    assert_eq!(call("Add(1, 2);", "Add"), Vec::<String>::new());
    assert_eq!(call("Open(1, 2, 3);", "Open"), Vec::<String>::new());

    // The caller's file has one that needs another argument, the header one that fits.
    let files = [
        ("load.h", "int Load(int context);\n"),
        ("load.cpp", "#include \"load.h\"\nint Load(int context) { return 1; }\n"),
        ("test.cpp", "#include \"load.h\"\nstatic int Load(int context, int more) { return 2; }\nvoid go() { Load(1); }\n"),
    ];
    assert_eq!(link(&files, "test.cpp", "Load").0, ["load.cpp:Load"]);

    // Only the types of the arguments tell these two apart. `Else::Put` has no default.
    let class = "class Row {\npublic:\n    void Put(int key, bool sync = false);\n    void Put(const char* text);\n    void Go();\n};\nclass Else {\n    void Put(int key, bool sync);\n    void Go();\n};\n";
    let code = "#include \"row.h\"\nvoid Row::Put(int key, bool sync) {}\nvoid Row::Put(const char* text) {}\nvoid Else::Put(int key, bool sync) {}\n";
    let put = |body: &str| link(&[("row.h", class), ("row.cpp", &format!("{code}{body}\n"))], "row.cpp", "Put").0;
    assert_eq!(put("void Row::Go() { Put(1, true); }"), ["row.cpp:Row::Put"]);
    assert_eq!(put("void Else::Go() { Put(1); }"), Vec::<String>::new());
    let tmp = TempDir::new().unwrap();
    let store = index(tmp.path(), &[("row.h", class), ("row.cpp", &format!("{code}void Row::Go() {{ Put(1); }}\n"))]);
    let lines: Vec<usize> = store.all_symbols().unwrap().iter().filter(|s| s.name == "Put").filter(|s| {
        store.all_edges().unwrap().iter().any(|e| e.dst_symbol_id == Some(s.id))
    }).map(|s| s.start_line).collect();
    assert_eq!(lines, [2, 3]);
}

const SHAPES: &str = "#include <vector>\nclass Shape {\npublic:\n    virtual int Area() const = 0;\n    int Id() const;\n    Shape* Next();\n};\nclass Square : public Shape {\npublic:\n    int Area() const override;\n};\nclass Other {\npublic:\n    int Area() const { return 9; }\n    int Id() const { return 9; }\n    Other* Next() { return this; }\n    int Alone() const { return 9; }\n};\nclass Board {\npublic:\n    int Total();\n    int Count(int a);\n    Shape* First();\n    std::vector<Shape*> shapes;\n    std::vector<Other> others;\n};\nauto MakeBoard() -> Board;\n";
const SHAPES_CPP: &str = "#include \"shapes.h\"\nint Shape::Id() const { return 1; }\nShape* Shape::Next() { return this; }\nint Square::Area() const { return 2; }\nint Board::Count(int a) { return a; }\nShape* Board::First() { return shapes.front(); }\nauto MakeBoard() -> Board { return Board(); }\nint Board::Total() { return Count(1); }\n";

fn shapes(text: &str, callee: &str) -> Vec<String> {
    let text = format!("#include \"shapes.h\"\n{text}\n");
    link(&[("shapes.h", SHAPES), ("shapes.cpp", SHAPES_CPP), ("use.cpp", &text)], "use.cpp", callee).0
}

/// Whether the link comes from the type of the receiver. Without one, the only class in the headers
/// that defines such a member is a guess.
fn shapes_by_type(text: &str, callee: &str) -> bool {
    let tmp = TempDir::new().unwrap();
    let text = format!("#include \"shapes.h\"\n{text}\n");
    let store = index(tmp.path(), &[("shapes.h", SHAPES), ("shapes.cpp", SHAPES_CPP), ("use.cpp", &text)]);
    let from = store.all_files().unwrap().iter().find(|f| f.path == "use.cpp").unwrap().id;
    let call = store.raw_calls().unwrap().into_iter().find(|c| c.file_id == from && c.callee == callee).unwrap();
    let edges = store.all_edges().unwrap();
    edges.iter().any(|e| e.src_file_id == from && e.line == Some(call.line) && e.detail.starts_with("typed_recv"))
}

#[test]
fn a_cpp_auto_variable_has_the_type_of_its_value() {
    let go = |body: &str, callee: &str| shapes(&format!("void go(Board& board) {{\n{body}\n}}"), callee);
    let id = ["shapes.cpp:Shape::Id"];
    assert_eq!(go("auto s = board.First();\ns->Id();", "Id"), id);
    assert_eq!(go("auto* s = board.shapes.back();\ns->Id();", "Id"), id);
    assert_eq!(go("for (const auto& s : board.shapes) { s->Id(); }", "Id"), id);
    assert_eq!(go("for (const auto& s : board.others) { s.Id(); }", "Id"), ["shapes.h:Other::Id"]);
    assert_eq!(go("auto made = MakeBoard();\nmade.Count(1);", "Count"), ["shapes.cpp:Board::Count"]);
    // A list of a name that stands for a pointer: the member is one of what it points to.
    let refs = "typedef std::shared_ptr<const Shape> ShapeRef;\nstruct Row { std::vector<ShapeRef> all; };\nvoid go(Row& row) { row.all[2]->Id(); }";
    assert_eq!(shapes(refs, "Id"), id);
    // A list of pointers, and every name of a declaration.
    let lists = "std::vector<std::shared_ptr<const Shape>> one, two;\n";
    assert_eq!(go(&format!("{lists}two[1]->Id();"), "Id"), id);
    assert_eq!(go(&format!("{lists}for (const auto& s : two) {{ s->Id(); }}"), "Id"), id);
    assert_eq!(go(&format!("{lists}const auto& s = one[0];\ns->Id();"), "Id"), id);
    assert_eq!(shapes("struct Row { Other *left, *right; };\nvoid go(Row& row) { row.right->Id(); }", "Id"), ["shapes.h:Other::Id"]);
    assert_eq!(shapes("typedef Other Line, *LineRef;\nvoid go(LineRef line) { line->Id(); }", "Id"), ["shapes.h:Other::Id"]);
    // An iterator is what it stands on, and `second` the value of a map.
    let other = ["shapes.h:Other::Id"];
    assert_eq!(go("std::vector<Other>::iterator at = board.others.begin();\nat->Id();", "Id"), other);
    assert_eq!(go("auto at = board.others.begin();\nat->Id();", "Id"), other);
    let map = "std::map<Shape, Other> all;\n";
    for (use_, right) in [
        ("for (auto& [key, value] : all) value.Id();", &other[..]),
        ("for (auto& entry : all) entry.second.Id();", &other[..]),
        ("auto at = all.find(1);\nat->second.Id();", &other[..]),
        ("auto& value = all[1];\nvalue.Id();", &other[..]),
        ("all.at(1).Id();", &other[..]),
        ("for (auto& [key, value] : all) key.Id();", &[]),
    ] {
        let text = format!("void go(Board& board) {{\n{map}{use_}\n}}");
        assert_eq!(shapes_by_type(&text, "Id"), !right.is_empty(), "{use_}");
        assert!(right.is_empty() || shapes(&text, "Id") == right, "{use_}");
    }
    // `std::conditional_t<..>` can be any type: the call may still be one of the repo.
    let any = "template <bool B> using Any = std::conditional_t<B, Shape, Other>;\nvoid go(Any<true>& any) { any.Alone(); }";
    assert_eq!(shapes(any, "Alone"), ["shapes.h:Other::Alone"]);
    // An element that is of the library has no member of the repo.
    let library = "std::vector<std::vector<Shape>> rows, more;\nmore[0].Id();";
    assert!(go(library, "Id").is_empty(), "{:?}", go(library, "Id"));
    // A chain of calls, each with what the one before it gives.
    assert_eq!(go("board.First()->Next()->Id();", "Id"), id);
    // What a library gives has no type.
    assert!(shapes_by_type("void go(Board& board) { auto s = board.First(); s->Id(); }", "Id"));
    assert!(!shapes_by_type("void go(Board& board) { auto s = lib::make(1); s->Id(); }", "Id"));
}

/// Both `Shape` and `Other` have an `Id`. Without a type, no link says which one it is.
fn typed_id(text: &str) -> Option<String> {
    shapes_by_type(text, "Id").then(|| shapes(text, "Id").join(" "))
}

#[test]
fn a_cpp_value_has_the_type_of_the_line_that_declares_it() {
    let shape = Some("shapes.cpp:Shape::Id".to_string());
    let other = Some("shapes.h:Other::Id".to_string());
    // Another `v` where the copy is used.
    assert_eq!(typed_id("void go(Shape& v) {\n    auto s = v;\n    { Other v; s.Id(); }\n}"), shape);
    // Two calls of that name on a line give the same, or not.
    let two = |a: &str, b: &str| typed_id(&format!("void go({a}& x, {b}& y) {{\n    auto s = x.Next(); auto t = y.Next();\n    s->Id();\n}}"));
    assert_eq!(two("Shape", "Shape"), shape);
    assert_eq!(two("Shape", "Other"), None);
    // `make` of another namespace, and an overload that gives an `int`.
    let made = |makers: &str| typed_id(&format!("{makers}void go() {{\n    auto s = make(1);\n    s.Id();\n}}"));
    assert_eq!(made("Other make(int a) { return Other(); }\n"), other);
    assert_eq!(made("Other make(int a) { return Other(); }\nnamespace far { Shape make(int a) { return Shape(); } }\n"), None);
    assert_eq!(made("int make(char a) { return 1; }\nOther make(int a) { return Other(); }\n"), None);
}

#[test]
fn a_cpp_name_in_a_prototype_is_no_variable() {
    let setup = "void Setup(Other& item);\nclass Row { void Add(Other& item); };\n";
    assert_eq!(typed_id(&format!("{setup}void go() {{\n    EACH(item) {{ item.Id(); }}\n}}")), None);
    assert_eq!(typed_id("extern Other item;\nvoid go() {\n    item.Id();\n}"), Some("shapes.h:Other::Id".into()));
    // The parameter of a definition is one.
    assert_eq!(typed_id("void go(Other& item) {\n    item.Id();\n}"), Some("shapes.h:Other::Id".into()));
}

#[test]
fn a_cpp_block_of_a_macro_has_its_own_variables() {
    let targets = |last: &str| format!("FUZZ_TARGET(one)\n{{\n    Shape* s = first();\n}}\nFUZZ_TARGET(two)\n{{\n    {last}\n    s->Id();\n}}\n");
    assert_eq!(typed_id(&targets("Other* s = second();")), Some("shapes.h:Other::Id".into()));
    assert_eq!(typed_id(&targets("")), None);
}

#[test]
fn a_cpp_test_is_in_the_class_that_its_macro_names() {
    let class = "class Setup {\npublic:\n    Other* item;\n    int Run() { return 1; }\n};\nclass Else {\n    Shape* item;\n    int Run() { return 2; }\n};\n";
    let other = Some("shapes.h:Other::Id".to_string());
    for head in ["TEST_F(Setup, first)", "BOOST_FIXTURE_TEST_CASE(first, Setup)"] {
        let text = format!("{class}{head} {{\n    item->Id();\n    Run();\n}}");
        assert_eq!(typed_id(&text), other, "{head}");
        assert_eq!(shapes(&text, "Run"), ["use.cpp:Setup::Run"], "{head}");
    }
    // The name of the test may be that of a class too.
    assert_eq!(typed_id(&format!("{class}TEST(first, Setup) {{\n    item->Id();\n}}")), None);
    // A variable with the name of its class.
    let named = "class item_id {\npublic:\n    int Id() { return 1; }\n};\nTEST(first, item_id) {\n    item_id item_id(42);\n    item_id.Id();\n}";
    assert_eq!(typed_id(named), Some("use.cpp:item_id::Id".into()));
    assert_eq!(typed_id(&format!("{class}TEST(first, second) {{\n    item->Id();\n}}")), None);
}

#[test]
fn a_cpp_element_is_found_through_lists_and_names_for_them() {
    let other = Some("shapes.h:Other::Id".to_string());
    let go = |body: &str| typed_id(&format!("using Items = std::map<int, Other>;\nvoid go(Items& all, std::vector<std::vector<Other>>& rows) {{\n    {body}\n}}"));
    assert_eq!(go("rows[0][1].Id();"), other);
    assert_eq!(go("auto& o = rows[0][1];\n    o.Id();"), other);
    assert_eq!(go("rows[0].Id();"), None);
    assert_eq!(go("Items::iterator it = find(1);\n    it->second.Id();"), other);
    assert_eq!(go("auto [it, is_new] = all.try_emplace(1);\n    it->second.Id();"), other);
    assert_eq!(go("auto made = all.emplace(1, 2);\n    made.first->second.Id();"), other);
    assert_eq!(go("auto made = all.emplace(1, 2);\n    made.second.Id();"), None);
    // A field of the base.
    let below = "struct Base { Other item; };\nstruct Below : Base {};\nvoid go(Below& b) {\n    b.item.Id();\n}";
    assert_eq!(typed_id(below), other);
}

#[test]
fn a_cpp_type_of_any_depth_is_read() {
    let deep = format!("{}Other{}", "std::vector<".repeat(3000), " >".repeat(3000));
    assert_eq!(typed_id(&format!("{deep} all;\nvoid go(Other& o) {{\n    o.Id();\n}}")), Some("shapes.h:Other::Id".into()));
}

#[test]
fn a_cpp_override_of_a_class_in_a_namespace_is_reached() {
    let header = "namespace one {\nclass Events {\npublic:\n    virtual void Done() {}\n};\ntemplate <typename T> void Tell(T& to) { to.Done(); }\n}\n";
    let mine = "#include \"events.h\"\nclass Mine : public one::Events {\n    void Done() override {}\n};\n";
    // Another class of that name, in another namespace.
    let theirs = "namespace two {\nclass Events { int a; };\nclass Theirs : public Events {\n    void Done() {}\n};\n}\n";
    let files = [("events.h", header), ("mine.cpp", mine), ("theirs.cpp", theirs)];
    let (links, result) = link(&files, "events.h", "Done");
    assert_eq!(links, ["events.h:one::Events::Done", "mine.cpp:Mine::Done"]);
    // Nothing says what `to` is, so a method of that name elsewhere may run too.
    assert_eq!(result, CallResult::Guessed);
    let typed = header.replace("T& to", "Events& to");
    assert_eq!(link(&[("events.h", &typed), files[1], files[2]], "events.h", "Done"), (links, CallResult::Linked));
}

#[test]
fn a_cpp_variable_ends_with_its_block() {
    let text = "void go(Board& board, Other& other) {\n    {\n        auto s = board.First();\n        s->Id();\n    }\n    {\n        Other s;\n        s.Next();\n    }\n}";
    assert_eq!(shapes(text, "Id"), ["shapes.cpp:Shape::Id"]);
    assert_eq!(shapes(text, "Next"), ["shapes.h:Other::Next"]);
}

#[test]
fn a_cpp_member_has_the_type_that_its_own_class_gives() {
    // Two classes of a namespace have a member of that name.
    let text = "namespace one {\nclass Left {\n    int Go() { return impl_->Id(); }\n    std::shared_ptr<const Shape> impl_;\n};\nclass Right {\n    int Run() { return impl_->Alone(); }\n    std::shared_ptr<const Other> impl_;\n};\n}";
    assert_eq!(shapes(text, "Id"), ["shapes.cpp:Shape::Id"]);
    assert!(shapes_by_type(text, "Alone"));
    // A macro in front of the name of the class, and a class named like a type of another one.
    let text = text.replace("class Left", "class LIB_API_ Left").replace("class Right", "class LIB_API_ Right : public Base");
    assert_eq!(shapes(&text, "Id"), ["shapes.cpp:Shape::Id"]);
    assert!(shapes_by_type(&text, "Alone"));
    // The class `Other` is meant, not what a class calls `Other` for itself.
    let text = "struct Inner { using Other = typename std::conditional<true, int, char>::type; };\nvoid go() { Other::Alone(); }";
    assert_eq!(shapes(text, "Alone"), ["shapes.h:Other::Alone"]);
}

#[test]
fn a_cpp_template_parameter_is_no_type() {
    // `Other` names whatever the caller gives.
    assert!(!shapes_by_type("template <typename Other>\nvoid go(Other& value) { value.Alone(); }", "Alone"));
    assert!(shapes_by_type("template <typename T>\nvoid go(Other& value) { value.Alone(); }", "Alone"));
}

#[test]
fn a_cpp_method_outside_its_class_calls_its_own_members() {
    let files = [("shapes.h", SHAPES), ("shapes.cpp", SHAPES_CPP)];
    assert_eq!(link(&files, "shapes.cpp", "Count").0, ["shapes.cpp:Board::Count"]);
    // `Board` has no `Alone`, and the one of an unrelated class is not meant.
    assert_eq!(shapes("int Board::Total() { return Alone(); }", "Alone"), Vec::<String>::new());
    // A test body is in no class that the parser can see.
    assert_eq!(shapes("TEST_F(Other, Runs) { Alone(); }", "Alone"), ["shapes.h:Other::Alone"]);
    // The class of that very name, not the one inside another class.
    let files = [
        ("send.h", "class Pool {\npublic:\n    class Sender { int Go(); int Work(int a) { return a; } };\n};\nclass Sender {\n    int Go();\n    int Work(int a);\n};\n"),
        ("send.cpp", "#include \"send.h\"\nint Sender::Go() { return Work(1); }\nint Sender::Work(int a) { return a; }\n"),
    ];
    assert_eq!(link(&files, "send.cpp", "Work").0, ["send.cpp:Sender::Work"]);
}

#[test]
fn a_cpp_pure_virtual_leads_to_what_implements_it() {
    assert_eq!(shapes("void go(Shape& s) { s.Area(); }", "Area"), ["shapes.cpp:Square::Area", "shapes.h:Shape::Area"]);
    assert_eq!(shapes("void go(Other& s) { s.Area(); }", "Area"), ["shapes.h:Other::Area"]);
}

#[test]
fn a_cpp_name_for_a_type_does_not_hide_a_namespace() {
    let util = ("util.h", "namespace util { inline int Pick(int a) { return a; } }\n");
    let other = ("other.h", "using util = std::vector<int>;\nnamespace short_name = util::detail;\n");
    let main = ("main.cpp", "#include \"util.h\"\nint run() { return util::Pick(1); }\n");
    assert_eq!(link(&[util, other, main], "main.cpp", "Pick"), (vec!["util.h:util::Pick".into()], CallResult::Linked));
    // Without a namespace of that name, the other name is what counts.
    let files = ("files.h", "namespace files = std::filesystem;\ninline bool exists(int a) { return a; }\n");
    let main = ("main.cpp", "#include \"files.h\"\nbool run() { return files::exists(1); }\n");
    assert_eq!(link(&[files, main], "main.cpp", "exists"), (vec![], CallResult::Outside));
}

#[test]
fn a_cpp_base_is_found_by_every_name_for_it() {
    let base = "struct Base { void Go() {} };\nstruct Other { void Go() {} };\n";
    let run = "class Sub : public Second { void Run() { Go(); } };\n";
    let go = |first: &str, near: &str, far: &str| {
        let text = format!("#include \"near.h\"\n#include \"other.h\"\n{base}{first}using Second = First;\n{run}");
        let files = [("main.cpp", text.as_str()), ("near.h", near), ("other.h", "using First = Other;\n"), ("far.h", far)];
        link(&files, "main.cpp", "Go").0
    };
    let (is_base, is_other) = ("using First = Base;\n", "using First = Other;\n");
    // The file itself says it, then its headers, and a file that it does not see says nothing.
    assert_eq!(go(is_base, "", ""), ["main.cpp:Base::Go"]);
    assert_eq!(go("", is_other, is_base), ["main.cpp:Other::Go"]);
    // Two headers that give the name to different classes.
    assert!(go("", is_base, "").is_empty());
}

#[test]
fn a_function_written_with_its_namespace_is_no_method() {
    let files = [
        ("tool.h", "namespace tool { int Run(int a); }\n"),
        ("tool.cpp", "#include \"tool.h\"\nint tool::Run(int a) { return a; }\n"),
        ("use.cpp", "#include \"tool.h\"\nvoid go() { tool::Run(1); }\n"),
        ("near.cpp", "#include \"tool.h\"\nvoid go() { other::Run(1); }\n"),
    ];
    assert_eq!(link(&files, "use.cpp", "Run").0, ["tool.cpp:tool::Run"]);
    assert_eq!(link(&files, "near.cpp", "Run").0, Vec::<String>::new());
}

#[test]
fn a_macro_the_parser_cannot_know_leaves_its_class_whole() {
    let all = ["Next", "Window", "move", "size"];
    let class = |inside: &str, before: &str| names(&[("window.h", &format!("{before}class Window {{\npublic:\n    int size() {{ return 1; }}\n{inside}}};\nclass Next {{ int move() {{ return 2; }} }};\n"))]);
    assert_eq!(class("", ""), all);
    // A macro in front of the `}`, behind `public`, and between two statements.
    assert_eq!(class("    int value;\n    MAKE_MEMBERS\n", ""), all);
    assert_eq!(class("public Q_SLOTS:\n    int value;\n", ""), all);
    assert_eq!(class("", "QT_BEGIN_NAMESPACE\nclass Early;\nQT_END_NAMESPACE\n\n"), all);
    assert_eq!(class("    __attribute__((noinline)) int value;\n", ""), all);
    assert_eq!(names(&[("api.h", "class LIB_API Window final : public Base {\n    int size() { return 1; }\n};\nstruct TM_DATA now{1, 2};\nstruct TM_DATA make() { return now; }\n")]), ["Window", "make", "size"]);
    // A macro with arguments that stands alone, also before a preprocessor line, or behind `class`.
    assert_eq!(class("    MAKE_RANGE(Items, Row, &Row::Count)\n", ""), all);
    assert_eq!(class("    BINARY_OP(IsEq, ==)\n    BINARY_OP(IsLt, <)\n#undef BINARY_OP\n    int value;\n", ""), all);
    assert_eq!(class("", "UCLASS(Blueprintable)\n"), all);
    assert_eq!(names(&[("lock.h", "class CAN_LOCK(\"mutex\") Lock {\npublic:\n    int size() { return 1; }\n};\n")]), ["Lock", "size"]);
    // A constructor and a method of that form are no macros, and neither is a call in a function.
    let shouting = "class DATA {\npublic:\n    DATA(int a) : a(a) {}\n    DATA(long b) noexcept;\n    ~DATA() {}\n    int a;\n};\n";
    assert_eq!(names(&[("data.h", shouting)]), names(&[("data.h", &shouting.replace("DATA", "Data"))]).iter().map(|name| name.replace("Data", "DATA")).collect::<Vec<_>>());
    let run = [("run.cpp", "int CHECK(int a) { return a; }\nint run(int a) {\n    CHECK(a);\n    return a;\n}\n")];
    assert_eq!(link(&run, "run.cpp", "CHECK").0, ["run.cpp:CHECK"]);
    // Neither is one in a function that takes a `struct`, or a constructor with a macro behind it.
    let each = "struct List { int x; };\nint head_of(struct List *l) { return l->x; }\nvoid run(struct List *list) {\n    FOR_EACH(item, head_of(list))\n        use(item);\n}\n";
    assert_eq!(link(&[("run.c", each)], "run.c", "head_of").0, ["run.c:head_of"]);
    let made = "class DATA {\npublic:\n    DATA(int a) MY_ATTR { }\n    int size() { return 1; }\n};\n";
    assert_eq!(names(&[("data.h", made)]), ["DATA", "DATA", "size"]);
    // A value in braces is no class.
    let value = "struct MY_TYPE {\n    int a;\n    int work() { return a; }\n};\nvoid go() {\n    struct MY_TYPE Value{1};\n    Value.work();\n}\n";
    assert_eq!(link(&[("go.cpp", value)], "go.cpp", "work").0, ["go.cpp:MY_TYPE::work"]);
    // The last name of an enum, a label and a bit field are no macros.
    assert_eq!(names(&[("kind.h", "enum Kind {\n    KIND_A,\n    KIND_B\n};\nstruct Bits {\n    unsigned WIDTH : 3;\n};\n")]), names(&[("kind.h", "enum Kind { KIND_A, KIND_B };\nstruct Bits { unsigned WIDTH : 3; };\n")]));
}

#[test]
fn a_macro_line_does_not_take_the_next_function() {
    let code = "EXPORT_TABLE(a)\n#ifdef X\nEXPORT_TABLE(b)\n#endif\nint is_obj(int a) { return a; }\nEXPORT_TABLE(c)\nstatic const char *name(void) { return 0; }\n";
    assert_eq!(names(&[("a.c", code)]), ["is_obj", "name"]);
    // The macro is the type here, and an old function has its parameters behind the `)`.
    assert_eq!(names(&[("b.c", "GLOBAL(void)\nfinish(int a)\n{\n    use(a);\n}\n")]), ["finish"]);
    assert_eq!(names(&[("c.c", "EXPORT_TABLE(a)\nint run(count)\nint count;\n{\n    use(count);\n}\n")]), ["run"]);
    // The calls between its parentheses are made, in a function or before one.
    let table = "int row(int a) { return a; }\nREAD_TABLE(name, row(m[2])->a,\n    size_t)\nREAD_TABLE(other, get(1),\n    int)\nstatic const node *\nget(int a) { return a; }\n";
    assert_eq!(names(&[("d.c", table)]), ["get", "row"]);
    assert_eq!(link(&[("d.c", table)], "d.c", "row").0, ["d.c:row"]);
    assert_eq!(link(&[("d.c", table)], "d.c", "get").0, ["d.c:get"]);
    let text = "int compute(int a) { return a; }\nvoid go(void) {\n  DEBUG_PRINT(\"%d\", compute(1))\n  struct foo x;\n  x.a = 1;\n}\n";
    assert_eq!(link(&[("a.c", text)], "a.c", "compute").0, ["a.c:compute"]);
}

#[test]
fn an_if_around_a_part_of_a_statement_keeps_the_file_whole() {
    let file = |middle: &str| names(&[("run.c", &format!("int first(int a) {{\n{middle}\n    return a;\n}}\nint second(void) {{ return 2; }}\n"))]);
    let both = ["first", "second"];
    assert_eq!(file("#ifdef FAST\n    if (a > 1) {\n#else\n    if (a > 2) {\n#endif\n        a++;\n    }"), both);
    assert_eq!(file("    int all[] = { 1,\n#ifdef FAST\n        2,\n#endif\n        3 };"), both);
    assert_eq!(file("    a = a\n#ifdef FAST\n        + 1\n#endif\n        ;"), both);
    // The branch that is never built is not the one to keep.
    assert_eq!(file("#if 0\n    if (a > 1) {{{\n#else\n    if (a > 2) {\n#endif\n    }"), both);
    assert_eq!(file("#if 0 // off\n    if (a > 1) {{{\n#else\n    if (a > 2) {\n#endif\n    }"), both);
    // A branch that closes a block in front of an inner `#if`.
    assert_eq!(file("    if (a) {\n#ifdef FAST\n    } else {\n#ifdef TINY\n        a--;\n#endif\n#endif\n    }"), both);
    // Whole functions stay, in every branch.
    let whole = "#ifdef FAST\nint fast(void) { return 1; }\n#else\nint slow(void) { return 2; }\n#endif\nint last(void) { return 3; }\n";
    assert_eq!(names(&[("run.c", whole)]), ["fast", "last", "slow"]);
}

#[test]
fn the_calls_of_both_branches_of_an_if_are_seen() {
    let reached = |body: &str| {
        let file = format!("int left(int a) {{ return a; }}\nint right(int a) {{ return a; }}\nint go(int x) {{\n{body}\n    return x;\n}}\nint last(void) {{ return 3; }}\n");
        ["left", "right"].map(|name| {
            let tmp = TempDir::new().unwrap();
            let store = index(tmp.path(), &[("run.c", &file)]);
            let symbols = store.all_symbols().unwrap();
            assert!(symbols.iter().any(|s| s.name == "last"), "{body}");
            let go = symbols.iter().find(|s| s.name == "go").unwrap().id;
            let id = symbols.iter().find(|s| s.name == name).unwrap().id;
            store.all_edges().unwrap().iter().any(|e| e.dst_symbol_id == Some(id) && e.src_symbol_id == Some(go))
        })
    };
    for body in [
        "    x =\n#ifdef FAST\n        left(x)\n#else\n        right(x)\n#endif\n        ;",
        "    if (x > 1\n#ifdef FAST\n        && left(x)\n#else\n        && right(x)\n#endif\n    ) x++;",
        "#ifdef FAST\n    if (left(x) == 1)\n#else\n    if (right(x) == 1)\n#endif\n    { x++; }",
        "#ifdef FAST\n    if (left(x)) { // {\n#else\n    if (right(x)) { // {\n#endif\n        x++;\n    }",
        "    return\n#ifdef FAST\n        left(x)\n#else\n        right(x)\n#endif\n        ;",
    ] {
        assert_eq!(reached(body), [true, true], "{body}");
    }
    // `#if 0` is never built.
    assert_eq!(reached("    x =\n#if 0\n        left(x)\n#else\n        right(x)\n#endif\n        ;"), [false, true]);
    // Two heads of one function are one function.
    let heads = "static int\n#ifdef FAST\nrun(int a, int b)\n#else\nrun(int a)\n#endif\n{\n    return a;\n}\nint last(void) { return 3; }\n";
    assert_eq!(names(&[("run.c", heads)]), ["last", "run"]);
}

#[test]
fn a_name_of_a_library_is_not_the_one_of_another_file() {
    let files = [
        ("ab.h", "class A { public: void Go(); };\nclass B { public: void Go(); };\n"),
        ("ab.cpp", "#include \"ab.h\"\nvoid A::Go() {}\nvoid B::Go() {}\n"),
        ("own.cpp", "#include \"ab.h\"\nusing Conn = A;\nvoid go(Conn& c) { c.Go(); }\n"),
        ("lib.cpp", "#include <lib.h>\nusing Conn = lib::Conn;\nvoid go(Conn& c) { c.Go(); }\n"),
    ];
    assert_eq!(link(&files, "own.cpp", "Go").0, ["ab.cpp:A::Go"]);
    assert_eq!(link(&files, "lib.cpp", "Go").0, Vec::<String>::new());
    // The name comes from a header here.
    let named = [files[0], files[1], ("pool.h", "#include \"ab.h\"\nclass Pool { public: using Conn = A; };\n"), ("go.cpp", "#include \"pool.h\"\nusing Conn = Pool::Conn;\nvoid go(Conn& c) { c.Go(); }\n")];
    assert_eq!(link(&named, "go.cpp", "Go").0, ["ab.cpp:A::Go"]);
}

#[test]
fn a_function_that_the_repo_adds_to_std_is_linked() {
    let row = ("row.h", "struct Row { int a; };\nnamespace std {\ninline void swap(Row& a, Row& b) {}\n}\n");
    let go = |call: &str| link(&[row, ("go.cpp", &format!("#include \"row.h\"\nvoid go(Row& a, Row& b) {{ {call}; }}\n"))], "go.cpp", "swap").0;
    assert_eq!(go("std::swap(a, b)"), ["row.h:std::swap"]);
    // Another number of arguments, and a file that does not see it.
    assert!(go("std::swap(a)").is_empty());
    assert!(link(&[row, ("go.cpp", "void go(int a, int b) { std::swap(a, b); }\n")], "go.cpp", "swap").0.is_empty());
}

#[test]
fn a_base_with_a_namespace_is_only_that_class() {
    let base = |space: &str| format!("namespace {space} {{\nclass Base {{\npublic:\n    void Stop() {{}}\n}};\n}}\n");
    let (one, two) = (base("one"), base("two"));
    let go = |class: &str| link(&[("one.h", one.as_str()), ("two.h", two.as_str()), ("go.cpp", &format!("#include \"one.h\"\n#include \"two.h\"\n{class}"))], "go.cpp", "Stop").0;
    assert_eq!(go("class Row : public one::Base { void go() { Stop(); } };\n"), ["one.h:one::Base::Stop"]);
    assert_eq!(go("class Row : public ::two::Base { void go() { Stop(); } };\n"), ["two.h:two::Base::Stop"]);
    // The namespace around the class comes first.
    assert_eq!(go("namespace two {\nclass Row : public Base { void go() { Stop(); } };\n}\n"), ["two.h:two::Base::Stop"]);
    // A class of the file in another namespace is not it.
    assert_eq!(go("namespace own {\nclass Base { public: void Stop() {} };\n}\nclass Row : public one::Base { void go() { Stop(); } };\n"), ["one.h:one::Base::Stop"]);
}

#[test]
fn a_php_function_import_names_one_function() {
    let own = ("a.php", "<?php\nnamespace A;\nfunction helper() {}\nfunction other() {}\n");
    let global = ("g.php", "<?php\nfunction helper() {}\n");
    let go = |head: &str, call: &str| {
        let name = call.trim_end_matches("()");
        link(&[own, global, ("c.php", &format!("<?php\nnamespace B;\n{head}\nfunction go() {{ {call}; }}\n"))], "c.php", name).0
    };
    assert_eq!(go("use function A\\helper;", "helper()"), ["a.php:helper"]);
    assert_eq!(go("use function A\\{other, helper};", "helper()"), ["a.php:helper"]);
    // One of a library is neither of them. Without an import it is the global one.
    assert_eq!(go("use function Lib\\helper;", "helper()"), Vec::<String>::new());
    assert_eq!(go("", "helper()"), ["g.php:helper"]);
    assert_eq!(go("use Lib\\helper;", "helper()"), ["g.php:helper"]);
}

#[test]
fn a_go_test_in_its_own_package_sees_only_that_one() {
    let inside = ("p/b_test.go", "package p\n\nfunc helper() {}\n");
    let outside = ("p/h_test.go", "package p_test\n\nfunc helper() {}\n");
    let code = ("p/p.go", "package p\n\nfunc Run() {}\n");
    let go = |package: &str, call: &str| {
        let text = format!("package {package}\n\nfunc TestIt() {{ {call}() }}\n");
        link(&[inside, outside, code, ("p/a_test.go", &text)], "p/a_test.go", call).0
    };
    assert_eq!(go("p", "helper"), ["p/b_test.go:helper"]);
    assert_eq!(go("p_test", "helper"), ["p/h_test.go:helper"]);
    assert_eq!(go("p", "Run"), ["p/p.go:Run"]);
    assert!(go("p_test", "Run").is_empty());
    let taken_in = ("p/a_test.go", "package p_test\n\nimport . \"example.com/m/p\"\n\nfunc TestIt() { Run() }\n");
    assert_eq!(link(&[("go.mod", "module example.com/m\n"), code, taken_in], "p/a_test.go", "Run").0, ["p/p.go:Run"]);
}

#[test]
fn a_cpp_field_named_like_a_class_is_not_built() {
    let count = "struct Count { Count(int a) {} };\n";
    let go = |class: &str| link(&[("a.cpp", &format!("{count}{class}"))], "a.cpp", "Count").0;
    assert_eq!(go("struct Row {\n    int Count;\n    Row() : Count(42) {}\n};\n"), Vec::<String>::new());
    // A base of that name, and a field of another name.
    let built = ["a.cpp:Count", "a.cpp:Count::Count"];
    assert_eq!(go("struct Row : Count {\n    Row() : Count(42) {}\n};\n"), built);
    assert_eq!(go("struct Row {\n    int count;\n    Row() : count(1) { use(Count(42)); }\n};\n"), built);
}

#[test]
fn a_java_argument_has_a_type_of_the_jdk_only_if_the_repo_has_no_other() {
    // The number of overloads of `put(one)` and `put(two)` that `put(arg)` links to.
    let linked = |one: &str, two: &str, doc: &str, arg: &str| {
        let user = format!("package p;\nclass User {{\n  static void put({one} a) {{}}\n  static void put({two} a) {{}}\n}}\n");
        let go = format!("package p;\nclass Go {{\n  void go(Doc d) {{ User.put({arg}); }}\n}}\n");
        let tmp = TempDir::new().unwrap();
        let store = index(tmp.path(), &[("p/User.java", &user), ("p/Go.java", &go), ("p/Doc.java", &format!("package p;\npublic class {doc}\n"))]);
        let puts: Vec<i64> = store.all_symbols().unwrap().iter().filter(|s| s.name == "put").map(|s| s.id).collect();
        store.all_edges().unwrap().iter().filter(|e| e.line == Some(3) && e.dst_symbol_id.is_some_and(|id| puts.contains(&id))).count()
    };
    assert_eq!(linked("File", "Level", "Doc {}", "d.toFile()"), 1);
    assert_eq!(linked("File", "Level", "Doc { public Level toFile() { return null; } }", "d.toFile()"), 2);
    assert_eq!(linked("java.time.Duration", "long", "Doc {}", "Duration.ZERO"), 1);
    assert_eq!(linked("java.time.Duration", "long", "Duration { public static final long ZERO = 0; }", "Duration.ZERO"), 2);
    // `ROUND_UP` is an `int`, `ZERO` is not.
    assert_eq!(linked("java.math.BigDecimal", "int", "Doc {}", "BigDecimal.ZERO"), 1);
    assert_eq!(linked("java.math.BigDecimal", "int", "Doc {}", "BigDecimal.ROUND_UP"), 2);
    // Every class has `toString()`.
    assert_eq!(linked("String", "Level", "Doc { public String toString() { return null; } }", "d.toString()"), 1);
}

#[test]
fn a_js_method_found_by_its_name_alone_is_a_guess_if_another_class_has_it() {
    let go = |other: &str| {
        let files = [
            ("one.js", "export class One {\n  compile() { return 1; }\n}\n"),
            ("two.js", &format!("export class Two {{\n  {other}() {{ return 2; }}\n}}\n")),
            ("go.js", "import { One } from './one.js';\nexport function go(maker) {\n  const made = maker(One);\n  made.compile();\n}\n"),
        ];
        link(&files, "go.js", "compile")
    };
    let one = vec!["one.js:One::compile".to_string()];
    assert_eq!(go("compile"), (one.clone(), CallResult::Guessed));
    assert_eq!(go("other"), (one, CallResult::Linked));
}

/// `X() : rng(seed)` makes an object of the type of `rng`, except where it copies one.
#[test]
fn a_cpp_constructor_builds_its_fields() {
    let rng = "class Rng {\npublic:\n  Rng(int seed) {}\n  Rng(int a, int b) {}\n};\nstruct Seed {};\nstruct Plain { int a; };\n";
    let built = |fields: &str, constructor: &str| {
        let user = format!("#include \"rng.h\"\nclass Use {{\n  {fields}\n  {constructor}\n}};\n");
        let tmp = TempDir::new().unwrap();
        let store = index(tmp.path(), &[("rng.h", rng), ("use.h", &user)]);
        let user = store.all_files().unwrap().into_iter().find(|f| f.path == "use.h").unwrap().id;
        let symbols = store.all_symbols().unwrap();
        let calls = store.all_edges().unwrap().into_iter().filter(|e| e.src_file_id == user && e.kind.as_str() == "calls");
        let mut out: Vec<(String, u32)> = calls
            .map(|e| {
                let to = symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id).unwrap();
                (format!("{} {}", to.qualified_name, e.detail), to.start_line as u32)
            })
            .collect();
        out.sort();
        out
    };
    let sure = |line: u32| vec![("Rng new_imported".to_string(), 1), ("Rng::Rng new_imported".to_string(), line)];
    let guess = vec![("Rng unique_global".to_string(), 1), ("Rng::Rng unique_global".to_string(), 3)];
    assert_eq!(built("Rng rng;", "Use() : rng(1) {}"), sure(3));
    assert_eq!(built("Rng rng;", "Use(int seed) : rng{seed} {}"), sure(3));
    assert_eq!(built("Rng rng;", "Use(Seed seed) : rng(seed) {}"), sure(3));
    assert_eq!(built("Rng rng;", "Use() : rng(1, 2) {}"), sure(4));
    assert_eq!(built("const Rng m_rng;", "Use(int n) : m_rng(n, 2) {}"), sure(4));
    // What `make()` and `T` are is not known.
    assert_eq!(built("Rng rng;", "Use() : rng(make()) {}"), guess);
    assert_eq!(built("Rng rng;", "template <typename T> Use(T seed) : rng(seed) {}"), guess);
    // Copies.
    let none = Vec::new();
    assert_eq!(built("Rng rng;", "Use(Rng r) : rng(r) {}"), none);
    assert_eq!(built("Rng rng;", "Use(Rng&& r) : rng(std::move(r)) {}"), none);
    assert_eq!(built("Rng rng;", "Use(const Use& other) : rng(other.rng) {}"), none);
    assert_eq!(built("Plain plain;", "Use() : plain(make()) {}"), none);
    // No objects of the class.
    assert_eq!(built("Rng* rng;", "Use(Rng* r) : rng(r) {}"), none);
    assert_eq!(built("Rng& rng;", "Use(Rng& r) : rng(r) {}"), none);
    assert_eq!(built("std::vector<Rng> rng;", "Use() : rng(1) {}"), none);
    assert_eq!(built("std::unique_ptr<Rng> rng;", "Use() : rng(nullptr) {}"), none);
    assert_eq!(built("int Rng;", "Use() : Rng(1) {}"), none);
}

/// A base with a small letter is built like others, and a number with the name of a class is not.
#[test]
fn a_cpp_base_with_a_small_letter_is_built() {
    let base = "struct buffer { buffer(int size) {} };\n";
    let go = |class: &str| link(&[("a.cpp", &format!("{base}{class}"))], "a.cpp", "buffer").0;
    assert_eq!(go("struct row : buffer {\n  row() : buffer(1) {}\n};\n"), ["a.cpp:buffer", "a.cpp:buffer::buffer"]);
    assert_eq!(go("struct row {\n  int buffer;\n  row() : buffer(1) {}\n};\n"), Vec::<String>::new());
}

/// A variable of the type `T extends A & B` has the members of both. What `T` extends counts only where
/// `T` is that variable: a class that extends `Base<Sub>` has a `Sub` there.
#[test]
fn a_java_type_variable_has_the_type_it_extends() {
    let classes = [
        ("p/A.java", "package p;\npublic class A { public void one() {} public void both() {} }\n"),
        ("p/B.java", "package p;\npublic interface B { void two(); void both(); }\n"),
        ("p/Other.java", "package p;\npublic class Other { public void one() {} public void two() {} public void three() {} }\n"),
        ("p/Base.java", "package p;\npublic class Base<M extends A> { protected M held; void go() { held.one(); } }\n"),
    ];
    let go = |text: &str, callee: &str| {
        let text = format!("package p;\nclass Go {text}\n");
        let mut files = classes.to_vec();
        files.push(("p/Go.java", &text));
        link(&files, "p/Go.java", callee)
    };
    // A parameter, a local and a field, with a variable of the method or of the class.
    assert_eq!(go("{ <FutureT extends A> void go(FutureT f) { f.one(); } }", "one").0, ["p/A.java:A::one"]);
    assert_eq!(go("{ <T extends A & B> void go(T f) { f.two(); } }", "two").0, ["p/B.java:B::two"]);
    assert_eq!(go("{ <T extends A & B, S extends T> void go(S f) { f.two(); } }", "two").0, ["p/B.java:B::two"]);
    assert_eq!(go("<HeldT extends A & B> { HeldT f; void go() { f.two(); } }", "two").0, ["p/B.java:B::two"]);
    assert_eq!(go("<HeldT extends A> { HeldT make() { return null; } void go() { HeldT f = make(); f.one(); } }", "one").0, ["p/A.java:A::one"]);
    assert_eq!(go("<HeldT extends A> { class In { HeldT f; void go() { f.one(); } } }", "one").0, ["p/A.java:A::one"]);
    // Neither has it.
    assert_eq!(go("{ <T extends A & B> void go(T f) { f.three(); } }", "three").0, Vec::<String>::new());
    // The variable of another method, and a class with its name.
    assert_eq!(go("{ <T extends A> void a(T f) {} <T extends B> void go(T f) { f.both(); } }", "both").0, ["p/B.java:B::both"]);
    assert_eq!(go("{ <Other extends A> void go(Other f) { f.one(); } }", "one").0, ["p/A.java:A::one"]);
    // `held` is a `Other` here, which is no `A&B`, and `Go` has no variable `M`.
    assert_ne!(go("extends Base<Other> { void go() { held.one(); } }", "one").1, CallResult::Outside);
    assert_eq!(link(&classes, "p/Base.java", "one").0, ["p/A.java:A::one"]);
}

/// `LOW, HIGH(2)` in an enum: each constant is made by a constructor of the enum.
#[test]
fn an_enum_constant_builds_its_enum() {
    let callers = |file: &str, text: &str| {
        let tmp = TempDir::new().unwrap();
        let store = index(tmp.path(), &[(file, text)]);
        let symbols = store.all_symbols().unwrap();
        let line = |id: Option<i64>| symbols.iter().find(|s| Some(s.id) == id).map(|s| (s.qualified_name.clone(), s.start_line as usize));
        let edges = store.all_edges().unwrap();
        let calls = edges.iter().filter(|e| e.kind.as_str() == "calls");
        let mut out: Vec<_> = calls.map(|e| (e.line.unwrap(), line(e.dst_symbol_id).unwrap())).collect();
        out.sort();
        out
    };
    let to = |line: usize, name: &str, at: usize| (line, (name.to_string(), at));
    let java = "enum Level {\n  LOW,\n  HIGH(2) { void go() {} };\n  Level() {}\n  Level(int a) {}\n  void go() {}\n}\nenum Plain { ONE }\nclass Other { enum Level { TOP } }\n";
    let expected = [
        to(2, "Level", 1),
        to(2, "Level::Level", 4),
        to(3, "Level", 1),
        to(3, "Level::Level", 5),
        to(8, "Plain", 8),
        to(9, "Other::Level", 9),
    ];
    assert_eq!(callers("Level.java", java), expected);
    // A Kotlin constant without arguments does not look like a call.
    let kotlin = "enum class Level(val a: Int) {\n  LOW(1),\n  HIGH(2)\n}\nenum class Plain { ONE }\n";
    assert_eq!(callers("Level.kt", kotlin), [to(2, "Level", 1), to(3, "Level", 1)]);
    // The constants are no use of the enum from outside.
    let tmp = TempDir::new().unwrap();
    let unused = index(tmp.path(), &[("Level.java", java)]).compute_dead_code_sql(None, true, None).unwrap().0.unused;
    let names: Vec<&str> = unused.iter().map(|s| s.symbol.qualified_name.as_str()).collect();
    assert!(names.contains(&"Plain"), "{names:?}");
}

/// C++: `CHECK(..);` with a block after it is no function `CHECK`, though the syntax tree says so when it does not
/// understand the arguments. The function around it is still the caller.
#[test]
fn a_cpp_macro_before_a_block_is_not_a_function() {
    let source = "void Setup();\nstruct Chain { Chain(); };\nChain::Chain() { Setup(); }\nvoid Check() {\n    REQUIRE(WITH_LOCK(cs_main, return chain.Tip()) == block100);\n\n    {\n        Setup();\n    }\n}\n";
    let files = [("check.cpp", source)];
    assert_eq!(names(&files), ["Chain", "Chain", "Check"]);
    let tmp = TempDir::new().unwrap();
    let callers: Vec<_> = index(tmp.path(), &files).raw_calls().unwrap().into_iter().filter(|c| c.callee == "Setup").map(|c| c.caller).collect();
    assert_eq!(callers, ["Chain::Chain", "Check"]);
}
