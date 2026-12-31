//! Q20: what the commands print of the things the index knows.

use ripgraph::packer::OutputFormat;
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
fn an_answer_saved_by_another_version_is_not_used() {
    let tmp = index(&[("a.py", "def f():\n    pass\n")]);
    let store = GraphStore::open(tmp.path()).unwrap();
    store.put_cmd_cache("dead|x", "answer").unwrap();
    assert_eq!(store.get_cmd_cache("dead|x").unwrap().as_deref(), Some("answer"));
    let other = rusqlite::Connection::open(&store.db_path).unwrap();
    other.execute("UPDATE cmd_cache SET key = replace(key, ?1, '0.0.1')", [env!("CARGO_PKG_VERSION")]).unwrap();
    assert_eq!(store.get_cmd_cache("dead|x").unwrap(), None);
}
