use ripgraph::{index_repo, store::GraphStore, sync_files};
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
