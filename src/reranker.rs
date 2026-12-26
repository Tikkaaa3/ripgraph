use crate::model::{
    FileRecord, ImpactCaller, RankedSymbol, RiskLevel, RiskTriageItem, Symbol, UnresolvedVerdict,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassifierBackend {
    Auto,
    Laya,
    Clef,
    None,
}

impl ClassifierBackend {
    pub fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "laya" => ClassifierBackend::Laya,
            "clef" | "clef-flash" => ClassifierBackend::Clef,
            "none" | "off" | "structural" => ClassifierBackend::None,
            _ => ClassifierBackend::Auto,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveClassifier {
    pub name: &'static str,
    pub model_id: &'static str,
    pub base_url: String,
}

fn laya_url() -> String {
    crate::laya::effective_laya_url()
}

fn clef_url() -> String {
    env::var("RIPGRAPH_CLEF_URL").unwrap_or_else(|_| "http://127.0.0.1:8082".to_string())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ProbeEntry {
    url: String,
    ok: bool,
    checked_at: u64,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct ProbeCache {
    laya: Option<ProbeEntry>,
    clef: Option<ProbeEntry>,
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn probe_cache_path() -> std::path::PathBuf {
    crate::laya::ripgraph_home_dir().join("classifier_probe.json")
}

fn load_probe_cache() -> ProbeCache {
    fs::read_to_string(probe_cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_probe_cache(cache: &ProbeCache) {
    let path = probe_cache_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string(cache) {
        let _ = fs::write(path, json);
    }
}

fn cached_probe_result(entry: Option<&ProbeEntry>, url: &str, now: u64) -> Option<bool> {
    let e = entry?;
    if e.url != url {
        return None;
    }
    let ttl = if e.ok { 600 } else { 60 };
    if now.saturating_sub(e.checked_at) <= ttl {
        Some(e.ok)
    } else {
        None
    }
}

fn is_healthy(base_url: &str) -> bool {
    #[cfg(windows)]
    if crate::loopback::closed(base_url) {
        return false;
    }
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(200))
        .timeout_read(Duration::from_millis(350))
        .build();
    match agent.get(&url).call() {
        Ok(resp) => resp.status() == 200,
        Err(_) => false,
    }
}

// Probe missing entries concurrently, then save both results together. Two
// independent detect_classifier calls could overwrite each other's cache.
pub(crate) fn classifier_status() -> (bool, bool) {
    let (laya, clef) = (laya_url(), clef_url());
    let now = now_unix_secs();
    let mut cache = load_probe_cache();
    let l = cached_probe_result(cache.laya.as_ref(), &laya, now);
    let c = cached_probe_result(cache.clef.as_ref(), &clef, now);
    probe_both(l, c, laya, clef, now, &mut cache)
}

fn probe_both(
    l: Option<bool>, c: Option<bool>, laya: String, clef: String, now: u64, cache: &mut ProbeCache,
) -> (bool, bool) {
    let (l_ok, c_ok) = match (l, c) {
        (Some(a), Some(b)) => return (a, b),
        (Some(a), None) => (a, is_healthy(&clef)),
        (None, Some(b)) => (is_healthy(&laya), b),
        (None, None) => thread::scope(|scope| {
            let other = scope.spawn(|| is_healthy(&laya));
            let b = is_healthy(&clef);
            (other.join().unwrap_or(false), b)
        }),
    };
    if l.is_none() {
        cache.laya = Some(ProbeEntry { url: laya, ok: l_ok, checked_at: now });
    }
    if c.is_none() {
        cache.clef = Some(ProbeEntry { url: clef, ok: c_ok, checked_at: now });
    }
    save_probe_cache(cache);
    (l_ok, c_ok)
}

pub fn detect_classifier(preferred: ClassifierBackend) -> Option<ActiveClassifier> {
    match preferred {
        ClassifierBackend::None => None,
        ClassifierBackend::Laya => {
            let url = laya_url();
            let now = now_unix_secs();
            let mut cache = load_probe_cache();
            let ok = match cached_probe_result(cache.laya.as_ref(), &url, now) {
                Some(v) => v,
                None => {
                    let v = is_healthy(&url);
                    cache.laya = Some(ProbeEntry {
                        url: url.clone(),
                        ok: v,
                        checked_at: now,
                    });
                    save_probe_cache(&cache);
                    v
                }
            };
            if ok {
                Some(ActiveClassifier {
                    name: "laya",
                    model_id: "laya",
                    base_url: url,
                })
            } else {
                None
            }
        }
        ClassifierBackend::Clef => {
            let url = clef_url();
            let now = now_unix_secs();
            let mut cache = load_probe_cache();
            let ok = match cached_probe_result(cache.clef.as_ref(), &url, now) {
                Some(v) => v,
                None => {
                    let v = is_healthy(&url);
                    cache.clef = Some(ProbeEntry {
                        url: url.clone(),
                        ok: v,
                        checked_at: now,
                    });
                    save_probe_cache(&cache);
                    v
                }
            };
            if ok {
                Some(ActiveClassifier {
                    name: "clef-flash",
                    model_id: "clef-flash",
                    base_url: url,
                })
            } else {
                None
            }
        }
        ClassifierBackend::Auto => {
            let laya = laya_url();
            let clef = clef_url();
            let now = now_unix_secs();
            let mut cache = load_probe_cache();
            let laya_cached = cached_probe_result(cache.laya.as_ref(), &laya, now);
            let clef_cached = cached_probe_result(cache.clef.as_ref(), &clef, now);

            if laya_cached == Some(true) {
                return Some(ActiveClassifier {
                    name: "laya",
                    model_id: "laya",
                    base_url: laya,
                });
            }

            let (laya_ok, clef_ok) = probe_both(laya_cached, clef_cached, laya.clone(), clef.clone(), now, &mut cache);

            if laya_ok {
                return Some(ActiveClassifier {
                    name: "laya",
                    model_id: "laya",
                    base_url: laya,
                });
            }
            if clef_ok {
                return Some(ActiveClassifier {
                    name: "clef-flash",
                    model_id: "clef-flash",
                    base_url: clef,
                });
            }
            None
        }
    }
}

fn extract_choice_answer(root: &Value, key: &str) -> Option<(String, HashMap<String, f64>)> {
    let obj = root
        .get("answers")
        .or_else(|| root.get("results"))
        .or_else(|| root.get("questions"))
        .unwrap_or(root);
    let entry = obj.get(key)?;

    let mut probs = HashMap::new();
    if let Some(p_obj) = entry.get("probabilities").and_then(|v| v.as_object()) {
        for (k, v) in p_obj {
            if let Some(p) = v.as_f64() {
                probs.insert(k.clone(), p.clamp(0.0, 1.0));
            }
        }
    }

    if let Some(ch) = entry.get("choice").and_then(|v| v.as_str()) {
        return Some((ch.to_string(), probs));
    }

    // Graceful fallback if a server/mock responds with a `noul` scalar
    if let Some(p) = entry
        .get("noul")
        .or_else(|| entry.get("probability"))
        .or_else(|| entry.get("score"))
        .and_then(|v| v.as_f64())
    {
        let p = p.clamp(0.0, 1.0);
        probs.insert("positive".to_string(), p);
        let label = if p >= 0.5 { "positive" } else { "negative" };
        return Some((label.to_string(), probs));
    }

    None
}

/// Call `/v1/systemone` with a focused `choice` question (Laya's highest-precision typed decision mode).
/// Includes one gentle retry if single-slot `-np 1` llama-server is momentarily busy.
fn call_systemone_choice(
    clf: &ActiveClassifier,
    state_text: &str,
    key: &str,
    instructions: &str,
    criteria: &[(&str, &str)],
) -> Option<(String, HashMap<String, f64>)> {
    if criteria.is_empty() {
        return None;
    }
    let url = format!("{}/v1/systemone", clf.base_url.trim_end_matches('/'));
    let mut crit_map = serde_json::Map::new();
    for (k, desc) in criteria {
        crit_map.insert((*k).to_string(), Value::String((*desc).to_string()));
    }
    let mut q_map = serde_json::Map::new();
    q_map.insert(
        key.to_string(),
        json!({
            "type": "choice",
            "instructions": instructions,
            "criteria": Value::Object(crit_map),
        }),
    );

    let payload = json!({
        "model": clf.model_id,
        "state": state_text,
        "questions": Value::Object(q_map),
    });

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(500))
        .timeout_read(Duration::from_secs(15))
        .build();

    for attempt in 0..2 {
        match agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_json(payload.clone())
        {
            Ok(resp) => {
                if let Ok(body) = resp.into_json::<Value>() {
                    if let Some(ans) = extract_choice_answer(&body, key) {
                        return Some(ans);
                    }
                }
            }
            Err(_) if attempt == 0 => {
                thread::sleep(Duration::from_millis(250));
            }
            Err(_) => return None,
        }
    }
    None
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

/// Read a small surrounding line window (`center_line - radius ..= center_line + radius`, 1-based)
/// from disk for focused Laya snippet inspection. Returns empty string cleanly if file is absent.
fn read_line_window(
    repo_root: &Path,
    rel_path: &str,
    center_line: usize,
    radius: usize,
    max_chars: usize,
) -> String {
    let abs = repo_root.join(rel_path);
    let Ok(content) = fs::read_to_string(&abs) else {
        return String::new();
    };
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let idx = center_line.saturating_sub(1).min(lines.len() - 1);
    let start = idx.saturating_sub(radius);
    let end = (idx + radius).min(lines.len() - 1);
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate().take(end + 1).skip(start) {
        out.push_str(&format!("L{}: {}\n", i + 1, line.trim_end()));
    }
    truncate_chars(out.trim_end(), max_chars)
}

fn extract_code_identifiers(task: &str) -> Vec<String> {
    task.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| {
            t.len() >= 5
                && (t.contains('_')
                    || (t.chars().any(|c| c.is_ascii_uppercase())
                        && t.chars().any(|c| c.is_ascii_lowercase())))
        })
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

/// Adaptive System-1 query reranker with **Zero-Identifier Intent Search**:
/// - Exact-symbol or CamelCase/`snake_case` identifier queries stay on the `<25ms` structural fast path.
/// - Pure natural-language conceptual intent queries (zero exact hit, zero code identifiers, >= 3 words)
///   automatically engage Laya over up to 8 diverse production candidates (with doc/body snippets)
///   using focused `choice` classification + relative normalization (`classifier="laya(intent)"`).
/// - Explicit `--classifier laya|clef` always engages the chosen backend.
pub fn rerank_query_candidates(
    repo_root: &Path,
    task: &str,
    candidates: &mut Vec<RankedSymbol>,
    has_exact_symbol_hit: bool,
    preferred: ClassifierBackend,
) -> String {
    if candidates.is_empty() {
        return "structural".to_string();
    }
    let task_lower = task.to_ascii_lowercase();
    let mentions_test = task.split_whitespace().any(|w| {
        let wl = w
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '.' && c != '/')
            .to_ascii_lowercase();
        matches!(
            wl.as_str(),
            "tests" | "e2e" | "specs" | "test_suite" | "testsuite"
        ) || wl.starts_with("tests/")
            || wl.starts_with("testing/")
            || wl.contains(".test.")
            || wl.contains("_test.")
    }) || task_lower.contains("unit test")
        || task_lower.contains("integration test")
        || task_lower.contains("test suite")
        || task_lower.contains("test file")
        || task_lower.contains("spec file");
    let ident_tokens = extract_code_identifiers(task);
    let word_count = task
        .split_whitespace()
        .filter(|w| w.len() >= 2)
        .count();
    let is_conceptual_intent = !has_exact_symbol_hit && ident_tokens.is_empty() && word_count >= 3;

    if preferred == ClassifierBackend::Auto {
        if has_exact_symbol_hit || candidates.len() < 4 {
            return "structural(auto-exact)".to_string();
        }

        let prod_top: Vec<&RankedSymbol> = candidates
            .iter()
            .filter(|c| mentions_test || !c.symbol.is_test)
            .take(8)
            .collect();
        if prod_top.len() < 4 {
            return "structural(auto-confident)".to_string();
        }

        let top1 = prod_top[0].structural_score;
        let top3 = prod_top[2].structural_score;
        let top5 = prod_top.get(4).map(|c| c.structural_score).unwrap_or(0.0);

        let top5_files: HashSet<i64> =
            prod_top.iter().take(5).map(|c| c.symbol.file_id).collect();
        let high_coherence = top5_files.len() <= 2;

        if is_conceptual_intent {
            // For pure zero-identifier natural-language intent queries, only skip Laya when
            // BM25+PPR has an overwhelmingly dominant top-1 hit OR already tightly converged
            // on <= 2 files with strong top-1 score. Otherwise engage Laya to rank scattered files!
            let overwhelming =
                (top1 >= 0.88 && (top1 - top3) >= 0.28) || (high_coherence && top1 >= 0.85);
            if overwhelming {
                return "structural(auto-confident)".to_string();
            }
        } else {
            let clear_gap = (top1 - top5) >= 0.22 || (top1 - top3) >= 0.22;
            let has_strong_ident_hit = !ident_tokens.is_empty()
                && prod_top.iter().take(3).any(|c| {
                    let nl = c.symbol.name.to_ascii_lowercase();
                    let ql = c.symbol.qualified_name.to_ascii_lowercase();
                    ident_tokens
                        .iter()
                        .any(|tok| nl == *tok || ql.ends_with(tok))
                });
            if clear_gap || high_coherence || has_strong_ident_hit {
                return "structural(auto-confident)".to_string();
            }
        }
    }

    let Some(clf) = detect_classifier(preferred) else {
        return "structural".to_string();
    };

    // Diversify candidate pool (<= 2 symbols per file, up to 6 callable/type production symbols)
    // Skip bare constants/variables/headings when enough real functions/methods/types exist so
    // noise constants (e.g. `ExitCodeFailedStartup`) never crowd out real implementation functions.
    let callable_count = candidates
        .iter()
        .filter(|c| {
            (mentions_test || !c.symbol.is_test)
                && !matches!(
                    c.symbol.kind,
                    crate::model::SymbolKind::Constant
                        | crate::model::SymbolKind::Heading
                        | crate::model::SymbolKind::Field
                        | crate::model::SymbolKind::Property
                        | crate::model::SymbolKind::Variable
                )
        })
        .count();
    let skip_trivial_kinds = callable_count >= 4;

    let mut chosen_indices: Vec<usize> = Vec::new();
    let mut per_file: HashMap<i64, usize> = HashMap::new();
    for (i, c) in candidates.iter().enumerate() {
        if !mentions_test && c.symbol.is_test {
            continue;
        }
        if skip_trivial_kinds
            && matches!(
                c.symbol.kind,
                crate::model::SymbolKind::Constant
                    | crate::model::SymbolKind::Heading
                    | crate::model::SymbolKind::Field
                    | crate::model::SymbolKind::Property
                    | crate::model::SymbolKind::Variable
            )
        {
            continue;
        }
        let cnt = per_file.entry(c.symbol.file_id).or_insert(0);
        if *cnt >= 2 {
            continue;
        }
        *cnt += 1;
        chosen_indices.push(i);
        if chosen_indices.len() >= 6 {
            break;
        }
    }
    if chosen_indices.is_empty() {
        return "structural".to_string();
    }

    let mut raw_probs: Vec<(usize, f64)> = Vec::new();
    let criteria = [
        (
            "relevant",
            "This symbol directly implements, configures, or controls the exact mechanism described in the question.",
        ),
        (
            "irrelevant",
            "This symbol belongs to an unrelated subsystem, generic helper, or different feature.",
        ),
    ];

    let q_needles: Vec<String> = task_lower
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|w| w.len() >= 4)
        .map(|w| w.to_string())
        .collect();

    for &idx in &chosen_indices {
        let c = &candidates[idx];
        // Center Laya's code window on the best query-matching line inside the symbol's body
        // rather than blindly showing only the first 8 lines of a long method.
        let mut center_line = c.symbol.start_line + 3;
        if !q_needles.is_empty() && c.symbol.end_line > c.symbol.start_line + 6 {
            if let Ok(src) = fs::read_to_string(repo_root.join(&c.symbol.file_path)) {
                let mut best_hits = 0usize;
                for (i0, ln) in src
                    .lines()
                    .enumerate()
                    .skip(c.symbol.start_line.saturating_sub(1))
                    .take(
                        c.symbol
                            .end_line
                            .saturating_sub(c.symbol.start_line)
                            .min(180)
                            + 1,
                    )
                {
                    let ll = ln.to_ascii_lowercase();
                    let hits = q_needles.iter().filter(|n| ll.contains(n.as_str())).count();
                    if hits > best_hits {
                        best_hits = hits;
                        center_line = i0 + 1;
                    }
                }
            }
        }
        let win = read_line_window(repo_root, &c.symbol.file_path, center_line, 4, 340);
        let body_or_doc = if !c.symbol.doc.is_empty() && !win.is_empty() {
            format!(
                "Doc: {}\nSnippet:\n{}",
                truncate_chars(&c.symbol.doc, 120),
                truncate_chars(&win, 220)
            )
        } else if !c.symbol.doc.is_empty() {
            format!("Doc: {}", truncate_chars(&c.symbol.doc, 180))
        } else if !win.is_empty() {
            format!("Snippet:\n{}", win)
        } else {
            String::new()
        };
        let state = format!(
            "Question: {}\nSymbol: {} ({}:L{})\nSignature: {}\n{}",
            truncate_chars(task, 180),
            c.symbol.qualified_name,
            c.symbol.file_path,
            c.symbol.start_line,
            truncate_chars(&c.symbol.signature, 100),
            body_or_doc
        );
        if let Some((_, probs)) = call_systemone_choice(
            &clf,
            &state,
            "rel",
            "Does this code symbol directly answer the developer question?",
            &criteria,
        ) {
            let p = probs
                .get("relevant")
                .or_else(|| probs.get("positive"))
                .copied()
                .unwrap_or(0.5);
            raw_probs.push((idx, p));
        }
    }

    if raw_probs.is_empty() {
        return "structural".to_string();
    }

    // Relative min-max calibration across the candidate pool prevents high encoder priors
    // from compressing scores into a narrow band while preserving true semantic gaps.
    let min_p = raw_probs
        .iter()
        .map(|(_, p)| *p)
        .fold(f64::INFINITY, f64::min);
    let max_p = raw_probs
        .iter()
        .map(|(_, p)| *p)
        .fold(f64::NEG_INFINITY, f64::max);
    let spread = max_p - min_p;

    // Adaptive Laya weight driven by Laya's own conviction (`spread`):
    // - When Laya sees a decisive semantic gap (`spread >= 0.25`) on a zero-identifier conceptual
    //   query, trust it (`0.48`) so true intent hits (e.g. `dedup_guard`) rise to the top.
    // - When Laya's probability spread is narrow/uncertain (`< 0.25`), keep weight conservative
    //   (`0.20`) so small encoder jitter never flips a strong whole-file BM25 winner.
    let laya_weight = if is_conceptual_intent && spread >= 0.25 {
        0.48
    } else if is_conceptual_intent && spread >= 0.14 {
        0.30
    } else {
        0.18
    };
    let struct_weight = 1.0 - laya_weight;

    for (idx, p) in raw_probs {
        let norm_p = if spread >= 0.08 {
            let rel_scaled = ((p - min_p) / spread.max(0.25)).clamp(0.0, 1.0);
            (0.65 * rel_scaled + 0.35 * p).clamp(0.0, 1.0)
        } else {
            p
        };
        let structural = candidates[idx].structural_score;
        candidates[idx].relevance = (laya_weight * norm_p + struct_weight * structural).clamp(0.0, 1.0);
    }

    candidates.sort_by(|a, b| {
        b.relevance
            .partial_cmp(&a.relevance)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.structural_score
                    .partial_cmp(&a.structural_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
            .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
            .then_with(|| a.symbol.qualified_name.cmp(&b.symbol.qualified_name))
    });

    if is_conceptual_intent {
        format!("{}(intent)", clf.name)
    } else {
        clf.name.to_string()
    }
}

/// Semantic Risk Triage for `ripgraph impact <symbol> --task "<planned change>"`:
/// - When `--task` is provided AND Laya is running (`Auto` or explicit backend) with >= 2 production
///   callers, inspects a 5-line surrounding code window at up to 8 diverse production callers using
///   Laya `choice` (`will_break` vs `safe`) + AST cues (`exported` public API, error handling).
/// - Groups callers into `[HIGH]` / `[MEDIUM]` / `[SAFE]`, re-orders `<hop1_callers>` so HIGH RISK
///   callers always appear first, and emits structured `Vec<RiskTriageItem>`.
/// - Zero overhead (`0ms`) when `--task` is omitted, Laya is offline, or `--classifier none`.
pub fn triage_impact_callers(
    repo_root: &Path,
    task: &str,
    target: &Symbol,
    callers: &mut Vec<ImpactCaller>,
    _prod_hop1_count: usize,
    _hub_cap: usize,
    test_paths: &HashSet<String>,
    preferred: ClassifierBackend,
) -> (String, Vec<RiskTriageItem>) {
    if callers.len() <= 1 || task.trim().is_empty() {
        return ("structural".to_string(), Vec::new());
    }

    // Partition production vs test callers
    let mut prod: Vec<ImpactCaller> = Vec::new();
    let mut tests: Vec<ImpactCaller> = Vec::new();
    for c in callers.drain(..) {
        let is_test = test_paths.contains(&c.file_path)
            || c.symbol.as_ref().map(|s| s.is_test).unwrap_or(false);
        if is_test {
            tests.push(c);
        } else {
            prod.push(c);
        }
    }

    if prod.len() <= 1 {
        callers.extend(prod);
        callers.extend(tests);
        return ("structural(auto-fit)".to_string(), Vec::new());
    }

    // Lexical pre-ranking against `--task` tokens so on huge hubs (50+ callers) we triage the most
    // task-relevant diverse production callers first.
    let task_tokens: Vec<String> = task
        .to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() >= 3)
        .filter(|w| {
            !matches!(
                *w,
                "the" | "and" | "for" | "with" | "from" | "that" | "this" | "into" | "across"
                    | "add" | "change" | "modify" | "check" | "checks" | "per" | "all"
            )
        })
        .map(|s| s.to_string())
        .collect();

    if !task_tokens.is_empty() {
        for c in &mut prod {
            let path_l = c.file_path.to_ascii_lowercase();
            let sym_l = c
                .symbol
                .as_ref()
                .map(|s| format!("{} {}", s.qualified_name, s.signature).to_ascii_lowercase())
                .unwrap_or_default();
            let mut lex_hits = 0.0f64;
            for tok in &task_tokens {
                if path_l.contains(tok.as_str()) {
                    lex_hits += 1.5;
                } else if sym_l.contains(tok.as_str()) {
                    lex_hits += 1.0;
                }
            }
            if task_tokens.iter().any(|t| t == "orm")
                && (path_l.contains("/models/") || path_l.contains("query"))
            {
                lex_hits += 1.5;
            }
            if task_tokens.iter().any(|t| t == "request" || t == "http")
                && (path_l.contains("handler") || path_l.contains("router"))
            {
                lex_hits += 1.2;
            }
            if lex_hits > 0.0 {
                c.relevance = (c.edge_weight + (lex_hits * 0.12).min(0.60)).min(1.60);
            }
        }
        prod.sort_by(|a, b| {
            b.relevance
                .partial_cmp(&a.relevance)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.edge_weight
                        .partial_cmp(&a.edge_weight)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });
    }

    let Some(clf) = detect_classifier(preferred) else {
        for c in &mut prod {
            c.relevance = c.relevance.clamp(0.0, 1.0);
        }
        callers.extend(prod);
        callers.extend(tests);
        return ("structural".to_string(), Vec::new());
    };

    // Pick up to 6 diverse production CALL sites (<= 2 per file), skipping passive `Imports`
    // statements whenever real call sites exist so every triage slot inspects an actual caller!
    let has_real_calls = prod
        .iter()
        .any(|c| c.edge_kind != crate::model::EdgeKind::Imports);
    let mut chosen_indices: Vec<usize> = Vec::new();
    let mut per_file_pick: HashMap<&str, usize> = HashMap::new();
    for (idx, c) in prod.iter().enumerate() {
        if chosen_indices.len() >= 6 {
            break;
        }
        if has_real_calls && c.edge_kind == crate::model::EdgeKind::Imports {
            continue;
        }
        let cnt = per_file_pick.entry(c.file_path.as_str()).or_insert(0);
        if *cnt >= 2 {
            continue;
        }
        *cnt += 1;
        chosen_indices.push(idx);
    }

    let criteria = [
        (
            "will_break",
            "Yes, this caller directly invokes or depends on the changed signature/behavior and will fail to compile, break at runtime, or require updating.",
        ),
        (
            "safe",
            "No, this caller does not rely on the changed aspect, only forwards/imports passively, or already handles the new behavior safely.",
        ),
    ];
    let instructions = format!(
        "Given the planned change to {}, does this caller code break or require updating?",
        target.qualified_name
    );

    let mut triage_items: Vec<RiskTriageItem> = Vec::new();
    let mut any_scored = false;

    for &idx in &chosen_indices {
        let c = &prod[idx];
        let caller_qname = c
            .symbol
            .as_ref()
            .map(|s| s.qualified_name.clone())
            .unwrap_or_else(|| "<module>".to_string());
        let is_public = c.symbol.as_ref().map(|s| s.exported).unwrap_or(false);
        let snippet = read_line_window(repo_root, &c.file_path, c.line, 2, 260);
        let state = format!(
            "Planned change to {} ({}:L{}): {}\nTarget signature: {}\nCaller: {} ({}:L{}, {})\nCaller code:\n{}",
            target.qualified_name,
            target.file_path,
            target.start_line,
            truncate_chars(task, 200),
            truncate_chars(&target.signature, 100),
            caller_qname,
            c.file_path,
            c.line,
            if is_public { "public API" } else { "internal" },
            if snippet.is_empty() {
                format!("(edge: {})", c.edge_kind.as_str())
            } else {
                snippet.clone()
            }
        );

        if let Some((_, probs)) =
            call_systemone_choice(&clf, &state, "risk", &instructions, &criteria)
        {
            any_scored = true;
            let raw_p = probs
                .get("will_break")
                .or_else(|| probs.get("positive"))
                .copied()
                .unwrap_or(0.5);
            let mut score = raw_p;
            if is_public && raw_p >= 0.55 {
                score = (score + 0.04).min(0.99);
            }
            let level = if score >= 0.72 {
                RiskLevel::High
            } else if score >= 0.48 {
                RiskLevel::Medium
            } else {
                RiskLevel::Safe
            };

            let snip_lower = snippet.to_ascii_lowercase();
            let has_err_guard = snip_lower.contains("try_")
                || snip_lower.contains("catch")
                || snip_lower.contains("if err")
                || snip_lower.contains("unwrap_or")
                || snip_lower.contains("ok_or");

            let reason = match level {
                RiskLevel::High if is_public => "direct call in public API".to_string(),
                RiskLevel::High => "direct breaking dependency".to_string(),
                RiskLevel::Medium if has_err_guard => "partial guard; verify contract".to_string(),
                RiskLevel::Medium => "review callsite behavior".to_string(),
                RiskLevel::Safe if has_err_guard => "guarded/fallback callsite".to_string(),
                RiskLevel::Safe => "low coupling to planned change".to_string(),
            };

            let file_path = c.file_path.clone();
            let line = c.line;
            let base_rel = prod[idx].relevance.min(1.0);
            prod[idx].relevance = (0.72 * score + 0.28 * base_rel).clamp(0.0, 1.0);

            triage_items.push(RiskTriageItem {
                file_path,
                caller_qname,
                line,
                level,
                score,
                reason,
            });
        }
    }

    for c in &mut prod {
        c.relevance = c.relevance.clamp(0.0, 1.0);
    }

    let used_name = if any_scored {
        prod.sort_by(|a, b| {
            b.relevance
                .partial_cmp(&a.relevance)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.edge_weight
                        .partial_cmp(&a.edge_weight)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });
        triage_items.sort_by(|a, b| {
            a.level
                .cmp(&b.level)
                .then_with(|| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });
        format!("{}(risk-triage)", clf.name)
    } else {
        "structural".to_string()
    };

    callers.extend(prod);
    callers.extend(tests);
    (used_name, triage_items)
}

/// Disambiguate dynamically-typed or untyped `<unresolved_same_name>` callsites using Laya.
/// Inspects up to 8 unresolved callsites (5-line window each) and returns per-site verdicts
/// (`likely_match` vs `unlikely`) without hiding any callsite.
pub fn disambiguate_unresolved_calls(
    repo_root: &Path,
    target: &Symbol,
    unresolved: &[(String, Vec<usize>)],
    preferred: ClassifierBackend,
) -> Vec<UnresolvedVerdict> {
    if unresolved.is_empty() {
        return Vec::new();
    }
    let total_sites: usize = unresolved.iter().map(|(_, ls)| ls.len()).sum();
    if total_sites == 0 || total_sites > 8 {
        return Vec::new();
    }
    let Some(clf) = detect_classifier(preferred) else {
        return Vec::new();
    };

    let criteria = [
        (
            "same_target",
            "This callsite invokes the target symbol (same subsystem, receiver domain, or compatible arguments).",
        ),
        (
            "unrelated_method",
            "This callsite calls a different same-named method in an unrelated subsystem or type.",
        ),
    ];
    let instructions = format!(
        "Does this unresolved callsite invoke {} from {} or a different unrelated method?",
        target.qualified_name, target.file_path
    );

    let mut raw: Vec<(String, usize, f64)> = Vec::new();
    for (path, lines) in unresolved {
        for &line in lines {
            let snippet = read_line_window(repo_root, path, line, 2, 240);
            let state = format!(
                "Target symbol: {} ({}:L{})\nTarget signature: {}\nTarget doc: {}\nUnresolved callsite ({}:L{}):\n{}",
                target.qualified_name,
                target.file_path,
                target.start_line,
                truncate_chars(&target.signature, 100),
                truncate_chars(&target.doc, 100),
                path,
                line,
                snippet
            );
            if let Some((_, probs)) =
                call_systemone_choice(&clf, &state, "match", &instructions, &criteria)
            {
                let p = probs
                    .get("same_target")
                    .or_else(|| probs.get("positive"))
                    .copied()
                    .unwrap_or(0.5);
                raw.push((path.clone(), line, p));
            }
        }
    }

    if raw.is_empty() {
        return Vec::new();
    }

    let max_p = raw.iter().map(|(_, _, p)| *p).fold(0.0f64, f64::max);
    let min_p = raw.iter().map(|(_, _, p)| *p).fold(1.0f64, f64::min);
    let has_contrast = raw.len() > 1 && (max_p - min_p) >= 0.08;

    raw.into_iter()
        .map(|(file_path, line, score)| {
            let likely_match = if has_contrast {
                score >= 0.65 && (score >= max_p - 0.12 || score >= 0.88)
            } else {
                score >= 0.65
            };
            UnresolvedVerdict {
                file_path,
                line,
                likely_match,
                score,
            }
        })
        .collect()
}

/// Architectural role taxonomy for local Laya classification (`ripgraph map --semantic` & M2 `ripgraph ui`).
pub const ARCHITECTURAL_ROLE_CRITERIA: &[(&str, &str)] = &[
    (
        "entrypoint",
        "Application main entry, CLI startup, binary bootstrap, or server launch",
    ),
    (
        "routing",
        "HTTP routing, URL dispatch, controllers, middleware, or API request handlers",
    ),
    (
        "auth",
        "Authentication, authorization, JWT/tokens, sessions, or access control",
    ),
    (
        "storage",
        "Database models, ORM queries, repositories, migrations, or caching/persistence",
    ),
    (
        "worker",
        "Async runtime, task scheduling, background workers, queues, or concurrency primitives",
    ),
    (
        "config",
        "Configuration loading, settings, CLI flags, or environment parsing",
    ),
    (
        "errors",
        "Error types, exception definitions, diagnostics, or input validation",
    ),
    (
        "core",
        "Core domain logic, algorithms, AST/parsing, or shared library utilities",
    ),
];

/// Classify top files into architectural roles via Laya's high-precision `choice` endpoint.
/// Only classifies files missing from `cached_roles`; returns `(file_path, file_hash, role, confidence)`
/// for newly classified files so the caller can persist them in SQLite.
pub fn classify_file_roles(
    files: &[&FileRecord],
    syms_by_file: &HashMap<i64, Vec<&Symbol>>,
    cached_roles: &HashMap<String, (String, String, f64)>,
    preferred: ClassifierBackend,
    max_uncached: usize,
) -> (Option<&'static str>, Vec<(String, String, String, f64)>) {
    let mut to_classify: Vec<&FileRecord> = Vec::new();
    for &f in files {
        let hit = cached_roles
            .get(&f.path)
            .map(|(h, _, _)| h == &f.hash)
            .unwrap_or(false);
        if !hit {
            to_classify.push(f);
            if to_classify.len() >= max_uncached {
                break;
            }
        }
    }

    if to_classify.is_empty() {
        return (None, Vec::new());
    }

    let Some(clf) = detect_classifier(preferred) else {
        return (None, Vec::new());
    };

    let mut newly_classified = Vec::new();
    for f in to_classify {
        let sym_names: Vec<&str> = syms_by_file
            .get(&f.id)
            .map(|v| {
                v.iter()
                    .take(14)
                    .map(|s| s.qualified_name.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let state = format!(
            "File: {} ({})\nTop symbols: {}",
            f.path,
            f.language.as_str(),
            if sym_names.is_empty() {
                "(no top-level symbols)".to_string()
            } else {
                sym_names.join(", ")
            }
        );
        if let Some((role, probs)) = call_systemone_choice(
            &clf,
            &state,
            "role",
            "Classify the primary architectural role of this source file.",
            ARCHITECTURAL_ROLE_CRITERIA,
        ) {
            let conf = probs.get(&role).copied().unwrap_or(0.5);
            newly_classified.push((f.path.clone(), f.hash.clone(), role, conf));
        }
    }

    (Some(clf.name), newly_classified)
}
