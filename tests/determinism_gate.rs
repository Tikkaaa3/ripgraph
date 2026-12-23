use rusqlite::Connection;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn run_bin(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_ripgraph"))
        .args(args)
        .env("RIPGRAPH_STORAGE", "local")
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
    String::from_utf8(output.stdout).unwrap()
}

type DbSnapshot = (
    Vec<String>,
    Vec<(String, String, usize)>,
    Vec<(String, String, Option<String>, Option<String>, i64, Option<i64>, String)>,
);

fn snapshot_graph(root: &Path) -> DbSnapshot {
    let conn = Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let files: Vec<String> = {
        let mut s = conn.prepare("SELECT path FROM files ORDER BY path").unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let symbols: Vec<(String, String, usize)> = {
        let mut s = conn
            .prepare(
                "SELECT f.path, s.qualified_name, s.start_line
                 FROM symbols s JOIN files f ON f.id = s.file_id
                 ORDER BY f.path, s.start_line, s.qualified_name",
            )
            .unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let edges: Vec<(String, String, Option<String>, Option<String>, i64, Option<i64>, String)> = {
        let mut s = conn
            .prepare(
                "SELECT sf.path, df.path, ss.qualified_name, ds.qualified_name, e.kind, e.line, ed.text
                 FROM edges e
                 JOIN files sf ON sf.id = e.src_file_id
                 JOIN files df ON df.id = e.dst_file_id
                 LEFT JOIN symbols ss ON ss.id = e.src_symbol_id
                 LEFT JOIN symbols ds ON ds.id = e.dst_symbol_id
                 JOIN edge_details ed ON ed.id = e.detail_id
                 ORDER BY sf.path, df.path, ss.qualified_name, ds.qualified_name, e.kind, e.line, ed.text",
            )
            .unwrap();
        s.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    };
    (files, symbols, edges)
}

fn build_deep_fanin_fixture(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/target.ts"),
        "export function TargetLeaf(x: number): number { return x + 1; }\n",
    )
    .unwrap();
    // 10 Hop-1 callers (including two callers in the same file on the same line for T4 tie-breaking).
    fs::write(
        root.join("src/hop1_sameline.ts"),
        "import { TargetLeaf } from './target';\nexport const alpha = () => TargetLeaf(1); export const beta = () => TargetLeaf(2);\n",
    )
    .unwrap();
    for i in 0..8 {
        fs::write(
            root.join(format!("src/hop1_{i:02}.ts")),
            format!(
                "import {{ TargetLeaf }} from './target';\nexport function mid_{i:02}(v: number): number {{ return TargetLeaf(v); }}\n"
            ),
        )
        .unwrap();
    }
    // 25 Hop-2 callers (> edge_cap=20 in graph.rs) calling mid_00, plus 15 Hop-3 callers (> per_h2_cap=10).
    for i in 0..25 {
        fs::write(
            root.join(format!("src/hop2_{i:02}.ts")),
            format!(
                "import {{ mid_00 }} from './hop1_00';\nexport function outer_{i:02}(v: number): number {{ return mid_00(v); }}\n"
            ),
        )
        .unwrap();
    }
    for i in 0..15 {
        fs::write(
            root.join(format!("src/hop3_{i:02}.ts")),
            format!(
                "import {{ outer_00 }} from './hop2_00';\nexport function entry_{i:02}(v: number): number {{ return outer_00(v); }}\n"
            ),
        )
        .unwrap();
    }
}

fn strip_symbol_ids(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            if map.contains_key("qualified_name") && map.contains_key("file_path") {
                map.remove("id");
                map.remove("file_id");
            }
            for val in map.values_mut() {
                strip_symbol_ids(val);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                strip_symbol_ids(item);
            }
        }
        _ => {}
    }
}

#[test]
fn five_fresh_builds_produce_identical_graph_and_impact_json() {
    let d = tempdir().unwrap();
    let root = d.path();
    build_deep_fanin_fixture(root);

    let mut first_snap: Option<DbSnapshot> = None;
    let mut first_json: Option<String> = None;

    for build_idx in 0..5 {
        let rg_dir = root.join(".ripgraph");
        if rg_dir.exists() {
            fs::remove_dir_all(&rg_dir).unwrap();
        }
        run_bin(root, &["index", "--force", "--commits", "0", "--json"]);
        let snap = snapshot_graph(root);
        let raw_impact_json = run_bin(
            root,
            &[
                "impact",
                "TargetLeaf",
                "--depth",
                "3",
                "--classifier",
                "none",
                "--format",
                "json",
                "--no-sync",
            ],
        );
        let mut parsed: serde_json::Value = serde_json::from_str(&raw_impact_json).unwrap();
        strip_symbol_ids(&mut parsed);
        let impact_json = serde_json::to_string_pretty(&parsed).unwrap();
        assert!(
            impact_json.contains("mid_00") && impact_json.contains("outer_00"),
            "expected multi-hop impact output on build {build_idx}: {impact_json}"
        );
        if let Some(ref base_snap) = first_snap {
            assert_eq!(
                &snap.0, &base_snap.0,
                "files table diverged on build {build_idx}"
            );
            assert_eq!(
                &snap.1, &base_snap.1,
                "symbols table diverged on build {build_idx}"
            );
            assert_eq!(
                &snap.2, &base_snap.2,
                "edges table diverged on build {build_idx}"
            );
            assert_eq!(
                &impact_json,
                first_json.as_ref().unwrap(),
                "impact --depth 3 JSON diverged on build {build_idx}"
            );
        } else {
            first_snap = Some(snap);
            first_json = Some(impact_json);
        }
    }
}

#[test]
fn twelve_same_index_impact_runs_are_byte_identical() {
    let d = tempdir().unwrap();
    let root = d.path();
    build_deep_fanin_fixture(root);

    run_bin(root, &["index", "--force", "--commits", "0", "--json"]);
    let baseline = run_bin(
        root,
        &[
            "impact",
            "TargetLeaf",
            "--depth",
            "3",
            "--classifier",
            "none",
            "--format",
            "json",
            "--no-sync",
        ],
    );
    for run_idx in 1..12 {
        let out = run_bin(
            root,
            &[
                "impact",
                "TargetLeaf",
                "--depth",
                "3",
                "--classifier",
                "none",
                "--format",
                "json",
                "--no-sync",
            ],
        );
        assert_eq!(
            out, baseline,
            "same-index impact JSON differed on invocation {run_idx}"
        );
    }
}

#[test]
fn unparsed_repo_removes_wal_sidecars_compacts_skipped_inputs_and_omits_heading_prose_from_resblobs() {
    let d = tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();

    // 1 supported TS file with an exported symbol mentioned in Markdown docs.
    fs::write(
        root.join("src/engine.ts"),
        "export function RetryPolicyEngine() { return true; }\n",
    )
    .unwrap();
    // 40 oversized .js files (> 1.5 MB, > MAX_STORED_SKIPPED_INPUTS = 32) skipped before read.
    for i in 0..40 {
        let f = fs::File::create(root.join(format!("src/gen_{i:02}.js"))).unwrap();
        f.set_len(1_500_001).unwrap();
    }
    // 10 Markdown files with large heading prose mentioning RetryPolicyEngine.
    let sentinel = "UNIQUE_HEADING_PROSE_SENTINEL_DO_NOT_DUPLICATE_IN_RESBLOB";
    let prose = format!(
        "This section documents `RetryPolicyEngine` and {sentinel}. {}",
        "lorem ipsum dolor sit amet ".repeat(120)
    );
    for i in 0..10 {
        fs::write(
            root.join(format!("docs/guide_{i:02}.md")),
            format!("# Guide {i}\n\n{prose}\n"),
        )
        .unwrap();
    }

    run_bin(root, &["index", "--force", "--commits", "0", "--json"]);

    let rg_dir = root.join(".ripgraph");
    for sidecar in [
        "index.db-wal",
        "index.db-shm",
        "index-fts.db-wal",
        "index-fts.db-shm",
    ] {
        assert!(
            !rg_dir.join(sidecar).exists(),
            "{sidecar} must not linger after last close"
        );
    }

    let conn = Connection::open(rg_dir.join("index.db")).unwrap();

    // 1. meta.index_inputs must be compact and mark skipped_overflow instead of listing all 60 .cs paths.
    let inputs_json: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'index_inputs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        inputs_json.len() < 256,
        "meta.index_inputs should be compact when skipped > 32, got {} bytes: {}",
        inputs_json.len(),
        inputs_json
    );
    assert!(
        inputs_json.contains("\"skipped_overflow\":true"),
        "expected skipped_overflow flag in {inputs_json}"
    );

    // 2. resolver_inputs blobs must NOT duplicate Markdown heading prose.
    let mut stmt = conn
        .prepare(
            "SELECT f.path, r.blob FROM resolver_inputs r JOIN files f ON f.id = r.file_id WHERE f.language = 'markdown'",
        )
        .unwrap();
    let md_blobs: Vec<(String, Vec<u8>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(md_blobs.len(), 10);
    for (path, blob) in &md_blobs {
        assert!(
            !blob.windows(sentinel.len()).any(|w| w == sentinel.as_bytes()),
            "resolver_inputs for {path} must not duplicate heading doc prose"
        );
        assert!(
            blob.len() < 256,
            "resolver_inputs for {path} should stay tiny without heading prose, got {} bytes",
            blob.len()
        );
    }

    // 3. DocMentions edges must still be resolved from hydrated symbols.doc!
    let doc_edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN symbols ds ON ds.id = e.dst_symbol_id
             WHERE e.kind = 2 AND ds.name = 'RetryPolicyEngine'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        doc_edges, 10,
        "all 10 markdown headings must still produce DocMentions edges via hydrated symbols.doc"
    );
}

#[test]
fn hop2_and_hop3_caps_prefer_new_files_and_target_proximity() {
    let d = tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("pkg/file")).unwrap();
    fs::create_dir_all(root.join("pkg/aaa_early")).unwrap();
    fs::create_dir_all(root.join("pkg/filefilter")).unwrap();
    fs::create_dir_all(root.join("pkg/zzz_new")).unwrap();

    fs::write(
        root.join("pkg/file/target.ts"),
        "export function PathHelper(x: number): number { return x + 1; }\n",
    )
    .unwrap();
    // 3 Hop-1 callers so multi_h1 = true and edge_cap = 4.
    fs::write(
        root.join("pkg/file/hop1.ts"),
        "import { PathHelper } from './target';\nexport function midMain(v: number): number { return PathHelper(v); }\nexport function sameFileCaller(v: number): number { return midMain(v); }\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/file/hop1_b.ts"),
        "import { PathHelper } from './target';\nexport function midB(v: number): number { return PathHelper(v); }\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/file/hop1_c.ts"),
        "import { PathHelper } from './target';\nexport function midC(v: number): number { return PathHelper(v); }\n",
    )
    .unwrap();

    // 5 callers inside one alphabetically early file `pkg/aaa_early/dup.ts` — must NOT fill all 4 slots.
    fs::write(
        root.join("pkg/aaa_early/dup.ts"),
        "import { midMain } from '../file/hop1';\n\
         export function d1() { return midMain(1); }\n\
         export function d2() { return midMain(2); }\n\
         export function d3() { return midMain(3); }\n\
         export function d4() { return midMain(4); }\n\
         export function d5() { return midMain(5); }\n",
    )
    .unwrap();
    // Close sibling in `pkg/file/` (shared prefix depth 2 vs target `pkg/file/target.ts`).
    fs::write(
        root.join("pkg/file/visitor.ts"),
        "import { midMain } from './hop1';\nexport function closeVisitor() { return midMain(10); }\n",
    )
    .unwrap();
    // Distinct files in `pkg/filefilter/` and `pkg/zzz_new/` (shared prefix depth 1).
    fs::write(
        root.join("pkg/filefilter/filter.ts"),
        "import { midMain } from '../file/hop1';\nexport function pathFilter() { return midMain(20); }\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/zzz_new/entry.ts"),
        "import { midMain } from '../file/hop1';\nexport function zzzEntry() { return midMain(30); }\n",
    )
    .unwrap();

    run_bin(root, &["index", "--force", "--commits", "0", "--json"]);
    let out = run_bin(
        root,
        &[
            "impact",
            "PathHelper",
            "--depth",
            "2",
            "--classifier",
            "none",
            "--format",
            "json",
            "--no-sync",
        ],
    );
    let val: serde_json::Value = serde_json::from_str(&out).unwrap();
    let hop2 = val["report"]["hop2_callers"].as_array().unwrap();
    let hop2_files: Vec<&str> = hop2
        .iter()
        .filter_map(|c| c["file_path"].as_str())
        .collect();
    assert!(
        hop2_files.contains(&"pkg/file/visitor.ts"),
        "expected close sibling pkg/file/visitor.ts in hop2_callers, got {hop2_files:?}"
    );
    assert!(
        hop2_files.contains(&"pkg/filefilter/filter.ts")
            && hop2_files.contains(&"pkg/zzz_new/entry.ts"),
        "expected distinct new files in hop2_callers instead of alphabetically early duplicates, got {hop2_files:?}"
    );
    assert_eq!(
        hop2_files.iter().filter(|&&f| f == "pkg/aaa_early/dup.ts").count(),
        1,
        "dup.ts should take at most 1 slot when 4 distinct new files exist, got {hop2_files:?}"
    );
}

#[test]
fn guava_style_duplicate_tree_resolves_same_tree_definition_and_path() {
    let d = tempdir().unwrap();
    let root = d.path();

    for tree in ["android/guava", "guava"] {
        let base = root.join(format!("{tree}/src/com/google/common/base"));
        let net = root.join(format!("{tree}/src/com/google/common/net"));
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&net).unwrap();
        fs::write(
            base.join("Absent.java"),
            "package com.google.common.base;\n\
             public final class Absent {\n\
               public static Object withType() { return null; }\n\
             }\n",
        )
        .unwrap();
        fs::write(
            base.join("Optional.java"),
            "package com.google.common.base;\n\
             public class Optional {\n\
               public static Object absent() { return Absent.withType(); }\n\
             }\n",
        )
        .unwrap();
        fs::write(
            net.join("MediaType.java"),
            "package com.google.common.net;\n\
             import com.google.common.base.Optional;\n\
             public final class MediaType {\n\
               public static Object createConstant() { return Optional.absent(); }\n\
             }\n",
        )
        .unwrap();
    }

    run_bin(root, &["index", "--force", "--commits", "0", "--json"]);
    let out = run_bin(
        root,
        &[
            "path",
            "guava/src/com/google/common/net/MediaType.java:createConstant",
            "guava/src/com/google/common/base/Absent.java:withType",
            "--format",
            "json",
            "--no-sync",
        ],
    );
    assert!(
        out.contains("guava/src/com/google/common/base/Optional.java"),
        "expected guava/ Optional.java on shortest path:\n{out}"
    );
    assert!(
        !out.contains("android/guava/src/com/google/common/base/Optional.java"),
        "path must NOT cross into android/guava/ Optional.java:\n{out}"
    );
}

#[test]
fn path_line_prefers_full_path_over_suffix_and_shortest_suffix() {
    let d = tempdir().unwrap();
    let root = d.path();

    // Case 1: full path `x/F.java` vs alphabetically earlier suffix `a/x/F.java`.
    fs::create_dir_all(root.join("x")).unwrap();
    fs::create_dir_all(root.join("a/x")).unwrap();
    let java_cls = "package demo;\n\
                    public class F {\n\
                      public static int calc(int v) {\n\
                        return v + 1;\n\
                      }\n\
                    }\n";
    fs::write(root.join("x/F.java"), java_cls).unwrap();
    fs::write(root.join("a/x/F.java"), java_cls).unwrap();
    for i in 0..3 {
        fs::write(
            root.join(format!("x/Use{i}.java")),
            format!(
                "package demo;\npublic class Use{i} {{ public int go() {{ return F.calc({i}); }} }}\n"
            ),
        )
        .unwrap();
    }
    fs::write(
        root.join("a/x/AndroidUse.java"),
        "package demo;\npublic class AndroidUse { public int go() { return F.calc(9); } }\n",
    )
    .unwrap();

    // Case 2: suffix-only query `m/G.java:3` with shorter `b/m/G.java` vs alphabetically earlier `a/deep/m/G.java`.
    fs::create_dir_all(root.join("b/m")).unwrap();
    fs::create_dir_all(root.join("a/deep/m")).unwrap();
    let java_g = "package g;\n\
                  public class G {\n\
                    public static int run() { return 7; }\n\
                  }\n";
    fs::write(root.join("b/m/G.java"), java_g).unwrap();
    fs::write(root.join("a/deep/m/G.java"), java_g).unwrap();

    run_bin(root, &["index", "--force", "--commits", "0", "--json"]);

    let out_full = run_bin(
        root,
        &[
            "impact",
            "x/F.java:4",
            "--depth",
            "1",
            "--classifier",
            "none",
            "--format",
            "json",
            "--no-sync",
        ],
    );
    let v_full: serde_json::Value = serde_json::from_str(&out_full).unwrap();
    assert_eq!(
        v_full["report"]["target"]["file_path"].as_str(),
        Some("x/F.java"),
        "full-path query x/F.java:4 must beat suffix a/x/F.java: {out_full}"
    );
    assert_eq!(
        v_full["report"]["prod_hop1_count"].as_u64(),
        Some(3),
        "expected all 3 callers of x/F.java, got {out_full}"
    );

    let out_suf = run_bin(
        root,
        &[
            "impact",
            "m/G.java:3",
            "--depth",
            "1",
            "--classifier",
            "none",
            "--format",
            "json",
            "--no-sync",
        ],
    );
    let v_suf: serde_json::Value = serde_json::from_str(&out_suf).unwrap();
    assert_eq!(
        v_suf["report"]["target"]["file_path"].as_str(),
        Some("b/m/G.java"),
        "suffix-only query m/G.java:3 must prefer shortest path b/m/G.java over a/deep/m/G.java: {out_suf}"
    );
}

#[test]
fn java_same_package_overloads_do_not_fan_out_while_unique_method_resolves() {
    let d = tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("pkg")).unwrap();

    fs::write(
        root.join("pkg/IOUtils.java"),
        "package pkg;\n\
         public class IOUtils {\n\
           public static int copy(byte[] a, byte[] b) { return 1; }\n\
           public static int copy(String a, String b) { return 2; }\n\
           public static int copy(int a, int b) { return 3; }\n\
           public static int copy(long a, long b) { return 4; }\n\
           public static void closeQuietly() {}\n\
         }\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/Caller.java"),
        "package pkg;\n\
         public class Caller {\n\
           public void work() {\n\
             IOUtils.copy(1, 2);\n\
             IOUtils.closeQuietly();\n\
           }\n\
         }\n",
    )
    .unwrap();

    run_bin(root, &["index", "--force", "--commits", "0", "--json"]);
    let conn = Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let close_edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN symbols ds ON ds.id = e.dst_symbol_id
             WHERE e.kind = 0 AND ds.name = 'closeQuietly'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        close_edges, 1,
        "unique same-package Java method closeQuietly must still resolve"
    );
    // The literals prove `copy(int, int)`: that one overload, never all four.
    let copy_lines: Vec<i64> = conn
        .prepare(
            "SELECT ds.start_line FROM edges e JOIN symbols ds ON ds.id = e.dst_symbol_id
             WHERE e.kind = 0 AND ds.name = 'copy'",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        copy_lines,
        vec![5],
        "overloaded same-package Java method copy must link only the overload its arguments prove"
    );
}

fn strip_unstable_ids(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            map.remove("id");
            map.remove("file_id");
            map.remove("symbol_id");
            map.remove("elapsed_ms");
            map.remove("repo");
            map.remove("db_path");
            for val in map.values_mut() {
                strip_unstable_ids(val);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                strip_unstable_ids(item);
            }
        }
        _ => {}
    }
}

#[test]
fn shuffled_insertion_order_end_to_end_query_determinism() {
    let files: Vec<(&str, &str)> = vec![
        (
            "src/core.rs",
            "pub fn leaf(x: i32) -> i32 { x + 1 }\npub fn mid(x: i32) -> i32 { leaf(x) }\n",
        ),
        (
            "src/entry.rs",
            "use crate::core::mid;\npub fn top(x: i32) -> i32 { mid(x) }\n",
        ),
        (
            "src/cycle_a.rs",
            "use crate::cycle_b::cyc_b;\npub fn cyc_a(n: i32) -> i32 { if n > 0 { cyc_b(n - 1) } else { 0 } }\n",
        ),
        (
            "src/cycle_b.rs",
            "use crate::cycle_a::cyc_a;\npub fn cyc_b(n: i32) -> i32 { if n > 0 { cyc_a(n - 1) } else { 0 } }\n",
        ),
        (
            "src/unused.rs",
            "fn private_dead() -> i32 { 42 }\n",
        ),
        (
            "src/service.cs",
            "namespace App { public class Service { public int Run() { return Helper(); } public int Helper() { return 1; } } }\n",
        ),
    ];

    let d1 = tempdir().unwrap();
    let d2 = tempdir().unwrap();
    fs::create_dir_all(d1.path().join("src")).unwrap();
    fs::create_dir_all(d2.path().join("src")).unwrap();

    // Repo 1: write all files and bulk-index once.
    for (rel, body) in &files {
        fs::write(d1.path().join(rel), body).unwrap();
    }
    run_bin(d1.path(), &["index", "--force", "--commits", "0", "--json"]);

    // Repo 2: insert files in reversed order across multiple sync batches to scramble SQLite rowids.
    let mut rev = files.clone();
    rev.reverse();
    fs::write(d2.path().join(rev[0].0), rev[0].1).unwrap();
    run_bin(d2.path(), &["index", "--force", "--commits", "0", "--json"]);
    for (rel, body) in &rev[1..] {
        fs::write(d2.path().join(rel), body).unwrap();
        run_bin(d2.path(), &["sync", rel, "--json"]);
    }

    let queries: &[&[&str]] = &[
        &["find", "--format", "json", "--no-sync"],
        &["impact", "src/core.rs:leaf", "--classifier", "none", "--format", "json", "--no-sync"],
        &["slice", "src/core.rs", "--outline", "--format", "json", "--no-sync"],
        &["map", "--format", "json", "--no-sync"],
        &["cycles", "--format", "json", "--no-sync"],
        &["dead", "--format", "json", "--no-sync"],
        &["path", "src/entry.rs:top", "src/core.rs:leaf", "--format", "json", "--no-sync"],
        &["query", "leaf", "--classifier", "none", "--format", "json", "--no-sync"],
    ];

    for args in queries {
        let mut a: serde_json::Value = serde_json::from_str(&run_bin(d1.path(), args)).unwrap();
        let mut b: serde_json::Value = serde_json::from_str(&run_bin(d2.path(), args)).unwrap();
        strip_unstable_ids(&mut a);
        strip_unstable_ids(&mut b);
        assert_eq!(
            a, b,
            "query {:?} differed between bulk-ordered DB and reverse-synced DB",
            args
        );
    }
}
