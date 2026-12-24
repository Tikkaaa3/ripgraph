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
