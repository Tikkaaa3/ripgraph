//! Q20: what the commands print of the things the index knows.

use ripgraph::store::GraphStore;
use std::fs;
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
