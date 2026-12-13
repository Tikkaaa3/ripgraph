use rusqlite::Connection;
use std::collections::BTreeSet;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn run(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_ripgraph"))
        .args(args)
        .env("RIPGRAPH_STORAGE", "local")
        .env("RIPGRAPH_TIMINGS", "1")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ripgraph {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stderr).unwrap()
}

fn normalized_edges(root: &Path) -> BTreeSet<(String, String, Option<String>, Option<String>, i64, String)> {
    let conn = Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT sf.path, df.path, ss.qualified_name, ds.qualified_name, e.kind, ed.text
             FROM edges e
             JOIN files sf ON sf.id = e.src_file_id
             JOIN files df ON df.id = e.dst_file_id
             LEFT JOIN symbols ss ON ss.id = e.src_symbol_id
             LEFT JOIN symbols ds ON ds.id = e.dst_symbol_id
             JOIN edge_details ed ON ed.id = e.detail_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .unwrap();
    rows.map(|r| r.unwrap()).collect()
}

#[test]
fn s2_resolver_blobs_match_legacy_six_table_fallback_exactly() {
    let d = tempdir().unwrap();
    let root = d.path();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/leaf.ts"),
        "export class Base { run() { return 1; } }\nexport function helper() { return new Base(); }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/barrel.ts"),
        "export { Base, helper } from './leaf';\n",
    )
    .unwrap();
    fs::write(
        root.join("src/menu.tsx"),
        "export function MenuItem() { return null; }\nexport function Menu() { return null; }\nMenu.Item = MenuItem;\n",
    )
    .unwrap();
    fs::write(
        root.join("src/app.tsx"),
        "import { Base, helper } from './barrel';\nimport { Menu } from './menu';\nexport class Child extends Base {\n  work() {\n    const b = helper();\n    b.run();\n    return <Menu.Item />;\n  }\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/app.test.ts"),
        "import { helper } from './barrel';\nfunction suite() {\n  function localFactory() { return helper(); }\n  return localFactory();\n}\n",
    )
    .unwrap();

    run(root, &["index", "--force", "--json"]);
    let conn = Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let (file_n, blob_n): (i64, i64) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM files), (SELECT COUNT(*) FROM resolver_inputs WHERE length(blob) > 0)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(file_n, 5);
    assert_eq!(blob_n, 5, "every indexed file must store a non-empty S2 blob");
    let s2_edges = normalized_edges(root);
    assert!(s2_edges.len() >= 5);

    // Drop `resolver_inputs` and trigger a sync that forces full legacy 6-table fallback resolution.
    conn.execute_batch("DROP TABLE resolver_inputs;").unwrap();
    drop(conn);
    fs::write(
        root.join("src/app.tsx"),
        "import { Base, helper } from './barrel';\nimport { Menu } from './menu';\nexport class Child extends Base {\n  work() {\n    const b = helper();\n    b.run();\n    return <Menu.Item />;\n  }\n}\n// trailing comment\n",
    )
    .unwrap();
    run(root, &["sync", "src/app.tsx", "--json"]);
    let fallback_edges = normalized_edges(root);
    assert_eq!(
        s2_edges, fallback_edges,
        "S2 parallel blob loader must produce the exact same edges as the 6-table fallback"
    );
}

#[test]
fn layer2_three_stage_pipeline_handles_300_files_and_zero_call_nested_closures() {
    let d = tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("pkg")).unwrap();

    fs::write(
        root.join("pkg/core.ts"),
        "export class Engine {\n  exec() { return 42; }\n}\nexport function makeEngine(): Engine { return new Engine(); }\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/index.ts"),
        "export * from './core';\n",
    )
    .unwrap();

    // 280 callers (>256 threshold so Layer 2 takes the 3-stage prefetch -> Rayon -> writer pipeline).
    for i in 0..280 {
        fs::write(
            root.join(format!("pkg/mod_{i:03}.ts")),
            format!(
                "import {{ makeEngine }} from './index';\nexport function run_{i}() {{\n  const eng = makeEngine();\n  return eng.exec();\n}}\n"
            ),
        )
        .unwrap();
    }
    // Include a file with a `@nested` closure and ZERO calls to verify `nested_def` is preserved.
    fs::write(
        root.join("pkg/nested_only.ts"),
        "export function Outer() {\n  function inner() {\n    const x = 1;\n    return x;\n  }\n}\n",
    )
    .unwrap();

    let log = run(root, &["index", "--force", "--json"]);
    assert!(log.contains("stage=layer2"), "{log}");

    let conn = Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let make_callers: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN symbols ds ON ds.id = e.dst_symbol_id
             WHERE e.kind = 0 AND ds.name = 'makeEngine'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(make_callers, 280);

    let exec_callers: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN symbols ds ON ds.id = e.dst_symbol_id
             WHERE e.kind = 0 AND ds.name = 'exec'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exec_callers, 280);

    let nested_defs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e
             JOIN files f ON f.id = e.src_file_id
             JOIN edge_details ed ON ed.id = e.detail_id
             WHERE f.path = 'pkg/nested_only.ts' AND ed.text = 'nested_def'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        nested_defs >= 1,
        "zero-call file with @nested closure must still emit nested_def edge in 3-stage pipeline"
    );
}
