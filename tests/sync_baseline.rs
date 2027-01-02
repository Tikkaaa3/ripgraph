use ripgraph::{index_repo, store::GraphStore, sync_files};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn write(root: &Path, file: &str, text: &str) {
    fs::write(root.join(file), text).unwrap();
}

fn edges(root: &Path, kind: &str) -> Vec<(String, String, String)> {
    let store = GraphStore::open(root).unwrap();
    let files = store.all_files().unwrap();
    let symbols = store.all_symbols().unwrap();
    let path = |id| files.iter().find(|f| f.id == id).unwrap().path.clone();
    let mut result = Vec::new();
    for e in store.all_edges().unwrap() {
        if e.kind.as_str() == kind {
            let target = e
                .dst_symbol_id
                .map(|id| {
                    symbols
                        .iter()
                        .find(|s| s.id == id)
                        .unwrap()
                        .qualified_name
                        .clone()
                })
                .unwrap_or_default();
            result.push((path(e.src_file_id), path(e.dst_file_id), target));
        }
    }
    result.sort();
    result
}

#[test]
fn sync_rechecks_unedited_files_on_both_sides_of_thresholds() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "guide.md", "# BuildWidget\n");
    // Keep scoped sync active even when the threshold removes every other edge.
    write(
        root,
        "anchor.ts",
        "function step() {}\nfunction run() { step(); }\n",
    );
    let def = "export function BuildWidget() {}\n";
    let route = "const endpoint = '/api/widgets/list';\n";
    for i in 0..12 {
        write(
            root,
            &format!("m{i}.ts"),
            &format!("{route}{}", if i < 2 { def } else { "" }),
        );
    }
    index_repo(root, 0, true).unwrap();
    let docs = edges(root, "doc_mentions");
    let routes = edges(root, "route_link");
    assert_eq!(docs.len(), 2);
    assert_eq!(routes.len(), 12 * 11);

    write(root, "new.ts", &format!("{def}{route}"));
    sync_files(root, &["new.ts".into()]).unwrap();
    assert!(edges(root, "doc_mentions").is_empty());
    assert!(edges(root, "route_link").is_empty());
    fs::remove_file(root.join("new.ts")).unwrap();
    sync_files(root, &["new.ts".into()]).unwrap();
    assert_eq!(edges(root, "doc_mentions"), docs);
    assert_eq!(edges(root, "route_link"), routes);
}

#[test]
fn sync_resolves_inherited_calls_using_the_defining_files_imports() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for file in ["parent.js", "other.js"] {
        write(
            root,
            file,
            "export function Base() {}\nBase.work = function() {};\n",
        );
    }
    write(
        root,
        "child.js",
        "import { Base } from './parent';\nexport class Child extends Base {}\n",
    );
    let caller = "import { Child } from './child';\nexport function run() { Child.work(); }\n";
    write(root, "caller.js", caller);
    index_repo(root, 0, true).unwrap();
    let initial = edges(root, "calls");
    assert_eq!(
        initial,
        [("caller.js".into(), "parent.js".into(), "Base::work".into())]
    );
    write(
        root,
        "caller.js",
        &caller.replace("Child.work()", "return Child.work()"),
    );
    sync_files(root, &["caller.js".into()]).unwrap();
    assert_eq!(edges(root, "calls"), initial);
}

#[test]
fn sync_revisits_callers_of_descendants_after_a_base_change() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "parent.py",
        "class Base:\n    def work(self): pass\nclass Other:\n    def work(self): pass\n",
    );
    let middle = "from parent import Base\nclass Middle(Base): pass\n";
    write(root, "middle.py", middle);
    write(
        root,
        "child.py",
        "from middle import Middle\nclass Child(Middle): pass\n",
    );
    write(
        root,
        "caller.py",
        "from child import Child\n\ndef run():\n    obj = Child()\n    obj.work()\n",
    );
    index_repo(root, 0, true).unwrap();
    assert!(edges(root, "calls").iter().any(|e| e.2 == "Base::work"));
    write(root, "middle.py", &middle.replace("Base", "Other"));
    sync_files(root, &["middle.py".into()]).unwrap();
    let synced = edges(root, "calls");
    assert!(synced.iter().any(|e| e.2 == "Other::work"));
    index_repo(root, 0, true).unwrap();
    assert_eq!(synced, edges(root, "calls"));
}

#[test]
fn sync_updates_receivers_when_an_unrelated_return_type_changes() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "types.rs",
        "pub struct Handle; impl Handle { pub fn read(&self) {} }",
    );
    write(root, "provider.rs", "pub fn lock() -> Handle { todo!() }");
    write(
        root,
        "caller.rs",
        "fn run() { let lock = make(); lock.read(); }",
    );
    index_repo(root, 0, true).unwrap();
    let calls = edges(root, "calls");
    assert_eq!(
        calls,
        [("caller.rs".into(), "types.rs".into(), "Handle::read".into())]
    );
    // Neither the caller nor its old destination points at provider.rs.
    write(root, "provider.rs", "pub fn lock() -> Other { todo!() }");
    sync_files(root, &["provider.rs".into()]).unwrap();
    assert!(edges(root, "calls").is_empty());
    write(root, "provider.rs", "pub fn lock() -> Handle { todo!() }");
    sync_files(root, &["provider.rs".into()]).unwrap();
    assert_eq!(edges(root, "calls"), calls);
}

#[test]
fn git_only_commit_refreshes_cochange_before_marking_head_clean() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    for i in 0..2 {
        for file in ["a.py", "b.py"] {
            write(root, file, &format!("value = {i}\n"));
        }
        git(&["add", "a.py", "b.py"]);
        git(&["commit", "-qm", "pair"]);
    }
    // Seed a shorter history so the metadata-only commit changes the effective window.
    index_repo(root, 1, true).unwrap();
    assert!(edges(root, "co_change").is_empty());
    write(root, "workflow.yml", "name: example\n");
    git(&["add", "workflow.yml"]);
    git(&["commit", "-qm", "workflow"]);
    let stats = sync_files(root, &[]).unwrap();
    assert_eq!(stats.files_parsed, 0);
    assert_eq!(stats.cochange_pairs, 1);
    assert_eq!(edges(root, "co_change").len(), 2);
    assert_eq!(
        stats.edges_total,
        GraphStore::open(root).unwrap().edge_count().unwrap()
    );
}

#[test]
fn ui_breaks_equal_link_weights_by_content() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for name in ["z", "a", "m"] {
        fs::create_dir(root.join(name)).unwrap();
        write(
            root,
            &format!("{name}/index.ts"),
            "export function f() {}\n",
        );
    }
    write(root, "all.ts", "import { f as z } from './z/index';\nimport { f as m } from './m/index';\nimport { f as a } from './a/index';\nexport function all() { z(); m(); a(); }\n");
    index_repo(root, 0, true).unwrap();
    let overview = ripgraph::ui::build_ui_overview(root).unwrap();
    let nodes = overview["nodes"].as_array().unwrap();
    let path = |id: &serde_json::Value| {
        nodes.iter().find(|n| n["id"] == *id).unwrap()["path"]
            .as_str()
            .unwrap()
    };
    let links: Vec<_> = overview["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|link| {
            (
                std::cmp::Reverse(link["count"].as_u64().unwrap()),
                path(&link["source"]),
                path(&link["target"]),
                link["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(links.len() >= 3);
    assert!(links.is_sorted());
    let modules = overview["module_edges"].as_array().unwrap();
    assert!(modules.len() >= 3);
    assert!(modules
        .windows(2)
        .all(|pair| pair[0]["to"].as_str() < pair[1]["to"].as_str()));
}

/// The calls after a sync of these files. A new index of the folder has the same.
fn copy_files(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_file() {
            fs::copy(entry.path(), target).unwrap();
        } else if !entry.file_name().to_string_lossy().starts_with('.') {
            copy_files(&entry.path(), &target);
        }
    }
}

fn synced_calls(root: &Path, paths: &[&str]) -> Vec<(String, String, String)> {
    sync_files(root, &paths.iter().map(|p| p.to_string()).collect::<Vec<_>>()).unwrap();
    let fresh = TempDir::new().unwrap();
    copy_files(root, fresh.path());
    index_repo(fresh.path(), 0, true).unwrap();
    assert_eq!(edges(root, "calls"), edges(fresh.path(), "calls"), "{paths:?}");
    assert_eq!(call_results(root), call_results(fresh.path()), "{paths:?}");
    edges(root, "calls")
}

/// Why each call has no link, or not all.
fn call_results(root: &Path) -> Vec<String> {
    let store = GraphStore::open(root).unwrap();
    let files: std::collections::HashMap<i64, String> = store.all_files().unwrap().into_iter().map(|f| (f.id, f.path)).collect();
    let calls = store.raw_calls().unwrap().into_iter();
    let mut results: Vec<String> = calls.map(|call| format!("{}:{} {} {:?}", files[&call.file_id], call.line, call.callee, call.result)).collect();
    results.sort();
    results
}

#[test]
fn sync_follows_a_cpp_name_for_a_type() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    for (file, text) in [
        ("a.h", "struct A { void go(); };\n"),
        ("a.cpp", "#include \"a.h\"\nvoid A::go() {}\n"),
        ("b.h", "struct B { void go(); };\n"),
        ("b.cpp", "#include \"b.h\"\nvoid B::go() {}\n"),
        ("names.h", "#include \"a.h\"\n#include \"b.h\"\nusing Input = A;\n"),
        ("more.h", "#include \"names.h\"\nusing Inner = Input;\n"),
        ("sub.h", "#include \"more.h\"\nclass Sub : public Inner { public: void run(); };\n"),
        ("sub.cpp", "#include \"sub.h\"\nvoid Sub::run() { go(); }\n"),
        ("main.cpp", "#include \"more.h\"\nvoid run(Inner& in) { in.go(); }\n"),
    ] {
        write(root, file, text);
    }
    index_repo(root, 0, true).unwrap();
    let to = |class: &str| {
        let target = format!("{}.cpp", class.to_lowercase());
        ["main.cpp", "sub.cpp"].map(|file| (file.to_string(), target.to_string(), format!("{class}::go"))).to_vec()
    };
    assert_eq!(edges(root, "calls"), to("A"));
    write(root, "names.h", "#include \"a.h\"\n#include \"b.h\"\nusing Input = B;\n");
    assert_eq!(synced_calls(root, &["names.h"]), to("B"));
    // The name goes away, and comes back as a `typedef`.
    write(root, "names.h", "#include \"a.h\"\n#include \"b.h\"\n");
    synced_calls(root, &["names.h"]);
    write(root, "names.h", "#include \"a.h\"\n#include \"b.h\"\ntypedef A Input;\n");
    assert_eq!(synced_calls(root, &["names.h"]), to("A"));
}

#[test]
fn sync_follows_the_default_arguments_of_a_prototype() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let header = |flags: &str| format!("int open_it(int a, int flags{flags});\n");
    write(root, "open.h", &header(""));
    write(root, "open.cpp", "#include \"open.h\"\nint open_it(int a, int flags) { return a; }\n");
    // Neither includes the header itself.
    write(root, "all.h", "#include \"open.h\"\n");
    write(root, "main.cpp", "#include \"all.h\"\nint run() { return open_it(1); }\n");
    index_repo(root, 0, true).unwrap();
    assert_eq!(edges(root, "calls"), []);
    write(root, "open.h", &header(" = 0"));
    let to = vec![("main.cpp".to_string(), "open.cpp".to_string(), "open_it".to_string())];
    assert_eq!(synced_calls(root, &["open.h"]), to);
    write(root, "open.h", &header(""));
    assert_eq!(synced_calls(root, &["open.h"]), []);
}

#[test]
fn sync_revisits_calls_of_a_source_that_starts_to_include_its_header() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let body = "int limit(int a) { return a; }\n";
    for (file, text) in [
        ("policy.h", "int limit(int a);\n"),
        ("policy.cpp", body),
        ("other.cpp", "namespace other { int limit(int a) { return a + 1; } }\n"),
        ("third.cpp", "namespace third { int limit(int a) { return a + 2; } }\n"),
        ("main.cpp", "#include \"policy.h\"\nint run() { return limit(1); }\n"),
    ] {
        write(root, file, text);
    }
    index_repo(root, 0, true).unwrap();
    write(root, "policy.cpp", &format!("#include \"policy.h\"\n{body}"));
    let to = vec![("main.cpp".to_string(), "policy.cpp".to_string(), "limit".to_string())];
    assert_eq!(synced_calls(root, &["policy.cpp"]), to);
    write(root, "policy.cpp", body);
    synced_calls(root, &["policy.cpp"]);
}

#[test]
fn sync_revisits_files_that_see_a_header_through_others() {
    let start = [
        ("near.h", "static inline int area(void) { return 1; }\n"),
        ("far.h", "static inline int area(void) { return 2; }\n"),
        ("mid.h", "#include \"near.h\"\n"),
        ("all.h", "#include \"mid.h\"\n"),
        ("main.c", "#include \"all.h\"\nint run(void) { return area(); }\n"),
        // With three of that name, nothing is guessed.
        ("third.h", "static inline int area(void) { return 3; }\n"),
    ];
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    for (file, text) in start {
        write(root, file, text);
    }
    index_repo(root, 0, true).unwrap();
    let to = |target: &str| vec![("main.c".to_string(), target.to_string(), "area".to_string())];
    assert_eq!(edges(root, "calls"), to("near.h"));
    let sync = |paths: &[&str]| synced_calls(root, paths);
    // Two headers away: one includes something else, moves, and comes back.
    write(root, "mid.h", "#include \"far.h\"\n");
    assert_eq!(sync(&["mid.h"]), to("far.h"));
    fs::rename(root.join("mid.h"), root.join("moved.h")).unwrap();
    assert_eq!(sync(&["mid.h", "moved.h"]), vec![]);
    fs::rename(root.join("moved.h"), root.join("mid.h")).unwrap();
    assert_eq!(sync(&["mid.h", "moved.h"]), to("far.h"));
}

#[test]
fn sync_follows_the_source_file_of_the_own_js_package() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("src/sub")).unwrap();
    for (file, text) in [
        ("package.json", "{\"name\": \"pack\", \"exports\": {\".\": \"./build/pack.module.js\"}}"),
        ("src/sub/Pack.js", "export class Card { constructor() {} }\n"),
        ("src/other.js", "export class Card { constructor() {} }\n"),
        ("go.js", "import { Card } from 'pack';\nexport function go() { return new Card(); }\n"),
    ] {
        write(root, file, text);
    }
    index_repo(root, 0, true).unwrap();
    let to = |calls: Vec<(String, String, String)>| calls.into_iter().map(|(_, file, _)| file).collect::<Vec<_>>();
    assert_eq!(to(edges(root, "calls")), ["src/sub/Pack.js"]);
    // The file nearest to `src/` is the source of the package.
    write(root, "src/Pack.js", "export { Card } from './other.js';\n");
    assert_eq!(to(synced_calls(root, &["src/Pack.js"])), ["src/other.js"]);
    fs::remove_file(root.join("src/Pack.js")).unwrap();
    assert_eq!(to(synced_calls(root, &["src/Pack.js"])), ["src/sub/Pack.js"]);
}

#[test]
fn sync_follows_the_main_file_of_a_folder() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::create_dir_all(root.join("test")).unwrap();
    let give = "function start () {}\nmodule.exports = { start }\n";
    for (file, text) in [
        ("package.json", "{\"main\": \"lib/app.js\"}"),
        ("index.js", give),
        ("lib/app.js", give),
        ("test/a.js", "const { start } = require('..')\nstart()\n"),
    ] {
        write(root, file, text);
    }
    index_repo(root, 0, true).unwrap();
    let to = |calls: Vec<(String, String, String)>| calls.into_iter().map(|(_, file, _)| file).collect::<Vec<_>>();
    assert_eq!(to(edges(root, "calls")), ["lib/app.js"]);
    fs::remove_file(root.join("lib/app.js")).unwrap();
    assert_eq!(to(synced_calls(root, &["lib/app.js"])), ["index.js"]);
    write(root, "lib/app.js", give);
    assert_eq!(to(synced_calls(root, &["lib/app.js"])), ["lib/app.js"]);
    write(root, "package.json", "{\"main\": \"index.js\"}");
    assert_eq!(to(synced_calls(root, &["package.json"])), ["index.js"]);
}

/// A class has another base when its file imports that name from elsewhere, though no class changed.
/// A call on the old base no longer reaches the class, one on the new base does.
#[test]
fn sync_follows_an_import_that_gives_a_class_another_base() {
    let base = |package: &str| format!("package {package};\npublic class Base {{\n  public void run(int a) {{}}\n}}\n");
    let kotlin = |package: &str| format!("package {package}\nopen class Base {{\n  open fun run(a: Int) {{}}\n}}\n");
    let python = "class Base:\n    def run(self, a): pass\n";
    let cases: [(&str, [String; 2], &str, &str); 3] = [
        (
            "kt",
            ["a", "b"].map(kotlin),
            "package c\nimport a.Base\nclass Sub : Base() {\n  override fun run(a: Int) {}\n}\n",
            "package d\nimport a.Base\nfun go(b: Base) {\n  b.run(1)\n}\n",
        ),
        (
            "java",
            ["a", "b"].map(base),
            "package c;\nimport a.Base;\npublic class Sub extends Base {\n  public void run(int a) {}\n}\n",
            "package d;\nimport a.Base;\nclass Use {\n  void go(Base b) {\n    b.run(1);\n  }\n}\n",
        ),
        (
            "py",
            [python.to_string(), python.to_string()],
            "from a.base import Base\nclass Sub(Base):\n    def run(self, a): pass\n",
            "from a.base import Base\ndef go(b: Base):\n    b.run(1)\n",
        ),
    ];
    for (ext, bases, sub, user) in cases {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let base = if ext == "py" { "base" } else { "Base" };
        for dir in ["a", "b", "c", "d"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for (dir, text) in ["a", "b"].iter().zip(&bases) {
            write(root, &format!("{dir}/{base}.{ext}"), text);
        }
        let sub_file = format!("c/Sub.{ext}");
        write(root, &sub_file, sub);
        write(root, &format!("d/Use.{ext}"), user);
        for dir in ["a", "b", "c", "d"].iter().filter(|_| ext == "py") {
            write(root, &format!("{dir}/__init__.py"), "");
        }
        index_repo(root, 0, true).unwrap();
        let reaches_sub = |calls: Vec<(String, String, String)>| calls.iter().any(|(_, to, _)| *to == sub_file);
        assert!(reaches_sub(edges(root, "calls")), "{ext}");
        let other = sub.replace("import a.Base", "import b.Base").replace("from a.base", "from b.base");
        write(root, &sub_file, &other);
        assert!(!reaches_sub(synced_calls(root, &[&sub_file])), "{ext}");
        write(root, &sub_file, sub);
        assert!(reaches_sub(synced_calls(root, &[&sub_file])), "{ext}");
    }
}

/// C#: what one file of a `partial` class adds or takes away changes the calls in its other files.
#[test]
fn sync_follows_the_other_files_of_a_partial_class() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let part = |base: &str, member: &str| format!("namespace P;\npublic partial class Two{base} {{\n{member}}}\n");
    write(root, "Base.cs", "namespace P;\npublic class Base {\n  protected void InBase(int x) {}\n}\n");
    write(root, "Two.cs", &part(" : Base", "  void Own(int x) {}\n"));
    write(root, "Two.Go.cs", "namespace P;\npublic partial class Two {\n  void Go() {\n    InBase(1);\n    Own(1);\n  }\n}\n");
    // So many of one name that the name alone links to none.
    for i in 0..5 {
        write(root, &format!("Far{i}.cs"), &format!("namespace Q;\npublic class Far{i} {{\n  public void InBase(int x) {{}}\n  public void Own(int x) {{}}\n}}\n"));
    }
    index_repo(root, 0, true).unwrap();
    let from_go = |calls: Vec<(String, String, String)>| {
        calls.into_iter().filter(|(from, ..)| from == "Two.Go.cs").map(|(_, _, to)| to).collect::<Vec<_>>()
    };
    let own = "  void Own(int x) {}\n";
    assert_eq!(from_go(edges(root, "calls")), ["Base::InBase", "Two::Own"]);
    for (base, member, left) in [("", own, "Two::Own"), (" : Base", "", "Base::InBase")] {
        write(root, "Two.cs", &part(base, member));
        assert_eq!(from_go(synced_calls(root, &["Two.cs"])), [left]);
        write(root, "Two.cs", &part(" : Base", own));
        assert_eq!(from_go(synced_calls(root, &["Two.cs"])), ["Base::InBase", "Two::Own"]);
    }
}

/// C#: a class in the middle gets another base. A variable of the class below it has other members
/// then, and so has a part of it in another file.
#[test]
fn sync_follows_a_base_that_changes_above_the_class() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "Item.cs", "namespace P;\npublic class Item {\n  protected void InBase(int x) {}\n  public void Set(int x) {}\n}\n");
    write(root, "Video.cs", "namespace P;\npublic class Video : Item {}\n");
    write(root, "Movie.cs", "namespace P;\npublic partial class Movie : Video {}\n");
    write(root, "Movie.Go.cs", "namespace P;\npublic partial class Movie {\n  void Go() { InBase(1); }\n}\n");
    write(root, "Use.cs", "namespace P;\npublic class Use {\n  void Go() {\n    var movie = new Movie();\n    movie.Set(1);\n  }\n}\n");
    for i in 0..5 {
        write(root, &format!("Far{i}.cs"), &format!("namespace Q;\npublic class Far{i} {{\n  public void InBase(int x) {{}}\n  public void Set(int x) {{}}\n}}\n"));
    }
    index_repo(root, 0, true).unwrap();
    let members = |calls: Vec<(String, String, String)>| {
        calls.into_iter().map(|(_, _, to)| to).filter(|to| to.starts_with("Item::")).collect::<Vec<_>>()
    };
    let both = ["Item::InBase", "Item::Set"];
    assert_eq!(members(edges(root, "calls")), both);
    write(root, "Video.cs", "namespace P;\npublic class Video {}\n");
    assert_eq!(members(synced_calls(root, &["Video.cs"])), Vec::<String>::new());
    write(root, "Video.cs", "namespace P;\npublic class Video : Item {}\n");
    assert_eq!(members(synced_calls(root, &["Video.cs"])), both);
}

/// C#: a method returns another type, or a name stands for another one. The files that use the
/// value do not name that type.
#[test]
fn sync_follows_the_type_a_csharp_call_returns() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let make = |ty: &str| format!("namespace P;\npublic class Make {{\n  public static Task<{ty}> Load() => null;\n  public {ty} Last {{ get; }}\n}}\n");
    let ext = |ty: &str| format!("using Kind = P.{ty};\nnamespace P;\npublic static class Ext {{\n  public static Kind Pick(this Make m) => null;\n}}\n");
    write(root, "One.cs", "namespace P;\npublic class One {\n  public void Run() {}\n}\n");
    write(root, "Two.cs", "namespace P;\npublic class Two {\n  public void Run() {}\n}\n");
    write(root, "Make.cs", &make("One"));
    write(root, "Ext.cs", &ext("One"));
    write(root, "A.cs", "namespace P;\npublic class A {\n  async Task Go() {\n    var x = await Make.Load();\n    x.Run();\n  }\n}\n");
    write(root, "B.cs", "namespace P;\npublic class B {\n  void Go(Make m) { m.Last.Run(); }\n}\n");
    write(root, "C.cs", "namespace P;\npublic class C {\n  void Go(Make m) { m.Pick().Run(); }\n}\n");
    index_repo(root, 0, true).unwrap();
    let runs = |calls: Vec<(String, String, String)>| {
        let mut runs: Vec<_> = calls.into_iter().filter(|(_, _, to)| to.ends_with("::Run")).map(|(from, _, to)| format!("{from} {to}")).collect();
        runs.sort();
        runs
    };
    assert_eq!(runs(edges(root, "calls")), ["A.cs One::Run", "B.cs One::Run", "C.cs One::Run"]);
    write(root, "Make.cs", &make("Two"));
    assert_eq!(runs(synced_calls(root, &["Make.cs"])), ["A.cs Two::Run", "B.cs Two::Run", "C.cs One::Run"]);
    write(root, "Ext.cs", &ext("Two"));
    assert_eq!(runs(synced_calls(root, &["Ext.cs"])), ["A.cs Two::Run", "B.cs Two::Run", "C.cs Two::Run"]);
}

/// `Use() : rng(1)` in `use.cpp` builds a `Rng`: a changed constructor of `Rng` changes its links, and
/// so does another type of the field.
#[test]
fn sync_follows_the_constructors_of_a_cpp_field() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let rng = |params: &str| format!("struct Rng {{\n  Rng({params}) {{}}\n}};\nstruct Other {{\n  Other(int a) {{}}\n}};\n");
    let user = |ty: &str| format!("#include \"rng.h\"\nstruct Use {{\n  Use();\n  {ty} rng;\n}};\n");
    write(root, "rng.h", &rng("int a"));
    write(root, "use.h", &user("Rng"));
    write(root, "use.cpp", "#include \"use.h\"\nUse::Use() : rng(1) {}\n");
    index_repo(root, 0, true).unwrap();
    let built = || -> Vec<String> {
        let calls = edges(root, "calls").into_iter().filter(|(from, ..)| from == "use.cpp");
        calls.map(|(.., to)| to).collect()
    };
    let first = built();
    assert!(first.contains(&"Rng::Rng".to_string()), "{first:?}");
    write(root, "rng.h", &rng("int a, int b"));
    synced_calls(root, &["rng.h"]);
    assert!(!built().contains(&"Rng::Rng".to_string()), "{:?}", built());
    write(root, "rng.h", &rng("int a"));
    synced_calls(root, &["rng.h"]);
    assert_eq!(built(), first);
    write(root, "use.h", &user("Other"));
    synced_calls(root, &["use.h"]);
    assert!(built().contains(&"Other::Other".to_string()), "{:?}", built());
    write(root, "use.h", &user("Rng"));
    synced_calls(root, &["use.h"]);
    assert_eq!(built(), first);
}

/// Go: a call on an interface goes to the types that embed it. When a type embeds another one, the
/// files with calls on either change, though no link led from them to anything that did.
#[test]
fn sync_reads_go_types_through_files_that_it_leaves_alone() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["app", "box", "conn", "log"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    write(root, "go.mod", "module example.com/m\n\ngo 1.22\n");
    write(root, "log/log.go", "package log\n\nfunc Start() {}\n");
    write(root, "app/app.go", "package app\n\nimport \"example.com/m/log\"\n\nfunc use() {\n\tlog.Start()\n\topen().Conn().Close()\n}\n");
    write(root, "app/open.go", "package app\n\nimport \"example.com/m/box\"\n\nfunc open() *box.Box { return nil }\n");
    write(root, "box/box.go", "package box\n\nimport \"example.com/m/conn\"\n\ntype Box struct{}\n\nfunc (b *Box) Conn() *conn.Conn { return nil }\n");
    write(root, "conn/conn.go", "package conn\n\ntype Conn struct{}\n\nfunc (c *Conn) Close() {}\n\ntype Other struct{}\n\nfunc (o *Other) Close() {}\n");
    index_repo(root, 0, true).unwrap();
    let to = |calls: Vec<(String, String, String)>| -> HashSet<String> { calls.into_iter().map(|(.., to)| to).collect() };
    let all = ["Box::Conn", "Conn::Close", "Start", "open"].map(String::from).into();
    assert_eq!(to(edges(root, "calls")), all);
    write(root, "log/log.go", "package log\n\ntype Log struct{}\n\nfunc Start() *Log { return nil }\n");
    assert_eq!(to(synced_calls(root, &["log/log.go"])), all);
}

/// Go: a file comes into the build of a call, or leaves it, by a line that says nothing else.
#[test]
fn sync_follows_the_build_of_a_go_file() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["lock", "use"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    let lock = |tag: &str| format!("//go:build {tag}\n\npackage lock\n\nfunc Lock() {{}}\n");
    write(root, "go.mod", "module example.com/m\n\ngo 1.22\n");
    write(root, "lock/a.go", &lock("fast"));
    write(root, "lock/b.go", &lock("!fast"));
    write(root, "use/use.go", "//go:build fast\n\npackage use\n\nimport \"example.com/m/lock\"\n\nfunc use() {\n\tlock.Lock()\n}\n");
    index_repo(root, 0, true).unwrap();
    assert_eq!(edges(root, "calls"), [("use/use.go".to_string(), "lock/a.go".to_string(), "Lock".to_string())]);
    write(root, "lock/a.go", &lock("small"));
    assert!(synced_calls(root, &["lock/a.go"]).len() == 1, "both can have another tag");
    write(root, "lock/a.go", &lock("!fast && small"));
    assert_eq!(synced_calls(root, &["lock/a.go"]), []);
    write(root, "lock/b.go", &lock("fast"));
    assert_eq!(synced_calls(root, &["lock/b.go"]), [("use/use.go".to_string(), "lock/b.go".to_string(), "Lock".to_string())]);
}

/// Go: what another name of a type and a function in a variable stand for can change in a file that no call names.
#[test]
fn sync_follows_go_names_for_something_else() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["box", "use"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    let names = |ty: &str, function: &str| format!("package box\n\ntype Crate = {ty}\n\ntype Sack[T any] = {ty}\n\nvar Open = {function}\n");
    write(root, "go.mod", "module example.com/m\n\ngo 1.24\n");
    write(root, "box/box.go", "package box\n\ntype Big struct{}\n\ntype Small struct{}\n\nfunc (c *Crate) Name() {}\n\nfunc (b *Big) Fill() {}\n\nfunc (s *Small) Fill() {}\n\nfunc big() *Big { return nil }\n\nfunc small() *Small { return nil }\n");
    write(root, "box/names.go", &names("Big", "big"));
    write(root, "use/use.go", "package use\n\nimport \"example.com/m/box\"\n\nfunc use(b *box.Big, s *box.Sack[int]) {\n\tb.Name()\n\ts.Fill()\n\tbox.Open().Fill()\n}\n");
    index_repo(root, 0, true).unwrap();
    let to = |calls: Vec<(String, String, String)>| calls.into_iter().map(|call| call.2).filter(|name| name != "Open").collect::<std::collections::BTreeSet<_>>();
    assert_eq!(Vec::from_iter(to(edges(root, "calls"))), ["Big::Fill", "Crate::Name"]);
    write(root, "box/names.go", &names("Small", "small"));
    assert_eq!(Vec::from_iter(to(synced_calls(root, &["box/names.go"]))), ["Small::Fill"]);
    write(root, "box/names.go", &names("Big", "small"));
    assert_eq!(Vec::from_iter(to(synced_calls(root, &["box/names.go"]))), ["Big::Fill", "Crate::Name", "Small::Fill"]);
}

/// Go: a call keeps that a type of a test fits too, which has no link to it.
#[test]
fn sync_follows_the_types_of_go_tests() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("app")).unwrap();
    let fake = |method: &str| format!("package app\n\ntype fake struct{{}}\n\nfunc (f fake) {method} error {{ return nil }}\n");
    write(root, "go.mod", "module example.com/m\n");
    write(root, "app/app.go", "package app\n\ntype Runner interface {\n\tRun(n int) error\n}\n");
    write(root, "app/start.go", "package app\n\nfunc start(r Runner) { r.Run(1) }\n");
    write(root, "app/app_test.go", &fake("Run(n int)"));
    index_repo(root, 0, true).unwrap();
    let is_open = || call_results(root).contains(&"app/start.go:3 Run LeftOut".to_string());
    assert!(is_open());
    for (method, expected) in [("Run()", false), ("Run(n int)", true), ("Stop()", false)] {
        write(root, "app/app_test.go", &fake(method));
        synced_calls(root, &["app/app_test.go"]);
        assert_eq!(is_open(), expected, "{method}: {:?}", call_results(root));
    }
    // What a type has in it of a library decides too.
    let holder = |inside: &str| format!("package app\n\nimport \"io\"\n\ntype holder struct {{\n\t{inside}\n}}\n");
    write(root, "app/holder.go", &holder("io.Closer"));
    write(root, "app/close.go", "package app\n\nfunc stop(h holder) { h.Close() }\n");
    synced_calls(root, &["app/holder.go", "app/close.go"]);
    assert!(call_results(root).contains(&"app/close.go:3 Close OutsideGuess".to_string()));
    write(root, "app/holder.go", &holder("*io.PipeReader"));
    synced_calls(root, &["app/holder.go"]);
    assert!(call_results(root).contains(&"app/close.go:3 Close LibraryMember".to_string()));
}

/// Go: what a program imports decides which types its calls on an interface meet, in files that did not change.
#[test]
fn sync_follows_the_packages_of_go_programs() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["store", "db", "app", "mid", "cmd"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    let of = |package: &str, import: &str| format!("package {package}\n\nimport _ \"example.com/m/{import}\"\n");
    let ty = "\ntype DB struct{}\n\nfunc (d DB) Open() error { return nil }\n";
    write(root, "go.mod", "module example.com/m\n");
    write(root, "store/store.go", "package store\n\ntype Opener interface {\n\tOpen() error\n}\n");
    write(root, "app/app.go", &of("app", "mid"));
    write(root, "mid/mid.go", "package mid\n");
    write(root, "mid/more.go", "package mid\n");
    write(root, "app/app_test.go", "package app\n\nimport \"example.com/m/store\"\n\nfunc check(o store.Opener) { o.Open() }\n");
    write(root, "db/db.go", &format!("package db\n{ty}"));
    index_repo(root, 0, true).unwrap();
    let reaches = |calls: Vec<(String, String, String)>| calls.iter().any(|(from, _, to)| from == "app/app_test.go" && to == "DB::Open");
    let change = |file: &str, text: &str| {
        write(root, file, text);
        reaches(synced_calls(root, &[file]))
    };
    assert!(!reaches(edges(root, "calls")));
    assert!(change("mid/mid.go", &of("mid", "db")), "a package of the program has the type now");
    assert!(change("mid/more.go", &of("mid", "db")));
    assert!(change("mid/mid.go", &of("mid", "store")), "the other file still has it");
    assert!(!change("mid/more.go", "package mid\n"));
    assert!(!change("mid/mid_test.go", &of("mid", "db")), "only the tests of that package have it");
    assert!(change("mid/new.go", &of("mid", "db")));
    std::fs::remove_file(root.join("mid/new.go")).unwrap();
    assert!(!reaches(synced_calls(root, &["mid/new.go"])));

    // The same package as a library and as a program.
    let cmd = |package: &str| format!("package {package}\n\ntype Local struct{{}}\n\nfunc (l Local) Open() error {{ return nil }}\n");
    let meets_local = |calls: Vec<(String, String, String)>| calls.iter().any(|(from, _, to)| from == "app/app_test.go" && to == "Local::Open");
    write(root, "cmd/cmd.go", &cmd("cmd"));
    write(root, "mid/more.go", &of("mid", "cmd"));
    assert!(meets_local(synced_calls(root, &["mid/more.go", "cmd/cmd.go"])));
    write(root, "cmd/cmd.go", &cmd("main"));
    assert!(!meets_local(synced_calls(root, &["cmd/cmd.go"])));
}

/// Go: the first file of a package in a folder that has another name than the import, and a module that gets another path.
#[test]
fn sync_follows_go_imports_through_their_module() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["srv", "part-one", "web"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    write(root, "go.mod", "module corp.io/app\n");
    write(root, "part-one/go.mod", "module corp.io/x/v2\n");
    write(root, "web/web.go", "package web\n\nfunc Show() {}\n");
    write(root, "srv/srv.go", "package srv\n\nimport \"corp.io/x/v2\"\n\nfunc run() { x.Go() }\n");
    index_repo(root, 0, true).unwrap();
    let links = |calls: Vec<(String, String, String)>| calls.iter().any(|(from, _, to)| from == "srv/srv.go" && to == "Go");
    let go = "package x\n\nfunc Go() {}\n";
    write(root, "part-one/x.go", go);
    write(root, "web/more.go", "package web\n");
    assert!(links(synced_calls(root, &["web/more.go", "part-one/x.go"])));
    write(root, "part-one/go.mod", "module corp.io/y\n");
    assert!(!links(synced_calls(root, &["part-one/go.mod"])));
    write(root, "part-one/go.mod", "module corp.io/x/v2\n");
    assert!(links(synced_calls(root, &["part-one/go.mod"])));
}

/// Go: a type fits an interface by its methods. With one more or less, calls of the others reach it too or no more, in files
/// that do not name what changed.
#[test]
fn sync_follows_the_types_that_fit_a_go_interface() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for folder in ["base", "guard", "iter", "step", "use"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    let guard = |fields: &str, more: &str| {
        let import = if fields.contains("base.") { "import \"example.com/m/base\"\n\n" } else { "" };
        format!("package guard\n\n{import}type Guard struct {{\n\t{fields}\n}}\n\nfunc (g *Guard) Next() bool {{\n\treturn true\n}}\n{more}")
    };
    let base = |method: &str, params: &str| format!("package base\n\ntype Opts = Options\n\ntype Options struct{{}}\n\ntype Errs struct{{}}\n\nfunc (e *Errs) {method}({params}) error {{\n\treturn nil\n}}\n");
    let step = |methods: &str| format!("package step\n\ntype Stepper interface {{\n\t{methods}\n}}\n");
    write(root, "go.mod", "module example.com/m\n\ngo 1.22\n");
    write(root, "base/base.go", &base("Err", "o *Opts"));
    write(root, "step/step.go", &step("Err(o *base.Options) error").replace("type S", "import \"example.com/m/base\"\n\ntype S"));
    write(root, "iter/iter.go", "package iter\n\nimport \"example.com/m/step\"\n\ntype Iterator interface {\n\tNext() bool\n\tstep.Stepper\n}\n");
    write(root, "use/use.go", "package use\n\nimport \"example.com/m/iter\"\n\nfunc Drain(it iter.Iterator) {\n\tit.Next()\n}\n");
    write(root, "guard/guard.go", &guard("id int", ""));
    index_repo(root, 0, true).unwrap();
    let reaches = |calls: Vec<(String, String, String)>| calls.iter().any(|(from, _, to)| from == "use/use.go" && to == "Guard::Next");
    let change = |file: &str, text: &str| {
        write(root, file, text);
        reaches(synced_calls(root, &[file]))
    };
    assert!(!reaches(edges(root, "calls")));
    let import = "\nimport \"example.com/m/base\"\n";
    let own = |params: &str| guard("id int", &format!("\nfunc (g *Guard) Err({params}) error {{\n\treturn nil\n}}\n")).replacen("\n", import, 1);
    assert!(change("guard/guard.go", &own("o *base.Options")), "it has all methods now");
    assert!(!change("guard/guard.go", &own("o int")), "the method takes something else");
    assert!(change("guard/guard.go", &guard("base.Errs", "")), "it gets the method from the type in it");
    assert!(!change("base/base.go", &base("Errors", "o *Opts")), "the type in it has lost the method");
    assert!(change("base/base.go", &base("Err", "o *Opts")));
    let other = base("Err", "o *Opts").replace("type Opts = Options", "type Opts = Errs");
    assert!(!change("base/base.go", &other), "the alias stands for another type");
    assert!(change("base/base.go", &base("Err", "o *Opts")));
    assert!(!change("step/step.go", &step("Step()")), "the interface in the interface asks for another method");
    assert!(change("step/step.go", &step("")), "it asks for nothing");
}

/// TypeScript: `App["scene"]` has another type when `App` changes, in files that did not change.
#[test]
fn sync_follows_a_typescript_type_named_by_a_member() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let app = |scene: &str, more: &str| format!("import {{ Scene, Other }} from './scene'\n\nexport default class App {{\n  public scene: {scene}\n  {more}\n}}\n");
    let types = |editor: &str| format!("import type App from './app'\n\ntype Editor = {editor}\n\nexport type Props = {{ stage: App['scene']; files: Editor['getFiles'] }}\n");
    write(root, "scene.ts", "export class Scene {\n  get() {}\n  getFiles() {}\n}\n\nexport class Other {\n  get() {}\n}\n");
    write(root, "app.ts", &app("Scene", "getFiles() {}"));
    write(root, "types.ts", &types("InstanceType<typeof App>"));
    write(root, "use.ts", "import type { Props } from './types'\n\nexport function use(props: Props) {\n  props.stage.get()\n  props.files()\n}\n");
    index_repo(root, 0, true).unwrap();
    let reached = |calls: Vec<(String, String, String)>| calls.into_iter().filter(|(from, ..)| from == "use.ts").map(|(.., to)| to).collect::<Vec<_>>();
    let change = |file: &str, text: &str| {
        write(root, file, text);
        reached(synced_calls(root, &[file]))
    };
    assert_eq!(reached(edges(root, "calls")), ["App::getFiles", "Scene::get"]);
    assert_eq!(change("app.ts", &app("Other", "getFiles() {}")), ["App::getFiles", "Other::get"]);
    assert_eq!(change("app.ts", &app("Other", "")), ["Other::get"]);
    assert_eq!(change("app.ts", &app("Scene", "getFiles() {}")), ["App::getFiles", "Scene::get"]);
    assert_eq!(change("types.ts", &types("Scene")), ["Scene::get", "Scene::getFiles"]);
}

/// TypeScript: a call on a declared type reaches the functions of its objects, in files that do not name what changed.
#[test]
fn sync_follows_the_declared_type_of_a_typescript_object() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let types = |member: &str| format!("export interface Control {{\n  {member}\n}}\n");
    let made = |from: &str, of: &str, body: &str| {
        format!("import type {{ Control }} from './{from}'\n\nexport const made{of} = {{ {body} }}\n\nfunction begin() {{}}\n\nexport const other: Control = {{}}\n")
    };
    write(root, "types.ts", &types("start: () => void"));
    write(root, "dial.ts", &types("start: () => void"));
    let user = "import type { Control } from './types'\n\nexport function use(control: Control) {\n  control.start()\n}\n";
    write(root, "use.ts", user);
    write(root, "made.ts", &made("types", "", "start() {}"));
    index_repo(root, 0, true).unwrap();
    let reached = |calls: Vec<(String, String, String)>| {
        let mut to: Vec<String> = calls.into_iter().filter(|(from, ..)| from == "use.ts").map(|(.., to)| to).collect();
        to.sort();
        to
    };
    let change = |file: &str, text: &str| {
        write(root, file, text);
        reached(synced_calls(root, &[file]))
    };
    assert_eq!(reached(edges(root, "calls")), ["Control::start"]);
    assert_eq!(change("made.ts", &made("types", ": Control", "start() {}")), ["Control::start", "made::start"].map(String::from));
    assert_eq!(change("use.ts", &format!("{user}\n// edited\n")), ["Control::start", "made::start"].map(String::from), "only the call changed");
    assert_eq!(change("made.ts", &made("dial", ": Control", "start() {}")), ["Control::start"], "the type of another file");
    assert_eq!(change("made.ts", &made("types", ": Control", "start: begin")), ["Control::start", "begin"].map(String::from));
    assert_eq!(change("made.ts", &made("types", ": Control", "stop: begin")), ["Control::start"]);
    assert_eq!(change("made.ts", &made("types", ": Control", "start: () => {}")), ["Control::start", "made::start"].map(String::from));
    change("types.ts", &types("stop: () => void"));
    assert_eq!(change("types.ts", &types("start(): void")), ["Control::start", "made::start"].map(String::from));
}
