//! Tier 1 Deterministic CI Precision/Recall & Edge-Case Hardening Suite.
//!
//! Verifies:
//! 1. Exact Hop-1 call-graph Precision, Recall, and F1 (>= 0.95) across Rust, TypeScript/TSX,
//!    Python, and Go — including barrel re-exports, stdlib decoys, type/action refs, and test isolation.
//! 2. Deterministic `query` File Recall@5 (>= 0.90) and MRR@5 (>= 0.75) across polyglot code,
//!    PowerShell/Bash scripts, and numbered SQL migrations.
//! 3. Fuzz/property edge cases: multibyte UTF-8 (emoji/CJK/accented), truncated/malformed syntax,
//!    path normalization edge cases, and multi-version SQLite schema auto-upgrade.

use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write_file(tmp: &TempDir, rel: &str, content: &str) {
    let full = tmp.path().join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

fn prf1(predicted: &BTreeSet<String>, expected: &BTreeSet<String>) -> (f64, f64, f64) {
    let tp = predicted.intersection(expected).count() as f64;
    let p = if predicted.is_empty() {
        if expected.is_empty() { 1.0 } else { 0.0 }
    } else {
        tp / predicted.len() as f64
    };
    let r = if expected.is_empty() {
        1.0
    } else {
        tp / expected.len() as f64
    };
    let f1 = if p + r > 0.0 { 2.0 * p * r / (p + r) } else { 0.0 };
    (p, r, f1)
}

fn prod_hop1_files(root: &Path, symbol: &str) -> BTreeSet<String> {
    let json_str = ripgraph::run_impact(
        root,
        symbol,
        None,
        2,
        20,
        4000,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v: Value = serde_json::from_str(&json_str).unwrap();
    let mut out = BTreeSet::new();
    if let Some(files) = v["report"]["all_hop1_files"].as_array() {
        for f in files {
            if f["is_test"].as_bool() == Some(true) {
                continue;
            }
            if let Some(p) = f["file_path"].as_str() {
                out.insert(p.to_string());
            }
        }
    }
    out
}

#[test]
fn tier1_golden_call_graph_precision_and_recall_across_four_languages() {
    let tmp = TempDir::new().unwrap();

    // --- Rust multi-crate workspace + pub use barrel + stdlib decoy + GPUI actions! ---
    write_file(
        &tmp,
        "crates/core/Cargo.toml",
        "[package]\nname = \"acme-core\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &tmp,
        "crates/app/Cargo.toml",
        "[package]\nname = \"acme-app\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &tmp,
        "crates/core/src/lib.rs",
        "pub mod storage;\npub mod actions;\npub use storage::purge_orphans;\n",
    );
    write_file(
        &tmp,
        "crates/core/src/storage.rs",
        r#"
use std::fs;
pub struct VaultEntry { pub id: u64 }
pub fn purge_orphans(path: &str) {
    let _ = fs::remove_file(path);
}
pub fn remove_file(custom_id: &str) -> bool { !custom_id.is_empty() }
"#,
    );
    write_file(
        &tmp,
        "crates/core/src/actions.rs",
        "gpui::actions!(acme, [ArchiveNote, RestoreNote]);\n",
    );
    write_file(
        &tmp,
        "crates/app/src/main.rs",
        r#"
use acme_core::purge_orphans;
use acme_core::actions::ArchiveNote;
use acme_core::storage::VaultEntry;

fn main() {
    purge_orphans("tmp.bin");
}

pub fn handle_archive(_a: &ArchiveNote, e: VaultEntry) -> u64 {
    e.id
}
"#,
    );
    write_file(
        &tmp,
        "crates/core/tests/storage_it.rs",
        r#"
use acme_core::purge_orphans;
#[test]
fn test_purge() { purge_orphans("x"); }
"#,
    );

    // --- TypeScript/TSX: interface ref, JSX component, factory method + unrelated decoy ---
    write_file(
        &tmp,
        "web/types.ts",
        "export interface SessionPolicy { maxAge: number; }\n",
    );
    write_file(
        &tmp,
        "web/Banner.tsx",
        "export class Banner { render() { return null; } }\n",
    );
    write_file(
        &tmp,
        "web/Dashboard.tsx",
        r#"
import { SessionPolicy } from "./types";
import { Banner } from "./Banner";
export function renderDashboard(policy: SessionPolicy) {
    return <Banner age={policy.maxAge} />;
}
"#,
    );
    write_file(
        &tmp,
        "web/decoy.ts",
        "export class OtherWidget { render() { return 1; } }\n",
    );

    // --- Python: inheritance + exception ref ---
    write_file(
        &tmp,
        "py/errors.py",
        "class QuotaExceeded(Exception):\n    pass\n",
    );
    write_file(
        &tmp,
        "py/limiter.py",
        r#"
from py.errors import QuotaExceeded

def enforce_quota(used: int, limit: int) -> None:
    if used > limit:
        raise QuotaExceeded("limit hit")
"#,
    );

    // --- Go: struct literal + type annotation + test file isolation ---
    write_file(
        &tmp,
        "go/policy.go",
        "package netpol\n\ntype RetryPolicy struct { Attempts int }\n",
    );
    write_file(
        &tmp,
        "go/client.go",
        r#"
package netpol

func DefaultRetry() RetryPolicy {
    return RetryPolicy{Attempts: 3}
}
"#,
    );
    write_file(
        &tmp,
        "go/client_test.go",
        r#"
package netpol
import "testing"
func TestRetry(t *testing.T) { _ = RetryPolicy{Attempts: 1} }
"#,
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // (symbol_query, expected production caller files)
    let cases: Vec<(&str, Vec<&str>)> = vec![
        // Rust pub use barrel caller (test file crates/core/tests/storage_it.rs excluded from prod)
        ("purge_orphans", vec!["crates/app/src/main.rs"]),
        // Rust std::fs::remove_file must NOT produce a false edge to crates/core/src/storage.rs:remove_file!
        ("crates/core/src/storage.rs:remove_file", vec![]),
        // Rust GPUI actions! ref
        ("ArchiveNote", vec!["crates/app/src/main.rs"]),
        // Rust struct type annotation ref
        ("VaultEntry", vec!["crates/app/src/main.rs"]),
        // TS interface ref
        ("SessionPolicy", vec!["web/Dashboard.tsx"]),
        // TSX component ref
        ("Banner", vec!["web/Dashboard.tsx"]),
        // Python exception ref
        ("QuotaExceeded", vec!["py/limiter.py"]),
        // Go struct ref (go/client_test.go isolated as test)
        ("RetryPolicy", vec!["go/client.go"]),
    ];

    let mut sum_p = 0.0;
    let mut sum_r = 0.0;
    let mut sum_f1 = 0.0;

    for (sym, exp) in &cases {
        let predicted = prod_hop1_files(tmp.path(), sym);
        let expected: BTreeSet<String> = exp.iter().map(|s| s.to_string()).collect();
        let (p, r, f1) = prf1(&predicted, &expected);
        assert!(
            f1 >= 0.99,
            "Golden call-graph mismatch for `{}`: predicted={:?} expected={:?} (P={:.2} R={:.2} F1={:.2})",
            sym,
            predicted,
            expected,
            p,
            r,
            f1
        );
        sum_p += p;
        sum_r += r;
        sum_f1 += f1;
    }

    let n = cases.len() as f64;
    let macro_p = sum_p / n;
    let macro_r = sum_r / n;
    let macro_f1 = sum_f1 / n;
    assert!(
        macro_p >= 0.95 && macro_r >= 0.95 && macro_f1 >= 0.95,
        "Macro call-graph quality below threshold: P={:.3} R={:.3} F1={:.3}",
        macro_p,
        macro_r,
        macro_f1
    );
}

#[test]
fn tier1_golden_retrieval_mrr_and_recall_at_5_across_code_scripts_and_sql() {
    let tmp = TempDir::new().unwrap();

    write_file(
        &tmp,
        "src/auth/token_refresh.rs",
        "/// Rotate expired OAuth refresh tokens with sliding window\npub fn rotate_refresh_token(tok: &str) -> String { tok.to_string() }\n",
    );
    write_file(
        &tmp,
        "src/db/wal_checkpoint.rs",
        "/// Trigger SQLite WAL passive checkpoint to reclaim disk space\npub fn run_wal_checkpoint(pages: u32) -> u32 { pages }\n",
    );
    write_file(
        &tmp,
        "src/ui/theme_palette.rs",
        "/// Compute high-contrast border colors for dark and light themes\npub fn resolve_theme_border(dark: bool) -> &'static str { if dark { \"#222\" } else { \"#ddd\" } }\n",
    );
    write_file(
        &tmp,
        "web/sse_stream.ts",
        "/** Reconnect Server-Sent Events stream with exponential backoff */\nexport function connectEventStream(url: string) { return url; }\n",
    );
    write_file(
        &tmp,
        "py/invoice_pdf.py",
        "def render_invoice_receipt(order_id: str) -> bytes:\n    \"\"\"Generate downloadable PDF receipt for completed billing invoice.\"\"\"\n    return order_id.encode()\n",
    );
    write_file(
        &tmp,
        "go/rate_bucket.go",
        "package throttle\n\n// AllowRequest checks token bucket burst capacity per tenant\nfunc AllowRequest(tenant string) bool { return tenant != \"\" }\n",
    );
    write_file(
        &tmp,
        "scripts/check-backup.ps1",
        "# Verify encrypted vault backup archive integrity before release\nparam([string]$ArchivePath)\nif (-not (Test-Path $ArchivePath)) { exit 1 }\n",
    );
    write_file(
        &tmp,
        "scripts/rotate-certs.sh",
        "#!/usr/bin/env bash\n# Renew TLS certificates for ingress gateway\nrenew_tls_cert() { echo renewing; }\n",
    );
    write_file(
        &tmp,
        "migrations/007_audit_sessions.sql",
        "-- Audit table for login session revocation\nCREATE TABLE audit_sessions (id INTEGER PRIMARY KEY, revoked_at TEXT);\n",
    );
    write_file(
        &tmp,
        "migrations/042_exact_border.sql",
        "-- Add exact border color hex column to workspace cards\nALTER TABLE cards ADD COLUMN border_hex TEXT;\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    let queries: Vec<(&str, &str)> = vec![
        ("rotate expired oauth refresh token", "src/auth/token_refresh.rs"),
        ("sqlite wal checkpoint reclaim disk", "src/db/wal_checkpoint.rs"),
        ("server sent events reconnect exponential backoff", "web/sse_stream.ts"),
        ("generate pdf receipt billing invoice", "py/invoice_pdf.py"),
        ("token bucket burst capacity per tenant", "go/rate_bucket.go"),
        ("check-backup gate script", "scripts/check-backup.ps1"),
        ("renew tls certificates ingress", "scripts/rotate-certs.sh"),
        ("migration 7 audit_sessions revoked", "migrations/007_audit_sessions.sql"),
        ("migration 42 exact border", "migrations/042_exact_border.sql"),
        ("border_hex", "migrations/042_exact_border.sql"),
    ];

    let mut hits_at_5 = 0usize;
    let mut sum_rr = 0.0f64;

    for (q, gold_file) in &queries {
        let json_str = ripgraph::run_query(
            tmp.path(),
            q,
            2500,
            2,
            ClassifierBackend::None,
            OutputFormat::Json,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&json_str).unwrap();
        let mut ranked_files: Vec<String> = Vec::new();
        if let Some(items) = v["items"].as_array() {
            for item in items {
                if let Some(p) = item["path"].as_str() {
                    if !ranked_files.iter().any(|x| x == p) {
                        ranked_files.push(p.to_string());
                    }
                }
            }
        }
        let pos = ranked_files.iter().take(5).position(|p| p == gold_file);
        if let Some(idx) = pos {
            hits_at_5 += 1;
            sum_rr += 1.0 / (idx as f64 + 1.0);
        } else {
            eprintln!("MISS query={:?} gold={} top5={:?}", q, gold_file, &ranked_files.iter().take(5).collect::<Vec<_>>());
        }
    }

    let recall_at_5 = hits_at_5 as f64 / queries.len() as f64;
    let mrr_at_5 = sum_rr / queries.len() as f64;
    assert!(
        recall_at_5 >= 0.90 && mrr_at_5 >= 0.75,
        "Golden retrieval below threshold: Recall@5={:.3} ({}/{}) MRR@5={:.3}",
        recall_at_5,
        hits_at_5,
        queries.len(),
        mrr_at_5
    );
}

#[test]
fn tier1_fuzz_multibyte_utf8_malformed_syntax_path_norm_and_schema_upgrades() {
    let tmp = TempDir::new().unwrap();

    // 1. Multibyte UTF-8 (emoji, CJK, accented, box drawing) across languages
    write_file(
        &tmp,
        "src/unicode_🚀.rs",
        "/// 日本語コメント — café naïve 🔥\npub fn greet_emoji(name: &str) -> String {\n    let banner = \"╔══ 🚀 こんにちは ══╗\";\n    format!(\"{} {}\", banner, name)\n}\n",
    );
    write_file(
        &tmp,
        "py/unicode.py",
        "# résumé naïve 日本語\ndef format_label(txt: str) -> str:\n    return f'✨ {txt} — 完了'\n",
    );
    write_file(
        &tmp,
        "web/unicode.ts",
        "// こんにちは世界 🌍\nexport function makeBadge(s: string): string { return `🏷️ ${s}`; }\n",
    );

    // 2. Deliberately malformed / truncated / empty / ultra-long-line syntax files
    write_file(&tmp, "src/broken.rs", "pub fn unclosed(x: i32 {\n    let y = \"unterminated\n");
    write_file(&tmp, "py/broken.py", "def bad_indent(\n    x:\n  return ((((\n");
    write_file(&tmp, "web/broken.ts", "export class Broken { method(a: { return ;;; }\n");
    write_file(&tmp, "go/broken.go", "package main\nfunc broken( {\n");
    write_file(&tmp, "src/empty.rs", "");
    let long_line = format!("pub fn tiny_after_long() -> usize {{ {} }}\n", "1 + ".repeat(400) + "0");
    write_file(&tmp, "src/long_line.rs", &long_line);

    // Indexing must NEVER panic on malformed or multibyte files
    let stats = ripgraph::index_repo(tmp.path(), 10, true).unwrap();
    assert!(stats.files_total >= 8);

    // Query, slice, outline, impact, dead, cycles, report, and static UI export must all succeed cleanly!
    let q = ripgraph::run_query(
        tmp.path(),
        "greet_emoji banner",
        1500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(q.contains("greet_emoji"));

    let sl = ripgraph::run_slice(
        tmp.path(),
        &[
            "src/unicode_🚀.rs:greet_emoji".to_string(),
            "src/long_line.rs:tiny_after_long".to_string(),
            "src/broken.rs:1-3".to_string(),
        ],
        2000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(sl.contains("こんにちは") && sl.contains("tiny_after_long"));

    let _ = ripgraph::run_outline(
        tmp.path(),
        &["src/unicode_🚀.rs".to_string(), "src/broken.rs".to_string(), "src/empty.rs".to_string()],
        1500,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let _ = ripgraph::run_dead(tmp.path(), None, false, None, OutputFormat::Json, false).unwrap();
    let _ = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Json, false).unwrap();
    let _ = ripgraph::run_report(tmp.path(), None, false).unwrap();

    let html_out = tmp.path().join("unicode_ui.html");
    ripgraph::ui::export_ui_html(tmp.path(), &html_out).unwrap();
    assert!(fs::read_to_string(&html_out).unwrap().contains("greet_emoji"));

    // 3. Path normalization edge cases
    let sub = tmp.path().join("src");
    assert_eq!(
        ripgraph::normalize_spec_from_cwd(tmp.path(), &sub, "./unicode_🚀.rs:greet_emoji"),
        "src/unicode_🚀.rs:greet_emoji"
    );
    assert_eq!(
        ripgraph::normalize_spec_from_cwd(tmp.path(), &sub, "long_line.rs:1-2"),
        "src/long_line.rs:1-2"
    );
    // Bare symbol names must pass through untouched
    assert_eq!(
        ripgraph::normalize_spec_from_cwd(tmp.path(), &sub, "greet_emoji"),
        "greet_emoji"
    );

    // 4. Multi-version SQLite schema auto-upgrade (v5..v9 -> v10)
    for old_ver in ["5", "6", "7", "8", "9"] {
        {
            let st = GraphStore::open(tmp.path()).unwrap();
            st.set_meta("schema_version", old_ver).unwrap();
            st.set_meta("git_head", "0123456789abcdef0123456789abcdef01234567")
                .unwrap();
        }
        let upgraded = ripgraph::run_query(
            tmp.path(),
            "format_label",
            1500,
            2,
            ClassifierBackend::None,
            OutputFormat::Xml,
            true,
        )
        .unwrap();
        assert!(
            upgraded.contains("py/unicode.py"),
            "Auto-upgrade from schema v{} failed:\n{}",
            old_ver,
            upgraded
        );
    }
}

#[test]
fn tier1_whole_file_fts5_no_test_leak_on_pytest_or_specific_and_vendor_dampening() {
    let tmp = TempDir::new().unwrap();

    // 1. Long production method (>2,500 chars before the domain tokens `ScalarFormatter` / `offset_threshold`)
    let mut long_scales = String::from("class ContinuousScale:\n    def setup(self, data):\n");
    for i in 0..90 {
        long_scales.push_str(&format!("        step_{i} = data.get('key_{i}', {i})\n"));
    }
    long_scales.push_str("        formatter = ScalarFormatter(useOffset=True)\n");
    long_scales.push_str("        return formatter, offset_threshold\n");
    write_file(&tmp, "pkg/scales.py", &long_scales);

    // 2. Production directive vs vendored jquery decoy
    write_file(
        &tmp,
        "pkg/directives/code.py",
        "class LiteralInclude:\n    def dedent_filter(self, lines, prepend, append):\n        return lines\n",
    );
    write_file(
        &tmp,
        "pkg/themes/basic/static/jquery-3.5.1.js",
        "function prepend(el) { return el; }\nfunction append(el) { return el; }\n",
    );

    // 3. Production module vs `testing/` decoy queried with `"pytest"` and `"specific"` (must NOT set mentions_test!)
    write_file(
        &tmp,
        "src/_pkg/skipping.py",
        "def evaluate_skip_marker(runxfail, skipif):\n    return runxfail or skipif\n",
    );
    write_file(
        &tmp,
        "testing/test_skipping.py",
        "def test_pytest_specific_skipif_runxfail():\n    assert True\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // A: Whole-file FTS5 + expanded body snippet locates `ScalarFormatter` deep inside a long method
    let q_long = ripgraph::run_query(
        tmp.path(),
        "ScalarFormatter offset_threshold formatter legend",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v_long: Value = serde_json::from_str(&q_long).unwrap();
    let top_file_long = v_long["items"][0]["path"].as_str().unwrap_or("");
    assert_eq!(top_file_long, "pkg/scales.py", "Whole-file FTS5 must rank pkg/scales.py #1: {}", q_long);

    // B: Vendored `/static/jquery-3.5.1.js` must NOT outrank `pkg/directives/code.py`
    let q_vendor = ripgraph::run_query(
        tmp.path(),
        "prepend append dedent literalinclude",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v_vendor: Value = serde_json::from_str(&q_vendor).unwrap();
    let top_file_vendor = v_vendor["items"][0]["path"].as_str().unwrap_or("");
    assert_eq!(top_file_vendor, "pkg/directives/code.py", "Vendored jquery must not beat directives/code.py: {}", q_vendor);

    // C: Words `"pytest"` and `"specific"` must NOT trigger `mentions_test` and leak `testing/test_skipping.py`
    let q_pytest = ripgraph::run_query(
        tmp.path(),
        "pytest specific skipif runxfail location reporting",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    assert!(
        q_pytest.contains("src/_pkg/skipping.py") && !q_pytest.contains("testing/test_skipping.py"),
        "pytest/specific query must not leak testing/test_skipping.py:\n{}",
        q_pytest
    );
}
