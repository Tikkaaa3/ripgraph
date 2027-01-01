use std::fs;
use std::path::Path;

use ripgraph::model::SymbolKind;
use ripgraph::parser::parse_file;
use tempfile::TempDir;

fn write_file(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

#[test]
fn rust_multi_attribute_and_comment_prev_siblings_via_arena() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let src = r#"
pub fn helper_a() {}
pub fn helper_b() {}

/// doc line 1
/// doc line 2
#[allow(dead_code)]
// middle comment
#[tokio::test]
/* block comment */
#[ignore]
async fn async_test_with_many_attrs() {
    helper_a();
}

#[allow(unused)]
/* comment */
#[macro_export]
macro_rules! exported_mac {
    () => {};
}

#[allow(dead_code)]
// comment before cfg(test)
#[cfg( test )]
mod nested_tests {
    pub fn inside_cfg_test() {
        super::helper_b();
    }
}
"#;
    write_file(root, "src/lib.rs", src);
    let pf = parse_file(root, &root.join("src/lib.rs"), "src/lib.rs")
        .unwrap()
        .unwrap();

    let tfn = pf
        .symbols
        .iter()
        .find(|s| s.name == "async_test_with_many_attrs")
        .expect("async_test_with_many_attrs symbol");
    assert!(tfn.is_test, "expected #[tokio::test] behind multiple attrs/comments to mark is_test");

    let mac = pf
        .symbols
        .iter()
        .find(|s| s.name == "exported_mac")
        .expect("exported_mac symbol");
    assert!(mac.exported, "expected #[macro_export] behind comment/attr to mark exported");

    let inner = pf
        .symbols
        .iter()
        .find(|s| s.name == "inside_cfg_test")
        .expect("inside_cfg_test symbol");
    assert!(inner.is_test, "expected #[cfg( test )] mod to mark inner fn is_test");
}

#[test]
fn ts_overload_group_and_body_snippet_truncation_boundaries() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let long_body_words = (0..1200)
        .map(|i| format!("token_{i}_αβ"))
        .collect::<Vec<_>>()
        .join(" ");
    let ts_src = format!(
        r#"
// leading doc
export function parseVal(x: string): string;
// middle comment
export function parseVal(x: number): number;
export function parseVal(x: string | number): string | number {{
    // {long_body_words}
    return x;
}}

export class Service {{
    compute(a: string): string;
    // comment between overloads
    compute(a: number): number;
    compute(a: string | number): string | number {{
        return a;
    }}
}}
"#
    );
    write_file(root, "src/overloads.ts", &ts_src);
    let pf = parse_file(root, &root.join("src/overloads.ts"), "src/overloads.ts")
        .unwrap()
        .unwrap();

    let parse_val = pf
        .symbols
        .iter()
        .find(|s| s.name == "parseVal" && s.kind == SymbolKind::Function)
        .expect("parseVal symbol");
    assert_eq!(parse_val.start_line, 6, "an overloaded function starts at its body");
    assert!(parse_val.signature.starts_with("@overloads:3 "), "its first header is 3 lines above: {}", parse_val.signature);
    assert!(
        parse_val.body_snippet.chars().count() <= 4500,
        "body_snippet must respect 4500 char cap"
    );
    assert!(
        parse_val.body_snippet.ends_with('…'),
        "long body_snippet must end with ellipsis"
    );

    let compute = pf
        .symbols
        .iter()
        .find(|s| s.qualified_name == "Service::compute")
        .expect("Service::compute symbol");
    assert_eq!(compute.start_line, 15, "an overloaded method starts at its body");
    assert!(compute.signature.starts_with("@overloads:3 "), "its first header is 3 lines above: {}", compute.signature);
}
