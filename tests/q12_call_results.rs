//! Q12: every call keeps the reason it has no link, or why its links may not be all.

use ripgraph::call_result::CallResult::{self, *};
use ripgraph::store::GraphStore;
use tempfile::TempDir;

fn write_file(dir: &TempDir, rel: &str, content: &str) {
    let path = dir.path().join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// `(line, callee, result)` of every call of a file.
fn results(tmp: &TempDir, file: &str) -> Vec<(usize, String, CallResult)> {
    let store = GraphStore::open(tmp.path()).unwrap();
    let id = store.all_files().unwrap().iter().find(|f| f.path == file).unwrap().id;
    let mut out: Vec<_> = store
        .raw_calls()
        .unwrap()
        .into_iter()
        .filter(|c| c.file_id == id)
        .map(|c| (c.line, c.callee, c.result))
        .collect();
    out.sort_by(|x, y| (x.0, &x.1).cmp(&(y.0, &y.1)));
    out
}

fn result(tmp: &TempDir, file: &str, line: usize, callee: &str) -> CallResult {
    let all = results(tmp, file);
    all.iter().find(|r| r.0 == line && r.1 == callee).unwrap_or_else(|| panic!("no `{callee}` at {line}: {all:?}")).2
}

#[test]
fn java_calls_keep_why_they_have_no_link() {
    let tmp = TempDir::new().unwrap();
    let java = |name: &str, text: &str| write_file(&tmp, &format!("src/main/java/p/{name}.java"), text);
    java("Store", "package p;\npublic class Store {\n  public void flushAll() {}\n}\n");
    java("Extra", "package p;\npublic class Extra extends java.util.TimerTask {\n  public void run() {}\n}\n");
    java("Other", "package p;\npublic class Other {\n  public void reset() {}\n  public void wipe() {}\n}\n");
    java(
        "Use",
        "package p;\nimport java.util.Timer;\npublic class Use<T> {\n  void go(Store s, Timer t, Extra e, T any) {\n    s.flushAll();\n    t.reset();\n    e.wipe();\n    s.wipe();\n    any.wipe();\n    make().inner().wipe();\n  }\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let f = "src/main/java/p/Use.java";
    assert_eq!(result(&tmp, f, 5, "flushAll"), Linked);
    assert_eq!(result(&tmp, f, 6, "reset"), Outside);
    assert_eq!(result(&tmp, f, 7, "wipe"), LibraryMember);
    assert_eq!(result(&tmp, f, 8, "wipe"), NoMember);
    // A type parameter can stand for a class of the repo.
    assert_ne!(result(&tmp, f, 9, "wipe"), Outside);
    assert_eq!(result(&tmp, f, 10, "wipe"), NoType);
}

#[test]
fn go_field_with_a_capital_is_no_library_type() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "go.mod", "module ex.com/m\n");
    write_file(
        &tmp,
        "a.go",
        "package m\n\nimport \"strings\"\n\ntype Pipe struct{}\n\nfunc (p *Pipe) Close() {}\n\nfunc Repeat() {}\n\nfunc use(r *Resp) {\n\tr.Body.Close()\n\tstrings.Repeat(\"a\", 2)\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(result(&tmp, "a.go", 12, "Close"), OutsideGuess);
    assert_eq!(result(&tmp, "a.go", 13, "Repeat"), Outside);
}

#[test]
fn local_values_and_imports_are_told_apart() {
    let tmp = TempDir::new().unwrap();
    write_file(&tmp, "package.json", "{\"name\": \"x\"}\n");
    write_file(&tmp, "src/jobs.ts", "export function start() {}\nexport function done() {}\nexport function pick() {}\n");
    write_file(
        &tmp,
        "src/main.ts",
        "import { pick } from 'some-library'\nexport function go(done: () => void) {\n  const box = { start: () => 1 }\n  box.done()\n  done()\n  pick()\n  start()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(result(&tmp, "src/main.ts", 4, "done"), LocalValue);
    assert_eq!(result(&tmp, "src/main.ts", 5, "done"), LocalValue);
    assert_eq!(result(&tmp, "src/main.ts", 6, "pick"), Outside);
    assert_eq!(result(&tmp, "src/main.ts", 7, "start"), NotVisible);
}

#[test]
fn a_kotlin_infix_call_has_a_receiver() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/kotlin/p/A.kt",
        "package p\n\nclass Mask {\n  infix fun joined(o: Mask): Mask = o\n}\n\nfun go(x: List<Mask>) {\n  x.first() joined x.last()\n}\n",
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_ne!(result(&tmp, "src/main/kotlin/p/A.kt", 8, "joined"), NotVisible);
}

#[test]
fn sync_gives_the_same_results_as_a_new_index() {
    let tmp = TempDir::new().unwrap();
    let go = |name: &str, text: &str| write_file(&tmp, name, text);
    go("go.mod", "module ex.com/m\n");
    go("a.go", "package m\n\nfunc use() {\n\tlater()\n}\n");
    go("b.go", "package m\n\nfunc other() {}\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(result(&tmp, "a.go", 4, "later"), NotVisible);
    go("b.go", "package m\n\nfunc other() {}\n\nfunc later() {}\n");
    ripgraph::sync_files(tmp.path(), &[]).unwrap();
    let synced = results(&tmp, "a.go");
    assert_eq!(synced, [(4, "later".to_string(), Linked)]);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    assert_eq!(results(&tmp, "a.go"), synced);
}
