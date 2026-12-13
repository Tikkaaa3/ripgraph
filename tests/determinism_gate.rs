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
    Vec<(i64, String)>,
    Vec<(i64, i64, String)>,
    Vec<(i64, i64, i64, Option<i64>, Option<i64>, i64, Option<i64>)>,
);

fn snapshot_ids(root: &Path) -> DbSnapshot {
    let conn = Connection::open(root.join(".ripgraph/index.db")).unwrap();
    let files: Vec<(i64, String)> = {
        let mut s = conn.prepare("SELECT id, path FROM files ORDER BY id").unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let symbols: Vec<(i64, i64, String)> = {
        let mut s = conn
            .prepare("SELECT id, file_id, qualified_name FROM symbols ORDER BY id")
            .unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let edges: Vec<(i64, i64, i64, Option<i64>, Option<i64>, i64, Option<i64>)> = {
        let mut s = conn
            .prepare(
                "SELECT id, src_file_id, dst_file_id, src_symbol_id, dst_symbol_id, kind, line
                 FROM edges ORDER BY id",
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

#[test]
fn five_fresh_builds_produce_identical_ids_and_impact_json() {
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
        let snap = snapshot_ids(root);
        let impact_json = run_bin(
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
        assert!(
            impact_json.contains("mid_00") && impact_json.contains("outer_00"),
            "expected multi-hop impact output on build {build_idx}: {impact_json}"
        );
        if let Some(ref base_snap) = first_snap {
            assert_eq!(
                &snap.0, &base_snap.0,
                "files table IDs diverged on build {build_idx}"
            );
            assert_eq!(
                &snap.1, &base_snap.1,
                "symbols table IDs diverged on build {build_idx}"
            );
            assert_eq!(
                &snap.2, &base_snap.2,
                "edges table IDs diverged on build {build_idx}"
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
    // 60 unparsed .cs files (> MAX_STORED_SKIPPED_INPUTS = 32).
    for i in 0..60 {
        fs::write(
            root.join(format!("src/Service{i:02}.cs")),
            format!("namespace Demo {{ public class Service{i:02} {{}} }}\n"),
        )
        .unwrap();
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
