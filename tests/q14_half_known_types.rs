//! Q14: a receiver type ends the search for a call only when the call can be on that type. A class
//! of the repo without the member says that the type was read wrong or that the parser does not see
//! the member, so the rules by name still run. Each case with a near miss.

use ripgraph::call_result::CallResult::{self, *};
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

/// The links of the calls of `callee` in the first file, as `Type::method`, with the result of the
/// first of these calls.
fn links(files: &[(&str, &str)], callee: &str) -> (Vec<String>, CallResult) {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let from = store.all_files().unwrap().iter().find(|f| f.path == files[0].0).unwrap().id;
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
    out.dedup();
    (out, call.result)
}

#[test]
fn a_field_of_the_same_name_does_not_type_a_local() {
    let used = |git: &str| {
        format!("mod kinds;\nuse kinds::*;\npub fn check(all: &Pool) {{\n    all.each(|source| {{ source.is_registry_url(); }});\n}}\npub struct Spec {{ pub source: {git} }}\npub struct Local;\n")
    };
    let kinds = "pub struct Pool;\npub struct Origin;\nimpl Origin {\n    pub fn is_registry_url(&self) -> bool { true }\n}\n";
    let run = |git: &str| links(&[("src/lib.rs", &used(git)), ("src/kinds.rs", kinds)], "is_registry_url");
    assert_eq!(run("Local"), (vec!["Origin::is_registry_url".into()], Guessed));
    // A library type can have any member. Nothing but the name says that `source` has that type.
    assert_eq!(run("remote::Repository"), (vec![], OutsideGuess));
}

#[test]
fn a_go_interface_leaves_the_call_to_its_types() {
    let go = "package m\n\ntype runner interface {\n\tsetForcedError(err error)\n}\n\ntype worker struct{}\n\nfunc (w *worker) setForcedError(err error) {}\n\nfunc start(r runner) {\n\tr.setForcedError(nil)\n}\n";
    let other = "package other\n\ntype Fake struct{}\n\nfunc (f *Fake) setForcedError(err error) {}\n";
    let module = ("go.mod", "module ex.com/m\n");
    let to = |names: &[&str]| (names.iter().map(|name| name.to_string()).collect::<Vec<_>>(), Linked);
    // A name with a small letter belongs to its package.
    let own = ["runner::setForcedError", "worker::setForcedError"];
    assert_eq!(links(&[("m.go", go), module], "setForcedError"), to(&own));
    assert_eq!(links(&[("m.go", go), module, ("other/o.go", other)], "setForcedError"), to(&own));
    // The value can be one of a type that this file does not see.
    let exported = |code: &str| code.replace("setForcedError", "SetForcedError");
    let all = ["Fake::SetForcedError", "runner::SetForcedError", "worker::SetForcedError"];
    assert_eq!(links(&[("m.go", &exported(go)), module, ("other/o.go", &exported(other))], "SetForcedError"), to(&all));
}

#[test]
fn a_java_member_that_no_rule_picked_stays_open_to_no_other_class() {
    let other = ("src/p/Other.java", "package p;\npublic class Other {\n  public void eraseEverything() {}\n}\n");
    let run = |class: &str| {
        let used = format!("package p;\nclass Use {{\n  void go(Store s) {{ s.eraseEverything(); }}\n}}\n");
        links(&[("src/p/Use.java", &used), ("src/p/Store.java", class), other], "eraseEverything")
    };
    assert_eq!(run("package p;\nclass Store {\n}\n"), (vec!["Other::eraseEverything".into()], Guessed));
    // It has one that takes something else.
    assert_eq!(run("package p;\nclass Store {\n  void eraseEverything(int from) {}\n}\n"), (vec![], MemberUnclear));
    // The library class may have it.
    assert_eq!(run("package p;\nclass Store extends java.util.TimerTask {\n}\n"), (vec![], LibraryMember));
}

#[test]
fn a_property_of_the_same_name_is_a_guess_when_another_class_has_the_method() {
    let kinds = |more: &str| format!("export class Container {{\n  startAll() {{}}\n}}\nexport class Shelf {{\n  container: Container;\n}}\n{more}");
    let run = |used: &str, more: &str| links(&[("use.ts", used), ("kinds.ts", &kinds(more))], "startAll");
    let other = "export class Envelope {\n  startAll() {}\n}\n";
    let used = "import { Shelf } from './kinds';\nexport function go(env) {\n  env.container.startAll();\n}\n";
    assert_eq!(run(used, other), (vec!["Container::startAll".into()], Guessed));
    // No other class has it, or only one below.
    assert_eq!(run(used, ""), (vec!["Container::startAll".into()], Linked));
    assert_eq!(run(used, "export class Box extends Container {\n  startAll() {}\n}\n").1, Linked);
    // The property of the class itself.
    let own = "import { Container } from './kinds';\nexport class Own {\n  container: Container;\n  go() { this.container.startAll(); }\n}\n";
    assert_eq!(run(own, other), (vec!["Container::startAll".into()], Linked));
}
