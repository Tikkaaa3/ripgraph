use crate::graph::CodeGraph;
use crate::model::{EdgeKind, ImpactDirection};
use crate::packer::OutputFormat;
use crate::reranker::ClassifierBackend;
use crate::store::GraphStore;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

/// Build a compact JSON graph snapshot for the interactive 4-view UI (both live server & static `--export`).
pub fn build_ui_overview(repo_root: &Path) -> Result<Value> {
    let store = GraphStore::open(repo_root)?;
    let files = store.all_files()?;
    let symbols = store.all_symbols()?;
    let edges = store.all_edges()?;
    let cached_roles = store.get_file_roles().unwrap_or_default();

    let graph = CodeGraph::build(files.clone(), symbols.clone(), edges.clone());
    let pr = graph.file_pagerank(None, 0.85, 20);

    let file_by_id: HashMap<i64, &crate::model::FileRecord> = files.iter().map(|f| (f.id, f)).collect();
    let mut syms_by_file: HashMap<i64, Vec<&crate::model::Symbol>> = HashMap::new();
    for s in &symbols {
        syms_by_file.entry(s.file_id).or_default().push(s);
    }

    let mod_key = |path: &str| -> String {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() <= 1 {
            "<root>".to_string()
        } else if parts.len() == 2 {
            parts[0].to_string()
        } else {
            format!("{}/{}", parts[0], parts[1])
        }
    };

    // Modules summary
    let mut mod_files: HashMap<String, usize> = HashMap::new();
    let mut mod_lines: HashMap<String, usize> = HashMap::new();
    let mut mod_syms: HashMap<String, usize> = HashMap::new();
    let mut mod_pr: HashMap<String, f64> = HashMap::new();
    let mut mod_role: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut mod_key_syms: HashMap<String, Vec<String>> = HashMap::new();

    for f in &files {
        let mk = mod_key(&f.path);
        *mod_files.entry(mk.clone()).or_insert(0) += 1;
        *mod_lines.entry(mk.clone()).or_insert(0) += f.line_count;
        *mod_pr.entry(mk.clone()).or_insert(0.0) += pr.get(&f.id).copied().unwrap_or(0.0);
        if let Some((h, role, _)) = cached_roles.get(&f.path) {
            if h == &f.hash {
                *mod_role.entry(mk.clone()).or_default().entry(role.clone()).or_insert(0) += 1;
            }
        }
        if let Some(fsyms) = syms_by_file.get(&f.id) {
            *mod_syms.entry(mk.clone()).or_insert(0) += fsyms.len();
            let ks = mod_key_syms.entry(mk).or_default();
            for s in fsyms.iter().filter(|s| s.exported && !s.is_test) {
                if ks.len() < 8 && !ks.contains(&s.qualified_name) {
                    ks.push(s.qualified_name.clone());
                }
            }
        }
    }

    let mut mod_edges_map: HashMap<(String, String), usize> = HashMap::new();
    for e in &edges {
        if !matches!(
            e.kind,
            EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
        ) {
            continue;
        }
        let (Some(sf), Some(df)) = (file_by_id.get(&e.src_file_id), file_by_id.get(&e.dst_file_id)) else {
            continue;
        };
        let sm = mod_key(&sf.path);
        let dm = mod_key(&df.path);
        if sm != dm {
            *mod_edges_map.entry((sm, dm)).or_insert(0) += 1;
        }
    }

    let mut modules: Vec<Value> = mod_files
        .iter()
        .map(|(m, &fc)| {
            let role = mod_role
                .get(m)
                .and_then(|rm| rm.iter().max_by_key(|(_, c)| *c))
                .map(|(r, _)| r.clone());
            json!({
                "name": m,
                "files": fc,
                "lines": mod_lines.get(m).copied().unwrap_or(0),
                "symbols": mod_syms.get(m).copied().unwrap_or(0),
                "rank": ((mod_pr.get(m).copied().unwrap_or(0.0)) * 100.0).round() / 100.0,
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
    });
    modules.truncate(40);

    let mut mod_edges: Vec<((String, String), usize)> = mod_edges_map.into_iter().collect();
    mod_edges.sort_by(|a, b| b.1.cmp(&a.1));
    mod_edges.truncate(50);
    let mod_edges_json: Vec<Value> = mod_edges
        .into_iter()
        .map(|((from, to), weight)| json!({"from": from, "to": to, "weight": weight}))
        .collect();

    // Top 90 non-test files (plus top 10 test files) for interactive canvas graph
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
    ranked_files.truncate(90);

    let included_fids: HashMap<i64, usize> = ranked_files
        .iter()
        .enumerate()
        .map(|(idx, (f, _))| (f.id, idx))
        .collect();

    let nodes: Vec<Value> = ranked_files
        .iter()
        .map(|(f, r)| {
            let role = cached_roles
                .get(&f.path)
                .filter(|(h, _, _)| h == &f.hash)
                .map(|(_, role, _)| role.clone());
            let top_syms: Vec<Value> = syms_by_file
                .get(&f.id)
                .map(|v| {
                    v.iter()
                        .take(12)
                        .map(|s| {
                            json!({
                                "name": s.qualified_name,
                                "kind": s.kind.as_str(),
                                "lines": format!("{}-{}", s.start_line, s.end_line),
                                "sig": s.signature,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": f.id,
                "path": f.path,
                "module": mod_key(&f.path),
                "lang": f.language.as_str(),
                "lines": f.line_count,
                "is_test": f.is_test,
                "rank": (*r * 100.0).round() / 100.0,
                "role": role,
                "symbols": top_syms,
            })
        })
        .collect();

    // Deduplicated file-to-file links among included nodes
    let mut link_counts: HashMap<(i64, i64, &'static str), usize> = HashMap::new();
    for e in &edges {
        if e.src_file_id == e.dst_file_id {
            continue;
        }
        if included_fids.contains_key(&e.src_file_id) && included_fids.contains_key(&e.dst_file_id) {
            *link_counts
                .entry((e.src_file_id, e.dst_file_id, e.kind.as_str()))
                .or_insert(0) += 1;
        }
    }
    let mut link_vec: Vec<((i64, i64, &'static str), usize)> = link_counts.into_iter().collect();
    link_vec.sort_by(|a, b| b.1.cmp(&a.1));
    link_vec.truncate(280);
    let links: Vec<Value> = link_vec
        .into_iter()
        .map(|((src, dst, kind), count)| {
            json!({"source": src, "target": dst, "kind": kind, "count": count})
        })
        .collect();

    // Top 200 exported production symbols for instant static fallback search
    let mut top_symbols: Vec<(f64, &crate::model::Symbol)> = symbols
        .iter()
        .filter(|s| !s.is_test)
        .map(|s| {
            let r = pr.get(&s.file_id).copied().unwrap_or(0.0) + if s.exported { 0.2 } else { 0.0 };
            (r, s)
        })
        .collect();
    top_symbols.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    top_symbols.truncate(250);
    let sym_index: Vec<Value> = top_symbols
        .into_iter()
        .map(|(_, s)| {
            json!({
                "name": s.qualified_name,
                "file": s.file_path,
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

    Ok(json!({
        "repo": repo_name,
        "version": env!("CARGO_PKG_VERSION"),
        "laya_online": laya_on,
        "counts": {
            "files": files.len(),
            "symbols": symbols.len(),
            "edges": edges.len(),
        },
        "modules": modules,
        "module_edges": mod_edges_json,
        "nodes": nodes,
        "links": links,
        "top_symbols": sym_index,
    }))
}

/// Export a 100% self-contained single-file offline HTML explorer (`ripgraph ui --export graph.html`).
pub fn export_ui_html(repo_root: &Path, output_path: &Path) -> Result<()> {
    let overview = build_ui_overview(repo_root)?;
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
/// live `/api/overview`, `/api/search`, `/api/impact`, and `/api/slice` endpoints. Zero daemon: exits on Ctrl+C.
pub fn serve_ui(repo_root: &Path, port: u16, auto_open: bool) -> Result<()> {
    // Ensure index exists before opening UI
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
            "/api/overview" => match build_ui_overview(repo_root) {
                Ok(val) => {
                    let body = serde_json::to_vec(&val).unwrap_or_default();
                    write_http_response(&mut stream, "200 OK", "application/json", &body);
                }
                Err(e) => {
                    let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                    write_http_response(&mut stream, "500 Internal Server Error", "application/json", &body);
                }
            },
            "/api/search" => {
                let q = params.get("q").map(|s| s.as_str()).unwrap_or("");
                let clf = params
                    .get("clf")
                    .map(|s| ClassifierBackend::from_str(s))
                    .unwrap_or(ClassifierBackend::None);
                match crate::run_query(repo_root, q, 2600, 2, clf, OutputFormat::Json, false) {
                    Ok(body) => {
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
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
                    12,
                    4000,
                    clf,
                    OutputFormat::Json,
                    false,
                    false,
                    ImpactDirection::Both,
                ) {
                    Ok(body) => {
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
                    }
                }
            }
            "/api/slice" => {
                let spec = params.get("spec").map(|s| s.as_str()).unwrap_or("");
                match crate::run_slice(
                    repo_root,
                    &[spec.to_string()],
                    4000,
                    OutputFormat::Json,
                    false,
                ) {
                    Ok(body) => {
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
                    }
                }
            }
            "/api/diff" => {
                let base = params.get("base").map(|s| s.trim()).filter(|s| !s.is_empty());
                match crate::run_diff(
                    repo_root,
                    base,
                    3500,
                    ClassifierBackend::None,
                    OutputFormat::Json,
                    false,
                ) {
                    Ok(body) => {
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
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
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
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
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
                    }
                }
            }
            "/api/cycles" => {
                let level = params.get("level").map(|s| s.as_str()).unwrap_or("file");
                match crate::run_cycles(repo_root, level, OutputFormat::Json, false) {
                    Ok(body) => {
                        write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
                    }
                    Err(e) => {
                        let body = serde_json::to_vec(&json!({"error": e.to_string()})).unwrap_or_default();
                        write_http_response(&mut stream, "400 Bad Request", "application/json", &body);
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

const UI_HTML_TEMPLATE: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>ripgraph UI — Local Code Graph Explorer</title>
<style>
  :root { --bg:#0d1117; --panel:#161b22; --border:#30363d; --text:#e6edf3; --muted:#8b949e; --accent:#58a6ff; --green:#3fb950; --amber:#d29922; --red:#f85149; --purple:#bc8cff; }
  * { box-sizing:border-box; }
  body { margin:0; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif; background:var(--bg); color:var(--text); display:flex; flex-direction:column; height:100vh; overflow:hidden; }
  header { display:flex; align-items:center; justify-content:space-between; padding:10px 18px; border-bottom:1px solid var(--border); background:var(--panel); gap:12px; }
  .brand { font-weight:700; font-size:15px; display:flex; align-items:center; gap:10px; }
  .pill { font-size:11px; padding:2px 8px; border-radius:999px; border:1px solid var(--border); color:var(--muted); }
  .pill.on { border-color:var(--green); color:var(--green); }
  nav { display:flex; gap:6px; }
  nav button { background:transparent; border:1px solid transparent; color:var(--muted); padding:6px 12px; border-radius:6px; cursor:pointer; font-size:13px; font-weight:500; }
  nav button.active { background:#21262d; border-color:var(--border); color:var(--text); }
  main { flex:1; overflow:hidden; display:flex; }
  .view { display:none; width:100%; height:100%; overflow:auto; padding:18px; }
  .view.active { display:block; }
  .view.flex.active { display:flex; padding:0; }
  .grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(300px,1fr)); gap:12px; }
  .card { background:var(--panel); border:1px solid var(--border); border-radius:8px; padding:14px; }
  .card h3 { margin:0 0 6px; font-size:14px; display:flex; align-items:center; justify-content:space-between; }
  .meta { color:var(--muted); font-size:12px; margin-bottom:8px; }
  .tag { font-size:11px; padding:1px 7px; border-radius:4px; background:#21262d; color:var(--accent); font-family:ui-monospace,monospace; }
  .role-auth { color:#f778ba; } .role-storage { color:#3fb950; } .role-routing { color:#58a6ff; } .role-worker { color:#d29922; } .role-entrypoint { color:#bc8cff; } .role-core { color:#8b949e; }
  .syms { display:flex; flex-wrap:wrap; gap:5px; margin-top:6px; }
  .sym-btn { background:#0d1117; border:1px solid var(--border); color:var(--text); font-family:ui-monospace,monospace; font-size:11px; padding:2px 6px; border-radius:4px; cursor:pointer; }
  .sym-btn:hover { border-color:var(--accent); color:var(--accent); }
  #graph-wrap { flex:1; position:relative; background:#090d13; }
  #graph-canvas { width:100%; height:100%; display:block; cursor:grab; }
  #graph-side { width:340px; border-left:1px solid var(--border); background:var(--panel); padding:14px; overflow:auto; }
  .toolbar { display:flex; gap:8px; margin-bottom:14px; flex-wrap:wrap; }
  input[type=text] { background:#0d1117; border:1px solid var(--border); color:var(--text); padding:7px 10px; border-radius:6px; font-size:13px; flex:1; min-width:200px; }
  button.primary { background:#238636; border:1px solid #2ea043; color:#fff; padding:7px 14px; border-radius:6px; cursor:pointer; font-weight:600; font-size:13px; }
  button.secondary { background:#21262d; border:1px solid var(--border); color:var(--text); padding:6px 12px; border-radius:6px; cursor:pointer; font-size:12px; }
  pre { background:#0d1117; border:1px solid var(--border); border-radius:6px; padding:10px; overflow:auto; font-size:12px; line-height:1.45; font-family:ui-monospace,Consolas,monospace; }
  .risk-high { color:var(--red); font-weight:700; }
  .risk-medium { color:var(--amber); font-weight:700; }
  .risk-safe { color:var(--green); font-weight:700; }
  .row { padding:6px 8px; border-bottom:1px solid #21262d; font-size:12px; display:flex; justify-content:space-between; gap:8px; align-items:center; }
</style>
</head>
<body>
<header>
  <div class="brand">
    <span>ripgraph UI</span>
    <span id="repo-badge" class="pill">loading...</span>
    <span id="stats-badge" class="pill"></span>
    <span id="laya-badge" class="pill">Laya: checking</span>
  </div>
  <nav>
    <button class="active" data-view="arch">Architecture</button>
    <button data-view="graph">Call Graph</button>
    <button data-view="impact">Blast Radius</button>
    <button data-view="search">Search &amp; Slice</button>
  </nav>
</header>
<main>
  <section id="view-arch" class="view active">
    <div id="arch-modules" class="grid"></div>
    <h3 style="margin:20px 0 8px;font-size:14px;">Top Cross-Module Dependencies</h3>
    <div id="arch-edges" class="card"></div>
  </section>

  <section id="view-graph" class="view flex">
    <div id="graph-wrap">
      <canvas id="graph-canvas"></canvas>
      <div style="position:absolute;top:10px;left:10px;display:flex;gap:6px;">
        <input id="graph-filter" type="text" placeholder="Filter file or module..." style="width:220px;flex:none;" />
        <button id="graph-reset" class="secondary">Reset View</button>
      </div>
    </div>
    <aside id="graph-side">
      <h3 style="margin-top:0;font-size:14px;">Node Inspector</h3>
      <div id="node-info" class="meta">Click any node in the graph to inspect its symbols, dependencies, and blast radius.</div>
    </aside>
  </section>

  <section id="view-impact" class="view">
    <div class="toolbar">
      <input id="impact-sym" type="text" placeholder="Symbol (e.g. Handle::current or path:Symbol)" />
      <input id="impact-task" type="text" placeholder="Optional --task planned change (enables Laya risk triage)" />
      <button id="impact-run" class="primary">Trace Blast Radius</button>
    </div>
    <div id="impact-out" class="meta">Enter any symbol above or click a symbol from Architecture / Graph / Search.</div>
  </section>

  <section id="view-search" class="view">
    <div class="toolbar">
      <input id="search-q" type="text" placeholder="Search symbols or conceptual query..." />
      <button id="search-run" class="primary">Search</button>
    </div>
    <div style="display:grid;grid-template-columns:1fr 1.2fr;gap:14px;">
      <div id="search-results" class="card"></div>
      <div id="slice-viewer" class="card"><div class="meta">Click a symbol to inspect its source slice.</div></div>
    </div>
  </section>
</main>
<script>
const STATIC_DATA = /*__STATIC_DATA__*/null;
let DATA = null;

function esc(s){return String(s||"").replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));}

document.addEventListener('click',e=>{
  const impBtn=e.target.closest('[data-impact]');
  if(impBtn){openImpact(impBtn.getAttribute('data-impact'));return;}
  const slBtn=e.target.closest('[data-slice]');
  if(slBtn){viewSlice(slBtn.getAttribute('data-slice'));return;}
});

document.querySelectorAll('nav button').forEach(btn=>{
  btn.onclick=()=>{
    document.querySelectorAll('nav button').forEach(b=>b.classList.remove('active'));
    document.querySelectorAll('.view').forEach(v=>v.classList.remove('active'));
    btn.classList.add('active');
    document.getElementById('view-'+btn.dataset.view).classList.add('active');
    if(btn.dataset.view==='graph') drawGraph();
  };
});

function openImpact(sym){
  document.querySelector('nav button[data-view="impact"]').click();
  document.getElementById('impact-sym').value=sym;
  runImpact();
}

function renderArch(){
  const wrap=document.getElementById('arch-modules');
  wrap.innerHTML=(DATA.modules||[]).map(m=>`
    <div class="card">
      <h3><span>${esc(m.name)}</span>${m.role?`<span class="tag role-${esc(m.role)}">${esc(m.role)}</span>`:''}</h3>
      <div class="meta">${m.files} files · ${m.lines} lines · ${m.symbols} symbols · rank ${m.rank}</div>
      <div class="syms">${(m.key_symbols||[]).map(s=>`<button class="sym-btn" data-impact="${esc(s)}">${esc(s)}</button>`).join('')}</div>
    </div>`).join('');
  const ed=document.getElementById('arch-edges');
  ed.innerHTML=(DATA.module_edges||[]).slice(0,25).map(e=>
    `<div class="row"><span><code>${esc(e.from)}</code> → <code>${esc(e.to)}</code></span><span class="tag">${e.weight} edges</span></div>`
  ).join('')||'<div class="meta">No cross-module edges.</div>';
}

// Interactive Pan/Zoom Force-Seeded Canvas Graph (100% offline, zero external libs)
let nodesPos=[], cam={x:0,y:0,z:1}, drag=null, selectedId=null;
const ROLE_COLOR={auth:'#f778ba',storage:'#3fb950',routing:'#58a6ff',worker:'#d29922',entrypoint:'#bc8cff',config:'#79c0ff',errors:'#f85149',core:'#8b949e'};

function layoutGraph(){
  const nodes=DATA.nodes||[];
  const mods=[...new Set(nodes.map(n=>n.module))];
  nodesPos=nodes.map((n,i)=>{
    const mi=mods.indexOf(n.module);
    const a1=(mi/Math.max(1,mods.length))*Math.PI*2;
    const a2=((i%12)/12)*Math.PI*2;
    const r=140+((i*17)%160);
    return { ...n, x:Math.cos(a1)*220+Math.cos(a2)*r*0.55, y:Math.sin(a1)*220+Math.sin(a2)*r*0.55, rad:Math.max(5,Math.min(14,5+Math.sqrt(n.rank||0)*6)) };
  });
}

function drawGraph(){
  const c=document.getElementById('graph-canvas');
  const rect=c.parentElement.getBoundingClientRect();
  c.width=rect.width*devicePixelRatio; c.height=rect.height*devicePixelRatio;
  const ctx=c.getContext('2d');
  ctx.setTransform(devicePixelRatio,0,0,devicePixelRatio,0,0);
  ctx.clearRect(0,0,rect.width,rect.height);
  const q=(document.getElementById('graph-filter').value||'').toLowerCase();
  const byId=new Map(nodesPos.map(n=>[n.id,n]));
  ctx.save();
  ctx.translate(rect.width/2+cam.x, rect.height/2+cam.y);
  ctx.scale(cam.z,cam.z);
  ctx.strokeStyle='rgba(88,166,255,0.18)'; ctx.lineWidth=1;
  for(const l of (DATA.links||[])){
    const a=byId.get(l.source), b=byId.get(l.target);
    if(!a||!b) continue;
    ctx.beginPath(); ctx.moveTo(a.x,a.y); ctx.lineTo(b.x,b.y); ctx.stroke();
  }
  ctx.font='10px ui-monospace,monospace';
  for(const n of nodesPos){
    const match=!q||n.path.toLowerCase().includes(q)||n.module.toLowerCase().includes(q);
    ctx.globalAlpha=match?1:0.15;
    ctx.fillStyle=n.role?ROLE_COLOR[n.role]||'#58a6ff':(n.is_test?'#6e7681':'#58a6ff');
    ctx.beginPath(); ctx.arc(n.x,n.y,n.rad,0,Math.PI*2); ctx.fill();
    if(n.id===selectedId){ctx.strokeStyle='#fff';ctx.lineWidth=2;ctx.stroke();}
    if(cam.z>0.75||n.rad>=8){
      ctx.fillStyle='#c9d1d9';
      const label=n.path.split('/').pop();
      ctx.fillText(label,n.x+n.rad+3,n.y+3);
    }
  }
  ctx.restore();
}

function setupCanvasEvents(){
  const c=document.getElementById('graph-canvas');
  c.onwheel=e=>{e.preventDefault();cam.z=Math.max(0.25,Math.min(4,cam.z*(e.deltaY<0?1.12:0.89)));drawGraph();};
  c.onmousedown=e=>{drag={x:e.clientX,y:e.clientY,cx:cam.x,cy:cam.y,moved:false};};
  window.onmousemove=e=>{if(!drag)return;const dx=e.clientX-drag.x,dy=e.clientY-drag.y;if(Math.hypot(dx,dy)>3)drag.moved=true;cam.x=drag.cx+dx;cam.y=drag.cy+dy;drawGraph();};
  window.onmouseup=e=>{
    if(drag&&!drag.moved){
      const rect=c.getBoundingClientRect();
      const wx=(e.clientX-rect.left-rect.width/2-cam.x)/cam.z;
      const wy=(e.clientY-rect.top-rect.height/2-cam.y)/cam.z;
      const hit=nodesPos.find(n=>Math.hypot(n.x-wx,n.y-wy)<=n.rad+4);
      if(hit){selectedId=hit.id;showNode(hit);drawGraph();}
    }
    drag=null;
  };
  document.getElementById('graph-filter').oninput=drawGraph;
  document.getElementById('graph-reset').onclick=()=>{cam={x:0,y:0,z:1};drawGraph();};
}

function showNode(n){
  document.getElementById('node-info').innerHTML=`
    <div style="font-family:ui-monospace,monospace;color:#e6edf3;margin-bottom:6px;">${esc(n.path)}</div>
    <div class="meta">${esc(n.lang)} · ${n.lines} lines · rank ${n.rank}${n.role?` · role: ${esc(n.role)}`:''}</div>
    <div class="syms">${(n.symbols||[]).map(s=>`<button class="sym-btn" data-impact="${esc(n.path)}:${esc(s.name)}">${esc(s.name)} (${esc(s.lines)})</button>`).join('')||'<span class="meta">No symbols</span>'}</div>`;
}

async function runImpact(){
  const sym=document.getElementById('impact-sym').value.trim();
  const task=document.getElementById('impact-task').value.trim();
  const out=document.getElementById('impact-out');
  if(!sym)return;
  if(STATIC_DATA){out.innerHTML='<div class="card">Live impact &amp; Laya risk triage requires running <code>ripgraph ui</code> locally (static export mode is read-only).</div>';return;}
  out.innerHTML='<div class="meta">Tracing blast radius...</div>';
  const r=await fetch('/api/impact?sym='+encodeURIComponent(sym)+'&task='+encodeURIComponent(task));
  const j=await r.json();
  if(j.error){out.innerHTML=`<div class="card" style="color:var(--red)">${esc(j.error)}</div>`;return;}
  const rep=j.report;
  let html=`<div class="card" style="margin-bottom:12px;">
    <h3><span>${esc(rep.target.file_path)}:${esc(rep.target.qualified_name)}</span><span class="tag">${esc(rep.coverage)} · ${esc(j.classifier)}</span></h3>
    <div class="meta">Lines ${rep.target.start_line}-${rep.target.end_line} · Prod Hop-1: ${rep.prod_hop1_count} · Hop-2: ${(rep.hop2_callers||[]).length} · Hop-3: ${(rep.hop3_callers||[]).length}</div>
  </div>`;
  if((rep.risk_triage||[]).length){
    html+=`<div class="card" style="margin-bottom:12px;"><h3>Semantic Risk Triage (${esc(j.classifier)})</h3>`+
      rep.risk_triage.map(t=>`<div class="row"><span class="risk-${esc(t.level)}">[${esc(t.level).toUpperCase()} ${t.score.toFixed(2)}]</span><code>${esc(t.file_path)}:${esc(t.caller_qname)} (L${t.line})</code><span class="meta">${esc(t.reason)}</span></div>`).join('')+`</div>`;
  }
  html+=`<div class="card"><h3>Direct Caller Files (${(rep.all_hop1_files||[]).length})</h3>`+
    (rep.all_hop1_files||[]).map(f=>`<div class="row"><span><code>${esc(f.file_path)}</code> ${f.is_test?'<span class="tag">test</span>':''}</span><span class="meta">${f.groups.map(g=>esc(g.caller_qname)+' ('+g.call_lines.map(l=>'L'+l).join(',')+')').join(' · ')}</span></div>`).join('')+`</div>`;
  out.innerHTML=html;
}

async function runSearch(){
  const q=document.getElementById('search-q').value.trim();
  const resDiv=document.getElementById('search-results');
  if(!q){renderTopSymbols();return;}
  if(STATIC_DATA){
    const ql=q.toLowerCase();
    const hits=(DATA.top_symbols||[]).filter(s=>s.name.toLowerCase().includes(ql)||s.file.toLowerCase().includes(ql));
    resDiv.innerHTML=hits.map(s=>`<div class="row"><code>${esc(s.file)}:${esc(s.name)}</code><span class="meta">${esc(s.lines)}</span></div>`).join('')||'<div class="meta">No matches in static snapshot.</div>';
    return;
  }
  resDiv.innerHTML='<div class="meta">Searching...</div>';
  const r=await fetch('/api/search?q='+encodeURIComponent(q));
  const j=await r.json();
  const items=j.items||j.symbols||[];
  resDiv.innerHTML=items.map(s=>{
    const p=s.path||s.file||'';
    const n=s.symbol||s.name||'';
    return `<div class="row">
    <button class="sym-btn" data-slice="${esc(p)}:${esc(n)}">${esc(p)}:${esc(n)}</button>
    <button class="secondary" data-impact="${esc(p)}:${esc(n)}">Impact</button>
  </div>`;
  }).join('')||'<div class="meta">No matching symbols.</div>';
}

function renderTopSymbols(){
  const resDiv=document.getElementById('search-results');
  resDiv.innerHTML='<h3 style="margin-top:0;font-size:13px;">Top Symbols by PageRank</h3>'+(DATA.top_symbols||[]).slice(0,40).map(s=>`
    <div class="row">
      <button class="sym-btn" data-slice="${esc(s.file)}:${esc(s.name)}">${esc(s.file)}:${esc(s.name)}</button>
      <button class="secondary" data-impact="${esc(s.file)}:${esc(s.name)}">Impact</button>
    </div>`).join('');
}

async function viewSlice(spec){
  const v=document.getElementById('slice-viewer');
  if(STATIC_DATA){v.innerHTML=`<div class="meta">Static export: run <code>ripgraph slice ${esc(spec)}</code> locally to read code.</div>`;return;}
  v.innerHTML='<div class="meta">Loading slice...</div>';
  const r=await fetch('/api/slice?spec='+encodeURIComponent(spec));
  const j=await r.json();
  const sl=(j.slices||[])[0];
  if(!sl){
    const un=(j.unresolved||[])[0];
    const hint=un&&un.did_you_mean&&un.did_you_mean.length?` Did you mean: ${esc(un.did_you_mean.join(', '))}`:'';
    v.innerHTML=`<div class="meta">Could not resolve slice.${hint}</div>`;
    return;
  }
  const title=sl.enclosing_symbol||sl.spec||sl.label||'';
  const lines=sl.lines||(sl.start_line?`${sl.start_line}-${sl.end_line}`:'');
  const code=sl.content??sl.code??'';
  v.innerHTML=`<h3 style="margin-top:0;font-size:13px;">${esc(sl.path)} — ${esc(title)} (L${esc(lines)})</h3><pre>${esc(code)}</pre>`;
}

document.getElementById('impact-run').onclick=runImpact;
document.getElementById('search-run').onclick=runSearch;
document.getElementById('search-q').onkeydown=e=>{if(e.key==='Enter')runSearch();};
document.getElementById('impact-sym').onkeydown=e=>{if(e.key==='Enter')runImpact();};

async function init(){
  DATA=STATIC_DATA || await (await fetch('/api/overview')).json();
  document.getElementById('repo-badge').textContent=DATA.repo+' v'+DATA.version;
  document.getElementById('stats-badge').textContent=`${DATA.counts.files} files · ${DATA.counts.symbols} symbols · ${DATA.counts.edges} edges`;
  const lb=document.getElementById('laya-badge');
  lb.textContent=DATA.laya_online?'Laya: ONLINE':'Laya: offline (standalone)';
  if(DATA.laya_online) lb.classList.add('on');
  renderArch();
  layoutGraph();
  setupCanvasEvents();
  renderTopSymbols();
}
init();
</script>
</body>
</html>
"##;
