//! Q16: Swift calls on a type written out: the cases of an enum, and values of a type `T.Type`.

use ripgraph::call_result::CallResult::{self, *};
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

/// What the call of `callee` in `Use.swift` links to, and its result.
fn link(used: &str, other: &str, callee: &str) -> (Vec<String>, CallResult) {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("Sources/App");
    fs::create_dir_all(&dir).unwrap();
    fs::write(tmp.path().join("Package.swift"), "import PackageDescription\nlet package = Package(name: \"App\", targets: [.target(name: \"App\")])\n").unwrap();
    fs::write(dir.join("Use.swift"), used).unwrap();
    fs::write(dir.join("Other.swift"), other).unwrap();
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let from = store.all_files().unwrap().iter().find(|f| f.path.ends_with("Use.swift")).unwrap().id;
    let call = store.raw_calls().unwrap().into_iter().find(|c| c.file_id == from && c.callee == callee).unwrap();
    let symbols = store.all_symbols().unwrap();
    let mut out: Vec<String> = store
        .all_edges()
        .unwrap()
        .iter()
        .filter(|e| e.src_file_id == from && e.line == Some(call.line))
        .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
        .filter(|s| s.name == callee)
        .map(|s| s.qualified_name.clone())
        .collect();
    out.sort();
    (out, call.result)
}

#[test]
fn an_enum_case_is_made_by_a_call() {
    let failures = "enum LoadFailure: Error {\n    case notReadable(path: String)\n}\nenum OtherFailure: Error {\n    case notReadable(path: String)\n}\n";
    let run = |ty: &str| link(&format!("func load() throws {{\n    throw {ty}.notReadable(path: \"a\")\n}}\n"), failures, "notReadable");
    assert_eq!(run("LoadFailure"), (vec!["LoadFailure::notReadable".into()], Linked));
    assert_eq!(run("OtherFailure"), (vec!["OtherFailure::notReadable".into()], Linked));
    // An enum of a library has cases of its own.
    assert_eq!(run("DecodingError").0, Vec::<String>::new());
}

#[test]
fn a_metatype_is_the_type_itself() {
    let command = "protocol Command {}\nextension Command {\n    static func parseAll(_ words: [String]) {}\n}\n";
    let run = |ty: &str| link(&format!("func go(type: {ty}) {{\n    type.parseAll([])\n}}\n"), command, "parseAll");
    assert_eq!(run("Command.Type"), (vec!["Command::parseAll".into()], Linked));
    assert_eq!(run("Decoder.Type"), (vec![], Outside));
}

#[test]
fn a_parameter_with_a_label_has_its_type() {
    let types = "struct Package {\n    func refresh() {}\n}\nstruct Cache {\n    func refresh() {}\n}\n";
    let run = |params: &str, body: &str| link(&format!("func go({params}) {{\n{body}\n}}\n"), types, "refresh");
    let package = (vec!["Package::refresh".to_string()], Linked);
    assert_eq!(run("for item: Package", "    item.refresh()"), package);
    assert_eq!(run("_ item: Package", "    item.refresh()"), package);
    // Another value of that name.
    assert_ne!(run("for item: Package", "    if case .some(let item) = find() { item.refresh() }"), package);
    assert_ne!(run("for item: Package", "    for item in find(item) { item.refresh() }"), package);
}
