use crate::graph::CodeGraph;
use crate::model::{EdgeKind, ImpactDirection};
use crate::packer::OutputFormat;
use crate::reranker::ClassifierBackend;
use crate::store::GraphStore;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

const UI_HTML_TEMPLATE: &str = include_str!("../ui/index.html");

/// Exported names a module lists as `key_symbols`.
const MODULE_KEY_SYMBOLS: usize = 8;
/// Symbols shown per ranked file node.
const NODE_SYMBOLS: usize = 20;
/// Symbols in the client-side Cmd+K index.
const TOP_SYMBOLS: usize = 400;

struct UiSym {
    qualified_name: String,
    kind: crate::model::SymbolKind,
    start_line: usize,
    end_line: usize,
    signature: String,
    exported: bool,
}

impl UiSym {
    fn from_row(r: &crate::store::SymbolLiteRow<'_>) -> Self {
        Self {
            qualified_name: r.qualified_name.to_string(),
            kind: r.kind,
            start_line: r.start_line,
            end_line: r.end_line,
            signature: r.signature.to_string(),
            exported: r.exported,
        }
    }
}

struct UiTopSym<'f> {
    score: f64,
    file_path: &'f str,
    seq: usize,
    sym: UiSym,
}

/// Cmd+K order: score, then path, line and name; `seq` (stream position) keeps the old
/// stable-sort order for full ties, so bounded selection equals sort-then-truncate.
fn top_order(
    a: (f64, &str, usize, &str, usize),
    b: (f64, &str, usize, &str, usize),
) -> std::cmp::Ordering {
    b.0.partial_cmp(&a.0)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| a.1.cmp(b.1))
        .then_with(|| a.2.cmp(&b.2))
        .then_with(|| a.3.cmp(b.3))
        .then_with(|| a.4.cmp(&b.4))
}

impl UiTopSym<'_> {
    fn key(&self) -> (f64, &str, usize, &str, usize) {
        (self.score, self.file_path, self.sym.start_line, &self.sym.qualified_name, self.seq)
    }
}

/// What the overview needs from symbols, gathered in one streamed pass instead of holding
/// every symbol: per-file counts and bounded name lists, ranked files' first symbols and the
/// Cmd+K top list. Each bound keeps exactly the entries the consumers can ever select.
struct UiSymbols<'f> {
    total: usize,
    /// Per file: symbol count and its `CLUSTER_TOP_SYMBOLS` smallest distinct exported,
    /// non-test, non-heading names. Clusters rank names by (file PageRank, name), so a
    /// larger name of a file always has that many distinct names of the same file before it.
    info: crate::model::FastMap<i64, (usize, Vec<String>)>,
    /// Per file: first `MODULE_KEY_SYMBOLS` distinct exported non-test names in line order.
    key_names: crate::model::FastMap<i64, Vec<String>>,
    /// Ranked files only: first `NODE_SYMBOLS` symbols in line order.
    first_by_file: crate::model::FastMap<i64, Vec<UiSym>>,
    /// Best `TOP_SYMBOLS` non-test symbols, sorted.
    top: Vec<UiTopSym<'f>>,
}

impl<'f> UiSymbols<'f> {
    fn collect(
        store: &GraphStore,
        files: &'f [crate::model::FileRecord],
        pr: &HashMap<i64, f64>,
        included: &crate::model::FastSet<i64>,
    ) -> Result<Self> {
        let path_of: crate::model::FastMap<i64, &'f str> =
            files.iter().map(|f| (f.id, f.path.as_str())).collect();
        let mut out = UiSymbols {
            total: 0,
            info: Default::default(),
            key_names: Default::default(),
            first_by_file: Default::default(),
            top: Vec::new(),
        };
        let cluster_names = crate::graph::CLUSTER_TOP_SYMBOLS;
        let mut seq = 0usize;
        let mut pruned = false;
        store.for_each_symbol_lite(files, |r| {
            out.total += 1;
            let entry = out.info.entry(r.file_id).or_default();
            entry.0 += 1;
            if r.exported && !r.is_test && r.kind != crate::model::SymbolKind::Heading {
                let names = &mut entry.1;
                if let Err(i) = names.binary_search_by(|x| x.as_str().cmp(r.qualified_name)) {
                    if i < cluster_names {
                        names.insert(i, r.qualified_name.to_string());
                        names.truncate(cluster_names);
                    }
                }
            }
            if r.exported && !r.is_test {
                let names = out.key_names.entry(r.file_id).or_default();
                if names.len() < MODULE_KEY_SYMBOLS && !names.iter().any(|x| x == r.qualified_name) {
                    names.push(r.qualified_name.to_string());
                }
            }
            if included.contains(&r.file_id) {
                let first = out.first_by_file.entry(r.file_id).or_default();
                if first.len() < NODE_SYMBOLS {
                    first.push(UiSym::from_row(&r));
                }
            }
            if !r.is_test {
                seq += 1;
                let score =
                    pr.get(&r.file_id).copied().unwrap_or(0.0) + if r.exported { 0.2 } else { 0.0 };
                let file_path = path_of[&r.file_id];
                let key = (score, file_path, r.start_line, r.qualified_name, seq);
                // After a prune, top[..TOP_SYMBOLS] is sorted and its last entry already has
                // TOP_SYMBOLS better ones, so anything ordered after it can never be selected.
                if !(pruned && top_order(key, out.top[TOP_SYMBOLS - 1].key()).is_gt()) {
                    out.top.push(UiTopSym { score, file_path, seq, sym: UiSym::from_row(&r) });
                    if out.top.len() >= 4 * TOP_SYMBOLS {
                        out.top.sort_by(|a, b| top_order(a.key(), b.key()));
                        out.top.truncate(TOP_SYMBOLS);
                        pruned = true;
                    }
                }
            }
        })?;
        out.top.sort_by(|a, b| top_order(a.key(), b.key()));
        out.top.truncate(TOP_SYMBOLS);
        Ok(out)
    }
}

/// Build a rich, compact JSON graph snapshot for the interactive 4-view UI
/// (both live server and static `--export`). Pass `include_abs_root = false`
/// for static exports so local machine paths never leak into shared HTML files.
pub fn build_ui_overview(repo_root: &Path) -> Result<Value> {
    build_ui_overview_with_options(repo_root, false)
}

pub fn build_ui_overview_with_options(repo_root: &Path, include_abs_root: bool) -> Result<Value> {
    let store = GraphStore::open(repo_root)?;
    let files = store.all_files()?;
    let (_, _, edges_len) = store.counts()?;
    let agg = store.load_file_edge_agg()?;
    let cached_roles = store.get_file_roles().unwrap_or_default();

    let pr = CodeGraph::compute_file_pagerank_agg(&files, &agg, 0.85, 20);

    // Up to 400 ranked files (focus-mode canvas handles 400+ cleanly at 60 FPS)
    let mut ranked_files: Vec<(&crate::model::FileRecord, f64)> = files
        .iter()
        .map(|f| {
            let mut r = pr.get(&f.id).copied().unwrap_or(0.0);
            if f.is_test {
                r *= 0.3;
            }
            (f, r)
        })
        .collect();
    ranked_files.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.path.cmp(&b.0.path))
    });
    ranked_files.truncate(400);
    let included_fids: crate::model::FastSet<i64> =
        ranked_files.iter().map(|(f, _)| f.id).collect();

    let syms = UiSymbols::collect(&store, &files, &pr, &included_fids)?;
    let (clusters, cluster_edges, god_nodes) =
        CodeGraph::detect_louvain_communities_from_agg(&files, &syms.info, &agg, None, Some(&pr));
    let file_cycles = CodeGraph::find_cycles_from_agg(&files, &agg, false, false);
    let module_cycles = CodeGraph::find_cycles_from_agg(&files, &agg, true, false);

    let mut file_to_cluster: crate::model::FastMap<&str, (usize, &str)> =
        crate::model::FastMap::default();
    for c in &clusters {
        for fp in &c.files {
            file_to_cluster.insert(fp.as_str(), (c.id, c.name.as_str()));
        }
    }

    let file_by_id: crate::model::FastMap<i64, &crate::model::FileRecord> =
        files.iter().map(|f| (f.id, f)).collect();

    let mod_key = |path: &str| -> String {
        let mut parts = path.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(a), Some(b), Some(_)) => format!("{}/{}", a, b),
            (Some(a), Some(_), None) => a.to_string(),
            _ => "<root>".to_string(),
        }
    };

    // Precompute module key once per file (Q7).
    let mut file_mod: crate::model::FastMap<i64, String> =
        crate::model::FastMap::with_capacity_and_hasher(files.len(), Default::default());
    // Modules summary
    let mut mod_files: HashMap<String, usize> = HashMap::new();
    let mut mod_lines: HashMap<String, usize> = HashMap::new();
    let mut mod_syms: HashMap<String, usize> = HashMap::new();
    let mut mod_pr_fx: HashMap<String, crate::graph::FixedSum> = HashMap::new();
    let mut mod_role: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut mod_key_syms: HashMap<String, Vec<String>> = HashMap::new();

    for f in &files {
        let mk = mod_key(&f.path);
        file_mod.insert(f.id, mk.clone());
        *mod_files.entry(mk.clone()).or_insert(0) += 1;
        *mod_lines.entry(mk.clone()).or_insert(0) += f.line_count;
        mod_pr_fx
            .entry(mk.clone())
            .or_default()
            .add(pr.get(&f.id).copied().unwrap_or(0.0));
        if let Some((h, role, _)) = cached_roles.get(&f.path) {
            if h == &f.hash {
                *mod_role
                    .entry(mk.clone())
                    .or_default()
                    .entry(role.clone())
                    .or_insert(0) += 1;
            }
        }
        if let Some((count, _)) = syms.info.get(&f.id) {
            *mod_syms.entry(mk.clone()).or_insert(0) += count;
            let ks = mod_key_syms.entry(mk).or_default();
            for q in syms.key_names.get(&f.id).into_iter().flatten() {
                if ks.len() < MODULE_KEY_SYMBOLS && !ks.contains(q) {
                    ks.push(q.clone());
                }
            }
        }
    }

    let mut mod_edges_map: crate::model::FastMap<(&str, &str), usize> =
        crate::model::FastMap::default();
    let mut file_in_deg: crate::model::FastMap<i64, usize> = crate::model::FastMap::default();
    let mut file_out_deg: crate::model::FastMap<i64, usize> = crate::model::FastMap::default();
    for e in &agg {
        if !matches!(
            e.kind,
            EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
        ) || e.count == 0
        {
            continue;
        }
        let (Some(sm), Some(dm)) = (
            file_mod.get(&e.src_file_id),
            file_mod.get(&e.dst_file_id),
        ) else {
            continue;
        };
        if e.src_file_id != e.dst_file_id {
            *file_out_deg.entry(e.src_file_id).or_insert(0) += e.count as usize;
            *file_in_deg.entry(e.dst_file_id).or_insert(0) += e.count as usize;
        }
        if sm != dm {
            *mod_edges_map.entry((sm.as_str(), dm.as_str())).or_insert(0) += e.count as usize;
        }
    }

    let mut modules: Vec<Value> = mod_files
        .iter()
        .map(|(m, &fc)| {
            let role = mod_role
                .get(m)
                .and_then(|rm| rm.iter().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))))
                .map(|(r, _)| r.clone());
            json!({
                "name": m,
                "files": fc,
                "lines": mod_lines.get(m).copied().unwrap_or(0),
                "symbols": mod_syms.get(m).copied().unwrap_or(0),
                "rank": ((mod_pr_fx.get(m).map(|v| v.value()).unwrap_or(0.0)) * 100.0).round() / 100.0,
                "role": role,
                "key_symbols": mod_key_syms.get(m).cloned().unwrap_or_default(),
            })
        })
        .collect();
    modules.sort_by(|a, b| {
        b["rank"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&a["rank"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["name"].as_str().unwrap_or(""))
            })
    });
    modules.truncate(48);

    let mut mod_edges: Vec<((String, String), usize)> = mod_edges_map
        .into_iter()
        .map(|((a, b), c)| ((a.to_string(), b.to_string()), c))
        .collect();
    mod_edges.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    mod_edges.truncate(80);
    let mod_edges_json: Vec<Value> = mod_edges
        .into_iter()
        .map(|((from, to), weight)| json!({"from": from, "to": to, "weight": weight}))
        .collect();

    // Enrich Louvain clusters with dominant cached Laya role
    let clusters_json: Vec<Value> = clusters
        .iter()
        .take(36)
        .map(|c| {
            let mut rcounts: HashMap<&str, usize> = HashMap::new();
            for fp in &c.files {
                if let Some((_, role, _)) = cached_roles.get(fp) {
                    *rcounts.entry(role.as_str()).or_insert(0) += 1;
                }
            }
            let dom_role = rcounts
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(r, _)| r.to_string());
            json!({
                "id": c.id,
                "name": c.name,
                "files": c.files.len(),
                "file_list": c.files,
                "lines": c.total_lines,
                "symbols": c.total_symbols,
                "rank": c.pagerank_sum,
                "role": dom_role,
                "key_symbols": c.top_symbols,
            })
        })
        .collect();
    let cluster_edges_json: Vec<Value> = cluster_edges
        .into_iter()
        .take(80)
        .map(|((from, to), weight)| json!({"from": from, "to": to, "weight": weight}))
        .collect();

    let cycle_file_set: HashSet<&str> = file_cycles
        .iter()
        .flat_map(|c| c.iter().map(|s| s.as_str()))
        .collect();

    let nodes: Vec<Value> = ranked_files
        .iter()
        .map(|(f, r)| {
            let role = cached_roles
                .get(&f.path)
                .filter(|(h, _, _)| h == &f.hash)
                .map(|(_, role, _)| role.clone());
            let mk = file_mod.get(&f.id).map(|s| s.as_str()).unwrap_or("<root>");
            let (cid, cname) = file_to_cluster
                .get(f.path.as_str())
                .copied()
                .unwrap_or((0, mk));
            let top_syms: Vec<Value> = syms
                .first_by_file
                .get(&f.id)
                .map(|v| {
                    v.iter()
                        .map(|s| {
                            json!({
                                "name": s.qualified_name,
                                "kind": s.kind.as_str(),
                                "lines": format!("{}-{}", s.start_line, s.end_line),
                                "sig": s.signature,
                                "exported": s.exported,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": f.id,
                "path": f.path,
                "module": mk,
                "cluster_id": cid,
                "cluster": cname,
                "lang": f.language.as_str(),
                "lines": f.line_count,
                "is_test": f.is_test,
                "in_cycle": cycle_file_set.contains(f.path.as_str()),
                "in_deg": file_in_deg.get(&f.id).copied().unwrap_or(0),
                "out_deg": file_out_deg.get(&f.id).copied().unwrap_or(0),
                "rank": (*r * 100.0).round() / 100.0,
                "role": role,
                "symbols": top_syms,
            })
        })
        .collect();

    // Deduplicated file-to-file links among included nodes (up to 1500) directly from Q2 agg.
    let mut link_counts: crate::model::FastMap<(i64, i64, &'static str), usize> =
        crate::model::FastMap::default();
    for e in &agg {
        if e.src_file_id == e.dst_file_id || e.count == 0 {
            continue;
        }
        if included_fids.contains(&e.src_file_id) && included_fids.contains(&e.dst_file_id) {
            *link_counts
                .entry((e.src_file_id, e.dst_file_id, e.kind.as_str()))
                .or_insert(0) += e.count as usize;
        }
    }
    let mut link_vec: Vec<((i64, i64, &'static str), usize)> = link_counts.into_iter().collect();
    // Break ties before truncation, independent of both hash order and database IDs.
    link_vec.sort_by_key(|&((src, dst, kind), count)| {
        (std::cmp::Reverse(count), &file_by_id[&src].path, &file_by_id[&dst].path, kind)
    });
    link_vec.truncate(1500);
    let links: Vec<Value> = link_vec
        .into_iter()
        .map(|((src, dst, kind), count)| {
            json!({"source": src, "target": dst, "kind": kind, "count": count})
        })
        .collect();

    // Top 400 production symbols for instant client-side Cmd+K fuzzy search
    let sym_index: Vec<Value> = syms
        .top
        .iter()
        .map(|t| {
            let s = &t.sym;
            json!({
                "name": s.qualified_name,
                "file": t.file_path,
                "kind": s.kind.as_str(),
                "lines": format!("{}-{}", s.start_line, s.end_line),
                "sig": s.signature,
            })
        })
        .collect();

    let repo_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo");
    let laya_on = crate::laya::check_health_latency(&crate::laya::effective_laya_url()).is_some();
    let abs_root = if include_abs_root {
        Some(repo_root.to_string_lossy().replace('\\', "/"))
    } else {
        None
    };

    Ok(json!({
        "repo": repo_name,
        "abs_root": abs_root,
        "version": env!("CARGO_PKG_VERSION"),
        "laya_online": laya_on,
        "counts": {
            "files": files.len(),
            "symbols": syms.total,
            "edges": edges_len,
            "clusters": clusters.len(),
            "file_cycles": file_cycles.len(),
            "module_cycles": module_cycles.len(),
        },
        "modules": modules,
        "module_edges": mod_edges_json,
        "clusters": clusters_json,
        "cluster_edges": cluster_edges_json,
        "god_nodes": god_nodes,
        "file_cycles": file_cycles,
        "module_cycles": module_cycles,
        "nodes": nodes,
        "links": links,
        "top_symbols": sym_index,
    }))
}

/// Export a 100% self-contained single-file offline HTML explorer (`ripgraph ui --export graph.html`).
pub fn export_ui_html(repo_root: &Path, output_path: &Path) -> Result<()> {
    let overview = build_ui_overview_with_options(repo_root, false)?;
    // Escape `<`, `>`, `&` as JSON unicode escapes so neither `</script>`, `</SCRIPT>`, nor `<!--`
    // inside untrusted repo symbols/paths can ever break out of the embedded <script> block.
    let json_str = serde_json::to_string(&overview)?
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    let html = UI_HTML_TEMPLATE.replace("/*__STATIC_DATA__*/null", &json_str);
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(output_path, html)
        .with_context(|| format!("writing static UI HTML to {}", output_path.display()))?;
    Ok(())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_query_params(raw_query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

/// Strict Host/Origin guard to prevent DNS rebinding and cross-origin reads against `ripgraph ui`.
pub fn is_allowed_host(host: &str, actual_port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == format!("127.0.0.1:{}", actual_port)
        || h == format!("localhost:{}", actual_port)
        || h == format!("[::1]:{}", actual_port)
        || (actual_port == 80 && (h == "127.0.0.1" || h == "localhost"))
}

fn is_allowed_origin(origin: &str, actual_port: u16) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    o == format!("http://127.0.0.1:{}", actual_port)
        || o == format!("http://localhost:{}", actual_port)
        || o == format!("http://[::1]:{}", actual_port)
}

fn write_http_response(
    stream: &mut std::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) {
    let hdr = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

/// Start an on-demand foreground local HTTP explorer (`ripgraph ui`) serving the 4-view SPA +
/// live `/api/overview`, `/api/search`, `/api/impact`, `/api/slice`, `/api/outline`, `/api/diff`,
/// `/api/path`, `/api/dead`, and `/api/cycles` endpoints. Zero daemon: exits on Ctrl+C.
pub fn serve_ui(repo_root: &Path, port: u16, auto_open: bool) -> Result<()> {
    let db = crate::store::resolve_db_path(repo_root);
    if !db.exists() {
        let _ = crate::index_repo(repo_root, 400, false)?;
    }

    let listener = TcpListener::bind(("127.0.0.1", port))
        .with_context(|| format!("binding ripgraph UI on 127.0.0.1:{}", port))?;
    let actual_port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{}", actual_port);
    eprintln!(
        "ripgraph UI v{} listening at {} (on-demand, zero daemon — press Ctrl+C to stop)",
        env!("CARGO_PKG_VERSION"),
        url
    );
    if auto_open {
        open_browser(&url);
    }

    let mut cached_overview: Option<(i64, i64, Value)> = None;
    for stream in listener.incoming().flatten() {
        let mut stream = stream;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let mut buf = [0u8; 8192];
        let n = match stream.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => continue,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let mut lines = req.lines();
        let first_line = lines.next().unwrap_or("");
        let mut host_hdr: Option<&str> = None;
        let mut origin_hdr: Option<&str> = None;
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("host") {
                    host_hdr = Some(v.trim());
                } else if k.eq_ignore_ascii_case("origin") {
                    origin_hdr = Some(v.trim());
                }
            }
        }
        let host_ok = host_hdr
            .map(|h| is_allowed_host(h, actual_port))
            .unwrap_or(false);
        let origin_ok = origin_hdr
            .map(|o| is_allowed_origin(o, actual_port))
            .unwrap_or(true);
        if !host_ok || !origin_ok {
            write_http_response(&mut stream, "403 Forbidden", "text/plain", b"Forbidden");
            continue;
        }
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");
        let (path, raw_q) = target.split_once('?').unwrap_or((target, ""));
        let params = parse_query_params(raw_q);

        match path {
            "/" | "/index.html" => {
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "text/html; charset=utf-8",
                    UI_HTML_TEMPLATE.as_bytes(),
                );
            }
            "/api/overview" => {
                let cur_gens = GraphStore::open_readonly_main(repo_root)
                    .ok()
                    .map(|st| (st.graph_gen().unwrap_or(0), st.file_roles_gen().unwrap_or(0)));
                let overview_res = match (&mut cached_overview, cur_gens) {
                    (Some((gg, rg, val)), Some((cgg, crg))) if *gg == cgg && *rg == crg => {
                        let laya_on = crate::laya::check_health_latency(
                            &crate::laya::effective_laya_url(),
                        )
                        .is_some();
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("laya_online".to_string(), json!(laya_on));
                        }
                        Ok(val.clone())
                    }
                    _ => build_ui_overview_with_options(repo_root, true).map(|val| {
                        if let Some((cgg, crg)) = cur_gens {
                            cached_overview = Some((cgg, crg, val.clone()));
                        }
                        val
                    }),
                };
                match overview_res {
                    Ok(val) => {
                        let body = serde_json::to_vec(&val).unwrap_or_default();
                        write_http_response(&mut stream, "200 OK", "application/json", &body);
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "500 Internal Server Error",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/search" => {
                let q = params.get("q").map(|s| s.as_str()).unwrap_or("");
                let clf = params
                    .get("clf")
                    .map(|s| ClassifierBackend::from_str(s))
                    .unwrap_or(ClassifierBackend::None);
                match crate::run_query(repo_root, q, 2600, 2, clf, OutputFormat::Json, false) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/impact" => {
                let sym = params.get("sym").map(|s| s.as_str()).unwrap_or("");
                let task = params
                    .get("task")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty());
                let clf = if task.is_some() {
                    ClassifierBackend::Auto
                } else {
                    ClassifierBackend::None
                };
                match crate::run_multi_impact(
                    repo_root,
                    &[sym.to_string()],
                    task,
                    3,
                    16,
                    5000,
                    clf,
                    OutputFormat::Json,
                    false,
                    true,
                    ImpactDirection::Both,
                ) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/slice" => {
                let spec = params.get("spec").map(|s| s.as_str()).unwrap_or("");
                match crate::run_slice(
                    repo_root,
                    &[spec.to_string()],
                    5000,
                    OutputFormat::Json,
                    false,
                ) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/outline" => {
                let file = params.get("file").map(|s| s.as_str()).unwrap_or("");
                match crate::run_outline(
                    repo_root,
                    &[file.to_string()],
                    4000,
                    OutputFormat::Json,
                    false,
                ) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/diff" => {
                let base = params
                    .get("base")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty());
                match crate::run_diff_with_options(
                    repo_root,
                    base,
                    4000,
                    ClassifierBackend::None,
                    OutputFormat::Json,
                    false,
                    false,
                    false,
                ) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/path" => {
                let from = params.get("from").map(|s| s.as_str()).unwrap_or("");
                let to = params.get("to").map(|s| s.as_str()).unwrap_or("");
                let max_hops = params
                    .get("max_hops")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(6);
                match crate::run_path(repo_root, from, to, max_hops, OutputFormat::Json, false) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/dead" => {
                let inc_exp = params
                    .get("include_exported")
                    .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
                match crate::run_dead(repo_root, None, inc_exp, None, OutputFormat::Json, false) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            "/api/cycles" => {
                let level = params.get("level").map(|s| s.as_str()).unwrap_or("file");
                match crate::run_cycles(repo_root, level, OutputFormat::Json, false) {
                    Ok(body) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            body.as_bytes(),
                        );
                    }
                    Err(e) => {
                        let body =
                            serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "application/json",
                            &body,
                        );
                    }
                }
            }
            _ => {
                write_http_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
            }
        }
    }
    Ok(())
}
