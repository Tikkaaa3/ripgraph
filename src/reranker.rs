use crate::model::{ImpactCaller, RankedSymbol, Symbol};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::env;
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
    env::var("RIPGRAPH_LAYA_URL").unwrap_or_else(|_| "http://127.0.0.1:8081".to_string())
}

fn clef_url() -> String {
    env::var("RIPGRAPH_CLEF_URL").unwrap_or_else(|_| "http://127.0.0.1:8082".to_string())
}

fn is_healthy(base_url: &str) -> bool {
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

pub fn detect_classifier(preferred: ClassifierBackend) -> Option<ActiveClassifier> {
    match preferred {
        ClassifierBackend::None => None,
        ClassifierBackend::Laya => {
            let url = laya_url();
            if is_healthy(&url) {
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
            if is_healthy(&url) {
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
            if is_healthy(&laya) {
                return Some(ActiveClassifier {
                    name: "laya",
                    model_id: "laya",
                    base_url: laya,
                });
            }
            let clef = clef_url();
            if is_healthy(&clef) {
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

fn extract_noul_prob(root: &Value, key: &str) -> Option<f64> {
    let obj = root
        .get("results")
        .or_else(|| root.get("answers"))
        .or_else(|| root.get("questions"))
        .unwrap_or(root);

    let entry = obj.get(key)?;
    if let Some(p) = entry.as_f64() {
        return Some(p.clamp(0.0, 1.0));
    }
    if let Some(p) = entry.get("noul").and_then(|v| v.as_f64()) {
        return Some(p.clamp(0.0, 1.0));
    }
    if let Some(p) = entry.get("probability").and_then(|v| v.as_f64()) {
        return Some(p.clamp(0.0, 1.0));
    }
    if let Some(p) = entry.get("yes").and_then(|v| v.as_f64()) {
        return Some(p.clamp(0.0, 1.0));
    }
    if let Some(p) = entry.get("score").and_then(|v| v.as_f64()) {
        return Some(p.clamp(0.0, 1.0));
    }
    None
}

/// Call `/v1/systemone` with a compact batch of boolean (`noul`) relevance questions.
/// Includes one gentle retry if single-slot `-np 1` llama-server is momentarily busy.
fn call_systemone_batch(
    clf: &ActiveClassifier,
    state_text: &str,
    questions: &[(String, String)],
) -> Option<HashMap<String, f64>> {
    if questions.is_empty() {
        return Some(HashMap::new());
    }
    let url = format!("{}/v1/systemone", clf.base_url.trim_end_matches('/'));
    let mut q_map = serde_json::Map::new();
    for (k, instr) in questions {
        q_map.insert(
            k.clone(),
            json!({
                "type": "noul",
                "instructions": instr
            }),
        );
    }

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
                    let mut out = HashMap::new();
                    for (k, _) in questions {
                        if let Some(p) = extract_noul_prob(&body, k) {
                            out.insert(k.clone(), p);
                        }
                    }
                    if !out.is_empty() {
                        return Some(out);
                    }
                }
            }
            Err(_) if attempt == 0 => {
                thread::sleep(Duration::from_millis(350));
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

/// Adaptive System-1 query reranker:
/// - In `Auto` mode: skips Laya (`<25ms` fast path) when an exact symbol name already matched
///   or fewer than 6 candidates exist; automatically invokes Laya/Clef-Flash on conceptual/fuzzy
///   queries where structural BM25 has competing candidates.
/// - In explicit `Laya` / `Clef` mode: always runs the selected local classifier.
pub fn rerank_query_candidates(
    task: &str,
    candidates: &mut Vec<RankedSymbol>,
    has_exact_symbol_hit: bool,
    preferred: ClassifierBackend,
) -> String {
    if candidates.is_empty() {
        return "structural".to_string();
    }
    if preferred == ClassifierBackend::Auto && (has_exact_symbol_hit || candidates.len() < 6) {
        return "structural(auto-exact)".to_string();
    }

    let Some(clf) = detect_classifier(preferred) else {
        return "structural".to_string();
    };

    // Exclude test symbols from the Laya rerank pool unless the user explicitly asked about tests
    let task_lower = task.to_ascii_lowercase();
    let mentions_test = task_lower.contains("test") || task_lower.contains("spec");
    let chosen_indices: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| mentions_test || !c.symbol.is_test)
        .take(8)
        .map(|(i, _)| i)
        .collect();
    if chosen_indices.is_empty() {
        return "structural".to_string();
    }

    let mut state = format!("Task: {}\nCandidates:\n", truncate_chars(task, 280));
    let mut questions: Vec<(String, String)> = Vec::new();

    for (pos, &idx) in chosen_indices.iter().enumerate() {
        let c = &candidates[idx];
        let key = format!("c{}", pos);
        let doc_snippet = if c.symbol.doc.is_empty() {
            String::new()
        } else {
            format!(" // {}", truncate_chars(&c.symbol.doc, 60))
        };
        state.push_str(&format!(
            "[{}] {}:L{} {} {}{}\n",
            key,
            c.symbol.file_path,
            c.symbol.start_line,
            c.symbol.qualified_name,
            truncate_chars(&c.symbol.signature, 85),
            doc_snippet,
        ));
        questions.push((
            key.clone(),
            format!(
                "Is [{}] ({} in {}) directly relevant to answering the task?",
                key, c.symbol.qualified_name, c.symbol.file_path
            ),
        ));
    }

    let Some(scores) = call_systemone_batch(&clf, &state, &questions) else {
        return "structural".to_string();
    };

    let mut any_scored = false;
    for (pos, &idx) in chosen_indices.iter().enumerate() {
        let key = format!("c{}", pos);
        if let Some(&prob) = scores.get(&key) {
            any_scored = true;
            let structural = candidates[idx].structural_score;
            candidates[idx].relevance = (0.70 * prob + 0.30 * structural).clamp(0.0, 1.0);
        }
    }

    if !any_scored {
        return "structural".to_string();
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
    });

    clf.name.to_string()
}

/// Adaptive System-1 impact hub reranker:
/// - In `Auto` mode: skips Laya (`<20ms`) when all production callers already fit inside `hub_cap`.
///   Fires Laya/Clef-Flash ONLY on true high-fanout production hubs (`prod_hop1_count > hub_cap`)
///   when `--task` is provided.
/// - Always keeps production callers strictly ahead of test callers so tests can NEVER crowd out
///   production call sites.
pub fn rerank_impact_callers(
    task: &str,
    target: &Symbol,
    callers: &mut Vec<ImpactCaller>,
    prod_hop1_count: usize,
    hub_cap: usize,
    test_paths: &HashSet<String>,
    preferred: ClassifierBackend,
) -> String {
    if callers.len() <= 1 || task.trim().is_empty() {
        return "structural".to_string();
    }
    if preferred == ClassifierBackend::Auto && prod_hop1_count <= hub_cap {
        return "structural(auto-fit)".to_string();
    }

    let Some(clf) = detect_classifier(preferred) else {
        return "structural".to_string();
    };

    // Partition production vs test callers (respecting both file-level & inline `#[cfg(test)]` symbol-level is_test)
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
        return "structural(auto-fit)".to_string();
    }

    // Score top 8 production callers in a single batch (~2-4s on Laya CPU)
    let limit = prod.len().min(8);
    let mut state = format!(
        "Change: {}\nTarget: {} ({}:L{})\nProduction callers:\n",
        truncate_chars(task, 240),
        target.qualified_name,
        target.file_path,
        target.start_line
    );
    let mut questions: Vec<(String, String)> = Vec::new();

    for idx in 0..limit {
        let c = &prod[idx];
        let key = format!("c{}", idx);
        let sym_info = c
            .symbol
            .as_ref()
            .map(|s| s.qualified_name.as_str())
            .unwrap_or("<module>");
        state.push_str(&format!(
            "[{}] {}:L{} {} ({})\n",
            key,
            c.file_path,
            c.line,
            sym_info,
            c.edge_kind.as_str()
        ));
        questions.push((
            key.clone(),
            format!(
                "Is production caller [{}] ({}:L{}) directly affected by this planned change?",
                key, c.file_path, c.line
            ),
        ));
    }

    let used_name = if let Some(scores) = call_systemone_batch(&clf, &state, &questions) {
        let mut any = false;
        for idx in 0..limit {
            let key = format!("c{}", idx);
            if let Some(&prob) = scores.get(&key) {
                any = true;
                let w = prod[idx].edge_weight;
                prod[idx].relevance = (0.75 * prob + 0.25 * w).clamp(0.0, 1.0);
            }
        }
        if any {
            prod.sort_by(|a, b| {
                b.relevance
                    .partial_cmp(&a.relevance)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| {
                        b.edge_weight
                            .partial_cmp(&a.edge_weight)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
            });
            clf.name.to_string()
        } else {
            "structural".to_string()
        }
    } else {
        "structural".to_string()
    };

    callers.extend(prod);
    callers.extend(tests);
    used_name
}
