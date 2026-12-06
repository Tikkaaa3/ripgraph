use crate::model::{EdgeKind, FileRecord, GraphEdge, Language, Symbol, SymbolKind};
use crate::store::GraphStore;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

const IGNORED_FALLBACK_CALLS: &[&str] = &[
    "new",
    "default",
    "clone",
    "from",
    "into",
    "unwrap",
    "unwrap_or",
    "unwrap_or_else",
    "unwrap_or_default",
    "expect",
    "ok",
    "ok_or",
    "ok_or_else",
    "err",
    "map_err",
    "and_then",
    "or_else",
    "some",
    "none",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "is_file",
    "is_dir",
    "exists",
    "metadata",
    "canonicalize",
    "parent",
    "file_name",
    "extension",
    "with_extension",
    "to_path_buf",
    "as_path",
    "as_str",
    "as_bytes",
    "as_ref",
    "as_mut",
    "as_deref",
    "starts_with",
    "ends_with",
    "trim_start",
    "trim_end",
    "strip_prefix",
    "strip_suffix",
    "to_owned",
    "to_vec",
    "to_lowercase",
    "to_uppercase",
    "to_ascii_lowercase",
    "to_ascii_uppercase",
    "push_str",
    "take",
    "swap",
    "lock",
    "try_lock",
    "borrow",
    "borrow_mut",
    "retain",
    "drain",
    "dedup",
    "sort_by",
    "sort_unstable",
    "truncate",
    "reverse",
    "chars",
    "bytes",
    "lines",
    "chunks",
    "windows",
    "copied",
    "cloned",
    "flatten",
    "flat_map",
    "fold",
    "any",
    "all",
    "position",
    "count",
    "first",
    "last",
    "nth",
    "skip",
    "chain",
    "rev",
    "peek",
    "read_to_string",
    "create_dir_all",
    "remove_file",
    "remove_dir_all",
    "flush",
    "display",
    "into_bytes",
    "isFile",
    "isDirectory",
    "existsSync",
    "readFileSync",
    "writeFileSync",
    "statSync",
    "len",
    "is_empty",
    "push",
    "pop",
    "get",
    "set",
    "insert",
    "remove",
    "contains",
    "iter",
    "into_iter",
    "collect",
    "map",
    "filter",
    "forEach",
    "reduce",
    "find",
    "split",
    "join",
    "trim",
    "replace",
    "to_string",
    "toString",
    "valueOf",
    "format",
    "print",
    "println",
    "eprintln",
    "log",
    "info",
    "warn",
    "error",
    "debug",
    "trace",
    "assert",
    "assert_eq",
    "panic",
    "require",
    "next",
    "close",
    "open",
    "read",
    "write",
    "send",
    "run",
    "start",
    "stop",
    "init",
    "parse",
    "keys",
    "values",
    "entries",
    "slice",
    "concat",
    "append",
    "extend",
    "update",
    "clear",
    "copy",
    "sort",
    "min",
    "max",
    "sum",
    "abs",
    "str",
    "int",
    "float",
    "bool",
    "list",
    "dict",
    "tuple",
    "range",
    "enumerate",
    "zip",
    "isinstance",
    "issubclass",
    "callable",
    "hasattr",
    "getattr",
    "setattr",
    "super",
    "type",
    // Common callback / parameter identifiers that must NEVER trigger global name fallback
    // (prevents parameter calls like `def lazy_model_operation(self, function): function(...)`
    // from linking to unrelated global symbols with the same name).
    "function",
    "func",
    "callback",
    "handler",
    "action",
    "view",
    "klass",
    "factory",
    "wrapper",
    "inner",
    "target",
    "middleware",
    "task",
    "method",
    "predicate",
    "resolver",
    // Common Python stdlib/builtin string, file, logging, regex, json, path methods
    "upper",
    "lower",
    "strip",
    "lstrip",
    "rstrip",
    "startswith",
    "endswith",
    "encode",
    "decode",
    "seek",
    "tell",
    "flush",
    "items",
    "setdefault",
    "warning",
    "exception",
    "critical",
    "match",
    "search",
    "compile",
    "loads",
    "dumps",
    "exists",
    "unlink",
    "mkdir",
    // Common Go stdlib/sync/io/fmt/error interface methods (compared case-insensitively on fallback)
    "lock",
    "unlock",
    "rlock",
    "runlock",
    "string",
    "reset",
    "wait",
    "done",
    "deadline",
    "value",
    "equal",
    "compare",
    "delete",
    "index",
    "duration",
    "bytes",
    "cap",
    "less",
    "swap",
    "hasprefix",
    "hassuffix",
    "marshaljson",
    "unmarshaljson",
    "marshalyaml",
    "unmarshalyaml",
    "marshaltext",
    "unmarshaltext",
    "sprintf",
    "printf",
    "errorf",
    "fprintf",
];

/// Whether two source files can directly invoke each other's symbols via call resolution.
/// Prevents JS/TS `.mjs` scripts from falsely linking to Rust `.rs` symbols via `unique_global`.
fn languages_compatible(a: Language, b: Language) -> bool {
    if a == b {
        return true;
    }
    let is_js = |l: Language| matches!(l, Language::TypeScript | Language::Tsx | Language::JavaScript);
    let is_c = |l: Language| matches!(l, Language::C | Language::Cpp);
    (is_js(a) && is_js(b)) || (is_c(a) && is_c(b))
}

/// Extract the top-level crate root prefix (`crates/<name>/`) for a Rust file path when present.
fn rust_crate_prefix(path: &str) -> Option<&str> {
    if let Some(rest) = path.strip_prefix("crates/") {
        if let Some((crate_dir, _)) = rest.split_once('/') {
            return Some(&path[.."crates/".len() + crate_dir.len()]);
        }
    }
    None
}

#[derive(Default)]
struct TsConfigPaths {
    base_url: Option<String>,
    /// alias prefix (without trailing `*`) -> list of target prefixes (without trailing `*`)
    paths: Vec<(String, Vec<String>)>,
}

fn strip_json_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_str = false;
    let mut escape = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn load_tsconfig_paths(repo_root: &Path) -> TsConfigPaths {
    let mut cfg = TsConfigPaths::default();
    for candidate in ["tsconfig.json", "jsconfig.json"] {
        let p = repo_root.join(candidate);
        if !p.exists() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let cleaned = strip_json_comments(&raw);
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&cleaned) else {
            continue;
        };
        if let Some(co) = val.get("compilerOptions") {
            if let Some(base) = co.get("baseUrl").and_then(|v| v.as_str()) {
                let norm = base.trim_start_matches("./").trim_end_matches('/').to_string();
                if !norm.is_empty() && norm != "." {
                    cfg.base_url = Some(norm);
                }
            }
            if let Some(paths_obj) = co.get("paths").and_then(|v| v.as_object()) {
                for (k, v) in paths_obj {
                    let prefix = k.trim_end_matches('*').to_string();
                    let targets: Vec<String> = v
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str())
                                .map(|s| s.trim_start_matches("./").trim_end_matches('*').to_string())
                                .collect()
                        })
                        .unwrap_or_default();
                    if !targets.is_empty() {
                        cfg.paths.push((prefix, targets));
                    }
                }
            }
        }
        break;
    }

    // Also discover monorepo workspace packages (`packages/*/package.json`, `libs/*/package.json`, `apps/*/package.json`)
    let existing_prefixes: HashSet<String> = cfg.paths.iter().map(|(k, _)| k.clone()).collect();
    for ws_dir in ["packages", "libs", "apps", "modules"] {
        let dir_path = repo_root.join(ws_dir);
        let Ok(entries) = fs::read_dir(&dir_path) else {
            continue;
        };
        for entry in entries.flatten() {
            let pkg_dir = entry.path();
            if !pkg_dir.is_dir() {
                continue;
            }
            let pkg_json = pkg_dir.join("package.json");
            let Ok(raw) = fs::read_to_string(&pkg_json) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            let Some(pkg_name) = val.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(folder_name) = pkg_dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let rel_base = format!("{}/{}", ws_dir, folder_name);
            let sub_prefix = format!("{}/", pkg_name);
            if !existing_prefixes.contains(&sub_prefix) {
                cfg.paths.push((
                    sub_prefix,
                    vec![format!("{}/src/", rel_base), format!("{}/", rel_base)],
                ));
            }
            if !existing_prefixes.contains(pkg_name) {
                cfg.paths.push((
                    pkg_name.to_string(),
                    vec![
                        format!("{}/src/index", rel_base),
                        format!("{}/index", rel_base),
                        format!("{}/src", rel_base),
                        rel_base,
                    ],
                ));
            }
        }
    }

    // Longest prefix first so `@nestjs/common/` matches before `@nestjs/common`
    cfg.paths.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    cfg
}

fn normalize_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn parent_dir(rel_path: &str) -> &str {
    match rel_path.rfind('/') {
        Some(idx) => &rel_path[..idx],
        None => "",
    }
}

fn file_stem_path(rel_path: &str) -> String {
    let p = Path::new(rel_path);
    match (p.parent(), p.file_stem()) {
        (Some(par), Some(stem)) => {
            let par_s = par.to_string_lossy().replace('\\', "/");
            let stem_s = stem.to_string_lossy();
            if par_s.is_empty() {
                stem_s.into_owned()
            } else {
                format!("{}/{}", par_s, stem_s)
            }
        }
        _ => rel_path.to_string(),
    }
}

fn try_match_file(candidate_base: &str, path_to_id: &HashMap<String, i64>) -> Option<i64> {
    let norm = normalize_rel_path(candidate_base);
    if norm.is_empty() {
        return None;
    }
    if let Some(&id) = path_to_id.get(&norm) {
        return Some(id);
    }

    // Handle ESM TypeScript imports ending in .js/.mjs/.cjs referencing .ts/.tsx
    let stripped = norm
        .strip_suffix(".js")
        .or_else(|| norm.strip_suffix(".mjs"))
        .or_else(|| norm.strip_suffix(".cjs"))
        .or_else(|| norm.strip_suffix(".jsx"))
        .unwrap_or(&norm);

    const EXTS: &[&str] = &[
        ".ts",
        ".tsx",
        ".mts",
        ".js",
        ".jsx",
        ".mjs",
        ".py",
        ".rs",
        ".go",
        ".cs",
        ".java",
    ];
    for ext in EXTS {
        let cand = format!("{}{}", stripped, ext);
        if let Some(&id) = path_to_id.get(&cand) {
            return Some(id);
        }
    }

    const INDEX_FILES: &[&str] = &[
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.jsx",
        "/mod.rs",
        "/__init__.py",
    ];
    for idx in INDEX_FILES {
        let cand = format!("{}{}", stripped, idx);
        if let Some(&id) = path_to_id.get(&cand) {
            return Some(id);
        }
    }
    None
}

/// Discover Rust crate names -> repo-relative `src` directories from root `Cargo.toml`
/// and workspace subdirectories (`crates/*`, `packages/*`, `libs/*`, `apps/*`, and top-level dirs).
/// Maps both raw package name (`my-crate`) and normalized Rust identifier (`my_crate`).
fn load_rust_workspace_crates(repo_root: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let parse_cargo_toml = |cargo_path: &Path| -> Option<String> {
        let raw = fs::read_to_string(cargo_path).ok()?;
        let mut in_pkg = false;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_pkg = trimmed == "[package]";
                continue;
            }
            if in_pkg {
                if let Some(rest) = trimmed.strip_prefix("name") {
                    let rest = rest.trim();
                    if let Some(val) = rest.strip_prefix('=') {
                        let name = val.trim().trim_matches('"').trim_matches('\'').trim();
                        if !name.is_empty() {
                            return Some(name.to_string());
                        }
                    }
                }
            }
        }
        None
    };

    let mut register = |crate_dir: &Path, rel_src: String| {
        let cargo_toml = crate_dir.join("Cargo.toml");
        if let Some(name) = parse_cargo_toml(&cargo_toml) {
            let ident = name.replace('-', "_");
            map.entry(ident).or_insert_with(|| rel_src.clone());
            map.entry(name).or_insert_with(|| rel_src.clone());
        }
        if let Some(dir_name) = crate_dir.file_name().and_then(|s| s.to_str()) {
            let ident = dir_name.replace('-', "_");
            map.entry(ident).or_insert(rel_src);
        }
    };

    if repo_root.join("Cargo.toml").is_file() && repo_root.join("src").is_dir() {
        register(repo_root, "src".to_string());
    }

    for parent in ["crates", "packages", "libs", "apps", "modules"] {
        let dir_path = repo_root.join(parent);
        let Ok(entries) = fs::read_dir(&dir_path) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("Cargo.toml").is_file() && p.join("src").is_dir() {
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    register(&p, format!("{}/{}/src", parent, fname));
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(repo_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("Cargo.toml").is_file() && p.join("src").is_dir() {
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    if !matches!(fname, "target" | ".git" | ".ripgraph") {
                        register(&p, format!("{}/src", fname));
                    }
                }
            }
        }
    }

    map
}

fn resolve_module_to_file(
    src_file: &FileRecord,
    raw_module: &str,
    path_to_id: &HashMap<String, i64>,
    stem_to_ids: &HashMap<String, Vec<i64>>,
    tsconfig: &TsConfigPaths,
    rust_crates: &HashMap<String, String>,
) -> Option<i64> {
    let raw = raw_module.trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty() {
        return None;
    }

    let src_dir = parent_dir(&src_file.path);

    match src_file.language {
        Language::TypeScript | Language::Tsx | Language::JavaScript => {
            if raw.starts_with('.') {
                let joined = if src_dir.is_empty() {
                    raw.to_string()
                } else {
                    format!("{}/{}", src_dir, raw)
                };
                return try_match_file(&joined, path_to_id);
            }
            // Check tsconfig path aliases & monorepo workspace packages
            for (prefix, targets) in &tsconfig.paths {
                if let Some(rest) = raw.strip_prefix(prefix) {
                    // For exact prefixes (without trailing `/`), avoid matching `@pkg-other` against `@pkg`
                    if !prefix.ends_with('/') && !rest.is_empty() && !rest.starts_with('/') {
                        continue;
                    }
                    for target in targets {
                        let base = match &tsconfig.base_url {
                            Some(bu) if !target.starts_with(bu) => {
                                format!("{}/{}{}", bu, target, rest)
                            }
                            _ => format!("{}{}", target, rest),
                        };
                        if let Some(id) = try_match_file(&base, path_to_id) {
                            return Some(id);
                        }
                        if tsconfig.base_url.is_some() {
                            let direct = format!("{}{}", target, rest);
                            if let Some(id) = try_match_file(&direct, path_to_id) {
                                return Some(id);
                            }
                        }
                    }
                }
            }
            if let Some(bu) = &tsconfig.base_url {
                let base = format!("{}/{}", bu, raw);
                if let Some(id) = try_match_file(&base, path_to_id) {
                    return Some(id);
                }
            }
            // Try direct repo-relative path (e.g. "src/auth/service")
            try_match_file(raw, path_to_id)
        }
        Language::Rust => {
            // Examples: "crate::store::GraphStore", "crate::model", "super::parser", "self::sub", "mod_name"
            let cleaned = raw.trim_start_matches("::");
            let segments: Vec<&str> = cleaned.split("::").filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return None;
            }
            // Locate crate root ("src", sibling `src` for `tests/`|`benches/`|`examples/`, or parent of `/src/`)
            let crate_src = if let Some(idx) = src_file.path.find("/src/") {
                format!("{}/src", &src_file.path[..idx])
            } else if src_file.path.starts_with("src/") {
                "src".to_string()
            } else if let Some(idx) = src_file
                .path
                .find("/tests/")
                .or_else(|| src_file.path.find("/benches/"))
                .or_else(|| src_file.path.find("/examples/"))
            {
                format!("{}/src", &src_file.path[..idx])
            } else if src_file.path.starts_with("tests/")
                || src_file.path.starts_with("benches/")
                || src_file.path.starts_with("examples/")
            {
                "src".to_string()
            } else {
                src_dir.to_string()
            };

            let try_segments = |base: &str, segs: &[&str]| -> Option<i64> {
                // Try longest prefix first (in case last segment is a symbol, e.g. crate::store::GraphStore)
                for take in (1..=segs.len()).rev() {
                    let joined = if base.is_empty() {
                        segs[..take].join("/")
                    } else {
                        format!("{}/{}", base, segs[..take].join("/"))
                    };
                    if let Some(id) = try_match_file(&joined, path_to_id) {
                        return Some(id);
                    }
                }
                None
            };

            match segments[0] {
                "crate" => {
                    if segments.len() > 1 {
                        return try_segments(&crate_src, &segments[1..])
                            .or_else(|| try_match_file(&format!("{}/lib", crate_src), path_to_id));
                    }
                    try_match_file(&format!("{}/lib", crate_src), path_to_id)
                }
                "self" => {
                    if segments.len() > 1 {
                        return try_segments(src_dir, &segments[1..]);
                    }
                    None
                }
                "super" => {
                    let mut dir = src_dir.to_string();
                    let mut idx = 0;
                    while idx < segments.len() && segments[idx] == "super" {
                        dir = parent_dir(&dir).to_string();
                        idx += 1;
                    }
                    if idx < segments.len() {
                        return try_segments(&dir, &segments[idx..]);
                    }
                    None
                }
                first => {
                    // Check known Cargo workspace crates first (`use other_crate::mod::Item;` or `use my_crate::Item;`)
                    if let Some(ws_src) = rust_crates.get(first) {
                        if segments.len() > 1 {
                            if let Some(id) = try_segments(ws_src, &segments[1..]) {
                                return Some(id);
                            }
                        }
                        if let Some(id) = try_match_file(&format!("{}/lib", ws_src), path_to_id) {
                            return Some(id);
                        }
                    }
                    // Could be sibling `mod foo;` or `use mycrate::foo::Bar;`
                    if let Some(id) = try_segments(src_dir, &segments) {
                        return Some(id);
                    }
                    if let Some(id) = try_segments(&crate_src, &segments) {
                        return Some(id);
                    }
                    if segments.len() > 1 {
                        if let Some(id) = try_segments(&crate_src, &segments[1..]) {
                            return Some(id);
                        }
                    }
                    None
                }
            }
        }
        Language::Python => {
            // Relative imports like ".utils", "..models.user"
            if raw.starts_with('.') {
                let dots = raw.chars().take_while(|c| *c == '.').count();
                let mut dir = src_dir.to_string();
                for _ in 1..dots {
                    dir = parent_dir(&dir).to_string();
                }
                let rest = raw[dots..].replace('.', "/");
                let joined = if rest.is_empty() {
                    dir
                } else if dir.is_empty() {
                    rest
                } else {
                    format!("{}/{}", dir, rest)
                };
                return try_match_file(&joined, path_to_id);
            }
            let as_path = raw.replace('.', "/");
            if let Some(id) = try_match_file(&as_path, path_to_id) {
                return Some(id);
            }
            // Try with src/ prefix or suffix matching
            if let Some(id) = try_match_file(&format!("src/{}", as_path), path_to_id) {
                return Some(id);
            }
            // Try dropping last segment (in case it's a symbol)
            if let Some(idx) = as_path.rfind('/') {
                if let Some(id) = try_match_file(&as_path[..idx], path_to_id) {
                    return Some(id);
                }
            }
            None
        }
        Language::Go | Language::Java | Language::CSharp => {
            let as_path = raw.replace('.', "/");
            if let Some(id) = try_match_file(&as_path, path_to_id) {
                return Some(id);
            }
            // Suffix match on last 1–2 segments against repo file stems
            let tail = as_path.rsplit('/').next().unwrap_or(&as_path);
            if let Some(ids) = stem_to_ids.get(tail) {
                if ids.len() == 1 && ids[0] != src_file.id {
                    return Some(ids[0]);
                }
            }
            None
        }
        _ => None,
    }
}

pub fn resolve_all_edges(
    repo_root: &Path,
    store: &GraphStore,
    cochange_pairs: &[(String, String, f64)],
) -> Result<Vec<GraphEdge>> {
    let files = store.all_files()?;
    let symbols = store.all_symbols()?;
    let raw_imports = store.raw_imports()?;
    let raw_calls = store.raw_calls()?;
    let raw_bindings = store.raw_bindings()?;
    let raw_field_types = store.raw_field_types()?;
    let raw_literals = store.raw_literals()?;
    let raw_supertypes = store.raw_supertypes()?;

    // Index struct/class field types: `(owner_type, field_name) -> field_type` and `field_name -> Vec<(file_id, field_type)>`
    let mut field_type_by_owner: HashMap<(String, String), String> = HashMap::new();
    let mut field_types_by_name: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for (fid, owner, fname, fty) in &raw_field_types {
        field_type_by_owner.insert((owner.clone(), fname.clone()), fty.clone());
        field_types_by_name
            .entry(fname.clone())
            .or_default()
            .push((*fid, fty.clone()));
    }

    let tsconfig = load_tsconfig_paths(repo_root);
    let go_module_path = load_go_module_path(repo_root);
    let rust_crates = load_rust_workspace_crates(repo_root);
    let ignored_calls: HashSet<&str> = IGNORED_FALLBACK_CALLS.iter().copied().collect();

    let mut file_by_id: HashMap<i64, &FileRecord> = HashMap::new();
    let mut path_to_id: HashMap<String, i64> = HashMap::new();
    let mut stem_to_ids: HashMap<String, Vec<i64>> = HashMap::new();
    // Go package-directory index: repo-relative dir (`"pkg/server"`, `""` for root) -> non-test `.go` file IDs
    let mut go_pkg_files_by_dir: HashMap<String, Vec<i64>> = HashMap::new();
    for f in &files {
        file_by_id.insert(f.id, f);
        path_to_id.insert(f.path.clone(), f.id);
        let stem = Path::new(&f.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if !stem.is_empty() {
            stem_to_ids.entry(stem).or_default().push(f.id);
        }
        if f.language == Language::Go && !f.is_test {
            let dir = f
                .path
                .rsplit_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_default();
            go_pkg_files_by_dir.entry(dir).or_default().push(f.id);
        }
    }

    // Symbol lookup indexes
    let mut syms_by_file: HashMap<i64, Vec<&Symbol>> = HashMap::new();
    let mut sym_by_file_qname: HashMap<(i64, String), &Symbol> = HashMap::new();
    let mut syms_by_file_name: HashMap<(i64, String), Vec<&Symbol>> = HashMap::new();
    let mut syms_by_name: HashMap<String, Vec<&Symbol>> = HashMap::new();
    let mut syms_by_type_method: HashMap<(String, String), Vec<&Symbol>> = HashMap::new();

    for s in &symbols {
        syms_by_file.entry(s.file_id).or_default().push(s);
        sym_by_file_qname.insert((s.file_id, s.qualified_name.clone()), s);
        syms_by_file_name
            .entry((s.file_id, s.name.clone()))
            .or_default()
            .push(s);
        syms_by_name.entry(s.name.clone()).or_default().push(s);

        // Index Type::method or Type.method from qualified_name
        if let Some((owner, meth)) = s
            .qualified_name
            .rsplit_once("::")
            .or_else(|| s.qualified_name.rsplit_once('.'))
        {
            let owner_short = owner
                .rsplit("::")
                .next()
                .unwrap_or(owner)
                .rsplit('.')
                .next()
                .unwrap_or(owner);
            syms_by_type_method
                .entry((owner_short.to_string(), meth.to_string()))
                .or_default()
                .push(s);
        }
    }

    let mut edges: Vec<GraphEdge> = Vec::new();

    // =========================================================================
    // LAYER 1: Imports & Transitive Barrel Re-Exports (TS index.ts & Python __init__.py)
    // =========================================================================
    // Pass 1a: Collect barrel re-export graph so `import { Foo } from '@nestjs/common'`
    // and `from django.db import NotSupportedError` resolve directly to defining file + symbol!
    let mut barrel_star: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut barrel_named: HashMap<(i64, String), (i64, String)> = HashMap::new();
    for (file_id, raw_module, imported_name, alias, _line) in &raw_imports {
        let Some(iname) = imported_name.as_deref() else {
            continue;
        };
        let Some(src_file) = file_by_id.get(file_id) else {
            continue;
        };
        let is_ts_reexport = iname.starts_with("__reexport__");
        let is_py_init = src_file.language == Language::Python
            && (src_file.path == "__init__.py" || src_file.path.ends_with("/__init__.py"));
        if !is_ts_reexport && !is_py_init {
            continue;
        }
        let dst_file_id = if is_py_init && iname != "*" {
            resolve_py_submodule(src_file, raw_module, iname, &path_to_id).or_else(|| {
                resolve_module_to_file(
                    src_file,
                    raw_module,
                    &path_to_id,
                    &stem_to_ids,
                    &tsconfig,
                    &rust_crates,
                )
            })
        } else {
            resolve_module_to_file(
                src_file,
                raw_module,
                &path_to_id,
                &stem_to_ids,
                &tsconfig,
                &rust_crates,
            )
        };
        let Some(dst_file_id) = dst_file_id else {
            continue;
        };
        if dst_file_id == *file_id {
            continue;
        }
        if iname == "__reexport__*" || (is_py_init && iname == "*") {
            barrel_star.entry(*file_id).or_default().push(dst_file_id);
        } else if let Some(orig) = iname.strip_prefix("__reexport__:") {
            let exported_as = alias.as_deref().unwrap_or(orig);
            barrel_named.insert(
                (*file_id, exported_as.to_string()),
                (dst_file_id, orig.to_string()),
            );
        } else if is_py_init {
            let exported_as = alias.as_deref().unwrap_or(iname);
            barrel_named.insert(
                (*file_id, exported_as.to_string()),
                (dst_file_id, iname.to_string()),
            );
        }
    }
    let mut barrel_cache: HashMap<(i64, String), Option<(i64, i64)>> = HashMap::new();

    // file_id -> set of imported dst_file_ids
    let mut imported_files: HashMap<i64, HashSet<i64>> = HashMap::new();
    // file_id -> local_name_or_alias -> (dst_file_id, original_imported_name_or_none_for_namespace)
    let mut import_bindings: HashMap<i64, HashMap<String, (i64, Option<String>)>> = HashMap::new();
    // Go package-directory bindings: file_id -> local_pkg_alias -> Vec<dst_file_id> in imported Go package dir
    let mut go_pkg_import_bindings: HashMap<i64, HashMap<String, Vec<i64>>> = HashMap::new();
    // Go stdlib / third-party package bindings: file_id -> set of local package identifiers
    // so calls like `errors.Is(...)`, `filepath.Join(...)`, `time.Duration(...)` never falsely resolve to local symbols.
    let mut go_external_pkg_bindings: HashMap<i64, HashSet<String>> = HashMap::new();
    // Rust stdlib / external-crate bindings (`use std::fs;`, `use std::fs::remove_file;`, `use tokio::fs;`):
    // prevents `fs::remove_file(...)` from falsely hitting Priority 5 `unique_global` on a local `remove_file`!
    let mut rust_external_bindings: HashMap<i64, HashSet<String>> = HashMap::new();

    // Every Go file implicitly sees all non-test sibling `.go` files in the same package directory
    for f in &files {
        if f.language == Language::Go {
            let dir = f
                .path
                .rsplit_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_default();
            if let Some(siblings) = go_pkg_files_by_dir.get(&dir) {
                for &sib_id in siblings {
                    if sib_id != f.id {
                        imported_files.entry(f.id).or_default().insert(sib_id);
                        if f.is_test {
                            edges.push(GraphEdge {
                                src_file_id: f.id,
                                dst_file_id: sib_id,
                                src_symbol_id: None,
                                dst_symbol_id: None,
                                kind: EdgeKind::TestOf,
                                weight: 0.9,
                                line: None,
                                detail: "go_same_pkg_test".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    for (file_id, raw_module, imported_name, alias, line) in &raw_imports {
        let Some(src_file) = file_by_id.get(file_id) else {
            continue;
        };

        // Go package-directory import resolution via `go.mod` module prefix or directory suffix match
        if src_file.language == Language::Go {
            let pkg_key = alias
                .as_deref()
                .filter(|a| *a != "." && *a != "_")
                .map(|a| a.to_string())
                .unwrap_or_else(|| {
                    raw_module
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or(raw_module)
                        .to_string()
                });
            let is_dot_import = alias.as_deref() == Some(".");
            if let Some(pkg_fids) = resolve_go_package_dir(
                raw_module,
                go_module_path.as_deref(),
                &go_pkg_files_by_dir,
            ) {
                let mut valid_fids = Vec::new();
                for dst_fid in pkg_fids {
                    if dst_fid == *file_id {
                        continue;
                    }
                    valid_fids.push(dst_fid);
                    imported_files.entry(*file_id).or_default().insert(dst_fid);
                    edges.push(GraphEdge {
                        src_file_id: *file_id,
                        dst_file_id: dst_fid,
                        src_symbol_id: None,
                        dst_symbol_id: None,
                        kind: EdgeKind::Imports,
                        weight: 1.0,
                        line: Some(*line),
                        detail: raw_module.clone(),
                    });
                    if src_file.is_test {
                        edges.push(GraphEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst_fid,
                            src_symbol_id: None,
                            dst_symbol_id: None,
                            kind: EdgeKind::TestOf,
                            weight: 0.9,
                            line: Some(*line),
                            detail: "go_pkg_test_import".to_string(),
                        });
                    }
                }
                if !is_dot_import && !pkg_key.is_empty() && !valid_fids.is_empty() {
                    go_pkg_import_bindings
                        .entry(*file_id)
                        .or_default()
                        .insert(pkg_key, valid_fids);
                }
            } else if !is_dot_import && !pkg_key.is_empty() && alias.as_deref() != Some("_") {
                // External or Go stdlib package (`errors`, `path/filepath`, `sync`, `time`, etc.):
                // NEVER fall through to generic file-stem matching (which would falsely link `"errors"` -> `storage/errors.go`)
                go_external_pkg_bindings
                    .entry(*file_id)
                    .or_default()
                    .insert(pkg_key);
            }
            continue;
        }

        let is_reexport = imported_name
            .as_deref()
            .map(|s| s.starts_with("__reexport__"))
            .unwrap_or(false);

        // In Python, `from django.db import transaction` or `from . import checks` may import a
        // submodule (`django/db/transaction.py` or `django/db/models/__init__.py`) rather than a symbol
        // inside `django/db/__init__.py`. Check submodule first so `transaction.atomic()` resolves directly!
        let py_submod_fid = if src_file.language == Language::Python && !is_reexport {
            imported_name
                .as_deref()
                .filter(|s| *s != "*")
                .and_then(|iname| resolve_py_submodule(src_file, raw_module, iname, &path_to_id))
        } else {
            None
        };

        let Some(dst_file_id) = py_submod_fid.or_else(|| {
            resolve_module_to_file(
                src_file,
                raw_module,
                &path_to_id,
                &stem_to_ids,
                &tsconfig,
                &rust_crates,
            )
        }) else {
            // Record unresolved Rust stdlib / third-party crate imports (e.g. `use std::fs;`,
            // `use std::fs::remove_file;`, `use anyhow::Context;`) so calls on those bindings
            // never fall through to Priority 5 `unique_global` and match unrelated local symbols!
            if src_file.language == Language::Rust && !is_reexport {
                let first_seg = raw_module
                    .trim_start_matches("::")
                    .split("::")
                    .next()
                    .unwrap_or("");
                let is_local_root = matches!(first_seg, "crate" | "self" | "super")
                    || rust_crates.contains_key(first_seg);
                if !is_local_root && !first_seg.is_empty() {
                    let local_sym = alias
                        .clone()
                        .or_else(|| imported_name.clone())
                        .or_else(|| raw_module.rsplit("::").next().map(|s| s.to_string()));
                    if let Some(k) = local_sym {
                        if k != "*" && !k.is_empty() {
                            rust_external_bindings
                                .entry(*file_id)
                                .or_default()
                                .insert(k);
                        }
                    }
                }
            }
            continue;
        };
        if dst_file_id == *file_id {
            continue;
        }

        if is_reexport {
            // Keep barrel-to-target file/symbol edge so `dead` & `impact` know re-exported symbols are public API
            let mut reexp_dst_fid = dst_file_id;
            let mut reexp_dst_sid: Option<i64> = None;
            let mut detail = format!("reexport:{}", raw_module);
            if let Some(orig) = imported_name
                .as_deref()
                .and_then(|s| s.strip_prefix("__reexport__:"))
            {
                detail = format!("reexport:{}", orig);
                if let Some((rfid, rsid)) = resolve_through_barrels(
                    dst_file_id,
                    orig,
                    &syms_by_file_name,
                    &barrel_star,
                    &barrel_named,
                    &mut barrel_cache,
                ) {
                    reexp_dst_fid = rfid;
                    reexp_dst_sid = Some(rsid);
                } else if let Some(list) = syms_by_file_name.get(&(dst_file_id, orig.to_string())) {
                    if let Some(sym) = list.first() {
                        reexp_dst_sid = Some(sym.id);
                    }
                }
            }
            edges.push(GraphEdge {
                src_file_id: *file_id,
                dst_file_id: reexp_dst_fid,
                src_symbol_id: None,
                dst_symbol_id: reexp_dst_sid,
                kind: EdgeKind::Imports,
                weight: 1.0,
                line: Some(*line),
                detail,
            });
            continue;
        }

        imported_files
            .entry(*file_id)
            .or_default()
            .insert(dst_file_id);

        // Determine if this import links to a specific symbol in dst_file_id (or through barrel re-exports)
        let effective_imported = if py_submod_fid.is_some() {
            None
        } else {
            imported_name.as_deref().or_else(|| {
                // In Rust `use crate::store::GraphStore;`, the tail segment may be a symbol
                if src_file.language == Language::Rust {
                    let tail = raw_module.rsplit("::").next()?;
                    if syms_by_file_name.contains_key(&(dst_file_id, tail.to_string())) {
                        return Some(tail);
                    }
                }
                None
            })
        };

        let (resolved_dst_fid, dst_sym_id) = if let Some(iname) = effective_imported {
            if let Some((real_fid, real_sid)) = resolve_through_barrels(
                dst_file_id,
                iname,
                &syms_by_file_name,
                &barrel_star,
                &barrel_named,
                &mut barrel_cache,
            ) {
                imported_files.entry(*file_id).or_default().insert(real_fid);
                (real_fid, Some(real_sid))
            } else {
                (dst_file_id, None)
            }
        } else {
            (dst_file_id, None)
        };

        edges.push(GraphEdge {
            src_file_id: *file_id,
            dst_file_id: resolved_dst_fid,
            src_symbol_id: None,
            dst_symbol_id: dst_sym_id,
            kind: EdgeKind::Imports,
            weight: 1.0,
            line: Some(*line),
            detail: raw_module.clone(),
        });

        // If src_file is a test file importing non-test code, also emit TestOf
        if src_file.is_test {
            if let Some(dst_file) = file_by_id.get(&resolved_dst_fid) {
                if !dst_file.is_test {
                    edges.push(GraphEdge {
                        src_file_id: *file_id,
                        dst_file_id: resolved_dst_fid,
                        src_symbol_id: None,
                        dst_symbol_id: dst_sym_id,
                        kind: EdgeKind::TestOf,
                        weight: 0.9,
                        line: Some(*line),
                        detail: "test_import".to_string(),
                    });
                }
            }
        }

        // Record local symbol/namespace binding for Layer 2 call resolution
        let local_key: Option<String> = alias
            .clone()
            .or_else(|| {
                if py_submod_fid.is_some() {
                    imported_name.clone()
                } else {
                    effective_imported.map(|s| s.to_string())
                }
            })
            .or_else(|| {
                // Namespace fallback: stem of module path
                let norm = raw_module.replace("::", "/").replace('.', "/");
                norm.rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            });
        if let Some(k) = local_key {
            import_bindings.entry(*file_id).or_default().insert(
                k,
                (resolved_dst_fid, effective_imported.map(|s| s.to_string())),
            );
        }
    }

    // Build inheritance lookup for ancestor traversal (`self.method()`, `cls.method()`, `super().method()`)
    let mut supertypes_by_class: HashMap<String, Vec<String>> = HashMap::new();
    for (_fid, sym_qname, supertype_name) in &raw_supertypes {
        let child_short = sym_qname
            .rsplit("::")
            .next()
            .unwrap_or(sym_qname)
            .rsplit('.')
            .next()
            .unwrap_or(sym_qname)
            .to_string();
        let sup_short = supertype_name
            .rsplit("::")
            .next()
            .unwrap_or(supertype_name)
            .rsplit('.')
            .next()
            .unwrap_or(supertype_name)
            .to_string();
        if !child_short.is_empty() && !sup_short.is_empty() && child_short != sup_short {
            let entry = supertypes_by_class.entry(child_short).or_default();
            if !entry.contains(&sup_short) {
                entry.push(sup_short);
            }
        }
    }

    // Build function/method return-type lookup from parsed signatures (`-> &MyType`, `-> Result<MyType, E>`,
    // `: Promise<MyType>`) so chained getter calls (`self.record().fields()`, `local_record().fields()`) resolve cleanly.
    let mut fn_return_types_by_name: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for s in &symbols {
        if !matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
            continue;
        }
        if let Some(mut rty) = extract_signature_return_type(&s.signature) {
            if rty == "Self" {
                if let Some((owner, _)) = s
                    .qualified_name
                    .rsplit_once("::")
                    .or_else(|| s.qualified_name.rsplit_once('.'))
                {
                    let clean_owner = owner.rsplit("::").next().unwrap_or(owner).to_string();
                    if clean_owner
                        .chars()
                        .next()
                        .map(|c| c.is_ascii_uppercase())
                        .unwrap_or(false)
                    {
                        rty = clean_owner;
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            }
            let entry = fn_return_types_by_name.entry(s.name.clone()).or_default();
            if !entry.iter().any(|(fid, t)| *fid == s.file_id && *t == rty) {
                entry.push((s.file_id, rty));
            }
        }
    }

    // =========================================================================
    // LAYER 2: Scoped Call Resolution
    // =========================================================================
    for (file_id, caller_qname, receiver, callee_name, line) in &raw_calls {
        let Some(src_file) = file_by_id.get(file_id) else {
            continue;
        };
        let src_sym = sym_by_file_qname.get(&(*file_id, caller_qname.clone())).copied();
        let src_sym_id = src_sym.map(|s| s.id);
        let src_is_test = src_file.is_test || src_sym.map(|s| s.is_test).unwrap_or(false);
        let file_imports = imported_files.get(file_id);
        let file_imp_binds = import_bindings.get(file_id);
        // Per-function scoped bindings first, falling back to module-level bindings in the same file
        let fn_local_binds = raw_bindings.get(&(*file_id, caller_qname.clone()));
        let mod_local_binds = raw_bindings.get(&(*file_id, "<module>".to_string()));

        // Dedicated path for `@type` references (Rust struct literals, enum/variant patterns,
        // type annotations, GPUI action handlers) -> resolve ONLY against type/const definitions
        // and emit `EdgeKind::References` (never polluting function calls or unresolved_same_name!).
        if receiver.as_deref() == Some("@type") {
            let is_type_sym = |s: &&Symbol| {
                matches!(
                    s.kind,
                    SymbolKind::Struct
                        | SymbolKind::Enum
                        | SymbolKind::Trait
                        | SymbolKind::Interface
                        | SymbolKind::Class
                        | SymbolKind::TypeAlias
                        | SymbolKind::Constant
                )
            };
            let mut type_hits: Vec<(&Symbol, f64, &'static str)> = Vec::new();
            // 1. Explicit imported symbol binding
            if let Some(binds) = file_imp_binds {
                if let Some((dst_fid, orig_name)) = binds.get(callee_name) {
                    let target_name = orig_name.as_deref().unwrap_or(callee_name);
                    if let Some(list) = syms_by_file_name.get(&(*dst_fid, target_name.to_string())) {
                        for dst in list.iter().filter(|s| is_type_sym(s)) {
                            type_hits.push((*dst, 0.98, "imported_type_ref"));
                        }
                    }
                }
            }
            // 2. Same-file type definition
            if type_hits.is_empty() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.clone())) {
                    for dst in list.iter().filter(|s| is_type_sym(s)) {
                        if Some(dst.id) != src_sym_id
                            && !(*line >= dst.start_line && *line <= dst.end_line)
                        {
                            type_hits.push((*dst, 0.92, "same_file_type_ref"));
                        }
                    }
                }
            }
            // 3. Imported file type definition (handles `use crate::foo::*;`)
            if type_hits.is_empty() {
                if let Some(imps) = file_imports {
                    let mut hits: Vec<&Symbol> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.clone())) {
                            hits.extend(list.iter().copied().filter(|s| is_type_sym(&s)));
                        }
                    }
                    if !hits.is_empty() && hits.len() <= 3 {
                        for dst in hits {
                            type_hits.push((dst, 0.88, "imported_file_type_ref"));
                        }
                    }
                }
            }
            // 4. Conservative global type match (unique or <=2 exported prod definitions)
            if type_hits.is_empty() {
                if let Some(all_hits) = syms_by_name.get(callee_name) {
                    let prod_types: Vec<&Symbol> = all_hits
                        .iter()
                        .copied()
                        .filter(|s| {
                            is_type_sym(&s)
                                && !s.is_test
                                && !file_by_id
                                    .get(&s.file_id)
                                    .map(|f| f.is_test)
                                    .unwrap_or(false)
                        })
                        .collect();
                    let exported_types: Vec<&Symbol> = prod_types
                        .iter()
                        .copied()
                        .filter(|s| s.exported)
                        .collect();
                    let chosen = if prod_types.len() == 1 {
                        prod_types
                    } else if !exported_types.is_empty() && exported_types.len() <= 2 {
                        exported_types
                    } else {
                        Vec::new()
                    };
                    for dst in chosen {
                        if Some(dst.id) != src_sym_id
                            && !(dst.file_id == *file_id
                                && *line >= dst.start_line
                                && *line <= dst.end_line)
                        {
                            type_hits.push((dst, 0.72, "global_type_ref"));
                        }
                    }
                }
            }
            for (dst, weight, reason) in type_hits {
                if Some(dst.id) == src_sym_id {
                    continue;
                }
                edges.push(GraphEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::References,
                    weight,
                    line: Some(*line),
                    detail: reason.to_string(),
                });
                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(GraphEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: Some(*line),
                            detail: "test_type_ref".to_string(),
                        });
                    }
                }
            }
            continue;
        }

        let mut resolved: Vec<(&Symbol, f64, &'static str)> = Vec::new();
        let mut is_self_recv_call = false;

        if let Some(recv_raw) = receiver {
            let recv = recv_raw
                .trim()
                .trim_start_matches("this.")
                .trim_start_matches("self.");
            let recv_tail = recv
                .rsplit('.')
                .next()
                .unwrap_or(recv)
                .rsplit("::")
                .next()
                .unwrap_or(recv);

            // 2a: `self.method()`, `this.method()`, `cls.method()`, or `super().method()`
            let is_super_recv = recv_raw == "super" || recv_raw.starts_with("super(");
            if recv_raw == "self" || recv_raw == "this" || recv_raw == "Self" || recv_raw == "cls" {
                is_self_recv_call = true;
                let enclosing_owner = caller_qname
                    .rsplit_once("::")
                    .or_else(|| caller_qname.rsplit_once('.'))
                    .map(|(o, _)| o);
                if let Some(owner) = enclosing_owner {
                    let candidate_qname_colon = format!("{}::{}", owner, callee_name);
                    let candidate_qname_dot = format!("{}.{}", owner, callee_name);
                    if let Some(dst) = sym_by_file_qname
                        .get(&(*file_id, candidate_qname_colon))
                        .or_else(|| sym_by_file_qname.get(&(*file_id, candidate_qname_dot)))
                    {
                        resolved.push((*dst, 0.96, "self_method"));
                    } else {
                        // Split-file `impl MyType` blocks (common in Rust UI/workspace crates):
                        // resolve `self.method()` to `MyType::method` in a sibling file of the same language/crate!
                        let owner_short = owner
                            .rsplit("::")
                            .next()
                            .unwrap_or(owner)
                            .rsplit('.')
                            .next()
                            .unwrap_or(owner);
                        if let Some(list) =
                            syms_by_type_method.get(&(owner_short.to_string(), callee_name.clone()))
                        {
                            let src_crate = rust_crate_prefix(&src_file.path);
                            let same_lang: Vec<&&Symbol> = list
                                .iter()
                                .filter(|s| {
                                    Some(s.id) != src_sym_id
                                        && file_by_id
                                            .get(&s.file_id)
                                            .map(|f| languages_compatible(src_file.language, f.language))
                                            .unwrap_or(false)
                                })
                                .collect();
                            let same_crate: Vec<&&Symbol> = if let Some(sc) = src_crate {
                                same_lang
                                    .iter()
                                    .copied()
                                    .filter(|s| rust_crate_prefix(&s.file_path) == Some(sc))
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let chosen: &[&&Symbol] = if !same_crate.is_empty() {
                                &same_crate
                            } else {
                                &same_lang
                            };
                            if !chosen.is_empty() && chosen.len() <= 3 {
                                for dst in chosen {
                                    resolved.push((**dst, 0.95, "split_impl_self_method"));
                                }
                            }
                        }
                        if resolved.is_empty() {
                            for dst in resolve_in_ancestors(
                                owner,
                                callee_name,
                                *file_id,
                                file_imports,
                                &supertypes_by_class,
                                &syms_by_type_method,
                                &file_by_id,
                            ) {
                                resolved.push((dst, 0.94, "inherited_self_method"));
                            }
                        }
                    }
                } else if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.clone())) {
                    // Only fall back to same-file match when caller has NO enclosing class
                    for dst in list {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.90, "same_file_self"));
                        }
                    }
                }
            } else if is_super_recv {
                if let Some((owner, _)) = caller_qname
                    .rsplit_once("::")
                    .or_else(|| caller_qname.rsplit_once('.'))
                {
                    for dst in resolve_in_ancestors(
                        owner,
                        callee_name,
                        *file_id,
                        file_imports,
                        &supertypes_by_class,
                        &syms_by_type_method,
                        &file_by_id,
                    ) {
                        resolved.push((dst, 0.95, "super_method"));
                    }
                }
            }

            // 2a-bis: Rust external / stdlib module guard (`std::fs::remove_file`, `fs::remove_file`,
            // `core::mem::take`, `alloc::...`, or any external `use` recorded in `rust_external_bindings`)
            // + inline `::`-qualified local module calls (`crate::images::cleanup()`, `other_crate::mod::fn()`).
            if resolved.is_empty() && !is_super_recv && src_file.language == Language::Rust {
                let clean_mod_recv = recv_raw.trim().trim_start_matches("::");
                let first_seg = clean_mod_recv.split("::").next().unwrap_or("");
                let is_rust_stdlib_root = matches!(first_seg, "std" | "core" | "alloc");
                let is_rust_stdlib_mod = matches!(
                    recv_tail,
                    "fs" | "io"
                        | "env"
                        | "mem"
                        | "ptr"
                        | "cmp"
                        | "fmt"
                        | "str"
                        | "slice"
                        | "sync"
                        | "thread"
                        | "time"
                        | "path"
                        | "net"
                        | "process"
                        | "ffi"
                        | "os"
                        | "pin"
                        | "task"
                        | "future"
                        | "iter"
                        | "ops"
                        | "convert"
                        | "marker"
                        | "cell"
                        | "rc"
                        | "collections"
                        | "hash"
                        | "num"
                        | "char"
                        | "f32"
                        | "f64"
                );
                let has_local_shadow = file_imp_binds
                    .and_then(|m| m.get(recv_tail))
                    .is_some()
                    || fn_local_binds
                        .and_then(|m| m.get(recv_tail))
                        .is_some()
                    || mod_local_binds
                        .and_then(|m| m.get(recv_tail))
                        .is_some();
                let is_ext_binding = rust_external_bindings
                    .get(file_id)
                    .map(|s| s.contains(recv_tail) || s.contains(first_seg))
                    .unwrap_or(false);
                if is_rust_stdlib_root || (!has_local_shadow && (is_ext_binding || is_rust_stdlib_mod)) {
                    continue;
                }

                // Inline `::`-qualified local Rust module call (`crate::images::cleanup()`, `my_crate::cleanup()`, etc.)
                if clean_mod_recv.contains("::") || rust_crates.contains_key(first_seg) {
                    if let Some(dst_fid) = resolve_module_to_file(
                        src_file,
                        clean_mod_recv,
                        &path_to_id,
                        &stem_to_ids,
                        &tsconfig,
                        &rust_crates,
                    ) {
                        if let Some((real_fid, real_sid)) = resolve_through_barrels(
                            dst_fid,
                            callee_name,
                            &syms_by_file_name,
                            &barrel_star,
                            &barrel_named,
                            &mut barrel_cache,
                        ) {
                            if let Some(list) = syms_by_file_name.get(&(real_fid, callee_name.clone())) {
                                for dst in list {
                                    if dst.id == real_sid {
                                        resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                                    }
                                }
                            }
                            if resolved.is_empty() {
                                if let Some(dst) = symbols.iter().find(|s| s.id == real_sid) {
                                    resolved.push((dst, 0.98, "rust_inline_mod_call"));
                                }
                            }
                        } else if let Some(list) =
                            syms_by_file_name.get(&(dst_fid, callee_name.clone()))
                        {
                            let tail_is_type = recv_tail
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_uppercase())
                                .unwrap_or(false);
                            let type_suffix = format!("{}::{}", recv_tail, callee_name);
                            let mut matched_typed = false;
                            if tail_is_type {
                                for dst in list {
                                    if dst.qualified_name == type_suffix
                                        || dst.qualified_name.ends_with(&format!("::{}", type_suffix))
                                    {
                                        resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                                        matched_typed = true;
                                    }
                                }
                            }
                            if !matched_typed {
                                for dst in list {
                                    resolved.push((*dst, 0.97, "rust_inline_mod_call"));
                                }
                            }
                        }
                    }
                }
            }

            // 2b: Receiver is an imported module/namespace alias (`store.all_files()`, `transaction.atomic()`),
            // OR an imported Go package (`head.Open()`, `router.New()`), OR an imported class/singleton
            if resolved.is_empty() && !is_super_recv && src_file.language == Language::Go {
                // Skip calls on Go stdlib / third-party imported packages (`errors.Is`, `filepath.Join`, `time.Duration`)
                // when there is no shadowing local variable with the same name.
                let shadowed_local = fn_local_binds
                    .and_then(|m| m.get(recv_tail))
                    .is_some();
                if !shadowed_local
                    && go_external_pkg_bindings
                        .get(file_id)
                        .map(|s| s.contains(recv_tail))
                        .unwrap_or(false)
                {
                    continue;
                }
                if let Some(pkg_fids) = go_pkg_import_bindings
                    .get(file_id)
                    .and_then(|m| m.get(recv_tail))
                {
                    for &dst_fid in pkg_fids {
                        if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.clone())) {
                            for dst in list {
                                if dst.exported {
                                    resolved.push((*dst, 0.96, "go_imported_pkg_call"));
                                }
                            }
                        }
                    }
                }
            }
            if resolved.is_empty() && !is_super_recv {
                if let Some(binds) = file_imp_binds {
                    if let Some((dst_fid, orig_name)) = binds.get(recv_tail) {
                        if let Some(orig) = orig_name {
                            // Imported type/class alias -> `Type::callee_name` inside dst_fid
                            if let Some(list) =
                                syms_by_type_method.get(&(orig.clone(), callee_name.clone()))
                            {
                                for dst in list.iter().filter(|s| s.file_id == *dst_fid) {
                                    resolved.push((*dst, 0.98, "imported_type_method"));
                                }
                            }
                            // Imported module-level singleton (`from django.apps import apps` -> `apps = Apps(...)`)
                            if resolved.is_empty() {
                                if let Some(singleton_ty) = raw_bindings
                                    .get(&(*dst_fid, "<module>".to_string()))
                                    .and_then(|m| m.get(orig))
                                {
                                    if let Some(list) = syms_by_type_method
                                        .get(&(singleton_ty.clone(), callee_name.clone()))
                                    {
                                        let in_dst: Vec<&&Symbol> =
                                            list.iter().filter(|s| s.file_id == *dst_fid).collect();
                                        if !in_dst.is_empty() {
                                            for dst in in_dst {
                                                resolved.push((*dst, 0.97, "imported_singleton_method"));
                                            }
                                        } else if list.len() <= 3 {
                                            for dst in list {
                                                resolved.push((*dst, 0.92, "imported_singleton_method"));
                                            }
                                        }
                                    }
                                    if resolved.is_empty() {
                                        for dst in resolve_in_ancestors(
                                            singleton_ty,
                                            callee_name,
                                            *dst_fid,
                                            imported_files.get(dst_fid),
                                            &supertypes_by_class,
                                            &syms_by_type_method,
                                            &file_by_id,
                                        ) {
                                            resolved.push((dst, 0.92, "imported_singleton_inherited"));
                                        }
                                    }
                                }
                            }
                        }
                        if resolved.is_empty() {
                            if let Some(list) =
                                syms_by_file_name.get(&(*dst_fid, callee_name.clone()))
                            {
                                for dst in list {
                                    resolved.push((*dst, 0.96, "imported_ns_call"));
                                }
                            }
                        }
                    }
                }
            }

            // 2c: Receiver has a per-function local binding (`record -> RecordPayload`),
            // OR a module-level binding, OR a struct/class field type (`self.store -> Store`,
            // `request.payload -> RecordPayload`), OR looks like an UpperCamelCase Type name
            if resolved.is_empty() {
                let caller_owner = caller_qname
                    .rsplit_once("::")
                    .or_else(|| caller_qname.rsplit_once('.'))
                    .map(|(o, _)| o.to_string());

                let resolve_fn_ret = |fname: &str| -> Option<String> {
                    let cands = fn_return_types_by_name.get(fname)?;
                    let mut uniq_types: HashSet<&str> = HashSet::new();
                    let mut scoped_types: HashSet<&str> = HashSet::new();
                    for (fid, rty) in cands {
                        uniq_types.insert(rty.as_str());
                        if *fid == *file_id
                            || file_imports.map(|imps| imps.contains(fid)).unwrap_or(false)
                        {
                            scoped_types.insert(rty.as_str());
                        }
                    }
                    if scoped_types.len() == 1 {
                        return scoped_types.into_iter().next().map(|s| s.to_string());
                    }
                    if uniq_types.len() == 1 {
                        return uniq_types.into_iter().next().map(|s| s.to_string());
                    }
                    None
                };
                let resolve_field_ty = |fname: &str| -> Option<String> {
                    if let Some(o) = caller_owner.as_ref() {
                        if let Some(t) = field_type_by_owner.get(&(o.clone(), fname.to_string())) {
                            return Some(t.clone());
                        }
                    }
                    let cands = field_types_by_name.get(fname)?;
                    let mut uniq_types: HashSet<&str> = HashSet::new();
                    let mut scoped_types: HashSet<&str> = HashSet::new();
                    for (fid, fty) in cands {
                        uniq_types.insert(fty.as_str());
                        if *fid == *file_id
                            || file_imports.map(|imps| imps.contains(fid)).unwrap_or(false)
                        {
                            scoped_types.insert(fty.as_str());
                        }
                    }
                    if scoped_types.len() == 1 {
                        return scoped_types.into_iter().next().map(|s| s.to_string());
                    }
                    if uniq_types.len() == 1 {
                        return uniq_types.into_iter().next().map(|s| s.to_string());
                    }
                    None
                };

                let raw_local_bind = fn_local_binds
                    .and_then(|m| m.get(recv_tail).cloned())
                    .or_else(|| mod_local_binds.and_then(|m| m.get(recv_tail).cloned()));

                let resolved_local_bind: Option<String> = match raw_local_bind {
                    Some(ref s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
                    Some(ref s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
                    other => other,
                };

                let inferred_type: Option<String> = resolved_local_bind
                    .or_else(|| resolve_field_ty(recv_tail))
                    .or_else(|| resolve_fn_ret(recv_tail))
                    .or_else(|| {
                        if recv_tail
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_uppercase())
                            .unwrap_or(false)
                        {
                            Some(recv_tail.to_string())
                        } else {
                            None
                        }
                    });

                if let Some(type_name) = inferred_type {
                    let clean_type = type_name
                        .split('<')
                        .next()
                        .unwrap_or(&type_name)
                        .trim_start_matches('&')
                        .trim_start_matches("mut ")
                        .trim()
                        .rsplit("::")
                        .next()
                        .unwrap_or(&type_name)
                        .to_string();

                    if let Some(list) =
                        syms_by_type_method.get(&(clean_type.clone(), callee_name.clone()))
                    {
                        // Prefer methods in imported files or same file
                        let scoped: Vec<&&Symbol> = list
                            .iter()
                            .filter(|s| {
                                s.file_id == *file_id
                                    || file_imports
                                        .map(|imps| imps.contains(&s.file_id))
                                        .unwrap_or(false)
                            })
                            .collect();
                        if !scoped.is_empty() {
                            for dst in scoped {
                                resolved.push((*dst, 0.96, "typed_recv_scoped"));
                            }
                        } else {
                            // Prefer exported (`pub`) production definitions over crate-internal helpers
                            // when multiple same-name types exist across modules (e.g. `runtime::Handle::current`
                            // vs internal `scheduler::Handle::current` / `time::Handle::current`).
                            let prod_list: Vec<&&Symbol> = list
                                .iter()
                                .filter(|s| {
                                    !s.is_test
                                        && !file_by_id
                                            .get(&s.file_id)
                                            .map(|f| f.is_test)
                                            .unwrap_or(false)
                                })
                                .collect();
                            let exported_prod: Vec<&&Symbol> = prod_list
                                .iter()
                                .copied()
                                .filter(|s| s.exported)
                                .collect();
                            let chosen: &[&&Symbol] =
                                if !exported_prod.is_empty() && exported_prod.len() <= 3 {
                                    &exported_prod
                                } else if !prod_list.is_empty() {
                                    &prod_list
                                } else {
                                    &[]
                                };
                            if !chosen.is_empty() && chosen.len() <= 3 {
                                for dst in chosen {
                                    resolved.push((**dst, 0.88, "typed_recv_global"));
                                }
                            } else if list.len() <= 3 {
                                for dst in list {
                                    resolved.push((*dst, 0.88, "typed_recv_global"));
                                }
                            }
                        }
                    }
                    // Also traverse embedded structs / superclasses (`s.BaseMethod()`, `child.inherited()`)
                    if resolved.is_empty() {
                        for dst in resolve_in_ancestors(
                            &clean_type,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            resolved.push((dst, 0.92, "typed_recv_inherited"));
                        }
                    }
                }
            }

            // 2d: Receiver is unknown, check if an imported file defines `callee_name`
            // Never run this for `self.`/`this.` calls (an unresolved `self.foo()` is a trait/deref
            // method, never an unrelated imported free function!).
            if resolved.is_empty() && !is_super_recv && !is_self_recv_call {
                if let Some(imps) = file_imports {
                    let mut imp_hits: Vec<&Symbol> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.clone()))
                        {
                            for dst in list {
                                // In Rust, a dot-method call `x.foo()` cannot invoke a bare free function
                                if src_file.language == Language::Rust
                                    && !recv_raw.contains("::")
                                    && dst.kind == SymbolKind::Function
                                {
                                    continue;
                                }
                                imp_hits.push(*dst);
                            }
                        }
                    }
                    if imp_hits.len() == 1 {
                        resolved.push((imp_hits[0], 0.80, "imported_file_method"));
                    } else if imp_hits.len() == 2 {
                        for dst in imp_hits {
                            resolved.push((dst, 0.65, "imported_file_method_multi"));
                        }
                    }
                }
            }
        } else {
            // Unqualified call `callee_name(...)`
            // 0: Skip Rust unqualified calls explicitly imported from stdlib/external crates
            // (e.g. `use std::fs::remove_file; remove_file(p);`) unless defined in the same file
            if src_file.language == Language::Rust
                && rust_external_bindings
                    .get(file_id)
                    .map(|s| s.contains(callee_name))
                    .unwrap_or(false)
                && !syms_by_file_name.contains_key(&(*file_id, callee_name.clone()))
            {
                continue;
            }
            // 1a: Explicit imported symbol binding
            if let Some(binds) = file_imp_binds {
                if let Some((dst_fid, orig_name)) = binds.get(callee_name) {
                    let target_name = orig_name.as_deref().unwrap_or(callee_name);
                    if let Some(list) =
                        syms_by_file_name.get(&(*dst_fid, target_name.to_string()))
                    {
                        for dst in list {
                            resolved.push((*dst, 1.0, "imported_symbol"));
                        }
                    }
                }
            }

            // 1b: Same-file symbol (plus Go same-package sibling `.go` files in the same directory)
            if resolved.is_empty() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.clone())) {
                    for dst in list {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.92, "same_file"));
                        }
                    }
                }
            }
            if resolved.is_empty() && src_file.language == Language::Go {
                let src_dir = src_file
                    .path
                    .rsplit_once('/')
                    .map(|(d, _)| d.to_string())
                    .unwrap_or_default();
                if let Some(siblings) = go_pkg_files_by_dir.get(&src_dir) {
                    for &sib_fid in siblings {
                        if sib_fid == *file_id {
                            continue;
                        }
                        if let Some(list) = syms_by_file_name.get(&(sib_fid, callee_name.clone())) {
                            for dst in list {
                                if Some(dst.id) != src_sym_id {
                                    resolved.push((*dst, 0.92, "go_same_package"));
                                }
                            }
                        }
                    }
                }
            }

            // 1c: Wildcard/file-level imported symbol
            if resolved.is_empty() {
                if let Some(imps) = file_imports {
                    let mut imp_hits: Vec<&Symbol> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.clone()))
                        {
                            imp_hits.extend(list.iter().copied());
                        }
                    }
                    if !imp_hits.is_empty() && imp_hits.len() <= 3 {
                        for dst in imp_hits {
                            resolved.push((dst, 0.85, "imported_file"));
                        }
                    }
                }
            }

            // 1d: Cross-stack Tauri IPC bridge (`invoke("submit_item")` in TS/JS -> `src-tauri/.../lib.rs:submit_item`)
            if resolved.is_empty()
                && matches!(
                    src_file.language,
                    Language::TypeScript | Language::Tsx | Language::JavaScript
                )
            {
                if let Some(all_hits) = syms_by_name.get(callee_name) {
                    let tauri_hits: Vec<&Symbol> = all_hits
                        .iter()
                        .copied()
                        .filter(|s| {
                            s.file_path.contains("src-tauri")
                                && s.kind == SymbolKind::Function
                        })
                        .collect();
                    if !tauri_hits.is_empty() && tauri_hits.len() <= 2 {
                        for dst in tauri_hits {
                            resolved.push((dst, 0.95, "tauri_ipc"));
                        }
                    }
                }
            }
        }

        // Priority 5: Conservative global name fallback ONLY if unambiguous, same language family,
        // non-`self.` receiver, and kind-compatible (instance method `meta.is_file()` NEVER matches
        // an unrelated free function `fn is_file(...)` or a different language like `.mjs` -> `.rs`!).
        let callee_lower = callee_name.to_ascii_lowercase();
        let is_dot_instance_call = receiver
            .as_deref()
            .map(|r| {
                !r.contains("::")
                    && r.chars()
                        .next()
                        .map(|c| c.is_ascii_lowercase() || c == '_')
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if resolved.is_empty()
            && !is_self_recv_call
            && callee_name.len() >= 4
            && !ignored_calls.contains(callee_name.as_str())
            && !ignored_calls.contains(callee_lower.as_str())
        {
            if let Some(all_hits) = syms_by_name.get(callee_name) {
                let code_hits: Vec<&Symbol> = all_hits
                    .iter()
                    .copied()
                    .filter(|s| {
                        if s.kind == SymbolKind::Heading || Some(s.id) == src_sym_id {
                            return false;
                        }
                        let lang_ok = file_by_id
                            .get(&s.file_id)
                            .map(|df| languages_compatible(src_file.language, df.language))
                            .unwrap_or(false);
                        if !lang_ok {
                            return false;
                        }
                        // A lowercase dot-receiver call (`meta.is_file()`, `x.foo()`) must NEVER
                        // match a bare free function (`SymbolKind::Function`) via global fallback!
                        if is_dot_instance_call && s.kind == SymbolKind::Function {
                            return false;
                        }
                        true
                    })
                    .collect();
                let prod_hits: Vec<&Symbol> = code_hits
                    .iter()
                    .copied()
                    .filter(|s| {
                        !s.is_test
                            && !file_by_id
                                .get(&s.file_id)
                                .map(|f| f.is_test)
                                .unwrap_or(false)
                    })
                    .collect();
                let effective_hits = if !prod_hits.is_empty() {
                    prod_hits
                } else if !src_is_test {
                    // Production code must NEVER fall back to test fixtures (`tests/...`)
                    Vec::new()
                } else {
                    code_hits
                };
                if effective_hits.len() == 1 {
                    resolved.push((effective_hits[0], 0.55, "unique_global"));
                } else if receiver.is_none() && effective_hits.len() <= 3 {
                    let exported: Vec<&Symbol> =
                        effective_hits.iter().copied().filter(|s| s.exported).collect();
                    let chosen = if !exported.is_empty() {
                        exported
                    } else {
                        effective_hits
                    };
                    if chosen.len() <= 2 {
                        for dst in chosen {
                            resolved.push((dst, 0.35, "low_conf_global"));
                        }
                    }
                }
            }
        }

        for (dst, weight, reason) in resolved {
            if Some(dst.id) == src_sym_id {
                continue;
            }
            edges.push(GraphEdge {
                src_file_id: *file_id,
                dst_file_id: dst.file_id,
                src_symbol_id: src_sym_id,
                dst_symbol_id: Some(dst.id),
                kind: EdgeKind::Calls,
                weight,
                line: Some(*line),
                detail: reason.to_string(),
            });

            if src_is_test {
                let dst_is_test = dst.is_test
                    || file_by_id
                        .get(&dst.file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false);
                if !dst_is_test {
                    edges.push(GraphEdge {
                        src_file_id: *file_id,
                        dst_file_id: dst.file_id,
                        src_symbol_id: src_sym_id,
                        dst_symbol_id: Some(dst.id),
                        kind: EdgeKind::TestOf,
                        weight: 0.92,
                        line: Some(*line),
                        detail: "test_call".to_string(),
                    });
                }
            }
        }
    }

    // =========================================================================
    // LAYER 3A: Inheritance / Trait Implementations
    // =========================================================================
    for (file_id, sym_qname, supertype_name) in &raw_supertypes {
        let src_sym_id = sym_by_file_qname
            .get(&(*file_id, sym_qname.clone()))
            .map(|s| s.id);
        let short_sup = supertype_name
            .rsplit("::")
            .next()
            .unwrap_or(supertype_name)
            .rsplit('.')
            .next()
            .unwrap_or(supertype_name);
        if let Some(targets) = syms_by_name.get(short_sup) {
            let file_imps = imported_files.get(file_id);
            let preferred: Vec<&Symbol> = targets
                .iter()
                .copied()
                .filter(|s| {
                    matches!(
                        s.kind,
                        SymbolKind::Class
                            | SymbolKind::Struct
                            | SymbolKind::Interface
                            | SymbolKind::Trait
                    ) && (s.file_id == *file_id
                        || file_imps.map(|m| m.contains(&s.file_id)).unwrap_or(false))
                })
                .collect();
            let chosen = if !preferred.is_empty() {
                preferred
            } else if targets.len() <= 2 {
                targets.clone()
            } else {
                Vec::new()
            };
            for dst in chosen {
                if Some(dst.id) == src_sym_id {
                    continue;
                }
                edges.push(GraphEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Inherits,
                    weight: 0.90,
                    line: None,
                    detail: supertype_name.clone(),
                });
            }
        }
    }

    // =========================================================================
    // LAYER 3B: Shared API Routes / Event String Literals (Dynamic Coupling)
    // =========================================================================
    let mut literal_occ: HashMap<String, Vec<(i64, usize)>> = HashMap::new();
    for (file_id, val, line) in &raw_literals {
        // Never emit RouteLink edges involving test/sample/fixture files
        if file_by_id.get(file_id).map(|f| f.is_test).unwrap_or(true) {
            continue;
        }
        literal_occ
            .entry(val.clone())
            .or_default()
            .push((*file_id, *line));
    }
    let mut seen_route_pairs: HashSet<(i64, i64)> = HashSet::new();
    for (lit, occs) in &literal_occ {
        // Unique prod files sharing this route/event string
        let mut by_file: HashMap<i64, usize> = HashMap::new();
        for &(fid, line) in occs {
            by_file.entry(fid).or_insert(line);
        }
        if by_file.len() < 2 || by_file.len() > 12 {
            continue;
        }
        let pairs: Vec<(i64, usize)> = by_file.into_iter().collect();
        for i in 0..pairs.len() {
            for j in (i + 1)..pairs.len() {
                let (f1, l1) = pairs[i];
                let (f2, l2) = pairs[j];
                let pair_key = if f1 < f2 { (f1, f2) } else { (f2, f1) };
                if !seen_route_pairs.insert(pair_key) {
                    continue;
                }
                edges.push(GraphEdge {
                    src_file_id: f1,
                    dst_file_id: f2,
                    src_symbol_id: None,
                    dst_symbol_id: None,
                    kind: EdgeKind::RouteLink,
                    weight: 0.80,
                    line: Some(l1),
                    detail: lit.clone(),
                });
                edges.push(GraphEdge {
                    src_file_id: f2,
                    dst_file_id: f1,
                    src_symbol_id: None,
                    dst_symbol_id: None,
                    kind: EdgeKind::RouteLink,
                    weight: 0.80,
                    line: Some(l2),
                    detail: lit.clone(),
                });
            }
        }
    }

    // =========================================================================
    // LAYER 3C: Markdown Documentation Mentions
    // =========================================================================
    // Index unique/exported code symbols with length >= 6
    let mut notable_syms: HashMap<String, Vec<&Symbol>> = HashMap::new();
    for s in &symbols {
        if s.kind != SymbolKind::Heading && s.name.len() >= 6 && s.exported {
            notable_syms.entry(s.name.clone()).or_default().push(s);
        }
    }
    for s in &symbols {
        if s.kind != SymbolKind::Heading {
            continue;
        }
        let text = format!("{} {}", s.name, s.doc);
        let tokens: HashSet<&str> = text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|t| t.len() >= 6)
            .collect();
        for tok in tokens {
            if let Some(targets) = notable_syms.get(tok) {
                if targets.len() <= 2 {
                    for dst in targets {
                        edges.push(GraphEdge {
                            src_file_id: s.file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: Some(s.id),
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::DocMentions,
                            weight: 0.50,
                            line: Some(s.start_line),
                            detail: tok.to_string(),
                        });
                    }
                }
            }
        }
    }

    // =========================================================================
    // LAYER 3D: Git Co-Change Edges
    // =========================================================================
    for (p1, p2, weight) in cochange_pairs {
        if let (Some(&f1), Some(&f2)) = (path_to_id.get(p1), path_to_id.get(p2)) {
            if f1 == f2 {
                continue;
            }
            edges.push(GraphEdge {
                src_file_id: f1,
                dst_file_id: f2,
                src_symbol_id: None,
                dst_symbol_id: None,
                kind: EdgeKind::CoChange,
                weight: *weight,
                line: None,
                detail: "git_cochange".to_string(),
            });
            edges.push(GraphEdge {
                src_file_id: f2,
                dst_file_id: f1,
                src_symbol_id: None,
                dst_symbol_id: None,
                kind: EdgeKind::CoChange,
                weight: *weight,
                line: None,
                detail: "git_cochange".to_string(),
            });
        }
    }

    // =========================================================================
    // Deduplicate edges (keep highest weight per key)
    // =========================================================================
    let mut best: HashMap<(i64, i64, Option<i64>, Option<i64>, EdgeKind, Option<usize>), GraphEdge> =
        HashMap::with_capacity(edges.len());
    for e in edges {
        let key = (
            e.src_file_id,
            e.dst_file_id,
            e.src_symbol_id,
            e.dst_symbol_id,
            e.kind,
            e.line,
        );
        match best.get(&key) {
            Some(prev)
                if prev.weight > e.weight
                    || (prev.weight == e.weight
                        && (prev.detail.starts_with("reexport:")
                            || !e.detail.starts_with("reexport:"))) => {}
            _ => {
                best.insert(key, e);
            }
        }
    }

    let _ = file_stem_path; // helper available for future module stem indexing
    Ok(best.into_values().collect())
}

/// Follow TS/JS barrel re-exports (`export * from './...'`, `export { Foo as Bar } from './...'`)
/// up to depth 6 using memoized BFS so cross-package imports link straight to defining symbols.
fn resolve_through_barrels(
    start_fid: i64,
    sym_name: &str,
    syms_by_file_name: &HashMap<(i64, String), Vec<&Symbol>>,
    barrel_star: &HashMap<i64, Vec<i64>>,
    barrel_named: &HashMap<(i64, String), (i64, String)>,
    cache: &mut HashMap<(i64, String), Option<(i64, i64)>>,
) -> Option<(i64, i64)> {
    let cache_key = (start_fid, sym_name.to_string());
    if let Some(&hit) = cache.get(&cache_key) {
        return hit;
    }

    let mut visited: HashSet<(i64, String)> = HashSet::new();
    let mut queue: std::collections::VecDeque<(i64, String, usize)> =
        std::collections::VecDeque::new();
    visited.insert(cache_key.clone());
    queue.push_back((start_fid, sym_name.to_string(), 0));

    let mut found = None;
    while let Some((fid, name, depth)) = queue.pop_front() {
        if let Some(list) = syms_by_file_name.get(&(fid, name.clone())) {
            if let Some(s) = list.first() {
                found = Some((fid, s.id));
                break;
            }
        }
        if depth >= 6 {
            continue;
        }
        if let Some((next_fid, orig_name)) = barrel_named.get(&(fid, name.clone())) {
            let k = (*next_fid, orig_name.clone());
            if visited.insert(k) {
                queue.push_back((*next_fid, orig_name.clone(), depth + 1));
            }
        }
        if let Some(star_targets) = barrel_star.get(&fid) {
            for &next_fid in star_targets {
                let k = (next_fid, name.clone());
                if visited.insert(k) {
                    queue.push_back((next_fid, name.clone(), depth + 1));
                }
            }
        }
    }

    cache.insert(cache_key, found);
    found
}

/// Resolve Python `from pkg import submod` / `from . import submod` to an actual submodule file
/// (`pkg/submod.py` or `pkg/submod/__init__.py`) when one exists in the repo.
fn resolve_py_submodule(
    src_file: &FileRecord,
    raw_module: &str,
    imported_name: &str,
    path_to_id: &HashMap<String, i64>,
) -> Option<i64> {
    let raw = raw_module.trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty() || imported_name.is_empty() || imported_name == "*" {
        return None;
    }
    let src_dir = parent_dir(&src_file.path);
    if raw.starts_with('.') {
        let dots = raw.chars().take_while(|c| *c == '.').count();
        let mut dir = src_dir.to_string();
        for _ in 1..dots {
            dir = parent_dir(&dir).to_string();
        }
        let rest = raw[dots..].replace('.', "/");
        let joined = match (dir.is_empty(), rest.is_empty()) {
            (true, true) => imported_name.to_string(),
            (true, false) => format!("{}/{}", rest, imported_name),
            (false, true) => format!("{}/{}", dir, imported_name),
            (false, false) => format!("{}/{}/{}", dir, rest, imported_name),
        };
        return try_match_file(&joined, path_to_id);
    }
    let base = format!("{}/{}", raw.replace('.', "/"), imported_name);
    try_match_file(&base, path_to_id)
        .or_else(|| try_match_file(&format!("src/{}", base), path_to_id))
}

/// Walk class inheritance ancestors (`supertypes_by_class`) via BFS up to depth 6 to resolve
/// inherited `self.method()`, `cls.method()`, and `super().method()` calls without sibling cross-wiring.
fn resolve_in_ancestors<'a>(
    owner: &str,
    callee_name: &str,
    src_file_id: i64,
    file_imports: Option<&HashSet<i64>>,
    supertypes_by_class: &HashMap<String, Vec<String>>,
    syms_by_type_method: &HashMap<(String, String), Vec<&'a Symbol>>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Vec<&'a Symbol> {
    let owner_short = owner
        .rsplit("::")
        .next()
        .unwrap_or(owner)
        .rsplit('.')
        .next()
        .unwrap_or(owner);
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<(String, usize)> = std::collections::VecDeque::new();
    visited.insert(owner_short.to_string());
    if let Some(parents) = supertypes_by_class.get(owner_short) {
        for p in parents {
            if visited.insert(p.clone()) {
                queue.push_back((p.clone(), 1));
            }
        }
    }

    while let Some((anc, depth)) = queue.pop_front() {
        if let Some(list) = syms_by_type_method.get(&(anc.clone(), callee_name.to_string())) {
            let scoped: Vec<&'a Symbol> = list
                .iter()
                .copied()
                .filter(|s| {
                    s.file_id == src_file_id
                        || file_imports
                            .map(|imps| imps.contains(&s.file_id))
                            .unwrap_or(false)
                })
                .collect();
            if !scoped.is_empty() {
                return scoped;
            }
            let prod: Vec<&'a Symbol> = list
                .iter()
                .copied()
                .filter(|s| {
                    !s.is_test
                        && !file_by_id
                            .get(&s.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false)
                })
                .collect();
            if !prod.is_empty() && prod.len() <= 3 {
                return prod;
            }
            if list.len() <= 3 {
                return list.clone();
            }
        }
        if depth < 6 {
            if let Some(parents) = supertypes_by_class.get(&anc) {
                for p in parents {
                    if visited.insert(p.clone()) {
                        queue.push_back((p.clone(), depth + 1));
                    }
                }
            }
        }
    }
    Vec::new()
}

fn load_go_module_path(repo_root: &Path) -> Option<String> {
    let raw = fs::read_to_string(repo_root.join("go.mod")).ok()?;
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("module ") {
            let m = rest.split_whitespace().next().unwrap_or("").trim_matches('"');
            if !m.is_empty() {
                return Some(m.trim_end_matches('/').to_string());
            }
        }
    }
    None
}

fn resolve_go_package_dir(
    raw_module: &str,
    go_module_path: Option<&str>,
    go_pkg_files_by_dir: &HashMap<String, Vec<i64>>,
) -> Option<Vec<i64>> {
    let raw = raw_module.trim().trim_matches('"').trim_end_matches('/');
    if raw.is_empty() {
        return None;
    }
    if let Some(mod_root) = go_module_path {
        if raw == mod_root {
            return go_pkg_files_by_dir.get("").cloned();
        }
        if let Some(rel) = raw.strip_prefix(&format!("{}/", mod_root)) {
            if let Some(v) = go_pkg_files_by_dir.get(rel) {
                return Some(v.clone());
            }
        }
    }
    // Suffix fallback for multi-module Go workspaces (match longest repo dir suffix)
    let mut cur = raw;
    while let Some((_, tail)) = cur.split_once('/') {
        if let Some(v) = go_pkg_files_by_dir.get(tail) {
            return Some(v.clone());
        }
        cur = tail;
    }
    None
}

/// Extract the primary named return type from a Rust/Python/TS/Go function or method signature
/// (e.g. `pub fn record(&self) -> &ItemRecord` -> `Some("ItemRecord")`,
/// `func NewServer(cfg *Config) (*Server, error)` -> `Some("Server")`,
/// `public getRecord(): Promise<ItemRecord>` -> `Some("ItemRecord")`).
fn extract_signature_return_type(sig: &str) -> Option<String> {
    let trimmed_sig = sig.trim();
    let is_go_sig = trimmed_sig.starts_with("func ");
    let raw_ret = if let Some(after_func) = trimmed_sig.strip_prefix("func ") {
        // Go: skip optional receiver `(...)`, then skip parameter list `(...)` to reach return type
        let mut rest = after_func.trim_start();
        if rest.starts_with('(') {
            let mut depth = 0usize;
            let mut end_idx = None;
            for (i, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            end_idx = Some(i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            rest = rest[end_idx? + 1..].trim_start();
        }
        let param_open = rest.find('(')?;
        let mut depth = 0usize;
        let mut param_close = None;
        for (i, ch) in rest[param_open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        param_close = Some(param_open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let after_params = rest[param_close? + 1..].trim();
        let after_params = after_params.split('{').next().unwrap_or(after_params).trim();
        if after_params.is_empty() {
            return None;
        }
        // Multi-return tuple `(*Server, error)` or named `(srv *Server, err error)` -> take first return type `Server`
        let unwrapped_tuple = after_params
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(after_params);
        let first_ret = unwrapped_tuple
            .split(',')
            .next()
            .unwrap_or(unwrapped_tuple)
            .trim();
        let ret_ty = first_ret.split_whitespace().last().unwrap_or(first_ret);
        ret_ty
            .trim_start_matches('*')
            .trim_start_matches("[]")
            .trim()
    } else if let Some(paren_end) = trimmed_sig.rfind(')') {
        let after = trimmed_sig[paren_end + 1..].trim();
        if let Some(rest) = after.strip_prefix("->") {
            rest.trim()
        } else if let Some(rest) = after.strip_prefix(':') {
            rest.trim()
        } else {
            return None;
        }
    } else {
        return None;
    };

    let cut = raw_ret
        .split(['{', ';'])
        .next()
        .unwrap_or(raw_ret)
        .split(" where ")
        .next()
        .unwrap_or(raw_ret)
        .trim()
        .trim_end_matches(':')
        .trim();

    let mut cur = cut;
    for _ in 0..5 {
        let trimmed = cur.trim();
        let trimmed = trimmed
            .trim_start_matches('&')
            .trim_start();
        let trimmed = if trimmed.starts_with('\'') {
            trimmed
                .split_once(char::is_whitespace)
                .map(|(_, r)| r.trim_start())
                .unwrap_or(trimmed)
        } else {
            trimmed
        };
        let trimmed = trimmed.strip_prefix("mut ").unwrap_or(trimmed).trim();

        // Unwrap generic containers: Result<T, E>, Option<T>, Arc<T>, Box<T>, Rc<T>, Promise<T>, Optional<T>, Cow<'a, T>
        if let Some(lt) = trimmed.find('<') {
            let outer = trimmed[..lt].trim().rsplit("::").next().unwrap_or("");
            if matches!(
                outer,
                "Result"
                    | "Option"
                    | "Arc"
                    | "Rc"
                    | "Box"
                    | "Pin"
                    | "MutexGuard"
                    | "RwLockReadGuard"
                    | "Promise"
                    | "Optional"
                    | "Cow"
            ) {
                if let Some(gt) = trimmed.rfind('>') {
                    let inner = &trimmed[lt + 1..gt];
                    // Split top-level comma (respecting nested `<...>`)
                    let mut depth = 0usize;
                    let mut comma_pos = None;
                    for (idx, ch) in inner.char_indices() {
                        match ch {
                            '<' | '(' | '[' => depth += 1,
                            '>' | ')' | ']' => depth = depth.saturating_sub(1),
                            ',' if depth == 0 => {
                                comma_pos = Some(idx);
                                break;
                            }
                            _ => {}
                        }
                    }
                    cur = if outer == "Cow" {
                        comma_pos
                            .map(|p| inner[p + 1..].trim())
                            .unwrap_or(inner.trim())
                    } else {
                        comma_pos
                            .map(|p| inner[..p].trim())
                            .unwrap_or(inner.trim())
                    };
                    continue;
                }
            }
        }
        cur = trimmed;
        break;
    }

    // Handle TS union `ItemRecord | undefined | null`
    let first_union = cur.split('|').next().unwrap_or(cur).trim();
    let no_generics = first_union
        .split(['<', '['])
        .next()
        .unwrap_or(first_union)
        .trim();
    let leaf = no_generics
        .rsplit("::")
        .next()
        .unwrap_or(no_generics)
        .rsplit('.')
        .next()
        .unwrap_or(no_generics)
        .trim();

    let valid_first = leaf
        .chars()
        .next()
        .map(|c| {
            c.is_ascii_uppercase() || (is_go_sig && (c.is_ascii_lowercase() || c == '_'))
        })
        .unwrap_or(false);
    if leaf.len() < 2
        || !valid_first
        || !leaf.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    if is_go_sig
        && matches!(
            leaf,
            "any"
                | "bool"
                | "byte"
                | "comparable"
                | "complex64"
                | "complex128"
                | "error"
                | "float32"
                | "float64"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "rune"
                | "string"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
        )
    {
        return None;
    }
    if matches!(
        leaf,
        "String"
            | "Vec"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "Result"
            | "Option"
            | "Box"
            | "Arc"
            | "Rc"
            | "Path"
            | "PathBuf"
            | "Duration"
            | "Instant"
            | "Bool"
            | "Boolean"
            | "Number"
            | "Object"
            | "Promise"
            | "Array"
            | "Record"
            | "Any"
            | "Void"
            | "None"
            | "Unknown"
            | "Never"
            | "Error"
    ) {
        return None;
    }
    Some(leaf.to_string())
}
