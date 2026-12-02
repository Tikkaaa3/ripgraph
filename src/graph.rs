use crate::model::{
    CallerFileSummary, CallerFunctionGroup, EdgeKind, FileRecord, GraphEdge, ImpactCaller,
    ImpactReport, RankedSymbol, Symbol, SymbolKind,
};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};

const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "this", "that", "into", "onto", "over", "under", "about",
    "what", "where", "when", "which", "how", "why", "who", "can", "should", "would", "could",
    "have", "has", "had", "does", "did", "are", "was", "were", "been", "being", "will", "not",
    "but", "all", "any", "our", "your", "their", "its", "there", "these", "those", "other",
    "during", "within", "between", "through", "across", "before", "after", "while", "also", "only",
    "just", "more", "most", "some", "such", "than", "then", "very", "like", "each", "both", "same",
    "different", "fix", "add", "bug", "issue", "error", "update", "change", "modify", "refactor",
    "implement", "make", "code", "file", "files", "function", "method", "class", "struct",
    "please", "need", "want", "use", "using", "used", "work", "working", "check", "find", "show",
    "get", "set", "flow", "trace", "path", "bridge", "command", "layer", "entry", "point",
    "handle", "handles", "handling", "explain", "describe", "detail", "details", "design", "plan",
    "step", "steps", "based", "support",
];

const IGNORED_STD_TYPES: &[&str] = &[
    "Self", "Result", "Option", "Vec", "String", "Box", "Arc", "Rc", "Cell", "RefCell", "Mutex",
    "RwLock", "Path", "PathBuf", "Duration", "Instant", "HashMap", "HashSet", "BTreeMap",
    "BTreeSet", "VecDeque", "Cow", "Pin", "Future", "PhantomData", "Error", "Display", "Debug",
    "Clone", "Copy", "Send", "Sync", "Sized", "Unpin", "Default", "Iterator", "IntoIterator",
    "Into", "From", "TryFrom", "TryInto", "AsRef", "AsMut", "Deref", "DerefMut", "Fn", "FnMut",
    "FnOnce", "ExitCode", "IpAddr", "Ipv4Addr", "Ipv6Addr", "SocketAddr", "Promise", "Array",
    "Record", "Partial", "Required", "Readonly", "Pick", "Omit", "Map", "Set", "Date", "Number",
    "Boolean", "Object", "Function", "Symbol", "Any", "Unknown", "Never", "Void", "List", "Dict",
    "Tuple", "Optional", "Union", "Callable",
];

#[derive(Debug, Clone)]
pub struct ResolvedSlice {
    pub label: String,
    pub file_path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub enclosing_symbol: Option<String>,
}

pub struct CodeGraph {
    pub files: HashMap<i64, FileRecord>,
    pub symbols: HashMap<i64, Symbol>,
    pub symbols_by_file: HashMap<i64, Vec<i64>>,
    pub edges: Vec<GraphEdge>,
    pub sym_out: HashMap<i64, Vec<usize>>,
    pub sym_in: HashMap<i64, Vec<usize>>,
    pub file_out: HashMap<i64, Vec<usize>>,
    pub file_in: HashMap<i64, Vec<usize>>,
    /// Raw AST calls indexed by `callee_name` for deterministic `coverage="exact"|"partial"` diagnostics.
    pub raw_calls_by_callee: HashMap<String, Vec<(i64, String, Option<String>, usize)>>,
}

pub fn canonical_ident(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl CodeGraph {
    pub fn build(files: Vec<FileRecord>, symbols: Vec<Symbol>, edges: Vec<GraphEdge>) -> Self {
        let mut file_map = HashMap::with_capacity(files.len());
        for f in files {
            file_map.insert(f.id, f);
        }

        let mut sym_map = HashMap::with_capacity(symbols.len());
        let mut syms_by_file: HashMap<i64, Vec<i64>> = HashMap::new();
        for s in symbols {
            syms_by_file.entry(s.file_id).or_default().push(s.id);
            sym_map.insert(s.id, s);
        }

        let mut sym_out: HashMap<i64, Vec<usize>> = HashMap::new();
        let mut sym_in: HashMap<i64, Vec<usize>> = HashMap::new();
        let mut file_out: HashMap<i64, Vec<usize>> = HashMap::new();
        let mut file_in: HashMap<i64, Vec<usize>> = HashMap::new();

        for (idx, e) in edges.iter().enumerate() {
            file_out.entry(e.src_file_id).or_default().push(idx);
            file_in.entry(e.dst_file_id).or_default().push(idx);
            if let Some(sid) = e.src_symbol_id {
                sym_out.entry(sid).or_default().push(idx);
            }
            if let Some(did) = e.dst_symbol_id {
                sym_in.entry(did).or_default().push(idx);
            }
        }

        Self {
            files: file_map,
            symbols: sym_map,
            symbols_by_file: syms_by_file,
            edges,
            sym_out,
            sym_in,
            file_out,
            file_in,
            raw_calls_by_callee: HashMap::new(),
        }
    }

    pub fn with_raw_calls(
        mut self,
        raw_calls: Vec<(i64, String, Option<String>, String, usize)>,
    ) -> Self {
        let mut map: HashMap<String, Vec<(i64, String, Option<String>, usize)>> = HashMap::new();
        for (fid, caller, recv, callee, line) in raw_calls {
            map.entry(callee).or_default().push((fid, caller, recv, line));
        }
        self.raw_calls_by_callee = map;
        self
    }

    pub fn test_file_paths(&self) -> HashSet<String> {
        self.files
            .values()
            .filter(|f| f.is_test)
            .map(|f| f.path.clone())
            .collect()
    }

    /// Global or Personalized PageRank over files using structural edges.
    pub fn file_pagerank(
        &self,
        seeds: Option<&HashMap<i64, f64>>,
        damping: f64,
        iters: usize,
    ) -> HashMap<i64, f64> {
        let n = self.files.len();
        if n == 0 {
            return HashMap::new();
        }

        let mut out_links: HashMap<i64, Vec<(i64, f64)>> = HashMap::new();
        let mut out_weight_sum: HashMap<i64, f64> = HashMap::new();

        for e in &self.edges {
            if e.src_file_id == e.dst_file_id {
                continue;
            }
            let w = match e.kind {
                EdgeKind::Calls => e.weight * 1.2,
                EdgeKind::Imports => e.weight * 1.0,
                EdgeKind::Inherits => e.weight * 1.1,
                EdgeKind::RouteLink => e.weight * 0.9,
                EdgeKind::CoChange => e.weight * 0.6,
                EdgeKind::TestOf => e.weight * 0.3,
                EdgeKind::DocMentions => e.weight * 0.4,
            };
            out_links
                .entry(e.src_file_id)
                .or_default()
                .push((e.dst_file_id, w));
            *out_weight_sum.entry(e.src_file_id).or_insert(0.0) += w;
        }

        let mut teleport: HashMap<i64, f64> = HashMap::with_capacity(n);
        if let Some(s) = seeds {
            let sum: f64 = s.values().copied().filter(|v| *v > 0.0).sum();
            if sum > 0.0 {
                for &fid in self.files.keys() {
                    let v = s.get(&fid).copied().unwrap_or(0.0).max(0.0) / sum;
                    teleport.insert(fid, v);
                }
            } else {
                let u = 1.0 / (n as f64);
                for &fid in self.files.keys() {
                    teleport.insert(fid, u);
                }
            }
        } else {
            let u = 1.0 / (n as f64);
            for &fid in self.files.keys() {
                teleport.insert(fid, u);
            }
        }

        let mut rank: HashMap<i64, f64> = teleport.clone();

        for _ in 0..iters {
            let mut next: HashMap<i64, f64> = HashMap::with_capacity(n);
            let mut dangling_mass = 0.0;
            for (&fid, &r) in &rank {
                if !out_links.contains_key(&fid) {
                    dangling_mass += r;
                }
            }
            for (&fid, &tp) in &teleport {
                next.insert(fid, (1.0 - damping) * tp + damping * dangling_mass * tp);
            }
            for (&src, neighbors) in &out_links {
                let r = rank.get(&src).copied().unwrap_or(0.0);
                let total_w = out_weight_sum.get(&src).copied().unwrap_or(1.0).max(1e-9);
                for &(dst, w) in neighbors {
                    *next.entry(dst).or_insert(0.0) += damping * r * (w / total_w);
                }
            }
            rank = next;
        }

        let max_v = rank
            .values()
            .copied()
            .fold(0.0_f64, f64::max)
            .max(1e-12);
        for v in rank.values_mut() {
            *v /= max_v;
        }
        rank
    }

    /// Retrieve top structural candidates for a natural-language or identifier query.
    /// Returns `(candidates, call_path_hints, has_exact_symbol_hit)`.
    pub fn retrieve_query_candidates(
        &self,
        task: &str,
        depth: usize,
        max_candidates: usize,
    ) -> (Vec<RankedSymbol>, Vec<String>, bool) {
        self.retrieve_query_candidates_with_fts(task, &[], depth, max_candidates)
    }

    /// Hybrid SQLite FTS5 BM25 (symbol metadata + body snippets with Porter stemming)
    /// + exact identifier + Personalized PageRank + Hop-1..depth call-graph retrieval.
    pub fn retrieve_query_candidates_with_fts(
        &self,
        task: &str,
        fts_hits: &[(i64, f64)],
        depth: usize,
        max_candidates: usize,
    ) -> (Vec<RankedSymbol>, Vec<String>, bool) {
        let max_fts = fts_hits
            .iter()
            .map(|(_, s)| *s)
            .fold(0.0_f64, f64::max)
            .max(1e-9);
        let fts_norm: HashMap<i64, f64> = fts_hits
            .iter()
            .map(|&(sid, s)| (sid, (s / max_fts).clamp(0.0, 1.0)))
            .collect();

        let tokens = tokenize_query(task);
        let task_words: Vec<&str> = task.split_whitespace().collect();
        let is_short_lookup = task_words.len() <= 4;
        // Only treat a query term as an "exact code symbol hit" if the user typed an actual
        // code-shaped identifier (snake_case, camelCase, Type::method) OR a short <=4-word lookup.
        // Long natural-language questions containing plain English words like "challenge" or
        // "mutation" remain conceptual queries so the Adaptive `auto` Gate invokes Laya/Clef-Flash!
        let code_shaped_words: HashSet<String> = task
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':')
            .filter(|w| {
                let has_snake = w.contains('_');
                let has_colon = w.contains("::");
                let has_camel = w.chars().any(|c| c.is_ascii_lowercase())
                    && w.chars().skip(1).any(|c| c.is_ascii_uppercase());
                has_snake || has_colon || has_camel || (is_short_lookup && w.len() >= 4)
            })
            .map(canonical_ident)
            .filter(|w| w.len() >= 4)
            .collect();

        let task_lower = task.to_ascii_lowercase();
        let mentions_test = task_lower.contains("test") || task_lower.contains("spec");
        let asks_docs = task_lower.contains("readme")
            || task_lower.contains("doc")
            || task_lower.contains("guide")
            || task_lower.contains("architecture");

        let mut sym_scores: HashMap<i64, f64> = HashMap::new();
        let mut sym_reasons: HashMap<i64, String> = HashMap::new();
        let mut file_seeds: HashMap<i64, f64> = HashMap::new();
        let mut has_exact_symbol_hit = false;

        // Compute true IDF (Inverse Document Frequency) across all symbols for query tokens
        // so rare domain terms (`idempotency`, `replay`, `freshness`) massively outweigh common
        // repo-wide words (`directory`, `server`, `http`).
        let total_syms = (self.symbols.len().max(1)) as f64;
        let mut df_map: HashMap<&str, usize> = HashMap::new();
        for s in self.symbols.values() {
            let name_l = s.name.to_ascii_lowercase();
            let path_l = s.file_path.to_ascii_lowercase();
            let sig_l = s.signature.to_ascii_lowercase();
            let name_parts: HashSet<String> = tokenize_identifier(&s.name).into_iter().collect();
            let path_parts: HashSet<String> = tokenize_identifier(&s.file_path).into_iter().collect();
            for tok in &tokens {
                let hit = if tok.len() < 3 {
                    name_l == *tok || name_parts.contains(tok) || path_parts.contains(tok)
                } else {
                    name_l.contains(tok.as_str())
                        || path_l.contains(tok.as_str())
                        || sig_l.contains(tok.as_str())
                };
                if hit {
                    *df_map.entry(tok.as_str()).or_insert(0) += 1;
                }
            }
        }
        let idf_map: HashMap<&str, f64> = tokens
            .iter()
            .map(|t| {
                let df = *df_map.get(t.as_str()).unwrap_or(&0) as f64;
                let idf = ((total_syms + 1.0) / (df + 1.0)).ln() + 1.0;
                (t.as_str(), idf)
            })
            .collect();

        let asks_consts_or_errors = task_lower.contains("const")
            || task_lower.contains("lifetime")
            || task_lower.contains("limit")
            || task_lower.contains("error")
            || task_lower.contains("variant");

        for s in self.symbols.values() {
            let name_l = s.name.to_ascii_lowercase();
            let qname_l = s.qualified_name.to_ascii_lowercase();
            let name_canon = canonical_ident(&s.name);
            let sig_l = s.signature.to_ascii_lowercase();
            let doc_l = s.doc.to_ascii_lowercase();
            let path_l = s.file_path.to_ascii_lowercase();

            let mut score = 0.0;
            let mut matched_terms = 0usize;
            let mut exact_hit = false;

            // Exact code-identifier match (supports camelCase <-> snake_case, e.g. submitItem == submit_item)
            if name_canon.len() >= 5 && code_shaped_words.contains(&name_canon) {
                score += 45.0;
                matched_terms += 3;
                exact_hit = true;
            } else if qname_l.len() >= 6
                && (qname_l.contains("::") || qname_l.contains('.') || qname_l.contains('_'))
                && task_lower.contains(&qname_l)
            {
                score += 40.0;
                matched_terms += 3;
                exact_hit = true;
            } else if is_short_lookup && name_l.len() >= 4 && task_lower.contains(&name_l) {
                score += 32.0;
                matched_terms += 2;
                exact_hit = true;
            }

            let name_parts: HashSet<String> = tokenize_identifier(&s.name).into_iter().collect();
            let path_parts: HashSet<String> = tokenize_identifier(&s.file_path).into_iter().collect();

            for tok in &tokens {
                let idf = *idf_map.get(tok.as_str()).unwrap_or(&1.0);
                // Emphasize rare domain tokens super-linearly (`idf^1.35`)
                let w = idf.powf(1.35);
                let mut hit_this_tok = false;

                if name_l == *tok {
                    score += 3.2 * w;
                    hit_this_tok = true;
                } else if name_parts.contains(tok) {
                    score += 2.2 * w;
                    hit_this_tok = true;
                } else if tok.len() >= 3 && name_l.contains(tok.as_str()) {
                    score += 1.2 * w;
                    hit_this_tok = true;
                }

                if path_parts.contains(tok) {
                    score += 0.45 * w;
                } else if tok.len() >= 3 && path_l.contains(tok.as_str()) {
                    score += 0.20 * w;
                }

                if tok.len() >= 3 && sig_l.contains(tok.as_str()) {
                    score += 0.75 * w;
                    hit_this_tok = true;
                }
                if tok.len() >= 3 && !doc_l.is_empty() && doc_l.contains(tok.as_str()) {
                    score += 0.65 * w;
                    hit_this_tok = true;
                }
                if hit_this_tok {
                    matched_terms += 1;
                }
            }

            // Fuse SQLite FTS5 BM25 (Porter-stemmed metadata + symbol body search)
            let fts_val = fts_norm.get(&s.id).copied().unwrap_or(0.0);
            if fts_val > 0.0 {
                score += 36.0 * fts_val;
            }

            if score > 0.0 {
                if s.exported {
                    score *= 1.05;
                }
                if s.kind == SymbolKind::Heading {
                    score *= if asks_docs { 0.85 } else { 0.22 };
                }
                if matches!(s.kind, SymbolKind::Constant) && !asks_consts_or_errors && fts_val < 0.65 {
                    score *= 0.65;
                }
                let is_test = s.is_test
                    || self
                        .files
                        .get(&s.file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false);
                if is_test && !mentions_test {
                    score *= 0.25;
                }
                if matched_terms >= 2 {
                    score *= 1.0 + (matched_terms.min(6) as f64) * 0.22;
                }
                if exact_hit && s.kind != SymbolKind::Heading && !is_test {
                    has_exact_symbol_hit = true;
                }
                sym_scores.insert(s.id, score);
                sym_reasons.insert(
                    s.id,
                    if exact_hit {
                        "exact_symbol".to_string()
                    } else if fts_val > 0.0 && matched_terms == 0 {
                        "fts5_body_match".to_string()
                    } else if fts_val > 0.0 {
                        "fts5_bm25".to_string()
                    } else {
                        "lexical_match".to_string()
                    },
                );
                *file_seeds.entry(s.file_id).or_insert(0.0) += score;
            }
        }

        // 2. Personalized PageRank as a MULTIPLICATIVE tie-breaker (never lets unrelated hubs like
        //    `Failure::new` jump ahead of actual query matches!).
        let pr = if file_seeds.is_empty() {
            self.file_pagerank(None, 0.85, 20)
        } else {
            self.file_pagerank(Some(&file_seeds), 0.85, 20)
        };

        if file_seeds.is_empty() {
            for (&fid, &pr_score) in &pr {
                if pr_score < 0.05 {
                    continue;
                }
                if let Some(sids) = self.symbols_by_file.get(&fid) {
                    for &sid in sids.iter().take(4) {
                        let s = &self.symbols[&sid];
                        sym_scores.insert(sid, pr_score * if s.exported { 1.2 } else { 0.7 });
                        sym_reasons.insert(sid, "pagerank_hub".to_string());
                    }
                }
            }
        } else {
            for (&sid, sc) in sym_scores.iter_mut() {
                if let Some(s) = self.symbols.get(&sid) {
                    let pr_val = pr.get(&s.file_id).copied().unwrap_or(0.0);
                    *sc *= 1.0 + 0.22 * pr_val;
                }
            }
        }

        // 3. Graph Neighborhood Expansion (1..=depth hops from top seed symbols)
        let mut seed_list: Vec<(i64, f64)> = sym_scores.iter().map(|(&k, &v)| (k, v)).collect();
        seed_list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        seed_list.truncate(10);

        let mut call_paths: Vec<String> = Vec::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        let mut frontier: Vec<(i64, f64)> = seed_list;

        for hop in 1..=depth.min(3) {
            let decay = 0.50_f64.powi(hop as i32);
            let mut next_frontier: HashMap<i64, f64> = HashMap::new();

            for &(sid, seed_score) in &frontier {
                let Some(src_sym) = self.symbols.get(&sid) else {
                    continue;
                };

                if let Some(eidxs) = self.sym_out.get(&sid) {
                    for &eidx in eidxs {
                        let e = &self.edges[eidx];
                        if let Some(dst_sid) = e.dst_symbol_id {
                            if let Some(dst_sym) = self.symbols.get(&dst_sid) {
                                let contrib = seed_score * decay * e.weight * 0.65;
                                *next_frontier.entry(dst_sid).or_insert(0.0) += contrib;
                                *sym_scores.entry(dst_sid).or_insert(0.0) += contrib;
                                sym_reasons.entry(dst_sid).or_insert_with(|| {
                                    format!("hop{}_callee_of:{}", hop, src_sym.name)
                                });
                                let p = format!(
                                    "{}:{} -> {}:{} ({})",
                                    src_sym.file_path,
                                    src_sym.qualified_name,
                                    dst_sym.file_path,
                                    dst_sym.qualified_name,
                                    e.kind.as_str()
                                );
                                if seen_paths.insert(p.clone()) && call_paths.len() < 12 {
                                    call_paths.push(p);
                                }
                            }
                        }
                    }
                }

                if let Some(eidxs) = self.sym_in.get(&sid) {
                    if eidxs.len() <= 35 {
                        for &eidx in eidxs {
                            let e = &self.edges[eidx];
                            if let Some(caller_sid) = e.src_symbol_id {
                                if let Some(caller_sym) = self.symbols.get(&caller_sid) {
                                    let is_test = self
                                        .files
                                        .get(&caller_sym.file_id)
                                        .map(|f| f.is_test)
                                        .unwrap_or(false);
                                    let mult = if is_test && !mentions_test { 0.30 } else { 0.65 };
                                    let contrib = seed_score * decay * e.weight * mult;
                                    *next_frontier.entry(caller_sid).or_insert(0.0) += contrib;
                                    *sym_scores.entry(caller_sid).or_insert(0.0) += contrib;
                                    sym_reasons.entry(caller_sid).or_insert_with(|| {
                                        format!("hop{}_caller_of:{}", hop, src_sym.name)
                                    });
                                    let p = format!(
                                        "{}:{} -> {}:{} ({})",
                                        caller_sym.file_path,
                                        caller_sym.qualified_name,
                                        src_sym.file_path,
                                        src_sym.qualified_name,
                                        e.kind.as_str()
                                    );
                                    if seen_paths.insert(p.clone()) && call_paths.len() < 12 {
                                        call_paths.push(p);
                                    }
                                }
                            }
                        }
                    }
                }

                if hop == 1 {
                    if let Some(feidxs) = self.file_out.get(&src_sym.file_id) {
                        // Deduplicate per dst_file_id so parallel RouteLink/CoChange edges
                        // between the same file pair never stack multiplicatively, and respect is_test!
                        let mut best_by_dst: HashMap<i64, (f64, &crate::model::GraphEdge)> =
                            HashMap::new();
                        for &eidx in feidxs {
                            let e = &self.edges[eidx];
                            if !matches!(e.kind, EdgeKind::RouteLink | EdgeKind::CoChange) {
                                continue;
                            }
                            let dst_is_test = self
                                .files
                                .get(&e.dst_file_id)
                                .map(|f| f.is_test)
                                .unwrap_or(false);
                            if dst_is_test && !mentions_test {
                                continue;
                            }
                            best_by_dst
                                .entry(e.dst_file_id)
                                .and_modify(|prev| {
                                    if e.weight > prev.0 {
                                        *prev = (e.weight, e);
                                    }
                                })
                                .or_insert((e.weight, e));
                        }
                        for (dst_fid, (w, e)) in best_by_dst {
                            if let Some(sids) = self.symbols_by_file.get(&dst_fid) {
                                for &nsid in sids.iter().take(2) {
                                    if let Some(nsym) = self.symbols.get(&nsid) {
                                        if nsym.is_test && !mentions_test {
                                            continue;
                                        }
                                    }
                                    let contrib = seed_score * 0.22 * w;
                                    *sym_scores.entry(nsid).or_insert(0.0) += contrib;
                                    sym_reasons.entry(nsid).or_insert_with(|| {
                                        format!("{}:{}", e.kind.as_str(), e.detail)
                                    });
                                }
                            }
                        }
                    }
                }
            }

            let mut nf_vec: Vec<(i64, f64)> = next_frontier.into_iter().collect();
            nf_vec.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            nf_vec.truncate(12);
            frontier = nf_vec;
            if frontier.is_empty() {
                break;
            }
        }

        let max_score = sym_scores
            .values()
            .copied()
            .fold(0.0_f64, f64::max)
            .max(1e-9);

        let mut ranked: Vec<RankedSymbol> = sym_scores
            .into_iter()
            .filter_map(|(sid, raw)| {
                let sym = self.symbols.get(&sid)?.clone();
                let norm = (raw / max_score).clamp(0.0, 1.0);
                let reason = sym_reasons
                    .remove(&sid)
                    .unwrap_or_else(|| "graph_neighbor".to_string());
                Some(RankedSymbol {
                    symbol: sym,
                    structural_score: norm,
                    relevance: norm,
                    reason,
                })
            })
            .collect();

        ranked.sort_by(|a, b| {
            b.structural_score
                .partial_cmp(&a.structural_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
                .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
        });
        ranked.truncate(max_candidates);

        (ranked, call_paths, has_exact_symbol_hit)
    }

    /// Find matching target symbols for `ripgraph impact` and `ripgraph slice`.
    pub fn find_target_symbols(&self, query: &str) -> Vec<Symbol> {
        let q = query.trim();
        let q_lower = q.to_ascii_lowercase();

        let (path_filter, sym_query) = if let Some((left, right)) = q.rsplit_once(':') {
            if !left.ends_with(':') && (left.contains('/') || left.contains('.')) {
                (Some(left.to_ascii_lowercase()), right.to_ascii_lowercase())
            } else {
                (None, q_lower.clone())
            }
        } else {
            (None, q_lower.clone())
        };
        let sym_query_norm = sym_query.replace("::", ".");
        let sym_query_canon = canonical_ident(&sym_query_norm);

        let mut scored: Vec<(i32, usize, &Symbol)> = Vec::new();
        for s in self.symbols.values() {
            if let Some(ref pf) = path_filter {
                if !s.file_path.to_ascii_lowercase().contains(pf) {
                    continue;
                }
            }
            let name_l = s.name.to_ascii_lowercase();
            let qname_l = s.qualified_name.to_ascii_lowercase();
            let qname_norm = qname_l.replace("::", ".");
            let name_canon = canonical_ident(&s.name);
            let mut rank = if qname_norm == sym_query_norm {
                100
            } else if name_l == sym_query_norm {
                90
            } else if qname_norm.ends_with(&format!(".{}", sym_query_norm)) {
                85
            } else if sym_query_canon.len() >= 4 && name_canon == sym_query_canon {
                82
            } else if name_l.contains(&sym_query_norm) || qname_norm.contains(&sym_query_norm) {
                50
            } else {
                continue;
            };

            if s.exported {
                rank += 5;
            }
            if s.kind == SymbolKind::Heading {
                rank -= 30;
            }
            let sym_is_test = s.is_test
                || self
                    .files
                    .get(&s.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if sym_is_test {
                rank -= 25;
            }
            let in_deg = self.sym_in.get(&s.id).map(|v| v.len()).unwrap_or(0);
            scored.push((rank, in_deg, s));
        }

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.name.len().cmp(&b.2.name.len()))
                .then_with(|| a.2.file_path.cmp(&b.2.file_path))
        });

        scored.into_iter().map(|(_, _, s)| s.clone()).collect()
    }

    /// Extract local Enum/Struct/Trait/Interface definitions referenced in a symbol's signature
    /// (e.g. `-> Result<Self, ApiError>` -> automatically pulls `enum ApiError`).
    fn find_related_types(&self, target: &Symbol) -> Vec<Symbol> {
        let ignored: HashSet<&str> = IGNORED_STD_TYPES.iter().copied().collect();
        let mut type_names: Vec<String> = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();

        for tok in target
            .signature
            .split(|c: char| !c.is_alphanumeric() && c != '_')
        {
            if tok.len() >= 3
                && tok.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
                && !ignored.contains(tok)
                && tok != target.name
                && seen_names.insert(tok.to_string())
            {
                type_names.push(tok.to_string());
            }
        }

        if type_names.is_empty() {
            return Vec::new();
        }

        // Files directly imported by target's file
        let imported_fids: HashSet<i64> = self
            .file_out
            .get(&target.file_id)
            .map(|eidxs| {
                eidxs
                    .iter()
                    .filter(|&&idx| self.edges[idx].kind == EdgeKind::Imports)
                    .map(|&idx| self.edges[idx].dst_file_id)
                    .collect()
            })
            .unwrap_or_default();

        let mut out = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();

        for tname in type_names {
            let mut candidates: Vec<(i32, &Symbol)> = Vec::new();
            for s in self.symbols.values() {
                if s.name != tname || s.id == target.id {
                    continue;
                }
                if !matches!(
                    s.kind,
                    SymbolKind::Enum
                        | SymbolKind::Struct
                        | SymbolKind::Trait
                        | SymbolKind::Interface
                        | SymbolKind::TypeAlias
                        | SymbolKind::Class
                ) {
                    continue;
                }
                let mut prio = 0i32;
                if s.file_id == target.file_id {
                    prio += 30;
                } else if imported_fids.contains(&s.file_id) {
                    prio += 20;
                }
                if s.kind == SymbolKind::Enum {
                    prio += 8; // error/status enums are highest-value for impact analysis
                }
                if s.exported {
                    prio += 4;
                }
                candidates.push((prio, s));
            }
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.file_path.cmp(&b.1.file_path)));
            if let Some((_, best)) = candidates.first() {
                if seen_ids.insert(best.id) {
                    out.push((*best).clone());
                }
            }
            if out.len() >= 4 {
                break;
            }
        }
        out
    }

    /// Compute full adaptive Hop 0 / Hop 1 / Hop 2 / Hop 3 / Hop 4+ impact report for a symbol.
    pub fn compute_impact(&self, symbol_query: &str, max_depth: usize) -> Result<ImpactReport> {
        let matches = self.find_target_symbols(symbol_query);
        let Some(target) = matches.first().cloned() else {
            bail!(
                "No symbol matching '{}' found in index. Try `ripgraph map` or `ripgraph query`.",
                symbol_query
            );
        };
        let target_canon = canonical_ident(&target.name);
        let other_matches: Vec<Symbol> = matches
            .iter()
            .skip(1)
            .filter(|s| canonical_ident(&s.name) == target_canon && s.id != target.id)
            .take(8)
            .cloned()
            .collect();

        let related_types = self.find_related_types(&target);

        let is_type_or_const = matches!(
            target.kind,
            SymbolKind::Class
                | SymbolKind::Interface
                | SymbolKind::Struct
                | SymbolKind::Trait
                | SymbolKind::Enum
                | SymbolKind::TypeAlias
                | SymbolKind::Constant
        );

        let mut hop1_callers: Vec<ImpactCaller> = Vec::new();
        let mut hop1_seen: HashSet<(Option<i64>, i64, usize)> = HashSet::new();
        let mut hop1_sym_ids: HashSet<i64> = HashSet::new();
        // (file_path, is_test) -> caller_qname -> (def_lines, Vec<call_line>)
        let mut all_hop1_map: HashMap<
            (String, bool),
            HashMap<String, (Option<(usize, usize)>, Vec<usize>)>,
        > = HashMap::new();
        let mut tests: Vec<Symbol> = Vec::new();
        let mut test_ids: HashSet<i64> = HashSet::new();

        // 1. Direct incoming symbol-level edges (Calls, Inherits, TestOf, DocMentions)
        if let Some(eidxs) = self.sym_in.get(&target.id) {
            for &eidx in eidxs {
                let e = &self.edges[eidx];
                if e.src_symbol_id == Some(target.id) {
                    continue;
                }
                let src_file = match self.files.get(&e.src_file_id) {
                    Some(f) => f,
                    None => continue,
                };
                let src_sym = e.src_symbol_id.and_then(|id| self.symbols.get(&id)).cloned();
                let caller_is_test =
                    src_file.is_test || src_sym.as_ref().map(|s| s.is_test).unwrap_or(false);

                if e.kind == EdgeKind::TestOf || caller_is_test {
                    if let Some(ts) = src_sym.clone() {
                        if test_ids.insert(ts.id) {
                            tests.push(ts);
                        }
                    } else if let Some(first_sid) =
                        self.symbols_by_file.get(&src_file.id).and_then(|v| v.first())
                    {
                        if let Some(ts) = self.symbols.get(first_sid) {
                            if test_ids.insert(ts.id) {
                                tests.push(ts.clone());
                            }
                        }
                    }
                    if e.kind == EdgeKind::TestOf {
                        continue;
                    }
                }

                if !matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::Inherits | EdgeKind::Imports | EdgeKind::DocMentions
                ) {
                    continue;
                }

                let line = e
                    .line
                    .or_else(|| src_sym.as_ref().map(|s| s.start_line))
                    .unwrap_or(1);
                let key = (e.src_symbol_id, src_file.id, line);
                if !hop1_seen.insert(key) {
                    continue;
                }

                let count_as_direct_consumer = matches!(e.kind, EdgeKind::Calls | EdgeKind::Inherits)
                    || (is_type_or_const && e.kind == EdgeKind::Imports);
                if count_as_direct_consumer {
                    let (qname, def_lines) = match &src_sym {
                        Some(s) => (s.qualified_name.clone(), Some((s.start_line, s.end_line))),
                        None => (
                            if e.kind == EdgeKind::Imports {
                                "<import>".to_string()
                            } else {
                                "<module>".to_string()
                            },
                            None,
                        ),
                    };
                    let f_entry = all_hop1_map
                        .entry((src_file.path.clone(), caller_is_test))
                        .or_default();
                    let g_entry = f_entry
                        .entry(qname)
                        .or_insert_with(|| (def_lines, Vec::new()));
                    g_entry.1.push(line);
                }

                if let Some(ref s) = src_sym {
                    hop1_sym_ids.insert(s.id);
                }

                let caller_label = src_sym
                    .as_ref()
                    .map(|s| format!("{}:{}", s.file_path, s.qualified_name))
                    .unwrap_or_else(|| src_file.path.clone());
                let call_path = format!(
                    "{}:{} -> {}:{}",
                    caller_label, line, target.file_path, target.qualified_name
                );

                hop1_callers.push(ImpactCaller {
                    symbol: src_sym,
                    file_path: src_file.path.clone(),
                    line,
                    hop: 1,
                    edge_kind: e.kind,
                    edge_weight: e.weight,
                    relevance: e.weight,
                    call_path,
                });
            }
        }

        // Direct file-level RouteLink / TestOf
        let hop1_files: HashSet<i64> = hop1_callers
            .iter()
            .filter_map(|c| c.symbol.as_ref().map(|s| s.file_id))
            .collect();
        if let Some(feidxs) = self.file_in.get(&target.file_id) {
            for &eidx in feidxs {
                let e = &self.edges[eidx];
                if e.src_file_id == target.file_id || hop1_files.contains(&e.src_file_id) {
                    continue;
                }
                if e.kind == EdgeKind::RouteLink {
                    let Some(src_file) = self.files.get(&e.src_file_id) else {
                        continue;
                    };
                    let line = e.line.unwrap_or(1);
                    if hop1_seen.insert((None, src_file.id, line)) {
                        hop1_callers.push(ImpactCaller {
                            symbol: None,
                            file_path: src_file.path.clone(),
                            line,
                            hop: 1,
                            edge_kind: EdgeKind::RouteLink,
                            edge_weight: e.weight,
                            relevance: e.weight * 0.9,
                            call_path: format!(
                                "{}:{} --[route {}]--> {}",
                                src_file.path, line, e.detail, target.file_path
                            ),
                        });
                    }
                } else if e.kind == EdgeKind::TestOf {
                    if let Some(sids) = self.symbols_by_file.get(&e.src_file_id) {
                        for &sid in sids.iter().take(2) {
                            if test_ids.insert(sid) {
                                if let Some(ts) = self.symbols.get(&sid) {
                                    tests.push(ts.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        // Production callers ALWAYS first (respecting BOTH file-level AND inline `#[cfg(test)]` symbol-level is_test!)
        let test_path_set: HashSet<&str> = self
            .files
            .values()
            .filter(|f| f.is_test)
            .map(|f| f.path.as_str())
            .collect();
        let is_caller_test = |c: &ImpactCaller| -> bool {
            test_path_set.contains(c.file_path.as_str())
                || c.symbol.as_ref().map(|s| s.is_test).unwrap_or(false)
        };
        let edge_kind_priority = |k: EdgeKind| -> u8 {
            match k {
                EdgeKind::Calls => 0,
                EdgeKind::Inherits => 1,
                EdgeKind::Imports => 2,
                EdgeKind::RouteLink => 3,
                EdgeKind::DocMentions => 4,
                _ => 5,
            }
        };
        hop1_callers.sort_by(|a, b| {
            let a_test = is_caller_test(a);
            let b_test = is_caller_test(b);
            a_test
                .cmp(&b_test)
                .then_with(|| edge_kind_priority(a.edge_kind).cmp(&edge_kind_priority(b.edge_kind)))
                .then_with(|| {
                    b.edge_weight
                        .partial_cmp(&a.edge_weight)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });

        let prod_hop1_count = hop1_callers
            .iter()
            .filter(|c| {
                !is_caller_test(c)
                    && (matches!(c.edge_kind, EdgeKind::Calls | EdgeKind::Inherits)
                        || (is_type_or_const && c.edge_kind == EdgeKind::Imports))
            })
            .count();

        let mut all_hop1_files: Vec<CallerFileSummary> = all_hop1_map
            .into_iter()
            .map(|((file_path, is_test), grp_map)| {
                let mut groups: Vec<CallerFunctionGroup> = grp_map
                    .into_iter()
                    .map(|(caller_qname, (def_lines, mut call_lines))| {
                        call_lines.sort_unstable();
                        call_lines.dedup();
                        CallerFunctionGroup {
                            caller_qname,
                            def_lines,
                            call_lines,
                        }
                    })
                    .collect();
                groups.sort_by_key(|g| g.call_lines.first().copied().unwrap_or(usize::MAX));
                CallerFileSummary {
                    file_path,
                    is_test,
                    groups,
                }
            })
            .collect();
        all_hop1_files.sort_by(|a, b| {
            a.is_test
                .cmp(&b.is_test)
                .then_with(|| a.file_path.cmp(&b.file_path))
        });

        // Deterministic completeness diagnostic: check `raw_calls_by_callee` for any calls matching
        // `target.name` whose `(file_id, line)` was NOT statically resolved to any symbol!
        let mut resolved_call_sites: HashSet<(i64, usize)> = HashSet::new();
        for e in &self.edges {
            if e.kind == EdgeKind::Calls {
                if let Some(ln) = e.line {
                    resolved_call_sites.insert((e.src_file_id, ln));
                }
            }
        }
        let mut unres_by_file: HashMap<String, Vec<usize>> = HashMap::new();
        if let Some(raw_list) = self.raw_calls_by_callee.get(&target.name) {
            for (fid, _caller, _recv, line) in raw_list {
                if resolved_call_sites.contains(&(*fid, *line)) {
                    continue;
                }
                if let Some(f) = self.files.get(fid) {
                    unres_by_file.entry(f.path.clone()).or_default().push(*line);
                }
            }
        }
        let mut unresolved_same_name: Vec<(String, Vec<usize>)> = unres_by_file
            .into_iter()
            .map(|(path, mut lines)| {
                lines.sort_unstable();
                lines.dedup();
                (path, lines)
            })
            .collect();
        unresolved_same_name.sort_by(|a, b| a.0.cmp(&b.0));
        let coverage = if unresolved_same_name.is_empty() {
            "exact".to_string()
        } else {
            "partial".to_string()
        };

        // 2. Hop-2 callers (reverse callers of non-hub Hop-1 symbols)
        let mut hop2_callers: Vec<ImpactCaller> = Vec::new();
        let mut hop2_sym_ids: HashSet<i64> = HashSet::new();
        let mut hop2_seen: HashSet<(Option<i64>, i64, usize)> = HashSet::new();

        if max_depth >= 2 {
            for h1 in hop1_callers.iter().take(24) {
                let Some(ref h1_sym) = h1.symbol else {
                    continue;
                };
                if is_caller_test(h1) {
                    continue;
                }
                let Some(in_edges) = self.sym_in.get(&h1_sym.id) else {
                    continue;
                };
                if in_edges.len() > 40 {
                    continue;
                }
                for &eidx in in_edges {
                    let e = &self.edges[eidx];
                    if !matches!(e.kind, EdgeKind::Calls | EdgeKind::Inherits) {
                        continue;
                    }
                    let Some(h2_sid) = e.src_symbol_id else {
                        continue;
                    };
                    if h2_sid == target.id || hop1_sym_ids.contains(&h2_sid) {
                        continue;
                    }
                    let Some(h2_sym) = self.symbols.get(&h2_sid) else {
                        continue;
                    };
                    if h2_sym.is_test
                        || self
                            .files
                            .get(&h2_sym.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false)
                    {
                        if test_ids.insert(h2_sid) {
                            tests.push(h2_sym.clone());
                        }
                        continue;
                    }
                    let line = e.line.unwrap_or(h2_sym.start_line);
                    if !hop2_seen.insert((Some(h2_sid), h2_sym.file_id, line)) {
                        continue;
                    }
                    hop2_sym_ids.insert(h2_sid);
                    let w = (h1.edge_weight * e.weight * 0.8).clamp(0.1, 1.0);
                    let call_path = format!(
                        "{}:{}:L{} -> {}",
                        h2_sym.file_path, h2_sym.qualified_name, line, h1.call_path
                    );
                    hop2_callers.push(ImpactCaller {
                        symbol: Some(h2_sym.clone()),
                        file_path: h2_sym.file_path.clone(),
                        line,
                        hop: 2,
                        edge_kind: e.kind,
                        edge_weight: w,
                        relevance: w,
                        call_path,
                    });
                }
            }
        }

        hop2_callers.sort_by(|a, b| {
            b.edge_weight
                .partial_cmp(&a.edge_weight)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });

        // 3. Hop-3 entry-point callers (compact 1-line chains when max_depth >= 3)
        let mut hop3_callers: Vec<ImpactCaller> = Vec::new();
        let mut hop3_sym_ids: HashSet<i64> = HashSet::new();
        let mut hop3_seen: HashSet<(Option<i64>, i64, usize)> = HashSet::new();

        if max_depth >= 3 {
            for h2 in hop2_callers.iter().take(16) {
                let Some(ref h2_sym) = h2.symbol else {
                    continue;
                };
                let Some(in_edges) = self.sym_in.get(&h2_sym.id) else {
                    continue;
                };
                if in_edges.len() > 35 {
                    continue;
                }
                for &eidx in in_edges {
                    let e = &self.edges[eidx];
                    if !matches!(e.kind, EdgeKind::Calls | EdgeKind::Inherits) {
                        continue;
                    }
                    let Some(h3_sid) = e.src_symbol_id else {
                        continue;
                    };
                    if h3_sid == target.id
                        || hop1_sym_ids.contains(&h3_sid)
                        || hop2_sym_ids.contains(&h3_sid)
                    {
                        continue;
                    }
                    let Some(h3_sym) = self.symbols.get(&h3_sid) else {
                        continue;
                    };
                    if h3_sym.is_test
                        || self
                            .files
                            .get(&h3_sym.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false)
                    {
                        continue;
                    }
                    let line = e.line.unwrap_or(h3_sym.start_line);
                    if !hop3_seen.insert((Some(h3_sid), h3_sym.file_id, line)) {
                        continue;
                    }
                    hop3_sym_ids.insert(h3_sid);
                    let w = (h2.edge_weight * e.weight * 0.75).clamp(0.1, 1.0);
                    let call_path = format!(
                        "{}:{} (L{}-{}):L{} -> {}:{}",
                        h3_sym.file_path,
                        h3_sym.qualified_name,
                        h3_sym.start_line,
                        h3_sym.end_line,
                        line,
                        h2_sym.file_path,
                        h2_sym.qualified_name
                    );
                    hop3_callers.push(ImpactCaller {
                        symbol: Some(h3_sym.clone()),
                        file_path: h3_sym.file_path.clone(),
                        line,
                        hop: 3,
                        edge_kind: e.kind,
                        edge_weight: w,
                        relevance: w,
                        call_path,
                    });
                }
            }
        }
        hop3_callers.sort_by(|a, b| {
            b.edge_weight
                .partial_cmp(&a.edge_weight)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });
        hop3_callers.truncate(16);

        // 4. Deeper frontier count (Hop 4+ when max_depth>=3, or Hop 3+ when max_depth==2)
        let frontier_for_deeper: Vec<i64> = if max_depth >= 3 {
            hop3_sym_ids.iter().copied().collect()
        } else if max_depth >= 2 {
            hop2_sym_ids.iter().copied().collect()
        } else {
            hop1_sym_ids.iter().copied().collect()
        };
        let mut deeper_syms: HashSet<i64> = HashSet::new();
        for sid in frontier_for_deeper {
            if let Some(in_edges) = self.sym_in.get(&sid) {
                for &eidx in in_edges {
                    let e = &self.edges[eidx];
                    if matches!(e.kind, EdgeKind::Calls | EdgeKind::Inherits) {
                        if let Some(src_sid) = e.src_symbol_id {
                            if src_sid != target.id
                                && !hop1_sym_ids.contains(&src_sid)
                                && !hop2_sym_ids.contains(&src_sid)
                                && !hop3_sym_ids.contains(&src_sid)
                            {
                                deeper_syms.insert(src_sid);
                            }
                        }
                    }
                }
            }
        }

        // 5. Forward dependencies (direct Calls / Inherits from target)
        let mut forward_deps: Vec<Symbol> = Vec::new();
        let mut fwd_seen: HashSet<i64> = HashSet::new();
        if let Some(out_edges) = self.sym_out.get(&target.id) {
            let mut scored_fwd: Vec<(f64, &Symbol)> = Vec::new();
            for &eidx in out_edges {
                let e = &self.edges[eidx];
                if !matches!(e.kind, EdgeKind::Calls | EdgeKind::Inherits) {
                    continue;
                }
                if let Some(dst_sid) = e.dst_symbol_id {
                    if dst_sid != target.id && fwd_seen.insert(dst_sid) {
                        if let Some(s) = self.symbols.get(&dst_sid) {
                            scored_fwd.push((e.weight, s));
                        }
                    }
                }
            }
            scored_fwd.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            forward_deps = scored_fwd
                .into_iter()
                .take(10)
                .map(|(_, s)| s.clone())
                .collect();
        }

        // 6. Git co-change files for target's file
        let mut cochange_map: HashMap<String, f64> = HashMap::new();
        if let Some(feidxs) = self.file_out.get(&target.file_id) {
            for &eidx in feidxs {
                let e = &self.edges[eidx];
                if e.kind == EdgeKind::CoChange {
                    if let Some(df) = self.files.get(&e.dst_file_id) {
                        let entry = cochange_map.entry(df.path.clone()).or_insert(0.0);
                        if e.weight > *entry {
                            *entry = e.weight;
                        }
                    }
                }
            }
        }
        let mut cochange_files: Vec<(String, f64)> = cochange_map.into_iter().collect();
        cochange_files.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        cochange_files.truncate(6);

        Ok(ImpactReport {
            target,
            coverage,
            unresolved_same_name,
            related_types,
            other_matches,
            hop1_callers,
            prod_hop1_count,
            hop1_truncated: 0,
            all_hop1_files,
            hop2_callers,
            hop2_truncated: 0,
            hop3_callers,
            deeper_count: deeper_syms.len(),
            forward_deps,
            tests,
            cochange_files,
        })
    }

    /// Resolve a batch of slice targets (`path:start-end`, `path:line` -> enclosing function, or `SymbolName`).
    pub fn resolve_slice_specs(&self, specs: &[String]) -> Vec<ResolvedSlice> {
        let mut out = Vec::new();
        for raw in specs {
            let spec = raw.trim();
            if spec.is_empty() {
                continue;
            }
            // Check `path:start-end` or `path:line`
            if let Some((left, right)) = spec.rsplit_once(':') {
                let norm_path = left.replace('\\', "/");
                let r_clean = right.trim_start_matches('L').trim_start_matches('l');
                if let Some((a_s, b_s)) = r_clean.split_once('-') {
                    let b_clean = b_s.trim_start_matches('L').trim_start_matches('l');
                    if let (Ok(a), Ok(b)) = (a_s.parse::<usize>(), b_clean.parse::<usize>()) {
                        let enc = self.find_enclosing_symbol(&norm_path, a);
                        out.push(ResolvedSlice {
                            label: spec.to_string(),
                            file_path: norm_path,
                            start_line: a.max(1),
                            end_line: b.max(a.max(1)),
                            enclosing_symbol: enc.map(|s| {
                                format!("{} (L{}-{})", s.qualified_name, s.start_line, s.end_line)
                            }),
                        });
                        continue;
                    }
                } else if let Ok(line_no) = r_clean.parse::<usize>() {
                    if let Some(enc) = self.find_enclosing_symbol(&norm_path, line_no) {
                        out.push(ResolvedSlice {
                            label: spec.to_string(),
                            file_path: enc.file_path.clone(),
                            start_line: enc.start_line,
                            end_line: enc.end_line,
                            enclosing_symbol: Some(format!(
                                "{} (L{}-{})",
                                enc.qualified_name, enc.start_line, enc.end_line
                            )),
                        });
                    } else {
                        out.push(ResolvedSlice {
                            label: spec.to_string(),
                            file_path: norm_path,
                            start_line: line_no.saturating_sub(10).max(1),
                            end_line: line_no + 15,
                            enclosing_symbol: None,
                        });
                    }
                    continue;
                }
            }

            // Otherwise treat as a symbol query (`Type::method`, `ApiError`, `file:symbol`)
            let hits = self.find_target_symbols(spec);
            if let Some(sym) = hits.first() {
                out.push(ResolvedSlice {
                    label: spec.to_string(),
                    file_path: sym.file_path.clone(),
                    start_line: sym.start_line,
                    end_line: sym.end_line,
                    enclosing_symbol: Some(format!(
                        "{} (L{}-{})",
                        sym.qualified_name, sym.start_line, sym.end_line
                    )),
                });
            }
        }
        out
    }

    fn find_enclosing_symbol(&self, rel_path: &str, line: usize) -> Option<&Symbol> {
        let lower = rel_path.to_ascii_lowercase();
        let file = self
            .files
            .values()
            .find(|f| f.path.to_ascii_lowercase() == lower || f.path.to_ascii_lowercase().ends_with(&lower))?;
        let sids = self.symbols_by_file.get(&file.id)?;
        // Return the narrowest (most specific) symbol enclosing `line`
        sids.iter()
            .filter_map(|id| self.symbols.get(id))
            .filter(|s| s.start_line <= line && line <= s.end_line)
            .min_by_key(|s| s.end_line.saturating_sub(s.start_line))
    }
}

/// Apply hub caps after optional System-1 reranking so the highest-relevance callers survive.
pub fn apply_impact_caps(report: &mut ImpactReport, hop1_cap: usize, hop2_cap: usize) {
    if report.hop1_callers.len() > hop1_cap {
        report.hop1_truncated = report.hop1_callers.len() - hop1_cap;
        report.hop1_callers.truncate(hop1_cap);
    }
    if report.hop2_callers.len() > hop2_cap {
        report.hop2_truncated = report.hop2_callers.len() - hop2_cap;
        report.hop2_callers.truncate(hop2_cap);
    }
}

/// Split identifier/path strings across camelCase, PascalCase, snake_case, and path delimiters.
pub fn tokenize_identifier(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for i in 0..chars.len() {
        let c = chars[i];
        if !c.is_alphanumeric() {
            if cur.len() >= 2 {
                out.push(cur.to_ascii_lowercase());
            }
            cur.clear();
            continue;
        }
        if !cur.is_empty() && c.is_ascii_uppercase() {
            let prev = chars[i - 1];
            let next_is_lower = chars
                .get(i + 1)
                .map(|x| x.is_ascii_lowercase())
                .unwrap_or(false);
            if prev.is_ascii_lowercase() || (prev.is_ascii_uppercase() && next_is_lower) {
                if cur.len() >= 2 {
                    out.push(cur.to_ascii_lowercase());
                }
                cur.clear();
            }
        }
        cur.push(c);
    }
    if cur.len() >= 2 {
        out.push(cur.to_ascii_lowercase());
    }
    out
}

pub fn tokenize_query(task: &str) -> Vec<String> {
    let stop: HashSet<&str> = STOP_WORDS.iter().copied().collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    let mut push_tok = |tok: String| {
        if tok.len() >= 2 && !stop.contains(tok.as_str()) && seen.insert(tok.clone()) {
            out.push(tok);
        }
    };

    for raw in task.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let full = raw.to_ascii_lowercase();
        push_tok(full.clone());
        if let Some(stem) = singular_stem(&full) {
            push_tok(stem);
        }
        for sub in tokenize_identifier(raw) {
            if let Some(stem) = singular_stem(&sub) {
                push_tok(stem);
            }
            push_tok(sub);
        }
    }
    out
}

/// Lightweight English plural-to-singular stemmer so conceptual queries like
/// "circular dependencies" / "forward references" match `CircularDependencyException` / `ForwardReference`.
fn singular_stem(tok: &str) -> Option<String> {
    if tok.len() >= 5 && tok.ends_with("ies") {
        return Some(format!("{}y", &tok[..tok.len() - 3]));
    }
    if tok.len() >= 5 && tok.ends_with("es") && !tok.ends_with("ses") && !tok.ends_with("ees") {
        // e.g. references -> reference, classes -> class (handled below), overrides -> override
        if tok.ends_with("ces") || tok.ends_with("ges") || tok.ends_with("tes") || tok.ends_with("des") || tok.ends_with("ves") {
            return Some(tok[..tok.len() - 1].to_string());
        }
        if tok.ends_with("shes") || tok.ends_with("ches") || tok.ends_with("xes") || tok.ends_with("sses") {
            return Some(tok[..tok.len() - 2].to_string());
        }
    }
    if tok.len() >= 4 && tok.ends_with('s') && !tok.ends_with("ss") && !tok.ends_with("us") && !tok.ends_with("is") {
        return Some(tok[..tok.len() - 1].to_string());
    }
    None
}
