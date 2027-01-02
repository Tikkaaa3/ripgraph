//! When `impact` may answer `exact`: no call without a link can reach the target. Each rule of
//! `open_calls.rs` with an example and a near miss. A call that is linked as a guess makes it `complete`.

use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use std::fs;
use tempfile::TempDir;

/// The coverage `impact` states for `spec` in a repo of these files.
fn coverage(files: &[(&str, &str)], spec: &str) -> String {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let out = ripgraph::run_impact(tmp.path(), spec, None, 2, 3000, 0, ClassifierBackend::None, OutputFormat::Xml, false)
        .unwrap();
    let at = out.find("coverage=\"").unwrap() + "coverage=\"".len();
    out[at..].split('"').next().unwrap().to_string()
}

#[test]
fn a_receiver_without_a_type_leaves_the_answer_open() {
    let lib = "pub struct Color;\nimpl Color {\n    pub fn describe_flag(&self) {}\n}\npub struct Size;\nimpl Size {\n    pub fn describe_flag(&self) {}\n}\n";
    let untyped = ("src/lib.rs", "mod flags;\npub fn show() {\n    for f in other::all() { f.describe_flag(); }\n}\n");
    assert_eq!(coverage(&[("src/flags.rs", lib), untyped], "src/flags.rs:3"), "complete");
    let listed = ("src/lib.rs", "mod flags;\npub fn show(all: Vec<flags::Size>) {\n    for f in all.iter() { f.describe_flag(); }\n}\n");
    assert_eq!(coverage(&[("src/flags.rs", lib), listed], "src/flags.rs:3"), "exact");
    let typed = ("src/lib.rs", "mod flags;\npub fn show(f: &flags::Size) {\n    f.describe_flag();\n}\n");
    assert_eq!(coverage(&[("src/flags.rs", lib), typed], "src/flags.rs:3"), "exact");
}

#[test]
fn a_declared_type_without_the_member_closes_the_call() {
    let java = |receiver: &str| {
        format!("package p;\nclass Use {{\n  void go({receiver} x) {{ x.refresh(); }}\n}}\nclass Empty {{ }}\nclass Child extends lib.Panel {{ }}\n")
    };
    let target = ("src/p/View.java", "package p;\nclass View {\n  void refresh() {}\n}\n");
    let other = ("src/p/Other.java", "package p;\nclass Other {\n  void refresh() {}\n}\n");
    for (receiver, expected) in [("Empty", "exact"), ("Child", "exact"), ("lib.Panel", "exact"), ("java.util.List<View>", "exact")] {
        assert_eq!(coverage(&[target, other, ("src/p/Use.java", &java(receiver))], "src/p/View.java:3"), expected, "{receiver}");
    }
    let unknown = "package p;\nclass Use {\n  void go(java.util.List<View> x) { x.get(0).refresh(); }\n}\n";
    assert_eq!(coverage(&[target, other, ("src/p/Use.java", unknown)], "src/p/View.java:3"), "partial");
}

#[test]
fn super_of_a_library_base_closes_the_call() {
    let target = ("src/p/View.java", "package p;\nclass View {\n  void refresh() {}\n}\n");
    let base = |base: &str| format!("package p;\nclass Use extends {base} {{\n  void refresh() {{ super.refresh(); }}\n}}\n");
    assert_eq!(coverage(&[target, ("src/p/Use.java", &base("lib.Panel"))], "src/p/View.java:3"), "exact");
    // An anonymous class without a base the code shows: `super` is not one of `Use`.
    let php = "<?php\nclass View { function refresh() {} }\nclass Other { function refresh() {} }\nclass Use extends Panel {\n  function refresh() { return new class { function refresh() { parent::refresh(); } }; }\n}\n";
    assert_eq!(coverage(&[("a.php", php)], "a.php:2"), "exact");
}

#[test]
fn a_function_in_a_struct_field_keeps_go_calls_open() {
    let target = ("a/a.go", "package a\n\ntype Store struct{}\n\nfunc (s *Store) Fetch() {}\n");
    let field = ("b/b.go", "package b\n\ntype Api struct {\n\tFetch func()\n}\n\nfunc run(api *Api) {\n\tapi.Fetch()\n}\n");
    assert_eq!(coverage(&[target, field], "a/a.go:5"), "partial");
}

/// An interface of a library can hold a type of the repo. A pointer, a value that the code makes and the structs of the
/// standard library are never one.
#[test]
fn a_call_on_an_interface_of_a_library_stays_open() {
    let target = ("a/a.go", "package a\n\ntype Store struct{}\n\nfunc (s *Store) Close() error { return nil }\n\nfunc (s *Store) Error() string { return \"\" }\n");
    let names = "type closer = io.Closer\n\ntype file = *os.File\n\nvar made = zap.Config{}\n";
    let imports = "import (\n\t\"io\"\n\t\"os\"\n\tnative \"os\"\n\t\"go.uber.org/zap\"\n)";
    let user = |ty: &str, call: &str| coverage(&[target, ("b/b.go", &format!("package b\n\n{imports}\n\n{names}\nfunc run(x {ty}) {{\n\t{call}\n}}\n"))], "a/a.go:5");
    for ty in ["io.Closer", "zap.Core", "closer", "native.Root"] {
        assert_eq!(user(ty, "x.Close()"), "partial", "{ty}");
    }
    for ty in ["*os.File", "os.Root", "*zap.Logger", "file", "*native.Root"] {
        assert_eq!(user(ty, "x.Close()"), "exact", "{ty}");
    }
    assert_eq!(user("[]io.Closer", "x[0].Close()"), "partial");
    for call in ["zap.Config{}.Close()", "y := &zap.Config{}\n\ty.Close()", "y := new(zap.Core)\n\ty.Close()", "made.Close()"] {
        assert_eq!(user("int", call), "exact", "{call}");
    }
    let errors = ("b/b.go", "package b\n\nfunc run() string {\n\terr := load()\n\treturn err.Error()\n}\n");
    assert_eq!(coverage(&[target, errors], "a/a.go:7"), "partial", "an error can be of any type");
}

/// `struct { http.ResponseWriter }` has the methods of the interface, and a type of the repo can be in it.
#[test]
fn an_interface_of_a_library_in_a_go_type_keeps_calls_open() {
    let target = ("a/a.go", "package a\n\ntype Store struct{}\n\nfunc (s *Store) Close() error { return nil }\n\nfunc (s *Store) Error() string { return \"\" }\n");
    let user = |inside: &str, call: &str| {
        let user = format!("package b\n\nimport (\n\t\"io\"\n\t\"os\"\n)\n\ntype inner {inside}\n\ntype outer struct {{\n\tinner\n}}\n\nfunc run(x *inner, y outer) {{\n\t{call}\n}}\n");
        coverage(&[target, ("b/b.go", &user)], if call.contains("Error") { "a/a.go:7" } else { "a/a.go:5" })
    };
    for (inside, expected) in [
        ("struct {\n\tio.Closer\n}", "partial"),
        ("interface {\n\tio.ReadCloser\n\tName()\n}", "partial"),
        ("struct {\n\t*os.File\n}", "exact"),
    ] {
        assert_eq!((user(inside, "x.Close()").as_str(), user(inside, "y.Close()").as_str()), (expected, expected), "{inside}");
    }
    assert_eq!(user("struct {\n\terror\n}", "x.Error()"), "partial");
}

/// A call on an interface is linked to what its own program can hand to it. A test can hand on a type of its own, and a type
/// around another one of the same type calls itself there.
#[test]
fn a_go_call_on_an_interface_can_reach_a_type_of_a_test() {
    let app = "package app\n\ntype Runner interface {\n\tRun(n int) error\n}\n\ntype Plain struct{}\n\nfunc (p *Plain) Run(n int) error { return nil }\n\ntype Retry struct {\n\tinner Runner\n}\n\nfunc (r *Retry) Run(n int) error { return r.inner.Run(n) }\n\ntype Other struct{}\n\nfunc (o *Other) Run(n int) {}\n\nfunc start(r Runner) { r.Run(1) }\n";
    let fake = "package app\n\ntype fake struct{}\n\nfunc (f fake) Run(n int) error { return nil }\n";
    let files = [("go.mod", "module example.com/m\n"), ("app/app.go", app), ("app/app_test.go", fake)];
    for (target, expected) in [("app/app.go:9", "exact"), ("app/app.go:15", "partial"), ("app/app.go:19", "exact"), ("app/app_test.go:5", "partial")] {
        assert_eq!(coverage(&files, target), expected, "{target}");
    }
    // A test calls it, and that is another program.
    let in_test = "package use\n\nimport \"example.com/m/app\"\n\nfunc check(r app.Runner) { r.Run(1) }\n";
    let app = app.replace("func start(r Runner) { r.Run(1) }\n", "").replace("return r.inner.Run(n)", "return nil");
    let files = [("go.mod", "module example.com/m\n"), ("app/app.go", app.as_str()), ("app/app_test.go", fake), ("use/use_test.go", in_test)];
    assert_eq!(coverage(&files, "app/app_test.go:5"), "exact");
}

/// Go has no overloads and no default values. A call can hand on all that another one gives.
#[test]
fn a_go_method_takes_a_number_of_arguments() {
    let user = ("b/b.go", "package b\n\nfunc run(x any, more []int) {\n\ty := load()\n\ty.One(1, 2)\n\ty.Two(1, 2)\n\ty.Pair(both())\n\ty.Rest(1, more...)\n\ty.Least()\n\ty.Wait(nil, 1)\n}\n");
    for (method, expected) in [
        ("One(a int)", "exact"),
        ("Two(a, b int)", "partial"),
        ("Pair(a, b int)", "partial"),
        ("Rest(a int, more ...int)", "partial"),
        ("Least(a int, more ...int)", "exact"),
        ("Wait(in <-chan int, count int)", "partial"),
    ] {
        let target = format!("package a\n\ntype Store struct{{}}\n\nfunc (s *Store) {method} {{}}\n");
        assert_eq!(coverage(&[("a/a.go", &target), user], "a/a.go:5"), expected, "{method}");
    }
    let target = ("a/a.go", "package a\n\ntype Store struct{}\n\nfunc (s *Store) Pair(a, b int) {}\n");
    for (call, expected) in [("y.Pair((both()))", "partial"), ("(*lib.Pairs).Pair(y, 1, 2)", "partial"), ("y.Pair(y, 1, 2)", "exact"), ("(*y).Pair(y, 1, 2)", "exact")] {
        let user = format!("package b\n\nimport \"example.org/lib\"\n\nfunc run() {{\n\ty := lib.Load()\n\t{call}\n}}\n");
        assert_eq!(coverage(&[target, ("b/b.go", &user)], "a/a.go:5"), expected, "{call}");
    }
}

#[test]
fn a_function_without_self_is_never_called_on_a_value() {
    let user = ("src/lib.rs", "mod a;\npub fn go(cx: Vec<u8>) {\n    for part in cx.iter() { part.make_view(1); }\n}\n");
    let with_self = ("src/a.rs", "pub struct View;\nimpl View {\n    pub fn make_view(&self, n: u8) {}\n}\npub struct Other;\nimpl Other {\n    pub fn make_view(&self, n: u8) {}\n}\n");
    let without = ("src/a.rs", "pub struct View;\nimpl View {\n    pub fn make_view(n: u8) {}\n}\npub struct Other;\nimpl Other {\n    pub fn make_view(&self, n: u8) {}\n}\n");
    assert_eq!(coverage(&[with_self, user], "src/a.rs:3"), "complete");
    assert_eq!(coverage(&[without, user], "src/a.rs:3"), "exact");
}

#[test]
fn a_function_the_module_does_not_export_is_called_in_its_own_file() {
    let call = ("src/b.ts", "export function run(formatRow: any) {\n  return formatRow.x.formatRow(1);\n}\n");
    let hidden = ("src/a.ts", "function formatRow(n: number) { return n; }\nexport const other = 1;\n");
    let shown = ("src/a.ts", "export function formatRow(n: number) { return n; }\nexport const other = 1;\n");
    let again = ("src/c.ts", "export function formatRow(n: number) { return n; }\n");
    assert_eq!(coverage(&[hidden, call, again], "src/a.ts:1"), "exact");
    assert_eq!(coverage(&[shown, call, again], "src/a.ts:1"), "partial");
}

#[test]
fn a_lower_case_go_name_stays_in_its_package() {
    for (name, expected) in [("fetchAll", "exact"), ("FetchAll", "partial")] {
        let a = format!("package a\n\ntype Store struct{{}}\n\nfunc (s *Store) {name}() {{}}\n");
        let b = format!("package b\n\ntype Other struct{{}}\n\nfunc (s *Other) {name}() {{}}\n");
        let c = format!("package c\n\nfunc run(all []any) {{\n\tfor _, x := range all {{\n\t\tx.(interface{{ {name}() }}).{name}()\n\t}}\n}}\n");
        assert_eq!(coverage(&[("a/a.go", &a), ("b/b.go", &b), ("c/c.go", &c)], "a/a.go:5"), expected, "{name}");
    }
}

#[test]
fn a_call_with_too_many_arguments_is_not_one_of_a_java_method() {
    let call = |args: &str| format!("package p;\nclass Use {{\n  void go(java.util.List<View> x) {{ x.get(0).refresh({args}); }}\n}}\n");
    let target = ("src/p/View.java", "package p;\nclass View {\n  void refresh(int n) {}\n}\n");
    let other = ("src/p/Other.java", "package p;\nclass Other {\n  void refresh(int n) {}\n}\n");
    assert_eq!(coverage(&[target, other, ("src/p/Use.java", &call("1, 2"))], "src/p/View.java:3"), "exact");
    assert_eq!(coverage(&[target, other, ("src/p/Use.java", &call("1"))], "src/p/View.java:3"), "partial");
}

#[test]
fn a_free_function_is_not_called_on_a_value() {
    let files = [
        ("src/lib.rs", "mod a;\nmod b;\nmod c;\n"),
        ("src/a.rs", "pub fn clean_up(n: u8) {}\n"),
        ("src/b.rs", "pub struct One;\nimpl One {\n    pub fn clean_up(&self) {}\n}\npub struct Two;\nimpl Two {\n    pub fn clean_up(&self) {}\n}\n"),
        ("src/c.rs", "pub fn go(cx: Vec<u8>) {\n    for part in cx.iter() { part.clean_up(); }\n}\n"),
    ];
    assert_eq!(coverage(&files, "src/a.rs:1"), "exact");
    assert_eq!(coverage(&files, "src/b.rs:3"), "partial");
}

#[test]
fn a_member_of_a_type_without_a_name_can_be_called_on_a_value() {
    // The call may reach the member: it is linked as a guess, or the answer stays open.
    let rust = |target: &str| {
        let lib = "mod a;\nmod b;\npub fn go(cx: Vec<u8>) {\n    for part in cx.iter() { part.sort_key(); }\n}\n".to_string();
        let b = "pub struct One;\nimpl One {\n    pub fn sort_key(&self) {}\n}\n".to_string();
        vec![("src/lib.rs", lib), ("src/a.rs", target.to_string()), ("src/b.rs", b)]
    };
    let ruby = |target: &str| {
        let (b, c) = ("class One\n  def sort_key\n  end\nend\n", "def go(all)\n  all.first.sort_key\nend\n");
        vec![("a.rb", target.to_string()), ("b.rb", b.to_string()), ("c.rb", c.to_string())]
    };
    let kotlin = |target: &str| {
        let b = "package b\nclass One {\n    fun sortKey() {}\n}\n";
        let c = "package c\nfun go(all: Unknown) {\n    all.first().sortKey()\n}\n";
        vec![("A.kt", format!("package a\n{target}")), ("B.kt", b.to_string()), ("C.kt", c.to_string())]
    };
    for (files, spec, expected) in [
        (rust("pub trait Key {\n    fn len2(&self);\n}\nimpl Key for [u8] {\n    fn sort_key(&self) {}\n}\n"), "src/a.rs:5", "complete"),
        (rust("pub trait Key {\n    fn len2(&self);\n}\nimpl Key for &str {\n    fn sort_key(&self) {}\n}\n"), "src/a.rs:5", "complete"),
        (rust("pub trait Key {\n    fn len2(&self);\n}\nimpl Key for (u8, u8) {\n    fn sort_key(&self) {}\n}\n"), "src/a.rs:5", "complete"),
        (rust("\n\n\n\npub fn sort_key() {}\n"), "src/a.rs:5", "exact"),
        (ruby("Item = Class.new(Base) do\n  def sort_key\n  end\nend\n"), "a.rb:2", "partial"),
        (ruby("Item.class_eval do\n  def sort_key\n  end\nend\n"), "a.rb:2", "partial"),
        (ruby("item = Item.new\ndef item.sort_key\nend\n"), "a.rb:2", "partial"),
        (kotlin("fun make(): Job = object : Job {\n    override fun sortKey() {}\n}\n"), "A.kt:3", "partial"),
        (kotlin("\nfun sortKey() {}\n"), "A.kt:3", "exact"),
    ] {
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        assert_eq!(coverage(&files, spec), expected, "{}", files.iter().find(|f| spec.starts_with(f.0)).unwrap().1);
    }
}

#[test]
fn a_function_of_a_rust_module_is_no_method() {
    let glob = "pub struct Glob;\nimpl Glob {\n    pub fn from_text(s: &str) -> Glob { Glob }\n}\npub struct Other;\nimpl Other {\n    pub fn from_text(s: &str) -> Other { Other }\n}\n";
    for (call, expected) in [("library::from_text(s)", "exact"), ("make(s).from_text(s)", "exact"), ("Vec::<Glob>::from_text(s)", "exact")] {
        let user = format!("mod glob;\npub fn go(s: &str) {{\n    let x = {call};\n}}\n");
        assert_eq!(coverage(&[("src/lib.rs", &user), ("src/glob.rs", glob)], "src/glob.rs:3"), expected, "{call}");
    }
    // The function itself can be meant.
    let user = "mod text;\nmod other;\npub fn go(s: &str) {\n    library::from_text(s);\n}\n";
    let files = [("src/lib.rs", user), ("src/text.rs", "pub fn from_text(s: &str) {}\n"), ("src/other.rs", "pub fn from_text(s: &str) {}\n")];
    assert_eq!(coverage(&files, "src/text.rs:1"), "complete");
}

#[test]
fn a_c_function_is_known_by_its_name() {
    let header = ("rows.h", "int draw_row(int n);\n");
    let user = ("main.c", "#include \"rows.h\"\nint go(void) { return draw_row(1); }\n");
    let one = ("rows.c", "int draw_row(int n) { return n; }\n");
    let two = ("more/rows.c", "int draw_row(int n) { return n + 1; }\n");
    let scripts = [("rows.js", "function drawRow(n) { return n; }\n"), ("main.js", "function go() { return drawRow(1); }\n")];
    assert_eq!(coverage(&[header, user, one], "rows.c:1"), "exact");
    // Two programs, or two systems. And scripts share their names with all the others of a page, if they are on one.
    assert_eq!(coverage(&[header, user, one, two], "rows.c:1"), "complete");
    assert_eq!(coverage(&scripts, "rows.js:1"), "complete");
}

#[test]
fn a_guess_among_the_callers_is_not_open_too() {
    let types = |n: usize| (0..n).map(|i| format!("pub struct T{i};\nimpl T{i} {{\n    pub fn paint(&self) {{}}\n}}\n")).collect::<String>();
    let user = ("src/lib.rs", "mod a;\npub fn go(all: Vec<u8>) {\n    for one in all.iter() { one.paint(); }\n}\n");
    // The call has a link to each of two methods, and to none of many.
    for (n, expected) in [(2, "complete"), (40, "partial")] {
        assert_eq!(coverage(&[user, ("src/a.rs", &types(n))], "src/a.rs:3"), expected, "{n}");
    }
}

#[test]
fn an_import_of_all_names_that_leads_nowhere_keeps_rust_calls_open() {
    for (import, expected) in [("crate::made::*", "partial"), ("app::made::*", "partial"), ("other::made::*", "exact"), ("crate::two::*", "exact")] {
        let user = format!("use {import};\npub fn go() {{\n    opt();\n}}\n");
        let files = [
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            ("src/lib.rs", "mod one;\nmod two;\nmod user;\ninclude!(\"made.rs.in\");\n"),
            ("src/one.rs", "pub fn opt() {}\n"),
            ("src/two.rs", "pub fn opt() {}\n"),
            ("src/user.rs", user.as_str()),
        ];
        assert_eq!(coverage(&files, "src/one.rs:1"), expected, "{import}");
    }
}

#[test]
fn the_test_module_of_a_rust_file_does_not_open_its_calls() {
    // `use super::*` there is the file itself.
    let lib = "mod one;\nmod two;\npub fn go() {\n    opt();\n}\nmod tests {\n    use super::*;\n    fn t() {\n        go();\n    }\n}\n";
    let files = [("Cargo.toml", "[package]\nname = \"app\"\n"), ("src/lib.rs", lib), ("src/one.rs", "pub fn opt() {}\n"), ("src/two.rs", "pub fn opt() {}\n")];
    assert_eq!(coverage(&files, "src/one.rs:1"), "exact");
}

#[test]
fn a_go_package_with_the_name_of_a_field_closes_the_call() {
    let own = "package m\n\ntype Policy struct{}\n\nfunc (p *Policy) Rules() {}\n\nfunc g(p *Policy) {\n\tp.Rules()\n}\n\ntype Other struct{}\n\nfunc (o *Other) Rules() {}\n";
    let user = |call: &str| format!("package m\n\nimport \"example.com/ext/policy\"\n\ntype tc struct{{ policy *Policy }}\n\nfunc f(tt tc) {{\n\tpolicy.Do()\n\t{call}\n}}\n");
    let answer = |call: &str| {
        let user = user(call);
        coverage(&[("go.mod", "module example.com/m\n"), ("a.go", user.as_str()), ("p.go", own)], "Policy::Rules")
    };
    // Of the library.
    assert_eq!(answer("policy.Rules()"), "exact");
    assert_eq!(answer("policy.Default.Rules()"), "exact");
    // The field: a caller that is found.
    assert_eq!(answer("tt.policy.Rules()"), "exact");
    // A field of a type of the library can hold it.
    assert_eq!(answer("policy.New().Current.Rules()"), "partial");
}

#[test]
fn a_swift_helper_for_tuples_may_take_a_value() {
    let helper = "func XCTAssertPairs<T, U>(_ lhs: (T, U), _ rhs: (T, U)) {}\nfunc XCTAssertPairs(_ all: [(name: String, size: Int)], _ sizes: [String: Int]) {}\n";
    let answer = |call: &str, line: &str| {
        let user = format!("import XCTest\n\nfunc testIt(a: A, b: B) {{\n    {call}\n}}\n");
        coverage(&[("Sources/App/Help.swift", helper), ("Sources/App/Use.swift", user.as_str())], &format!("Sources/App/Help.swift:{line}"))
    };
    // Nothing shows whether `a.x` is a tuple.
    assert_eq!(answer("XCTAssertPairs(a.x, b.x)", "1"), "partial");
    assert_eq!(answer("XCTAssertPairs(a.x, b.x)", "2"), "partial");
    // Literals are none.
    assert_eq!(answer("XCTAssertPairs(a.x, 2)", "1"), "exact");
    assert_eq!(answer("XCTAssertPairs([\"a\", \"b\"], a.x)", "2"), "exact");
    assert_eq!(answer("XCTAssertPairs([(\"a\", 1)], [\"a\": 1])", "2"), "exact");
}

#[test]
fn a_call_in_the_body_of_a_c_macro_keeps_the_answer_open() {
    let header = "#include \"alloc.h\"\n#define s_malloc zmalloc\n#define CHECK(x, report) \\\n    if (!(x)) \\\n        report_bad(#x, \"quoted(1)\"); \\\n    report(x)\n#define ROW(a) a##_row(1)\n#define LOG(x) __attribute__((format(x, 1)))\n#define DECLARE int declared(int n);\n#define RUN hidden(1)\n";
    let source = "#include \"alloc.h\"\nvoid *zmalloc(int size) { return 0; }\nvoid report_bad(char *text, char *more) {}\nvoid quoted(int n) {}\nvoid report(int n) {}\nvoid _row(int n) {}\nvoid format(int n, int m) {}\nint declared(int n) { return n; }\nstatic void hidden(int n) {}\nstatic void nearby(int n) {}\n#define NEAR nearby(1)\n";
    let user = "#include \"sds.h\"\nvoid *sdsnew(int n) { CHECK(n, nearby2); NEAR; return s_malloc(n); }\n";
    let files = [("alloc.h", "void *zmalloc(int size);\n"), ("sds.h", header), ("alloc.c", source), ("sds.c", user)];
    for (function, expected) in [
        ("zmalloc", "partial"),
        ("report_bad", "partial"),
        ("nearby", "partial"),
        // In a string, a parameter, a part of a name, an attribute, a declaration, and a function of another file's own.
        ("quoted", "exact"),
        ("report", "exact"),
        ("_row", "exact"),
        ("format", "exact"),
        ("declared", "exact"),
        ("hidden", "exact"),
    ] {
        let line = source.lines().position(|line| line.contains(&format!("{function}("))).unwrap() + 1;
        assert_eq!(coverage(&files, &format!("alloc.c:{line}")), expected, "{function}");
    }
}

#[test]
fn a_c_macro_that_no_code_uses_keeps_no_answer_open() {
    let header = "int grow(int n);\n#define GROW(n) grow(n)\n#define ALL_GROW(n) do { \\\n    GROW(n); \\\n} while (0)\n";
    let source = "#include \"grow.h\"\nint grow(int n) { return n; }\n";
    let answer = |more: &str, table: &str| {
        let user = format!("#include \"grow.h\"\n{more}\n");
        coverage(&[("grow.h", header), ("grow.c", source), ("user.c", &user), ("table.def", table)], "grow.c:2")
    };
    // A comment, a string, a test for the macro, a part of another name and another macro that nobody uses are no use.
    assert_eq!(answer("/* GROW(1) */\n#ifdef GROW\nconst char *s = \"GROW(1)\"; // ALL_GROW(2)\n#endif\nint REGROW(int);", ""), "exact");
    assert_eq!(answer("int f(void) { return GROW(1); }", ""), "partial");
    assert_eq!(answer("void f(void) { ALL_GROW(1); }", ""), "partial");
    // Without arguments, at the top of a file, and in a file that only other code includes.
    assert_eq!(answer("#define NEXT (GROW(1) + 1)\nint f(void) { return NEXT; }", ""), "partial");
    assert_eq!(answer("int (*steps[])(int) = { GROW };", ""), "partial");
    assert_eq!(answer("int f(void);", "ROW(1, GROW(2))\n"), "partial");
}

#[test]
fn a_c_macro_calls_the_function_that_its_body_names() {
    let header = "#pragma once\n#include \"rows.h\"\n#define size(x) ((x).n)\n#define ROUND(x) size(x)\n#define MAKE(x) ::rows::Table::create(x)\n#define TAKE(x) std::take(x)\n#define TITLE(x) ::title(x)\n#define OPEN(x) CLASS_OF(x)::open(x)\n#define BODY(a) void CLASS_OF(a)::body()\n#define DONE(x) (x)->done()\n#define BUILD(x) ::rows::Table(x)\n";
    let rows = "#pragma once\nnamespace rows {\nstruct Table {\n  Table(int n) {}\n  static int create(int n) { return n; }\n  static int open(int n) { return n; }\n  void body() {}\n  void done() {}\n  int title(int n) { return n; }\n};\nstruct List {\n  List(int n) {}\n  static int create(int n) { return n; }\n  static int take(int n) { return n; }\n};\ninline int done(int n) { return n; }\n}\ninline int title(int n) { return n; }\n";
    let other = "#include \"rows.h\"\nint size(int n) { return n; }\nint total(int n) { return n; }\n";
    let user = "#include \"macros.h\"\nvoid use(rows::Table *t) { ROUND(t); MAKE(1); TAKE(1); TITLE(1); OPEN(t); DONE(t); BUILD(1); }\nBODY(x) {}\n";
    let files = [("macros.h", header), ("rows.h", rows), ("other.cpp", other), ("user.cpp", user)];
    for (place, expected) in [
        // `Table::create` and not `List::create`, and `::title` is no method.
        ("rows.h:5", "partial"),
        ("rows.h:13", "exact"),
        ("rows.h:18", "partial"),
        ("rows.h:9", "exact"),
        // `std::take`, and the macro `size` beside `ROUND`.
        ("rows.h:14", "exact"),
        ("other.cpp:2", "exact"),
        // The class is not known, and `void X::body()` is a definition.
        ("rows.h:6", "partial"),
        ("rows.h:7", "exact"),
        // A method of some object, no function.
        ("rows.h:8", "partial"),
        ("rows.h:16", "exact"),
        ("rows.h:4", "partial"),
    ] {
        assert_eq!(coverage(&files, place), expected, "{place}");
    }
    // A header with the function and a macro of its name for two platforms.
    let both = "int size(int n);\n#ifdef FAST\n#define size(x) (x)\n#endif\n#define ROUND(x) size(x)\n";
    assert_eq!(coverage(&[("size.h", both), ("size.c", "#include \"size.h\"\nint size(int n) { return n; }\nint f(int n) { return ROUND(n); }\n")], "size.c:2"), "partial");
}

#[test]
fn a_base_of_a_library_can_use_a_php_trait_of_the_repo() {
    let clock = |kind: &str| format!("<?php\nnamespace App;\n{kind} Clock {{\n    function freeze() {{}}\n}}\n");
    let user = |call: &str| format!("<?php\nnamespace App;\nuse Lib\\TestCase;\nuse Lib\\Mail;\nclass MailTest extends TestCase {{\n    function testIt(Mail $mail) {{ {call}; }}\n}}\n");
    let answer = |kind: &str, call: &str| coverage(&[("src/Clock.php", clock(kind).as_str()), ("tests/MailTest.php", user(call).as_str())], "src/Clock.php:4");
    assert_eq!(answer("trait", "$this->freeze()"), "partial");
    // A value of the library, and a method of a class that is no base.
    assert_eq!(answer("trait", "$mail->freeze()"), "exact");
    assert_eq!(answer("class", "$this->freeze()"), "exact");
}
