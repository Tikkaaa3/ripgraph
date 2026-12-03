pub mod git;
pub mod graph;
pub mod laya;
pub mod model;
pub mod packer;
pub mod parser;
pub mod reranker;
pub mod resolver;
pub mod setup;
pub mod store;

use crate::graph::{apply_impact_caps, CodeGraph};
use crate::model::{EdgeKind, ImpactDirection, ParsedFile};
use crate::packer::OutputFormat;
use crate::reranker::ClassifierBackend;
use crate::store::GraphStore;
use anyhow::Result;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct IndexStats {
    pub files_total: usize,
    pub files_parsed: usize,
    pub files_removed: usize,
    pub symbols_total: usize,
    pub edges_total: usize,
    pub cochange_pairs: usize,
    pub elapsed_ms: u128,
}

fn file_mtime(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn repo_display_name(repo_root: &Path) -> String {
    repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo")
        .to_string()
}

/// Full or incremental repository index: walks files, parses only changed files in parallel with Rayon,
/// extracts git co-change history, resolves 3-layer edges, and writes to `.ripgraph/index.db`.
pub fn index_repo(repo_root: &Path, max_commits: usize, force: bool) -> Result<IndexStats> {
    let t0 = Instant::now();
    let mut store = GraphStore::open(repo_root)?;
    let existing = if force {
        HashMap::new()
    } else {
        store.existing_file_hashes()?
    };

    let repo_files = git::list_repo_files(repo_root)?;
    let keep_paths: HashSet<String> = repo_files.iter().map(|(_, rel)| rel.clone()).collect();
    let files_removed = store.remove_missing_files(&keep_paths)?;

    let to_parse: Vec<(PathBuf, String)> = repo_files
        .iter()
        .filter(|(abs, rel)| {
            if force {
                return true;
            }
            match existing.get(rel) {
                None => true,
                Some((_, old_hash, old_mtime)) => {
                    let cur_mtime = file_mtime(abs);
                    if cur_mtime == *old_mtime {
                        return false;
                    }
                    match fs::read(abs) {
                        Ok(bytes) => {
                            let h = blake3::hash(&bytes).to_hex().to_string();
                            h != *old_hash
                        }
                        Err(_) => true,
                    }
                }
            }
        })
        .cloned()
        .collect();

    let parsed: Vec<ParsedFile> = to_parse
        .par_iter()
        .filter_map(|(abs, rel)| parser::parse_file(repo_root, abs, rel).ok().flatten())
        .collect();

    let files_parsed = parsed.len();
    if !parsed.is_empty() {
        store.upsert_parsed_files(&parsed)?;
    }

    let need_edges = force || files_parsed > 0 || files_removed > 0 || store.all_edges()?.is_empty();
    let mut cochange_count = 0usize;
    if need_edges {
        let cochanges = git::extract_git_cochanges(repo_root, max_commits);
        cochange_count = cochanges.len();
        let edges = resolver::resolve_all_edges(repo_root, &store, &cochanges)?;
        store.replace_edges(&edges)?;
        store.set_meta("cochange_pairs", &cochange_count.to_string())?;
    } else if let Some(v) = store.get_meta("cochange_pairs")? {
        cochange_count = v.parse().unwrap_or(0);
    }

    if let Some(head) = git::git_head(repo_root) {
        let _ = store.set_meta("git_head", &head);
    }

    let files_total = store.all_files()?.len();
    let symbols_total = store.all_symbols()?.len();
    let edges_total = store.all_edges()?.len();

    Ok(IndexStats {
        files_total,
        files_parsed,
        files_removed,
        symbols_total,
        edges_total,
        cochange_pairs: cochange_count,
        elapsed_ms: t0.elapsed().as_millis(),
    })
}

/// Fast incremental sync for specific modified file paths (or all dirty files if `paths` is empty).
pub fn sync_files(repo_root: &Path, paths: &[String]) -> Result<IndexStats> {
    if paths.is_empty() {
        return index_repo(repo_root, 300, false);
    }

    let t0 = Instant::now();
    let mut store = GraphStore::open(repo_root)?;
    let existing = store.existing_file_hashes()?;

    let mut parsed_vec = Vec::new();
    let mut removed = 0usize;

    for raw in paths {
        let candidate = Path::new(raw);
        let abs = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            repo_root.join(candidate)
        };
        let rel = abs
            .strip_prefix(repo_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| raw.replace('\\', "/"));

        if !abs.exists() {
            if existing.contains_key(&rel) {
                let mut keep: HashSet<String> = existing.keys().cloned().collect();
                keep.remove(&rel);
                removed += store.remove_missing_files(&keep)?;
            }
            continue;
        }

        if let Some(pf) = parser::parse_file(repo_root, &abs, &rel)? {
            let changed = existing
                .get(&rel)
                .map(|(_, old_hash, _)| *old_hash != pf.hash)
                .unwrap_or(true);
            if changed {
                parsed_vec.push(pf);
            }
        }
    }

    let files_parsed = parsed_vec.len();
    if !parsed_vec.is_empty() {
        store.upsert_parsed_files(&parsed_vec)?;
    }

    let mut cochange_count = 0usize;
    if files_parsed > 0 || removed > 0 {
        let cochanges = git::extract_git_cochanges(repo_root, 300);
        cochange_count = cochanges.len();
        let edges = resolver::resolve_all_edges(repo_root, &store, &cochanges)?;
        store.replace_edges(&edges)?;
    }

    Ok(IndexStats {
        files_total: store.all_files()?.len(),
        files_parsed,
        files_removed: removed,
        symbols_total: store.all_symbols()?.len(),
        edges_total: store.all_edges()?.len(),
        cochange_pairs: cochange_count,
        elapsed_ms: t0.elapsed().as_millis(),
    })
}

fn ensure_synced(repo_root: &Path, auto_sync: bool) -> Result<GraphStore> {
    let db_path = store::resolve_db_path(repo_root);
    if !db_path.exists() {
        let _ = index_repo(repo_root, 400, false)?;
        return GraphStore::open(repo_root);
    }
    if auto_sync {
        let store = GraphStore::open(repo_root)?;
        // Fast path on git repos: if HEAD matches last indexed commit, only sync dirty files (~25ms vs full walk)
        if let (Some(cur_head), Some(stored_head)) = (
            git::git_head(repo_root),
            store.get_meta("git_head").ok().flatten(),
        ) {
            if cur_head == stored_head {
                if let Some(dirty) = git::dirty_supported_files(repo_root) {
                    if dirty.is_empty() {
                        return Ok(store);
                    }
                    drop(store);
                    let _ = sync_files(repo_root, &dirty)?;
                    return GraphStore::open(repo_root);
                }
            }
        }
        drop(store);
        let _ = index_repo(repo_root, 400, false)?;
    }
    GraphStore::open(repo_root)
}

pub fn run_query(
    repo_root: &Path,
    task: &str,
    budget_tokens: usize,
    depth: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let files = store.all_files()?;
    let symbols = store.all_symbols()?;
    let edges = store.all_edges()?;

    let graph = CodeGraph::build(files, symbols, edges);
    let q_tokens = graph::tokenize_query(task);
    let fts_hits = store.fts_search_symbols(&q_tokens, 160).unwrap_or_default();
    let (mut candidates, call_paths, has_exact) =
        graph.retrieve_query_candidates_with_fts(task, &fts_hits, depth, 40);
    let clf_used =
        reranker::rerank_query_candidates(repo_root, task, &mut candidates, has_exact, classifier);

    Ok(packer::pack_query_result(
        repo_root,
        &repo_display_name(repo_root),
        task,
        &clf_used,
        &candidates,
        &call_paths,
        budget_tokens,
        format,
    ))
}

pub fn run_impact(
    repo_root: &Path,
    symbol_query: &str,
    task_hint: Option<&str>,
    depth: usize,
    hub_cap: usize,
    budget_tokens: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_multi_impact(
        repo_root,
        &[symbol_query.to_string()],
        task_hint,
        depth,
        hub_cap,
        budget_tokens,
        classifier,
        format,
        auto_sync,
        false,
        ImpactDirection::Callers,
    )
}

pub fn run_multi_impact(
    repo_root: &Path,
    symbol_queries: &[String],
    task_hint: Option<&str>,
    depth: usize,
    hub_cap: usize,
    budget_tokens: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
    include_tests: bool,
    direction: ImpactDirection,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let files = store.all_files()?;
    let symbols = store.all_symbols()?;
    let edges = store.all_edges()?;
    let raw_calls = store.raw_calls()?;

    let graph = CodeGraph::build(files, symbols, edges).with_raw_calls(raw_calls);
    let test_paths = graph.test_file_paths();
    let per_budget = (budget_tokens / symbol_queries.len().max(1)).max(500);

    let mut chunks = Vec::new();
    let mut seen_target_ids: HashSet<i64> = HashSet::new();
    for q in symbol_queries {
        let mut report = graph.compute_impact(q, depth)?;
        if !seen_target_ids.insert(report.target.id) {
            continue;
        }
        let clf_used = if direction == ImpactDirection::Callees {
            "structural(callees)".to_string()
        } else {
            let mut clf_label = if let Some(t) = task_hint {
                let (name, triage) = reranker::triage_impact_callers(
                    repo_root,
                    t,
                    &report.target,
                    &mut report.hop1_callers,
                    report.prod_hop1_count,
                    hub_cap,
                    &test_paths,
                    classifier,
                );
                report.risk_triage = triage;
                name
            } else {
                "structural(auto-fit)".to_string()
            };

            if !report.unresolved_same_name.is_empty() {
                let verdicts = reranker::disambiguate_unresolved_calls(
                    repo_root,
                    &report.target,
                    &report.unresolved_same_name,
                    classifier,
                );
                if !verdicts.is_empty() {
                    if verdicts.iter().all(|v| !v.likely_match) {
                        report.coverage = "semantic-verified".to_string();
                    }
                    report.unresolved_verdicts = verdicts;
                    if !clf_label.starts_with("laya") && !clf_label.starts_with("clef") {
                        clf_label = "laya(disambig)".to_string();
                    }
                }
            }
            clf_label
        };

        apply_impact_caps(&mut report, hub_cap, hub_cap + 6);
        chunks.push(packer::pack_impact_result(
            repo_root,
            &report,
            &clf_used,
            per_budget,
            format,
            include_tests,
            direction,
        ));
    }

    if chunks.len() == 1 {
        Ok(chunks.into_iter().next().unwrap())
    } else if format == OutputFormat::Xml {
        Ok(format!(
            "<multi_impact_pack count=\"{}\" total_budget=\"{}\">\n{}</multi_impact_pack>\n",
            chunks.len(),
            budget_tokens,
            chunks.join("\n")
        ))
    } else {
        Ok(chunks.join("\n---\n\n"))
    }
}

fn match_file_ids_for_paths(files: &[model::FileRecord], paths: &[String]) -> Vec<i64> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for raw in paths {
        let norm = raw.trim().replace('\\', "/").to_ascii_lowercase();
        if norm.is_empty() {
            continue;
        }
        let matched = files
            .iter()
            .find(|f| f.path.to_ascii_lowercase() == norm)
            .or_else(|| {
                files
                    .iter()
                    .filter(|f| {
                        let fp = f.path.to_ascii_lowercase();
                        fp.ends_with(&norm) || fp.contains(&norm)
                    })
                    .min_by_key(|f| f.path.len())
            });
        if let Some(f) = matched {
            if seen.insert(f.id) {
                ids.push(f.id);
            }
        }
    }
    ids
}

/// Fast targeted freshness check for file-scoped commands (`slice` on file specs and `slice --outline`):
/// instead of spawning `git status --porcelain` across thousands of files (~90-130ms), verify ONLY
/// the requested files' on-disk `mtime` directly against SQLite (`<1ms`) and sync only changed/new files.
fn ensure_files_fresh(
    repo_root: &Path,
    raw_paths: &[String],
    auto_sync: bool,
) -> Result<(GraphStore, Vec<crate::model::FileRecord>, Vec<i64>)> {
    let db_path = store::resolve_db_path(repo_root);
    if !db_path.exists() {
        let _ = index_repo(repo_root, 400, false)?;
    }
    let store = GraphStore::open(repo_root)?;
    let files = store.all_files()?;
    let fids = match_file_ids_for_paths(&files, raw_paths);

    if !auto_sync {
        return Ok((store, files, fids));
    }

    let file_by_id: HashMap<i64, &crate::model::FileRecord> =
        files.iter().map(|f| (f.id, f)).collect();
    let mut dirty_paths: Vec<String> = Vec::new();
    for &fid in &fids {
        if let Some(f) = file_by_id.get(&fid) {
            let abs = repo_root.join(&f.path);
            let cur_mtime = file_mtime(&abs);
            if !abs.exists() || cur_mtime != f.mtime {
                dirty_paths.push(f.path.clone());
            }
        }
    }
    // Also catch newly created files that were not yet in the SQLite index
    for raw in raw_paths {
        let norm = raw.trim().replace('\\', "/").trim_start_matches("./").to_string();
        if !norm.is_empty()
            && !files.iter().any(|f| f.path == norm || f.path.ends_with(&format!("/{}", norm)))
            && repo_root.join(&norm).is_file()
        {
            dirty_paths.push(norm);
        }
    }

    if dirty_paths.is_empty() {
        return Ok((store, files, fids));
    }
    drop(store);
    let _ = sync_files(repo_root, &dirty_paths)?;
    let store = GraphStore::open(repo_root)?;
    let files = store.all_files()?;
    let fids = match_file_ids_for_paths(&files, raw_paths);
    Ok((store, files, fids))
}

pub fn run_slice(
    repo_root: &Path,
    specs: &[String],
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    // Fast path: when EVERY spec specifies a file path (`path:start-end`, `path:line`,
    // `path:Type::Method`, or bare `path/to/file.ext`), verify only those files' mtimes
    // (<1ms, zero `git` subprocess spawns) and load only their symbols!
    let mut file_paths = Vec::new();
    let mut all_file_specs = !specs.is_empty();
    for raw in specs {
        let s = raw.trim();
        let mut extracted_path: Option<&str> = None;
        // Scan for first single `:` (not `::`, skipping Windows drive letter `C:`)
        let bytes = s.as_bytes();
        for i in 0..bytes.len() {
            if bytes[i] == b':' {
                let prev_c = i > 0 && bytes[i - 1] == b':';
                let next_c = i + 1 < bytes.len() && bytes[i + 1] == b':';
                if prev_c || next_c || (i == 1 && bytes[0].is_ascii_alphabetic()) {
                    continue;
                }
                let left = &s[..i];
                let right = &s[i + 1..];
                if !right.is_empty() && (left.contains('/') || left.contains('\\') || left.contains('.')) {
                    extracted_path = Some(left);
                    break;
                }
            }
        }
        if extracted_path.is_none() && !s.contains(':') && (s.contains('/') || s.contains('\\')) {
            extracted_path = Some(s);
        }
        if let Some(p) = extracted_path {
            file_paths.push(p.to_string());
        } else {
            all_file_specs = false;
            break;
        }
    }

    let (files, symbols) = if all_file_specs {
        let (store, files, fids) = ensure_files_fresh(repo_root, &file_paths, auto_sync)?;
        let symbols = store.symbols_for_file_ids(&fids)?;
        (files, symbols)
    } else {
        let store = ensure_synced(repo_root, auto_sync)?;
        let files = store.all_files()?;
        let symbols = store.all_symbols()?;
        (files, symbols)
    };

    let graph = CodeGraph::build(files, symbols, Vec::new());
    let resolved = graph.resolve_slice_specs(specs);
    Ok(packer::pack_slices(repo_root, &resolved, budget_tokens, format))
}

pub fn run_outline(
    repo_root: &Path,
    specs: &[String],
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let (store, files, fids) = ensure_files_fresh(repo_root, specs, auto_sync)?;
    let symbols = store.symbols_for_file_ids(&fids)?;

    let graph = CodeGraph::build(files, symbols, Vec::new());
    let outlines = graph.resolve_file_outlines(specs);
    Ok(packer::pack_file_outlines(&outlines, budget_tokens, format))
}

pub fn run_map(
    repo_root: &Path,
    focus: Option<&str>,
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_map_with_options(
        repo_root,
        focus,
        budget_tokens,
        format,
        auto_sync,
        false,
        ClassifierBackend::Auto,
    )
}

pub fn run_map_with_options(
    repo_root: &Path,
    focus: Option<&str>,
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
    semantic: bool,
    classifier: ClassifierBackend,
) -> Result<String> {
    let mut store = ensure_synced(repo_root, auto_sync)?;
    let files = store.all_files()?;
    let symbols = store.all_symbols()?;
    let edges = store.all_edges()?;

    let graph = CodeGraph::build(files.clone(), symbols.clone(), edges);
    let pr = graph.file_pagerank(None, 0.85, 20);

    let (file_roles, role_source): (Option<HashMap<String, (String, f64)>>, Option<String>) =
        if semantic {
            let mut syms_by_file: HashMap<i64, Vec<&model::Symbol>> = HashMap::new();
            for s in &symbols {
                syms_by_file.entry(s.file_id).or_default().push(s);
            }
            let mut ranked: Vec<(&model::FileRecord, f64)> = files
                .iter()
                .filter(|f| {
                    if let Some(pref) = focus {
                        let p = pref.trim().replace('\\', "/").to_ascii_lowercase();
                        if !p.is_empty() {
                            return f.path.to_ascii_lowercase().contains(&p);
                        }
                    }
                    true
                })
                .map(|f| {
                    let mut r = pr.get(&f.id).copied().unwrap_or(0.0);
                    if f.is_test {
                        r *= 0.4;
                    }
                    (f, r)
                })
                .collect();
            ranked.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.path.cmp(&b.0.path))
            });
            let top_files: Vec<&model::FileRecord> =
                ranked.into_iter().take(12).map(|(f, _)| f).collect();

            let cached = store.get_file_roles().unwrap_or_default();
            let (clf_name, newly) =
                reranker::classify_file_roles(&top_files, &syms_by_file, &cached, classifier, 12);
            if !newly.is_empty() {
                let _ = store.upsert_file_roles(&newly);
            }
            let mut merged: HashMap<String, (String, f64)> = HashMap::new();
            for f in &top_files {
                if let Some((h, role, conf)) = cached.get(&f.path) {
                    if h == &f.hash {
                        merged.insert(f.path.clone(), (role.clone(), *conf));
                    }
                }
            }
            for (path, _, role, conf) in newly {
                merged.insert(path, (role, conf));
            }
            let src = if let Some(n) = clf_name {
                Some(n.to_string())
            } else if !merged.is_empty() {
                Some("laya(cached)".to_string())
            } else {
                None
            };
            (if merged.is_empty() { None } else { Some(merged) }, src)
        } else {
            (None, None)
        };

    Ok(packer::pack_repo_map(
        &repo_display_name(repo_root),
        &files,
        &symbols,
        &pr,
        focus,
        budget_tokens,
        format,
        file_roles.as_ref(),
        role_source.as_deref(),
    ))
}

/// Lightweight foreground file watcher that incrementally syncs modified files on a polling interval.
/// Pass `max_ticks = Some(n)` for bounded/test runs, or `None` to watch until Ctrl+C.
pub fn run_watch(repo_root: &Path, interval_ms: u64, max_ticks: Option<usize>) -> Result<usize> {
    let _ = ensure_synced(repo_root, false)?;
    let poll = std::time::Duration::from_millis(interval_ms.max(250));
    let mut ticks = 0usize;
    let mut total_synced = 0usize;

    loop {
        if let Some(limit) = max_ticks {
            if ticks >= limit {
                break;
            }
        }
        ticks += 1;

        let store = GraphStore::open(repo_root)?;
        let existing = store.existing_file_hashes()?;
        let cur_head = git::git_head(repo_root);
        let stored_head = store.get_meta("git_head").ok().flatten();
        drop(store);

        let head_changed = cur_head.is_some() && cur_head != stored_head;
        if head_changed {
            let stats = index_repo(repo_root, 400, false)?;
            if stats.files_parsed > 0 || stats.files_removed > 0 {
                total_synced += stats.files_parsed + stats.files_removed;
                eprintln!(
                    "[ripgraph watch] HEAD changed -> synced {} parsed, {} removed in {} ms",
                    stats.files_parsed, stats.files_removed, stats.elapsed_ms
                );
            }
        } else {
            let repo_files = git::list_repo_files(repo_root)?;
            let mut changed_paths: Vec<String> = Vec::new();
            let mut seen_rel: HashSet<String> = HashSet::new();
            for (abs, rel) in &repo_files {
                seen_rel.insert(rel.clone());
                let cur_m = file_mtime(abs);
                match existing.get(rel) {
                    None => changed_paths.push(rel.clone()),
                    Some((_, _, old_m)) if cur_m != *old_m => changed_paths.push(rel.clone()),
                    _ => {}
                }
            }
            for old_rel in existing.keys() {
                if !seen_rel.contains(old_rel) {
                    changed_paths.push(old_rel.clone());
                }
            }
            if !changed_paths.is_empty() {
                let stats = sync_files(repo_root, &changed_paths)?;
                if stats.files_parsed > 0 || stats.files_removed > 0 {
                    total_synced += stats.files_parsed + stats.files_removed;
                    eprintln!(
                        "[ripgraph watch] synced {} parsed, {} removed in {} ms",
                        stats.files_parsed, stats.files_removed, stats.elapsed_ms
                    );
                }
            }
        }

        if max_ticks.map(|l| ticks >= l).unwrap_or(false) {
            break;
        }
        std::thread::sleep(poll);
    }
    Ok(total_synced)
}

pub fn collect_stats_json(repo_root: &Path) -> Result<serde_json::Value> {
    let store = ensure_synced(repo_root, false)?;
    let files = store.all_files()?;
    let symbols = store.all_symbols()?;
    let edges = store.all_edges()?;

    let mut langs: HashMap<&'static str, usize> = HashMap::new();
    for f in &files {
        *langs.entry(f.language.as_str()).or_insert(0) += 1;
    }

    let mut edge_kinds: HashMap<&'static str, usize> = HashMap::new();
    for e in &edges {
        *edge_kinds.entry(e.kind.as_str()).or_insert(0) += 1;
    }

    let db_bytes = fs::metadata(&store.db_path).map(|m| m.len()).unwrap_or(0);

    let laya_up = reranker::detect_classifier(ClassifierBackend::Laya).is_some();
    let clef_up = reranker::detect_classifier(ClassifierBackend::Clef).is_some();

    let _ = EdgeKind::Calls;
    Ok(serde_json::json!({
        "repo": repo_root.display().to_string(),
        "db_path": store.db_path.display().to_string(),
        "db_bytes": db_bytes,
        "files": files.len(),
        "symbols": symbols.len(),
        "edges": edges.len(),
        "languages": langs,
        "edge_kinds": edge_kinds,
        "classifiers": {
            "laya_url": laya::effective_laya_url(),
            "laya_8081": laya_up,
            "clef_flash_8082": clef_up,
        }
    }))
}
