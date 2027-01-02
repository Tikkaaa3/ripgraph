use crate::model::StrCc as _;
use crate::graph::{ResolvedSlice, UnresolvedSliceSpec};
use crate::model::{EdgeKind, FileRecord, ImpactCaller, ImpactDirection, ImpactReport, Language, RankedSymbol, Symbol, SymbolKind};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Xml,
    Markdown,
    Json,
}

impl OutputFormat {
    pub fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "md" | "markdown" => OutputFormat::Markdown,
            "json" => OutputFormat::Json,
            _ => OutputFormat::Xml,
        }
    }
}

/// Conservative token estimator tuned for code (~3.8 chars/token on Claude/Qwen tokenizers).
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    ((text.len() as f64) / 3.8).ceil() as usize
}

/// The chains of one callee, one for each line that calls it, as one: `a.rs:f:L3,9 -> b.rs:g (L1-2)`.
fn with_all_call_lines(chains: &[String]) -> Vec<String> {
    let mut merged: Vec<(&str, String, &str)> = Vec::new();
    let mut seen: HashMap<(&str, &str), usize> = HashMap::new();
    for chain in chains {
        let (from, to) = chain.split_once(" -> ").unwrap_or((chain, ""));
        let (from, line) = from.rsplit_once(":L").unwrap_or((from, ""));
        match seen.get(&(from, to)) {
            Some(&at) => merged[at].1 += &format!(",{line}"),
            None => {
                seen.insert((from, to), merged.len());
                merged.push((from, line.to_string(), to));
            }
        }
    }
    merged.into_iter().map(|(from, lines, to)| format!("{from}:L{lines} -> {to}")).collect()
}

fn xml_escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Read lines `[start_line..=end_line]` (1-based inclusive) with line numbers prefixed.
pub fn extract_code_slice(
    repo_root: &Path,
    rel_path: &str,
    start_line: usize,
    end_line: usize,
    max_lines: usize,
) -> String {
    let abs = repo_root.join(rel_path);
    let Ok(content) = fs::read_to_string(&abs) else {
        return format!("// [unavailable: {}]", rel_path);
    };
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let s = start_line.max(1).min(lines.len());
    let e = end_line.max(s).min(lines.len());
    let capped_e = e.min(s + max_lines.saturating_sub(1));

    let mut out = String::new();
    for idx in s..=capped_e {
        out.push_str(&format!("{}: {}\n", idx, lines[idx - 1]));
    }
    if capped_e < e {
        out.push_str(&format!(
            "// ... ({} more lines truncated; full range L{}-L{})\n",
            e - capped_e,
            s,
            e
        ));
    }
    out
}

/// Smart OOP-aware slice extractor: for large Class/Interface/Trait/Struct symbols spanning more than
/// `skeleton_threshold` lines (common in TS/Java/C# where a class spans 200-1500 lines), emit a compact
/// class skeleton (class header + field declarations + method/constructor signatures with exact line numbers)
/// instead of dumping 70 raw lines of boilerplate that starve other relevant symbols out of the token budget.
fn extract_symbol_slice(
    repo_root: &Path,
    sym: &Symbol,
    max_lines: usize,
    skeleton_threshold: usize,
    skeleton_max_lines: usize,
) -> String {
    let line_span = sym.end_line.saturating_sub(sym.start_line) + 1;
    let is_container = matches!(
        sym.kind,
        SymbolKind::Class | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Struct
    );
    if !is_container || line_span <= skeleton_threshold {
        return extract_code_slice(repo_root, &sym.file_path, sym.first_line(), sym.end_line, max_lines);
    }

    let abs = repo_root.join(&sym.file_path);
    let Ok(content) = fs::read_to_string(&abs) else {
        return format!("// [unavailable: {}]", sym.file_path);
    };
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let s = sym.start_line.max(1).min(lines.len());
    let e = sym.end_line.max(s).min(lines.len());

    let is_python = sym.file_path.ends_with(".py");
    let class_indent = lines[s - 1].len() - lines[s - 1].trim_start().len();

    let mut picked: Vec<usize> = Vec::new();
    // Always include opening header + top fields/docstring (up to 10 lines or until first method/constructor)
    let header_cap = (s + if is_python { 6 } else { 9 }).min(e);
    for idx in s..=header_cap {
        let trimmed = lines[idx - 1].trim();
        if idx > s
            && (trimmed.starts_with("constructor(")
                || trimmed.starts_with("def ")
                || trimmed.starts_with("async def ")
                || trimmed.starts_with("public ")
                || trimmed.starts_with("protected ")
                || trimmed.starts_with("async ")
                || trimmed.starts_with("get ")
                || trimmed.starts_with("set "))
            && trimmed.contains('(')
        {
            break;
        }
        picked.push(idx);
    }

    // Scan remaining class lines for fields & member/method/constructor signatures
    let scan_start = picked.last().copied().unwrap_or(s) + 1;
    let mut skipped_members = 0usize;
    let mut in_py_init = false;
    let mut py_init_indent = 0usize;
    let mut py_init_attrs = 0usize;
    for idx in scan_start..=e {
        let raw = lines[idx - 1];
        let indent = raw.len() - raw.trim_start().len();
        let trimmed = raw.trim();
        if is_python {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let rel_indent = indent.saturating_sub(class_indent);
            let is_member_indent = (1..=8).contains(&rel_indent);
            if is_member_indent
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class ")
                    || trimmed.starts_with("@property")
                    || trimmed.starts_with("@classmethod")
                    || trimmed.starts_with("@staticmethod")
                    || trimmed.starts_with("@cached_property"))
            {
                in_py_init = trimmed.starts_with("def __init__(");
                py_init_indent = indent;
                if picked.len() < skeleton_max_lines {
                    picked.push(idx);
                } else {
                    skipped_members += 1;
                }
                continue;
            }
            if in_py_init {
                if indent <= py_init_indent {
                    in_py_init = false;
                } else if trimmed.starts_with("self.")
                    && trimmed.contains('=')
                    && !trimmed.contains("==")
                    && py_init_attrs < 6
                    && picked.len() < skeleton_max_lines
                {
                    picked.push(idx);
                    py_init_attrs += 1;
                }
            }
            continue;
        }

        // Class-level members in TS/Java/C#/Rust sit at shallow indentation (1..=6 spaces or 1 tab)
        let is_shallow = (1..=6).contains(&indent) || raw.starts_with('\t');
        if !is_shallow || trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('*') {
            continue;
        }
        let is_control = trimmed.starts_with("if ")
            || trimmed.starts_with("if(")
            || trimmed.starts_with("for ")
            || trimmed.starts_with("for(")
            || trimmed.starts_with("while ")
            || trimmed.starts_with("switch ")
            || trimmed.starts_with("catch")
            || trimmed.starts_with("return ")
            || trimmed.starts_with("throw ")
            || trimmed.starts_with("const ")
            || trimmed.starts_with("let ")
            || trimmed.starts_with("this.")
            || trimmed.starts_with("await ");
        if is_control {
            continue;
        }
        let looks_like_member = trimmed.starts_with("public ")
            || trimmed.starts_with("private ")
            || trimmed.starts_with("protected ")
            || trimmed.starts_with("static ")
            || trimmed.starts_with("readonly ")
            || trimmed.starts_with("async ")
            || trimmed.starts_with("abstract ")
            || trimmed.starts_with("constructor(")
            || trimmed.starts_with("get ")
            || trimmed.starts_with("set ")
            || trimmed.starts_with("pub ")
            || trimmed.starts_with("fn ");
        if looks_like_member {
            if picked.len() < skeleton_max_lines {
                picked.push(idx);
            } else {
                skipped_members += 1;
            }
        }
    }

    let mut out = String::new();
    for idx in picked {
        out.push_str(&format!("{}: {}\n", idx, lines[idx - 1]));
    }
    if skipped_members > 0 {
        out.push_str(&format!(
            "// ... (+{} more members; compact skeleton of L{}-L{}, use `ripgraph slice` for specific methods)\n",
            skipped_members, s, e
        ));
    } else {
        out.push_str(&format!(
            "// [compact class skeleton of L{}-L{}; use `ripgraph slice` for specific method bodies]\n",
            s, e
        ));
    }
    out
}

/// Strip internal parser marker prefixes (`@nested ` / `@escaping ` / `@overloads:4 `) when displaying a signature.
pub(crate) fn display_signature(sig: &str) -> &str {
    let (_, sig) = crate::model::split_overloads(sig);
    sig.strip_prefix("@nested ")
        .or_else(|| sig.strip_prefix("@escaping "))
        .unwrap_or(sig)
}

/// Symbols listed per file in a `ripgraph map` skeleton.
pub const MAP_SKELETON_SYMBOLS: usize = 16;

/// AST-only skeleton (signatures + line numbers, zero implementation bodies) of one file for
/// `ripgraph map`, built from that file's symbols fed in ascending `start_line` order: the first
/// `MAP_SKELETON_SYMBOLS` top-level ones are rendered, the rest only counted.
#[derive(Default)]
pub struct FileSkeleton {
    out: String,
    top_level: usize,
}

impl FileSkeleton {
    pub fn push(&mut self, start_line: usize, end_line: usize, exported: bool, signature: &str) {
        if crate::model::is_nested_sig(signature) {
            return;
        }
        self.top_level += 1;
        if self.top_level > MAP_SKELETON_SYMBOLS {
            return;
        }
        let exp = if exported { "" } else { "[internal] " };
        let clean_sig = display_signature(signature);
        let sig = if clean_sig.chars().count() > 95 {
            let cut: String = clean_sig.chars().take(92).collect();
            format!("{}...", cut)
        } else {
            clean_sig.to_string()
        };
        self.out.push_str(&format!("L{}-{}: {}{}\n", start_line, end_line, exp, sig));
    }

    pub fn finish(mut self) -> String {
        if self.top_level > MAP_SKELETON_SYMBOLS {
            self.out.push_str(&format!(
                "// ... (+{} more symbols)\n",
                self.top_level - MAP_SKELETON_SYMBOLS
            ));
        }
        self.out
    }
}

pub fn pack_query_result(
    repo_root: &Path,
    repo_name: &str,
    task: &str,
    classifier_used: &str,
    ranked: &[RankedSymbol],
    call_paths: &[String],
    budget_tokens: usize,
    format: OutputFormat,
) -> String {
    let budget = budget_tokens.max(300);

    if format == OutputFormat::Json {
        let mut items = Vec::new();
        let mut used = 80usize;
        for (i, r) in ranked.iter().enumerate() {
            let mode = if i < 4 { "full" } else { "signature" };
            let content = if mode == "full" {
                extract_code_slice(
                    repo_root,
                    &r.symbol.file_path,
                    r.symbol.start_line,
                    r.symbol.end_line,
                    70,
                )
            } else {
                format!(
                    "L{}-{}: {}",
                    r.symbol.start_line,
                    r.symbol.end_line,
                    display_signature(&r.symbol.signature)
                )
            };
            let t = estimate_tokens(&content) + 30;
            if used + t > budget && !items.is_empty() {
                break;
            }
            used += t;
            items.push(json!({
                "path": r.symbol.file_path,
                "symbol": r.symbol.qualified_name,
                "kind": r.symbol.kind.as_str(),
                "lines": format!("{}-{}", r.symbol.start_line, r.symbol.end_line),
                "relevance": (r.relevance * 100.0).round() / 100.0,
                "mode": mode,
                "content": content,
            }));
        }
        return serde_json::to_string_pretty(&json!({
            "repo": repo_name,
            "query": task,
            "classifier": classifier_used,
            "budget_tokens": budget,
            "used_tokens": used,
            "call_paths": call_paths.iter().take(10).collect::<Vec<_>>(),
            "items": items,
        }))
        .unwrap_or_default();
    }

    let reserve = 70usize;
    let hard_limit = budget.saturating_sub(reserve);
    let mut body = String::new();
    let mut used = 0usize;

    // 1. Compact call paths connecting top hits
    if !call_paths.is_empty() {
        let mut cp_block = if format == OutputFormat::Xml {
            "<call_paths>\n".to_string()
        } else {
            "### Call Paths\n".to_string()
        };
        for p in call_paths.iter().take(8) {
            if format == OutputFormat::Xml {
                cp_block.push_str(&format!("  {}\n", p));
            } else {
                cp_block.push_str(&format!("- `{}`\n", p));
            }
        }
        if format == OutputFormat::Xml {
            cp_block.push_str("</call_paths>\n\n");
        } else {
            cp_block.push('\n');
        }
        let cp_toks = estimate_tokens(&cp_block);
        if used + cp_toks <= hard_limit / 3 {
            body.push_str(&cp_block);
            used += cp_toks;
        }
    }

    // 2. Budget-driven pointer-first code slices: emit up to 5 high-relevance slices (within 65% of budget)
    //    with a strict relevance floor and file-first diversity: when >= 3 distinct high-relevance files exist,
    //    cap to 1 full slice per file so sibling subsystems/files in the same crate or directory all appear on Turn 1.
    let max_full = if budget >= 3500 { 6 } else { 5 };
    let max_lines = if budget >= 3500 { 65 } else { 55 };
    let skel_max_lines = 22usize;
    let full_budget_cap = (hard_limit * 65) / 100;
    let distinct_hi_files: HashSet<&str> = ranked
        .iter()
        .filter(|r| r.relevance >= 0.50)
        .map(|r| r.symbol.file_path.as_str())
        .collect();
    let max_per_file_full = if distinct_hi_files.len() >= 3 { 1 } else { 2 };
    let mut shown_sym_ids: HashSet<i64> = HashSet::new();
    let mut per_file_full: HashMap<&str, usize> = HashMap::new();
    let mut per_name_full: HashMap<&str, usize> = HashMap::new();
    let mut per_dir_nonexact: HashMap<&str, usize> = HashMap::new();

    for r in ranked.iter() {
        let shown_count = shown_sym_ids.len();
        if shown_count >= max_full {
            break;
        }
        let is_exact = r.reason == "exact_symbol";
        // Relevance floor: keep full code slices crisp and avoid dumping weak tail hits
        if !is_exact && ((shown_count >= 2 && r.relevance < 0.50) || (shown_count >= 1 && r.relevance < 0.35)) {
            continue;
        }
        // Exempt explicitly named exact_symbol matches from the 1-per-file cap (allow up to 3)
        // so multi-symbol queries like `Apps.populate lazy_model_operation do_pending_operations` pack all named methods.
        let file_cap = if is_exact { 3 } else { max_per_file_full };
        if *per_file_full.get(r.symbol.file_path.as_str()).unwrap_or(&0) >= file_cap {
            continue;
        }
        // Prevent sibling subclasses defining the same method name (`references_model`) from taking multiple full slots
        if *per_name_full.get(r.symbol.name.as_str()).unwrap_or(&0) >= 1 {
            continue;
        }
        let dir = r
            .symbol
            .file_path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        if !is_exact && *per_dir_nonexact.get(dir).unwrap_or(&0) >= 4 {
            continue;
        }
        let slice = extract_symbol_slice(repo_root, &r.symbol, max_lines, 40, skel_max_lines);
        let block = if format == OutputFormat::Xml {
            format!(
                "<symbol path=\"{}\" lines=\"{}-{}\" name=\"{}\" rel=\"{:.2}\">\n{}</symbol>\n\n",
                xml_escape_attr(&r.symbol.file_path),
                r.symbol.start_line,
                r.symbol.end_line,
                xml_escape_attr(&r.symbol.qualified_name),
                r.relevance,
                slice
            )
        } else {
            format!(
                "### `{}` L{}-{} (`{}` · rel {:.2})\n```\n{}```\n\n",
                r.symbol.file_path,
                r.symbol.start_line,
                r.symbol.end_line,
                r.symbol.qualified_name,
                r.relevance,
                slice
            )
        };
        let toks = estimate_tokens(&block);
        let fits = if shown_sym_ids.len() < 2 {
            used + toks <= hard_limit
        } else {
            used + toks <= full_budget_cap
        };
        if fits {
            body.push_str(&block);
            used += toks;
            shown_sym_ids.insert(r.symbol.id);
            *per_file_full.entry(r.symbol.file_path.as_str()).or_insert(0) += 1;
            *per_name_full.entry(r.symbol.name.as_str()).or_insert(0) += 1;
            if !is_exact {
                *per_dir_nonexact.entry(dir).or_insert(0) += 1;
            }
        } else if used == 0 {
            let allowed_chars = (hard_limit as f64 * 3.3) as usize;
            let trimmed: String = block.chars().take(allowed_chars).collect();
            body.push_str(&trimmed);
            if format == OutputFormat::Xml && !body.ends_with("</symbol>\n") {
                body.push_str("\n</symbol>\n");
            }
            used = estimate_tokens(&body);
            shown_sym_ids.insert(r.symbol.id);
            *per_file_full.entry(r.symbol.file_path.as_str()).or_insert(0) += 1;
            break;
        } else {
            // Try a smaller next symbol instead of aborting early if this symbol was huge
            continue;
        }
    }

    // Track already-shown line ranges per file so nested children (e.g. `Class::constructor` L14-14
    // inside already-shown `Class` L13-15) never duplicate content or waste `<related_symbols>` slots.
    let shown_ranges: Vec<(&str, usize, usize)> = ranked
        .iter()
        .filter(|r| shown_sym_ids.contains(&r.symbol.id))
        .map(|r| (r.symbol.file_path.as_str(), r.symbol.start_line, r.symbol.end_line))
        .collect();

    // 3. Compact 1-line signatures ONLY for remaining relevant symbols (diversified by file, name & dir)
    let mut per_file_rel: HashMap<&str, usize> = HashMap::new();
    let mut per_name_rel: HashMap<&str, usize> = HashMap::new();
    let mut per_dir_rel_nonexact: HashMap<&str, usize> = HashMap::new();
    let mut remaining: Vec<&RankedSymbol> = Vec::new();
    for r in ranked.iter() {
        if shown_sym_ids.contains(&r.symbol.id) {
            continue;
        }
        if shown_ranges.iter().any(|&(fp, sl, el)| {
            fp == r.symbol.file_path.as_str()
                && r.symbol.start_line >= sl
                && r.symbol.end_line <= el
        }) {
            continue;
        }
        if remaining.len() >= 5 && r.relevance < 0.12 {
            continue;
        }
        let is_exact = r.reason == "exact_symbol";
        if !is_exact && *per_file_rel.get(r.symbol.file_path.as_str()).unwrap_or(&0) >= 2 {
            continue;
        }
        if !is_exact && *per_name_rel.get(r.symbol.name.as_str()).unwrap_or(&0) >= 2 {
            continue;
        }
        let dir = r
            .symbol
            .file_path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        if !is_exact && *per_dir_rel_nonexact.get(dir).unwrap_or(&0) >= 6 {
            continue;
        }
        *per_file_rel.entry(r.symbol.file_path.as_str()).or_insert(0) += 1;
        *per_name_rel.entry(r.symbol.name.as_str()).or_insert(0) += 1;
        if !is_exact {
            *per_dir_rel_nonexact.entry(dir).or_insert(0) += 1;
        }
        remaining.push(r);
        if remaining.len() >= 20 {
            break;
        }
    }
    if !remaining.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            "<related_symbols>\n".to_string()
        } else {
            "### Related Symbols\n".to_string()
        };
        for r in remaining {
            let clean_sig = display_signature(&r.symbol.signature);
            let sig = if clean_sig.chars().count() > 115 {
                let cut: String = clean_sig.chars().take(112).collect();
                format!("{}...", cut)
            } else {
                clean_sig.to_string()
            };
            let line = format!(
                "  {}:L{}-{} | {} (rel {:.2}) | {}\n",
                r.symbol.file_path,
                r.symbol.start_line,
                r.symbol.end_line,
                r.symbol.qualified_name,
                r.relevance,
                sig
            );
            if used + estimate_tokens(&sec) + estimate_tokens(&line) + 18 > hard_limit {
                break;
            }
            sec.push_str(&line);
        }
        if format == OutputFormat::Xml {
            sec.push_str("</related_symbols>\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            body.push_str(&sec);
        }
    }

    if body.is_empty() {
        body.push_str(
            "<!-- No matching symbols found in the code graph. Try `ripgraph map` for structure, or `rg` for exact string literals / non-code files. -->\n",
        );
    }

    let confidence = if ranked.is_empty() {
        "none"
    } else if ranked.iter().any(|r| r.reason == "exact_symbol") {
        "high"
    } else if ranked
        .first()
        .map(|r| r.reason == "fts5_body_match")
        .unwrap_or(false)
    {
        "low"
    } else {
        "medium"
    };

    let final_used = estimate_tokens(&body) + 38;
    if format == OutputFormat::Xml {
        format!(
            "<context_pack repo=\"{}\" query=\"{}\" classifier=\"{}\" confidence=\"{}\" budget=\"{}\" used_tokens=\"{}\">\n{}</context_pack>\n",
            xml_escape_attr(repo_name),
            xml_escape_attr(task),
            xml_escape_attr(classifier_used),
            confidence,
            budget,
            final_used,
            body
        )
    } else {
        format!(
            "## ripgraph Context Pack (`{}` · classifier: `{}` · confidence: `{}` · {}/{} tok)\nQuery: `{}`\n\n{}",
            repo_name, classifier_used, confidence, final_used, budget, task, body
        )
    }
}

/// The calls of that name that no link explains, so that an answer has no blind spot. When the
/// classifier ran, each site says `[likely 0.94]` or `[unlikely 0.42]`. What is not shown is counted.
fn open_call_sites(report: &ImpactReport, format: OutputFormat, room: usize) -> String {
    let total_unres: usize = report
        .unresolved_same_name
        .iter()
        .map(|(_, ls)| ls.len())
        .sum();
    let verdict_map: HashMap<(&str, usize), (bool, f64)> = report
        .unresolved_verdicts
        .iter()
        .map(|v| ((v.file_path.as_str(), v.line), (v.likely_match, v.score)))
        .collect();
    let likely_cnt = report
        .unresolved_verdicts
        .iter()
        .filter(|v| v.likely_match)
        .count();
    let note_attr = if !verdict_map.is_empty() {
        format!(
            "Laya disambiguated {} likely match(es) out of {} untyped calls to '{}'",
            likely_cnt, total_unres, report.target.name
        )
    } else {
        format!(
            "calls to '{}' with dynamically/untyped receiver; inspect if relevant",
            report.target.name
        )
    };
    let mut sec = if format == OutputFormat::Xml {
        format!(
            "<unresolved_same_name count=\"{}\" note=\"{}\">\n",
            total_unres,
            xml_escape_attr(&note_attr)
        )
    } else {
        format!(
            "### Unresolved Same-Name Calls (`{}` · {} sites)\n",
            report.target.name, total_unres
        )
    };
    let files = report.unresolved_same_name.len();
    let most = if report.full { files } else { 20 };
    let mut used = estimate_tokens(&sec);
    for (at, (path, lines)) in report.unresolved_same_name.iter().enumerate() {
        let ls: Vec<String> = lines
            .iter()
            .map(|l| {
                if let Some(&(likely, sc)) = verdict_map.get(&(path.as_str(), *l)) {
                    format!(
                        "L{} [{} {:.2}]",
                        l,
                        if likely { "likely" } else { "unlikely" },
                        sc
                    )
                } else {
                    format!("L{}", l)
                }
            })
            .collect();
        let row = format!("  {}: {}\n", path, ls.join(", "));
        used += estimate_tokens(&row);
        if at == most || used + 40 > room {
            let has_all = if report.full { "a larger --budget" } else { "--full" };
            sec += &format!("  ... (+{} more files; {has_all} or --format json has all)\n", files - at);
            break;
        }
        sec.push_str(&row);
    }
    if format == OutputFormat::Xml {
        sec.push_str("</unresolved_same_name>\n\n");
    } else {
        sec.push('\n');
    }
    sec
}

/// The JSON answer of `impact`, the same for one name and for each name of `--stdin`.
pub(crate) fn impact_json(report: &ImpactReport, classifier_used: &str, budget: usize, direction: ImpactDirection) -> serde_json::Value {
    let mut answer = json!({
        "classifier": classifier_used,
        "budget_tokens": budget,
        "report": report,
    });
    if direction != ImpactDirection::Callees && report.callers_unknown() {
        answer["callers"] = json!("unknown");
    }
    answer
}

/// The callers of a later step for `--full`, a line for each file. What does not fit in `room` is counted.
fn callers_by_file(hop: usize, callers: &[ImpactCaller], test_files: &HashSet<&str>, format: OutputFormat, room: usize) -> String {
    let mut files: BTreeMap<(bool, &str), Vec<String>> = BTreeMap::new();
    for c in callers {
        let name = c.symbol.as_ref().map_or("<module>", |s| &s.qualified_name);
        files.entry((test_files.contains(c.file_path.as_str()), &c.file_path)).or_default().push(format!("{name} L{}", c.line));
    }
    if files.is_empty() {
        return String::new();
    }
    let is_xml = format == OutputFormat::Xml;
    let tests = files.keys().filter(|(is_test, _)| *is_test).count();
    let mut out = match is_xml {
        true => format!("<hop{hop}_callers total=\"{}\" files=\"{}\" test_files=\"{tests}\">\n", callers.len(), files.len()),
        false => format!("### Hop {hop} Callers ({} in {} files, {tests} of them tests)\n", callers.len(), files.len()),
    };
    let mut used = estimate_tokens(&out);
    for (at, ((is_test, path), names)) in files.iter().enumerate() {
        let line = format!("  {path}{}: {}\n", if *is_test { " [test]" } else { "" }, names.join(", "));
        used += estimate_tokens(&line);
        if used + 40 > room {
            out += &format!("  ... (+{} more files; a larger --budget or --format json has all)\n", files.len() - at);
            break;
        }
        out += &line;
    }
    out += &if is_xml { format!("</hop{hop}_callers>\n\n") } else { "\n".to_string() };
    out
}

pub fn pack_impact_result(
    repo_root: &Path,
    report: &ImpactReport,
    classifier_used: &str,
    budget_tokens: usize,
    format: OutputFormat,
    include_tests: bool,
    direction: ImpactDirection,
) -> String {
    let budget = budget_tokens.max(400);
    if format == OutputFormat::Json {
        return serde_json::to_string_pretty(&impact_json(report, classifier_used, budget, direction)).unwrap_or_default();
    }

    // The lists of `--full` say how long they are, also when nothing of them fits.
    let reserve = if report.full { 190 } else { 90 };
    let hard_limit = budget.saturating_sub(reserve);
    let mut body = String::new();
    let mut used = 0usize;
    let show_callers = direction != ImpactDirection::Callees;
    let callers_unknown = show_callers && report.callers_unknown();
    if callers_unknown {
        // `prod_hop1="0"` reads like a result.
        let sites: usize = report.unresolved_same_name.iter().map(|(_, lines)| lines.len()).sum();
        let mut sec = match (sites, report.coverage_note.as_str()) {
            (0, "") => "No caller was proven, which is not the same as no callers.\n\n".to_string(),
            (0, note) => format!("No caller was proven, which is not the same as no callers: {note}.\n\n"),
            _ => format!("No caller was proven, which is not the same as no callers. Possible call sites ({sites}):\n\n"),
        };
        if sites > 0 {
            sec.push_str(&open_call_sites(report, format, hard_limit / 3));
        }
        used += estimate_tokens(&sec);
        body.push_str(&sec);
    }

    // 1. Hop 0: Target code slice (compact class skeleton for large OOP classes > 65 lines)
    let target_slice = extract_symbol_slice(repo_root, &report.target, 75, 65, 42);
    let target_block = if format == OutputFormat::Xml {
        format!(
            "<target path=\"{}\" symbol=\"{}\" lines=\"{}-{}\">\n{}</target>\n\n",
            xml_escape_attr(&report.target.file_path),
            xml_escape_attr(&report.target.qualified_name),
            report.target.start_line,
            report.target.end_line,
            target_slice
        )
    } else {
        format!(
            "### Hop 0 Target: `{}` (`{}` L{}-{})\n```\n{}```\n\n",
            report.target.qualified_name,
            report.target.file_path,
            report.target.start_line,
            report.target.end_line,
            target_slice
        )
    };
    let t_toks = estimate_tokens(&target_block);
    if t_toks <= hard_limit {
        body.push_str(&target_block);
        used += t_toks;
    } else {
        let allowed_chars = (hard_limit as f64 * 3.0) as usize;
        let trimmed: String = target_block.chars().take(allowed_chars).collect();
        body.push_str(&trimmed);
        if format == OutputFormat::Xml && !body.ends_with("</target>\n") {
            body.push_str("\n</target>\n");
        }
        used = estimate_tokens(&body);
    }

    // 1a. Related signature types (e.g. `enum ApiError` variants right on Turn 1!)
    if !report.related_types.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            "<related_types>\n".to_string()
        } else {
            "### Related Signature Types\n".to_string()
        };
        let type_budget = (hard_limit.saturating_sub(used)) * 22 / 100;
        let mut sec_used = estimate_tokens(&sec);
        let mut added = false;

        for ty in &report.related_types {
            let line_span = ty.end_line.saturating_sub(ty.start_line) + 1;
            let item = if line_span <= 42 {
                let code = extract_code_slice(repo_root, &ty.file_path, ty.start_line, ty.end_line, 42);
                if format == OutputFormat::Xml {
                    format!(
                        "  <type path=\"{}\" name=\"{}\" lines=\"{}-{}\">\n{}  </type>\n",
                        xml_escape_attr(&ty.file_path),
                        xml_escape_attr(&ty.qualified_name),
                        ty.start_line,
                        ty.end_line,
                        code
                    )
                } else {
                    format!(
                        "- `{}` (`{}` L{}-{})\n```\n{}```\n",
                        ty.qualified_name, ty.file_path, ty.start_line, ty.end_line, code
                    )
                }
            } else {
                format!(
                    "  {}:L{}-{} | {} | {}\n",
                    ty.file_path,
                    ty.start_line,
                    ty.end_line,
                    ty.qualified_name,
                    display_signature(&ty.signature)
                )
            };
            let it = estimate_tokens(&item);
            if sec_used + it <= type_budget && used + sec_used + it + 15 <= hard_limit {
                sec.push_str(&item);
                sec_used += it;
                added = true;
            }
        }
        if format == OutputFormat::Xml {
            sec.push_str("</related_types>\n\n");
        } else {
            sec.push('\n');
        }
        if added && used + estimate_tokens(&sec) <= hard_limit {
            used += estimate_tokens(&sec);
            body.push_str(&sec);
        }
    }

    // 1b. Other symbols sharing the same name across layers (including camelCase <-> snake_case)
    if !report.other_matches.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            "<other_matches>\n".to_string()
        } else {
            "### Other Same-Name Symbols Across Layers\n".to_string()
        };
        for (idx, m) in report.other_matches.iter().enumerate() {
            let count_str = report
                .other_match_counts
                .get(idx)
                .map(|(p, t)| format!(" ({}, {} prod / {} test)", m.kind.as_str(), p, t))
                .unwrap_or_else(|| format!(" ({})", m.kind.as_str()));
            sec.push_str(&format!(
                "  {}:L{}-{} | {}{} | {}\n",
                m.file_path,
                m.start_line,
                m.end_line,
                m.qualified_name,
                count_str,
                display_signature(&m.signature)
            ));
        }
        if !report.more_matches.is_empty() {
            let more: usize = report.more_matches.iter().map(|(_, count)| count).sum();
            let files: Vec<String> = report.more_matches.iter().take(6).map(|(path, count)| format!("{path} ({count})")).collect();
            let rest = if report.more_matches.len() > 6 { ", .." } else { "" };
            sec.push_str(&format!("  +{more} more in {} files: {}{rest}\n", report.more_matches.len(), files.join(", ")));
        }
        if format == OutputFormat::Xml {
            sec.push_str("</other_matches>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    let show_forward_chains = direction != ImpactDirection::Callers;

    // 1c. Exhaustive `<all_caller_files>` grouped by enclosing function + definition line range.
    //     Always list ALL production files first; on large hubs (>6 test files), compact `[test]`
    //     files into 1-line summaries (capped at 8 files unless `include_tests` is true) and cap
    //     section budget so `<hop1_callers>` production snippets always fit on Turn 1!
    // Call sites and subclasses answer different questions, so a class that only extends or
    // implements the target is listed once, compactly, in `<subclasses>` (1c-sub), not here.
    let call_files: Vec<crate::model::CallerFileSummary> = report
        .all_hop1_files
        .iter()
        .filter_map(|f| {
            let groups: Vec<crate::model::CallerFunctionGroup> = f
                .groups
                .iter()
                .filter(|g| !g.call_lines.is_empty())
                .cloned()
                .collect();
            (!groups.is_empty()).then(|| crate::model::CallerFileSummary {
                file_path: f.file_path.clone(),
                is_test: f.is_test,
                groups,
            })
        })
        .collect();
    if show_callers && !call_files.is_empty() {
        let total_sites: usize = call_files
            .iter()
            .flat_map(|f| f.groups.iter())
            .map(|g| g.call_lines.len())
            .sum();
        let prod_file_count = call_files.iter().filter(|f| !f.is_test).count();
        let test_file_count = call_files.len().saturating_sub(prod_file_count);
        let compact_tests = !include_tests && prod_file_count > 0 && test_file_count > 6;
        let max_compact_test_files = 8usize;

        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<all_caller_files total_files=\"{}\" prod_files=\"{}\" test_files=\"{}\" total_sites=\"{}\" coverage=\"{}\">\n",
                call_files.len(),
                prod_file_count,
                test_file_count,
                total_sites,
                xml_escape_attr(&report.coverage)
            )
        } else {
            format!(
                "### All Resolved Direct Caller Files ({} files: {} prod, {} test, {} call sites · coverage: {})\n",
                call_files.len(),
                prod_file_count,
                test_file_count,
                total_sites,
                report.coverage
            )
        };
        // Reserve room for <hop1_callers> snippets & Hop 2/3 when there are many files,
        // while still guaranteeing production files fit up to 62% of remaining budget.
        let prod_sec_cap = (hard_limit.saturating_sub(used)) * 62 / 100;
        let total_sec_cap = if include_tests {
            hard_limit.saturating_sub(used)
        } else {
            (hard_limit.saturating_sub(used)) * 52 / 100
        };
        let mut listed_prod = 0usize;
        let mut listed_test = 0usize;
        let mut omitted_test_sites = 0usize;
        let max_import_only_files = 28usize;
        let mut import_only_shown = 0usize;

        for f in &call_files {
            let tag = if f.is_test { " [test]" } else { "" };
            let is_import_only = f.groups.len() == 1 && f.groups[0].caller_qname == "<import>";
            let sec_cap = if !f.is_test { prod_sec_cap } else { total_sec_cap };

            if f.is_test && compact_tests {
                let file_sites: usize = f.groups.iter().map(|g| g.call_lines.len()).sum();
                if listed_test >= max_compact_test_files {
                    omitted_test_sites += file_sites;
                    continue;
                }
                let mut sample_lines: Vec<String> = f
                    .groups
                    .iter()
                    .flat_map(|g| g.call_lines.iter())
                    .take(5)
                    .map(|l| format!("L{}", l))
                    .collect();
                if file_sites > 5 {
                    sample_lines.push(format!("+{}", file_sites - 5));
                }
                let compact = format!(
                    "  {} [test] ({} sites: {}){}\n",
                    f.file_path,
                    file_sites,
                    sample_lines.join(", "),
                    if f.groups.iter().any(|g| g.name_only) { " [match=name]" } else { "" }
                );
                if estimate_tokens(&sec) + estimate_tokens(&compact) + 25 > sec_cap
                    || used + estimate_tokens(&sec) + estimate_tokens(&compact) + 25 > hard_limit
                {
                    omitted_test_sites += file_sites;
                    continue;
                }
                sec.push_str(&compact);
                listed_test += 1;
                continue;
            }

            if is_import_only {
                if import_only_shown >= max_import_only_files {
                    continue;
                }
                let lines: Vec<String> = f.groups[0]
                    .call_lines
                    .iter()
                    .map(|l| format!("L{}", l))
                    .collect();
                let compact = format!("  {}{} (import {})\n", f.file_path, tag, lines.join(", "));
                if estimate_tokens(&sec) + estimate_tokens(&compact) + 25 > sec_cap
                    || used + estimate_tokens(&sec) + estimate_tokens(&compact) + 25 > hard_limit
                {
                    if f.is_test {
                        omitted_test_sites += f.groups[0].call_lines.len();
                        continue;
                    }
                    break;
                }
                sec.push_str(&compact);
                import_only_shown += 1;
                if f.is_test {
                    listed_test += 1;
                } else {
                    listed_prod += 1;
                }
                continue;
            }

            let header = format!("  {}{}\n", f.file_path, tag);
            if estimate_tokens(&sec) + estimate_tokens(&header) + 25 > sec_cap
                || used + estimate_tokens(&sec) + estimate_tokens(&header) + 25 > hard_limit
            {
                if f.is_test {
                    omitted_test_sites += f.groups.iter().map(|g| g.call_lines.len()).sum::<usize>();
                    continue;
                }
                break;
            }
            sec.push_str(&header);
            if f.is_test {
                listed_test += 1;
            } else {
                listed_prod += 1;
            }
            for (at, g) in f.groups.iter().enumerate() {
                let def_str = match g.def_lines {
                    Some((s, e)) => format!(" (L{}-{})", s, e),
                    None => String::new(),
                };
                let lines: Vec<String> = g.call_lines.iter().map(|l| format!("L{}", l)).collect();
                // `[match=name]`: linked by name only (unique/low-conf global match), not by an
                // import, receiver type or same-file scope.
                let row = format!(
                    "    {}{}: {}{}{}\n",
                    g.caller_qname,
                    def_str,
                    lines.join(", "),
                    if g.name_only { " [match=name]" } else { "" },
                    if g.recursive { " [recursive]" } else { "" }
                );
                if estimate_tokens(&sec) + estimate_tokens(&row) + 20 > sec_cap
                    || used + estimate_tokens(&sec) + estimate_tokens(&row) + 20 > hard_limit
                {
                    sec.push_str(&format!("    ... (+{} more functions; a larger --budget has them)\n", f.groups.len() - at));
                    break;
                }
                sec.push_str(&row);
            }
        }
        let omitted_prod = prod_file_count.saturating_sub(listed_prod);
        let omitted_test = test_file_count.saturating_sub(listed_test);
        if omitted_prod > 0 {
            sec.push_str(&format!("  ... (+{} more prod files)\n", omitted_prod));
        }
        if omitted_test > 0 {
            sec.push_str(&format!(
                "  ... (+{} more test files, {} sites; pass --include-tests for full test listing)\n",
                omitted_test, omitted_test_sites
            ));
        }
        if format == OutputFormat::Xml {
            sec.push_str("</all_caller_files>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 1c-sub. `<subclasses>`: every class that extends or implements the target, one line each
    //         (production first). Capped so the call-site snippets below still fit.
    let subclasses: Vec<(&str, bool, &crate::model::CallerFunctionGroup)> = report
        .all_hop1_files
        .iter()
        .flat_map(|f| {
            f.groups
                .iter()
                .filter(|g| !g.inherit_lines.is_empty())
                .map(move |g| (f.file_path.as_str(), f.is_test, g))
        })
        .collect();
    if show_callers && !subclasses.is_empty() {
        let prod_count = subclasses.iter().filter(|s| !s.1).count();
        let test_count = subclasses.len() - prod_count;
        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<subclasses total=\"{}\" prod=\"{}\" test=\"{}\">\n",
                subclasses.len(),
                prod_count,
                test_count
            )
        } else {
            format!(
                "### Subclasses ({}: {} prod, {} test)\n",
                subclasses.len(),
                prod_count,
                test_count
            )
        };
        let sec_cap = (hard_limit.saturating_sub(used)) * 30 / 100;
        let mut listed = 0usize;
        // `all_hop1_files` lists production files first.
        for (path, is_test, g) in &subclasses {
            let line = g.inherit_lines[0];
            let row = if format == OutputFormat::Xml {
                format!(
                    "  {}:L{} {}{}\n",
                    path,
                    line,
                    g.caller_qname,
                    if *is_test { " [test]" } else { "" }
                )
            } else {
                format!(
                    "- `{}:L{}` {}{}\n",
                    path,
                    line,
                    g.caller_qname,
                    if *is_test { " [test]" } else { "" }
                )
            };
            if estimate_tokens(&sec) + estimate_tokens(&row) + 20 > sec_cap
                || used + estimate_tokens(&sec) + estimate_tokens(&row) + 20 > hard_limit
            {
                break;
            }
            sec.push_str(&row);
            listed += 1;
        }
        if listed < subclasses.len() {
            sec.push_str(&format!("  ... (+{} more subclasses)\n", subclasses.len() - listed));
        }
        if format == OutputFormat::Xml {
            sec.push_str("</subclasses>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 1c-bis. Laya Semantic Risk Triage (`--task` + Laya online): concise [HIGH]/[MEDIUM]/[SAFE]
    //         breakdown of Hop-1 production callers right after <all_caller_files>.
    if show_callers && !report.risk_triage.is_empty() {
        let high_cnt = report
            .risk_triage
            .iter()
            .filter(|t| t.level == crate::model::RiskLevel::High)
            .count();
        let med_cnt = report
            .risk_triage
            .iter()
            .filter(|t| t.level == crate::model::RiskLevel::Medium)
            .count();
        let safe_cnt = report
            .risk_triage
            .iter()
            .filter(|t| t.level == crate::model::RiskLevel::Safe)
            .count();
        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<risk_triage classifier=\"{}\" high=\"{}\" medium=\"{}\" safe=\"{}\">\n",
                xml_escape_attr(classifier_used),
                high_cnt,
                med_cnt,
                safe_cnt
            )
        } else {
            format!(
                "### Semantic Risk Triage (`{}` · {} HIGH, {} MEDIUM, {} SAFE)\n",
                classifier_used, high_cnt, med_cnt, safe_cnt
            )
        };
        for item in &report.risk_triage {
            let row = format!(
                "  [{} {:.2}] {}:{} (L{}) — {}\n",
                item.level.as_str(),
                item.score,
                item.file_path,
                item.caller_qname,
                item.line,
                item.reason
            );
            if used + estimate_tokens(&sec) + estimate_tokens(&row) + 20 > hard_limit {
                break;
            }
            sec.push_str(&row);
        }
        if format == OutputFormat::Xml {
            sec.push_str("</risk_triage>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 1d. The open call sites, unless the answer starts with them.
    if show_callers && !callers_unknown && !report.unresolved_same_name.is_empty() {
        let sec = open_call_sites(report, format, hard_limit.saturating_sub(used));
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 2. Hop 1: Direct caller call-site slices (production FIRST; cap test snippets to <=2 when prod exists)
    //    `--full` is about the lists of all callers, so it leaves the code out.
    if show_callers && !report.full && (!report.hop1_callers.is_empty() || report.hop1_truncated > 0) {
        let test_paths: HashSet<&str> = report
            .all_hop1_files
            .iter()
            .filter(|f| f.is_test)
            .map(|f| f.file_path.as_str())
            .collect();
        let has_prod = report.prod_hop1_count > 0;

        let mut items_buf = String::new();
        let mut emitted_total = 0usize;
        let mut emitted_prod = 0usize;
        let slice_budget = (hard_limit.saturating_sub(used)) * 50 / 100;
        let mut sec_used = 28usize; // header + closing tag estimate
        let mut test_snippets_shown = 0usize;

        let has_non_import = report
            .hop1_callers
            .iter()
            .any(|c| c.edge_kind != EdgeKind::Imports);
        let mut import_snippets_shown = 0usize;
        let mut snippets_per_file: HashMap<&str, Vec<usize>> = HashMap::new();

        for c in &report.hop1_callers {
            if c.edge_kind == EdgeKind::Inherits {
                // Listed in `<subclasses>`.
                continue;
            }
            let is_test = c.symbol.as_ref().map(|s| s.is_test).unwrap_or(false)
                || test_paths.contains(c.file_path.as_str());
            if has_prod && is_test && test_snippets_shown >= 2 {
                // Already exhaustively listed in <all_caller_files>; save budget for Hop 2/3!
                continue;
            }
            if c.edge_kind == EdgeKind::Imports {
                // Don't waste 7-line code snippets repeating `import { Foo } from '...'` lines
                // already listed in `<all_caller_files>`.
                if has_non_import || import_snippets_shown >= 2 {
                    continue;
                }
                import_snippets_shown += 1;
            }
            // Diversify Hop-1 snippets: skip overlapping lines within 4 lines of an already shown
            // snippet in the same file, and cap to <=2 snippets per file when other files exist!
            let prev_lines = snippets_per_file.entry(c.file_path.as_str()).or_default();
            if prev_lines.iter().any(|&pl| pl.abs_diff(c.line) <= 4) {
                continue;
            }
            if report.all_hop1_files.len() >= 4 && prev_lines.len() >= 2 {
                continue;
            }
            let sym_name = c
                .symbol
                .as_ref()
                .map(|s| s.qualified_name.as_str())
                .unwrap_or("<module>");
            let start = c.line.saturating_sub(2).max(1);
            let end = c.line + 3;
            let snippet = extract_code_slice(repo_root, &c.file_path, start, end, 7);

            let full_item = if format == OutputFormat::Xml {
                format!(
                    "  <caller path=\"{}\" line=\"{}\" symbol=\"{}\" rel=\"{:.2}\"{}>\n{}  </caller>\n",
                    xml_escape_attr(&c.file_path),
                    c.line,
                    xml_escape_attr(sym_name),
                    c.relevance,
                    if c.name_only { " match=\"name\"" } else { "" },
                    snippet
                )
            } else {
                format!(
                    "- `{}:L{}` (`{}` · rel {:.2}{})\n```\n{}```\n",
                    c.file_path,
                    c.line,
                    sym_name,
                    c.relevance,
                    if c.name_only { " · match: name" } else { "" },
                    snippet
                )
            };
            let item_toks = estimate_tokens(&full_item);
            if sec_used + item_toks <= slice_budget && used + sec_used + item_toks <= hard_limit {
                items_buf.push_str(&full_item);
                sec_used += item_toks;
                emitted_total += 1;
                prev_lines.push(c.line);
                if is_test {
                    test_snippets_shown += 1;
                } else if matches!(
                    c.edge_kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                ) {
                    emitted_prod += 1;
                }
            } else {
                break;
            }
        }
        if emitted_total > 0 {
            let omitted_prod = report.prod_hop1_count.saturating_sub(emitted_prod);
            let mut sec = if format == OutputFormat::Xml {
                format!(
                    "<hop1_callers prod_total=\"{}\" snippets_shown=\"{}\" omitted_prod_snippets=\"{}\" note=\"all call sites already listed in all_caller_files\">\n",
                    report.prod_hop1_count,
                    emitted_total,
                    omitted_prod
                )
            } else {
                format!(
                    "### Hop 1 Call-Site Snippets (prod: {}, shown: {}, omitted: {} — all sites listed above)\n",
                    report.prod_hop1_count,
                    emitted_total,
                    omitted_prod
                )
            };
            sec.push_str(&items_buf);
            if format == OutputFormat::Xml {
                sec.push_str("</hop1_callers>\n\n");
            } else {
                sec.push('\n');
            }
            if used + estimate_tokens(&sec) <= hard_limit {
                used += estimate_tokens(&sec);
                body.push_str(&sec);
            }
        }
    }

    if show_callers && report.full {
        let test_files: HashSet<&str> = report.tests.iter().map(|t| t.file_path.as_str()).collect();
        for (hop, callers) in [(2, &report.hop2_callers), (3, &report.hop3_callers)] {
            let sec = callers_by_file(hop, callers, &test_files, format, hard_limit.saturating_sub(used));
            used += estimate_tokens(&sec);
            body.push_str(&sec);
        }
    }

    // 3. Hop 2: Transitive callers (signatures + call paths)
    if show_callers && !report.full && (!report.hop2_callers.is_empty() || report.hop2_truncated > 0) {
        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<hop2_callers shown=\"{}\" truncated=\"{}\">\n",
                report.hop2_callers.len(),
                report.hop2_truncated
            )
        } else {
            format!(
                "### Hop 2 Transitive Callers (shown: {}, truncated: {})\n",
                report.hop2_callers.len(),
                report.hop2_truncated
            )
        };
        for c in &report.hop2_callers {
            let def_span = c
                .symbol
                .as_ref()
                .map(|s| format!("(L{}-{}) ", s.start_line, s.end_line))
                .unwrap_or_default();
            let sig = c
                .symbol
                .as_ref()
                .map(|s| {
                    let clean_sig = display_signature(&s.signature);
                    if clean_sig.chars().count() > 110 {
                        let cut: String = clean_sig.chars().take(107).collect();
                        format!("{}...", cut)
                    } else {
                        clean_sig.to_string()
                    }
                })
                .unwrap_or_default();
            let line = format!("  {}{} | {}\n", def_span, c.call_path, sig);
            if used + estimate_tokens(&sec) + estimate_tokens(&line) + 20 > hard_limit {
                break;
            }
            sec.push_str(&line);
        }
        if let Some(cut) = report.cut_steps {
            let (followed, callers) = (cut.followed, cut.callers);
            let what = if followed < callers { format!("{followed} of the {callers}") } else { format!("the {callers}") };
            sec.push_str(&format!("  ... steps 2 and 3 have a few callers of {what} functions above; --full lists all\n"));
        }
        if format == OutputFormat::Xml {
            sec.push_str("</hop2_callers>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 3b. The files that import a constant among the callers
    if show_callers && !report.constant_users.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            format!("<constant_users constants=\"{}\" note=\"files that import a constant whose value calls the target\">\n", report.constant_users.len())
        } else {
            format!("### Files That Import a Constant Whose Value Calls the Target ({})\n", report.constant_users.len())
        };
        let list = |files: &[String], what: &str| {
            let more = files.len().saturating_sub(8);
            let more = if more > 0 { format!(" (+{more} more)") } else { String::new() };
            let names = files.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
            if files.is_empty() { String::new() } else { format!("    imported by {} {what}{}: {names}{more}\n", files.len(), if files.len() == 1 { "" } else { "s" }) }
        };
        for u in &report.constant_users {
            let (prod, test) = (list(&u.prod_files, "file"), list(&u.test_files, "test file"));
            let row = format!("  {}:{} (L{})\n{prod}{test}", u.file_path, u.constant, u.line);
            if used + estimate_tokens(&sec) + estimate_tokens(&row) + 20 > hard_limit {
                break;
            }
            sec.push_str(&row);
        }
        sec.push_str(if format == OutputFormat::Xml { "</constant_users>\n\n" } else { "\n" });
        used += estimate_tokens(&sec);
        body.push_str(&sec);
    }

    // 4. Hop 3: Entry-point callers (compact 1-line paths; suppress empty tag on --depth <= 2)
    if show_callers && !report.full && !report.hop3_callers.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<hop3_entry_points shown=\"{}\" deeper_hop4_plus=\"{}\">\n",
                report.hop3_callers.len(),
                report.deeper_count
            )
        } else {
            format!(
                "### Hop 3 Entry Points (shown: {}, hop 4+: {})\n",
                report.hop3_callers.len(),
                report.deeper_count
            )
        };
        for c in &report.hop3_callers {
            let line = format!("  {}\n", c.call_path);
            if used + estimate_tokens(&sec) + estimate_tokens(&line) + 15 > hard_limit {
                break;
            }
            sec.push_str(&line);
        }
        if format == OutputFormat::Xml {
            sec.push_str("</hop3_entry_points>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 4b. Compact Hop 4 entry points when the Hop-4 frontier is small (1..=10 production symbols)
    if show_callers && !report.deeper_entry_points.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<hop4_entry_points count=\"{}\">\n",
                report.deeper_entry_points.len()
            )
        } else {
            format!(
                "### Hop 4 Entry Points ({})\n",
                report.deeper_entry_points.len()
            )
        };
        for p in &report.deeper_entry_points {
            let line = format!("  {}\n", p);
            if used + estimate_tokens(&sec) + estimate_tokens(&line) + 15 > hard_limit {
                break;
            }
            sec.push_str(&line);
        }
        if format == OutputFormat::Xml {
            sec.push_str("</hop4_entry_points>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 5. Multi-hop forward call chains (when `--direction callees|both`) + direct forward dependencies
    if let Some(inner) = report.callees_of.as_ref().filter(|_| show_forward_chains) {
        let none = if report.forward_chains.is_empty() { ": none found" } else { "" };
        let line = format!("Callees of {} only (lines {}-{} of the target){none}\n", inner.name, inner.start_line, inner.end_line);
        let line = if format == OutputFormat::Xml { xml_escape_attr(&line) } else { line };
        used += estimate_tokens(&line);
        body.push_str(&line);
    }
    if show_forward_chains && crate::graph::is_owner_type_kind(report.target.kind) {
        let ending = report.target.file_path.rsplit_once('.').map_or("", |(_, ending)| ending);
        let constructors = crate::store::constructor_name("", Language::from_extension(ending)).map_or("", |_| "the constructors and of ");
        let none = if report.forward_chains.is_empty() { ": none found" } else { "" };
        let line = format!("Callees of {constructors}the code outside of the methods{none}. Ask for a method to get its own.\n");
        used += estimate_tokens(&line);
        body.push_str(&line);
    }
    let left_out = report.forward_tests_left_out;
    if show_forward_chains && (!report.forward_chains.is_empty() || left_out > 0) {
        let chains = with_all_call_lines(&report.forward_chains);
        let mut sec = if format == OutputFormat::Xml {
            format!(
                "<forward_call_chains count=\"{}\" hop1=\"{}\">\n",
                chains.len(),
                report.forward_hop1
            )
        } else {
            format!(
                "### Multi-Hop Forward Call Chains ({}, {} direct)\n",
                chains.len(),
                report.forward_hop1
            )
        };
        let mut shown = 0usize;
        for ch in &chains {
            let line = format!("  {}\n", ch);
            if used + estimate_tokens(&sec) + estimate_tokens(&line) + 40 > hard_limit {
                break;
            }
            sec.push_str(&line);
            shown += 1;
        }
        if shown < chains.len() {
            let cut_hop1 = report.forward_hop1.saturating_sub(shown);
            sec.push_str(&format!(
                "  ... (+{} more, {} of them direct callees; raise --budget to list them)\n",
                chains.len() - shown,
                cut_hop1
            ));
        }
        if left_out > 0 {
            sec.push_str(&format!("  ... (+{left_out} direct callees in test code; pass --include-tests to list them)\n"));
        }
        if format == OutputFormat::Xml {
            sec.push_str("</forward_call_chains>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    if !report.forward_deps.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            "<forward_deps>\n".to_string()
        } else {
            "### Forward Dependencies\n".to_string()
        };
        let mut inlined_helpers = 0usize;
        for dep in &report.forward_deps {
            let line_span = dep.end_line.saturating_sub(dep.start_line) + 1;
            let same_file_tiny = dep.file_path == report.target.file_path
                && line_span <= 10
                && inlined_helpers < 2;
            let entry = if same_file_tiny {
                let code = extract_code_slice(repo_root, &dep.file_path, dep.start_line, dep.end_line, 10);
                if format == OutputFormat::Xml {
                    format!(
                        "  <helper path=\"{}\" name=\"{}\" lines=\"{}-{}\">\n{}  </helper>\n",
                        xml_escape_attr(&dep.file_path),
                        xml_escape_attr(&dep.qualified_name),
                        dep.start_line,
                        dep.end_line,
                        code
                    )
                } else {
                    format!(
                        "- `{}:L{}-{}` (`{}`)\n```\n{}```\n",
                        dep.file_path, dep.start_line, dep.end_line, dep.qualified_name, code
                    )
                }
            } else {
                format!(
                    "  {}:L{}-{} | {}\n",
                    dep.file_path,
                    dep.start_line,
                    dep.end_line,
                    display_signature(&dep.signature)
                )
            };
            if used + estimate_tokens(&sec) + estimate_tokens(&entry) + 15 > hard_limit {
                break;
            }
            if same_file_tiny {
                inlined_helpers += 1;
            }
            sec.push_str(&entry);
        }
        if format == OutputFormat::Xml {
            sec.push_str("</forward_deps>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            used += st;
            body.push_str(&sec);
        }
    }

    // 6. Git co-change files
    if !report.cochange_files.is_empty() {
        let mut sec = if format == OutputFormat::Xml {
            "<cochange_files>\n".to_string()
        } else {
            "### Git Co-Change Coupled Files\n".to_string()
        };
        for (path, weight) in &report.cochange_files {
            let line = format!("  {} ({:.2})\n", path, weight);
            if used + estimate_tokens(&sec) + estimate_tokens(&line) + 15 > hard_limit {
                break;
            }
            sec.push_str(&line);
        }
        if format == OutputFormat::Xml {
            sec.push_str("</cochange_files>\n\n");
        } else {
            sec.push('\n');
        }
        let st = estimate_tokens(&sec);
        if used + st <= hard_limit {
            body.push_str(&sec);
        }
    }

    let final_used = estimate_tokens(&body) + 60;
    let test_only_attr = if report.is_test_only() {
        " test_only=\"true\""
    } else {
        ""
    };
    if format == OutputFormat::Xml {
        format!(
            "<impact_pack target=\"{}:{}\" coverage=\"{}\"{}{} name_only_callers=\"{}\" classifier=\"{}\" prod_hop1=\"{}\"{} hop1_truncated=\"{}\" test_hop1=\"{}\"{} hop2=\"{}\" hop3=\"{}\" deeper=\"{}\" budget=\"{}\" used_tokens=\"{}\">\n{}</impact_pack>\n",
            xml_escape_attr(&report.target.file_path),
            xml_escape_attr(&report.target.qualified_name),
            xml_escape_attr(&report.coverage),
            if report.coverage_note.is_empty() {
                String::new()
            } else {
                format!(" coverage_note=\"{}\"", xml_escape_attr(&report.coverage_note))
            },
            if callers_unknown { " callers=\"unknown\"" } else { "" },
            report.name_only_callers,
            xml_escape_attr(classifier_used),
            report.prod_hop1_count,
            if report.prod_subclasses > 0 { format!(" prod_subclasses=\"{}\"", report.prod_subclasses) } else { String::new() },
            report.hop1_truncated,
            report.test_hop1_count,
            test_only_attr,
            report.hop2_callers.len(),
            report.hop3_callers.len(),
            report.deeper_count,
            budget,
            final_used,
            body
        )
    } else {
        let test_only_note = if report.is_test_only() {
            " · test-only callers!"
        } else {
            ""
        };
        format!(
            "## ripgraph Impact Pack (`{}:{}` · prod_hop1: {}{}, test_hop1: {}{} · classifier: `{}` · {}/{} tok)\n\ncoverage: {}{}{} · name_only_callers: {}\n\n{}",
            report.target.file_path,
            report.target.qualified_name,
            report.prod_hop1_count,
            if report.prod_subclasses > 0 { format!(", prod_subclasses: {}", report.prod_subclasses) } else { String::new() },
            report.test_hop1_count,
            test_only_note,
            classifier_used,
            final_used,
            budget,
            report.coverage,
            if report.coverage_note.is_empty() {
                String::new()
            } else {
                format!(" ({})", report.coverage_note)
            },
            if callers_unknown { " · callers: unknown" } else { "" },
            report.name_only_callers,
            body
        )
    }
}

/// Pack a batch of exact line/symbol slices (`ripgraph slice spec1 spec2 ...`) strictly within budget.
pub fn pack_slices(
    repo_root: &Path,
    slices: &[ResolvedSlice],
    budget_tokens: usize,
    format: OutputFormat,
) -> String {
    pack_slices_with_unresolved(repo_root, slices, &[], budget_tokens, format)
}

/// Pack a batch of exact line/symbol slices alongside any unresolved spec diagnostics (`did_you_mean`).
pub fn pack_slices_with_unresolved(
    repo_root: &Path,
    slices: &[ResolvedSlice],
    unresolved: &[UnresolvedSliceSpec],
    budget_tokens: usize,
    format: OutputFormat,
) -> String {
    let budget = budget_tokens.max(300);
    if format == OutputFormat::Json {
        let mut items = Vec::new();
        let mut used = 40usize;
        for sl in slices {
            let content = extract_code_slice(repo_root, &sl.file_path, sl.start_line, sl.end_line, 90);
            let t = estimate_tokens(&content) + 25;
            if used + t > budget && !items.is_empty() {
                break;
            }
            used += t;
            items.push(json!({
                "spec": sl.label,
                "path": sl.file_path,
                "lines": format!("{}-{}", sl.start_line, sl.end_line),
                "enclosing_symbol": sl.enclosing_symbol,
                "content": content,
            }));
        }
        let unres_json: Vec<_> = unresolved
            .iter()
            .map(|u| {
                json!({
                    "spec": u.spec,
                    "reason": u.reason,
                    "did_you_mean": u.suggestions,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&json!({
            "budget_tokens": budget,
            "used_tokens": used,
            "slices": items,
            "unresolved": unres_json,
        }))
        .unwrap_or_default();
    }

    let hard_limit = budget.saturating_sub(50);
    let mut body = String::new();
    let mut used = 0usize;
    let mut shown = 0usize;
    let mut omitted_specs: Vec<&str> = Vec::new();
    let default_per_slice_max = if slices.len() <= 2 { 140 } else { 90 };

    for sl in slices {
        // Respect explicit `path:start-end` ranges (bounded by `--budget`) so agents don't
        // fall back to `cat | sed` when reading a 200-line range!
        let is_explicit_range = sl
            .label
            .rsplit_once(':')
            .map(|(_, rhs)| rhs.contains('-'))
            .unwrap_or(false);
        let per_slice_max = if is_explicit_range {
            500
        } else {
            default_per_slice_max
        };
        let code = extract_code_slice(
            repo_root,
            &sl.file_path,
            sl.start_line,
            sl.end_line,
            per_slice_max,
        );
        let enc_attr = sl
            .enclosing_symbol
            .as_deref()
            .map(|e| format!(" enclosing=\"{}\"", xml_escape_attr(e)))
            .unwrap_or_default();
        let make_block = |snippet: &str| {
            if format == OutputFormat::Xml {
                format!(
                    "<slice spec=\"{}\" path=\"{}\" lines=\"{}-{}\"{}>\n{}</slice>\n\n",
                    xml_escape_attr(&sl.label),
                    xml_escape_attr(&sl.file_path),
                    sl.start_line,
                    sl.end_line,
                    enc_attr,
                    snippet
                )
            } else {
                format!(
                    "### `{}` L{}-{} ({})\n```\n{}```\n\n",
                    sl.file_path,
                    sl.start_line,
                    sl.end_line,
                    sl.enclosing_symbol.as_deref().unwrap_or(&sl.label),
                    snippet
                )
            }
        };
        let block = make_block(&code);
        let t = estimate_tokens(&block);
        if used + t <= hard_limit || shown == 0 {
            body.push_str(&block);
            used += t;
            shown += 1;
        } else {
            // Never `break` early on one large slice: try trimming if >= 180 tokens remain,
            // or continue so smaller subsequent slices still fit into the remaining budget!
            let remaining = hard_limit.saturating_sub(used);
            if is_explicit_range && remaining >= 180 {
                let fit_lines = (remaining.saturating_sub(45) / 11).clamp(12, per_slice_max);
                let trimmed_code = extract_code_slice(
                    repo_root,
                    &sl.file_path,
                    sl.start_line,
                    sl.end_line,
                    fit_lines,
                );
                let trimmed_block = make_block(&trimmed_code);
                let tt = estimate_tokens(&trimmed_block);
                if used + tt <= hard_limit {
                    body.push_str(&trimmed_block);
                    used += tt;
                    shown += 1;
                    continue;
                }
            }
            omitted_specs.push(&sl.label);
        }
    }

    if !omitted_specs.is_empty() {
        if format == OutputFormat::Xml {
            body.push_str(&format!(
                "<omitted_slices count=\"{}\" specs=\"{}\" note=\"re-run ripgraph slice with higher --budget for omitted ranges\"/>\n",
                omitted_specs.len(),
                xml_escape_attr(&omitted_specs.join(", "))
            ));
        } else {
            body.push_str(&format!(
                "_Omitted {} slice(s) due to budget: {}_\n",
                omitted_specs.len(),
                omitted_specs.join(", ")
            ));
        }
    }

    if !unresolved.is_empty() {
        for u in unresolved {
            if format == OutputFormat::Xml {
                let hint_attr = if u.suggestions.is_empty() {
                    String::new()
                } else {
                    format!(" did_you_mean=\"{}\"", xml_escape_attr(&u.suggestions.join(", ")))
                };
                body.push_str(&format!(
                    "<unresolved_slice spec=\"{}\" reason=\"{}\"{}/>\n",
                    xml_escape_attr(&u.spec),
                    xml_escape_attr(&u.reason),
                    hint_attr
                ));
            } else {
                let hint = if u.suggestions.is_empty() {
                    String::new()
                } else {
                    format!(" — did you mean: `{}`?", u.suggestions.join("`, `"))
                };
                body.push_str(&format!(
                    "_Unresolved slice `{}`: {}{}_\n",
                    u.spec, u.reason, hint
                ));
            }
        }
    }

    if body.is_empty() {
        body.push_str("<!-- No matching files or symbols resolved for slice specs. -->\n");
    }

    let requested_total = slices.len() + unresolved.len();
    let final_used = estimate_tokens(&body) + 35;
    if format == OutputFormat::Xml {
        format!(
            "<slice_pack shown=\"{}\" requested=\"{}\" budget=\"{}\" used_tokens=\"{}\">\n{}</slice_pack>\n",
            shown,
            requested_total,
            budget,
            final_used,
            body
        )
    } else {
        format!(
            "## ripgraph Batch Slice ({}/{} shown · {}/{} tok)\n\n{}",
            shown, requested_total, final_used, budget, body
        )
    }
}

/// Group `@nested` local functions under their nearest non-nested enclosing owner symbol ID.
fn group_nested_locals_by_owner<'a>(
    symbols: &[&'a Symbol],
) -> std::collections::HashMap<i64, Vec<&'a str>> {
    let mut top_by_qname: std::collections::HashMap<&'a str, i64> =
        std::collections::HashMap::new();
    for s in symbols {
        if !crate::model::is_nested_sig(&s.signature) {
            top_by_qname.insert(s.qualified_name.as_str(), s.id);
        }
    }
    let mut nested_syms: Vec<&'a Symbol> = symbols
        .iter()
        .copied()
        .filter(|s| crate::model::is_nested_sig(&s.signature))
        .collect();
    nested_syms.sort_by_key(|s| s.start_line);
    let mut by_owner: std::collections::HashMap<i64, Vec<&'a str>> =
        std::collections::HashMap::new();
    for ns in nested_syms {
        let mut cur = ns.qualified_name.as_str();
        while let Some((parent, _)) = cur.rsplit_once_cc() {
            if let Some(&owner_id) = top_by_qname.get(parent) {
                by_owner.entry(owner_id).or_default().push(ns.name.as_str());
                break;
            }
            cur = parent;
        }
    }
    by_owner
}

/// Compact signature formatter for multi-file `--outline`: trims verbose generic/param lists to <= 72-85 chars
/// so outlining 4+ large TypeScript/Rust files stays lean (~5-6 KB instead of 13+ KB), and collapses
/// `@nested` local functions into a compact owner suffix `(+N local: a, b, ...)`.
fn build_compact_outline(
    symbols: &[&Symbol],
    nested_by_owner: &std::collections::HashMap<i64, Vec<&str>>,
    max_symbols: usize,
    max_sig_chars: usize,
) -> String {
    let mut sorted: Vec<&Symbol> = symbols
        .iter()
        .copied()
        .filter(|s| !crate::model::is_nested_sig(&s.signature))
        .collect();
    sorted.sort_by_key(|s| s.start_line);
    let mut out = String::new();
    for s in sorted.iter().take(max_symbols) {
        let exp = if s.exported { "" } else { "- " };
        let clean_sig = display_signature(&s.signature);
        let sig = if clean_sig.chars().count() > max_sig_chars {
            let cut: String = clean_sig
                .chars()
                .take(max_sig_chars.saturating_sub(3))
                .collect();
            format!("{}...", cut.trim_end())
        } else {
            clean_sig.to_string()
        };
        let local_suffix = if let Some(locals) = nested_by_owner.get(&s.id) {
            if locals.len() <= 3 {
                format!(" (+{} local: {})", locals.len(), locals.join(", "))
            } else {
                format!(
                    " (+{} local: {}, ...)",
                    locals.len(),
                    locals[..3].join(", ")
                )
            }
        } else {
            String::new()
        };
        out.push_str(&format!(
            "L{}-{}: {}{}{}\n",
            s.start_line, s.end_line, exp, sig, local_suffix
        ));
    }
    if sorted.len() > max_symbols {
        out.push_str(&format!(
            "// ... (+{} more symbols)\n",
            sorted.len() - max_symbols
        ));
    }
    out
}

/// Returns true for synthetic JS/TS/Ruby test runner blocks (`it("...")`, `test("...")`,
/// `describe:...::test(...)`) so `slice --outline` keeps real declarations clean.
#[inline]
fn is_synthetic_test_block(s: &Symbol) -> bool {
    let n = s.name.as_str();
    n.starts_with("it(\"")
        || n.starts_with("test(\"")
        || n.starts_with("describe(\"")
        || n.starts_with("context(\"")
        || n.starts_with("it('")
        || n.starts_with("test('")
}

/// Pack compact AST outlines (`Lstart-Lend: signature`) for multiple files (`ripgraph slice --outline`).
pub fn pack_file_outlines(
    outlines: &[(&FileRecord, Vec<&Symbol>)],
    budget_tokens: usize,
    format: OutputFormat,
) -> String {
    let budget = budget_tokens.max(300);
    if format == OutputFormat::Json {
        let items: Vec<_> = outlines
            .iter()
            .map(|(f, syms)| {
                let nested_by_owner = group_nested_locals_by_owner(syms);
                let visible_syms: Vec<&Symbol> = syms
                    .iter()
                    .copied()
                    .filter(|s| !is_synthetic_test_block(s))
                    .collect();
                let sym_rows: Vec<_> = visible_syms
                    .iter()
                    .map(|s| {
                        let is_nested = crate::model::is_nested_sig(&s.signature)
                            || (s.kind == SymbolKind::Function
                                && visible_syms.iter().any(|p| {
                                    p.id != s.id
                                        && matches!(p.kind, SymbolKind::Function | SymbolKind::Method)
                                        && p.start_line < s.start_line
                                        && s.end_line <= p.end_line
                                }));
                        let mut obj = json!({
                            "name": s.name,
                            "qualified_name": s.qualified_name,
                            "kind": s.kind.as_str(),
                            "lines": format!("{}-{}", s.start_line, s.end_line),
                            "signature": display_signature(&s.signature),
                        });
                        if is_nested {
                            obj["nested"] = json!(true);
                        } else if let Some(locals) = nested_by_owner.get(&s.id) {
                            obj["local_functions"] = json!(locals);
                        }
                        obj
                    })
                    .collect();
                json!({
                    "path": f.path,
                    "lines": f.line_count,
                    "symbols": sym_rows,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&json!({
            "budget_tokens": budget,
            "files": items,
        }))
        .unwrap_or_default();
    }

    let hard_limit = budget.saturating_sub(45);
    let sig_cap = if outlines.len() <= 2 { 85 } else { 72 };

    fn filter_syms<'a>(syms: &[&'a Symbol], public_only: bool) -> Vec<&'a Symbol> {
        let non_nested: Vec<&'a Symbol> = syms
            .iter()
            .copied()
            .filter(|s| !crate::model::is_nested_sig(&s.signature) && !is_synthetic_test_block(s))
            .collect();
        if !public_only {
            return non_nested;
        }
        let pub_syms: Vec<&'a Symbol> = non_nested
            .iter()
            .copied()
            .filter(|s| {
                s.exported
                    || matches!(
                        s.kind,
                        SymbolKind::Class | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Struct
                    )
            })
            .collect();
        if pub_syms.is_empty() {
            non_nested
        } else {
            pub_syms
        }
    }

    let render_block = |f: &FileRecord,
                        all_syms: &[&Symbol],
                        filtered: &[&Symbol],
                        cap: usize|
     -> String {
        let nested_by_owner = group_nested_locals_by_owner(all_syms);
        let top_total = all_syms
            .iter()
            .filter(|s| !crate::model::is_nested_sig(&s.signature))
            .count();
        let skel = build_compact_outline(filtered, &nested_by_owner, cap, sig_cap);
        if format == OutputFormat::Xml {
            format!(
                "<file_outline path=\"{}\" lines=\"{}\" symbols=\"{}\">\n{}</file_outline>\n\n",
                xml_escape_attr(&f.path),
                f.line_count,
                top_total,
                skel
            )
        } else {
            format!(
                "### `{}` ({} lines · {} symbols)\n```\n{}```\n\n",
                f.path,
                f.line_count,
                top_total,
                skel
            )
        }
    };

    // Water-filling symbol cap allocation: small files take only the symbols they actually have,
    // and all unused capacity flows to larger files so large files (`walk.rs`, `fixtures.py`, `server.go`)
    // are never prematurely truncated while thousands of tokens of `--budget` remain unused!
    let waterfill_caps = |counts: &[usize], total_slots: usize| -> Vec<usize> {
        let n = counts.len();
        let mut caps = vec![0usize; n];
        let mut remaining_slots = total_slots;
        let mut active: Vec<usize> = (0..n).collect();
        while !active.is_empty() && remaining_slots > 0 {
            let share = (remaining_slots / active.len()).max(1);
            let mut next_active = Vec::new();
            let mut progressed = false;
            for idx in active {
                if counts[idx] <= share {
                    caps[idx] = counts[idx];
                    remaining_slots = remaining_slots.saturating_sub(counts[idx]);
                    progressed = true;
                } else {
                    next_active.push(idx);
                }
            }
            if !progressed {
                let per = (remaining_slots / next_active.len()).max(1);
                let mut rem = remaining_slots.saturating_sub(per * next_active.len());
                for idx in next_active {
                    let extra = usize::from(rem > 0);
                    if rem > 0 {
                        rem -= 1;
                    }
                    caps[idx] = (per + extra).min(counts[idx]);
                }
                break;
            }
            active = next_active;
        }
        caps
    };

    // Pass 1: try untruncated full outlines (up to 250 syms/file); if they fit within target budget
    // (keep 3+ file outlines lean at <= 3200 tok, 1-2 file outlines up to hard_limit), return them verbatim!
    let all_filtered: Vec<Vec<&Symbol>> = outlines
        .iter()
        .map(|(_, syms)| filter_syms(syms, false))
        .collect();
    let full_blocks: Vec<String> = outlines
        .iter()
        .zip(all_filtered.iter())
        .map(|((f, syms), filt)| render_block(f, syms, filt, 250))
        .collect();
    let full_total_toks: usize = full_blocks.iter().map(|b| estimate_tokens(b)).sum();
    let compact_trigger = if outlines.len() >= 3 {
        hard_limit.min(3200)
    } else {
        hard_limit
    };

    let chosen_blocks: Vec<String> = if full_total_toks <= compact_trigger {
        full_blocks
    } else {
        // Pass 2: try water-filled full outlines within compact_trigger (or public-only if still huge)
        let pub_filtered: Vec<Vec<&Symbol>> = outlines
            .iter()
            .map(|(_, syms)| filter_syms(syms, true))
            .collect();
        let pub_full_blocks: Vec<String> = outlines
            .iter()
            .zip(pub_filtered.iter())
            .map(|((f, syms), filt)| render_block(f, syms, filt, 250))
            .collect();
        let pub_total_toks: usize = pub_full_blocks.iter().map(|b| estimate_tokens(b)).sum();
        if pub_total_toks <= compact_trigger {
            pub_full_blocks
        } else {
            let counts: Vec<usize> = pub_filtered.iter().map(|v| v.len()).collect();
            let approx_total_syms = (compact_trigger / 13).max(outlines.len() * 8);
            let caps = waterfill_caps(&counts, approx_total_syms);
            outlines
                .iter()
                .zip(pub_filtered.iter())
                .zip(caps.into_iter())
                .map(|(((f, syms), filt), cap)| render_block(f, syms, filt, cap.max(8)))
                .collect()
        }
    };

    let mut body = String::new();
    let mut used = 0usize;
    let mut shown = 0usize;
    for block in chosen_blocks {
        let t = estimate_tokens(&block);
        if used + t <= hard_limit || shown == 0 {
            body.push_str(&block);
            used += t;
            shown += 1;
        } else {
            continue;
        }
    }

    if body.is_empty() {
        body.push_str("<!-- No matching files resolved for outline specs. -->\n");
    }

    let final_used = estimate_tokens(&body) + 35;
    if format == OutputFormat::Xml {
        format!(
            "<outline_pack shown=\"{}\" requested=\"{}\" budget=\"{}\" used_tokens=\"{}\">\n{}</outline_pack>\n",
            shown,
            outlines.len(),
            budget,
            final_used,
            body
        )
    } else {
        format!(
            "## ripgraph File Outlines ({}/{} files · {}/{} tok)\n\n{}",
            shown,
            outlines.len(),
            final_used,
            budget,
            body
        )
    }
}

pub fn pack_repo_map(
    repo_name: &str,
    files: &[FileRecord],
    skeletons: &HashMap<i64, String>,
    file_pagerank: &HashMap<i64, f64>,
    focus_prefix: Option<&str>,
    budget_tokens: usize,
    format: OutputFormat,
    file_roles: Option<&HashMap<String, (String, f64)>>,
    role_source: Option<&str>,
) -> String {
    let budget = budget_tokens.max(300);

    let mut ranked_files: Vec<(&FileRecord, f64)> = files
        .iter()
        .filter(|f| {
            if let Some(pref) = focus_prefix {
                let p = pref.trim().replace('\\', "/").to_ascii_lowercase();
                if !p.is_empty() {
                    return f.path.to_ascii_lowercase().contains(&p);
                }
            }
            true
        })
        .map(|f| {
            let mut pr = file_pagerank.get(&f.id).copied().unwrap_or(0.0);
            if f.is_test {
                pr *= 0.4;
            }
            (f, pr)
        })
        .collect();

    ranked_files.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.path.cmp(&b.0.path))
    });

    if format == OutputFormat::Json {
        let mut entries = Vec::new();
        let mut used = 60usize;
        for (f, pr) in &ranked_files {
            let skel = skeletons.get(&f.id).cloned().unwrap_or_default();
            let t = estimate_tokens(&skel) + 25;
            if used + t > budget && !entries.is_empty() {
                break;
            }
            used += t;
            let role_info = file_roles.and_then(|m| m.get(&f.path));
            let mut obj = json!({
                "path": f.path,
                "language": f.language.as_str(),
                "lines": f.line_count,
                "pagerank": (*pr * 100.0).round() / 100.0,
                "skeleton": skel,
            });
            if let Some((role, conf)) = role_info {
                obj["role"] = json!(role);
                obj["role_confidence"] = json!((*conf * 100.0).round() / 100.0);
            }
            entries.push(obj);
        }
        return serde_json::to_string_pretty(&json!({
            "repo": repo_name,
            "semantic_roles": role_source,
            "files_shown": entries.len(),
            "total_files": ranked_files.len(),
            "budget_tokens": budget,
            "used_tokens": used,
            "files": entries,
        }))
        .unwrap_or_default();
    }

    let hard_limit = budget.saturating_sub(60);
    let mut body = String::new();
    let mut used = 0usize;
    let mut shown = 0usize;

    for (f, pr) in &ranked_files {
        let skel = skeletons
            .get(&f.id)
            .cloned()
            .unwrap_or_else(|| format!("// {} lines (no top-level symbols)\n", f.line_count));
        let role_info = file_roles.and_then(|m| m.get(&f.path));
        let block = if format == OutputFormat::Xml {
            let role_attr = match role_info {
                Some((role, conf)) => {
                    format!(
                        " role=\"{}\" role_conf=\"{:.2}\"",
                        xml_escape_attr(role),
                        conf
                    )
                }
                None => String::new(),
            };
            format!(
                "<file path=\"{}\" lang=\"{}\" lines=\"{}\" rank=\"{:.2}\"{}>\n{}</file>\n",
                xml_escape_attr(&f.path),
                f.language.as_str(),
                f.line_count,
                pr,
                role_attr,
                skel
            )
        } else {
            let role_tag = match role_info {
                Some((role, conf)) => format!(" · role: {} ({:.0}%)", role, conf * 100.0),
                None => String::new(),
            };
            format!(
                "### `{}` ({} · {} lines · rank {:.2}{})\n```\n{}```\n\n",
                f.path,
                f.language.as_str(),
                f.line_count,
                pr,
                role_tag,
                skel
            )
        };
        let toks = estimate_tokens(&block);
        if used + toks > hard_limit {
            break;
        }
        body.push_str(&block);
        used += toks;
        shown += 1;
    }

    let final_used = estimate_tokens(&body) + 45;
    if format == OutputFormat::Xml {
        let sem_attr = match role_source {
            Some(src) => format!(" semantic=\"{}\"", xml_escape_attr(src)),
            None => String::new(),
        };
        format!(
            "<repo_map repo=\"{}\" files_shown=\"{}\" total_files=\"{}\" budget=\"{}\" used_tokens=\"{}\"{}>\n{}</repo_map>\n",
            xml_escape_attr(repo_name),
            shown,
            ranked_files.len(),
            budget,
            final_used,
            sem_attr,
            body
        )
    } else {
        let sem_tag = match role_source {
            Some(src) => format!(" · semantic: `{}`", src),
            None => String::new(),
        };
        format!(
            "## ripgraph Repo Map (`{}` · {}/{} files · {}/{} tok{})\n\n{}",
            repo_name,
            shown,
            ranked_files.len(),
            final_used,
            budget,
            sem_tag,
            body
        )
    }
}
