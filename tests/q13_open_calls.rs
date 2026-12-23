//! When `impact` may answer `exact`: no call without a link can reach the target. Each rule of
//! `open_calls.rs` with an example and a near miss.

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
    let untyped = ("src/lib.rs", "mod flags;\npub fn show(all: Vec<flags::Size>) {\n    for f in all.iter() { f.describe_flag(); }\n}\n");
    assert_eq!(coverage(&[("src/flags.rs", lib), untyped], "src/flags.rs:3"), "partial");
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

#[test]
fn a_function_without_self_is_never_called_on_a_value() {
    let user = ("src/lib.rs", "mod a;\npub fn go(cx: Vec<u8>) {\n    for part in cx.iter() { part.make_view(1); }\n}\n");
    let with_self = ("src/a.rs", "pub struct View;\nimpl View {\n    pub fn make_view(&self, n: u8) {}\n}\npub struct Other;\nimpl Other {\n    pub fn make_view(&self, n: u8) {}\n}\n");
    let without = ("src/a.rs", "pub struct View;\nimpl View {\n    pub fn make_view(n: u8) {}\n}\npub struct Other;\nimpl Other {\n    pub fn make_view(&self, n: u8) {}\n}\n");
    assert_eq!(coverage(&[with_self, user], "src/a.rs:3"), "partial");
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
