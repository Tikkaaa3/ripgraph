use crate::model::StrCc as _;
use crate::model::{
    EdgeKind, FastCollectionExt as _, FastMap as HashMap, FastSet as HashSet, FileRecord, Language,
    SymbolKind,
};
use crate::call_result::{CallResult, CallResults};
use crate::store::{EdgeBatchWriter, GraphStore, ResolvedEdge, ResolverSymbol};
use crate::symindex::{
    BarrelBinds, ImportBinds, NameSet, RawImports, StrMap, SymById, SymByFileQname, SymsByFile, SymsByFileName,
    SymsByName, SymsByTypeMethod,
};
use anyhow::Result;
use ignore::WalkBuilder;
use rayon::prelude::*;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

type BarrelNamed = HashMap<i64, BarrelBinds>;
type BarrelCache = HashMap<i64, HashMap<String, Option<(i64, i64)>>>;
type RustModReexports = HashMap<i64, HashMap<String, i64>>;

/// Zero-cost `&str` wrapper that preserves `.as_str()` and `Option<StrRef>::as_deref()`
/// so Layer 2 decodes call blobs directly into borrowed slices with zero `String` allocations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StrRef<'a>(&'a str);

impl<'a> StrRef<'a> {
    #[inline]
    fn as_str(&self) -> &'a str {
        self.0
    }
}

impl<'a> std::ops::Deref for StrRef<'a> {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.0
    }
}

impl<'a> std::borrow::Borrow<str> for StrRef<'a> {
    #[inline]
    fn borrow(&self) -> &str {
        self.0
    }
}

impl<'a> AsRef<str> for StrRef<'a> {
    #[inline]
    fn as_ref(&self) -> &str {
        self.0
    }
}

impl<'a> std::fmt::Display for StrRef<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl<'a> PartialEq<&str> for StrRef<'a> {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl<'a> PartialEq<str> for StrRef<'a> {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl<'a> PartialEq<String> for StrRef<'a> {
    #[inline]
    fn eq(&self, other: &String) -> bool {
        self.0 == other.as_str()
    }
}

const JAVA_FALLBACK_CALLS: &[&str] = &[
    "size",
    "length",
    "isEmpty",
    "hashCode",
    "equals",
    "toString",
    "getClass",
    "notify",
    "notifyAll",
    "wait",
    "compareTo",
    "clear",
    "iterator",
    "containsKey",
    "containsValue",
    "keySet",
    "entrySet",
    "charAt",
    "substring",
    "indexOf",
    "lastIndexOf",
];

const IGNORED_FALLBACK_CALLS: &[&str] = &[
    "new",
    "default",
    "get",
    "set",
    "print",
    "log",
    "info",
    "warn",
    "error",
    "debug",
    "format",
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
    a.can_call(b)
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

/// True if a Rust function/method signature declares a `self` receiver as its first parameter
/// (`&self`, `&mut self`, `&'a self`, `self`, `mut self`, `self: Pin<&mut Self>`).
/// Used to ensure dot-method calls (`cx.new(...)`, `x.from_json(...)`) NEVER match Rust
/// associated functions that take no `self` parameter (`Workspace::new(cx: &mut Context<Self>)`).
pub(crate) fn rust_sig_has_self_param(sig: &str) -> bool {
    // Skip `pub(crate)` / `pub(super)` / `pub(in ...)` visibility parens before `fn `
    let after_fn = sig
        .find("fn ")
        .map(|i| &sig[i + 3..])
        .unwrap_or(sig);
    let Some(open) = after_fn.find('(') else {
        return false;
    };
    let rest = &after_fn[open + 1..];
    let first_param = rest
        .split([',', ')'])
        .next()
        .unwrap_or("")
        .trim();
    if first_param.is_empty() {
        return false;
    }
    // Strip leading `&`, optional lifetime `'a`, optional `mut`
    let mut s = first_param.trim_start_matches('&').trim_start();
    if s.starts_with('\'') {
        s = s
            .split_once(char::is_whitespace)
            .map(|(_, r)| r.trim_start())
            .unwrap_or("");
    }
    if let Some(after_mut) = s.strip_prefix("mut") {
        if after_mut
            .chars()
            .next()
            .map(|c| c.is_ascii_whitespace())
            .unwrap_or(false)
        {
            s = after_mut.trim_start();
        }
    }
    if let Some(after_self) = s.strip_prefix("self") {
        after_self
            .chars()
            .next()
            .map(|c| c.is_ascii_whitespace() || c == ':')
            .unwrap_or(true)
    } else {
        false
    }
}

#[derive(Default, Clone)]
struct DirTsConfig {
    /// Repo-relative normalized baseUrl (if set in this config or its `extends` chain).
    /// Empty string `""` means repo root; `Some("apps/web")` means `apps/web`.
    base_url: Option<String>,
    /// alias prefix (without trailing `*`) -> list of repo-relative target prefixes (without trailing `*`),
    /// sorted longest-prefix-first.
    paths: Vec<(String, Vec<String>)>,
}

#[derive(Default)]
struct TsConfigPaths {
    /// Config directory (repo-relative, `""` for repo root) -> resolved `DirTsConfig`
    by_dir: HashMap<String, DirTsConfig>,
    /// Monorepo workspace package aliases `(prefix, Vec<target_prefix>)`, longest-prefix-first
    workspace_paths: Vec<(String, Vec<String>)>,
}

/// Strip `//` and `/* */` comments AND trailing commas outside string literals so JSONC
/// `tsconfig.json` / `jsconfig.json` files parse reliably with `serde_json`.
fn strip_json_comments(input: &str) -> String {
    let mut no_comments = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_str = false;
    let mut escape = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            no_comments.push(c);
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
            no_comments.push(c);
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
        no_comments.push(c);
        i += 1;
    }

    // Second pass: strip trailing commas before `}` or `]` outside strings.
    let chars2: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0;
    let mut in_str2 = false;
    let mut escape2 = false;
    while j < chars2.len() {
        let c = chars2[j];
        if in_str2 {
            out.push(c);
            if escape2 {
                escape2 = false;
            } else if c == '\\' {
                escape2 = true;
            } else if c == '"' {
                in_str2 = false;
            }
            j += 1;
            continue;
        }
        if c == '"' {
            in_str2 = true;
            out.push(c);
            j += 1;
            continue;
        }
        if c == ',' {
            let mut k = j + 1;
            while k < chars2.len() && chars2[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < chars2.len() && (chars2[k] == '}' || chars2[k] == ']') {
                j += 1;
                continue;
            }
        }
        out.push(c);
        j += 1;
    }
    out
}

use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone)]
pub struct ConfigScan {
    pub files: Vec<(PathBuf, String)>,
    pub fingerprint: String,
}

static CONFIG_SCAN_CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<ConfigScan>>>> = OnceLock::new();

fn config_cache() -> &'static Mutex<HashMap<PathBuf, Arc<ConfigScan>>> {
    CONFIG_SCAN_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn compute_config_fingerprint_from_files(files: &[(PathBuf, String)]) -> String {
    let mut hasher = blake3::Hasher::new();
    for (abs, rel) in files {
        if let Ok(bytes) = fs::read(abs) {
            hasher.update(rel.as_bytes());
            hasher.update(b"\0");
            hasher.update(&bytes);
            hasher.update(b"\0");
        }
    }
    hasher.finalize().to_hex().to_string()
}

/// Seed the process-wide `ConfigScan` cache from a pre-collected list of `(abs, rel)` config files
/// (e.g. gathered during the parallel repo walk in `index_repo`), computing the BLAKE3 fingerprint once.
pub fn seed_config_scan(repo_root: &Path, mut files: Vec<(PathBuf, String)>) -> Arc<ConfigScan> {
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let fingerprint = compute_config_fingerprint_from_files(&files);
    let scan = Arc::new(ConfigScan { files, fingerprint });
    if let Ok(mut guard) = config_cache().lock() {
        guard.insert(repo_root.to_path_buf(), Arc::clone(&scan));
    }
    scan
}

/// Return the memoized `ConfigScan` for `repo_root`, walking config files at most once per process
/// unless invalidated via `invalidate_config_scan`.
pub fn config_scan(repo_root: &Path) -> Arc<ConfigScan> {
    if let Ok(guard) = config_cache().lock() {
        if let Some(cached) = guard.get(repo_root) {
            return Arc::clone(cached);
        }
    }
    let files = walk_repo_config_files(repo_root);
    seed_config_scan(repo_root, files)
}

pub fn invalidate_config_scan(repo_root: &Path) {
    if let Ok(mut guard) = config_cache().lock() {
        guard.remove(repo_root);
    }
}

/// Build a `ConfigScan` directly from persisted relative paths without walking the repo tree.
/// Returns `None` if any persisted config file no longer exists (forcing a fresh walk).
pub fn config_scan_from_persisted(
    repo_root: &Path,
    rels: &[String],
    stored_fingerprint: String,
) -> Option<Arc<ConfigScan>> {
    let mut files = Vec::with_capacity(rels.len());
    for rel in rels {
        let abs = repo_root.join(rel);
        if !abs.is_file() {
            return None;
        }
        files.push((abs, rel.clone()));
    }
    files.sort_by(|a, b| a.1.cmp(&b.1));
    Some(Arc::new(ConfigScan {
        files,
        fingerprint: stored_fingerprint,
    }))
}

fn walk_repo_config_files(repo_root: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let root = repo_root.to_path_buf();
    let walker = WalkBuilder::new(repo_root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .filter_entry(move |entry| !crate::git::walk_skips(&root, entry))
        .build();

    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let Some(fname) = entry.file_name().to_str() else {
            continue;
        };
        let is_cfg = matches!(
            fname,
            "tsconfig.json"
                | "jsconfig.json"
                | "package.json"
                | "pyproject.toml"
                | "setup.cfg"
                | "Cargo.toml"
                | "go.mod"
        ) || (fname.starts_with("tsconfig.") && fname.ends_with(".json"));
        if !is_cfg {
            continue;
        }
        let abs = entry.path().to_path_buf();
        if let Ok(rel) = abs.strip_prefix(repo_root) {
            let rel_norm = rel.to_string_lossy().replace('\\', "/");
            if !rel_norm.is_empty() {
                out.push((abs, rel_norm));
            }
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// Join a repo-relative directory (`""` or `"apps/web"`) with a tsconfig target prefix (`"./*"`, `"./src/*"`,
/// `"../shared/*"`, `"./src/index.ts"`), preserving trailing `/` when present.
fn join_ts_target_prefix(base_dir: &str, raw_target: &str) -> String {
    let t = raw_target.trim().trim_end_matches('*');
    let had_trailing_slash = t.ends_with('/') || t == "." || t == "./";
    let combined = if base_dir.is_empty() {
        t.to_string()
    } else if t.is_empty() || t == "." || t == "./" {
        base_dir.to_string()
    } else {
        format!("{}/{}", base_dir, t)
    };
    let norm = normalize_rel_path(&combined);
    if had_trailing_slash && !norm.is_empty() && !norm.ends_with('/') {
        format!("{}/", norm)
    } else {
        norm
    }
}

/// Collect preferred source entrypoints (`.ts`/`.tsx` preferred over `.js`/`.jsx`, skipping `dist/`)
/// from a `package.json` `"exports"` value (recursively handling conditional export objects).
fn collect_pkg_export_targets(val: &serde_json::Value, out: &mut Vec<String>) {
    match val {
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !trimmed.ends_with(".d.ts") && !trimmed.ends_with(".css") {
                out.push(trimmed.to_string());
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_pkg_export_targets(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            // Prefer source/development/import/default conditions over generic keys
            let mut ts_first = Vec::new();
            let mut others = Vec::new();
            for (k, v) in map {
                if k == "types" {
                    continue;
                }
                let mut tmp = Vec::new();
                collect_pkg_export_targets(v, &mut tmp);
                for t in tmp {
                    if t.ends_with(".ts") || t.ends_with(".tsx") || k.contains("source") {
                        ts_first.push(t);
                    } else {
                        others.push(t);
                    }
                }
            }
            out.extend(ts_first);
            out.extend(others);
        }
        _ => {}
    }
}

/// Monorepo build-output entry (`./dist/node/index.js`, `build/index.mjs`, `lib/x.cjs`) -> the source
/// path it is compiled from (`src/node/index`, extension resolved later). Workspace packages are
/// indexed from source, where `dist/` does not exist.
fn pkg_build_target_to_src(raw: &str) -> Option<String> {
    let t = raw.trim().trim_start_lit("./");
    let rest = ["dist/", "build/", "lib/", "out/", "esm/", "cjs/"]
        .iter()
        .find_map(|p| t.strip_prefix(p))?;
    let rest = rest.strip_prefix("esm/").or_else(|| rest.strip_prefix("cjs/")).unwrap_or(rest);
    let stem = [".d.ts", ".d.mts", ".d.cts", ".mjs", ".cjs", ".js", ".jsx"]
        .iter()
        .find_map(|e| rest.strip_suffix(e))
        .unwrap_or(rest);
    if stem.is_empty() || stem.contains('*') && !stem.ends_with('*') {
        return None;
    }
    Some(format!("src/{}", stem))
}

fn common_dir_prefix_len(a: &str, b: &str) -> usize {
    let mut matched = 0usize;
    for (sa, sb) in a.split('/').zip(b.split('/')) {
        if sa == sb {
            matched += 1;
        } else {
            break;
        }
    }
    matched
}

/// Parse a `tsconfig.json` / `jsconfig.json` with recursive `"extends"` support (string or array,
/// relative paths and workspace package specifiers like `"@dify/tsconfig/nextjs.json"`).
/// Returns `(raw_base_url: Option<(base_url_str, defining_dir)>, merged_paths: HashMap<prefix, (Vec<raw_target>, defining_dir)>)`.
fn parse_tsconfig_chain(
    repo_root: &Path,
    cfg_abs: &Path,
    pkg_dir_by_name: &HashMap<String, Vec<String>>,
    visited: &mut HashSet<PathBuf>,
) -> Option<(Option<(String, String)>, HashMap<String, (Vec<String>, String)>)> {
    let canon = fs::canonicalize(cfg_abs).unwrap_or_else(|_| cfg_abs.to_path_buf());
    if !visited.insert(canon) {
        return None;
    }
    let raw = fs::read_to_string(cfg_abs).ok()?;
    let cleaned = strip_json_comments(&raw);
    let val = serde_json::from_str::<serde_json::Value>(&cleaned).ok()?;

    let cfg_dir_abs = cfg_abs.parent().unwrap_or(repo_root);
    let cfg_dir_rel = cfg_dir_abs
        .strip_prefix(repo_root)
        .map(|p| normalize_rel_path(&p.to_string_lossy()))
        .unwrap_or_default();

    let mut base_url_info: Option<(String, String)> = None;
    let mut paths_map: HashMap<String, (Vec<String>, String)> = HashMap::new();

    // 1. Resolve `extends` first (parent values loaded first, child overrides below).
    let mut extends_specs: Vec<String> = Vec::new();
    if let Some(ext_val) = val.get("extends") {
        match ext_val {
            serde_json::Value::String(s) => extends_specs.push(s.clone()),
            serde_json::Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        extends_specs.push(s.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    let resolve_extends_path = |spec: &str| -> Option<PathBuf> {
        let s = spec.trim();
        if s.is_empty() {
            return None;
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if s.starts_with('.') {
            let p = cfg_dir_abs.join(s);
            candidates.push(p.clone());
            if !s.ends_with(".json") {
                candidates.push(cfg_dir_abs.join(format!("{}.json", s)));
                candidates.push(p.join("tsconfig.json"));
            }
        } else {
            // Try workspace package extends (e.g. `@dify/tsconfig/nextjs.json` or `@org/tsconfig`)
            for (pkg_name, dirs) in pkg_dir_by_name {
                if let Some(rest) = s.strip_prefix(pkg_name.as_str()) {
                    if rest.is_empty() || rest.starts_with('/') {
                        let tail = rest.trim_start_matches('/');
                        for d in dirs {
                            let base = repo_root.join(d);
                            if tail.is_empty() {
                                candidates.push(base.join("tsconfig.json"));
                            } else {
                                candidates.push(base.join(tail));
                                if !tail.ends_with(".json") {
                                    candidates.push(base.join(format!("{}.json", tail)));
                                }
                            }
                        }
                    }
                }
            }
        }
        candidates.into_iter().find(|p| p.is_file())
    };

    for spec in extends_specs {
        if let Some(parent_abs) = resolve_extends_path(&spec) {
            if let Some((p_bu, p_paths)) =
                parse_tsconfig_chain(repo_root, &parent_abs, pkg_dir_by_name, visited)
            {
                if p_bu.is_some() {
                    base_url_info = p_bu;
                }
                for (k, v) in p_paths {
                    paths_map.insert(k, v);
                }
            }
        }
    }

    // 2. Apply this file's `compilerOptions`.
    if let Some(co) = val.get("compilerOptions") {
        if let Some(base) = co.get("baseUrl").and_then(|v| v.as_str()) {
            base_url_info = Some((base.to_string(), cfg_dir_rel.clone()));
        }
        if let Some(paths_obj) = co.get("paths").and_then(|v| v.as_object()) {
            for (k, v) in paths_obj {
                let prefix = k.trim_end_matches('*').to_string();
                let targets: Vec<String> = v
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str())
                            .map(|s| s.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                if !targets.is_empty() {
                    paths_map.insert(prefix, (targets, cfg_dir_rel.clone()));
                }
            }
        }
    }

    // 3. Vite/TS project-references pattern: if a solution-style `tsconfig.json` has no `paths` and
    // no `baseUrl`, inspect local `"references"` (preferring `tsconfig.app.json` / non-node refs).
    if base_url_info.is_none() && paths_map.is_empty() {
        if let Some(refs) = val.get("references").and_then(|v| v.as_array()) {
            for r in refs {
                let Some(rp) = r.get("path").and_then(|v| v.as_str()) else {
                    continue;
                };
                if rp.contains("node") || rp.contains("test") || rp.contains("spec") {
                    continue;
                }
                let cand = cfg_dir_abs.join(rp);
                let ref_file = if cand.is_file() {
                    Some(cand)
                } else if cand.is_dir() && cand.join("tsconfig.json").is_file() {
                    Some(cand.join("tsconfig.json"))
                } else if !rp.ends_with(".json") && cfg_dir_abs.join(format!("{}.json", rp)).is_file() {
                    Some(cfg_dir_abs.join(format!("{}.json", rp)))
                } else {
                    None
                };
                if let Some(rf) = ref_file {
                    if rf.parent() == Some(cfg_dir_abs) {
                        if let Some((r_bu, r_paths)) =
                            parse_tsconfig_chain(repo_root, &rf, pkg_dir_by_name, visited)
                        {
                            if base_url_info.is_none() {
                                base_url_info = r_bu;
                            }
                            for (k, v) in r_paths {
                                paths_map.entry(k).or_insert(v);
                            }
                        }
                    }
                }
            }
        }
    }

    Some((base_url_info, paths_map))
}

fn load_tsconfig_paths(repo_root: &Path, cfg_scan: &ConfigScan) -> TsConfigPaths {
    let mut cfg = TsConfigPaths::default();
    let cfg_files: &[(PathBuf, String)] = &cfg_scan.files;

    // 1. Discover ALL workspace `package.json` files across the repo (handles root workspaces,
    // nested monorepo folders like `_migration/*/package.json`, `services/*/package.json`, etc.).
    let mut pkg_dir_by_name: HashMap<String, Vec<String>> = HashMap::new();
    let mut ws_prefix_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut push_ws = |prefix: String, target: String| {
        let entry = ws_prefix_map.entry(prefix).or_default();
        if !entry.contains(&target) {
            entry.push(target);
        }
    };

    for (abs, rel) in cfg_files {
        if !rel.ends_with("package.json") {
            continue;
        }
        let rel_base = parent_dir(rel);
        if rel_base.is_empty() {
            continue; // skip root workspace manifest itself
        }
        let lower_dir = format!("/{}/", rel_base.to_ascii_lowercase());
        if lower_dir.contains("/fixtures/")
            || lower_dir.contains("/__fixtures__/")
            || lower_dir.contains("/testdata/")
        {
            continue;
        }
        let Ok(raw) = fs::read_to_string(abs) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(pkg_name) = val.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let pkg_name = pkg_name.trim();
        if pkg_name.is_empty() {
            continue;
        }
        pkg_dir_by_name
            .entry(pkg_name.to_string())
            .or_default()
            .push(rel_base.to_string());

        // Inspect `exports` for exact root (`.`) and subpath (`./*`, `./foo`, `./foo/*`) mappings
        if let Some(exports) = val.get("exports") {
            match exports {
                serde_json::Value::String(s) => {
                    if let Some(src) = pkg_build_target_to_src(s) {
                        push_ws(pkg_name.to_string(), join_ts_target_prefix(rel_base, &src));
                    }
                    let t = join_ts_target_prefix(rel_base, s);
                    if !t.is_empty() {
                        push_ws(pkg_name.to_string(), t);
                    }
                }
                serde_json::Value::Object(map) => {
                    let has_subpath_keys = map.keys().any(|k| k == "." || k.starts_with("./"));
                    if !has_subpath_keys {
                        let mut targets = Vec::new();
                        collect_pkg_export_targets(exports, &mut targets);
                        for raw_t in targets {
                            if let Some(src) = pkg_build_target_to_src(&raw_t) {
                                push_ws(pkg_name.to_string(), join_ts_target_prefix(rel_base, &src));
                            }
                            let t = join_ts_target_prefix(rel_base, &raw_t);
                            if !t.is_empty() {
                                push_ws(pkg_name.to_string(), t);
                            }
                        }
                    } else {
                        for (ek, ev) in map {
                            let mut targets = Vec::new();
                            collect_pkg_export_targets(ev, &mut targets);
                            if ek == "." {
                                for raw_t in targets {
                                    if let Some(src) = pkg_build_target_to_src(&raw_t) {
                                        push_ws(
                                            pkg_name.to_string(),
                                            join_ts_target_prefix(rel_base, &src),
                                        );
                                    }
                                    let t = join_ts_target_prefix(rel_base, &raw_t);
                                    if !t.is_empty() {
                                        push_ws(pkg_name.to_string(), t);
                                    }
                                }
                            } else if let Some(sub) = ek.strip_prefix("./") {
                                let prefix = format!("{}/{}", pkg_name, sub.trim_end_matches('*'));
                                for raw_t in targets {
                                    if let Some(src) = pkg_build_target_to_src(&raw_t) {
                                        push_ws(prefix.clone(), join_ts_target_prefix(rel_base, &src));
                                    }
                                    let t = join_ts_target_prefix(rel_base, &raw_t);
                                    if !t.is_empty() {
                                        push_ws(prefix.clone(), t);
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // Also check `main` / `module` when pointing to source files (non-dist)
        for field in ["source", "module", "main"] {
            if let Some(m) = val.get(field).and_then(|v| v.as_str()) {
                let norm_m = m.trim().trim_start_lit("./");
                if !norm_m.is_empty() && !norm_m.starts_with("dist/") && !norm_m.starts_with("build/") {
                    let t = join_ts_target_prefix(rel_base, norm_m);
                    if !t.is_empty() {
                        push_ws(pkg_name.to_string(), t);
                    }
                } else if let Some(src) = pkg_build_target_to_src(norm_m) {
                    push_ws(pkg_name.to_string(), join_ts_target_prefix(rel_base, &src));
                }
            }
        }

        // Standard fallbacks (`pkg/src/...`, `pkg/...`, `pkg/src/index`, `pkg/index`)
        let sub_prefix = format!("{}/", pkg_name);
        push_ws(sub_prefix.clone(), format!("{}/src/", rel_base));
        push_ws(sub_prefix, format!("{}/", rel_base));
        push_ws(pkg_name.to_string(), format!("{}/src/index", rel_base));
        push_ws(pkg_name.to_string(), format!("{}/index", rel_base));
        push_ws(pkg_name.to_string(), format!("{}/src", rel_base));
        push_ws(pkg_name.to_string(), rel_base.to_string());
    }

    cfg.workspace_paths = ws_prefix_map.into_iter().collect();
    cfg.workspace_paths.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

    // 2. Discover and resolve ALL `tsconfig.json` and `jsconfig.json` files (preferring
    // `tsconfig.json` over `jsconfig.json` when both live in the same directory).
    let mut dir_configs: HashMap<String, PathBuf> = HashMap::new();
    for (abs, rel) in cfg_files {
        let fname = rel.rsplit('/').next().unwrap_or(rel);
        if fname != "tsconfig.json" && fname != "jsconfig.json" {
            continue;
        }
        let dir_rel = parent_dir(rel).to_string();
        if fname == "tsconfig.json" || !dir_configs.contains_key(&dir_rel) {
            dir_configs.insert(dir_rel, abs.clone());
        }
    }

    for (dir_rel, cfg_abs) in dir_configs {
        let mut visited = HashSet::new();
        let Some((base_url_info, raw_paths)) =
            parse_tsconfig_chain(repo_root, &cfg_abs, &pkg_dir_by_name, &mut visited)
        else {
            continue;
        };

        let resolved_base_url = base_url_info.as_ref().map(|(bu, bu_dir)| {
            let joined = if bu_dir.is_empty() {
                normalize_rel_path(bu)
            } else {
                normalize_rel_path(&format!("{}/{}", bu_dir, bu))
            };
            joined
        });

        let mut dir_cfg = DirTsConfig {
            base_url: resolved_base_url.clone().filter(|b| !b.is_empty()),
            paths: Vec::new(),
        };

        for (prefix, (raw_targets, defining_dir)) in raw_paths {
            let mut resolved_targets: Vec<String> = Vec::new();
            let mut push_t = |t: String| {
                if !resolved_targets.contains(&t) {
                    resolved_targets.push(t);
                }
            };
            for rt in &raw_targets {
                // In TS, `paths` targets resolve relative to `baseUrl` if set, or relative to
                // the directory of the `tsconfig.json` that defines `paths` (TS 4.1+).
                if let Some(ref bu) = resolved_base_url {
                    let from_bu = join_ts_target_prefix(bu, rt);
                    push_t(from_bu);
                }
                let from_def = join_ts_target_prefix(&defining_dir, rt);
                push_t(from_def);
                // Also support relative to the leaf config's directory when `paths` was inherited
                // from a shared base config (e.g. `tsconfig.base.json` with `"@/*": ["./src/*"]`).
                if dir_rel != defining_dir {
                    let from_leaf = join_ts_target_prefix(&dir_rel, rt);
                    push_t(from_leaf);
                }
            }
            if !resolved_targets.is_empty() {
                dir_cfg.paths.push((prefix, resolved_targets));
            }
        }
        // Longest prefix first so `@nestjs/common/` matches before `@nestjs/common`
        dir_cfg.paths.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        if dir_cfg.base_url.is_some() || !dir_cfg.paths.is_empty() {
            cfg.by_dir.insert(dir_rel, dir_cfg);
        }
    }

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

// Keep the package root in the key because monorepos often repeat target names.
pub(crate) fn swift_target(path: &str) -> (&str, bool, &str) {
    for (dir, test) in [("Sources/", false), ("Tests/", true)] {
        // The last whole `Sources/` / `Tests/` path segment: a test target's own name ends in
        // `Tests` (`Tests/SBOMModelTests/SPMFixtures/A.swift` is in target `SBOMModelTests`).
        let at = path
            .match_indices(dir)
            .map(|(i, _)| i)
            .filter(|&i| i == 0 || path.as_bytes()[i - 1] == b'/')
            .last();
        if let Some(i) = at {
            let (root, rest) = (&path[..i], &path[i + dir.len()..]);
            if let Some((target, _)) = rest.split_once('/') {
                return (root, test, target);
            }
        }
    }
    (parent_dir(path), false, "")
}

/// Whether a type name that nothing in the repo has is a library's type. `from_receiver`: the name
/// is the receiver's own text (`Files.copy(..)`), not a declared type.
fn names_library_type(language: Language, name: &str, from_receiver: bool) -> bool {
    // A type parameter: `T`, `K2`, `TModel`.
    let mut chars = name.chars();
    let parameter = (name.len() <= 2 && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
        || (chars.next() == Some('T')
            && chars.next().is_some_and(|c| c.is_ascii_uppercase())
            && chars.next().is_some_and(|c| c.is_ascii_lowercase()));
    if parameter {
        return false;
    }
    match language {
        // Template parameters, macros and `using` names are not indexed.
        Language::C | Language::Cpp => false,
        // An exported field or a call result (`resp.Body`): packages are lower case.
        Language::Go => !from_receiver,
        // A constant (`LOGGER`, `MIME_TYPES`). Some libraries of the other languages have types in
        // capitals (`JSON`).
        Language::Kotlin | Language::Java | Language::Rust | Language::Swift | Language::CSharp => {
            !from_receiver || name.bytes().any(|b| b.is_ascii_lowercase())
        }
        _ => !from_receiver || !name.contains('_') || name.bytes().any(|b| b.is_ascii_lowercase()),
    }
}

/// The package part of a Java source path: the directories below the last source-root segment
/// (`java`, `src`, `test`, `tests`, `main`), so `src/test/java/p/A.java` and
/// `src/main/java/p/B.java` share `p`. Without such a segment, the parent directory.
pub(crate) fn java_package_dir(rel_path: &str) -> &str {
    let dir = parent_dir(rel_path);
    let mut start = 0usize;
    let mut pos = 0usize;
    for seg in dir.split('/') {
        let next = pos + seg.len() + 1;
        if matches!(seg, "java" | "src" | "test" | "tests" | "main") {
            start = next.min(dir.len());
        }
        pos = next;
    }
    &dir[start..]
}

/// The class a type name with an outer class means in a Java file (`ImmutableList.Builder`): the one
/// the file declares or imports, else the one of its package. Of two copies of a source tree, the
/// copy in the file's own.
fn java_nested_class<'a>(
    outer: &str,
    inner: &str,
    file: &FileRecord,
    imports: Option<&HashSet<i64>>,
    syms_by_name: &SymsByName<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Option<&'a ResolverSymbol> {
    let nested = format!("{outer}::{inner}");
    let path_of = |s: &ResolverSymbol| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str());
    let mut found: Vec<&ResolverSymbol> = syms_by_name
        .get(inner)
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            java_class_kind(s.kind)
                && s.qualified_name().strip_suffix(nested.as_str()).is_some_and(|q| q.is_empty() || q.ends_with("::"))
                && path_of(s).ends_with(".java")
        })
        .collect();
    let package = java_package_dir(&file.path);
    for near in [
        &(|s: &ResolverSymbol| s.file_id == file.id) as &dyn Fn(&ResolverSymbol) -> bool,
        &|s| imports.is_some_and(|i| i.contains(&s.file_id)),
        &|s| java_package_dir(path_of(s)) == package,
    ] {
        if found.iter().any(|s| near(s)) {
            found.retain(|s| near(s));
            break;
        }
    }
    let paths: Vec<&str> = found.iter().map(|s| path_of(s)).collect();
    prefer_caller_tree(&mut found, &file.path, &paths);
    if let [only] = found.as_slice() { Some(*only) } else { None }
}

/// Java: the nested class a supertype name means when the usual lookups find none. A simple name is
/// a member type of an enclosing class or of one of that class's supertypes, innermost enclosing
/// class first, nearest supertype first.
#[allow(clippy::too_many_arguments)]
fn java_nested_supertype<'a>(
    file_id: i64,
    sym_qname: &str,
    short_sup: &str,
    java_cands: &[&'a ResolverSymbol],
    java_supers_by_class: &HashMap<(i64, &str), Vec<&str>>,
    syms_by_name: &SymsByName<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Vec<&'a ResolverSymbol> {
    let pkg_of = |fid: i64| file_by_id.get(&fid).map_or("", |f| java_package_dir(&f.path));
    let caller_pkg = pkg_of(file_id);
    let pick = |hits: Vec<&'a ResolverSymbol>| -> Vec<&'a ResolverSymbol> {
        if hits.len() <= 1 {
            return hits;
        }
        let same_pkg: Vec<&'a ResolverSymbol> =
            hits.iter().copied().filter(|c| pkg_of(c.file_id) == caller_pkg).collect();
        if same_pkg.len() == 1 {
            same_pkg
        } else {
            Vec::new()
        }
    };
    // The class symbol a supertype name of class `(fid, q)` refers to, when it is unambiguous.
    let class_of = |fid: i64, name: &str| -> Option<&'a ResolverSymbol> {
        let short = name.split('<').next().unwrap_or(name).trim();
        let short = short.rsplit('.').next().unwrap_or(short);
        let cands: Vec<&'a ResolverSymbol> = syms_by_name
            .get(short)
            .into_iter()
            .flatten()
            .copied()
            .filter(|c| {
                java_class_kind(c.kind)
                    && file_by_id.get(&c.file_id).is_some_and(|f| f.language == Language::Java)
            })
            .collect();
        let same_file: Vec<&'a ResolverSymbol> = cands.iter().copied().filter(|c| c.file_id == fid).collect();
        if same_file.len() == 1 {
            return Some(same_file[0]);
        }
        let top: Vec<&'a ResolverSymbol> = cands.iter().copied().filter(|c| c.qualified_name() == c.name()).collect();
        if top.len() == 1 {
            return Some(top[0]);
        }
        let fpkg = pkg_of(fid);
        let same_pkg: Vec<&'a ResolverSymbol> = top.iter().copied().filter(|c| pkg_of(c.file_id) == fpkg).collect();
        (same_pkg.len() == 1).then(|| same_pkg[0])
    };
    let mut scope = sym_qname;
    while let Some((enc, _)) = scope.rsplit_once_cc() {
        let mut frontier: Vec<(i64, String)> = vec![(file_id, enc.to_string())];
        let mut seen: HashSet<(i64, String)> = HashSet::default();
        seen.extend(frontier.iter().cloned());
        for _ in 0..6 {
            let mut next: Vec<(i64, String)> = Vec::new();
            for (fid, q) in &frontier {
                for sup in java_supers_by_class.get(&(*fid, q.as_str())).into_iter().flatten() {
                    let Some(sc) = class_of(*fid, sup) else {
                        continue;
                    };
                    let want = format!("{}::{}", sc.qualified_name(), short_sup);
                    let hits: Vec<&'a ResolverSymbol> = java_cands
                        .iter()
                        .copied()
                        .filter(|c| c.file_id == sc.file_id && c.qualified_name() == want)
                        .collect();
                    if !hits.is_empty() {
                        return pick(hits);
                    }
                    let key = (sc.file_id, sc.qualified_name().to_string());
                    if seen.insert(key.clone()) {
                        next.push(key);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        scope = enc;
    }
    Vec::new()
}

fn java_class_kind(k: SymbolKind) -> bool {
    matches!(
        k,
        SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Enum
    )
}

/// Among candidates that are copies of one file in several source trees (`guava/src/x/A.java`,
/// `android/guava/src/x/A.java`), keep the copy that shares the most leading directories with
/// the caller. When the caller is equally close to each (`guava-tests/..`), a Java class is the
/// main tree's, the one with the shortest path; in other languages both stay.
fn prefer_caller_tree<T>(cands: &mut Vec<T>, caller_path: &str, paths: &[&str]) {
    if cands.len() < 2 || paths.len() != cands.len() {
        return;
    }
    // `a` ends with `/{b}`, tested without building the string (this runs for every pair).
    let under = |a: &str, b: &str| {
        a.len() > b.len() && a.ends_with(b) && a.as_bytes()[a.len() - b.len() - 1] == b'/'
    };
    // Java: the file name, directory and package of each path.
    let java: Vec<Option<(&str, &str, &str)>> = paths
        .iter()
        .map(|p| {
            p.ends_with(".java").then(|| {
                let (dir, base) = p.rsplit_once('/').unwrap_or(("", p));
                (base, dir, java_package_dir(p))
            })
        })
        .collect();
    let copies = |i: usize, j: usize| match (java[i], java[j]) {
        (Some((base, dir, pkg)), Some((base2, dir2, pkg2))) => {
            // `guava-gwt/src-super/x/super/x/A.java` has no source root: its directory only ends
            // with the package.
            let in_pkg = |dir: &str, pkg: &str| !pkg.is_empty() && (dir == pkg || under(dir, pkg));
            base == base2 && paths[i] != paths[j] && (in_pkg(dir, pkg2) || in_pkg(dir2, pkg))
        }
        _ => under(paths[i], paths[j]) || under(paths[j], paths[i]),
    };
    let depth: Vec<usize> = paths
        .iter()
        .map(|p| crate::graph::shared_dir_prefix_depth(caller_path, p))
        .collect();
    let better = |j: usize, i: usize| {
        depth[j] > depth[i] || (depth[j] == depth[i] && java[i].is_some() && paths[j].len() < paths[i].len())
    };
    let keep: Vec<bool> =
        (0..paths.len()).map(|i| !(0..paths.len()).any(|j| better(j, i) && copies(i, j))).collect();
    let mut k = keep.iter();
    cands.retain(|_| *k.next().unwrap_or(&true));
}

/// The platform family of a Kotlin multiplatform source set named in `path` (`ktor-io/jvm/src`,
/// `okio/src/nativeMain/kotlin`): 1 JVM, 2 JS/Wasm, 3 native; 0 for common, mixed or unknown sets.
fn kotlin_platform_family(path: &str) -> u8 {
    let segs: Vec<&str> = path.split('/').collect();
    for (i, seg) in segs.iter().enumerate() {
        // `<set>/src`, `<set>/test` (ktor layout) or `src/<set>Main` (Gradle default).
        let set = if matches!(segs.get(i + 1), Some(&"src") | Some(&"test")) && i + 1 < segs.len() - 1 {
            *seg
        } else if i > 0 && segs[i - 1] == "src" {
            seg.strip_suffix("Main").or_else(|| seg.strip_suffix("Test")).unwrap_or("")
        } else {
            continue;
        };
        let fam = match set {
            "jvm" | "android" | "desktop" | "jvmAndAndroid" => 1,
            "js" | "wasmJs" | "wasmWasi" | "wasm" | "web" | "jsAndWasmShared" => 2,
            "posix" | "nix" | "linux" | "darwin" | "windows" | "mingw" | "native" | "ios" | "macos"
            | "tvos" | "watchos" | "apple" | "linuxX64" | "linuxArm64" | "macosX64" | "macosArm64"
            | "mingwX64" => 3,
            _ => 0,
        };
        // A module directory before `src` (`okio/src/jvmMain`) names no set: keep looking.
        if fam != 0 || set.starts_with("common") {
            return fam;
        }
    }
    0
}

/// A Kotlin file at `caller` can see a declaration at `decl`: their source sets are not of two
/// different platform families.
fn kotlin_platforms_compatible(caller: &str, decl: &str) -> bool {
    let (a, b) = (kotlin_platform_family(caller), kotlin_platform_family(decl));
    // `nonJvmMain` / `nonWasmMain`: every platform but the named one, so a JVM caller never sees
    // a `nonJvm` declaration (nor a `nonJvm` caller a JVM one).
    fn source_set(p: &str) -> Option<&str> {
        let mut prev = "";
        for seg in p.split('/') {
            if prev == "src" {
                if let Some(set) = seg.strip_suffix("Main").or_else(|| seg.strip_suffix("Test")) {
                    return Some(set);
                }
            }
            prev = seg;
        }
        None
    }
    let excludes = |non_set: Option<&str>, other: &str, other_family: u8| -> bool {
        let Some(excluded) = non_set.and_then(|s| s.strip_prefix("non")) else {
            return false;
        };
        let other_set = source_set(other).unwrap_or("");
        match excluded {
            "Jvm" => other_family == 1,
            "Native" => other_family == 3,
            "Js" => other_set == "js",
            "Wasm" => other_set.starts_with("wasm"),
            "Apple" => matches!(other_set, "apple" | "ios" | "macos" | "tvos" | "watchos" | "darwin")
                || other_set.starts_with("ios")
                || other_set.starts_with("macos"),
            _ => false,
        }
    };
    if excludes(source_set(decl), caller, a) || excludes(source_set(caller), decl, b) {
        return false;
    }
    a == 0 || b == 0 || a == b
}

fn parent_dir(rel_path: &str) -> &str {
    match rel_path.rfind('/') {
        Some(idx) => &rel_path[..idx],
        None => "",
    }
}

/// A private Rust item in `def` is visible to its own module and that module's children: files
/// under the folder of `mod.rs` / `lib.rs` / `main.rs`, or under `walk/` for `walk.rs`. A sibling
/// file (`incremental.rs` next to `walk.rs`) cannot call it.
fn rust_private_visible(def: &str, user: &str) -> bool {
    let file = def.rsplit('/').next().unwrap_or(def);
    let dir = if matches!(file, "mod.rs" | "lib.rs" | "main.rs") {
        parent_dir(def)
    } else {
        def.strip_suffix(".rs").unwrap_or(def)
    };
    dir.is_empty() || user.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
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

fn try_match_file(candidate_base: &str, path_to_id: &HashMap<&str, i64>) -> Option<i64> {
    let norm = normalize_rel_path(candidate_base);
    if norm.is_empty() {
        return None;
    }
    if let Some(&id) = path_to_id.get(norm.as_str()) {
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
        ".kt",
        ".swift",
    ];
    let mut buf = String::with_capacity(stripped.len() + 12);
    buf.push_str(stripped);
    let base_len = buf.len();
    for ext in EXTS {
        buf.truncate(base_len);
        buf.push_str(ext);
        if let Some(&id) = path_to_id.get(buf.as_str()) {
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
        buf.truncate(base_len);
        buf.push_str(idx);
        if let Some(&id) = path_to_id.get(buf.as_str()) {
            return Some(id);
        }
    }
    None
}

/// Cargo workspace crate map + compiler-enforced transitive crate reachability graph.
/// Built directly from workspace `Cargo.toml` files (`[dependencies]` / `[dev-dependencies]`)
/// so heuristic cross-crate resolution can NEVER emit impossible edges (e.g. leaf `model` -> `calendar`).
struct RustWorkspaceGraph {
    /// crate name (`my-crate`, `my_crate`, and dir name) -> repo-relative `src` dir (`"crates/core/src"`)
    crates: HashMap<String, String>,
    /// known crate root prefixes (`"crates/core"`, `""` for root crate), sorted longest-first
    crate_prefixes: Vec<String>,
    /// crate root prefix -> transitively reachable crate root prefixes for production code
    prod_reachable: HashMap<String, HashSet<String>>,
    /// crate root prefix -> transitively reachable crate root prefixes for test code
    test_reachable: HashMap<String, HashSet<String>>,
}

impl RustWorkspaceGraph {
    fn crate_prefix_of<'a>(&'a self, path: &str) -> Option<&'a str> {
        for pref in &self.crate_prefixes {
            if pref.is_empty() {
                if path.starts_with("src/")
                    || path.starts_with("tests/")
                    || path.starts_with("benches/")
                    || path.starts_with("examples/")
                {
                    return Some("");
                }
            } else if path.starts_with(pref.as_str())
                && path.as_bytes().get(pref.len()) == Some(&b'/')
            {
                return Some(pref.as_str());
            }
        }
        None
    }

    /// Whether an `impl` in `impl_path` can be in scope for code in `caller_path` as a trait
    /// implemented in the caller's crate: the same package, and the same target (each file or
    /// directory under `tests/`, `benches/` or `examples/` is its own crate) or the package's
    /// library, which those targets depend on.
    fn same_target_or_lib(&self, impl_path: &str, caller_path: &str) -> bool {
        let unit = |path: &str| -> Option<(String, Option<String>)> {
            let pref = self.crate_prefix_of(path)?;
            let rest = if pref.is_empty() { path } else { &path[pref.len() + 1..] };
            let mut segs = rest.splitn(3, '/');
            let first = segs.next().unwrap_or("");
            let sub = matches!(first, "tests" | "benches" | "examples")
                .then(|| segs.next().map(|second| format!("{first}/{second}")))
                .flatten();
            Some((pref.to_string(), sub))
        };
        match (unit(impl_path), unit(caller_path)) {
            (Some((ip, isub)), Some((cp, csub))) => ip == cp && (isub.is_none() || isub == csub),
            _ => false,
        }
    }

    /// True if `src_path` is legally allowed by `Cargo.toml` to depend on `dst_path`.
    /// When `src_path` is inside a known workspace crate `A`:
    /// - Same crate (`A == B`) is always reachable.
    /// - Another workspace crate `B` is reachable ONLY if `B` is in `A`'s transitive dependency graph.
    /// - A non-crate path (e.g. `spikes/probe.rs`) is NEVER reachable from a workspace crate.
    fn can_reach(&self, src_path: &str, dst_path: &str, src_is_test: bool) -> bool {
        if self.crate_prefixes.len() <= 1 {
            return true;
        }
        let Some(src_pref) = self.crate_prefix_of(src_path) else {
            return true;
        };
        let Some(dst_pref) = self.crate_prefix_of(dst_path) else {
            return false;
        };
        if src_pref == dst_pref {
            return true;
        }
        let table = if src_is_test {
            &self.test_reachable
        } else {
            &self.prod_reachable
        };
        table
            .get(src_pref)
            .map(|set| set.contains(dst_pref))
            .unwrap_or(false)
    }
}

/// Discover Rust crate names -> repo-relative `src` directories AND crate-to-crate dependency
/// reachability from root `Cargo.toml` and workspace subdirectories (`crates/*`, `packages/*`,
/// `libs/*`, `apps/*`, `modules/*`, and top-level dirs).
fn load_rust_workspace_graph(repo_root: &Path) -> RustWorkspaceGraph {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut name_to_prefix: HashMap<String, String> = HashMap::new();
    let mut raw_prod_deps: HashMap<String, Vec<String>> = HashMap::new();
    let mut raw_dev_deps: HashMap<String, Vec<String>> = HashMap::new();
    let mut crate_prefixes: Vec<String> = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CargoSec {
        Other,
        Package,
        Deps,
        DevDeps,
    }

    let parse_cargo_toml = |cargo_path: &Path| -> Option<(Option<String>, Vec<String>, Vec<String>)> {
        let raw = fs::read_to_string(cargo_path).ok()?;
        let mut pkg_name: Option<String> = None;
        let mut deps: Vec<String> = Vec::new();
        let mut dev_deps: Vec<String> = Vec::new();
        let mut sec = CargoSec::Other;

        let extract_quoted_pkg = |rhs: &str| -> Option<String> {
            let idx = rhs.find("package")?;
            let after = rhs[idx + "package".len()..].trim_start();
            let after_eq = after.strip_prefix('=')?.trim_start();
            let quote = after_eq.chars().next()?;
            if quote != '"' && quote != '\'' {
                return None;
            }
            let rest = &after_eq[1..];
            let end = rest.find(quote)?;
            let name = rest[..end].trim();
            (!name.is_empty()).then(|| name.to_string())
        };

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
                let header = trimmed
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .trim();
                if header == "package" {
                    sec = CargoSec::Package;
                } else if header == "dependencies"
                    || (header.starts_with("target.") && header.ends_with(".dependencies"))
                {
                    sec = CargoSec::Deps;
                } else if header == "dev-dependencies"
                    || (header.starts_with("target.") && header.ends_with(".dev-dependencies"))
                {
                    sec = CargoSec::DevDeps;
                } else if let Some(dep_name) = header
                    .strip_prefix("dependencies.")
                    .or_else(|| {
                        header
                            .find(".dependencies.")
                            .map(|i| &header[i + ".dependencies.".len()..])
                    })
                {
                    let dn = dep_name.split('.').next().unwrap_or("").trim().trim_matches('"');
                    if !dn.is_empty() {
                        deps.push(dn.to_string());
                    }
                    sec = CargoSec::Other;
                } else if let Some(dep_name) = header
                    .strip_prefix("dev-dependencies.")
                    .or_else(|| {
                        header
                            .find(".dev-dependencies.")
                            .map(|i| &header[i + ".dev-dependencies.".len()..])
                    })
                {
                    let dn = dep_name.split('.').next().unwrap_or("").trim().trim_matches('"');
                    if !dn.is_empty() {
                        dev_deps.push(dn.to_string());
                    }
                    sec = CargoSec::Other;
                } else {
                    sec = CargoSec::Other;
                }
                continue;
            }
            match sec {
                CargoSec::Package => {
                    if pkg_name.is_none() {
                        if let Some(rest) = trimmed.strip_prefix("name") {
                            let rest = rest.trim();
                            if let Some(val) = rest.strip_prefix('=') {
                                let name = val
                                    .split('#')
                                    .next()
                                    .unwrap_or(val)
                                    .trim()
                                    .trim_matches('"')
                                    .trim_matches('\'')
                                    .trim();
                                if !name.is_empty() {
                                    pkg_name = Some(name.to_string());
                                }
                            }
                        }
                    }
                }
                CargoSec::Deps | CargoSec::DevDeps => {
                    if let Some((lhs, rhs)) = trimmed.split_once('=') {
                        // Support both standard (`foo = { workspace = true }`) AND dotted TOML keys
                        // (`foo.workspace = true`, `foo.path = "../foo"`).
                        let key = lhs
                            .split('.')
                            .next()
                            .unwrap_or(lhs)
                            .trim()
                            .trim_matches('"')
                            .trim_matches('\'');
                        if !key.is_empty()
                            && key
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                        {
                            let target_vec = if sec == CargoSec::Deps {
                                &mut deps
                            } else {
                                &mut dev_deps
                            };
                            target_vec.push(key.to_string());
                            if let Some(real_pkg) = extract_quoted_pkg(rhs) {
                                target_vec.push(real_pkg);
                            }
                        }
                    }
                }
                CargoSec::Other => {}
            }
        }
        Some((pkg_name, deps, dev_deps))
    };

    let mut register = |crate_dir: &Path, crate_prefix: String, rel_src: String| {
        let cargo_toml = crate_dir.join("Cargo.toml");
        if let Some((pkg_name, deps, dev_deps)) = parse_cargo_toml(&cargo_toml) {
            if let Some(name) = pkg_name {
                let ident = name.replace('-', "_");
                map.entry(ident.clone()).or_insert_with(|| rel_src.clone());
                map.entry(name.clone()).or_insert_with(|| rel_src.clone());
                name_to_prefix.entry(ident).or_insert_with(|| crate_prefix.clone());
                name_to_prefix.entry(name).or_insert_with(|| crate_prefix.clone());
            }
            if let Some(dir_name) = crate_dir.file_name().and_then(|s| s.to_str()) {
                let ident = dir_name.replace('-', "_");
                map.entry(ident.clone()).or_insert_with(|| rel_src.clone());
                name_to_prefix.entry(ident).or_insert_with(|| crate_prefix.clone());
                name_to_prefix
                    .entry(dir_name.to_string())
                    .or_insert_with(|| crate_prefix.clone());
            }
            if !crate_prefixes.contains(&crate_prefix) {
                crate_prefixes.push(crate_prefix.clone());
            }
            raw_prod_deps.entry(crate_prefix.clone()).or_default().extend(deps);
            raw_dev_deps.entry(crate_prefix).or_default().extend(dev_deps);
        }
    };

    if repo_root.join("Cargo.toml").is_file() && repo_root.join("src").is_dir() {
        register(repo_root, String::new(), "src".to_string());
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
                    let pref = format!("{}/{}", parent, fname);
                    let src = format!("{}/src", pref);
                    register(&p, pref, src);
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
                        let pref = fname.to_string();
                        let src = format!("{}/src", pref);
                        register(&p, pref, src);
                    }
                }
            }
        }
    }

    // Build direct workspace-crate adjacency & transitive closures (prod vs test)
    let mut direct_prod: HashMap<String, Vec<String>> = HashMap::new();
    let mut direct_test: HashMap<String, Vec<String>> = HashMap::new();
    for pref in &crate_prefixes {
        let mut p_adj = Vec::new();
        if let Some(deps) = raw_prod_deps.get(pref) {
            for d in deps {
                let norm = d.replace('-', "_");
                if let Some(dst_pref) = name_to_prefix.get(d).or_else(|| name_to_prefix.get(&norm)) {
                    if dst_pref != pref && !p_adj.contains(dst_pref) {
                        p_adj.push(dst_pref.clone());
                    }
                }
            }
        }
        let mut t_adj = p_adj.clone();
        if let Some(ddeps) = raw_dev_deps.get(pref) {
            for d in ddeps {
                let norm = d.replace('-', "_");
                if let Some(dst_pref) = name_to_prefix.get(d).or_else(|| name_to_prefix.get(&norm)) {
                    if dst_pref != pref && !t_adj.contains(dst_pref) {
                        t_adj.push(dst_pref.clone());
                    }
                }
            }
        }
        direct_prod.insert(pref.clone(), p_adj);
        direct_test.insert(pref.clone(), t_adj);
    }

    let compute_closure = |start: &str,
                           first_hop: &HashMap<String, Vec<String>>,
                           trans_hop: &HashMap<String, Vec<String>>|
     -> HashSet<String> {
        let mut vis = HashSet::new();
        vis.insert(start.to_string());
        let mut q = std::collections::VecDeque::new();
        if let Some(ns) = first_hop.get(start) {
            for n in ns {
                if vis.insert(n.clone()) {
                    q.push_back(n.clone());
                }
            }
        }
        while let Some(cur) = q.pop_front() {
            if let Some(ns) = trans_hop.get(&cur) {
                for n in ns {
                    if vis.insert(n.clone()) {
                        q.push_back(n.clone());
                    }
                }
            }
        }
        vis
    };

    let mut prod_reachable = HashMap::new();
    let mut test_reachable = HashMap::new();
    for pref in &crate_prefixes {
        prod_reachable.insert(pref.clone(), compute_closure(pref, &direct_prod, &direct_prod));
        test_reachable.insert(pref.clone(), compute_closure(pref, &direct_test, &direct_prod));
    }

    // Longest non-empty prefixes first, empty root prefix last
    crate_prefixes.sort_by(|a, b| b.len().cmp(&a.len()));

    RustWorkspaceGraph {
        crates: map,
        crate_prefixes,
        prod_reachable,
        test_reachable,
    }
}

/// Compute a fast deterministic BLAKE3 fingerprint of packaging/import configuration files
/// (`pyproject.toml`, `setup.cfg`, `tsconfig*.json`, `jsconfig.json`, `package.json`, `Cargo.toml`,
/// `go.mod`) across the repo (respecting `.gitignore` and skipping `node_modules`/build dirs).
/// When any of these files is added, edited, or removed, `index`/`sync`/auto-sync re-resolves edges
/// without requiring a manual `.ripgraph` wipe.
pub fn config_fingerprint(repo_root: &Path) -> String {
    invalidate_config_scan(repo_root);
    config_scan(repo_root).fingerprint.clone()
}

/// Discover Python package source roots from `pyproject.toml` and `setup.cfg` (root, 1-level non-test subdirs,
/// and standard monorepo folders `crates/*`, `packages/*`, `libs/*`, `apps/*`, `modules/*`, `python/*`)
/// plus baseline `"src"` and `"python"` roots.
/// Supports:
/// - maturin: `[tool.maturin] python-source = "python"`
/// - setuptools: `[tool.setuptools.packages.find] where = ["src", "python"]`
/// - setuptools: `[tool.setuptools] package-dir = {"" = "python"}` and `[tool.setuptools.package-dir]`
/// - setup.cfg: `[options] package_dir = = python` and `[options.packages.find] where = python`
/// - poetry: `[[tool.poetry.packages]] from = "src"`
/// - hatch: `[tool.hatch.build.targets.wheel] packages = ["src/pkg"]`
fn load_python_source_roots(repo_root: &Path, cfg_scan: &ConfigScan) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut push_root = |r: String| {
        let clean = r
            .replace('\\', "/")
            .trim()
            .trim_start_lit("./")
            .trim_matches('/')
            .to_string();
        if !clean.is_empty() && clean != "." && !roots.contains(&clean) {
            roots.push(clean);
        }
    };

    fn strip_toml_comment(line: &str) -> &str {
        let mut in_squote = false;
        let mut in_dquote = false;
        let bytes = line.as_bytes();
        for i in 0..bytes.len() {
            match bytes[i] {
                b'\'' if !in_dquote => in_squote = !in_squote,
                b'"' if !in_squote && (i == 0 || bytes[i - 1] != b'\\') => in_dquote = !in_dquote,
                b'#' if !in_squote && !in_dquote => return &line[..i],
                _ => {}
            }
        }
        line
    }

    let extract_quoted = |s: &str| -> Vec<String> {
        let mut out = Vec::new();
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '"' || chars[i] == '\'' {
                let q = chars[i];
                i += 1;
                let start = i;
                while i < chars.len() && chars[i] != q {
                    if q == '"' && chars[i] == '\\' && i + 1 < chars.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                out.push(chars[start..i].iter().collect());
                if i < chars.len() {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        out
    };

    let join_rel = |prefix: &str, sub: &str| -> String {
        let s = sub
            .replace('\\', "/")
            .trim()
            .trim_start_lit("./")
            .trim_matches('/')
            .to_string();
        if prefix.is_empty() {
            s
        } else if s.is_empty() || s == "." {
            prefix.to_string()
        } else {
            format!("{}/{}", prefix, s)
        }
    };

    let mut candidate_dirs: Vec<(std::path::PathBuf, String)> = Vec::new();
    let mut seen_cand_dirs: HashSet<String> = HashSet::new();
    let mut push_cand = |dir: std::path::PathBuf, rel: String| {
        if seen_cand_dirs.insert(rel.clone()) {
            candidate_dirs.push((dir, rel));
        }
    };
    push_cand(repo_root.to_path_buf(), String::new());

    // Discover ALL nested `pyproject.toml` and `setup.cfg` directories across the repo
    // (covers multi-service monorepos like `api/`, `services/*`, `sdks/*`, `_migration/*`, etc.).
    for (abs, rel) in &cfg_scan.files {
        let fname = rel.rsplit('/').next().unwrap_or(&rel);
        if fname != "pyproject.toml" && fname != "setup.cfg" {
            continue;
        }
        let rel_dir = parent_dir(&rel).to_string();
        let lower_dir = format!("/{}/", rel_dir.to_ascii_lowercase());
        if lower_dir.contains("/fixtures/")
            || lower_dir.contains("/__fixtures__/")
            || lower_dir.contains("/testdata/")
        {
            continue;
        }
        if let Some(p) = abs.parent() {
            push_cand(p.to_path_buf(), rel_dir);
        }
    }

    for (dir_path, rel_prefix) in candidate_dirs {
        let mut found_explicit = false;
        let mut has_py_cfg = false;

        let handle_pkg_dir_pair = |k: &str, v: &str, rel_prefix: &str| -> Option<String> {
            let clean_k = k.trim();
            let clean_v = v.replace('\\', "/").trim().trim_matches('/').to_string();
            if clean_k.is_empty() {
                Some(join_rel(rel_prefix, &clean_v))
            } else {
                let suffix = format!("/{}", clean_k);
                if let Some(parent_v) = clean_v.strip_suffix(&suffix) {
                    Some(join_rel(rel_prefix, parent_v))
                } else {
                    None
                }
            }
        };

        let pyproject = dir_path.join("pyproject.toml");
        if let Ok(raw) = fs::read_to_string(&pyproject) {
            has_py_cfg = true;
            let mut section = String::new();
            let mut in_where_array = false;
            let mut in_hatch_packages = false;

            for line in raw.lines() {
                let t = strip_toml_comment(line).trim();
                if t.is_empty() {
                    continue;
                }
                if t.starts_with('[') && !in_where_array && !in_hatch_packages {
                    section = t
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .trim()
                        .to_string();
                    continue;
                }

                if in_where_array {
                    for q in extract_quoted(t) {
                        push_root(join_rel(&rel_prefix, &q));
                        found_explicit = true;
                    }
                    if t.contains(']') {
                        in_where_array = false;
                    }
                    continue;
                }
                if in_hatch_packages {
                    for q in extract_quoted(t) {
                        let norm = q.replace('\\', "/").trim().trim_matches('/').to_string();
                        if let Some((parent_v, _)) = norm.rsplit_once('/') {
                            push_root(join_rel(&rel_prefix, parent_v));
                            found_explicit = true;
                        }
                    }
                    if t.contains(']') {
                        in_hatch_packages = false;
                    }
                    continue;
                }

                let Some((raw_k, raw_v)) = t.split_once('=') else {
                    continue;
                };
                let key = raw_k.trim().trim_matches('"').trim_matches('\'');
                let val = raw_v.trim();

                match section.as_str() {
                    "tool.maturin" => {
                        if matches!(key, "python-source" | "python_source") {
                            if let Some(q) = extract_quoted(val).into_iter().next() {
                                push_root(join_rel(&rel_prefix, &q));
                                found_explicit = true;
                            }
                        }
                    }
                    "tool.setuptools.packages.find" => {
                        if key == "where" {
                            for q in extract_quoted(val) {
                                push_root(join_rel(&rel_prefix, &q));
                                found_explicit = true;
                            }
                            if val.contains('[') && !val.contains(']') {
                                in_where_array = true;
                            }
                        }
                    }
                    "tool.setuptools.package-dir" | "tool.setuptools.package_dir" => {
                        if let Some(q) = extract_quoted(val).into_iter().next() {
                            if let Some(r) = handle_pkg_dir_pair(key, &q, &rel_prefix) {
                                push_root(r);
                                found_explicit = true;
                            }
                        }
                    }
                    "tool.setuptools" => {
                        if matches!(key, "package-dir" | "package_dir") {
                            let inner = val.trim_start_matches('{').trim_end_matches('}');
                            for pair in inner.split(',') {
                                if let Some((pk, pv)) = pair.split_once('=') {
                                    let pk_c = pk.trim().trim_matches('"').trim_matches('\'');
                                    if let Some(pv_c) = extract_quoted(pv).into_iter().next() {
                                        if let Some(r) = handle_pkg_dir_pair(pk_c, &pv_c, &rel_prefix) {
                                            push_root(r);
                                            found_explicit = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "tool.poetry.packages" => {
                        if key == "from" {
                            if let Some(q) = extract_quoted(val).into_iter().next() {
                                push_root(join_rel(&rel_prefix, &q));
                                found_explicit = true;
                            }
                        }
                    }
                    "tool.hatch.build.targets.wheel" => {
                        if key == "packages" {
                            for q in extract_quoted(val) {
                                let norm = q.replace('\\', "/").trim().trim_matches('/').to_string();
                                if let Some((parent_v, _)) = norm.rsplit_once('/') {
                                    push_root(join_rel(&rel_prefix, parent_v));
                                    found_explicit = true;
                                }
                            }
                            if val.contains('[') && !val.contains(']') {
                                in_hatch_packages = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // Also parse setuptools `setup.cfg` (`[options] package_dir = = python`, `[options.packages.find] where = python`)
        let setup_cfg = dir_path.join("setup.cfg");
        if let Ok(raw) = fs::read_to_string(&setup_cfg) {
            has_py_cfg = true;
            let mut section = String::new();
            let mut in_pkg_dir_block = false;
            for line in raw.lines() {
                let is_indented = line.starts_with(' ') || line.starts_with('\t');
                let t = strip_toml_comment(line).trim();
                if t.is_empty() {
                    continue;
                }
                if t.starts_with('[') && t.ends_with(']') {
                    section = t[1..t.len() - 1].trim().to_string();
                    in_pkg_dir_block = false;
                    continue;
                }
                if in_pkg_dir_block && is_indented {
                    if let Some((pk, pv)) = t.split_once('=') {
                        if let Some(r) = handle_pkg_dir_pair(pk.trim(), pv.trim(), &rel_prefix) {
                            push_root(r);
                            found_explicit = true;
                        }
                    }
                    continue;
                }
                in_pkg_dir_block = false;
                let Some((raw_k, raw_v)) = t.split_once('=') else {
                    continue;
                };
                let key = raw_k.trim();
                let val = raw_v.trim();
                match section.as_str() {
                    "options" if key == "package_dir" => {
                        if val.is_empty() {
                            in_pkg_dir_block = true;
                        } else if let Some((pk, pv)) = val.split_once('=') {
                            if let Some(r) = handle_pkg_dir_pair(pk.trim(), pv.trim(), &rel_prefix) {
                                push_root(r);
                                found_explicit = true;
                            }
                        }
                    }
                    "options.packages.find" if key == "where" => {
                        for part in val.split([',', ' ']).filter(|s| !s.is_empty()) {
                            push_root(join_rel(&rel_prefix, part));
                            found_explicit = true;
                        }
                    }
                    _ => {}
                }
            }
        }

        if has_py_cfg && !rel_prefix.is_empty() {
            if dir_path.join("src").is_dir() {
                push_root(format!("{}/src", rel_prefix));
            }
            if !found_explicit {
                push_root(rel_prefix);
            }
        }
    }

    push_root("src".to_string());
    push_root("python".to_string());
    roots
}

/// The package or namespace each Kotlin and PHP file declares.
type DeclaredPackages = HashMap<i64, Box<str>>;

/// Java and Kotlin: the package and the class of an import (`a.b` and `C` of `a.b.C.member`). The
/// class is the first capitalized name; without one, the last name (`okio` and `buffer`).
fn jvm_import_parts(raw: &str) -> (&str, &str) {
    let mut start = 0;
    let mut class = raw;
    for seg in raw.split('.') {
        class = seg;
        if seg.starts_with(|c: char| c.is_uppercase()) {
            break;
        }
        start += seg.len() + 1;
    }
    let start = start.min(raw.len() - class.len());
    (raw[..start].trim_end_matches('.'), class)
}

/// Whether the last folders of `dir` spell `package` (`src/main/java/a/b` and `a.b`).
fn dir_is_package(dir: &str, package: &str) -> bool {
    let same = |d: u8, p: u8| d == p || (d == b'/' && p == b'.');
    dir.len() >= package.len()
        && dir.bytes().rev().zip(package.bytes().rev()).all(|(d, p)| same(d, p))
        && (dir.len() == package.len()
            || package.is_empty()
            || dir.as_bytes()[dir.len() - package.len() - 1] == b'/')
}

/// Java and Kotlin: the file of the class an import names, be it `a.b.C`, a nested `a.b.C.D` or a
/// member `a.b.C.m`. That file is called after the class and belongs to the package the import
/// gives. A file of another package is another class, even when no other file has the name:
/// `java.nio.file.Path` is not the repo's `io/ktor/util/Path.kt`.
fn jvm_class_file(
    src_file: &FileRecord,
    raw: &str,
    stem_to_ids: &HashMap<&str, Vec<i64>>,
    file_by_id: &HashMap<i64, &FileRecord>,
    declared: &DeclaredPackages,
) -> Option<i64> {
    let (package, class) = jvm_import_parts(raw);
    let mut best: Option<(usize, i64)> = None;
    let mut found = 0usize;
    let mut tied = false;
    for &id in stem_to_ids.get(class)? {
        let Some(f) = file_by_id.get(&id).filter(|f| f.id != src_file.id) else {
            continue;
        };
        let named = match (f.language, declared.get(&id)) {
            (Language::Kotlin, Some(p)) => **p == *package,
            (Language::Java | Language::Kotlin, _) => dir_is_package(parent_dir(&f.path), package),
            _ => false,
        };
        if !named {
            continue;
        }
        found += 1;
        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &f.path);
        match best {
            Some((d, _)) if depth < d => {}
            Some((d, _)) if depth == d => tied = true,
            _ => {
                best = Some((depth, id));
                tied = false;
            }
        }
    }
    // Several source sets hold the class (guava's `android/` copy): the nearest one.
    best.filter(|&(depth, _)| found == 1 || (depth >= 1 && !tied)).map(|(_, id)| id)
}

/// Java and Kotlin: a name written like a class (`Path`, `T`), not like a method or a constant
/// (`sort`, `MAX_SIZE`).
fn jvm_class_like(name: &str) -> bool {
    name.starts_with(|c: char| c.is_uppercase()) && (name.len() == 1 || name.contains(|c: char| c.is_lowercase()))
}

/// Java and Kotlin: whether an import names a member of a class (`a.b.C.sort`, `a.b.C.MAX_SIZE`)
/// and not a class. It makes that one name visible: neither `C` nor its nested classes.
fn names_jvm_member(language: Language, raw: &str) -> bool {
    matches!(language, Language::Java | Language::Kotlin)
        && raw
            .rsplit_once('.')
            .is_some_and(|(path, last)| last != "*" && !jvm_class_like(last) && path.split('.').any(jvm_class_like))
}

fn resolve_module_to_file(
    src_file: &FileRecord,
    raw_module: &str,
    path_to_id: &HashMap<&str, i64>,
    stem_to_ids: &HashMap<&str, Vec<i64>>,
    file_by_id: &HashMap<i64, &FileRecord>,
    tsconfig: &TsConfigPaths,
    rust_crates: &HashMap<String, String>,
    py_roots: &[String],
    all_path_segments: &HashSet<&str>,
    php_classes: &HashMap<String, Option<i64>>,
    declared: &DeclaredPackages,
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
            // 1. Walk up ancestor directories to resolve against the nearest enclosing
            // `tsconfig.json` / `jsconfig.json` first (so `apps/web` and `_migration/web`
            // each resolve `@/*` against their own `./src/*` without colliding!).
            let mut cur_dir = src_dir;
            loop {
                if let Some(dir_cfg) = tsconfig.by_dir.get(cur_dir) {
                    for (prefix, targets) in &dir_cfg.paths {
                        if let Some(rest) = raw.strip_prefix(prefix) {
                            if !prefix.ends_with('/')
                                && !rest.is_empty()
                                && !rest.starts_with('/')
                            {
                                continue;
                            }
                            for target in targets {
                                let cand = format!("{}{}", target, rest);
                                if let Some(id) = try_match_file(&cand, path_to_id) {
                                    return Some(id);
                                }
                            }
                        }
                    }
                    if let Some(bu) = &dir_cfg.base_url {
                        let base = format!("{}/{}", bu, raw);
                        if let Some(id) = try_match_file(&base, path_to_id) {
                            return Some(id);
                        }
                    }
                }
                if cur_dir.is_empty() {
                    break;
                }
                cur_dir = parent_dir(cur_dir);
            }

            // 2. Check monorepo workspace packages, preferring targets sharing the longest
            // common directory prefix with `src_file.path` when duplicate packages exist.
            for (prefix, targets) in &tsconfig.workspace_paths {
                if let Some(rest) = raw.strip_prefix(prefix) {
                    if !prefix.ends_with('/') && !rest.is_empty() && !rest.starts_with('/') {
                        continue;
                    }
                    if targets.len() <= 1 {
                        for target in targets {
                            let cand = format!("{}{}", target, rest);
                            if let Some(id) = try_match_file(&cand, path_to_id) {
                                return Some(id);
                            }
                        }
                    } else {
                        let mut ranked: Vec<&String> = targets.iter().collect();
                        ranked.sort_by(|a, b| {
                            common_dir_prefix_len(&src_file.path, b)
                                .cmp(&common_dir_prefix_len(&src_file.path, a))
                                .then_with(|| a.starts_with('_').cmp(&b.starts_with('_')))
                                .then_with(|| {
                                    a.matches('/').count().cmp(&b.matches('/').count())
                                })
                        });
                        for target in ranked {
                            let cand = format!("{}{}", target, rest);
                            if let Some(id) = try_match_file(&cand, path_to_id) {
                                return Some(id);
                            }
                        }
                    }
                }
            }

            // 3. Try direct repo-relative path (e.g. "src/auth/service")
            try_match_file(raw, path_to_id)
        }
        Language::Rust => {
            // Examples: "crate::store::GraphStore", "crate::model", "super::parser", "self::sub", "mod_name"
            let cleaned = raw.trim_start_lit("::");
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

            let file_name = src_file.path.rsplit('/').next().unwrap_or(&src_file.path);
            let is_mod_root = matches!(file_name, "lib.rs" | "main.rs" | "mod.rs");
            let rust2018_submod_dir = if !is_mod_root {
                Some(file_stem_path(&src_file.path))
            } else {
                None
            };

            // An integration test, bench or example is its own crate: `crate::util` in
            // `tests/binary.rs` (root `tests/tests.rs` declaring `mod util;`) is `tests/util.rs`.
            let own_crate_dir = ["tests", "benches", "examples"].iter().find_map(|d| {
                if src_file.path.starts_with(&format!("{d}/")) {
                    Some(d.to_string())
                } else {
                    src_file.path.find(&format!("/{d}/")).map(|i| src_file.path[..i + 1 + d.len()].to_string())
                }
            })
            // `src/tests/..` is a module of the crate in `src`.
            .filter(|d| !d.split('/').any(|s| s == "src"));
            match segments[0] {
                "crate" => {
                    if let Some(id) = own_crate_dir
                        .as_deref()
                        .filter(|_| segments.len() > 1)
                        .and_then(|d| try_segments(d, &segments[1..]))
                    {
                        return Some(id);
                    }
                    if segments.len() > 1 {
                        return try_segments(&crate_src, &segments[1..])
                            .or_else(|| try_match_file(&format!("{}/lib", crate_src), path_to_id))
                            .or_else(|| try_match_file(&format!("{}/main", crate_src), path_to_id));
                    }
                    try_match_file(&format!("{}/lib", crate_src), path_to_id)
                        .or_else(|| try_match_file(&format!("{}/main", crate_src), path_to_id))
                }
                "self" => {
                    if segments.len() > 1 {
                        if let Some(ref sub_dir) = rust2018_submod_dir {
                            if let Some(id) = try_segments(sub_dir, &segments[1..]) {
                                return Some(id);
                            }
                        }
                        return try_segments(src_dir, &segments[1..]);
                    }
                    None
                }
                "super" => {
                    // In Rust, for a non-`mod.rs` submodule (`src/tabs/bar.rs`), the first `super`
                    // refers to the parent module (`src/tabs.rs` / `src/tabs/mod.rs`), whose children
                    // live in `src_dir` (`src/tabs/*`)! For `mod.rs`, the first `super` pops `parent_dir`.
                    let mut super_count = 0usize;
                    while super_count < segments.len() && segments[super_count] == "super" {
                        super_count += 1;
                    }
                    let pops = if is_mod_root {
                        super_count
                    } else {
                        super_count.saturating_sub(1)
                    };
                    let mut dir = src_dir.to_string();
                    for _ in 0..pops {
                        dir = parent_dir(&dir).to_string();
                    }
                    if super_count < segments.len() {
                        if let Some(id) = try_segments(&dir, &segments[super_count..]) {
                            return Some(id);
                        }
                        // Fallback: also try one level higher when non-mod.rs layout differs
                        if !is_mod_root {
                            let up = parent_dir(&dir);
                            if let Some(id) = try_segments(up, &segments[super_count..]) {
                                return Some(id);
                            }
                        }
                        return None;
                    }
                    // Bare `super` (`use super::Item;` where `raw_module == "super"`):
                    // resolve to parent module file (`src/tabs.rs` or `src/tabs/mod.rs` or `src/lib.rs`)
                    if !dir.is_empty() {
                        if let Some(id) = try_match_file(&dir, path_to_id)
                            .or_else(|| try_match_file(&format!("{}/mod", dir), path_to_id))
                            .or_else(|| try_match_file(&format!("{}/lib", dir), path_to_id))
                        {
                            return Some(id);
                        }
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
                    // Rust 2018 child submodule (`src/tabs.rs` declaring `mod state;` -> `src/tabs/state.rs`)
                    if let Some(ref sub_dir) = rust2018_submod_dir {
                        if let Some(id) = try_segments(sub_dir, &segments) {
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
            let first_seg = raw.split('.').next().unwrap_or(raw);
            if !all_path_segments.contains(first_seg) {
                return None;
            }
            let as_path = raw.replace('.', "/");
            let is_stdlib = is_python_stdlib_top_module(first_seg);

            // Helper: try nearest-first Python service roots (`py_roots` is pre-sorted by descending
            // length so matching ancestor roots are already visited longest/nearest first!).
            let try_py_path = |mod_path: &str| -> Option<i64> {
                // 1. Configured `py_roots` that are ancestors of `src_file.path` (nearest service root first!)
                for root in py_roots.iter().filter(|r| {
                    src_file.path.starts_with(r.as_str())
                        && src_file.path.as_bytes().get(r.len()) == Some(&b'/')
                }) {
                    if let Some(id) = try_match_file(&format!("{}/{}", root, mod_path), path_to_id)
                    {
                        return Some(id);
                    }
                }

                // 2. Walk enclosing ancestor directories of `src_file` (handles multi-service monorepos
                // without `pyproject.toml`, e.g. `services/rfi/rfi.selfcheck.py` doing `from app.severity import ...`
                // or `from severity import ...` on `sys.path[0]`). Guard single-segment stdlib names so
                // `import logging` / `import types` never hijack a local `logging.py` / `types.py`.
                let is_multi_seg = mod_path.contains('/');
                if !is_stdlib || is_multi_seg {
                    let mut cur = src_dir;
                    while !cur.is_empty() {
                        // For single-segment imports, allow `src_dir` (script dir) or `anc/src`,
                        // and allow ancestor dirs for multi-segment package imports (`app.severity`).
                        if is_multi_seg || cur == src_dir {
                            if let Some(id) =
                                try_match_file(&format!("{}/{}", cur, mod_path), path_to_id)
                            {
                                if id != src_file.id {
                                    return Some(id);
                                }
                            }
                        }
                        if let Some(id) =
                            try_match_file(&format!("{}/src/{}", cur, mod_path), path_to_id)
                        {
                            if id != src_file.id {
                                return Some(id);
                            }
                        }
                        cur = parent_dir(cur);
                    }
                }

                // 2b. A file under a `tests/` / `test/` directory importing the module under test by
                // its bare name (`svc/tests/test_main.py: import main` -> `svc/main.py`): pytest puts
                // the directory holding `tests/` on `sys.path` (`conftest.py` / `pythonpath`).
                if !is_multi_seg && !is_stdlib {
                    let mut cur = src_dir;
                    while !cur.is_empty() {
                        let (parent, last) = cur.rsplit_once('/').unwrap_or(("", cur));
                        if matches!(last, "tests" | "test") {
                            let cand = if parent.is_empty() {
                                mod_path.to_string()
                            } else {
                                format!("{}/{}", parent, mod_path)
                            };
                            if let Some(id) = try_match_file(&cand, path_to_id) {
                                if id != src_file.id {
                                    return Some(id);
                                }
                            }
                            break;
                        }
                        cur = parent;
                    }
                }

                // 3. Direct repo-relative path
                if let Some(id) = try_match_file(mod_path, path_to_id) {
                    return Some(id);
                }

                // 4. Remaining configured `py_roots` (cross-package monorepo imports, closest prefix first)
                let mut other_roots: Vec<&String> = py_roots.iter().collect();
                other_roots.sort_by(|a, b| {
                    common_dir_prefix_len(&src_file.path, b)
                        .cmp(&common_dir_prefix_len(&src_file.path, a))
                });
                for root in other_roots {
                    if let Some(id) = try_match_file(&format!("{}/{}", root, mod_path), path_to_id)
                    {
                        return Some(id);
                    }
                }
                None
            };

            if let Some(id) = try_py_path(&as_path) {
                return Some(id);
            }
            // Try dropping last segment (in case it's a symbol)
            if let Some(idx) = as_path.rfind('/') {
                let parent_mod = &as_path[..idx];
                if let Some(id) = try_py_path(parent_mod) {
                    return Some(id);
                }
            }
            None
        }
        Language::Java | Language::Kotlin => {
            if raw.starts_with("__kt_package__:") {
                return None;
            }
            jvm_class_file(src_file, raw, stem_to_ids, file_by_id, declared)
        }
        Language::Go | Language::CSharp => {
            if raw.starts_with("__cs_namespace__:") {
                return None;
            }
            let as_path = raw.replace('.', "/");
            if let Some(id) = try_match_file(&as_path, path_to_id) {
                return Some(id);
            }
            // Suffix match on last 1–2 segments against repo file stems
            let tail = as_path.rsplit('/').next().unwrap_or(&as_path);
            // C# `using A.B;` opens a namespace: a file that happens to be called `B.cs` is no
            // part of it. Only `using static A.B;` and `using X = A.B;` name a type.
            let names_type =
                src_file.language != Language::CSharp || raw.starts_with("static ") || raw.contains('=');
            if let Some(ids) = stem_to_ids.get(tail).filter(|_| names_type) {
                if ids.len() == 1 && ids[0] != src_file.id {
                    return Some(ids[0]);
                }
                if ids.len() > 1 && src_file.language == Language::CSharp {
                    let suffix = format!("/{as_path}");
                    let suffix_matches: Vec<(i64, &str)> = ids
                        .iter()
                        .copied()
                        .filter(|&id| id != src_file.id)
                        .filter_map(|id| {
                            let f = file_by_id.get(&id)?;
                            let stem_path = f.path.rsplit_once('.').map(|(p, _)| p).unwrap_or(&f.path);
                            if stem_path == as_path || stem_path.ends_with(&suffix) {
                                Some((id, f.path.as_str()))
                            } else {
                                None
                            }
                        })
                        .collect();
                    if suffix_matches.len() == 1 {
                        return Some(suffix_matches[0].0);
                    }
                    if suffix_matches.len() > 1 {
                        let mut best_d = 0usize;
                        let mut best_id: Option<i64> = None;
                        let mut tied = false;
                        for (id, p) in &suffix_matches {
                            let d = crate::graph::shared_dir_prefix_depth(&src_file.path, p);
                            if d > best_d {
                                best_d = d;
                                best_id = Some(*id);
                                tied = false;
                            } else if d == best_d && d > 0 {
                                tied = true;
                            }
                        }
                        if best_d >= 1 && !tied {
                            return best_id;
                        }
                    }
                }
            }
            None
        }
        Language::C | Language::Cpp => {
            let inc = raw
                .trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>'))
                .replace('\\', "/");
            let inc = inc.trim_start_lit("./");
            if inc.is_empty() {
                return None;
            }
            // 1. Relative to `src_dir` (normalizing `..` segments)
            let rel_joined = if src_dir.is_empty() {
                inc.to_string()
            } else {
                normalize_rel_path(&format!("{}/{}", src_dir, inc))
            };
            if let Some(&id) = path_to_id.get(rel_joined.as_str()) {
                if id != src_file.id {
                    return Some(id);
                }
            }
            // 2. Exact repo-relative path
            if let Some(&id) = path_to_id.get(inc) {
                if id != src_file.id {
                    return Some(id);
                }
            }
            // 3. Path-suffix match across repo files (e.g. `#include "fmt/core.h"` -> `include/fmt/core.h`)
            let fname = inc.rsplit('/').next().unwrap_or(inc);
            let stem = fname.rsplit_once('.').map(|(s, _)| s).unwrap_or(fname);
            let suffix = format!("/{}", inc);
            if let Some(ids) = stem_to_ids.get(stem) {
                let mut best: Option<(usize, usize, i64)> = None;
                for &id in ids {
                    if id == src_file.id {
                        continue;
                    }
                    let Some(df) = file_by_id.get(&id) else {
                        continue;
                    };
                    if !matches!(df.language, Language::C | Language::Cpp) {
                        continue;
                    }
                    if df.path == inc || df.path.ends_with(&suffix) {
                        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &df.path);
                        let key = (depth, usize::MAX - df.path.len(), id);
                        if best.map_or(true, |b| key.0 > b.0 || (key.0 == b.0 && key.1 > b.1)) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, _, id)) = best {
                    return Some(id);
                }
            }
            None
        }
        Language::Php => {
            if raw.starts_with("__php_ns__:") {
                return None;
            }
            let norm = raw.trim().trim_start_matches('\\').replace('\\', "/");
            if norm.is_empty() {
                return None;
            }
            // `use A\B\C`: the file `C.php` that declares `namespace A\B`, if exactly one does.
            if let Some(Some(id)) = php_classes.get(norm.as_str()) {
                if *id != src_file.id {
                    return Some(*id);
                }
            }
            // An include path (`require 'lib/x.php'`) or a file laid out like its namespace.
            // Only PHP paths: the other languages' extensions never name a PHP file.
            let exact = normalize_rel_path(&norm);
            if let Some(&id) = path_to_id.get(exact.as_str()) {
                return Some(id);
            }
            if let Some(&id) = path_to_id.get(format!("{exact}.php").as_str()) {
                return Some(id);
            }
            let tail = norm.rsplit('/').next().unwrap_or(&norm);
            let suffix = format!("/{norm}");
            if let Some(ids) = stem_to_ids.get(tail) {
                let mut best: Option<(usize, usize, i64)> = None;
                for &id in ids {
                    if id == src_file.id {
                        continue;
                    }
                    let Some(df) = file_by_id.get(&id) else {
                        continue;
                    };
                    if df.language != Language::Php {
                        continue;
                    }
                    let stem_path = df.path.rsplit_once('.').map(|(p, _)| p).unwrap_or(&df.path);
                    let suffix_match = stem_path == norm || stem_path.ends_with(&suffix);
                    // A file that declares another namespace holds another class: `use Exception;`
                    // is not `Illuminate\Foundation\Exceptions\Renderer\Exception`.
                    let namespace = norm.rsplit_once('/').map_or("", |(ns, _)| ns);
                    let same_namespace = declared.get(&id).is_none_or(|ns| **ns == *namespace);
                    if same_namespace && (suffix_match || ids.len() == 1) {
                        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &df.path);
                        let key = (usize::from(suffix_match), depth, id);
                        if best.map_or(true, |b| key.0 > b.0 || (key.0 == b.0 && key.1 > b.1)) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, _, id)) = best {
                    return Some(id);
                }
            }
            None
        }
        Language::Ruby => {
            let norm = raw.trim().trim_start_lit("./").replace('\\', "/");
            if norm.is_empty() {
                return None;
            }
            let rel = if src_dir.is_empty() {
                norm.clone()
            } else {
                normalize_rel_path(&format!("{}/{}", src_dir, norm))
            };
            if let Some(id) = try_match_file(&rel, path_to_id) {
                return Some(id);
            }
            if let Some(id) = try_match_file(&norm, path_to_id) {
                return Some(id);
            }
            let lib_path = format!("lib/{}", norm);
            if let Some(id) = try_match_file(&lib_path, path_to_id) {
                return Some(id);
            }
            let tail = norm.rsplit('/').next().unwrap_or(&norm);
            let tail_stem = tail.strip_suffix(".rb").unwrap_or(tail);
            let suffix = format!("/{}", norm.strip_suffix(".rb").unwrap_or(&norm));
            if let Some(ids) = stem_to_ids.get(tail_stem) {
                let mut best: Option<(usize, usize, i64)> = None;
                for &id in ids {
                    if id == src_file.id {
                        continue;
                    }
                    let Some(df) = file_by_id.get(&id) else {
                        continue;
                    };
                    if df.language != Language::Ruby {
                        continue;
                    }
                    let stem_path = df.path.rsplit_once('.').map(|(p, _)| p).unwrap_or(&df.path);
                    if stem_path == norm.strip_suffix(".rb").unwrap_or(&norm)
                        || stem_path.ends_with(&suffix)
                    {
                        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &df.path);
                        let key = (depth, usize::MAX - df.path.len(), id);
                        if best.map_or(true, |b| key.0 > b.0 || (key.0 == b.0 && key.1 > b.1)) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, _, id)) = best {
                    return Some(id);
                }
            }
            None
        }
        _ => None,
    }
}

type ChangePair = (String, String, f64);

pub(crate) enum History<'a> {
    Ready(&'a [ChangePair]),
    Pending(std::thread::ScopedJoinHandle<'a, Vec<ChangePair>>, &'a mut usize),
}

enum ResolveScope<'a> {
    Full {
        history: History<'a>,
    },
    Scoped {
        target_fids: &'a [i64],
        files_added_or_deleted: bool,
    },
}

/// Outline-only members that no resolver index uses: every lookup map skips non-callable
/// members, and the remaining full-table passes only read flagged symbols (properties,
/// setters, default exports, `actual`), generated `name=` writers, or exported names
/// (doc mentions). Dropping the rest keeps outline fields out of resolver memory.
#[inline]
fn resolver_ignores(s: &ResolverSymbol) -> bool {
    s.kind.is_non_callable_member() && !s.exported && s.flags == 0 && !s.name().ends_with('=')
}

/// What one file's calls resolved to.
struct ResolvedFile {
    file_id: i64,
    edges: Vec<ResolvedEdge>,
    results: Vec<u8>,
}

/// The links of the last call, when it has any, decide its result.
fn settle_call(results: &mut CallResults, links: &[ResolvedEdge]) {
    if links.is_empty() || results.last() == CallResult::Capped {
        return;
    }
    let guess = links.iter().any(|e| {
        crate::graph::is_name_only_detail(&e.detail)
            || e.detail == "imported_file_method_multi"
            || (e.detail == "kotlin_lambda_member" && e.weight < 0.75)
    });
    results.set(if guess { CallResult::Guessed } else { CallResult::Linked });
}

fn dedup_resolved_edges(edges: Vec<ResolvedEdge>) -> Vec<ResolvedEdge> {
    if edges.len() <= 1 {
        return edges;
    }
    let import_detail_prio = |d: &str| -> u8 {
        if d.starts_with("barrel_resolved:") {
            0
        } else if d.starts_with("type_checking:")
            || d.starts_with("type_only:")
            || d.starts_with("lazy_import:")
        {
            1
        } else if d.starts_with("reexport:") {
            3
        } else {
            2
        }
    };
    // Sort by key, best candidate first, then keep the first edge of each key. This picks
    // the same winner as a keyed max (higher weight, then import priority or `reexport:`,
    // then the smallest detail) without a hash map or a second edge buffer.
    let key = |e: &ResolvedEdge| {
        (e.src_file_id, e.dst_file_id, e.src_symbol_id, e.dst_symbol_id, e.kind.as_code(), e.line)
    };
    let mut out = edges;
    out.sort_unstable_by(|a, b| {
        key(a)
            .cmp(&key(b))
            .then_with(|| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| {
                if a.kind == EdgeKind::Imports {
                    import_detail_prio(&b.detail).cmp(&import_detail_prio(&a.detail))
                } else {
                    b.detail.starts_with("reexport:").cmp(&a.detail.starts_with("reexport:"))
                }
            })
            .then_with(|| a.detail.as_ref().cmp(b.detail.as_ref()))
    });
    out.dedup_by(|later, kept| key(later) == key(kept));
    if out.capacity() > out.len() + out.len() / 4 {
        out.shrink_to_fit();
    }
    out
}

pub fn build_cochange_edges(
    store: &GraphStore,
    cochange_pairs: &[(String, String, f64)],
) -> Result<Vec<ResolvedEdge>> {
    if cochange_pairs.is_empty() {
        return Ok(Vec::new());
    }
    let files = store.all_files()?;
    let path_to_id: HashMap<&str, i64> = files.iter().map(|f| (f.path.as_str(), f.id)).collect();
    let mut edges = Vec::with_capacity(cochange_pairs.len() * 2);
    for (p1, p2, weight) in cochange_pairs {
        if let (Some(&f1), Some(&f2)) = (path_to_id.get(p1.as_str()), path_to_id.get(p2.as_str())) {
            if f1 == f2 {
                continue;
            }
            edges.push(ResolvedEdge {
                src_file_id: f1,
                dst_file_id: f2,
                src_symbol_id: None,
                dst_symbol_id: None,
                kind: EdgeKind::CoChange,
                weight: *weight,
                line: None,
                detail: Cow::Borrowed("git_cochange"),
            });
            edges.push(ResolvedEdge {
                src_file_id: f2,
                dst_file_id: f1,
                src_symbol_id: None,
                dst_symbol_id: None,
                kind: EdgeKind::CoChange,
                weight: *weight,
                line: None,
                detail: Cow::Borrowed("git_cochange"),
            });
        }
    }
    Ok(dedup_resolved_edges(edges))
}

/// Full-repository streamed 3-layer edge resolution directly into SQLite (drops/recreates edge
/// indexes on large builds, streams Layer 2 in 2,000-file slices to bound peak RAM).
pub fn resolve_and_store_all_edges(
    repo_root: &Path,
    store: &mut GraphStore,
    cochange_pairs: &[(String, String, f64)],
    cfg: Option<Arc<ConfigScan>>,
    timer: &mut crate::StageTimer,
) -> Result<()> {
    resolve_with_history_opts(
        repo_root,
        store,
        History::Ready(cochange_pairs),
        cfg,
        false,
        timer,
    )
}

pub(crate) fn resolve_and_store_all_edges_bulk(
    repo_root: &Path,
    store: &mut GraphStore,
    cochange_pairs: &[(String, String, f64)],
    cfg: Option<Arc<ConfigScan>>,
    build_ingest_indexes: bool,
    timer: &mut crate::StageTimer,
) -> Result<()> {
    resolve_with_history_opts(
        repo_root,
        store,
        History::Ready(cochange_pairs),
        cfg,
        build_ingest_indexes,
        timer,
    )
}

pub(crate) fn resolve_with_history(
    repo_root: &Path,
    store: &mut GraphStore,
    history: History<'_>,
    cfg: Option<Arc<ConfigScan>>,
    timer: &mut crate::StageTimer,
) -> Result<()> {
    resolve_with_history_opts(repo_root, store, history, cfg, false, timer)
}

fn resolve_with_history_opts(
    repo_root: &Path,
    store: &mut GraphStore,
    history: History<'_>,
    cfg: Option<Arc<ConfigScan>>,
    build_ingest_indexes: bool,
    timer: &mut crate::StageTimer,
) -> Result<()> {
    let drop_indexes = store.file_count().unwrap_or(0) >= 200;
    let reader = if build_ingest_indexes {
        store.open_readonly_bulk()?
    } else {
        store.open_readonly()?
    };
    let cfg_scan = cfg.unwrap_or_else(|| config_scan(repo_root));
    // Take R-d bulk S2 blobs and heading docs before opening the inner resolution frame.
    let handed_blobs = store.take_bulk_resolver_blobs();
    let handed_heading_docs = store.take_bulk_heading_docs();
    let handed_blobs = (!handed_blobs.is_empty()).then_some(handed_blobs);
    let handed_heading_docs = handed_blobs.is_some().then_some(handed_heading_docs);
    // Run resolution in an inner call that returns the open bulk EdgeBatchWriter so ALL
    // resolver maps, symbol vectors, and import tables are dropped BEFORE `edge_indexes`
    // and `edge_commit` (avoiding heap free() spilling into `meta` and reducing peak RAM).
    let res = (|| -> Result<()> {
        let (writer, ckpt_handle) = resolve_and_store_edges_bulk_inner(
            repo_root,
            &reader,
            store,
            drop_indexes,
            build_ingest_indexes,
            handed_blobs,
            handed_heading_docs,
            history,
            &cfg_scan,
            timer,
        )?;
        let finish_res = GraphStore::finish_bulk_edge_writer(writer, drop_indexes, timer);
        if let Some(handle) = ckpt_handle {
            let _ = handle.join();
        }
        finish_res
    })();
    store.restore_after_bulk_edge_tx(drop_indexes);
    drop(reader);
    res?;
    persist_config_files_meta(store, &cfg_scan);
    Ok(())
}

enum WriterSource<'s, 'w> {
    Ready(&'w mut EdgeBatchWriter<'s>),
    Deferred {
        store: &'s mut GraphStore,
        drop_indexes: bool,
        slot: &'w mut Option<EdgeBatchWriter<'s>>,
    },
}

/// Fast incremental scoped edge resolution for Tier 2 `sync_files`: resolves and replaces
/// non-`co_change` edges ONLY for `target_fids`, leaving the rest of the graph untouched.
pub fn resolve_and_store_scoped_edges(
    repo_root: &Path,
    store: &mut GraphStore,
    target_fids: &[i64],
    files_added_or_deleted: bool,
    cfg: Option<Arc<ConfigScan>>,
    timer: &mut crate::StageTimer,
) -> Result<()> {
    if target_fids.is_empty() {
        return Ok(());
    }
    let reader = store.open_readonly()?;
    let used_persisted = cfg.is_some();
    let cfg_scan = cfg.unwrap_or_else(|| config_scan(repo_root));
    let res = store.with_scoped_edge_writer(target_fids, target_fids, timer, |writer, timer| {
        let mut ckpt = None;
        resolve_and_store_edges_impl(
            repo_root,
            &reader,
            WriterSource::Ready(writer),
            ResolveScope::Scoped {
                target_fids,
                files_added_or_deleted,
            },
            None,
            None,
            &cfg_scan,
            None,
            None,
            &mut ckpt,
            timer,
        )
    });
    drop(reader);
    res?;
    if !used_persisted {
        persist_config_files_meta(store, &cfg_scan);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn resolve_and_store_edges_bulk_inner<'s>(
    repo_root: &Path,
    reader: &GraphStore,
    store: &'s mut GraphStore,
    drop_indexes: bool,
    build_ingest_indexes: bool,
    handed_blobs: Option<Vec<(FileRecord, i64, Vec<u8>)>>,
    handed_heading_docs: Option<crate::model::FastMap<i64, String>>,
    history: History<'_>,
    cfg_scan: &ConfigScan,
    timer: &mut crate::StageTimer,
) -> Result<(
    EdgeBatchWriter<'s>,
    Option<std::thread::JoinHandle<Result<()>>>,
)> {
    // W7: reuse the ingest index builder already started at main tx commit (overlapping FTS flush),
    // or spawn it now if not already running.
    let db_path = store.db_path.clone();
    let idx_handle = store.take_pending_ingest_indexes().or_else(|| {
        build_ingest_indexes.then(|| {
            let p = db_path.clone();
            std::thread::spawn(move || GraphStore::create_ingest_indexes_on_path(&p))
        })
    });
    let ckpt_db_path = build_ingest_indexes.then_some(db_path);
    let mut ckpt_handle: Option<std::thread::JoinHandle<Result<()>>> = None;

    let mut writer_slot: Option<EdgeBatchWriter<'s>> = None;
    let res = resolve_and_store_edges_impl(
        repo_root,
        reader,
        WriterSource::Deferred {
            store,
            drop_indexes,
            slot: &mut writer_slot,
        },
        ResolveScope::Full { history },
        handed_blobs,
        handed_heading_docs,
        cfg_scan,
        idx_handle,
        ckpt_db_path,
        &mut ckpt_handle,
        timer,
    );
    match res {
        Ok(()) => Ok((
            writer_slot.expect("bulk edge writer initialized"),
            ckpt_handle,
        )),
        Err(e) => {
            drop(writer_slot);
            if let Some(h) = ckpt_handle {
                let _ = h.join();
            }
            Err(e)
        }
    }
}

fn persist_config_files_meta(store: &GraphStore, cfg_scan: &ConfigScan) {
    let rels: Vec<&str> = cfg_scan.files.iter().map(|(_, r)| r.as_str()).collect();
    if let Ok(json) = serde_json::to_string(&rels) {
        let _ = store.set_meta("config_files", &json);
    }
}

pub(crate) const MAX_ROUTE_FILES: usize = 12;

/// A copy of `s` in a new allocation; the original is freed.
///
/// Strings handed over from bulk ingest were allocated among the parse trees and FTS buffers
/// that the parse phase builds and frees. Kept until the end of resolution, each one pins the
/// heap page it shares with that freed churn, and on Dify those pages held 13 MB of unusable
/// small free blocks through every resolver layer. A copy made after parsing frees them.
fn fresh_copy(s: String) -> String {
    s.as_str().to_owned()
}

pub(crate) fn mention_tokens<'a>(name: &'a str, doc: &'a str) -> impl Iterator<Item = &'a str> {
    [name, doc].into_iter()
        .flat_map(|s| s.split(|c: char| !c.is_alphanumeric() && c != '_'))
        .filter(|s| s.len() >= 6)
}

/// The Swift library type `ty` is `owner` or conforms to the standard library protocol `owner`
/// (a fixed table of standard library facts; other library types match only themselves).
fn swift_stdlib_conforms(ty: &str, owner: &str) -> bool {
    if ty == owner {
        return true;
    }
    const SEQ: &[&str] = &["Sequence", "Collection"];
    const ARRAY: &[&str] = &[
        "Sequence",
        "Collection",
        "BidirectionalCollection",
        "RandomAccessCollection",
        "MutableCollection",
        "RangeReplaceableCollection",
    ];
    const STRING: &[&str] = &[
        "Sequence",
        "Collection",
        "BidirectionalCollection",
        "RangeReplaceableCollection",
        "StringProtocol",
    ];
    let protocols: &[&str] = match ty {
        "Array" | "ContiguousArray" | "ArraySlice" => ARRAY,
        "String" | "Substring" => STRING,
        "Set" => &["Sequence", "Collection", "SetAlgebra"],
        "Dictionary" => SEQ,
        _ => &[],
    };
    protocols.contains(&owner)
}

#[allow(clippy::too_many_arguments)]
/// Keeps the Swift candidates whose parameter labels fit the call's arguments (`call`, see
/// `ParsedCall::labels`); candidates without a known signature stay. Among overloads of one
/// owner, the most specific fit wins (`swift_args::fit_cost`), and under `await` the async
/// overload wins over a sync one (outside it, the sync one). Overloads that still tie are
/// marked `overload_ambiguous`, a name-level guess. Same-named types in two modules are not
/// overloads of each other (`module` maps a file to its Swift module).
fn swift_pick_overloads<M: PartialEq>(
    cands: &mut Vec<(&ResolverSymbol, f64, &'static str)>,
    call: &str,
    sigs: &crate::swift_args::SwiftSigs,
    module: &HashMap<i64, M>,
) {
    use crate::swift_args::{awaited, fit_cost, S_ASYNC, S_DISFAVORED};
    let want_async = awaited(call);
    // (candidate, (disfavored, cost, sync/async mismatch)), `None` without signature.
    let mut scored: Vec<((&ResolverSymbol, f64, &'static str), Option<(bool, u32, bool)>)> =
        Vec::with_capacity(cands.len());
    for c in cands.drain(..) {
        match sigs.get(&c.0.id) {
            None => scored.push((c, None)),
            Some(sig) => {
                if let Some(cost) = fit_cost(sig, call) {
                    let mismatch = (sig.bits & S_ASYNC != 0) != want_async;
                    let disfavored = sig.bits & S_DISFAVORED != 0;
                    scored.push((c, Some((disfavored, cost, mismatch))));
                }
            }
        }
    }
    for i in 0..scored.len() {
        let Some(score) = scored[i].1 else {
            cands.push(scored[i].0);
            continue;
        };
        let me = scored[i].0 .0;
        let twins = scored.iter().filter(|(o, os)| {
            os.is_some()
                && o.0.qualified_name() == me.qualified_name()
                && module.get(&o.0.file_id) == module.get(&me.file_id)
        });
        let best = twins.clone().filter_map(|(_, os)| *os).min().unwrap_or(score);
        if score != best {
            continue;
        }
        let tied = twins.filter(|(_, os)| *os == Some(best)).count();
        let mut c = scored[i].0;
        if tied > 1 {
            c.2 = "overload_ambiguous";
        }
        cands.push(c);
    }
}

fn resolve_and_store_edges_impl<'s, 'w>(
    repo_root: &Path,
    reader: &GraphStore,
    writer_src: WriterSource<'s, 'w>,
    scope: ResolveScope<'_>,
    handed_blobs: Option<Vec<(FileRecord, i64, Vec<u8>)>>,
    handed_heading_docs: Option<crate::model::FastMap<i64, String>>,
    cfg_scan: &ConfigScan,
    idx_handle: Option<std::thread::JoinHandle<Result<()>>>,
    ckpt_db_path: Option<PathBuf>,
    ckpt_handle: &mut Option<std::thread::JoinHandle<Result<()>>>,
    timer: &mut crate::StageTimer,
) -> Result<()> {
    let scoped_set: Option<HashSet<i64>> = match scope {
        ResolveScope::Full { .. } => None,
        ResolveScope::Scoped { target_fids, .. } => Some(target_fids.iter().copied().collect()),
    };
    let use_persisted_barrels = match scope {
        ResolveScope::Scoped {
            files_added_or_deleted: false,
            ..
        } => reader
            .get_meta("barrel_exports_ready")
            .ok()
            .flatten()
            .as_deref()
            == Some("1"),
        _ => false,
    };

    // S2 + R-d: prefer bulk-handed or SQLite S2 per-file blobs decoded in parallel in path order,
    // replacing 6 table scans, repo-wide signature parsing, and 6 parallel sorts. Fall back to the
    // legacy 6-table loader only when `resolver_inputs` is absent (e.g., tests dropping it).
    let s2_blobs = match handed_blobs {
        Some(b) => Some(b),
        None => reader.load_resolver_blobs()?,
    };
    // Swift parameter lists from the S2 blobs; the legacy loader reads stored signatures.
    let mut swift_sigs_s2: Option<Vec<(i64, crate::swift_args::SwiftSig)>> = None;
    let mut java_headers: HashMap<i64, String> = HashMap::default();
    let (
        files,
        symbols,
        headings,
        fn_returns,
        default_exports,
        member_bindings,
        module_bindings,
        raw_imports,
        raw_field_types,
        raw_supertypes,
        py_prop_sets,
    ) = if let Some(mut blobs) = s2_blobs {
        // Sort files by path once (tiny ~15k vec) so parallel S2 decode produces every per-file
        // section already in deterministic path-rank + declaration order. Decode in 2,048-file
        // chunks and release raw blobs as we go so raw + decoded + flattened buffers never stack.
        blobs.sort_unstable_by(|a, b| a.0.path.cmp(&b.0.path));
        let n_files = blobs.len();
        let mut files: Vec<FileRecord> = Vec::with_capacity(n_files);
        let mut symbols = Vec::with_capacity(n_files * 8);
        let mut headings = Vec::new();
        let mut fn_returns = Vec::new();
        let mut default_exports: HashMap<i64, String> = HashMap::new();
        let mut member_bindings: HashMap<i64, HashMap<String, HashMap<String, String>>> =
            HashMap::new();
        let mut module_bindings: HashMap<i64, HashMap<String, String>> = HashMap::new();
        let mut raw_imports = RawImports::default();
        let mut raw_field_types = Vec::new();
        let mut raw_supertypes = Vec::new();
        let mut py_prop_sets = Vec::new();
        let mut swift_sigs: Vec<(i64, crate::swift_args::SwiftSig)> = Vec::new();

        for chunk in blobs.chunks_mut(2048) {
            let decoded: Vec<crate::store::resblob::DecodedResolverFile> = chunk
                .par_iter()
                .map(|(f, first_sym_id, blob)| {
                    use crate::store::resblob::ImportRows;
                    let need_imps = matches!(f.language, Language::Kotlin | Language::C | Language::Cpp)
                        || !use_persisted_barrels
                        || scoped_set.as_ref().map_or(true, |s| s.contains(&f.id));
                    let rows = if need_imps {
                        ImportRows::All
                    } else if f.language == Language::Php {
                        ImportRows::PhpNamespace
                    } else {
                        ImportRows::None
                    };
                    crate::store::resblob::decode(f.id, *first_sym_id, blob, rows)
                })
                .collect::<Result<Vec<_>>>()?;
            raw_imports.reserve(
                decoded.iter().map(|d| d.imports.len()).sum(),
                decoded.iter().map(|d| d.imports.text_len()).sum(),
            );
            for ((file, _, blob), mut d) in chunk.iter_mut().zip(decoded.into_iter()) {
                *blob = Vec::new();
                // Copy the path out of the parse phase (see `fresh_copy`).
                file.path = fresh_copy(std::mem::take(&mut file.path));
                let fid = file.id;
                files.push(std::mem::replace(
                    file,
                    FileRecord {
                        id: 0,
                        path: String::new(),
                        language: Language::Unknown,
                        hash: String::new(),
                        mtime: 0,
                        line_count: 0,
                        is_test: false,
                        is_module: false,
                    },
                ));
                symbols.extend(std::mem::take(&mut d.symbols).into_iter().filter(|s| !resolver_ignores(s)));
                swift_sigs.extend(std::mem::take(&mut d.swift_sigs));
                java_headers.extend(std::mem::take(&mut d.java_headers));
                headings.append(&mut d.headings);
                fn_returns.append(&mut d.fn_returns);
                if let Some(def) = d.default_export {
                    default_exports.insert(fid, def);
                }
                if !d.module_bindings.is_empty() {
                    let entry = module_bindings.entry(fid).or_default();
                    for (k, v) in d.module_bindings {
                        entry.insert(k, v);
                    }
                }
                if !d.member_bindings.is_empty() {
                    let fentry = member_bindings.entry(fid).or_default();
                    for (scope, k, v) in d.member_bindings {
                        let key = scope.strip_prefix("@member:").unwrap_or(&scope).to_string();
                        fentry.entry(key).or_default().insert(k, v);
                    }
                }
                raw_imports.append(&mut d.imports);
                raw_field_types.append(&mut d.field_types);
                raw_supertypes.append(&mut d.supertypes);
                py_prop_sets.append(&mut d.py_prop_sets);
            }
        }
        drop(blobs);
        swift_sigs_s2 = Some(swift_sigs);
        // These live through resolution; drop the growth slack before the indexes point into them.
        symbols.shrink_to_fit();
        raw_imports.shrink_to_fit();
        headings.shrink_to_fit();
        fn_returns.shrink_to_fit();
        raw_field_types.shrink_to_fit();
        raw_supertypes.shrink_to_fit();
        py_prop_sets.shrink_to_fit();
        if !headings.is_empty() {
            let mut h_docs = match handed_heading_docs {
                Some(map) => map,
                None => {
                    let heading_ids: Vec<i64> = headings.iter().map(|h| h.1).collect();
                    reader.load_heading_docs_by_ids(&heading_ids)?
                }
            };
            for h in &mut headings {
                if let Some(doc) = h_docs.remove(&h.1) {
                    h.4 = fresh_copy(doc);
                }
            }
        }
        timer.mark("resolver_load", &[]);
        timer.mark("resolver_order", &[]);
        (
            files,
            symbols,
            headings,
            fn_returns,
            default_exports,
            member_bindings,
            module_bindings,
            raw_imports,
            raw_field_types,
            raw_supertypes,
            py_prop_sets,
        )
    } else {
        let files = reader.all_files()?;
        let (mut symbols, mut headings, mut fn_returns) = reader.load_resolver_symbols()?;
        let (raw_def, raw_mem, raw_mod) = reader.raw_crossfile_bindings()?;
        let mut default_exports: HashMap<i64, String> = HashMap::with_capacity(raw_def.len());
        default_exports.extend(raw_def);
        let mut member_bindings: HashMap<i64, HashMap<String, HashMap<String, String>>> =
            HashMap::new();
        for ((fid, scope), inner) in raw_mem {
            let key = scope.strip_prefix("@member:").unwrap_or(&scope).to_string();
            let dst = member_bindings.entry(fid).or_default().entry(key).or_default();
            dst.extend(inner);
        }
        let mut module_bindings: HashMap<i64, HashMap<String, String>> =
            HashMap::with_capacity(raw_mod.len());
        for (fid, inner) in raw_mod {
            let mut m = HashMap::with_capacity(inner.len());
            m.extend(inner);
            module_bindings.insert(fid, m);
        }
        let mut raw_imports = RawImports::from_rows(if use_persisted_barrels {
            if let Some(ref sset) = scoped_set {
                let ids: Vec<_> = files
                    .iter()
                    .filter(|f| matches!(f.language, Language::Kotlin | Language::C | Language::Cpp) || sset.contains(&f.id))
                    .map(|f| f.id)
                    .collect();
                let mut rows = reader.raw_imports_for_file_ids(&ids)?;
                // The PHP class map needs the namespace of every PHP file, not only the scoped ones.
                if files.iter().any(|f| f.language == Language::Php) {
                    let loaded: HashSet<i64> = ids.iter().copied().collect();
                    rows.extend(
                        reader
                            .raw_php_namespaces()?
                            .into_iter()
                            .filter(|r| !loaded.contains(&r.0)),
                    );
                }
                rows
            } else {
                reader.raw_imports()?
            }
        } else {
            reader.raw_imports()?
        });
        let mut raw_field_types = reader.raw_field_types()?;
        let mut raw_supertypes = reader.raw_supertypes()?;
        let py_prop_sets = reader.raw_py_plain_prop_set_calls()?;
        timer.mark("resolver_load", &[]);
        {
            let mut by_path: Vec<(&str, i64)> =
                files.iter().map(|f| (f.path.as_str(), f.id)).collect();
            by_path.sort_unstable();
            let mut rank: crate::graph::IdMap<u32> =
                crate::graph::IdMap::with_capacity_and_hasher(by_path.len(), Default::default());
            for (i, &(_, id)) in by_path.iter().enumerate() {
                rank.insert(id, i as u32);
            }
            let r = |fid: i64| rank.get(&fid).copied().unwrap_or(u32::MAX);
            symbols.par_sort_by_cached_key(|s| (r(s.file_id), s.id));
            headings.par_sort_by_cached_key(|h| (r(h.0), h.1));
            fn_returns.par_sort_by_cached_key(|x| r(x.file_id));
            raw_imports.sort_by_file_key(r);
            raw_field_types.par_sort_by_cached_key(|x| r(x.0));
            raw_supertypes.par_sort_by_cached_key(|x| r(x.0));
            // Populate SYM_FLAG_TEST_NESTED for legacy fallback so downstream checks are uniform.
            let fmap: HashMap<i64, &FileRecord> = files.iter().map(|f| (f.id, f)).collect();
            let mut by_file: HashMap<i64, Vec<usize>> = HashMap::new();
            for (idx, s) in symbols.iter().enumerate() {
                by_file.entry(s.file_id).or_default().push(idx);
            }
            for (fid, idxs) in by_file {
                if let Some(f) = fmap.get(&fid) {
                    let nested = crate::store::interface::nested_test_functions(
                        f.language,
                        f.is_test,
                        idxs.iter().map(|&i| {
                            let s = &symbols[i];
                            (s.id, s.kind, s.start_line, s.end_line, s.qualified_name())
                        }),
                    );
                    for i in idxs {
                        if nested.contains(&symbols[i].id) {
                            symbols[i].flags |= crate::store::SYM_FLAG_TEST_NESTED;
                        }
                    }
                }
            }
        }
        symbols.retain(|s| !resolver_ignores(s));
        symbols.shrink_to_fit();
        timer.mark("resolver_order", &[]);
        (
            files,
            symbols,
            headings,
            fn_returns,
            default_exports,
            member_bindings,
            module_bindings,
            raw_imports,
            raw_field_types,
            raw_supertypes,
            py_prop_sets,
        )
    };
    // Frozen into one sorted array and string buffer per map: they live through every layer.
    // Each file's maps freeze independently, so the files are spread over the thread pool.
    let (module_bindings, member_bindings): (
        HashMap<i64, StrMap>,
        HashMap<i64, HashMap<String, StrMap>>,
    ) = rayon::join(
        || module_bindings.into_par_iter().map(|(fid, m)| (fid, StrMap::from_map(m))).collect(),
        || {
            member_bindings
                .into_par_iter()
                .map(|(fid, fm)| {
                    (fid, fm.into_iter().map(|(k, m)| (k, StrMap::from_map(m))).collect())
                })
                .collect()
        },
    );

    let tsconfig = load_tsconfig_paths(repo_root, cfg_scan);
    let go_module_path = load_go_module_path(repo_root);
    let rust_ws = load_rust_workspace_graph(repo_root);
    let rust_crates = &rust_ws.crates;
    let mut py_roots = load_python_source_roots(repo_root, cfg_scan);
    {
        let mut seen_py_roots: HashSet<String> = py_roots.iter().cloned().collect();
        for f in &files {
            if f.language != Language::Python || f.is_test {
                continue;
            }
            let lower = format!("/{}/", f.path.to_ascii_lowercase());
            if lower.contains("/fixtures/")
                || lower.contains("/__fixtures__/")
                || lower.contains("/testdata/")
            {
                continue;
            }
            let mut search_from = 0usize;
            while let Some(rel_idx) = f.path[search_from..].find("/src/") {
                let end = search_from + rel_idx + "/src".len();
                let root = f.path[..end].to_string();
                if seen_py_roots.insert(root.clone()) {
                    py_roots.push(root);
                }
                search_from = end + 1;
            }
        }
    }
    py_roots.sort_by(|a, b| b.len().cmp(&a.len()));
    let common_ignored: HashSet<&str> = IGNORED_FALLBACK_CALLS.iter().copied().collect();
    let mut java_ignored = common_ignored.clone();
    java_ignored.extend(JAVA_FALLBACK_CALLS.iter().copied());
    timer.mark("resolver_configs", &[]);

    // R-c: build file maps and heavy symbol maps in parallel (one sequential pass per map
    // so first-wins / last-wins semantics remain identical to the single-threaded loop).
    let (
        (
            (file_by_id, path_to_id, stem_to_ids, go_pkg_files_by_dir, all_path_segments),
            (
                sym_by_id,
                syms_by_file,
                nested_by_file,
                escaping_by_file_name,
                nested_name_counts,
                known_class_names,
                has_any_test_nested,
            ),
        ),
        ((sym_by_file_qname, syms_by_file_name), (syms_by_name, syms_by_type_method)),
    ) = rayon::join(
        || {
            rayon::join(
                || {
                    let mut file_by_id: HashMap<i64, &FileRecord> =
                        HashMap::with_capacity(files.len());
                    let mut path_to_id: HashMap<&str, i64> = HashMap::with_capacity(files.len());
                    let mut stem_to_ids: HashMap<&str, Vec<i64>> = HashMap::new();
                    let mut go_pkg_files_by_dir: HashMap<&str, Vec<i64>> = HashMap::new();
                    let mut all_path_segments: HashSet<&str> =
                        HashSet::with_capacity(files.len() * 2);
                    for f in &files {
                        file_by_id.insert(f.id, f);
                        path_to_id.insert(f.path.as_str(), f.id);
                        for seg in f.path.split('/') {
                            if !seg.is_empty() {
                                all_path_segments.insert(seg);
                            }
                        }
                        let stem = Path::new(&f.path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("");
                        if !stem.is_empty() {
                            all_path_segments.insert(stem);
                            stem_to_ids.entry(stem).or_default().push(f.id);
                        }
                        if f.language == Language::Go && !f.is_test {
                            let dir = f
                                .path
                                .rsplit_once('/')
                                .map(|(d, _)| d)
                                .unwrap_or("");
                            go_pkg_files_by_dir.entry(dir).or_default().push(f.id);
                        }
                    }
                    (
                        file_by_id,
                        path_to_id,
                        stem_to_ids,
                        go_pkg_files_by_dir,
                        all_path_segments,
                    )
                },
                || {
                    let sym_by_id = SymById::build(symbols.iter());
                    let syms_by_file = SymsByFile::build(symbols.iter());
                    let nested_by_file = SymsByFile::build(
                        symbols.iter().filter(|s| !s.is_type_checking() && s.is_nested_local()),
                    );
                    let escaping_by_file_name = SymsByFileName::build(symbols.iter().filter(|s| {
                        !s.is_type_checking() && s.is_nested_local() && s.is_escaping_nested()
                    }));
                    let mut nested_name_counts: HashMap<&str, usize> = HashMap::new();
                    let mut known_class_names: HashSet<&str> = HashSet::new();
                    let mut has_any_test_nested = false;
                    for s in &symbols {
                        if matches!(
                            s.kind,
                            SymbolKind::Class
                                | SymbolKind::Struct
                                | SymbolKind::Interface
                                | SymbolKind::Trait
                                | SymbolKind::Enum
                        ) || (s.kind == SymbolKind::Module
                            && s.name()
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_ascii_uppercase()))
                        {
                            known_class_names.insert(s.name());
                        }
                        if s.is_test_nested() {
                            has_any_test_nested = true;
                        }
                        if s.is_type_checking() {
                            continue;
                        }
                        if s.is_nested_local() {
                            *nested_name_counts.entry(s.name()).or_insert(0) += 1;
                        }
                    }
                    (
                        sym_by_id,
                        syms_by_file,
                        nested_by_file,
                        escaping_by_file_name,
                        nested_name_counts,
                        known_class_names,
                        has_any_test_nested,
                    )
                },
            )
        },
        || {
            rayon::join(
                || {
                    rayon::join(
                        || {
                            let mut sym_by_file_qname = SymByFileQname::with_capacity(symbols.len());
                            for s in &symbols {
                                if s.is_type_checking() || s.kind.is_non_callable_member() {
                                    continue;
                                }
                                // A setter never replaces the property it shadows.
                                sym_by_file_qname
                                    .insert_unless(s, |prev| s.is_setter() && prev.is_property());
                            }
                            sym_by_file_qname.shrink_to_fit();
                            sym_by_file_qname
                        },
                        || {
                            SymsByFileName::build(symbols.iter().filter(|s| {
                                !(s.is_type_checking()
                                    || s.is_nested_local()
                                    || s.kind.is_non_callable_member())
                            }))
                        },
                    )
                },
                || {
                    rayon::join(
                        || {
                            SymsByName::build(symbols.iter().filter(|s| {
                                !(s.is_type_checking()
                                    || s.is_nested_local()
                                    || s.kind.is_non_callable_member())
                            }))
                        },
                        || {
                            SymsByTypeMethod::build(symbols.iter().filter(|s| {
                                !(s.is_type_checking()
                                    || s.is_nested_local()
                                    || (s.kind.is_non_callable_member()
                                        && !(s.kind == SymbolKind::Property && s.name().ends_with('='))))
                            }))
                        },
                    )
                },
            )
        },
    );

    // Index struct/class field types: `(owner_type, field_name) -> field_type` and `field_name -> Vec<(file_id, field_type)>`
    // Also split out synthetic C# extension method entries `@ext:<TargetType>` -> `(method_name, defining_class)`.
    let mut field_type_by_owner: HashMap<(&str, &str), &str> = HashMap::new();
    // Owner keys are short class names: nested classes in different files can share one key.
    let mut field_owner_conflicts: HashSet<(&str, &str)> = HashSet::new();
    let mut field_types_by_name: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    let mut csharp_ext_methods: HashMap<(&str, &str), Vec<(i64, &str)>> = HashMap::new();
    // The same entries by method name: `(file_id, defining_class)` of every C# extension method.
    let mut csharp_ext_by_name: HashMap<&str, Vec<(i64, &str, &str)>> = HashMap::new();
    // Kotlin functions whose last parameter is a lambda with a receiver: name -> receiver types.
    let mut kotlin_lambda_recv: HashMap<&str, Vec<&str>> = HashMap::new();
    // The same per declaring file, for the functions a call resolved to.
    let mut kotlin_lambda_recv_by_file: HashMap<(i64, &str), Vec<&str>> = HashMap::new();
    // Ruby `alias new old` names (pseudo-fields `@alias:<new>`), checked before a lookup.
    let mut ruby_alias_names: HashSet<&str> = HashSet::new();
    for (fid, owner, fname, fty) in &raw_field_types {
        if let Some(new) = fname.strip_prefix("@alias:") {
            ruby_alias_names.insert(new);
        }
        if owner == "@klr:" {
            let v = kotlin_lambda_recv.entry(fname.as_str()).or_default();
            if !v.contains(&fty.as_str()) {
                v.push(fty.as_str());
            }
            let v = kotlin_lambda_recv_by_file.entry((*fid, fname.as_str())).or_default();
            if !v.contains(&fty.as_str()) {
                v.push(fty.as_str());
            }
            continue;
        }
        if let Some(target_ty) = owner.strip_prefix("@ext:") {
            csharp_ext_methods
                .entry((target_ty, fname.as_str()))
                .or_default()
                .push((*fid, fty.as_str()));
            csharp_ext_by_name.entry(fname.as_str()).or_default().push((*fid, fty.as_str(), target_ty));
            continue;
        }
        let key = (owner.as_str(), fname.as_str());
        // An enum entry is known only through its enum: elsewhere `Default.run()` is more likely
        // an object of that name.
        if fty == "@entry" {
            field_type_by_owner.entry(key).or_insert(owner.as_str());
            continue;
        }
        let should_insert = match field_type_by_owner.get(&key) {
            Some(prev) => {
                if *prev != fty.as_str() {
                    field_owner_conflicts.insert(key);
                }
                let prev_is_cls = known_class_names.contains(*prev);
                let new_is_cls = known_class_names.contains(fty.as_str());
                !prev_is_cls || new_is_cls
            }
            None => true,
        };
        if should_insert {
            field_type_by_owner.insert(key, fty.as_str());
        }
        field_types_by_name
            .entry(fname.as_str())
            .or_default()
            .push((*fid, fty.as_str()));
    }

    let test_nested_by_file_name = |fid: i64, name: &str| -> Vec<&ResolverSymbol> {
        if !has_any_test_nested {
            return Vec::new();
        }
        syms_by_file_name
            .get(&(fid, name))
            .map(|list| {
                list.iter()
                    .copied()
                    .filter(|s| s.is_test_nested())
                    .collect()
            })
            .unwrap_or_default()
    };
    // ES-module visibility gate for the name-guessing tiers (1c `imported_file`, Priority-5 global):
    // a TS/TSX/JS caller cannot reach a non-exported, non-escaping top-level function / constant /
    // class of ANOTHER file that is an ES module. Script files, `.d.ts`, CommonJS, ambient
    // (`declare`) symbols and other languages are never gated.
    let invisible_to_ts_caller = |src: &FileRecord, s: &ResolverSymbol| -> bool {
        matches!(
            src.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        ) && s.file_id != src.id
            && !s.exported
            && !s.is_export_default()
            && !s.is_nested_local()
            && !s.is_ambient()
            && matches!(
                s.kind,
                SymbolKind::Function | SymbolKind::Constant | SymbolKind::Class
            )
            && !s.qualified_name().contains("::")
            && !s.is_test_nested()
            && file_by_id.get(&s.file_id).is_some_and(|f| f.is_module)
    };
    // The bare-name global tiers (Priority-5, `global_type_ref`) also never reach a function nested
    // inside a test callback of another file: it is a local of that callback. (Tier 1c keeps them:
    // there they stand in for escaping closures returned from an imported fixture factory.)
    let hidden_from_global = |src: &FileRecord, s: &ResolverSymbol| -> bool {
        invisible_to_ts_caller(src, s)
            || (s.file_private && s.file_id != src.id)
            || (matches!(
                src.language,
                Language::TypeScript | Language::Tsx | Language::JavaScript
            ) && s.file_id != src.id
                && s.is_test_nested())
    };
    timer.mark("resolver_maps", &[]);

    // Join deferred ingest index build (W7, started at main tx commit before FTS flush)
    // before Layer 1 so its sorter/page cache is released before Layer 1 allocations.
    if let Some(handle) = idx_handle {
        match handle.join() {
            Ok(res) => res?,
            Err(_) => anyhow::bail!("ingest index builder thread panicked"),
        }
        timer.mark("ingest_indexes", &[]);
    }

    let writer: &mut EdgeBatchWriter<'s> = match writer_src {
        WriterSource::Ready(w) => w,
        WriterSource::Deferred {
            store,
            drop_indexes,
            slot,
        } => {
            let agg = crate::store::readagg::BulkAggAccumulator::new_from_resolver(&files, &symbols);
            *slot = Some(store.begin_bulk_edge_tx(drop_indexes, Some(agg))?);
            slot.as_mut().unwrap()
        }
    };

    // =========================================================================
    // LAYER 1: Parallel Imports & Transitive Barrel Re-Exports
    // =========================================================================
    // PHP class name -> file: `Illuminate/Support/Collection` -> the `Collection.php` declaring
    // `namespace Illuminate\Support` (in `Collections/`, so its path does not say so). `None`
    // when two files claim the same name.
    let mut php_classes: HashMap<String, Option<i64>> = HashMap::new();
    // Owned: the import rows are freed before the call pass reads this.
    let mut declared: DeclaredPackages = HashMap::new();
    for (fid, module, _, _, _) in raw_imports.iter() {
        if let Some(package) = module.strip_prefix("__kt_package__:") {
            declared.entry(fid).or_insert_with(|| package.into());
            continue;
        }
        let Some(ns) = module.strip_prefix("__php_ns__:") else {
            continue;
        };
        let Some(f) = file_by_id.get(&fid).filter(|f| f.language == Language::Php) else {
            continue;
        };
        declared.entry(fid).or_insert_with(|| ns.into());
        let stem = Path::new(&f.path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem.is_empty() {
            continue;
        }
        php_classes
            .entry(format!("{ns}/{stem}"))
            .and_modify(|v| {
                if *v != Some(fid) {
                    *v = None;
                }
            })
            .or_insert(Some(fid));
    }

    // Pre-pass: memoize unique `(lang_bucket, scope_key, raw_module)` and Python submodule keys in
    // parallel so Pass 1a and Layer 1 main share O(1) lookups instead of re-resolving identical imports.
    fn lang_bucket_and_scope(src_file: &FileRecord) -> (u8, &str) {
        match src_file.language {
            Language::TypeScript | Language::Tsx | Language::JavaScript => {
                (0, parent_dir(&src_file.path))
            }
            Language::Python => (1, parent_dir(&src_file.path)),
            Language::Rust => (2, src_file.path.as_str()),
            Language::Go => (3, ""),
            Language::Java => (4, parent_dir(&src_file.path)),
            Language::CSharp => (5, parent_dir(&src_file.path)),
            _ => (6, parent_dir(&src_file.path)),
        }
    }
    let (mod_resolve_cache, py_sub_resolve_cache) = {
        let mut mod_keys: HashMap<(u8, &str, &str), &FileRecord> = HashMap::new();
        let mut py_sub_keys: HashMap<(&str, &str, &str), &FileRecord> = HashMap::new();
        for (file_id, raw_module_orig, imported_name, _, _) in raw_imports.iter() {
            let Some(&src_file) = file_by_id.get(&file_id) else {
                continue;
            };
            let raw_module = raw_module_orig
                .strip_prefix("@type_only:")
                .or_else(|| raw_module_orig.strip_prefix("@lazy:"))
                .unwrap_or(raw_module_orig);
            let (lb, sc) = lang_bucket_and_scope(src_file);
            mod_keys.entry((lb, sc, raw_module)).or_insert(src_file);
            if src_file.language == Language::Python {
                if let Some(iname) = imported_name {
                    if !iname.is_empty()
                        && iname != "*"
                        && !iname.starts_with("__reexport__")
                        && all_path_segments.contains(iname)
                    {
                        py_sub_keys
                            .entry((parent_dir(&src_file.path), raw_module, iname))
                            .or_insert(src_file);
                    }
                }
            }
        }
        let mod_vec: Vec<((u8, &str, &str), &FileRecord)> = mod_keys.into_iter().collect();
        // Resolve each key as a phantom importer (same path/language, id that matches no file) so the
        // memoized answer never depends on which file of the scope happened to be the representative:
        // `resolve_module_to_file` skips `src_file.id` itself (a shim `libs/orjson.py` doing
        // `import orjson` must not resolve to itself), and that self-exclusion must not leak to the
        // sibling importers. `resolve_mod_cached` re-resolves when the phantom answer IS the importer.
        let mod_cache: HashMap<(u8, &str, &str), Option<i64>> = mod_vec
            .par_iter()
            .map(|&(k, rep_file)| {
                let phantom = FileRecord {
                    id: i64::MIN,
                    ..rep_file.clone()
                };
                let src_file = &phantom;
                let res = resolve_module_to_file(
                    src_file,
                    k.2,
                    &path_to_id,
                    &stem_to_ids,
                    &file_by_id,
                    &tsconfig,
                    rust_crates,
                    &py_roots,
                    &all_path_segments,
                    &php_classes,
                    &declared,
                );
                (k, res)
            })
            .collect();
        let py_sub_vec: Vec<((&str, &str, &str), &FileRecord)> = py_sub_keys.into_iter().collect();
        let py_sub_cache: HashMap<(&str, &str, &str), Option<i64>> = py_sub_vec
            .par_iter()
            .map(|&(k, src_file)| {
                let res = resolve_py_submodule(
                    src_file,
                    k.1,
                    k.2,
                    &path_to_id,
                    &py_roots,
                    &all_path_segments,
                );
                (k, res)
            })
            .collect();
        (mod_cache, py_sub_cache)
    };
    type ModuleCache<'a> = HashMap<(u8, &'a str, &'a str), Option<i64>>;
    type PythonCache<'a> = HashMap<(&'a str, &'a str, &'a str), Option<i64>>;
    let resolve_mod_cached = |mod_resolve_cache: &ModuleCache, src_file: &FileRecord, raw_module: &str| -> Option<i64> {
        let (lb, sc) = lang_bucket_and_scope(src_file);
        if let Some(&res) = mod_resolve_cache.get(&(lb, sc, raw_module)) {
            if res != Some(src_file.id) {
                return res;
            }
        }
        resolve_module_to_file(
            src_file,
            raw_module,
            &path_to_id,
            &stem_to_ids,
            &file_by_id,
            &tsconfig,
            rust_crates,
            &py_roots,
            &all_path_segments,
            &php_classes,
            &declared,
        )
    };
    let resolve_py_sub_cached =
        |py_sub_resolve_cache: &PythonCache, src_file: &FileRecord, raw_module: &str, iname: &str| -> Option<i64> {
            if !all_path_segments.contains(iname) {
                return None;
            }
            if let Some(&res) =
                py_sub_resolve_cache.get(&(parent_dir(&src_file.path), raw_module, iname))
            {
                return res;
            }
            resolve_py_submodule(
                src_file,
                raw_module,
                iname,
                &path_to_id,
                &py_roots,
                &all_path_segments,
            )
        };

    // Pass 1a: Collect barrel re-export graph (scoped to `target_fids` when persisted barrels are valid!)
    let barrel_input: Vec<usize> = if use_persisted_barrels {
        let sset = scoped_set.as_ref().unwrap();
        raw_imports
            .iter()
            .enumerate()
            .filter_map(|(i, (fid, _, _, _, _))| if sset.contains(&fid) { Some(i) } else { None })
            .collect()
    } else {
        (0..raw_imports.len()).collect()
    };
    let barrel_chunks: Vec<(
        Vec<(i64, i64)>,
        Vec<((i64, String), (i64, String))>,
        Vec<((i64, String), i64)>,
    )> = barrel_input
        .par_chunks(1024)
        .map(|chunk| {
            let mut stars = Vec::new();
            let mut named = Vec::new();
            let mut rust_reexp = Vec::new();
            for &ridx in chunk {
                let (file_id, raw_module_orig, imported_name, alias, _line) = raw_imports.get(ridx);
                if raw_module_orig.starts_with("@lazy:") {
                    continue;
                }
                let raw_module = raw_module_orig
                    .strip_prefix("@type_only:")
                    .unwrap_or(raw_module_orig);
                let Some(iname) = imported_name.as_deref() else {
                    continue;
                };
                let Some(src_file) = file_by_id.get(&file_id) else {
                    continue;
                };
                if src_file.language == Language::Rust && iname == "__rust_mod__" {
                    if let Some(mod_fid) = resolve_mod_cached(&mod_resolve_cache, src_file, raw_module) {
                        if mod_fid != file_id {
                            let key = alias.as_deref().unwrap_or(raw_module);
                            rust_reexp.push(((file_id, key.to_string()), mod_fid));
                        }
                    }
                    continue;
                }
                let is_ts_reexport = iname.starts_with("__reexport__");
                let is_py_init = src_file.language == Language::Python
                    && (src_file.path == "__init__.py" || src_file.path.ends_with("/__init__.py"));
                let is_py_module_reexport = src_file.language == Language::Python
                    && !is_py_init
                    && iname != "*"
                    && !syms_by_file_name.contains_key(&(
                        file_id,
                        alias.as_deref().unwrap_or(iname),
                    ));
                if !is_ts_reexport && !is_py_init && !is_py_module_reexport {
                    continue;
                }
                if src_file.language == Language::Rust {
                    if let Some(orig) = iname.strip_prefix("__reexport__:") {
                        let joined = format!("{}::{}", raw_module.trim_end_lit("::"), orig);
                        if let Some(mod_fid) =
                            resolve_rust_exact_submodule(src_file, &joined, &path_to_id, &rust_crates)
                        {
                            if mod_fid != file_id {
                                let exported_as = alias.as_deref().unwrap_or(orig);
                                rust_reexp.push(((file_id, exported_as.to_string()), mod_fid));
                            }
                        }
                    }
                }
                let dst_file_id = if (is_py_init || is_py_module_reexport) && iname != "*" {
                    resolve_py_sub_cached(&py_sub_resolve_cache, src_file, raw_module, iname)
                        .or_else(|| resolve_mod_cached(&mod_resolve_cache, src_file, raw_module))
                } else {
                    resolve_mod_cached(&mod_resolve_cache, src_file, raw_module)
                };
                let Some(dst_file_id) = dst_file_id else {
                    continue;
                };
                if dst_file_id == file_id {
                    continue;
                }
                if iname == "__reexport__*" || (is_py_init && iname == "*") {
                    stars.push((file_id, dst_file_id));
                } else if let Some(orig) = iname.strip_prefix("__reexport__:") {
                    let exported_as = alias.as_deref().unwrap_or(orig);
                    named.push((
                        (file_id, exported_as.to_string()),
                        (dst_file_id, orig.to_string()),
                    ));
                } else if is_py_init || is_py_module_reexport {
                    let exported_as = alias.as_deref().unwrap_or(iname);
                    named.push((
                        (file_id, exported_as.to_string()),
                        (dst_file_id, iname.to_string()),
                    ));
                }
            }
            (stars, named, rust_reexp)
        })
        .collect();
    drop(barrel_input);

    let mut fresh_stars: Vec<(i64, i64)> = Vec::new();
    let mut fresh_named: Vec<((i64, String), (i64, String))> = Vec::new();
    let mut fresh_rust: Vec<((i64, String), i64)> = Vec::new();
    for (mut stars, mut named, mut rust_reexp) in barrel_chunks {
        fresh_stars.append(&mut stars);
        fresh_named.append(&mut named);
        fresh_rust.append(&mut rust_reexp);
    }

    let mut barrel_star: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut barrel_named: HashMap<i64, HashMap<String, (i64, String)>> = HashMap::new();
    let mut rust_mod_reexports: RustModReexports = HashMap::new();
    if use_persisted_barrels {
        let sset = scoped_set.as_ref().unwrap();
        let (p_stars, p_named, p_rust) = reader.load_barrel_exports()?;
        for (fid, dst_fid) in p_stars {
            if !sset.contains(&fid) {
                barrel_star.entry(fid).or_default().push(dst_fid);
            }
        }
        for ((fid, exp_as), dst) in p_named {
            if !sset.contains(&fid) {
                barrel_named.entry(fid).or_default().insert(exp_as, dst);
            }
        }
        for ((fid, exp_as), dst_fid) in p_rust {
            if !sset.contains(&fid) {
                rust_mod_reexports
                    .entry(fid)
                    .or_default()
                    .insert(exp_as, dst_fid);
            }
        }
        if let ResolveScope::Scoped { target_fids, .. } = scope {
            writer.replace_scoped_barrel_exports(
                target_fids,
                &fresh_stars,
                &fresh_named,
                &fresh_rust,
            )?;
        }
    } else {
        writer.replace_all_barrel_exports(&fresh_stars, &fresh_named, &fresh_rust)?;
    }
    for (fid, dst_fid) in fresh_stars {
        barrel_star.entry(fid).or_default().push(dst_fid);
    }
    for ((fid, exp_as), v) in fresh_named {
        barrel_named.entry(fid).or_default().insert(exp_as, v);
    }
    for ((fid, exp_as), v) in fresh_rust {
        rust_mod_reexports.entry(fid).or_default().insert(exp_as, v);
    }
    for (&fid, def_name) in &default_exports {
        barrel_named
            .entry(fid)
            .or_default()
            .entry("default".to_string())
            .or_insert((fid, def_name.clone()));
    }
    // Q5.1: CommonJS renamed exports (`exports.foo = bar`, `module.exports = { foo: bar }`)
    for (&fid, members) in &member_bindings {
        if let Some(cjs_map) = members.get("@cjs_exports") {
            let entry = barrel_named.entry(fid).or_default();
            for (exp_name, local_name) in cjs_map.iter() {
                entry
                    .entry(exp_name.to_string())
                    .or_insert((fid, local_name.to_string()));
            }
        }
    }
    for s in &symbols {
        if s.is_export_default() {
            barrel_named
                .entry(s.file_id)
                .or_default()
                .entry("default".to_string())
                .or_insert((s.file_id, s.name().to_string()));
        }
    }
    // Frozen into one sorted array and string buffer per file: it lives through every layer.
    let barrel_named: BarrelNamed = barrel_named
        .into_iter()
        .map(|(fid, m)| (fid, BarrelBinds::from_map(m)))
        .collect();
    timer.mark("layer1a", &[]);

    let mut imported_files: HashMap<i64, HashSet<i64>> = HashMap::new();
    let mut star_imported_files: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut import_bindings: HashMap<i64, ImportBinds> = HashMap::new();
    let mut go_pkg_import_bindings: HashMap<i64, HashMap<String, Vec<i64>>> = HashMap::new();
    let mut go_external_pkg_bindings: HashMap<i64, NameSet> = HashMap::new();
    let mut rust_external_bindings: HashMap<i64, NameSet> = HashMap::new();
    let mut py_external_bindings: HashMap<i64, NameSet> = HashMap::new();
    let mut ts_external_bindings: HashMap<i64, NameSet> = HashMap::new();
    // Names imported from a module that was not found although the repo has a folder or file of that
    // name (a package whose source root nothing declares): they may well be the repo's.
    let mut unsure_bindings: HashMap<i64, NameSet> = HashMap::new();

    // Every Go file implicitly sees all non-test sibling `.go` files in the same package directory
    {
        let mut go_test_edges: Vec<ResolvedEdge> = Vec::new();
        for f in &files {
            if f.language == Language::Go {
                let emit_here = scoped_set
                    .as_ref()
                    .map(|s| s.contains(&f.id))
                    .unwrap_or(true);
                let dir = f
                    .path
                    .rsplit_once('/')
                    .map(|(d, _)| d)
                    .unwrap_or("");
                if let Some(siblings) = go_pkg_files_by_dir.get(dir) {
                    for &sib_id in siblings {
                        if sib_id != f.id {
                            imported_files.entry(f.id).or_default().insert(sib_id);
                            if f.is_test && emit_here {
                                go_test_edges.push(ResolvedEdge {
                                    src_file_id: f.id,
                                    dst_file_id: sib_id,
                                    src_symbol_id: None,
                                    dst_symbol_id: None,
                                    kind: EdgeKind::TestOf,
                                    weight: 0.9,
                                    line: None,
                                    detail: Cow::Borrowed("go_same_pkg_test"),
                                });
                            }
                        }
                    }
                }
            }
        }
        if !go_test_edges.is_empty() {
            writer.write_edges(&dedup_resolved_edges(go_test_edges))?;
        }
    }

    // Group `raw_imports` by `file_id` and run Layer 1 resolution in parallel across files!
    let mut imports_by_file: HashMap<i64, Vec<usize>> = HashMap::new();
    for (idx, (fid, _, _, _, _)) in raw_imports.iter().enumerate() {
        let needed = match &scoped_set {
            None => true,
            // Even unchanged headers contribute to a scoped caller's include chain.
            Some(set) => set.contains(&fid) || file_by_id.get(&fid)
                .is_some_and(|f| matches!(f.language, Language::C | Language::Cpp)),
        };
        if needed {
            imports_by_file.entry(fid).or_default().push(idx);
        }
    }
    let mut imports_work: Vec<(i64, Vec<usize>)> = imports_by_file.into_iter().collect();
    imports_work.sort_unstable_by_key(|(fid, _)| *fid);
    let imports_work_len = imports_work.len() as u128;

    struct FileLayer1Out {
        fid: i64,
        edges: Vec<ResolvedEdge>,
        imp_files: HashSet<i64>,
        star_files: Vec<i64>,
        imp_binds: ImportBinds,
        go_pkg_binds: HashMap<String, Vec<i64>>,
        go_ext: NameSet,
        rust_ext: NameSet,
        py_ext: NameSet,
        ts_ext: NameSet,
        unsure: NameSet,
    }

    // Python: only what an import can start with, which is not a module inside a package.
    let packages: HashSet<&str> = files.iter().filter_map(|f| f.path.strip_suffix("/__init__.py")).collect();
    let mut folder_names: HashSet<&str> = HashSet::new();
    for f in &files {
        match f.language {
            Language::TypeScript | Language::Tsx | Language::JavaScript => folder_names.extend(parent_dir(&f.path).split('/')),
            Language::Python => {
                let mut path = f.path.strip_suffix(".py").unwrap_or(&f.path);
                while !path.is_empty() {
                    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                    if !packages.contains(dir) {
                        folder_names.insert(name);
                    }
                    path = dir;
                }
            }
            _ => {}
        }
    }
    let may_be_in_repo = |lang: Language, module: &str| -> bool {
        if module.starts_with(['.', '~', '#']) || module.starts_with("@/") {
            return true;
        }
        let package = if lang == Language::Python {
            module.split('.').next()
        } else if module.starts_with('@') {
            module.split('/').nth(1)
        } else {
            module.split('/').next()
        };
        package.is_some_and(|name| folder_names.contains(name))
    };

    let resolve_file_imports =
        |file_id: &i64, idxs: &[usize], raw_imports: &RawImports,
         mod_resolve_cache: &ModuleCache, py_sub_resolve_cache: &PythonCache,
         default_exports: &HashMap<i64, String>, barrel_cache: &mut BarrelCache| {
            let src_file = *file_by_id.get(file_id)?;
            let emit_edges = scoped_set
                .as_ref()
                .map(|s| s.contains(file_id))
                .unwrap_or(true);
            let mut f_edges: Vec<ResolvedEdge> = Vec::new();
            let mut f_imp_files: HashSet<i64> = HashSet::new();
            let mut f_star_files: Vec<i64> = Vec::new();
            let mut f_imp_binds: HashMap<String, (i64, Option<String>)> = HashMap::new();
            let mut f_more_binds: Vec<(String, i64)> = Vec::new();
            let mut f_go_pkg_binds: HashMap<String, Vec<i64>> = HashMap::new();
            let mut f_go_ext: HashSet<String> = HashSet::new();
            let mut f_rust_ext: HashSet<String> = HashSet::new();
            let mut f_py_ext: HashSet<String> = HashSet::new();
            let mut f_ts_ext: HashSet<String> = HashSet::new();
            let mut f_unsure: HashSet<String> = HashSet::new();

            for &idx in idxs {
                let (_, raw_module_orig, imported_name, alias, line) = raw_imports.get(idx);
                let (is_py_type_only, is_py_lazy, clean_raw_mod) =
                    if let Some(m) = raw_module_orig.strip_prefix("@type_only:") {
                        (true, false, m)
                    } else if let Some(m) = raw_module_orig.strip_prefix("@lazy:") {
                        (false, true, m)
                    } else {
                        (false, false, raw_module_orig)
                    };
                let raw_module = clean_raw_mod;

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
                            f_imp_files.insert(dst_fid);
                            if emit_edges {
                                f_edges.push(ResolvedEdge {
                                    src_file_id: *file_id,
                                    dst_file_id: dst_fid,
                                    src_symbol_id: None,
                                    dst_symbol_id: None,
                                    kind: EdgeKind::Imports,
                                    weight: 1.0,
                                    line: Some(line),
                                    detail: Cow::Owned(raw_module.to_string()),
                                });
                                if src_file.is_test {
                                    f_edges.push(ResolvedEdge {
                                        src_file_id: *file_id,
                                        dst_file_id: dst_fid,
                                        src_symbol_id: None,
                                        dst_symbol_id: None,
                                        kind: EdgeKind::TestOf,
                                        weight: 0.9,
                                        line: Some(line),
                                        detail: Cow::Borrowed("go_pkg_test_import"),
                                    });
                                }
                            }
                        }
                        if !is_dot_import && !pkg_key.is_empty() && !valid_fids.is_empty() {
                            f_go_pkg_binds.insert(pkg_key, valid_fids);
                        }
                    } else if !is_dot_import && !pkg_key.is_empty() && alias.as_deref() != Some("_") {
                        f_go_ext.insert(pkg_key);
                    }
                    continue;
                }

                let is_rust_mod_decl = imported_name.as_deref() == Some("__rust_mod__");
                let is_reexport = imported_name
                    .as_deref()
                    .map(|s| s.starts_with("__reexport__"))
                    .unwrap_or(false);

                let submod_fid = if src_file.language == Language::Python && !is_reexport {
                    imported_name
                        .as_deref()
                        .filter(|s| *s != "*")
                        .and_then(|iname| resolve_py_sub_cached(py_sub_resolve_cache, src_file, raw_module, iname))
                } else if src_file.language == Language::Rust && !is_reexport && !is_rust_mod_decl {
                    imported_name
                        .as_deref()
                        .filter(|s| {
                            *s != "*"
                                && s.chars()
                                    .next()
                                    .map(|c| c.is_ascii_lowercase() || c == '_')
                                    .unwrap_or(false)
                        })
                        .and_then(|iname| {
                            let joined = format!("{}::{}", raw_module.trim_end_lit("::"), iname);
                            resolve_rust_exact_submodule(src_file, &joined, &path_to_id, &rust_crates)
                                .or_else(|| {
                                    let parent_fid = resolve_mod_cached(mod_resolve_cache, src_file, raw_module)?;
                                    let mut visited = HashSet::new();
                                    let mut queue = std::collections::VecDeque::new();
                                    visited.insert(parent_fid);
                                    queue.push_back((parent_fid, iname, 0usize));
                                    while let Some((cur_fid, cur_name, depth)) = queue.pop_front() {
                                        if let Some(&target_fid) = rust_mod_reexports
                                            .get(&cur_fid)
                                            .and_then(|m| m.get(cur_name))
                                        {
                                            return Some(target_fid);
                                        }
                                        if depth >= 4 {
                                            continue;
                                        }
                                        if let Some((next_fid, orig_name)) = barrel_named
                                            .get(&cur_fid)
                                            .and_then(|m| m.get(cur_name))
                                        {
                                            if visited.insert(next_fid) {
                                                queue.push_back((
                                                    next_fid,
                                                    orig_name,
                                                    depth + 1,
                                                ));
                                            }
                                        }
                                        if let Some(stars) = barrel_star.get(&cur_fid) {
                                            for &star_fid in stars {
                                                if visited.insert(star_fid) {
                                                    queue.push_back((
                                                        star_fid,
                                                        cur_name,
                                                        depth + 1,
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                    None
                                })
                        })
                } else {
                    None
                };

                let Some(dst_file_id) = submod_fid.or_else(|| {
                    resolve_mod_cached(mod_resolve_cache, src_file, raw_module)
                }) else {
                    if src_file.language == Language::Rust && !is_reexport {
                        let first_seg = raw_module
                            .trim_start_lit("::")
                            .split("::")
                            .next()
                            .unwrap_or("");
                        let is_local_root = matches!(first_seg, "crate" | "self" | "super")
                            || rust_crates.contains_key(first_seg);
                        if !is_local_root && !first_seg.is_empty() {
                            let local_sym = alias
                                .map(str::to_string)
                                .or_else(|| imported_name.map(str::to_string))
                                .or_else(|| raw_module.rsplit_cc().next().map(|s| s.to_string()));
                            if let Some(k) = local_sym {
                                if k != "*" && !k.is_empty() {
                                    f_rust_ext.insert(k);
                                }
                            }
                        }
                    } else if src_file.language == Language::Python && !is_reexport {
                        let local_sym = alias
                            .map(str::to_string)
                            .or_else(|| imported_name.map(str::to_string).filter(|n| n != "*"))
                            .or_else(|| {
                                raw_module
                                    .trim_start_matches('.')
                                    .split('.')
                                    .next()
                                    .filter(|s| !s.is_empty())
                                    .map(|s| s.to_string())
                            });
                        if let Some(k) = local_sym {
                            if k != "*" && !k.is_empty() {
                                if may_be_in_repo(src_file.language, raw_module) {
                                    f_unsure.insert(k.clone());
                                }
                                f_py_ext.insert(k);
                            }
                        }
                    } else if matches!(
                        src_file.language,
                        Language::TypeScript | Language::Tsx | Language::JavaScript
                    ) && !is_reexport
                    {
                        let local_sym = alias.map(str::to_string).or_else(|| {
                            imported_name
                                .map(str::to_string)
                                .filter(|n| n != "*" && n != "default")
                        });
                        if let Some(k) = local_sym {
                            if k != "*" && !k.is_empty() {
                                if may_be_in_repo(src_file.language, raw_module) {
                                    f_unsure.insert(k.clone());
                                }
                                f_ts_ext.insert(k);
                            }
                        }
                    }
                    continue;
                };
                if dst_file_id == *file_id {
                    continue;
                }

                if is_reexport {
                    if emit_edges {
                        let mut reexp_dst_fid = dst_file_id;
                        let mut reexp_dst_sid: Option<i64> = None;
                        let mut detail = if is_py_type_only {
                            format!("type_checking:reexport:{}", raw_module)
                        } else {
                            format!("reexport:{}", raw_module)
                        };
                        if let Some(orig) = imported_name
                            .as_deref()
                            .and_then(|s| s.strip_prefix("__reexport__:"))
                        {
                            if let Some((rfid, rsid)) = resolve_through_barrels(
                                dst_file_id,
                                orig,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                reexp_dst_fid = rfid;
                                reexp_dst_sid = Some(rsid);
                            } else if let Some(list) = syms_by_file_name.get(&(dst_file_id, orig)) {
                                if let Some(sym) = list.first() {
                                    reexp_dst_sid = Some(sym.id);
                                }
                            }
                            let is_ts_erased_reexp =
                                matches!(src_file.language, Language::TypeScript | Language::Tsx)
                                    && reexp_dst_sid
                                        .and_then(|sid| sym_by_id.get(&sid))
                                        .map(|s| {
                                            matches!(
                                                s.kind,
                                                SymbolKind::Interface | SymbolKind::TypeAlias
                                            )
                                        })
                                        .unwrap_or(false);
                            detail = if is_py_type_only {
                                format!("type_checking:reexport:{}", orig)
                            } else if is_ts_erased_reexp {
                                format!("type_only:reexport:{}", orig)
                            } else {
                                format!("reexport:{}", orig)
                            };
                        }
                        if reexp_dst_fid != dst_file_id
                            && matches!(
                                src_file.language,
                                Language::TypeScript | Language::Tsx | Language::JavaScript
                            )
                        {
                            f_edges.push(ResolvedEdge {
                                src_file_id: *file_id,
                                dst_file_id,
                                src_symbol_id: None,
                                dst_symbol_id: None,
                                kind: EdgeKind::Imports,
                                weight: 1.0,
                                line: Some(line),
                                detail: Cow::Owned(detail.clone()),
                            });
                            f_edges.push(ResolvedEdge {
                                src_file_id: *file_id,
                                dst_file_id: reexp_dst_fid,
                                src_symbol_id: None,
                                dst_symbol_id: reexp_dst_sid,
                                kind: EdgeKind::Imports,
                                weight: 1.0,
                                line: Some(line),
                                detail: Cow::Owned(format!("barrel_resolved:{}", detail)),
                            });
                        } else {
                            f_edges.push(ResolvedEdge {
                                src_file_id: *file_id,
                                dst_file_id: reexp_dst_fid,
                                src_symbol_id: None,
                                dst_symbol_id: reexp_dst_sid,
                                kind: EdgeKind::Imports,
                                weight: 1.0,
                                line: Some(line),
                                detail: Cow::Owned(detail),
                            });
                        }
                    }
                    continue;
                }

                let jvm_member = names_jvm_member(src_file.language, raw_module);
                if !jvm_member {
                    f_imp_files.insert(dst_file_id);
                }
                if imported_name.as_deref() == Some("*") && !f_star_files.contains(&dst_file_id) {
                    f_star_files.push(dst_file_id);
                }

                let effective_imported = if submod_fid.is_some() || is_rust_mod_decl {
                    None
                } else {
                    imported_name.as_deref().or_else(|| {
                        if src_file.language == Language::Rust {
                            let tail = raw_module.rsplit_cc().next()?;
                            if syms_by_file_name.contains_key(&(dst_file_id, tail)) {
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
                        barrel_cache,
                    ) {
                        if !jvm_member {
                            f_imp_files.insert(real_fid);
                        }
                        (real_fid, Some(real_sid))
                    } else if iname == "default"
                        && matches!(
                            src_file.language,
                            Language::TypeScript | Language::Tsx | Language::JavaScript
                        )
                    {
                        let def_sym = default_exports
                            .get(&dst_file_id)
                            .and_then(|dn| {
                                syms_by_file_name
                                    .get(&(dst_file_id, dn.as_str()))
                                    .and_then(|l| l.iter().find(|s| s.kind != SymbolKind::Method).copied())
                            })
                            .or_else(|| {
                                alias.as_deref().and_then(|a| {
                                    syms_by_file_name
                                        .get(&(dst_file_id, a))
                                        .and_then(|l| l.iter().find(|s| s.kind != SymbolKind::Method).copied())
                                })
                            })
                            .or_else(|| {
                                syms_by_file.get(&dst_file_id).and_then(|list| {
                                    list.iter().copied().find(|s| s.is_export_default())
                                })
                            });
                        (dst_file_id, def_sym.map(|s| s.id))
                    } else {
                        (dst_file_id, None)
                    }
                } else {
                    (dst_file_id, None)
                };

                if emit_edges {
                    let is_ts_erased_type_import =
                        matches!(src_file.language, Language::TypeScript | Language::Tsx)
                            && dst_sym_id
                                .and_then(|sid| sym_by_id.get(&sid))
                                .map(|s| {
                                    matches!(s.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                                })
                                .unwrap_or(false);

                    let imp_detail = if is_rust_mod_decl {
                        format!("mod_decl:{}", raw_module)
                    } else if is_py_type_only {
                        format!("type_checking:{}", raw_module)
                    } else if is_ts_erased_type_import {
                        format!("type_only:{}", raw_module)
                    } else if is_py_lazy {
                        format!("lazy_import:{}", raw_module)
                    } else {
                        raw_module.to_string()
                    };
                    if resolved_dst_fid != dst_file_id
                        && matches!(
                            src_file.language,
                            Language::TypeScript | Language::Tsx | Language::JavaScript
                        )
                    {
                        f_edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id,
                            src_symbol_id: None,
                            dst_symbol_id: None,
                            kind: EdgeKind::Imports,
                            weight: 1.0,
                            line: Some(line),
                            detail: Cow::Owned(imp_detail.clone()),
                        });
                        f_edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: resolved_dst_fid,
                            src_symbol_id: None,
                            dst_symbol_id: dst_sym_id,
                            kind: EdgeKind::Imports,
                            weight: 1.0,
                            line: Some(line),
                            detail: Cow::Owned(format!("barrel_resolved:{}", imp_detail)),
                        });
                    } else {
                        f_edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: resolved_dst_fid,
                            src_symbol_id: None,
                            dst_symbol_id: dst_sym_id,
                            kind: EdgeKind::Imports,
                            weight: 1.0,
                            line: Some(line),
                            detail: Cow::Owned(imp_detail),
                        });
                    }

                    if src_file.is_test {
                        if let Some(dst_file) = file_by_id.get(&resolved_dst_fid) {
                            if !dst_file.is_test {
                                f_edges.push(ResolvedEdge {
                                    src_file_id: *file_id,
                                    dst_file_id: resolved_dst_fid,
                                    src_symbol_id: None,
                                    dst_symbol_id: dst_sym_id,
                                    kind: EdgeKind::TestOf,
                                    weight: 0.9,
                                    line: Some(line),
                                    detail: Cow::Borrowed("test_import"),
                                });
                            }
                        }
                    }
                }

                let local_key: Option<String> = alias
                    .map(str::to_string)
                    .or_else(|| {
                        if submod_fid.is_some() {
                            imported_name.map(str::to_string)
                        } else {
                            effective_imported.map(|s| s.to_string())
                        }
                    })
                    .or_else(|| {
                        let norm = raw_module.replace("::", "/").replace('.', "/");
                        norm.rsplit('/')
                            .next()
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string())
                    });
                if let Some(k) = local_key {
                    let bound_orig_name = dst_sym_id
                        .and_then(|sid| sym_by_id.get(&sid))
                        .map(|s| s.name().to_string())
                        .or_else(|| {
                            // Q5.1: In JS, `const mod = require('./m')` where `./m` exports an object
                            // of named exports (no single `@default_export`) binds `mod` as a module
                            // namespace (`None`), so `mod.foo()` resolves to `./m`'s `foo`!
                            if src_file.language == Language::JavaScript
                                && effective_imported == Some("default")
                                && dst_sym_id.is_none()
                            {
                                None
                            } else {
                                effective_imported.map(|s| s.to_string())
                            }
                        });
                    match f_imp_binds.get(&k) {
                        Some(&(fid, _)) if jvm_member && src_file.language == Language::Java => {
                            if fid != resolved_dst_fid {
                                f_more_binds.push((k, resolved_dst_fid));
                            }
                        }
                        _ => {
                            f_imp_binds.insert(k, (resolved_dst_fid, bound_orig_name));
                        }
                    }
                }
            }

            Some(FileLayer1Out {
                fid: *file_id,
                edges: dedup_resolved_edges(f_edges),
                imp_files: f_imp_files,
                star_files: f_star_files,
                imp_binds: ImportBinds::from_map(f_imp_binds, f_more_binds),
                go_pkg_binds: f_go_pkg_binds,
                go_ext: NameSet::from_set(f_go_ext),
                rust_ext: NameSet::from_set(f_rust_ext),
                py_ext: NameSet::from_set(f_py_ext),
                ts_ext: NameSet::from_set(f_ts_ext),
                unsure: NameSet::from_set(f_unsure),
            })
        };
    // Resolve and merge Layer 1 in file chunks (in file-id order, as one pass would) so only one
    // chunk's import edges and per-file outputs are alive at a time.
    const LAYER1_CHUNK: usize = 1024;
    let mut missing: HashSet<i64> = HashSet::new();
    for work_chunk in imports_work.chunks(LAYER1_CHUNK) {
        let layer1_results: Vec<FileLayer1Out> = work_chunk
            .par_iter()
            .map_init(BarrelCache::new, |barrel_cache, (fid, idxs)| {
                resolve_file_imports(
                    fid,
                    idxs,
                    &raw_imports,
                    &mod_resolve_cache,
                    &py_sub_resolve_cache,
                    &default_exports,
                    barrel_cache,
                )
            })
            .flatten()
            .collect();

        if let Some(targets) = &scoped_set {
            missing.extend(
                layer1_results
                    .iter()
                    .flat_map(|out| out.imp_files.iter().copied())
                    .filter(|fid| !targets.contains(fid)),
            );
        }

        for out in layer1_results {
            if !out.edges.is_empty() {
                writer.write_edges(&out.edges)?;
            }
            if !out.imp_files.is_empty() {
                imported_files
                    .entry(out.fid)
                    .or_default()
                    .extend(out.imp_files);
            }
            if !out.star_files.is_empty() {
                star_imported_files.insert(out.fid, out.star_files);
            }
            if !out.imp_binds.is_empty() {
                import_bindings.insert(out.fid, out.imp_binds);
            }
            if !out.go_pkg_binds.is_empty() {
                go_pkg_import_bindings.insert(out.fid, out.go_pkg_binds);
            }
            if !out.go_ext.is_empty() {
                go_external_pkg_bindings.insert(out.fid, out.go_ext);
            }
            if !out.rust_ext.is_empty() {
                rust_external_bindings.insert(out.fid, out.rust_ext);
            }
            if !out.py_ext.is_empty() {
                py_external_bindings.insert(out.fid, out.py_ext);
            }
            if !out.ts_ext.is_empty() {
                ts_external_bindings.insert(out.fid, out.ts_ext);
            }
            if !out.unsure.is_empty() {
                unsure_bindings.insert(out.fid, out.unsure);
            }
        }
    }

    // Only targets emit edges. Batch-read reachable defining files here so Rayon
    // workers can resolve their imports on demand without touching SQLite.
    let mut deferred = HashMap::new();
    let mut extra = RawImports::default();
    if scoped_set.is_some() {
        extra = RawImports::from_rows(
            reader.raw_imports_for_file_ids(&missing.into_iter().collect::<Vec<_>>())?,
        );
        for (i, row) in extra.iter().enumerate() {
            let (idxs, _) = deferred.entry(row.0)
                .or_insert_with(|| (Vec::new(), std::sync::OnceLock::new()));
            idxs.push(i);
        }
    }
    // Package declarations are needed even for unchanged files during scoped resolution.
    let mut package_ids = HashMap::new();
    let mut kotlin_package = HashMap::new();
    for (fid, module, _, _, _) in raw_imports.iter() {
        if let Some(pkg) = module.strip_prefix("__kt_package__:") {
            if file_by_id
                .get(&fid)
                .is_some_and(|f| f.language == Language::Kotlin)
            {
                let next = package_ids.len() + 1;
                kotlin_package.insert(fid, *package_ids.entry(pkg).or_insert(next));
            }
        }
    }
    // Java, Kotlin, PHP: the names a file imports one by one from a library (`import
    // kotlinx.coroutines.delay`, `use Symfony\Component\Mime\Address`). In that file the name is
    // the library's, whatever the repo calls the same. A name counts as the library's when the repo
    // has neither its package nor its class; only names that a repo symbol carries are kept. With
    // `as`, only the new name is taken.
    let mut library_names: HashSet<(i64, &str)> = HashSet::new();
    {
        let mut packages: HashSet<&str> = HashSet::new();
        for (_, module, _, _, _) in raw_imports.iter() {
            let package = module.strip_prefix("__kt_package__:").or_else(|| module.strip_prefix("__php_ns__:"));
            packages.extend(package);
        }
        // A sync also needs to know which bases of the unchanged files are a library's.
        let base_imports = match scoped_set {
            Some(_) => RawImports::from_rows(reader.raw_imports_of_bases()?),
            None => RawImports::default(),
        };
        let mut in_repo: HashMap<&str, bool> = HashMap::new();
        for keep_repo_names in [true, false] {
            for (fid, module, name, alias, _) in raw_imports.iter().chain(base_imports.iter()) {
                let Some(name) = name.filter(|n| *n != "*") else { continue };
                let Some(lang) = file_by_id.get(&fid).map(|f| f.language) else { continue };
                if !matches!(lang, Language::Java | Language::Kotlin | Language::Php) {
                    continue;
                }
                // The name borrowed from the symbol: the raw imports are freed below.
                let Some(local) = syms_by_name.get(alias.unwrap_or(name)).and_then(|v| v.first()) else {
                    continue;
                };
                let of_repo = *in_repo.entry(module).or_insert_with(|| {
                    if lang == Language::Php {
                        let path = module.trim_start_lit("function ").trim_start_lit("const ");
                        let (namespace, last) = path.rsplit_once('/').unwrap_or(("", path));
                        return path.contains(['{', '}'])
                            || packages.contains(namespace)
                            || (namespace.is_empty()
                                && syms_by_name.get(last).is_some_and(|v| v.iter().any(|s| !declared.contains_key(&s.file_id))));
                    }
                    let (package, class) = jvm_import_parts(module);
                    packages.contains(package)
                        || syms_by_name.get(class).is_some_and(|v| {
                            v.iter().any(|s| {
                                file_by_id.get(&s.file_id).is_some_and(|f| {
                                    f.language == Language::Java && dir_is_package(parent_dir(&f.path), package)
                                })
                            })
                        })
                });
                if !of_repo && keep_repo_names {
                    library_names.insert((fid, local.name()));
                } else if of_repo && !keep_repo_names {
                    library_names.remove(&(fid, local.name()));
                }
            }
        }
    }
    // Kotlin: the packages a file imports with `pkg.*`, and the names it imports one by one.
    let mut kotlin_star_pkgs: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut kotlin_named_imports: HashMap<(i64, usize), Vec<Box<str>>> = HashMap::new();
    for (fid, module, name, _, _) in raw_imports.iter() {
        // `import a.b.*` is module `a.b`; `import a.b.f` is module `a.b.f`, name `f`.
        let Some(name) = name else { continue };
        let pkg_path: &str = match module.strip_suffix(&*name).and_then(|m| m.strip_suffix('.')) {
            Some(p) if name != "*" => p,
            _ => module,
        };
        // `import okio.Path.Companion.toPath`: a member of a class (or its companion) of package
        // `okio`, named like any top-level function of that package.
        let mut pkg_path = pkg_path;
        while name != "*" && !package_ids.contains_key(pkg_path) {
            match pkg_path.rsplit_once('.') {
                Some((head, last)) if last.starts_with(|c: char| c.is_ascii_uppercase()) => pkg_path = head,
                _ => break,
            }
        }
        let Some(&pkg) = package_ids.get(pkg_path) else {
            continue;
        };
        if !file_by_id.get(&fid).is_some_and(|f| f.language == Language::Kotlin) {
            continue;
        }
        if name == "*" {
            let v = kotlin_star_pkgs.entry(fid).or_default();
            if !v.contains(&pkg) {
                v.push(pkg);
            }
        } else {
            kotlin_named_imports.entry((fid, pkg)).or_default().push(name.into());
        }
    }
    let mut packages: HashMap<usize, Vec<i64>> = HashMap::new();
    let mut swift_targets = HashMap::new();
    let mut targets: HashMap<_, Vec<i64>> = HashMap::new();
    for f in &files {
        match f.language {
            Language::Kotlin => {
                let pkg = *kotlin_package.entry(f.id).or_insert(0);
                packages.entry(pkg).or_default().push(f.id);
            }
            Language::Swift => {
                let key = swift_target(&f.path);
                swift_targets.insert(f.id, key);
                targets.entry(key).or_default().push(f.id);
            }
            _ => {}
        }
    }
    // Swift overloads share a name and owner; their parameter labels tell them apart.
    let swift_sigs = crate::swift_args::SwiftSigs::build(if swift_targets.is_empty() {
        Vec::new()
    } else if let Some(sigs) = swift_sigs_s2.take() {
        sigs
    } else {
        reader
            .swift_callable_signatures()?
            .into_iter()
            .filter_map(|(id, sig)| Some((id, crate::swift_args::parse(&sig)?)))
            .collect()
    });
    // Java overloads of one name in one class: their parameter types, so a call whose
    // arguments show their types (`ParsedCall::labels` `@jargs:..`) links the overload they fit.
    let java_overload_params: HashMap<i64, crate::java_overload::JavaParams> = {
        let mut groups: HashMap<(i64, &str), Vec<i64>> = HashMap::default();
        for s in &symbols {
            if s.kind == SymbolKind::Method
                && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Java)
            {
                groups.entry((s.file_id, s.qualified_name())).or_default().push(s.id);
            }
        }
        let ids: Vec<i64> = groups.into_values().filter(|v| v.len() > 1).flatten().collect();
        if ids.is_empty() {
            HashMap::default()
        } else {
            reader
                .signatures_for_ids(&ids)?
                .into_iter()
                .filter_map(|(id, sig)| {
                    let sig = java_headers.get(&id).unwrap_or(&sig);
                    Some((id, crate::java_overload::param_types(sig)?))
                })
                .collect()
        }
    };
    // Ruby attribute readers and writers (`attr_reader :options`) by file and qualified name: a
    // receiverless `options` in the class's methods calls the reader (the caller maps skip
    // properties).
    let mut ruby_attrs: HashMap<(i64, &str), &ResolverSymbol> = HashMap::new();
    for s in &symbols {
        if s.kind == SymbolKind::Property
            && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Ruby)
        {
            ruby_attrs.entry((s.file_id, s.qualified_name())).or_insert(s);
        }
    }
    // Ruby classes and modules by file, for calls in a class body (`self.command_name = :x`),
    // whose caller is the file.
    let mut ruby_classes_by_file: HashMap<i64, Vec<&ResolverSymbol>> = HashMap::new();
    for s in &symbols {
        if matches!(s.kind, SymbolKind::Class | SymbolKind::Module)
            && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Ruby)
        {
            ruby_classes_by_file.entry(s.file_id).or_default().push(s);
        }
    }
    // Swift enum cases by name, for implicit member calls `.tagged(x)`; the name indexes skip
    // fields.
    let mut swift_enum_cases: HashMap<&str, Vec<&ResolverSymbol>> = HashMap::new();
    // Swift properties as callers: calls in an initializer, getter or wrapper attribute belong to
    // the property (the caller maps skip properties, which are never call targets).
    let mut swift_props: HashMap<(i64, &str), Vec<&ResolverSymbol>> = HashMap::new();
    // Swift initializers by each external label they take, for `.init(path: .., line: ..)`
    // whose contextual type the code does not name.
    let mut swift_inits_by_label: HashMap<&str, Vec<&ResolverSymbol>> = HashMap::new();
    if !swift_targets.is_empty() {
        for s in syms_by_name.get("init").into_iter().flatten().copied() {
            if s.kind != SymbolKind::Method || !swift_targets.contains_key(&s.file_id) {
                continue;
            }
            if let Some(sig) = swift_sigs.get(&s.id) {
                for label in sig.labels() {
                    if label != "_" {
                        let v = swift_inits_by_label.entry(label).or_default();
                        if v.last().is_none_or(|l| l.id != s.id) {
                            v.push(s);
                        }
                    }
                }
            }
        }
    }
    if !swift_targets.is_empty() {
        for s in &symbols {
            if s.kind == SymbolKind::Property && swift_targets.contains_key(&s.file_id) {
                swift_props.entry((s.file_id, s.qualified_name())).or_default().push(s);
            }
            if s.kind == SymbolKind::Field
                && swift_targets.contains_key(&s.file_id)
                && s.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| {
                    sym_by_file_qname
                        .get(&(s.file_id, owner))
                        .is_some_and(|o| o.kind == SymbolKind::Enum)
                })
            {
                swift_enum_cases.entry(s.name()).or_default().push(s);
            }
        }
    }
    // Bound eager sibling expansion. Direct scope checks below also cover large targets.
    for group in packages.values().chain(targets.values()) {
        if (2..=256).contains(&group.len()) {
            for &fid in group {
                if scoped_set.as_ref().is_none_or(|set| set.contains(&fid)) {
                    imported_files
                        .entry(fid)
                        .or_default()
                        .extend(group.iter().copied().filter(|&id| id != fid));
                }
            }
        }
    }
    if !targets.is_empty() {
        let mut unique: HashMap<&str, Option<&Vec<i64>>> = HashMap::new();
        for (&(_, test, name), ids) in &targets {
            if !test {
                unique
                    .entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(ids));
            }
        }
        for (fid, module, _, _, _) in raw_imports.iter() {
            let Some(&(root, _, _)) = swift_targets.get(&fid) else {
                continue;
            };
            let ids = targets
                .get(&(root, false, module))
                .or_else(|| unique.get(module).copied().flatten());
            if let Some(ids) = ids {
                imported_files
                    .entry(fid)
                    .or_default()
                    .extend(ids.iter().copied().filter(|&id| id != fid));
            }
        }
    }
    // Q2.5: Bounded transitive `#include` closure for C/C++ files (max depth 6, max 64 headers)
    // so `#include "fmt/format.h"` transitively brings in `"fmt/core.h"` symbols into import scope.
    {
        let cpp_fids: Vec<i64> = files
            .iter()
            .filter(|f| matches!(f.language, Language::C | Language::Cpp))
            .map(|f| f.id)
            .collect();
        if !cpp_fids.is_empty() {
            let mut closures: Vec<(i64, Vec<i64>)> = Vec::new();
            for &fid in &cpp_fids {
                let Some(direct) = imported_files.get(&fid) else {
                    continue;
                };
                if direct.is_empty() {
                    continue;
                }
                let mut seen: HashSet<i64> = HashSet::new();
                seen.insert(fid);
                let mut queue: std::collections::VecDeque<(i64, usize)> =
                    std::collections::VecDeque::new();
                for &d in direct {
                    if seen.insert(d) {
                        queue.push_back((d, 1));
                    }
                }
                let mut added: Vec<i64> = Vec::new();
                while let Some((cur, depth)) = queue.pop_front() {
                    if depth >= 6 || added.len() >= 64 {
                        continue;
                    }
                    if let Some(nexts) = imported_files.get(&cur) {
                        for &n in nexts {
                            if seen.insert(n) {
                                added.push(n);
                                if added.len() >= 64 {
                                    break;
                                }
                                queue.push_back((n, depth + 1));
                            }
                        }
                    }
                }
                if !added.is_empty() {
                    closures.push((fid, added));
                }
            }
            for (fid, added) in closures {
                imported_files.entry(fid).or_default().extend(added);
            }
        }
    }
    // Free Layer 1 raw import buffers before Layer 2!
    drop(imports_work);
    drop(mod_resolve_cache);
    drop(py_sub_resolve_cache);
    drop(raw_imports);
    // Module caches borrow the target import rows. Deferred rows use the same
    // uncached resolution fallback, and are evaluated at most once per file.
    let defaults = if deferred.is_empty() {
        drop(default_exports);
        HashMap::new()
    } else {
        default_exports
    };
    let no_modules = ModuleCache::new();
    let no_python = PythonCache::new();
    let defining_scope = |fid: &i64| {
        let (idxs, cell) = deferred.get(fid)?;
        cell.get_or_init(|| {
            let mut local_bcache = BarrelCache::new();
            let mut out = resolve_file_imports(
                fid,
                idxs,
                &extra,
                &no_modules,
                &no_python,
                &defaults,
                &mut local_bcache,
            )?;
            // Go sees both explicit imports and implicit same-package siblings.
            if let Some(siblings) = imported_files.get(fid) {
                out.imp_files.extend(siblings);
            }
            Some(out)
        }).as_ref()
    };
    let defining_imports = |fid: &i64| {
        defining_scope(fid)
            .map(|out| &out.imp_files)
            .or_else(|| imported_files.get(fid))
            .filter(|files| !files.is_empty())
    };

    let is_class_like = |s: &ResolverSymbol| -> bool {
        matches!(
            s.kind,
            SymbolKind::Class
                | SymbolKind::Struct
                | SymbolKind::Interface
                | SymbolKind::Trait
                | SymbolKind::Enum
        ) || (s.kind == SymbolKind::Module
            && file_by_id
                .get(&s.file_id)
                .is_some_and(|f| f.language == Language::Ruby))
    };
    // A type a file imports from a library. Not one the file declares itself, nor, in Kotlin, one of
    // its own package: there the import can be an annotation of the same name (JUnit's `Timeout` in
    // package `okio`).
    let library_type = |file: &FileRecord, name: &str| {
        library_names.contains(&(file.id, name))
            && !syms_by_name.get(name).into_iter().flatten().any(|s| {
                is_class_like(s)
                    && (s.file_id == file.id
                        || (file.language == Language::Kotlin
                            && kotlin_package.get(&s.file_id) == kotlin_package.get(&file.id)))
            })
    };
    // A library's base (`java.io.Reader`) must not lead to the repo class of that name.
    let library_base = |fid: i64, base: &str| {
        file_by_id.get(&fid).is_some_and(|f| library_type(f, base))
    };
    let mut methods_by_class_id: HashMap<(i64, &str), Vec<&ResolverSymbol>> = HashMap::new();
    for s in &symbols {
        if s.is_type_checking() || s.is_nested_local() || s.kind.is_non_callable_member() {
            continue;
        }
        if let Some((owner_qname, _)) = s
            .qualified_name()
            .rsplit_once_cc()
            .or_else(|| s.qualified_name().rsplit_once('.'))
        {
            if let Some(cls) = sym_by_file_qname.get(&(s.file_id, owner_qname)) {
                if is_class_like(cls) {
                    methods_by_class_id
                        .entry((cls.id, s.name()))
                        .or_default()
                        .push(s);
                }
            }
        }
    }

    // =========================================================================
    // LAYER 1B: Exact Lexical Inheritance / Trait Resolution
    // =========================================================================
    timer.mark(
        "layer1",
        &[
            ("imports_work", imports_work_len),
            ("deferred_files", deferred.len() as u128),
        ],
    );
    let mut resolved_bases_by_sym_id: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut resolved_subs_by_sym_id: HashMap<i64, Vec<i64>> = HashMap::new();
    if let Some(ref sset) = scoped_set {
        for (src_sid, dst_sid) in reader.existing_inherits_edges_excluding(sset)? {
            let b_entry = resolved_bases_by_sym_id.entry(src_sid).or_default();
            if !b_entry.contains(&dst_sid) {
                b_entry.push(dst_sid);
            }
            let s_entry = resolved_subs_by_sym_id.entry(dst_sid).or_default();
            if !s_entry.contains(&src_sid) {
                s_entry.push(src_sid);
            }
        }
    }
    {
        let mut inh_edges: Vec<ResolvedEdge> = Vec::new();
        let mut barrel_cache: BarrelCache = BarrelCache::new();
        // Java: the declared supertype names of each class, for member types inherited by
        // nested classes (`java_nested_supertype`).
        let mut java_supers_by_class: HashMap<(i64, &str), Vec<&str>> = HashMap::default();
        for (fid, q, sup) in &raw_supertypes {
            if file_by_id.get(fid).is_some_and(|f| f.language == Language::Java) {
                java_supers_by_class.entry((*fid, q.as_str())).or_default().push(sup.as_str());
            }
        }
        for (file_id, sym_qname, supertype_name) in &raw_supertypes {
            if let Some(ref sset) = scoped_set {
                if !sset.contains(file_id) {
                    continue;
                }
            }
            let src_sym = sym_by_file_qname.get(&(*file_id, sym_qname.as_str())).copied();
            let src_sym_id = src_sym.map(|s| s.id);
            let src_line = src_sym.map(|s| s.start_line);
            let short_sup = supertype_name
                .rsplit_cc()
                .next()
                .unwrap_or(supertype_name)
                .rsplit('.')
                .next()
                .unwrap_or(supertype_name);
            let src_file_opt = file_by_id.get(file_id).copied();
            let src_is_t = src_file_opt.map(|f| f.is_test).unwrap_or(false)
                || src_sym.map(|s| s.is_test).unwrap_or(false);
            let file_imps = imported_files.get(file_id);
            let file_imp_binds = import_bindings.get(file_id);
            // `extends Reader` under `import java.io.Reader`: no class of the repo.
            if library_base(*file_id, supertype_name) {
                continue;
            }

            let mut scoped_chosen: Vec<&ResolverSymbol> = Vec::new();
            let java_file = src_file_opt.filter(|f| f.language == Language::Java);
            if let (Some(file), Some((outer, inner))) = (java_file, supertype_name.rsplit_once('.')) {
                // `Outer.Inner` of a library has no class here.
                if !known_class_names.contains(outer) || library_type(file, outer) {
                    continue;
                }
                scoped_chosen.extend(java_nested_class(outer, inner, file, file_imps, &syms_by_name, &file_by_id));
            } else if let Some((ns_part, cls_part)) = supertype_name.rsplit_once('.') {
                let ns_tail = ns_part.rsplit('.').next().unwrap_or(ns_part);
                if let Some((dst_fid, _)) = file_imp_binds.and_then(|m| m.get(ns_tail)) {
                    if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        cls_part,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        &mut barrel_cache,
                    ) {
                        if let Some(dst) = sym_by_id.get(&rsid) {
                            if is_class_like(dst) {
                                scoped_chosen.push(*dst);
                            }
                        }
                    }
                }
            } else {
                if let Some((enclosing_prefix, _)) = sym_qname.rsplit_once_cc() {
                    let fn_base_qname = format!("{}::{}", enclosing_prefix, short_sup);
                    if let Some(dst) = sym_by_file_qname.get(&(*file_id, fn_base_qname.as_str())) {
                        if Some(dst.id) != src_sym_id && is_class_like(dst) {
                            scoped_chosen.push(*dst);
                        }
                    }
                }
                if scoped_chosen.is_empty() {
                    if let Some(list) = syms_by_file_name.get(&(*file_id, short_sup)) {
                        let same_file_classes: Vec<&ResolverSymbol> = list
                            .iter()
                            .copied()
                            .filter(|s| Some(s.id) != src_sym_id && is_class_like(s))
                            .collect();
                        let top_level: Vec<&ResolverSymbol> = same_file_classes
                            .iter()
                            .copied()
                            .filter(|s| s.qualified_name() == short_sup)
                            .collect();
                        if !top_level.is_empty() {
                            scoped_chosen = top_level;
                        } else if same_file_classes.len() == 1 {
                            scoped_chosen = same_file_classes;
                        }
                    }
                }
                if scoped_chosen.is_empty() {
                    if let Some((dst_fid, orig_name)) =
                        file_imp_binds.and_then(|m| m.get(short_sup))
                    {
                        let lookup_name = orig_name.as_deref().unwrap_or(short_sup);
                        if let Some((_rfid, rsid)) = resolve_through_barrels(
                            dst_fid,
                            lookup_name,
                            &syms_by_file_name,
                            &barrel_star,
                            &barrel_named,
                            &mut barrel_cache,
                        ) {
                            if let Some(dst) = sym_by_id.get(&rsid) {
                                if is_class_like(dst) {
                                    scoped_chosen.push(*dst);
                                }
                            }
                        }
                    }
                }
                if scoped_chosen.is_empty() {
                    if let Some(stars) = star_imported_files.get(file_id) {
                        let mut hits: Vec<&ResolverSymbol> = Vec::new();
                        for &star_fid in stars {
                            if let Some((_rfid, rsid)) = resolve_through_barrels(
                                star_fid,
                                short_sup,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                &mut barrel_cache,
                            ) {
                                if let Some(dst) = sym_by_id.get(&rsid) {
                                    if is_class_like(dst) && !hits.iter().any(|h| h.id == dst.id) {
                                        hits.push(*dst);
                                    }
                                }
                            }
                        }
                        if hits.len() == 1 {
                            scoped_chosen = hits;
                        }
                    }
                }
            }

            // Ruby looks a constant up in the enclosing namespaces, innermost first: `class Child
            // < Base` in `Grape::Validators` is `Grape::Validators::Base`, not another `Base`.
            if scoped_chosen.is_empty()
                && src_file_opt.is_some_and(|f| f.language == Language::Ruby)
            {
                if let Some(cands) = syms_by_name.get(short_sup) {
                    let sup = supertype_name.trim_start_lit("::");
                    let mut scope: &str = sym_qname.as_str();
                    loop {
                        let parent = scope.rsplit_once_cc().map(|(p, _)| p);
                        let want = match parent {
                            Some(p) => format!("{p}::{sup}"),
                            None => sup.to_string(),
                        };
                        let hits: Vec<&ResolverSymbol> = cands
                            .iter()
                            .copied()
                            .filter(|c| {
                                Some(c.id) != src_sym_id
                                    && is_class_like(c)
                                    && c.qualified_name() == want
                                    && file_by_id
                                        .get(&c.file_id)
                                        .is_some_and(|f| f.language == Language::Ruby)
                            })
                            .collect();
                        if !hits.is_empty() {
                            scoped_chosen = hits;
                            break;
                        }
                        match parent {
                            Some(p) => scope = p,
                            None => break,
                        }
                    }
                }
            }
            // Java: a nested supertype named by its simple name is in scope as a member type of
            // an enclosing class or of that class's supertypes (`class Builder extends
            // AbstractBuilder<..>` inside `AccumulatorPathVisitor extends CountingPathVisitor` is
            // `CountingPathVisitor.AbstractBuilder`); `Outer.Inner` names the nested class directly.
            if scoped_chosen.is_empty()
                && src_file_opt.is_some_and(|f| f.language == Language::Java)
            {
                if let Some(cands) = syms_by_name.get(short_sup) {
                    let java_cands: Vec<&ResolverSymbol> = cands
                        .iter()
                        .copied()
                        .filter(|c| {
                            Some(c.id) != src_sym_id
                                && is_class_like(c)
                                && file_by_id.get(&c.file_id).is_some_and(|f| f.language == Language::Java)
                        })
                        .collect();
                    if !java_cands.is_empty() {
                        scoped_chosen = java_nested_supertype(
                            *file_id,
                            sym_qname,
                            short_sup,
                            &java_cands,
                            &java_supers_by_class,
                            &syms_by_name,
                            &file_by_id,
                        );
                    }
                    // A top-level class of the caller's package needs no import (`ContiguousSet
                    // extends ImmutableSortedSet`): the same directory first, then the package in
                    // another source root. When the class is copied (`android/guava/src/p`,
                    // `guava-gwt/src-super/..`), the copy in the caller's own tree.
                    if scoped_chosen.is_empty() && supertype_name == short_sup {
                        let src_path = file_by_id.get(file_id).map_or("", |f| f.path.as_str());
                        let top: Vec<&ResolverSymbol> =
                            java_cands.iter().copied().filter(|c| c.qualified_name() == c.name()).collect();
                        let path_of = |c: &ResolverSymbol| file_by_id.get(&c.file_id).map_or("", |f| f.path.as_str());
                        let same_dir: Vec<&ResolverSymbol> =
                            top.iter().copied().filter(|c| parent_dir(path_of(c)) == parent_dir(src_path)).collect();
                        if same_dir.len() == 1 {
                            scoped_chosen = same_dir;
                        } else if same_dir.is_empty() {
                            let sp = java_package_dir(src_path);
                            let mut pkg: Vec<&ResolverSymbol> =
                                top.iter().copied().filter(|c| java_package_dir(path_of(c)) == sp).collect();
                            let paths: Vec<&str> = pkg.iter().map(|c| path_of(c)).collect();
                            prefer_caller_tree(&mut pkg, src_path, &paths);
                            if pkg.len() == 1 {
                                scoped_chosen = pkg;
                            }
                        }
                    }
                }
            }
            // PHP resolves an unqualified class name in the current namespace first (`class
            // MySqlConnection extends Connection` in `Illuminate\Database`), before any global one.
            if scoped_chosen.is_empty()
                && supertype_name == short_sup
                && src_file_opt.is_some_and(|f| f.language == Language::Php)
            {
                if let (Some(ns), Some(cands)) = (declared.get(file_id), syms_by_name.get(short_sup)) {
                    let hits: Vec<&ResolverSymbol> = cands
                        .iter()
                        .copied()
                        .filter(|c| {
                            Some(c.id) != src_sym_id
                                && is_class_like(c)
                                && declared.get(&c.file_id) == Some(ns)
                        })
                        .collect();
                    if hits.len() == 1 {
                        scoped_chosen = hits;
                    }
                }
            }
            let (chosen, inh_weight) = if !scoped_chosen.is_empty() {
                (scoped_chosen, 0.94)
            } else if let Some(targets) = syms_by_name.get(short_sup) {
                let mut compat_targets: Vec<&ResolverSymbol> = targets
                    .iter()
                    .copied()
                    .filter(|s| {
                        is_class_like(s)
                            && match (src_file_opt, file_by_id.get(&s.file_id)) {
                                (Some(sf), Some(df)) => {
                                    languages_compatible(sf.language, df.language)
                                        && (sf.language != Language::Rust
                                            || rust_ws.can_reach(&sf.path, &df.path, src_is_t))
                                }
                                _ => false,
                            }
                    })
                    .collect();
                // Java: of two copies of one source tree, the superclass in the caller's own.
                if let Some(sf) = src_file_opt.filter(|f| f.language == Language::Java) {
                    let paths: Vec<&str> = compat_targets
                        .iter()
                        .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                        .collect();
                    prefer_caller_tree(&mut compat_targets, &sf.path, &paths);
                }
                let preferred: Vec<&ResolverSymbol> = compat_targets
                    .iter()
                    .copied()
                    .filter(|s| {
                        s.file_id == *file_id
                            || file_imps.map(|m| m.contains(&s.file_id)).unwrap_or(false)
                    })
                    .collect();
                if !preferred.is_empty() {
                    (preferred, 0.90)
                } else if compat_targets.len() <= 2 {
                    (compat_targets, 0.72)
                } else {
                    (Vec::new(), 0.72)
                }
            } else {
                (Vec::new(), 0.72)
            };
            for dst in chosen {
                if Some(dst.id) == src_sym_id {
                    continue;
                }
                if let Some(sid) = src_sym_id {
                    let b_entry = resolved_bases_by_sym_id.entry(sid).or_default();
                    if !b_entry.contains(&dst.id) {
                        b_entry.push(dst.id);
                    }
                    let s_entry = resolved_subs_by_sym_id.entry(dst.id).or_default();
                    if !s_entry.contains(&sid) {
                        s_entry.push(sid);
                    }
                }
                inh_edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Inherits,
                    weight: inh_weight,
                    line: src_line,
                    detail: Cow::Owned(supertype_name.clone()),
                });
                if src_is_t {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        inh_edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: src_line,
                            detail: Cow::Borrowed("test_inherits"),
                        });
                    }
                }
            }
        }
        // Q6.1: Kotlin `actual` -> `expect` `Inherits` edges (`detail: "kt_actual"`).
        for s in &symbols {
            if !s.is_kt_actual() || !kotlin_package.contains_key(&s.file_id) {
                continue;
            }
            if let Some(ref sset) = scoped_set {
                if !sset.contains(&s.file_id) {
                    continue;
                }
            }
            if let Some(cands) = syms_by_name.get(s.name()) {
                for dst in cands {
                    if dst.id != s.id
                        && dst.is_kt_expect()
                        && kotlin_package.get(&s.file_id) == kotlin_package.get(&dst.file_id)
                        && dst.kind == s.kind
                        && dst.qualified_name() == s.qualified_name()
                    {
                        let b_entry = resolved_bases_by_sym_id.entry(s.id).or_default();
                        if !b_entry.contains(&dst.id) {
                            b_entry.push(dst.id);
                        }
                        let s_entry = resolved_subs_by_sym_id.entry(dst.id).or_default();
                        if !s_entry.contains(&s.id) {
                            s_entry.push(s.id);
                        }
                        inh_edges.push(ResolvedEdge {
                            src_file_id: s.file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: Some(s.id),
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::Inherits,
                            weight: 0.96,
                            line: Some(s.start_line),
                            detail: Cow::Borrowed("kt_actual"),
                        });
                    }
                }
            }
        }
        if !inh_edges.is_empty() {
            writer.write_edges(&dedup_resolved_edges(inh_edges))?;
        }
        // Stored edges come back in no order: put the bases of each class back in declared order,
        // as in a fresh index (a class before its interfaces, Python's method resolution order).
        if scoped_set.is_some() {
            let mut declared_at: HashMap<(i64, &str), Vec<&str>> = HashMap::new();
            for (fid, class, base) in &raw_supertypes {
                let base = base.rsplit_cc().next().unwrap_or(base);
                declared_at.entry((*fid, class)).or_default().push(base.rsplit('.').next().unwrap_or(base));
            }
            for (class, bases) in resolved_bases_by_sym_id.iter_mut().filter(|(_, bases)| bases.len() > 1) {
                let Some(class) = sym_by_id.get(class) else { continue };
                let names = declared_at.get(&(class.file_id, class.qualified_name()));
                bases.sort_by_key(|id| {
                    let base = sym_by_id.get(id);
                    let at = base.and_then(|b| names?.iter().position(|n| *n == b.name()));
                    let path = base.and_then(|b| file_by_id.get(&b.file_id)).map(|f| f.path.as_str());
                    (at.unwrap_or(usize::MAX), path, base.map(|b| b.start_line))
                });
            }
        }
    }

    // Classes with a base that is not in the repo, and every class below them.
    let mut library_below: HashSet<i64> = HashSet::new();
    let mut declared_bases: HashMap<i64, HashSet<&str>> = HashMap::new();
    for (fid, class, base) in &raw_supertypes {
        let base = base.rsplit_cc().next().unwrap_or(base);
        if let Some(class) = sym_by_file_qname.get(&(*fid, class.as_str())) {
            declared_bases.entry(class.id).or_default().insert(base.rsplit('.').next().unwrap_or(base));
        }
    }
    for (class, declared) in declared_bases {
        let found: HashSet<&str> = resolved_bases_by_sym_id
            .get(&class)
            .into_iter()
            .flatten()
            .filter_map(|id| sym_by_id.get(id))
            .filter(|b| !b.is_kt_expect())
            .map(|b| b.name())
            .collect();
        // A base found under another name was imported under an alias (`use Auth\User as
        // Authenticatable`), which a sync does not know for every file.
        if declared.difference(&found).count() > found.difference(&declared).count() {
            library_below.insert(class);
        }
    }
    let mut below: Vec<i64> = library_below.iter().copied().collect();
    while let Some(class) = below.pop() {
        for sub in resolved_subs_by_sym_id.get(&class).into_iter().flatten() {
            if library_below.insert(*sub) {
                below.push(*sub);
            }
        }
    }
    // Whether a class or one of its bases has a member `name` that the resolver did not pick: one of
    // several overloads, a function in a field, or an abstract member, which Rust and Go do not index.
    let may_have_member = |class: i64, name: &str, lang: Language| -> bool {
        let mut seen = vec![class];
        let mut at = 0;
        while let Some(&id) = seen.get(at) {
            at += 1;
            let Some(sym) = sym_by_id.get(&id) else { continue };
            let is_abstract = matches!(sym.kind, SymbolKind::Interface | SymbolKind::Trait);
            if methods_by_class_id.contains_key(&(id, name))
                || (is_abstract && (lang == Language::Go || (lang == Language::Rust && id == class)))
                || (lang != Language::Java
                    && (field_type_by_owner.contains_key(&(sym.name(), name))
                        || sym_by_file_qname
                            .get(&(sym.file_id, format!("{}::{name}", sym.qualified_name()).as_str()))
                            .is_some()))
            {
                return true;
            }
            for &base in resolved_bases_by_sym_id.get(&id).into_iter().flatten() {
                if !seen.contains(&base) {
                    seen.push(base);
                }
            }
        }
        false
    };
    // Build inheritance lookup for legacy fallback traversal. The lookups below borrow from
    // `raw_supertypes` and `fn_returns`, which stay alive, instead of copying ~10 strings per class.
    fn short_type_name(q: &str) -> &str {
        q.rsplit_cc().next().unwrap_or(q).rsplit('.').next().unwrap_or(q)
    }
    let mut supertypes_by_class: HashMap<&str, Vec<&str>> = HashMap::new();
    for (fid, sym_qname, supertype_name) in &raw_supertypes {
        let child_short = short_type_name(sym_qname);
        let sup_short = short_type_name(supertype_name);
        if !child_short.is_empty() && !sup_short.is_empty() && child_short != sup_short {
            let entry = supertypes_by_class.entry(child_short).or_default();
            if !entry.contains(&sup_short) && !library_base(*fid, supertype_name) {
                entry.push(sup_short);
            }
        }
    }
    // Exact bases per defining class: `short name -> [(file_id, class qname, bases in declared order)]`
    // so an inherited lookup starts from the caller's OWN class instead of the union of every
    // same-named class in the repo (django's tests define dozens of `MyForm` / `User` classes).
    let mut class_bases: HashMap<&str, Vec<(i64, &str, Vec<&str>)>> = HashMap::new();
    for (fid, sym_qname, supertype_name) in &raw_supertypes {
        let child_short = short_type_name(sym_qname);
        let sup_short = short_type_name(supertype_name);
        if child_short.is_empty() || sup_short.is_empty() || child_short == sup_short {
            continue;
        }
        let in_repo = !library_base(*fid, supertype_name);
        let defs = class_bases.entry(child_short).or_default();
        match defs.iter_mut().find(|d| d.0 == *fid && d.1 == sym_qname.as_str()) {
            Some(d) => {
                if in_repo && !d.2.contains(&sup_short) {
                    d.2.push(sup_short);
                }
            }
            None => defs.push((*fid, sym_qname.as_str(), in_repo.then_some(sup_short).into_iter().collect())),
        }
    }

    // Build function/method return-type lookup from pre-extracted `fn_returns`
    // Some file's code can't call some other's (a Rust core with TypeScript bindings).
    let mixed_languages = files
        .iter()
        .find(|f| f.language != Language::Markdown)
        .is_some_and(|a| files.iter().any(|f| f.language != Language::Markdown && !languages_compatible(a.language, f.language)));
    let mut fn_return_types_by_name: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    let mut fn_return_type_by_owner: HashMap<(&str, &str), &str> = HashMap::new();
    let mut fn_return_owner_conflicts: HashSet<(&str, &str)> = HashSet::new();
    // Java, Kotlin: methods that return the type they are called on (`B setFile(..)` of
    // `AbstractBuilder<T, B extends AbstractBuilder<T, B>>`), by owner and name.
    let mut returns_receiver: HashSet<(&str, &str)> = HashSet::new();
    // Return types of free functions only (no owner): `redirect()->route()` in PHP.
    let mut free_fn_return_types_by_name: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for fr in &fn_returns {
        let (file_id, name, qname) = (&fr.file_id, fr.name(), fr.qualified_name());
        let mut rty = fr.return_type();
        if rty == "Self" {
            if let Some((owner, _)) = qname
                .rsplit_once_cc()
                .or_else(|| qname.rsplit_once('.'))
            {
                let clean_owner = owner.rsplit_cc().next().unwrap_or(owner);
                if clean_owner
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                {
                    rty = clean_owner;
                    if file_by_id.get(file_id).is_some_and(|f| matches!(f.language, Language::Java | Language::Kotlin)) {
                        returns_receiver.insert((clean_owner, name));
                    }
                } else {
                    continue;
                }
            } else {
                continue;
            }
        }
        if let Some((owner, _)) = qname
            .rsplit_once_cc()
            .or_else(|| qname.rsplit_once('.'))
        {
            let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
            if !owner_short.is_empty() {
                let key = (owner_short, name);
                match fn_return_type_by_owner.get(&key) {
                    Some(prev) if *prev != rty => {
                        fn_return_owner_conflicts.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        fn_return_type_by_owner.insert(key, rty);
                    }
                }
            }
        }
        let entry = fn_return_types_by_name.entry(name).or_default();
        if !entry.iter().any(|(fid, t)| *fid == *file_id && *t == rty) {
            entry.push((*file_id, rty));
        }
        if !qname.contains("::") && !qname.contains('.') {
            let entry = free_fn_return_types_by_name.entry(name).or_default();
            if !entry.iter().any(|(fid, t)| *fid == *file_id && *t == rty) {
                entry.push((*file_id, rty));
            }
        }
    }

    let mut subclasses_by_base: HashMap<&str, Vec<&str>> = HashMap::new();
    for (&child, bases) in &supertypes_by_class {
        for &base in bases {
            let entry = subclasses_by_base.entry(base).or_default();
            if !entry.contains(&child) {
                entry.push(child);
            }
        }
    }
    for subs in subclasses_by_base.values_mut() {
        subs.sort_unstable();
    }

    let mut py_property_ids: HashSet<i64> = HashSet::new();
    let mut py_property_names: HashSet<&str> = HashSet::new();
    let mut py_setter_ids: HashSet<i64> = HashSet::new();
    let mut py_setter_names: HashSet<&str> = HashSet::new();
    let mut py_setter_owners: HashSet<(&str, &str)> = HashSet::new();
    for s in &symbols {
        if s.is_property() {
            py_property_ids.insert(s.id);
            py_property_names.insert(s.name());
        } else if s.is_setter() {
            py_setter_ids.insert(s.id);
            py_setter_names.insert(s.name());
            if let Some((owner, _)) = s
                .qualified_name()
                .rsplit_once_cc()
                .or_else(|| s.qualified_name().rsplit_once('.'))
            {
                let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
                if !owner_short.is_empty() {
                    py_setter_owners.insert((owner_short, s.name()));
                }
            }
        }
    }
    let mut py_plain_attr_names: HashSet<String> = HashSet::new();
    for (caller_qname, callee_name) in py_prop_sets {
        let owner_opt = caller_qname
            .split("::")
            .next()
            .filter(|_| caller_qname.contains("::"))
            .or_else(|| caller_qname.rsplit_once('.').map(|(o, _)| o));
        let has_setter_on_owner_or_base = if let Some(owner) = owner_opt {
            if py_setter_owners.contains(&(owner, callee_name.as_str())) {
                true
            } else {
                let mut found = false;
                let mut visited = HashSet::new();
                let mut q = std::collections::VecDeque::new();
                visited.insert(owner.to_string());
                q.push_back((owner.to_string(), 0usize));
                while let Some((cur, depth)) = q.pop_front() {
                    if depth >= 6 {
                        continue;
                    }
                    if let Some(bases) = supertypes_by_class.get(cur.as_str()) {
                        for b in bases {
                            if py_setter_owners.contains(&(*b, callee_name.as_str())) {
                                found = true;
                                break;
                            }
                            if visited.insert(b.to_string()) {
                                q.push_back((b.to_string(), depth + 1));
                            }
                        }
                    }
                    if found {
                        break;
                    }
                }
                found
            }
        } else {
            false
        };
        if !has_setter_on_owner_or_base {
            py_plain_attr_names.insert(callee_name);
        }
    }

    // =========================================================================
    // LAYER 2: Streamed Scoped Call Resolution (R-a: borrowed decode + 3-stage pipeline)
    // =========================================================================
    timer.mark("layer1b", &[]);
    // W6: overlap a non-blocking PASSIVE WAL checkpoint with Layer 2..3 + edge index builds.
    if let Some(ref db_path) = ckpt_db_path {
        let p = db_path.clone();
        *ckpt_handle = Some(std::thread::spawn(move || {
            GraphStore::checkpoint_passive_on_path(&p)
        }));
    }
    let mut all_target_fids: Vec<i64> = match scope {
        ResolveScope::Full { .. } => files.iter().map(|f| f.id).collect(),
        ResolveScope::Scoped { target_fids, .. } => target_fids.to_vec(),
    };
    all_target_fids.sort_unstable();
    all_target_fids.dedup();
    let is_full_mode = matches!(scope, ResolveScope::Full { .. });
    let l2_timed = timer.enabled();
    let l2_read_ns = std::sync::atomic::AtomicU64::new(0);
    let l2_resolve_ns = std::sync::atomic::AtomicU64::new(0);
    let mut l2_write_ns = 0u128;

    let path_rank: crate::graph::IdMap<u32> = {
        let mut by_path: Vec<(&str, i64)> = files.iter().map(|f| (f.path.as_str(), f.id)).collect();
        by_path.sort_unstable();
        by_path.iter().zip(0..).map(|(&(_, id), rank)| (id, rank)).collect()
    };
    let resolve_file_l2 =
        |file_id: &i64, call_blob: &[u8], bind_blob: &[u8], barrel_cache: &mut BarrelCache|
         -> Option<ResolvedFile> {
            let src_file = *file_by_id.get(file_id)?;
            let Ok(calls) = crate::callblob::calls_borrowed(call_blob) else {
                return None;
            };
            let mut decoded_fn_scopes: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
            if !bind_blob.is_empty() {
                let _ = crate::store::bindblob::decode_borrowed_into(
                    bind_blob,
                    &mut decoded_fn_scopes,
                );
            }
            let file_fn_scopes = (!decoded_fn_scopes.is_empty()).then_some(&decoded_fn_scopes);
            // Grown as edges resolve: most calls resolve to nothing, so one slot per call would
            // hold ~100 bytes per call for every file in flight.
            let mut edges: Vec<ResolvedEdge> = Vec::new();
            let mut results = CallResults::new();
            let mut edges_before = 0;
            let file_imports = imported_files.get(file_id);
            // The same in path order, for the lookups that go through them: a set of file ids has
            // another order in every fresh index, and so would the matches.
            let ordered_imports: std::cell::OnceCell<Vec<i64>> = std::cell::OnceCell::new();
            let imports_by_path = || -> Option<&Vec<i64>> {
                let set = file_imports?;
                Some(ordered_imports.get_or_init(|| {
                    let mut ids: Vec<i64> = set.iter().copied().collect();
                    ids.sort_unstable_by_key(|id| path_rank.get(id).copied());
                    ids
                }))
            };
            // Java, Kotlin: the return type of method `m` that `class` inherits, with `None` for the
            // type it is called on. Nothing when the nearest class that has `m` leaves the type open.
            let inherited_return = |class: &ResolverSymbol, m: &str| -> Option<Option<&str>> {
                let mut seen = vec![class.id];
                let mut next = 0;
                while next < seen.len() && seen.len() < 64 {
                    for &base in resolved_bases_by_sym_id.get(&seen[next]).into_iter().flatten() {
                        if seen.contains(&base) {
                            continue;
                        }
                        seen.push(base);
                        if methods_by_class_id.contains_key(&(base, m)) {
                            let key = (sym_by_id.get(&base)?.name(), m);
                            if fn_return_owner_conflicts.contains(&key) {
                                return None;
                            }
                            if returns_receiver.contains(&key) {
                                return Some(None);
                            }
                            return fn_return_type_by_owner.get(&key).map(|t| Some(*t));
                        }
                    }
                    next += 1;
                }
                None
            };
            // The class of that name, when there is one (of two copies of a source tree, the caller's).
            let only_class_named = |name: &str| -> Option<&ResolverSymbol> {
                let path = |c: &ResolverSymbol| file_by_id.get(&c.file_id).map_or("", |f| f.path.as_str());
                let mut classes: Vec<&ResolverSymbol> =
                    syms_by_name.get(name)?.iter().copied().filter(|c| is_class_like(c)).collect();
                let paths: Vec<&str> = classes.iter().map(|c| path(c)).collect();
                prefer_caller_tree(&mut classes, &src_file.path, &paths);
                match classes.as_slice() {
                    [class] => Some(*class),
                    _ => None,
                }
            };
            let recv_types = RecvTypes {
                field_type_by_owner: &field_type_by_owner,
                field_owner_conflicts: &field_owner_conflicts,
                field_types_by_name: &field_types_by_name,
                fn_return_type_by_owner: &fn_return_type_by_owner,
                fn_return_owner_conflicts: &fn_return_owner_conflicts,
                fn_return_types_by_name: &fn_return_types_by_name,
                class_bases: &class_bases,
                file_id: *file_id,
                file_imports,
                names_are_guesses: src_file.language == Language::Php,
                language: src_file.language,
                mixed_files: mixed_languages.then_some(&file_by_id),
                anc_cache: std::cell::RefCell::new(HashMap::new()),
            };
            // A Kotlin top-level function of file `id` named `name` is in scope here: same file or
            // package, or its package imported with `.*` or the name imported.
            let kotlin_fn_visible = |id: i64, name: &str| {
                id == *file_id
                    || kotlin_package.get(&id).is_some_and(|p| {
                        kotlin_package.get(file_id) == Some(p)
                            || kotlin_star_pkgs.get(file_id).is_some_and(|v| v.contains(p))
                            || kotlin_named_imports
                                .get(&(*file_id, *p))
                                .is_some_and(|v| v.iter().any(|n| &**n == name))
                    })
            };
            let extension_visible = |id: i64| {
                id == *file_id || file_imports.is_some_and(|set| set.contains(&id))
                    || match src_file.language {
                        Language::Swift => swift_targets.get(file_id) == swift_targets.get(&id),
                        Language::Kotlin => kotlin_package.get(file_id) == kotlin_package.get(&id),
                        _ => true,
                    }
            };
            let file_imp_binds = import_bindings.get(file_id);
            let mod_local_binds = module_bindings.get(file_id);
            // PHP: the file declaring class `name` in this file's namespace, unless a `use`
            // brings in a different class under that name.
            let php_same_namespace_file = |name: &str| -> Option<i64> {
                if file_imp_binds.is_some_and(|b| b.contains_key(name)) {
                    return None;
                }
                let ns = declared.get(file_id)?;
                php_classes
                    .get(format!("{ns}/{name}").as_str())
                    .copied()
                    .flatten()
                    .filter(|fid| fid != file_id)
            };
            let ignored_calls = if src_file.language == Language::Java {
                &java_ignored
            } else {
                &common_ignored
            };

            // Kotlin: the declaring files of what each callee name last resolved to in this file,
            // for the receiver types of its trailing lambdas (`apiKey("k") { validate { } }`).
            let mut kt_last_resolved: HashMap<&str, Vec<i64>> = HashMap::new();
            for (caller_qname_s, receiver_s, callee_name_s, line_val, arg_count, call_labels) in calls {
                settle_call(&mut results, &edges[edges_before..]);
                edges_before = edges.len();
                results.next();
                let caller_qname = &StrRef(caller_qname_s);
                // Set again below when this call resolves; a call that does not resolve (or leaves
                // by an early path) must not keep an earlier same-named call's targets.
                if src_file.language == Language::Kotlin {
                    kt_last_resolved.remove(callee_name_s);
                }
                // PHP marks `$this->x()` receivers as `x()`: a call result, typed only by `x`'s
                // return type. Strip the marker so every other rule sees the plain name.
                // Other languages keep their receivers as parsed (`base()` in Rust).
                let is_php = src_file.language == Language::Php;
                // PHP marks `redirect()->m()` receivers as `@fncall:redirect`: a plain function's result.
                let recv_fn_call = receiver_s.filter(|_| is_php).and_then(|r| r.strip_prefix("@fncall:"));
                let receiver_s = recv_fn_call.or(receiver_s);
                // Ruby `@rbself`: a receiver name that is no local (`scope.x`), a call on `self`
                // resolved on the caller's class and its ancestors only.
                // Kotlin `a shr b`: an infix call whose receiver type the parser does not know.
                // Only the Kotlin extension tier below resolves it.
                let kt_infix =
                    src_file.language == Language::Kotlin && receiver_s == Some("@infix");
                let receiver_s = if kt_infix { None } else { receiver_s };
                // Kotlin `@kl:param,routing`: a bare call inside the trailing lambdas of those
                // callees, whose lambda receivers are implicit receivers of the call.
                let kt_lambdas = receiver_s
                    .filter(|_| src_file.language == Language::Kotlin)
                    .and_then(|r| r.strip_prefix("@kl:"));
                let receiver_s = if kt_lambdas.is_some() { None } else { receiver_s };
                // Java `@anon:T`: a bare call inside `new T() { .. }`, resolved on `T` and its
                // ancestors first, then as any bare call.
                let java_anon = receiver_s
                    .filter(|_| src_file.language == Language::Java)
                    .and_then(|r| r.strip_prefix("@anon:"));
                let receiver_s = if java_anon.is_some() { None } else { receiver_s };
                let rb_self_only =
                    src_file.language == Language::Ruby && receiver_s == Some("@rbself");
                let receiver_s = if rb_self_only { None } else { receiver_s };
                // Ruby `@new:Gem` (`Gem::Version.new`), C# and Java `@new:Outer` (`new Outer.Inner()`):
                // a constructor call whose class sits under that namespace or class.
                let (receiver_s, rb_new_ns) = match receiver_s {
                    Some(r)
                        if matches!(src_file.language, Language::Ruby | Language::CSharp | Language::Java)
                            && r.starts_with("@new:") =>
                    {
                        (Some("@new"), Some(&r["@new:".len()..]))
                    }
                    other => (other, None),
                };
                // `super@Base`: `super` in an anonymous class that extends `Base`.
                let anon_super = receiver_s.and_then(|r| r.strip_prefix("super@"));
                // Swift closure parameters (`{ result in result.check(..) }`): `@clt:<Type>:<name>`
                // or `@cl:<callee>:<i>:<name>`, typed by the closure `callee` takes.
                let (receiver_s, closure_ty): (Option<&str>, Option<(String, TySource)>) =
                    match receiver_s.filter(|_| src_file.language == Language::Swift || anon_super.is_some()) {
                        Some(_) if anon_super.is_some() => {
                            let base = anon_super.filter(|ty| !ty.is_empty());
                            (Some("@super"), base.map(|ty| (ty.to_string(), TySource::Hierarchy)))
                        }
                        Some(r) if r.starts_with("@clt:") => {
                            let (ty, name) = r["@clt:".len()..].split_once(':').unwrap_or(("", r));
                            (Some(name), (!ty.is_empty()).then(|| (ty.to_string(), TySource::Hierarchy)))
                        }
                        Some(r) if r.starts_with("@cl:") => {
                            let mut it = r["@cl:".len()..].splitn(3, ':');
                            let (callee, idx, name) = (it.next(), it.next(), it.next());
                            let ty = callee.zip(idx.and_then(|i| i.parse::<usize>().ok())).and_then(|(c, i)| {
                                let mut found: Option<&str> = None;
                                for d in syms_by_name.get(c).into_iter().flatten() {
                                    let Some(t) = swift_sigs
                                        .get(&d.id)
                                        .and_then(|sig| crate::swift_args::closure_param_type(sig, i))
                                    else {
                                        continue;
                                    };
                                    match found {
                                        None => found = Some(t),
                                        Some(f) if f != t => return None,
                                        _ => {}
                                    }
                                }
                                found.map(|t| (t.to_string(), TySource::Scoped))
                            });
                            (name.or(Some(r)), ty)
                        }
                        _ => (receiver_s, None),
                    };
                // Java marks `x.builder().m()` receivers the same way (`builder()`), and Rust does when
                // the function also has a variable of that name.
                let recv_is_call = recv_fn_call.is_some()
                    || (is_php || matches!(src_file.language, Language::Java | Language::CSharp | Language::Kotlin | Language::Rust))
                        && receiver_s.is_some_and(|r| r.len() > 2 && r.ends_with("()"));
                // PHP marks `(new X(...))->m()` receivers as `new X`: an instance of `X`, not `X::m()`.
                let recv_new_obj = receiver_s.filter(|_| is_php).and_then(|r| r.strip_prefix("new "));
                let receiver = receiver_s
                    .map(|r| match recv_new_obj {
                        Some(ty) => ty,
                        None if recv_is_call && recv_fn_call.is_none() => &r[..r.len() - 2],
                        None => r,
                    })
                    .map(StrRef);
                let callee_name = &StrRef(callee_name_s);
                let line = &line_val;
                // No file can use another file's private member, however the receiver was typed.
                let closed_here = |dst: &ResolverSymbol| dst.file_private && dst.file_id != *file_id;
                let src_sym = {
                    let direct = sym_by_file_qname.get(&(*file_id, caller_qname.as_str())).copied();
                    match direct {
                        Some(s) if s.start_line <= *line && *line <= s.end_line => Some(s),
                        other => {
                            let short = caller_qname
                                .rsplit_cc()
                                .next()
                                .unwrap_or(caller_qname.as_str());
                            syms_by_file_name
                                .get(&(*file_id, short))
                                .and_then(|list| {
                                    list.iter().copied().find(|s| {
                                        s.qualified_name() == caller_qname.as_str()
                                            && s.start_line <= *line
                                            && *line <= s.end_line
                                    })
                                })
                                .or_else(|| {
                                    swift_props
                                        .get(&(*file_id, caller_qname.as_str()))?
                                        .iter()
                                        .copied()
                                        .find(|s| s.start_line <= *line && *line <= s.end_line)
                                })
                                .or(other)
                        }
                    }
                };
                let src_sym_id = src_sym.map(|s| s.id);
                let src_is_test = src_file.is_test || src_sym.map(|s| s.is_test).unwrap_or(false);
                // For `this`/`super`/class-owner inference, strip trailing `@nested` segments so
                // `Svc::run::helper` resolves class owner `Svc` just like `Svc::run`.
                let owner_caller: &str = {
                    let mut cur = caller_qname.as_str();
                    while let Some(sym) = sym_by_file_qname.get(&(*file_id, cur)).copied() {
                        if !sym.is_nested_local() {
                            break;
                        }
                        if let Some((parent, _)) = cur.rsplit_once_cc() {
                            cur = parent;
                        } else {
                            break;
                        }
                    }
                    cur
                };
                let fn_local_binds = file_fn_scopes.and_then(|m| m.get(caller_qname.as_str()));
                let lookup_local_bind = |var: &str| -> Option<&str> {
                    if let Some(&v) = fn_local_binds.and_then(|m| m.get(var)) {
                        return Some(v);
                    }
                    if let Some(scopes) = file_fn_scopes {
                        let mut cur: &str = caller_qname.as_str();
                        while let Some((parent, _)) = cur.rsplit_once_cc() {
                            if let Some(&v) = scopes.get(parent).and_then(|m| m.get(var)) {
                                return Some(v);
                            }
                            cur = parent;
                        }
                    }
                    mod_local_binds.and_then(|m| m.get(var))
                };
                // Receiver / value-type lookups: like `lookup_local_bind`, but destructuring-pattern
                // locals (`@destr:`, `@param:`, `@local:pattern`) are transparent (the walk continues
                // to enclosing scopes), so
                // `x.foo()` resolves exactly as it did before destructured names were recorded.
                let lookup_recv_bind = |var: &str| -> Option<&str> {
                    let keep = |v: &str| {
                        !v.starts_with("@destr:")
                            && !v.starts_with("@param:")
                            && v != crate::parser::TS_PATTERN_LOCAL_TAG
                    };
                    if let Some(&v) = fn_local_binds
                        .and_then(|m| m.get(var))
                        .filter(|&&v| keep(v))
                    {
                        return Some(v);
                    }
                    if let Some(scopes) = file_fn_scopes {
                        let mut cur: &str = caller_qname.as_str();
                        while let Some((parent, _)) = cur.rsplit_once_cc() {
                            if let Some(&v) = scopes
                                .get(parent)
                                .and_then(|m| m.get(var))
                                .filter(|&&v| keep(v))
                            {
                                return Some(v);
                            }
                            cur = parent;
                        }
                    }
                    mod_local_binds
                        .and_then(|m| m.get(var))
                        .filter(|&v| keep(v))
                };
                // `true` when `var` is bound in the caller's function scope (or an enclosing one),
                // i.e. NOT only at module level.
                let is_fn_scope_bound = |var: &str| -> bool {
                    if fn_local_binds.map(|m| m.contains_key(var)).unwrap_or(false) {
                        return true;
                    }
                    if let Some(scopes) = file_fn_scopes {
                        let mut cur: &str = caller_qname.as_str();
                        while let Some((parent, _)) = cur.rsplit_once_cc() {
                            if scopes.get(parent).map(|m| m.contains_key(var)).unwrap_or(false) {
                                return true;
                            }
                            cur = parent;
                        }
                    }
                    false
                };

        // Walk exact resolved base `sym_id`s (BFS up to depth 6, returning matches at first matching depth)
        let resolve_method_in_base_ids = |start_cls_id: i64, meth_name: &str| -> Vec<&ResolverSymbol> {
            let mut visited: HashSet<i64> = HashSet::new();
            let mut queue: std::collections::VecDeque<(i64, usize)> =
                std::collections::VecDeque::new();
            visited.insert(start_cls_id);
            queue.push_back((start_cls_id, 0));
            let mut found: Vec<&ResolverSymbol> = Vec::new();
            let mut found_depth: Option<usize> = None;
            while let Some((cur_id, depth)) = queue.pop_front() {
                if let Some(fd) = found_depth {
                    if depth >= fd {
                        break;
                    }
                }
                if depth >= 6 {
                    continue;
                }
                if let Some(bases) = resolved_bases_by_sym_id.get(&cur_id) {
                    for &base_id in bases {
                        if !visited.insert(base_id) {
                            continue;
                        }
                        if let Some(mlist) =
                            methods_by_class_id.get(&(base_id, meth_name))
                        {
                            for m in mlist {
                                if !found.iter().any(|x| x.id == m.id) {
                                    found.push(*m);
                                    found_depth = Some(depth + 1);
                                }
                            }
                        }
                        if found_depth.is_none() {
                            queue.push_back((base_id, depth + 1));
                        }
                    }
                }
            }
            found
        };

        // Dedicated path for `@new` constructor calls (`new Type(...)`, C++/Java/C#/PHP/JS):
        // resolve to constructor (`Type::Type` / `Type::__construct` / `Type::initialize` / `Type::constructor`)
        // filtered by arity where available, AND link to the Class/Struct (or JS constructor Function).
        if receiver.as_deref() == Some("@new") {
            // Kotlin: `Deflater(nowrap = true)` inside a class that declares `fun Deflater(..)`
            // calls that member, which shadows the class's constructor.
            if src_file.language == Language::Kotlin && !owner_caller.is_empty() {
                let member: Vec<&ResolverSymbol> = syms_by_file_name
                    .get(&(*file_id, callee_name.as_str()))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| {
                        s.kind == SymbolKind::Method
                            && Some(s.id) != src_sym_id
                            // A secondary constructor (`Segment::Segment`) is not such a member.
                            && s.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                                o.rsplit_cc().next() != Some(callee_name.as_str())
                                    && (owner_caller == o
                                        || owner_caller.strip_prefix(o).is_some_and(|r| r.starts_with("::")))
                            })
                            && arg_count.map_or(true, |k| s.matches_arity(k))
                    })
                    .collect();
                if member.len() == 1 {
                    edges.push(ResolvedEdge {
                        src_file_id: *file_id,
                        dst_file_id: member[0].file_id,
                        src_symbol_id: src_sym_id,
                        dst_symbol_id: Some(member[0].id),
                        kind: EdgeKind::Calls,
                        weight: 0.9,
                        line: Some(*line),
                        detail: Cow::Borrowed("self_method"),
                    });
                    continue;
                }
            }
            let mut rb_new_ns = rb_new_ns;
            if let Some(outer) = rb_new_ns.filter(|_| src_file.language == Language::Java) {
                let nested = format!("{outer}::{callee_name}");
                let declared = syms_by_name.get(callee_name.as_str()).into_iter().flatten().any(|s| {
                    s.qualified_name().strip_suffix(nested.as_str()).is_some_and(|q| q.is_empty() || q.ends_with("::"))
                });
                if !declared && !known_class_names.contains(outer) {
                    results.set(CallResult::Outside);
                    continue;
                }
                // `Outer` gets the class from its own base.
                if !declared {
                    rb_new_ns = None;
                }
            }
            // A Swift nested type (`Outer.Version`) is named bare only inside `Outer` or an
            // extension of it; elsewhere a bare `Version(...)` is another type.
            let swift_nested_visible = |s: &ResolverSymbol| {
                src_file.language != Language::Swift
                    || s.qualified_name().rsplit_once_cc().is_none_or(|(outer, _)| {
                        owner_caller == outer
                            || owner_caller
                                .strip_prefix(outer)
                                .is_some_and(|rest| rest.starts_with("::"))
                    })
            };
            let in_rb_ns = |s: &&ResolverSymbol| {
                rb_new_ns.is_none_or(|ns| {
                    let qn = s.qualified_name();
                    // C# names carry no namespace: the outer segment of an alias target may be
                    // one, so a top-level type fits too.
                    if src_file.language == Language::CSharp && qn == callee_name.as_str() {
                        return true;
                    }
                    qn.strip_suffix(callee_name.as_str())
                        .and_then(|head| head.strip_suffix("::"))
                        .is_some_and(|head| {
                            head == ns || head.ends_with(&format!("::{ns}"))
                        })
                })
            };
            let is_ctor_target = |s: &&ResolverSymbol| {
                in_rb_ns(s)
                    && (matches!(s.kind, SymbolKind::Class | SymbolKind::Struct)
                    || (src_file.language == Language::Swift && s.kind == SymbolKind::Enum)
                    || (matches!(
                        src_file.language,
                        Language::JavaScript
                            | Language::TypeScript
                            | Language::Tsx
                            | Language::Kotlin
                            | Language::Swift
                    ) && s.kind == SymbolKind::Function))
                    && swift_nested_visible(s)
                    && !closed_here(s)
            };
            let ctor_method_name: Option<&str> = match src_file.language {
                Language::Php => Some("__construct"),
                Language::Ruby => Some("initialize"),
                Language::Swift => Some("init"),
                Language::Cpp | Language::C | Language::Java | Language::CSharp | Language::Kotlin => {
                    Some(callee_name.as_str())
                }
                _ => None,
            };
            let mut class_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            let mut ctor_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();

            // 1. Same-file class/constructor
            if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                for s in list {
                    if is_ctor_target(s) {
                        class_hits.push((*s, 0.94, "new_same_file"));
                    }
                }
            }
            // Tests and closures reuse a class name in sibling scopes (`test('a', () => {
            // class Mock {}; new Mock() })`). The one declared earlier inside the calling
            // scope wins.
            if matches!(
                src_file.language,
                Language::JavaScript | Language::TypeScript | Language::Tsx
            ) && class_hits.len() > 1
            {
                if let Some(caller) = src_sym {
                    // Whole lines only: minified bundles put every scope on one line.
                    let inside = |s: &ResolverSymbol| {
                        caller.start_line < s.start_line && s.end_line < *line
                    };
                    if class_hits.iter().filter(|(s, _, _)| inside(s)).count() == 1 {
                        class_hits.retain(|(s, _, _)| inside(s));
                    }
                }
            }
            // Bundlers reuse short constructor names in independent closures. A file
            // match alone cannot distinguish them. Prefer an explicit local binding.
            if src_file.language == Language::JavaScript && class_hits.len() > 1 {
                if let Some(target) = lookup_local_bind(callee_name)
                    .and_then(|binding| binding.strip_prefix("@fn:"))
                {
                    class_hits.retain(|(s, _, _)| s.qualified_name() == target);
                }
                if class_hits.len() != 1 {
                    results.set(CallResult::NotVisible);
                    continue;
                }
            }
            // 1b. Explicit imported binding (`const Em = require('./emitter'); new Em()` or aliased import)
            if class_hits.is_empty() {
                if let Some((dst_fid, orig_opt)) =
                    file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
                {
                    let lookup = orig_opt.as_deref().unwrap_or(callee_name.as_str());
                    if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        lookup,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(s) = sym_by_id.get(&rsid) {
                            if is_ctor_target(s) {
                                class_hits.push((*s, 0.92, "new_imported"));
                            }
                        }
                    }
                    if class_hits.is_empty() {
                        if let Some(list) = syms_by_file_name.get(&(dst_fid, lookup)) {
                            for s in list {
                                if is_ctor_target(s) {
                                    class_hits.push((*s, 0.92, "new_imported"));
                                }
                            }
                        }
                    }
                }
            }
            // `import java.io.IOException;`: the call constructs that class, not a repo one.
            let library_class = library_names.contains(&(*file_id, callee_name.as_str()));
            // 1c. PHP: a class of the file's own namespace needs no `use`.
            if class_hits.is_empty() && src_file.language == Language::Php && !library_class {
                if let Some(fid) = php_same_namespace_file(callee_name.as_str()) {
                    if let Some(list) = syms_by_file_name.get(&(fid, callee_name.as_str())) {
                        for s in list {
                            if is_ctor_target(s) {
                                class_hits.push((*s, 0.92, "new_imported"));
                            }
                        }
                    }
                }
            }
            // 2. Imported files (and Java same-package siblings). Not PHP: a `use` names one
            // class (bound in 1b), and another imported file's same-named class is either
            // imported under an alias or not imported at all.
            if class_hits.is_empty() && src_file.language != Language::Php && !library_class {
                if let Some(imps) = imports_by_path() {
                    for dst_fid in imps {
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                        {
                            for s in list {
                                // TS constructs classes only: an unbound `new Response(..)` is
                                // the Web API class, not an imported module's function.
                                if is_ctor_target(s)
                                    && (s.kind == SymbolKind::Class
                                        || !matches!(
                                            src_file.language,
                                            Language::TypeScript | Language::Tsx
                                        ))
                                {
                                    class_hits.push((*s, 0.90, "new_imported"));
                                }
                            }
                        }
                    }
                }
            }
            // Kotlin multiplatform: a class in a source set of another platform family is not
            // visible (a `nix` file never sees a `jvm` class of its package).
            if src_file.language == Language::Kotlin && !class_hits.is_empty() {
                class_hits.retain(|(s, _, _)| {
                    file_by_id
                        .get(&s.file_id)
                        .is_none_or(|f| kotlin_platforms_compatible(&src_file.path, &f.path))
                });
            }
            if class_hits.is_empty() && src_file.language == Language::Java && !library_class {
                let sd = parent_dir(&src_file.path);
                if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                    for s in all_hits {
                        if is_ctor_target(s)
                            && file_by_id.get(&s.file_id).is_some_and(|f| {
                                f.language == Language::Java && parent_dir(&f.path) == sd
                            })
                        {
                            class_hits.push((*s, 0.90, "new_same_package"));
                        }
                    }
                    // The same package in another source folder (`src/test/java` and `src/main/java`).
                    if class_hits.is_empty() {
                        let package = java_package_dir(&src_file.path);
                        let path_of = |s: &ResolverSymbol| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str());
                        let mut found: Vec<&ResolverSymbol> = all_hits
                            .iter()
                            .copied()
                            .filter(|s| {
                                is_ctor_target(s)
                                    && (rb_new_ns.is_some() || s.qualified_name() == s.name())
                                    && path_of(s).ends_with(".java")
                                    && java_package_dir(path_of(s)) == package
                            })
                            .collect();
                        let paths: Vec<&str> = found.iter().map(|s| path_of(s)).collect();
                        prefer_caller_tree(&mut found, &src_file.path, &paths);
                        if let [only] = found.as_slice() {
                            class_hits.push((*only, 0.90, "new_same_package"));
                        }
                    }
                }
            }
            // 3. Unique repo-wide compatible type
            if class_hits.is_empty() && !library_class {
                if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                    let compat: Vec<&ResolverSymbol> = all_hits
                        .iter()
                        .copied()
                        .filter(|s| {
                            is_ctor_target(s)
                                && !hidden_from_global(src_file, s)
                                // TS constructs classes only: an unbound `new Response(..)` is
                                // the Web API class, not a repo's `const Response = (..) => ..`.
                                && (s.kind == SymbolKind::Class
                                    || !matches!(
                                        src_file.language,
                                        Language::TypeScript | Language::Tsx
                                    ))
                                // A class declared in another test file (in its `describe(..)`
                                // callback, or exported to tests that import it) is not a
                                // global of this module.
                                && !(s.file_id != src_file.id
                                    && matches!(
                                        src_file.language,
                                        Language::TypeScript | Language::Tsx | Language::JavaScript
                                    )
                                    && (file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)
                                        || s.qualified_name().split("::").any(|seg| {
                                            seg.starts_with("describe:")
                                                || seg.starts_with("it(")
                                                || seg.starts_with("test(")
                                        })))
                                && file_by_id.get(&s.file_id).is_some_and(|df| {
                                    languages_compatible(src_file.language, df.language)
                                        && (src_file.language != Language::Kotlin
                                            || kotlin_platforms_compatible(&src_file.path, &df.path))
                                })
                        })
                        .collect();
                    let prod: Vec<&ResolverSymbol> = compat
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
                    let eff = if !prod.is_empty() { prod } else { compat };
                    if eff.len() == 1 {
                        class_hits.push((eff[0], 0.82, "new_global"));
                    }
                }
            }

            // Inside `Config`, a bare `Version` is `Config.Version`: the innermost enclosing
            // type's nested type shadows outer and top-level ones.
            if src_file.language == Language::Swift && class_hits.len() > 1 {
                let depth = |d: &ResolverSymbol| {
                    d.qualified_name()
                        .rsplit_once_cc()
                        .filter(|(outer, _)| {
                            owner_caller == *outer
                                || owner_caller
                                    .strip_prefix(outer)
                                    .is_some_and(|rest| rest.starts_with("::"))
                        })
                        .map_or(0, |(outer, _)| outer.len())
                };
                let best = class_hits.iter().map(|(d, _, _)| depth(d)).max().unwrap_or(0);
                if best > 0 {
                    class_hits.retain(|(d, _, _)| depth(d) == best);
                }
            }
            // A capitalized Swift function (`XCTAssertEqual(a, b)`) is a call like any other: its
            // overloads must fit the arguments.
            if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
                if class_hits.iter().any(|(s, _, _)| swift_sigs.contains_key(&s.id)) {
                    swift_pick_overloads(&mut class_hits, call, &swift_sigs, &swift_targets);
                }
            }
            // Look up explicit constructor method on each resolved class (or up its superclass chain)
            if let Some(cm) = ctor_method_name {
                for &(cls, w, reason) in &class_hits {
                    if src_file.language == Language::Swift {
                        // Keep the type edge and choose the init whose parameter labels fit
                        // the call. Without labels, only when the type and its extensions
                        // agree on one init.
                        if let Some(inits) = syms_by_type_method.get(&(cls.name(), cm)) {
                            let visible: Vec<&ResolverSymbol> = inits.iter().copied().filter(|s| {
                                s.kind == SymbolKind::Method
                                    && swift_targets.contains_key(&s.file_id)
                                    && (swift_targets.get(&s.file_id) == swift_targets.get(&cls.file_id)
                                        || extension_visible(s.file_id))
                                    && s.qualified_name().rsplit_once_cc()
                                        .is_some_and(|(owner, _)| owner == cls.qualified_name())
                            }).collect();
                            match call_labels {
                                Some(call) => {
                                    let mut fit: Vec<(&ResolverSymbol, f64, &'static str)> =
                                        visible.into_iter().map(|s| (s, w, reason)).collect();
                                    swift_pick_overloads(&mut fit, call, &swift_sigs, &swift_targets);
                                    ctor_hits.extend(fit);
                                }
                                None => {
                                    if let [init] = visible.as_slice() {
                                        ctor_hits.push((*init, w, reason));
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if !matches!(cls.kind, SymbolKind::Class | SymbolKind::Struct) {
                        continue;
                    }
                    let mut found_for_cls = false;
                    if let Some(list) = syms_by_file_name.get(&(cls.file_id, cm)) {
                        for s in list {
                            if s.kind == SymbolKind::Method
                                && s.qualified_name()
                                    .rsplit_once_cc()
                                    .is_some_and(|(o, _)| {
                                        o == cls.qualified_name()
                                            || o.rsplit_cc().next() == Some(cls.name())
                                    })
                                && arg_count.map_or(true, |k| s.matches_arity(k))
                            {
                                ctor_hits.push((*s, w, reason));
                                found_for_cls = true;
                            }
                        }
                    }
                    if !found_for_cls {
                        for anc_ctor in resolve_method_in_base_ids(cls.id, cm) {
                            if arg_count.map_or(true, |k| anc_ctor.matches_arity(k)) {
                                ctor_hits.push((anc_ctor, w - 0.04, "new_inherited_ctor"));
                            }
                        }
                    }
                }
            }

            for (dst, weight, reason) in ctor_hits {
                if Some(dst.id) == src_sym_id || closed_here(dst) {
                    continue;
                }
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Calls,
                    weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
            }
            // A Swift type body building its own type (`static var x: Self { self.init() }`)
            // is a construction site like any other, not recursion.
            let src_is_type_body = src_file.language == Language::Swift
                && src_sym.is_some_and(|s| {
                    matches!(s.kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum)
                });
            for (dst, weight, reason) in class_hits {
                if Some(dst.id) == src_sym_id && !src_is_type_body {
                    continue;
                }
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Calls,
                    weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
            }
            let declared = known_class_names.contains(callee_name.as_str());
            results.set(if declared { CallResult::NotVisible } else { CallResult::Outside });
            continue;
        }

        // Dedicated path for `@super_ctor` (`super(...)` in Java / `: base(...)` in C#):
        // resolve to base class constructor matching arity.
        if receiver.as_deref() == Some("@super_ctor") {
            if let Some((owner, _)) = owner_caller
                .rsplit_once_cc()
                .or_else(|| owner_caller.rsplit_once('.'))
            {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    if let Some(bases) = resolved_bases_by_sym_id.get(&cls.id) {
                        for &base_id in bases {
                            let Some(base_cls) = sym_by_id.get(&base_id) else {
                                continue;
                            };
                            let ctor_key = match src_file.language {
                                Language::Php => "__construct",
                                Language::Swift => "init",
                                _ => base_cls.name(),
                            };
                            if let Some(ctors) =
                                methods_by_class_id.get(&(base_id, ctor_key))
                            {
                                let mut picked: Vec<(&ResolverSymbol, f64, &'static str)> =
                                    ctors.iter().filter(|s| !closed_here(s)).map(|s| (*s, 0.94, "super_ctor")).collect();
                                if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
                                    swift_pick_overloads(&mut picked, call, &swift_sigs, &swift_targets);
                                }
                                for (dst, weight, reason) in picked {
                                    if arg_count.map_or(true, |k| dst.matches_arity(k))
                                        && Some(dst.id) != src_sym_id
                                    {
                                        edges.push(ResolvedEdge {
                                            src_file_id: *file_id,
                                            dst_file_id: dst.file_id,
                                            src_symbol_id: src_sym_id,
                                            dst_symbol_id: Some(dst.id),
                                            kind: EdgeKind::Calls,
                                            weight,
                                            line: Some(*line),
                                            detail: Cow::Borrowed(reason),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            results.set(CallResult::NoMember);
            continue;
        }

        // Swift `.foo(...)`: a static member or enum case of the contextual type. `@implicit:T`
        // when the code names the type (`let x: T = .foo()`); otherwise, or when `T` has no
        // such member here, the one static member or enum case called `foo` among the repo's
        // Swift types, if there is only one.
        if let Some(hint) = receiver.as_deref().and_then(|r| r.strip_prefix("@implicit")) {
            let hint = hint.strip_prefix(':');
            // `.init(path: p, line: 1)` with no named contextual type: the initializers whose
            // labels fit the call, when they all belong to one type.
            if callee_name.as_str() == "init" && hint.is_none() {
                let Some(call) = call_labels else {
                    results.set(CallResult::NoType);
                    continue;
                };
                let first = call.trim_start_matches('^').split(',').next().unwrap_or("");
                let first = first.split(':').next().unwrap_or("");
                if first.is_empty() || first == "_" || first == "{" {
                    results.set(CallResult::NoType);
                    continue;
                }
                let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = swift_inits_by_label
                    .get(first)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| {
                        Some(s.id) != src_sym_id
                            && !closed_here(s)
                            && (src_is_test
                                || !(s.is_test || file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)))
                    })
                    .map(|s| (s, 0.75, "implicit_init"))
                    .collect();
                swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
                // The caller's own module first.
                if hits.iter().any(|(s, _, _)| swift_targets.get(&s.file_id) == swift_targets.get(file_id)) {
                    hits.retain(|(s, _, _)| swift_targets.get(&s.file_id) == swift_targets.get(file_id));
                }
                fn owner(s: &ResolverSymbol) -> Option<&str> {
                    s.qualified_name().rsplit_once_cc().map(|(o, _)| o)
                }
                let one_type = hits.first().and_then(|(s, _, _)| {
                    let o = owner(s)?;
                    let f = s.file_id;
                    hits.iter()
                        .all(|(h, _, _)| owner(h) == Some(o) && swift_targets.get(&h.file_id) == swift_targets.get(&f))
                        .then_some((o, f))
                });
                if let Some((owner_q, owner_fid)) = one_type {
                    let mut dsts: Vec<&ResolverSymbol> = hits.iter().map(|(s, _, _)| *s).collect();
                    if let Some(ty) = sym_by_file_qname.get(&(owner_fid, owner_q)) {
                        if is_class_like(ty) {
                            dsts.push(*ty);
                        }
                    }
                    for dst in dsts {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::Calls,
                            weight: 0.75,
                            line: Some(*line),
                            detail: Cow::Borrowed("implicit_init"),
                        });
                    }
                }
                results.set(CallResult::NoType);
                continue;
            }
            let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = syms_by_name
                .get(callee_name.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| {
                    s.kind == SymbolKind::Method
                        && swift_sigs
                            .get(&s.id)
                            .is_some_and(|g| g.bits & crate::swift_args::S_STATIC != 0)
                })
                .chain(swift_enum_cases.get(callee_name.as_str()).into_iter().flatten().copied())
                .filter(|s| {
                    swift_targets.contains_key(&s.file_id)
                        && Some(s.id) != src_sym_id
                        && (src_is_test
                            || !(s.is_test
                                || file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)))
                })
                .map(|s| (s, 0.80, "implicit_member"))
                .collect();
            if let Some(ty) = hint {
                let owned_by = |s: &ResolverSymbol| {
                    s.qualified_name()
                        .rsplit_once_cc()
                        .is_some_and(|(owner, _)| owner.rsplit_cc().next() == Some(ty))
                };
                if hits.iter().any(|(s, _, _)| owned_by(s)) {
                    hits.retain(|(s, _, _)| owned_by(s));
                    for h in hits.iter_mut() {
                        h.1 = 0.92;
                    }
                }
            }
            if let Some(call) = call_labels {
                swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
            }
            if let [(dst, weight, reason)] = hits.as_slice() {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Calls,
                    weight: *weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
            }
            results.set(CallResult::NoType);
            continue;
        }

        // Dedicated path for `@type` references (Rust struct literals, enum/variant patterns,
        // type annotations, GPUI action handlers) -> resolve ONLY against type/const definitions
        // and emit `EdgeKind::References` (never polluting function calls or unresolved_same_name!).
        if receiver.as_deref() == Some("@type") {
            let is_type_sym = |s: &&ResolverSymbol| {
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
            let mut type_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            // 1. Explicit imported symbol binding
            if let Some(binds) = file_imp_binds {
                if let Some((dst_fid, orig_name)) = binds.get(callee_name.as_str()) {
                    let target_name = orig_name.as_deref().unwrap_or(callee_name);
                    if let Some(list) = syms_by_file_name.get(&(dst_fid, target_name)) {
                        for dst in list.iter().filter(|s| is_type_sym(s)) {
                            type_hits.push((*dst, 0.98, "imported_type_ref"));
                        }
                    }
                }
            }
            // 2. Same-file type definition
            if type_hits.is_empty() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                    for dst in list.iter().filter(|s| is_type_sym(s)) {
                        if Some(dst.id) != src_sym_id
                            && !(*line >= dst.start_line && *line <= dst.end_line)
                        {
                            type_hits.push((*dst, 0.92, "same_file_type_ref"));
                        }
                    }
                }
            }
            // 2b. PHP: a type of the file's own namespace needs no `use`.
            if type_hits.is_empty() && src_file.language == Language::Php {
                if let Some(fid) = php_same_namespace_file(callee_name.as_str()) {
                    if let Some(list) = syms_by_file_name.get(&(fid, callee_name.as_str())) {
                        for dst in list.iter().filter(|s| is_type_sym(s)) {
                            type_hits.push((*dst, 0.92, "imported_type_ref"));
                        }
                    }
                }
            }
            // 3. Imported file type definition (handles `use crate::foo::*;`). Not PHP, whose
            // `use` names one type (bound in 1); see the `@new` rule.
            if type_hits.is_empty() && src_file.language != Language::Php {
                if let Some(imps) = imports_by_path() {
                    let mut hits: Vec<&ResolverSymbol> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str())) {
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
                if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                    let prod_types: Vec<&ResolverSymbol> = all_hits
                        .iter()
                        .copied()
                        .filter(|s| {
                            is_type_sym(&s)
                                && !s.is_test
                                && file_by_id
                                    .get(&s.file_id)
                                    .map(|f| {
                                        !f.is_test
                                            && languages_compatible(src_file.language, f.language)
                                            && (src_file.language != Language::Rust
                                                || rust_ws.can_reach(&src_file.path, &f.path, src_is_test))
                                    })
                                    .unwrap_or(false)
                        })
                        .collect();
                    let exported_types: Vec<&ResolverSymbol> = prod_types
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
                        // ES-module visibility gate (removal only, after the ambiguity choice):
                        // a non-exported class of another ES module cannot be named here.
                        if Some(dst.id) != src_sym_id
                            && !(dst.file_id == *file_id
                                && *line >= dst.start_line
                                && *line <= dst.end_line)
                            && !hidden_from_global(src_file, dst)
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
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::References,
                    weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_type_ref"),
                        });
                    }
                }
            }
            results.set(CallResult::Reference);
            continue;
        }

        // Dedicated path for Python `@property` / `@cached_property` and TypeScript `get x()` reads (`@prop:<recv>`)
        // and setter writes (`@prop_set:<recv>`).
        // Emits `EdgeKind::References` (never polluting normal function/method calls).
        if let Some(prop_recv_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@prop:")) {
            if !py_property_names.contains(callee_name.as_str()) {
                results.set(CallResult::Reference);
                continue;
            }
            let prop_recv = prop_recv_raw
                .trim()
                .trim_start_lit("self.")
                .trim_start_lit("cls.")
                .trim_start_lit("this.");
            let prop_tail = prop_recv.rsplit('.').next().unwrap_or(prop_recv);
            let mut prop_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            let mut prop_known_external = false;

            let caller_owner = owner_caller
                .split("::")
                .next()
                .filter(|_| owner_caller.contains("::"))
                .or_else(|| owner_caller.rsplit_once('.').map(|(o, _)| o))
                .map(|o| o.to_string());

            if prop_recv_raw == "self" || prop_recv_raw == "cls" || prop_recv_raw == "this" {
                if let Some(owner) = caller_owner.as_deref() {
                    // Use `syms_by_type_method` (multi-value) so a `@<name>.setter` / `set x()` with the same
                    // qualified name never masks the getter!
                    if let Some(list) =
                        syms_by_type_method.get(&(owner, callee_name.as_str()))
                    {
                        for dst in list {
                            if dst.file_id == *file_id && py_property_ids.contains(&dst.id) {
                                prop_hits.push((*dst, 0.96, "py_property_self"));
                            }
                        }
                    }
                    if prop_hits.is_empty() {
                        for dst in resolve_in_ancestors(
                            owner,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            if py_property_ids.contains(&dst.id) {
                                prop_hits.push((dst, 0.92, "py_property_inherited_self"));
                            }
                        }
                    }
                }
            } else {
                let resolve_fn_ret = |fname: &str| -> Option<String> {
                    recv_types.ret(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
                };
                let resolve_field_ty = |fname: &str| -> Option<String> {
                    recv_types.field(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
                };
                let raw_local_bind = lookup_recv_bind(prop_tail);
                if raw_local_bind
                    .as_deref()
                    .map(|s| s.starts_with("@obj") || s.starts_with("@fn:"))
                    .unwrap_or(false)
                {
                    results.set(CallResult::Reference);
                    continue;
                }
                let resolved_local_bind = match raw_local_bind {
                    Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
                    Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
                    Some(s) if s == "@local" || s.starts_with("@fn:") => None,
                    other => other.map(str::to_string),
                };
                let inferred_type = resolved_local_bind
                    .or_else(|| resolve_field_ty(prop_tail))
                    .or_else(|| resolve_fn_ret(prop_tail));
                if let Some(type_name) = inferred_type {
                    let clean_type = type_name
                        .split('<')
                        .next()
                        .unwrap_or(&type_name)
                        .trim()
                        .rsplit_cc()
                        .next()
                        .unwrap_or(&type_name)
                        .to_string();
                    if let Some(list) =
                        syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
                    {
                        for dst in list {
                            let lang_ok = file_by_id
                                .get(&dst.file_id)
                                .map(|f| languages_compatible(src_file.language, f.language))
                                .unwrap_or(false);
                            if lang_ok && py_property_ids.contains(&dst.id) {
                                prop_hits.push((*dst, 0.94, "py_property_typed"));
                            }
                        }
                    }
                    if prop_hits.is_empty() {
                        for dst in resolve_in_ancestors(
                            &clean_type,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            let lang_ok = file_by_id
                                .get(&dst.file_id)
                                .map(|f| languages_compatible(src_file.language, f.language))
                                .unwrap_or(false);
                            if lang_ok && py_property_ids.contains(&dst.id) {
                                prop_hits.push((dst, 0.90, "py_property_typed_inherited"));
                            }
                        }
                    }
                    if prop_hits.is_empty()
                        && clean_type
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_uppercase())
                            .unwrap_or(false)
                    {
                        prop_known_external = true;
                    }
                }
                // Fallback for untyped receivers: NEVER guess by name alone when `self.<attr> = ...`
                // exists as a plain attribute anywhere in the repo (e.g. `Response.is_closed` vs
                // `BaseClient.is_closed`)!
                let is_plain_attr = py_plain_attr_names.contains(callee_name.as_str());
                if prop_hits.is_empty() && !prop_known_external && !is_plain_attr {
                    if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                        let same_props: Vec<&ResolverSymbol> = list
                            .iter()
                            .copied()
                            .filter(|s| py_property_ids.contains(&s.id) && Some(s.id) != src_sym_id)
                            .collect();
                        if same_props.len() == 1 {
                            prop_hits.push((same_props[0], 0.78, "py_property_same_file"));
                        }
                    }
                }
                if prop_hits.is_empty() && !prop_known_external && !is_plain_attr {
                    if let Some(imps) = imports_by_path() {
                        let mut imp_props: Vec<&ResolverSymbol> = Vec::new();
                        for dst_fid in imps {
                            let lang_ok = file_by_id
                                .get(dst_fid)
                                .map(|f| languages_compatible(src_file.language, f.language))
                                .unwrap_or(false);
                            if !lang_ok {
                                continue;
                            }
                            if let Some(list) =
                                syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                            {
                                imp_props.extend(
                                    list.iter()
                                        .copied()
                                        .filter(|s| py_property_ids.contains(&s.id)),
                                );
                            }
                        }
                        if imp_props.len() == 1 {
                            prop_hits.push((imp_props[0], 0.72, "py_property_imported"));
                        }
                    }
                }
                if prop_hits.is_empty()
                    && !prop_known_external
                    && !is_plain_attr
                    && ((callee_name.contains('_') && callee_name.len() >= 7)
                        || callee_name.len() >= 10)
                {
                    if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                        let prod_props: Vec<&ResolverSymbol> = all_hits
                            .iter()
                            .copied()
                            .filter(|s| {
                                py_property_ids.contains(&s.id)
                                    && Some(s.id) != src_sym_id
                                    && !s.is_test
                                    && file_by_id
                                        .get(&s.file_id)
                                        .map(|f| {
                                            !f.is_test
                                                && languages_compatible(src_file.language, f.language)
                                        })
                                        .unwrap_or(false)
                            })
                            .collect();
                        if prod_props.len() == 1 {
                            prop_hits.push((prod_props[0], 0.55, "py_property_unique_global"));
                        }
                    }
                }
            }

            for (dst, weight, reason) in prop_hits {
                if Some(dst.id) == src_sym_id {
                    continue;
                }
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::References,
                    weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_property_read"),
                        });
                    }
                }
            }
            results.set(CallResult::NoType);
            continue;
        }

        if let Some(set_recv_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@prop_set:")) {
            if !py_setter_names.contains(callee_name.as_str()) {
                results.set(CallResult::Reference);
                continue;
            }
            let set_recv = set_recv_raw
                .trim()
                .trim_start_lit("self.")
                .trim_start_lit("cls.")
                .trim_start_lit("this.");
            let set_tail = set_recv.rsplit('.').next().unwrap_or(set_recv);
            let mut set_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            let caller_owner = owner_caller
                .split("::")
                .next()
                .filter(|_| owner_caller.contains("::"))
                .or_else(|| owner_caller.rsplit_once('.').map(|(o, _)| o))
                .map(|o| o.to_string());

            if set_recv_raw == "self" || set_recv_raw == "cls" || set_recv_raw == "this" {
                if let Some(owner) = caller_owner.as_deref() {
                    if let Some(list) =
                        syms_by_type_method.get(&(owner, callee_name.as_str()))
                    {
                        for dst in list {
                            if dst.file_id == *file_id && py_setter_ids.contains(&dst.id) {
                                set_hits.push((*dst, 0.96, "py_property_setter_self"));
                            }
                        }
                    }
                    if set_hits.is_empty() {
                        for dst in resolve_in_ancestors(
                            owner,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            if py_setter_ids.contains(&dst.id) {
                                set_hits.push((dst, 0.92, "py_property_setter_inherited_self"));
                            }
                        }
                    }
                }
            } else {
                let resolve_fn_ret = |fname: &str| -> Option<String> {
                    recv_types.ret(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
                };
                let resolve_field_ty = |fname: &str| -> Option<String> {
                    recv_types.field(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
                };
                let raw_local_bind = lookup_local_bind(set_tail);
                let resolved_local_bind = match raw_local_bind {
                    Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
                    Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
                    Some(s) if s.starts_with('@') => None,
                    other => other.map(str::to_string),
                };
                let inferred_type = resolved_local_bind
                    .or_else(|| resolve_field_ty(set_tail))
                    .or_else(|| resolve_fn_ret(set_tail));
                if let Some(type_name) = inferred_type {
                    let clean_type = type_name
                        .split('<')
                        .next()
                        .unwrap_or(&type_name)
                        .trim()
                        .rsplit_cc()
                        .next()
                        .unwrap_or(&type_name)
                        .to_string();
                    if let Some(list) =
                        syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
                    {
                        for dst in list {
                            let lang_ok = file_by_id
                                .get(&dst.file_id)
                                .map(|f| languages_compatible(src_file.language, f.language))
                                .unwrap_or(false);
                            if lang_ok && py_setter_ids.contains(&dst.id) {
                                set_hits.push((*dst, 0.94, "py_property_setter_typed"));
                            }
                        }
                    }
                    if set_hits.is_empty() {
                        for dst in resolve_in_ancestors(
                            &clean_type,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            let lang_ok = file_by_id
                                .get(&dst.file_id)
                                .map(|f| languages_compatible(src_file.language, f.language))
                                .unwrap_or(false);
                            if lang_ok && py_setter_ids.contains(&dst.id) {
                                set_hits.push((dst, 0.90, "py_property_setter_typed_inherited"));
                            }
                        }
                    }
                }
            }

            for (dst, weight, reason) in set_hits {
                if Some(dst.id) == src_sym_id {
                    continue;
                }
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::References,
                    weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_property_write"),
                        });
                    }
                }
            }
            results.set(CallResult::NoType);
            continue;
        }

        // Dedicated lexical-only path for TS/JS value references (`setTimeout(useLater, 10)`,
        // `{ value: drainBuffer }`, `providers: [CatsService]`, `this.onEvent`).
        // Emits `EdgeKind::References` at weight 0.78 (< 0.80 cycle gate) and NEVER uses global fallback.
        if receiver.as_deref() == Some("@val")
            || receiver
                .as_deref()
                .map(|r| r.starts_with("@val:"))
                .unwrap_or(false)
        {
            let mut val_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            let lookup_fn_scope_bind = |var: &str| -> Option<&str> {
                if let Some(&v) = fn_local_binds.and_then(|m| m.get(var)) {
                    return Some(v);
                }
                if let Some(scopes) = file_fn_scopes {
                    let mut cur: &str = caller_qname.as_str();
                    while let Some((parent, _)) = cur.rsplit_once_cc() {
                        if let Some(&v) = scopes.get(parent).and_then(|m| m.get(var)) {
                            return Some(v);
                        }
                        cur = parent;
                    }
                }
                None
            };
            if let Some(val_recv_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@val:")) {
                let val_recv = val_recv_raw
                    .trim()
                    .trim_start_lit("this.")
                    .trim_start_lit("self.");
                let val_tail = val_recv.rsplit('.').next().unwrap_or(val_recv);
                let caller_owner = owner_caller
                    .rsplit_once_cc()
                    .or_else(|| owner_caller.rsplit_once('.'))
                    .map(|(o, _)| o.to_string());
                if matches!(val_recv_raw, "this" | "self" | "cls") {
                    if let Some(owner) = caller_owner.as_deref() {
                        if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                            if let Some(mlist) =
                                methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                            {
                                for dst in mlist {
                                    if Some(dst.id) != src_sym_id
                                        && !(src_file.language == Language::Python
                                            && py_property_ids.contains(&dst.id))
                                    {
                                        val_hits.push((*dst, 0.78, "bound_method_ref"));
                                    }
                                }
                            }
                        }
                        if val_hits.is_empty() {
                            for dst in resolve_in_ancestors(
                                owner,
                                callee_name,
                                *file_id,
                                file_imports,
                                &supertypes_by_class,
                                &class_bases,
                                &syms_by_type_method,
                                &file_by_id,
                            ) {
                                if Some(dst.id) != src_sym_id
                                    && !(src_file.language == Language::Python
                                        && py_property_ids.contains(&dst.id))
                                {
                                    val_hits.push((dst, 0.78, "bound_method_ref"));
                                }
                            }
                        }
                    }
                } else if let Some((dst_fid, orig_name)) =
                    file_imp_binds.and_then(|m| m.get(val_tail))
                {
                    if let Some(orig) = orig_name {
                        if let Some(list) =
                            syms_by_type_method.get(&(orig, callee_name.as_str()))
                        {
                            for dst in list.iter().filter(|s| s.file_id == dst_fid) {
                                val_hits.push((*dst, 0.78, "ts_value_ref"));
                            }
                        }
                    }
                    if val_hits.is_empty() {
                        if let Some(list) =
                            syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                if matches!(
                                    dst.kind,
                                    SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                                ) {
                                    val_hits.push((*dst, 0.78, "ts_value_ref"));
                                }
                            }
                        } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                            dst_fid,
                            callee_name,
                            &syms_by_file_name,
                            &barrel_star,
                            &barrel_named,
                            barrel_cache,
                        ) {
                            if let Some(dst) = sym_by_id.get(&rsid) {
                                if matches!(
                                    dst.kind,
                                    SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                                ) {
                                    val_hits.push((*dst, 0.78, "ts_value_ref"));
                                }
                            }
                        }
                    }
                } else if let Some(ty) = lookup_recv_bind(val_tail)
                    .filter(|t| !t.starts_with('@'))
                    .or_else(|| {
                        caller_owner
                            .as_ref()
                            .and_then(|o| field_type_by_owner.get(&(o.as_str(), val_tail)).copied())
                    })
                    .or_else(|| {
                        // Same-file or imported class static method passed by value
                        // (e.g. `.map(HelpReplFn.buildHelpMessage)` inside `help-repl-fn.ts`)
                        if val_tail
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_uppercase())
                            .unwrap_or(false)
                        {
                            Some(val_tail)
                        } else {
                            None
                        }
                    })
                {
                    if let Some(cls) = sym_by_file_qname.get(&(*file_id, ty)) {
                        if let Some(mlist) =
                            methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                        {
                            for dst in mlist {
                                if Some(dst.id) != src_sym_id {
                                    val_hits.push((*dst, 0.78, "ts_bound_method_ref"));
                                }
                            }
                        }
                    }
                    if val_hits.is_empty() {
                        if let Some(list) = syms_by_type_method.get(&(ty, callee_name.as_str()))
                        {
                            let scoped: Vec<&&ResolverSymbol> = list
                                .iter()
                                .filter(|s| {
                                    Some(s.id) != src_sym_id
                                        && (s.file_id == *file_id
                                            || file_imports
                                                .map(|imps| imps.contains(&s.file_id))
                                                .unwrap_or(false))
                                })
                                .collect();
                            if scoped.len() == 1 {
                                val_hits.push((*scoped[0], 0.78, "ts_bound_method_ref"));
                            }
                        }
                    }
                    if val_hits.is_empty() {
                        for dst in resolve_in_ancestors(
                            &ty,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            if Some(dst.id) != src_sym_id {
                                val_hits.push((dst, 0.78, "ts_bound_method_ref"));
                            }
                        }
                    }
                }
            } else {
                // Bare value reference (`setTimeout(useLater, 10)`, `{ value: drainBuffer }`,
                // `onClick={handleToggleExpand}`): resolve `@fn:` nested locals lexically, and
                // skip other local parameter/variable shadows.
                match lookup_fn_scope_bind(callee_name) {
                    Some(ref tag) if tag.starts_with("@fn:") => {
                        let target_q = &tag[4..];
                        if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                            if Some(dst.id) != src_sym_id {
                                val_hits.push((*dst, 0.78, "local_fn_ref"));
                            }
                        }
                    }
                    // `const { CreateUsecase } = await createFixture()`: a value-destructured key may
                    // name a declaration nested in a same-file factory that returns it. Follow the KEY
                    // to nested same-file declarations only (never the caller's own closures); no
                    // top-level or cross-file name lookup.
                    // An array element (`@destr:[]<name><-<fn>`) follows its own name here only when this
                    // file declares the hook it came from; otherwise it is skipped like `@local:pattern`.
                    Some(ref tag)
                        if tag.starts_with("@destr:")
                            && destr_value_ref_allowed(&tag["@destr:".len()..], |h| {
                                syms_by_file_name
                                    .get(&(*file_id, h))
                                    .is_some_and(|list| list.iter().any(|s| s.qualified_name() == h))
                            }) =>
                    {
                        let (key, _) = split_destr_tag(&tag["@destr:".len()..]);
                        let key = key.strip_prefix(crate::parser::TS_ARRAY_ELEM_MARK).unwrap_or(key);
                        let hits: Vec<&ResolverSymbol> = syms_by_file_name
                            .get(&(*file_id, key))
                            .map(|list| {
                                list.iter()
                                    .copied()
                                    .filter(|dst| {
                                        matches!(
                                            dst.kind,
                                            SymbolKind::Function
                                                | SymbolKind::Class
                                                | SymbolKind::Constant
                                        ) && Some(dst.id) != src_sym_id
                                            && dst.qualified_name().rsplit_once_cc().is_some_and(
                                                |(owner, _)| {
                                                    // A `describe:` block is a test scope, not a function
                                                    // that could destructure its own closure.
                                                    owner
                                                        .rsplit_cc()
                                                        .next()
                                                        .is_some_and(|seg| seg.starts_with("describe:"))
                                                        || (caller_qname.as_str() != owner
                                                            && !caller_qname
                                                                .strip_prefix(owner)
                                                                .is_some_and(|rest| rest.starts_with("::")))
                                                },
                                            )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let (_, hint) = split_destr_tag(&tag["@destr:".len()..]);
                        let hits = if (hits.is_empty() || hits.len() > 3)
                            && !tag["@destr:".len()..].starts_with(crate::parser::TS_ARRAY_ELEM_MARK)
                        {
                            same_file_factory_hits(
                                *file_id,
                                &[key, callee_name],
                                hint,
                                hint.is_some_and(|h| {
                                    file_imp_binds.is_some_and(|m| m.contains_key(h))
                                        || ts_external_bindings
                                            .get(file_id)
                                            .is_some_and(|s| s.contains(h))
                                }),
                                src_sym_id,
                                &syms_by_file_name,
                                &nested_by_file,
                            )
                        } else {
                            hits
                        };
                        if hits.len() <= 3 {
                            for dst in hits {
                                val_hits.push((dst, 0.78, "ts_value_ref"));
                            }
                        }
                    }
                    Some(_) => {}
                    None => {
                        if let Some((dst_fid, orig_name)) =
                            file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
                        {
                            let target_name = orig_name.as_deref().unwrap_or(callee_name);
                            if let Some(list) =
                                syms_by_file_name.get(&(dst_fid, target_name))
                            {
                                for dst in list {
                                    if matches!(
                                        dst.kind,
                                        SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                                    ) {
                                        val_hits.push((*dst, 0.78, "ts_value_ref"));
                                    }
                                }
                            } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                                dst_fid,
                                target_name,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                if let Some(dst) = sym_by_id.get(&rsid) {
                                    if matches!(
                                        dst.kind,
                                        SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                                    ) {
                                        val_hits.push((*dst, 0.78, "ts_value_ref"));
                                    }
                                }
                            }
                        }
                        if val_hits.is_empty() {
                            if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str()))
                            {
                                for dst in list {
                                    if matches!(
                                        dst.kind,
                                        SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                                    ) && Some(dst.id) != src_sym_id
                                        && !(*line >= dst.start_line && *line <= dst.end_line)
                                    {
                                        val_hits.push((*dst, 0.78, "ts_value_ref"));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            for (dst, weight, reason) in val_hits {
                if Some(dst.id) == src_sym_id {
                    continue;
                }
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::References,
                    weight,
                    line: Some(*line),
                    detail: Cow::Borrowed(reason),
                });
                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_value_ref"),
                        });
                    }
                }
            }
            results.set(CallResult::Reference);
            continue;
        }

        // Dedicated lexical-only path for Python Celery task invocations (`task.delay(...)`,
        // `task.apply_async(...)`, `task.s(...)`, `task.si(...)`, `tasks_mod.task.delay(...)`).
        // Links strictly to imported or same-file `Function` symbols so regular `.delay()` methods
        // on class instances are unaffected.
        if receiver.as_deref() == Some("@py_task")
            || receiver
                .as_deref()
                .map(|r| r.starts_with("@py_task:"))
                .unwrap_or(false)
        {
            let mut task_hits: Vec<&ResolverSymbol> = Vec::new();
            if let Some(mod_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@py_task:")) {
                let mod_tail = mod_raw.trim().rsplit('.').next().unwrap_or(mod_raw.trim());
                if let Some((dst_fid, _)) = file_imp_binds.and_then(|m| m.get(mod_tail)) {
                    if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.as_str())) {
                        for dst in list {
                            if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                                task_hits.push(*dst);
                            }
                        }
                    } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        callee_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(dst) = sym_by_id.get(&rsid) {
                            if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                                task_hits.push(*dst);
                            }
                        }
                    }
                }
            } else {
                if let Some((dst_fid, orig_name)) = file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
                {
                    let target_name = orig_name.as_deref().unwrap_or(callee_name);
                    if let Some(list) = syms_by_file_name.get(&(dst_fid, target_name))
                    {
                        for dst in list {
                            if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                                task_hits.push(*dst);
                            }
                        }
                    } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        target_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(dst) = sym_by_id.get(&rsid) {
                            if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                                task_hits.push(*dst);
                            }
                        }
                    }
                }
                if task_hits.is_empty() {
                    if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                        for dst in list {
                            if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                                task_hits.push(*dst);
                            }
                        }
                    }
                }
            }

            for dst in task_hits {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Calls,
                    weight: 0.96,
                    line: Some(*line),
                    detail: Cow::Borrowed("celery_task_call"),
                });
                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.92,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_celery_task_call"),
                        });
                    }
                }
            }
            results.set(CallResult::Reference);
            continue;
        }

        let mut resolved: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
        let mut is_self_recv_call = false;
        let mut has_known_external_type = false;
        // The veto above came only from a receiver typed by its name alone (a field of the same
        // name elsewhere): it still blocks the guessing fallbacks, but not a method name that is
        // unique in the repo (`cmd.assert_exit_code(2)` where some struct has `cmd: Command`).
        let mut external_type_is_guess = false;
        // A local object literal or function, not a library type.
        let mut local_object = false;
        // The unknown type may be something of the repo after all (see `names_library_type`).
        let mut external_type_unproven = false;
        let type_from_receiver = std::cell::Cell::new(false);
        // Java same-arity overloads of the receiver's class (at most three), linked as ambiguous
        // when no other tier resolves the call.
        let mut java_overloads: Vec<&ResolverSymbol> = Vec::new();
        let mut java_own_overloads = false;
        // The Java overload the argument types prove, when the call shows them.
        let java_pick = |cands: &[&ResolverSymbol]| -> Option<usize> {
            let hints = call_labels.as_deref()?.strip_prefix("@jargs:")?;
            let hints: Vec<&str> = hints.split(',').collect();
            let types = crate::java_overload::JavaTypes {
                supertypes: &|c| supertypes_by_class.get(c),
                is_repo_class: &|c| known_class_names.contains(c),
            };
            let params: Vec<_> = cands.iter().map(|m| java_overload_params.get(&m.id)).collect();
            types.pick(&params, &hints)
        };
        // Receiver is `@member:<T>` (`const env = server.environments.ssr`, `server: T`): a property
        // value of a `T`. Typed and field-inference tiers still apply (`const c = runner.hmrClient` ->
        // `HMRClient`); the untyped guess from imported files is dropped when it would pick a method of
        // `T` itself (a property of a `ViteDevServer` is not a `ViteDevServer`).
        let mut recv_member_root: Option<String> = None;
        // Track the static receiver type `T` (exact `sym_id` when lexically resolved, plus short name)
        // so inherited method lookup and polymorphic override dispatch stay strictly scoped to `T`!
        let mut dispatch_type: Option<String> = None;
        let mut dispatch_class_id: Option<i64> = None;
        // The receiver's type is declared: it does not come from a name alone.
        let mut type_is_declared = false;
        // The result for a call on a name imported from a module that was not found.
        let outside = |names: &[&str]| {
            let unsure = unsure_bindings.get(file_id).is_some_and(|s| names.iter().any(|name| s.contains(name)));
            if unsure { CallResult::OutsideGuess } else { CallResult::Outside }
        };
        // The class of a `super.save()`.
        let mut super_of: Option<i64> = None;

        if kt_infix {
            // Resolved only by the Kotlin extension tier.
        } else if let Some(recv_raw) = receiver {
            // Go `routes[]`: an element of `routes` (see the parser), typed by the element type.
            let go_elem_recv = src_file.language == Language::Go && recv_raw.ends_with("[]");
            let recv_raw = if go_elem_recv { StrRef(&recv_raw[..recv_raw.len() - 2]) } else { recv_raw };
            let recv = recv_raw
                .trim()
                .trim_start_lit("this.")
                .trim_start_lit("self.")
                .trim_end_lit("::");
            let recv_tail = recv
                .rsplit('.')
                .next()
                .unwrap_or(recv)
                .rsplit_cc()
                .next()
                .unwrap_or(recv);

            // Attribute writers are declarations in the outline, but callable on assignment.
            if src_file.language == Language::Ruby && callee_name.ends_with('=') {
                let owner = if recv_tail == "self" {
                    owner_caller.rsplit_cc().nth(1).unwrap_or("")
                } else {
                    recv_tail
                };
                if let Some(methods) = syms_by_type_method.get(&(owner, callee_name.as_str())) {
                    let mut writers = methods.iter().copied().filter(|s| {
                        file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Ruby)
                    });
                    if let (Some(writer), None) = (writers.next(), writers.next()) {
                        resolved.push((writer, 0.94, "ruby_writer"));
                    }
                }
            }

            // 2a: `self.method()`, `this.method()`, `cls.method()`, `super().method()`, C# `base.method()`,
            // PHP `parent::method()` / `static::method()`. In Ruby `super` is a call itself, and
            // `super.merge(x)` is one on its result.
            let is_super_recv = (recv_raw == "super" && src_file.language != Language::Ruby)
                || recv_raw.starts_with("super(")
                || (src_file.language == Language::CSharp && recv_raw == "base")
                || (src_file.language == Language::Php && recv_raw == "parent" && !recv_is_call);
            if recv_raw == "self"
                || recv_raw == "this"
                || recv_raw == "Self"
                || recv_raw == "cls"
                || (src_file.language == Language::Php && recv_raw == "static")
            {
                is_self_recv_call = true;
                // Kotlin's `this` may be the receiver of a lambda.
                type_is_declared = src_file.language != Language::Kotlin;
                let enclosing_owner = owner_caller
                    .rsplit_once_cc()
                    .or_else(|| owner_caller.rsplit_once('.'))
                    .map(|(o, _)| o);
                if let Some(owner) = enclosing_owner {
                    let owner_short = owner
                        .rsplit_cc()
                        .next()
                        .unwrap_or(owner)
                        .rsplit('.')
                        .next()
                        .unwrap_or(owner);
                    dispatch_type = Some(owner_short.to_string());
                    let self_cls = sym_by_file_qname
                        .get(&(*file_id, owner))
                        .copied()
                        .filter(|s| is_class_like(s));
                    if let Some(cls) = self_cls {
                        dispatch_class_id = Some(cls.id);
                    }
                    let candidate_qname_colon = format!("{}::{}", owner, callee_name);
                    let candidate_qname_dot = format!("{}.{}", owner, callee_name);
                    // Every same-file overload: Swift picks by argument labels below.
                    if matches!(
                        src_file.language,
                        Language::Java | Language::CSharp | Language::Cpp | Language::Swift
                    ) {
                        if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                            for dst in list {
                                if (dst.qualified_name() == candidate_qname_colon
                                    || dst.qualified_name() == candidate_qname_dot)
                                    && (src_file.language == Language::Swift
                                        || arg_count.map_or(true, |k| dst.matches_arity(k)))
                                {
                                    resolved.push((*dst, 0.96, "self_method"));
                                }
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some(dst) = sym_by_file_qname.get(&(*file_id, candidate_qname_colon.as_str()))
                            .or_else(|| sym_by_file_qname.get(&(*file_id, candidate_qname_dot.as_str())))
                        {
                            resolved.push((*dst, 0.96, "self_method"));
                        }
                    }
                    if resolved.is_empty() {
                        // Split-file `impl MyType` / reopened class / extension blocks in languages that support them
                        if matches!(
                            src_file.language,
                            Language::Rust
                                | Language::Go
                                | Language::CSharp
                                | Language::Cpp
                                | Language::Ruby
                                | Language::Kotlin
                                | Language::Swift
                        ) {
                            if let Some(list) = syms_by_type_method
                                .get(&(owner_short, callee_name.as_str()))
                            {
                                let src_crate = rust_crate_prefix(&src_file.path);
                                let same_lang: Vec<&&ResolverSymbol> = list
                                    .iter()
                                    .filter(|s| {
                                        extension_visible(s.file_id)
                                            && Some(s.id) != src_sym_id
                                            && file_by_id
                                                .get(&s.file_id)
                                                .map(|f| {
                                                    languages_compatible(
                                                        src_file.language,
                                                        f.language,
                                                    ) && (src_file.language != Language::Rust
                                                        || rust_ws.can_reach(
                                                            &src_file.path,
                                                            &f.path,
                                                            src_is_test,
                                                        ))
                                                })
                                                .unwrap_or(false)
                                    })
                                    .collect();
                                let same_crate: Vec<&&ResolverSymbol> = if let Some(sc) = src_crate {
                                    same_lang
                                        .iter()
                                        .copied()
                                        .filter(|s| {
                                            file_by_id
                                                .get(&s.file_id)
                                                .and_then(|f| rust_crate_prefix(&f.path))
                                                == Some(sc)
                                        })
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                                let chosen: &[&&ResolverSymbol] = if !same_crate.is_empty() {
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
                        }
                        if resolved.is_empty() {
                            if let Some(cls) = self_cls {
                                for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                                    resolved.push((dst, 0.94, "inherited_self_method"));
                                }
                            } else {
                                for dst in resolve_in_ancestors(
                                    owner,
                                    callee_name,
                                    *file_id,
                                    file_imports,
                                    &supertypes_by_class,
                                    &class_bases,
                                    &syms_by_type_method,
                                    &file_by_id,
                                ) {
                                    resolved.push((dst, 0.94, "inherited_self_method"));
                                }
                            }
                        }
                    }
                } else if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                    // Only fall back to same-file match when caller has NO enclosing class
                    for dst in list {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.90, "same_file_self"));
                        }
                    }
                }
            } else if is_super_recv {
                if let Some((owner, _)) = owner_caller
                    .rsplit_once_cc()
                    .or_else(|| owner_caller.rsplit_once('.'))
                {
                    if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                        for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                            resolved.push((dst, 0.95, "super_method"));
                        }
                        super_of = Some(cls.id);
                    }
                    if resolved.is_empty() {
                        for dst in resolve_in_ancestors(
                            owner,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            resolved.push((dst, 0.95, "super_method"));
                        }
                    }
                }
            }

            // Only the base has the method, never something of that name elsewhere.
            has_known_external_type |= anon_super == Some("");

            // 2a-ter: Python unresolved / external module guard (`from unknown_pkg import schema; schema.int_schema()`):
            // when the receiver before the dot is an imported module/symbol whose target file could not be resolved
            // in the repo, leave the call unresolved instead of letting it fall through to Priority 2d/5 and match
            // an unrelated same-named function or method!
            if resolved.is_empty()
                && !is_super_recv
                && !is_self_recv_call
                && src_file.language == Language::Python
            {
                let first_seg = recv_raw.trim().split('.').next().unwrap_or("");
                let is_py_ext = py_external_bindings
                    .get(file_id)
                    .map(|s| s.contains(first_seg) || s.contains(recv_tail))
                    .unwrap_or(false);
                let has_local_shadow = file_imp_binds
                    .and_then(|m| m.get(first_seg).or_else(|| m.get(recv_tail)))
                    .is_some()
                    || lookup_local_bind(first_seg).is_some()
                    || lookup_local_bind(recv_tail).is_some();
                if is_py_ext && !has_local_shadow {
                    results.set(outside(&[first_seg, recv_tail]));
                    continue;
                }
            }
            if resolved.is_empty()
                && !is_super_recv
                && !is_self_recv_call
                && matches!(
                    src_file.language,
                    Language::TypeScript | Language::Tsx | Language::JavaScript
                )
            {
                let first_seg = recv_raw.trim().split('.').next().unwrap_or("");
                let is_ts_ext = ts_external_bindings
                    .get(file_id)
                    .map(|s| s.contains(first_seg) || s.contains(recv_tail))
                    .unwrap_or(false);
                let has_local_shadow = file_imp_binds
                    .and_then(|m| m.get(first_seg).or_else(|| m.get(recv_tail)))
                    .is_some()
                    || lookup_recv_bind(first_seg).is_some()
                    || lookup_recv_bind(recv_tail).is_some();
                if is_ts_ext && !has_local_shadow {
                    results.set(outside(&[first_seg, recv_tail]));
                    continue;
                }
            }

            // 2a-bis: Rust external / stdlib module guard (`std::fs::remove_file`, `fs::remove_file`,
            // `core::mem::take`, `alloc::...`, or any external `use` recorded in `rust_external_bindings`)
            // + inline `::`-qualified local module calls (`crate::images::cleanup()`, `other_crate::mod::fn()`).
            if resolved.is_empty() && !is_super_recv && src_file.language == Language::Rust {
                let clean_mod_recv = recv_raw
                    .trim()
                    .trim_start_lit("::")
                    .trim_end_lit("::");
                let first_seg = clean_mod_recv.split("::").next().unwrap_or("");
                // A module is written with `::` (`env::`); a plain lower-case name (`env`) is a value.
                let is_value = !recv_raw.contains("::") && recv_raw.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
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
                // Multi-segment lowercase external crate path written inline without `use`
                // (e.g. `serde_json::Map::new()`, `tokio::task::spawn(...)`): `first_seg` is lowercase,
                // NOT `crate`/`self`/`super`, NOT a workspace crate, and NOT a local/imported module.
                let first_is_lower = first_seg
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_lowercase())
                    .unwrap_or(false);
                let is_inline_ext_crate = clean_mod_recv.contains("::")
                    && first_is_lower
                    && !matches!(first_seg, "crate" | "self" | "super")
                    && !rust_crates.contains_key(first_seg)
                    && !file_imp_binds
                        .and_then(|m| m.get(first_seg))
                        .is_some()
                    && resolve_rust_exact_submodule(src_file, first_seg, &path_to_id, &rust_crates)
                        .is_none();
                if (is_rust_stdlib_root && !is_value)
                    || is_inline_ext_crate
                    || (!has_local_shadow && !is_value && (is_ext_binding || is_rust_stdlib_mod))
                {
                    results.set(CallResult::Outside);
                    continue;
                }

                // Inline `::`-qualified local Rust module call (`crate::images::cleanup()`,
                // `my_crate::cleanup()`, OR sibling/child module `state::zooms_from_json()`)
                let is_rust_scoped_mod_call = recv_raw.contains("::") || rust_crates.contains_key(first_seg);
                if is_rust_scoped_mod_call {
                    // Prefer explicit `use` / `mod` binding first when single-segment (`state::foo()`),
                    // otherwise resolve the scoped module path directly!
                    let inline_dst_fid = if !clean_mod_recv.contains("::") {
                        file_imp_binds
                            .and_then(|m| m.get(clean_mod_recv))
                            .map(|(fid, _)| fid)
                            .or_else(|| {
                                resolve_rust_exact_submodule(
                                    src_file,
                                    clean_mod_recv,
                                    &path_to_id,
                                    &rust_crates,
                                )
                            })
                    } else {
                        resolve_module_to_file(
                            src_file,
                            clean_mod_recv,
                            &path_to_id,
                            &stem_to_ids,
                            &file_by_id,
                            &tsconfig,
                            &rust_crates,
                            &py_roots,
                            &all_path_segments,
                            &php_classes,
                            &declared,
                        )
                    };
                    if let Some(dst_fid) = inline_dst_fid {
                        let tail_is_type = recv_tail
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_uppercase())
                            .unwrap_or(false);
                        let type_suffix = format!("{}::{}", recv_tail, callee_name);
                        let type_suffix_colon = format!("::{}", type_suffix);
                        if tail_is_type {
                            // Type-qualified call (`crate::saved::SavedFilter::from_json(...)`):
                            // match ONLY `Type::method` (`SymbolKind::Method`), never bare free `fn`!
                            if let Some(list) =
                                syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                            {
                                for dst in list {
                                    if dst.qualified_name() == type_suffix
                                        || dst.qualified_name().ends_with(&type_suffix_colon)
                                    {
                                        resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                                    }
                                }
                            }
                        } else {
                            // Module-qualified call (`saved::from_json(...)`, `crate::images::cleanup(...)`):
                            // match ONLY module-level free functions / non-methods, NEVER `Type::method`!
                            if let Some((real_fid, real_sid)) = resolve_through_barrels(
                                dst_fid,
                                callee_name,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                if let Some(list) =
                                    syms_by_file_name.get(&(real_fid, callee_name.as_str()))
                                {
                                    for dst in list {
                                        if dst.id == real_sid && dst.kind != SymbolKind::Method {
                                            resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                                        }
                                    }
                                }
                                if resolved.is_empty() {
                                    if let Some(dst) = sym_by_id
                                        .get(&real_sid)
                                        .copied()
                                        .filter(|s| s.kind != SymbolKind::Method)
                                    {
                                        resolved.push((dst, 0.98, "rust_inline_mod_call"));
                                    }
                                }
                            }
                            if resolved.is_empty() {
                                if let Some(list) =
                                    syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                                {
                                    for dst in list {
                                        if dst.kind != SymbolKind::Method {
                                            resolved.push((*dst, 0.97, "rust_inline_mod_call"));
                                        }
                                    }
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
                    results.set(CallResult::Outside);
                    continue;
                }
                if let Some(pkg_fids) = go_pkg_import_bindings
                    .get(file_id)
                    .and_then(|m| m.get(recv_tail))
                {
                    for &dst_fid in pkg_fids {
                        if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.as_str())) {
                            for dst in list {
                                if dst.exported {
                                    resolved.push((*dst, 0.96, "go_imported_pkg_call"));
                                }
                            }
                        }
                    }
                }
            }
            // Java, Kotlin: a statically imported method or constant is no class. In
            // `transpose.edges()` next to `import static p.Graphs.transpose;`, or in
            // `transpose(g).edges()`, the type comes from the variable or from what the call returns.
            let member_import =
                matches!(src_file.language, Language::Java | Language::Kotlin) && !jvm_class_like(recv_tail);
            if resolved.is_empty() && !is_super_recv && !member_import {
                if let Some(binds) = file_imp_binds {
                    if let Some((dst_fid, orig_name)) = binds.get(recv_tail) {
                        if let Some(orig) = orig_name {
                            // Imported type/class alias -> `Type::callee_name` inside dst_fid
                            if let Some(list) =
                                syms_by_type_method.get(&(orig, callee_name.as_str()))
                            {
                                for dst in list.iter().filter(|s| s.file_id == dst_fid) {
                                    resolved.push((*dst, 0.98, "imported_type_method"));
                                }
                            }
                            // Inherited method on an imported subclass (`ModelProviderID(x).to_string()` ->
                            // `GenericProviderID::to_string`) via resolved base class IDs / supertypes!
                            if resolved.is_empty() {
                                let imp_cls = syms_by_file_name
                                    .get(&(dst_fid, orig))
                                    .and_then(|l| l.iter().copied().find(|s| is_class_like(s)))
                                    .or_else(|| {
                                        resolve_through_barrels(
                                            dst_fid,
                                            orig,
                                            &syms_by_file_name,
                                            &barrel_star,
                                            &barrel_named,
                                            barrel_cache,
                                        )
                                        .and_then(|(_, rsid)| sym_by_id.get(&rsid).copied())
                                        .filter(|s| is_class_like(s))
                                    });
                                if let Some(cls) = imp_cls {
                                    for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                                        resolved.push((dst, 0.94, "imported_type_inherited_method"));
                                    }
                                    if resolved.is_empty() {
                                        for dst in resolve_in_ancestors(
                                            orig,
                                            callee_name,
                                            cls.file_id,
                                            defining_imports(&cls.file_id),
                                            &supertypes_by_class,
                                            &class_bases,
                                            &syms_by_type_method,
                                            &file_by_id,
                                        ) {
                                            resolved.push((
                                                dst,
                                                0.92,
                                                "imported_type_inherited_method",
                                            ));
                                        }
                                    }
                                }
                            }
                            // Imported compound-component / static member alias
                            // (`Menu.Item = MenuItem` or `Object.assign(DropdownMenu, { Item: DropdownMenuItem })`)
                            if resolved.is_empty() {
                                if let Some(member_target) = member_bindings
                                    .get(&dst_fid)
                                    .and_then(|fm| fm.get(orig))
                                    .and_then(|m| m.get(callee_name.as_str()))
                                {
                                    if let Some(list) = syms_by_file_name
                                        .get(&(dst_fid, member_target))
                                    {
                                        for dst in list {
                                            if !matches!(
                                                dst.kind,
                                                SymbolKind::Method
                                                    | SymbolKind::Interface
                                                    | SymbolKind::TypeAlias
                                            ) {
                                                resolved.push((*dst, 0.98, "compound_member_call"));
                                            }
                                        }
                                    }
                                    if resolved.is_empty() {
                                        if let Some((imp_fid, imp_orig)) = import_bindings
                                            .get(&dst_fid)
                                            .or_else(|| defining_scope(&dst_fid).map(|out| &out.imp_binds))
                                            .and_then(|m| m.get(member_target))
                                        {
                                            let tname = imp_orig.as_deref().unwrap_or(member_target);
                                            if let Some(list) = syms_by_file_name
                                                .get(&(imp_fid, tname))
                                            {
                                                for dst in list {
                                                    if !matches!(
                                                        dst.kind,
                                                        SymbolKind::Method
                                                            | SymbolKind::Interface
                                                            | SymbolKind::TypeAlias
                                                    ) {
                                                        resolved.push((
                                                            *dst,
                                                            0.98,
                                                            "compound_member_call",
                                                        ));
                                                    }
                                                }
                                            } else if let Some((_rfid, rsid)) =
                                                resolve_through_barrels(
                                                    imp_fid,
                                                    tname,
                                                    &syms_by_file_name,
                                                    &barrel_star,
                                                    &barrel_named,
                                                    barrel_cache,
                                                )
                                            {
                                                if let Some(dst) = sym_by_id.get(&rsid) {
                                                    resolved.push((
                                                        *dst,
                                                        0.98,
                                                        "compound_member_call",
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            // Imported module-level singleton (`from django.apps import apps` -> `apps = Apps(...)`)
                            if resolved.is_empty() {
                                if let Some(singleton_ty) = module_bindings
                                    .get(&dst_fid)
                                    .and_then(|m| m.get(orig))
                                {
                                    if let Some(list) = syms_by_type_method
                                        .get(&(singleton_ty, callee_name.as_str()))
                                    {
                                        let in_dst: Vec<&&ResolverSymbol> =
                                            list.iter().filter(|s| s.file_id == dst_fid).collect();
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
                                            dst_fid,
                                            defining_imports(&dst_fid),
                                            &supertypes_by_class,
                                            &class_bases,
                                            &syms_by_type_method,
                                            &file_by_id,
                                        ) {
                                            resolved.push((dst, 0.92, "imported_singleton_inherited"));
                                        }
                                    }
                                }
                            }
                        }
                        // A Java file is no namespace: what class `C` and its supertypes lack is not
                        // a method of another class in `C`'s file.
                        if resolved.is_empty() && src_file.language != Language::Java {
                            let is_rust_mod_ns = src_file.language == Language::Rust
                                && recv_tail
                                    .chars()
                                    .next()
                                    .map(|c| c.is_ascii_lowercase() || c == '_')
                                    .unwrap_or(false);
                            if let Some(list) =
                                syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                            {
                                for dst in list {
                                    if is_rust_mod_ns && dst.kind == SymbolKind::Method {
                                        continue;
                                    }
                                    resolved.push((*dst, 0.96, "imported_ns_call"));
                                }
                            } else if let Some((_real_fid, real_sid)) = resolve_through_barrels(
                                dst_fid,
                                callee_name,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                if let Some(dst) = sym_by_id.get(&real_sid) {
                                    if !(is_rust_mod_ns && dst.kind == SymbolKind::Method) {
                                        resolved.push((*dst, 0.96, "imported_ns_barrel"));
                                    }
                                }
                            }
                            if resolved.is_empty() {
                                if let Some(list) =
                                    escaping_by_file_name.get(&(dst_fid, callee_name.as_str()))
                                {
                                    for dst in list {
                                        resolved.push((*dst, 0.92, "imported_ns_call"));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 2b-bis: Same-file compound-component / static member alias (`Menu.Item = MenuItem; <Menu.Item />`)
            if resolved.is_empty()
                && !is_super_recv
                && !is_self_recv_call
                && matches!(
                    src_file.language,
                    Language::TypeScript | Language::Tsx | Language::JavaScript
                )
            {
                if let Some(member_target) = member_bindings
                    .get(file_id)
                    .and_then(|fm| fm.get(recv_tail))
                    .and_then(|m| m.get(callee_name.as_str()))
                {
                    if let Some(list) =
                        syms_by_file_name.get(&(*file_id, member_target))
                    {
                        for dst in list {
                            if !matches!(
                                dst.kind,
                                SymbolKind::Method | SymbolKind::Interface | SymbolKind::TypeAlias
                            ) {
                                resolved.push((*dst, 0.96, "compound_member_call"));
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some((imp_fid, imp_orig)) =
                            file_imp_binds.and_then(|m| m.get(member_target))
                        {
                            let tname = imp_orig.as_deref().unwrap_or(member_target);
                            if let Some(list) =
                                syms_by_file_name.get(&(imp_fid, tname))
                            {
                                for dst in list {
                                    if !matches!(
                                        dst.kind,
                                        SymbolKind::Method
                                            | SymbolKind::Interface
                                            | SymbolKind::TypeAlias
                                    ) {
                                        resolved.push((*dst, 0.96, "compound_member_call"));
                                    }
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
                let caller_owner = owner_caller
                    .rsplit_once_cc()
                    .or_else(|| owner_caller.rsplit_once('.'))
                    .map(|(o, _)| o.to_string());

                let caller_owner_ref = caller_owner.as_deref();
                let resolve_fn_ret = |fname: &str| -> Option<(String, TySource)> {
                    recv_types.ret(caller_owner_ref, fname).map(|(t, s)| (t.to_string(), s))
                };
                let resolve_field_ty = |fname: &str| -> Option<(String, TySource)> {
                    recv_types.field(caller_owner_ref, fname).map(|(t, s)| (t.to_string(), s))
                };

                // A call result (`$this->compiler()`) is never a local variable.
                let raw_local_bind = if recv_is_call { None } else { lookup_recv_bind(recv_tail) };
                let rust_untyped_local = src_file.language == Language::Rust
                    && !recv_raw.contains('.')
                    && raw_local_bind.as_deref().is_some_and(|b| b == "@local" || b.starts_with("@chain:"));
                recv_member_root = raw_local_bind
                    .as_deref()
                    .and_then(|s| s.strip_prefix("@member:"))
                    .map(str::to_string);

                // Local object literal (`const mock = { ping: () => 5 }; mock.ping()` or
                // `let catsService = { findAll: () => ['test'] }; catsService.findAll()`):
                // link to the object literal's own method if indexed, and NEVER fall through
                // to class methods with the same name (`Plain::ping`, `CatsService::findAll`)!
                if let Some(ref obj_tag) = raw_local_bind {
                    if obj_tag.starts_with("@obj") {
                        if let Some(obj_qname) = obj_tag.strip_prefix("@obj:") {
                            let target_q = format!("{}::{}", obj_qname, callee_name);
                            if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q.as_str())) {
                                resolved.push((*dst, 0.96, "local_object_method"));
                            }
                        }
                        if resolved.is_empty() {
                            has_known_external_type = true;
                            local_object = true;
                        }
                    } else if obj_tag.starts_with("@fn:") {
                        has_known_external_type = true;
                        local_object = true;
                    }
                }

                let resolved_local_bind: Option<(String, TySource)> = match raw_local_bind {
                    Some(s)
                        if s.starts_with("@obj")
                            || s == "@local"
                            || s.starts_with("@fn:")
                            || s.starts_with("@member:") =>
                    {
                        None
                    }
                    Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
                    Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
                    Some(s) if s.starts_with("@chain:") => {
                        recv_types.chain(&s["@chain:".len()..]).map(|t| (t.to_string(), TySource::Hierarchy))
                    }
                    other => other.map(|s| (s.to_string(), TySource::Hierarchy)),
                };

                // Java: the class a chain's last call returns when it is nested in that call's
                // owner (`Tailer.builder()` returns `Tailer::Builder`, not another `Builder`).
                let mut chain_cls: Option<&ResolverSymbol> = None;
                let java_csharp_chain_type: Option<(String, TySource)> = if matches!(
                    src_file.language,
                    Language::Java
                        | Language::CSharp
                        | Language::Php
                        | Language::Kotlin
                        | Language::Swift
                ) && recv_raw.contains('.')
                {
                    let mut segs = recv_raw.split('.');
                    let first = segs.next().unwrap_or("");
                    let mut cur_ty: Option<(String, TySource)> = lookup_recv_bind(first)
                        .and_then(|b| {
                            if b.starts_with('@') {
                                None
                            } else {
                                Some((b.to_string(), TySource::Hierarchy))
                            }
                        })
                        .or_else(|| resolve_field_ty(first))
                        // Kotlin `this.deck().rewind()`: a member of the caller's class.
                        .or_else(|| {
                            caller_owner_ref
                                .filter(|_| first == "this" && src_file.language == Language::Kotlin)
                                .map(|o| (o.to_string(), TySource::Hierarchy))
                        })
                        .or_else(|| {
                            if known_class_names.contains(first) {
                                Some((first.to_string(), TySource::Hierarchy))
                            } else {
                                None
                            }
                        });
                    let mut segs = segs.peekable();
                    while let Some(seg) = segs.next() {
                        let Some((ref ct, src)) = cur_ty else {
                            break;
                        };
                        // `IOSpliterator<T>` / `IOComparator<? super T>`: look members up on the raw type.
                        let ct_raw = ct.split('<').next().unwrap_or(ct).trim();
                        let ct_short = ct_raw.rsplit_cc().next().unwrap_or(ct_raw);
                        let ct_short = ct_short.rsplit('.').next().unwrap_or(ct_short);
                        // A C# call segment (`Handle()`, or the last one of a call receiver, whose
                        // marker is stripped): the method's return type, or an extension
                        // method's on this type.
                        let call_seg = seg
                            .strip_suffix("()")
                            .or_else(|| (recv_is_call && segs.peek().is_none()).then_some(seg))
                            .filter(|_| matches!(src_file.language, Language::CSharp | Language::Java | Language::Kotlin));
                        if let Some(m) = call_seg {
                            let own = (!fn_return_owner_conflicts.contains(&(ct_short, m)))
                                .then(|| fn_return_type_by_owner.get(&(ct_short, m)))
                                .flatten();
                            let ext = || {
                                let hits = csharp_ext_methods.get(&(ct_short, m))?;
                                let mut tys = hits.iter().filter_map(|(_, owner)| {
                                    let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
                                    fn_return_type_by_owner.get(&(owner_short, m))
                                });
                                let first = tys.next()?;
                                tys.all(|t| t == first).then_some(first)
                            };
                            // An inherited method (`LockableFileWriter.builder().setFile(f)`, from
                            // `AbstractOriginSupplier`). One that returns its receiver keeps the class.
                            if own.is_none() && matches!(src_file.language, Language::Java | Language::Kotlin) {
                                let class = chain_cls
                                    .filter(|c| c.name() == ct_short)
                                    .or_else(|| only_class_named(ct_short));
                                if let Some(ret) = class.and_then(|c| inherited_return(c, m)) {
                                    chain_cls = class.filter(|_| ret.is_none());
                                    if let Some(t) = ret {
                                        cur_ty = Some((t.to_string(), src));
                                    }
                                    continue;
                                }
                            }
                            let owner_short = ct_short.to_string();
                            cur_ty = own.or_else(ext).map(|s| ((*s).to_string(), src));
                            // A fluent step (`Builder setX(..)` on `Tailer::Builder`) keeps its class.
                            let prev_cls = chain_cls.take();
                            if let (Some(c), Some((t, _))) = (prev_cls, &cur_ty) {
                                if c.name() == t.as_str() && owner_short == t.as_str() {
                                    chain_cls = Some(c);
                                }
                            }
                            if src_file.language == Language::Java && chain_cls.is_none() {
                                if let Some((t, _)) = &cur_ty {
                                    let nested = format!("{owner_short}::{t}");
                                    let mut hits: Vec<&ResolverSymbol> = syms_by_name
                                        .get(t.as_str())
                                        .into_iter()
                                        .flatten()
                                        .copied()
                                        .filter(|c| {
                                            is_class_like(c)
                                                && (c.qualified_name() == nested
                                                    || c.qualified_name().ends_with(&format!("::{nested}")))
                                        })
                                        .collect();
                                    let paths: Vec<&str> = hits
                                        .iter()
                                        .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                                        .collect();
                                    prefer_caller_tree(&mut hits, &src_file.path, &paths);
                                    if let [c] = hits.as_slice() {
                                        chain_cls = Some(*c);
                                    }
                                }
                            }
                            continue;
                        }
                        cur_ty = field_type_by_owner
                            .get(&(ct_short, seg))
                            .map(|s| ((*s).to_string(), src));
                        chain_cls = None;
                    }
                    cur_ty
                } else {
                    None
                };

                // PHP `parent::m()` names a class, never the type of a field called `$parent`.
                let inferred_type: Option<(String, TySource)> = if has_known_external_type
                    || is_super_recv
                    || !resolved.is_empty()
                {
                    None
                } else {
                    closure_ty
                        .clone()
                        .or(java_csharp_chain_type)
                        .or(resolved_local_bind)
                        .or_else(|| {
                            if recv_fn_call.is_some() {
                                if let Some((t, s)) =
                                    recv_types.by_name(free_fn_return_types_by_name.get(recv_tail))
                                {
                                    return Some((t.to_string(), s));
                                }
                            }
                            // A Rust local bound from a `match` / `if` / block value has no known
                            // type; a same-named field (`self.ignore` for `let ignore = match
                            // self.ignore {..}`) is no evidence of it.
                            if rust_untyped_local {
                                return None;
                            }
                            // A Java instance chain (`delegate.getComparator().m()`) whose steps
                            // were not typed: its last step is a call on another object, so the
                            // caller's own class is no evidence of its type.
                            let java_instance_chain = src_file.language == Language::Java
                                && recv_is_call
                                && recv_raw.contains('.')
                                && recv_raw.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
                            let tail_owner = if java_instance_chain { None } else { caller_owner_ref };
                            recv_types
                                .receiver(
                                    tail_owner,
                                    recv_tail,
                                    recv_is_call
                                        && (is_php || src_file.language == Language::Rust)
                                        && recv_fn_call.is_none(),
                                )
                                // A Java call result (`BoundedInputStream.builder().m()`) typed as a
                                // library type by a same-named field of another class
                                // (`StringBuilderWriter.builder`) when repo methods carry the name.
                                .filter(|(t, s)| {
                                    let short = t.split('<').next().unwrap_or(t).trim();
                                    let short = short.rsplit_cc().next().unwrap_or(short);
                                    let short = short.rsplit('.').next().unwrap_or(short);
                                    !(recv_is_call
                                        && src_file.language == Language::Java
                                        && *s != TySource::Hierarchy
                                        && !known_class_names.contains(short)
                                        && !supertypes_by_class.contains_key(short)
                                        && syms_by_name.get(recv_tail).is_some_and(|l| {
                                            l.iter().any(|m| m.kind == SymbolKind::Method)
                                        }))
                                })
                                .map(|(t, s)| (t.to_string(), s))
                        })
                        // A generic parameter (`M multimap()`, `T value`) names no type: resolve
                        // the call as if the receiver were untyped. Not in Go, which binds
                        // `t *testing.T` as `T`.
                        .filter(|(t, _)| {
                            let short = t.rsplit_cc().next().unwrap_or(t);
                            !(matches!(
                                src_file.language,
                                Language::Java
                                    | Language::Kotlin
                                    | Language::CSharp
                                    | Language::Swift
                                    | Language::TypeScript
                                    | Language::Tsx
                            ) && short.len() <= 2
                                && short.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                                && !known_class_names.contains(short)
                                && !supertypes_by_class.contains_key(short))
                        })
                        .or_else(|| {
                            let named: Option<String> = if recv_is_call {
                                None
                            } else if recv_tail
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_uppercase())
                                .unwrap_or(false)
                            {
                                // Q3.5: For Java/C#, only treat a capitalized receiver as a type name
                                // if a matching type actually exists in the repo; otherwise don't guess
                                // an unrelated class name from an untyped property/enum constant.
                                if matches!(src_file.language, Language::Java | Language::CSharp) {
                                    if known_class_names.contains(recv_tail)
                                        || supertypes_by_class.contains_key(recv_tail)
                                        // In Java only a type is written like `EnumSet`.
                                        || (src_file.language == Language::Java
                                            && names_library_type(Language::Java, recv_tail, true))
                                    {
                                        Some(recv_tail.to_string())
                                    } else {
                                        None
                                    }
                                } else {
                                    Some(recv_tail.to_string())
                                }
                            } else if src_file.language == Language::Cpp
                                && (recv_raw.contains("::")
                                    || syms_by_type_method
                                        .contains_key(&(recv_tail, callee_name.as_str())))
                            {
                                Some(recv_tail.to_string())
                            } else {
                                None
                            };
                            type_from_receiver.set(named.is_some());
                            named.map(|t| (t, TySource::Hierarchy))
                        })
                };

                // Go element receiver: the element type of a named slice, array or map type
                // (`type RouteList []Route`). A type with no element entry is already the
                // element's: a `[]Segment` field or local is bound as `Segment`. So is a
                // `[]labels.Labels` one (`type Labels []Label`): when the element is a repo struct
                // that can't have the method (it embeds nothing) and the bound type has it, the
                // binding already named the element. An interface or library element may have it.
                let inferred_type = if go_elem_recv {
                    inferred_type.map(|(t, src)| {
                        let short = t.trim_start_matches('*');
                        let short = short.rsplit('.').next().unwrap_or(short);
                        let has = |ty: &str| syms_by_type_method.get(&(ty, callee_name.as_str())).is_some();
                        let plain_struct = |ty: &str| {
                            !supertypes_by_class.contains_key(ty)
                                && syms_by_name.get(ty).is_some_and(|v| {
                                    let mut types = v.iter().filter(|s| is_class_like(s) || s.kind == SymbolKind::Interface).peekable();
                                    types.peek().is_some() && types.all(|s| s.kind == SymbolKind::Struct)
                                })
                        };
                        match field_type_by_owner.get(&(short, "[]")) {
                            Some(e) if has(e) || !has(short) || !plain_struct(e) => ((*e).to_string(), src),
                            _ => (t, src),
                        }
                    })
                } else {
                    inferred_type
                };
                // Java `Map.Entry<K, V> e`: a class of a library, whatever classes of that name the
                // repo has.
                let inferred_type = inferred_type.filter(|(t, src)| {
                    let outer = t.rsplit_once_cc().map(|(outer, _)| outer).filter(|_| src_file.language == Language::Java);
                    let library = outer.is_some_and(|o| !known_class_names.contains(o) || library_type(src_file, o));
                    if library {
                        has_known_external_type = true;
                        external_type_is_guess = *src == TySource::Guess;
                        external_type_unproven = external_type_is_guess;
                    }
                    !library
                });
                if let Some((type_name, ty_src)) = inferred_type {
                    let java_outer =
                        type_name.rsplit_once_cc().map(|(o, _)| o).filter(|_| src_file.language == Language::Java);
                    type_is_declared = ty_src == TySource::Hierarchy;
                    let php_qualified = src_file.language == Language::Php && type_name.contains('\\');
                    let ty = if php_qualified {
                        type_name.rsplit('\\').next().unwrap_or(&type_name)
                    } else {
                        &type_name
                    };
                    let mut clean_type = ty
                        .split('<')
                        .next()
                        .unwrap_or(&type_name)
                        .trim_start_matches('&')
                        .trim_start_lit("mut ")
                        .trim()
                        .rsplit_cc()
                        .next()
                        .unwrap_or(&type_name)
                        .to_string();
                    // Follow 1-hop Python generic type aliases: `Concrete = InnerModel[int]; c = Concrete(); c.model_dump()`
                    if let Some(aliased) = fn_local_binds
                        .and_then(|m| m.get(clean_type.as_str()).copied())
                        .or_else(|| {
                            mod_local_binds
                                .and_then(|m| m.get(&clean_type))
                        })
                    {
                        if !aliased.starts_with('@') && aliased != clean_type.as_str() {
                            clean_type = aliased.to_string();
                        }
                    }
                    dispatch_type = Some(clean_type.clone());

                    // Resolve the exact class symbol `T` in lexical scope BEFORE falling back to
                    // global short-name lookup: enclosing fn -> same file -> explicit import -> star import.
                    // Prevents `class Model(Base)` in `use_lazy.py` from colliding with `tc/base.py:Model`
                    // or `tests/test_aliases.py:test_x::Model(BaseModel)` from colliding with `Model(RootModel)`!
                    let mut lex_cls: Option<&ResolverSymbol> = chain_cls.filter(|c| {
                        closure_ty.is_none() && c.name() == clean_type.as_str()
                    });
                    if php_qualified {
                        let suffix = format!("{}.php", type_name.replace('\\', "/"));
                        let mut classes = syms_by_name.get(clean_type.as_str()).into_iter()
                            .flatten().copied().filter(|c| {
                                is_class_like(c) && file_by_id.get(&c.file_id).is_some_and(|f| {
                                    f.path.strip_suffix(&suffix).is_some_and(|p| p.is_empty() || p.ends_with('/'))
                                })
                            });
                        if let (Some(class), None) = (classes.next(), classes.next()) {
                            lex_cls = Some(class);
                        }
                    }
                    if let Some(outer) = java_outer.filter(|_| lex_cls.is_none()) {
                        lex_cls = java_nested_class(outer, &clean_type, src_file, file_imports, &syms_by_name, &file_by_id);
                    }
                    if lex_cls.is_none() && caller_qname != "<module>" {
                        let fn_cls_qname = format!("{}::{}", caller_qname, clean_type);
                        if let Some(c) = sym_by_file_qname.get(&(*file_id, fn_cls_qname.as_str())) {
                            if is_class_like(c) {
                                lex_cls = Some(*c);
                            }
                        }
                    }
                    if lex_cls.is_none() {
                        if let Some(list) = syms_by_file_name.get(&(*file_id, clean_type.as_str())) {
                            let same_cls: Vec<&ResolverSymbol> = list
                                .iter()
                                .copied()
                                .filter(|s| is_class_like(s))
                                .collect();
                            if let Some(top) =
                                same_cls.iter().copied().find(|s| s.qualified_name() == clean_type)
                            {
                                lex_cls = Some(top);
                            } else if same_cls.len() == 1 {
                                lex_cls = Some(same_cls[0]);
                            }
                        }
                    }
                    if lex_cls.is_none() {
                        if let Some((dst_fid, orig_name)) =
                            file_imp_binds.and_then(|m| m.get(&clean_type))
                        {
                            let lookup_name = orig_name.as_deref().unwrap_or(&clean_type);
                            if let Some((_rfid, rsid)) = resolve_through_barrels(
                                dst_fid,
                                lookup_name,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                if let Some(c) = sym_by_id.get(&rsid) {
                                    if is_class_like(c) {
                                        lex_cls = Some(*c);
                                    }
                                }
                            }
                        }
                    }
                    if lex_cls.is_none() {
                        if let Some(stars) = star_imported_files.get(file_id) {
                            let mut hits: Vec<&ResolverSymbol> = Vec::new();
                            for &star_fid in stars {
                                if let Some((_rfid, rsid)) = resolve_through_barrels(
                                    star_fid,
                                    &clean_type,
                                    &syms_by_file_name,
                                    &barrel_star,
                                    &barrel_named,
                                    barrel_cache,
                                ) {
                                    if let Some(c) = sym_by_id.get(&rsid) {
                                        if is_class_like(c) && !hits.iter().any(|h| h.id == c.id) {
                                            hits.push(*c);
                                        }
                                    }
                                }
                            }
                            if hits.len() == 1 {
                                lex_cls = Some(hits[0]);
                            }
                        }
                    }

                    // Java: a top-level class of the caller's package needs no import. The same
                    // directory first, then the package in another source root
                    // (`guava-tests/test/p` for `guava/src/p`). A nested class of another file is
                    // not in scope by its simple name.
                    if lex_cls.is_none() && src_file.language == Language::Java {
                        let path_of = |s: &ResolverSymbol| {
                            file_by_id
                                .get(&s.file_id)
                                .filter(|f| f.language == Language::Java)
                                .map_or("", |f| f.path.as_str())
                        };
                        let top: Vec<&ResolverSymbol> = syms_by_name
                            .get(clean_type.as_str())
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(|s| {
                                is_class_like(s) && s.qualified_name() == s.name() && !path_of(s).is_empty()
                            })
                            .collect();
                        let sd = parent_dir(&src_file.path);
                        let mut pkg_cls: Vec<&ResolverSymbol> =
                            top.iter().copied().filter(|s| parent_dir(path_of(s)) == sd).collect();
                        if pkg_cls.is_empty() {
                            let sp = java_package_dir(&src_file.path);
                            pkg_cls = top.into_iter().filter(|s| java_package_dir(path_of(s)) == sp).collect();
                            let paths: Vec<&str> = pkg_cls.iter().map(|s| path_of(s)).collect();
                            prefer_caller_tree(&mut pkg_cls, &src_file.path, &paths);
                        }
                        if let [cls] = pkg_cls.as_slice() {
                            lex_cls = Some(*cls);
                        }
                    }

                    if let Some(cls) = lex_cls {
                        dispatch_class_id = Some(cls.id);
                        if let Some(mlist) =
                            methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                        {
                            let matched: Vec<&ResolverSymbol> = mlist
                                .iter()
                                .copied()
                                .filter(|dst| {
                                    !closed_here(dst)
                                        && (!matches!(
                                            src_file.language,
                                            Language::Java | Language::CSharp | Language::Cpp
                                        ) || arg_count.map_or(true, |k| dst.matches_arity(k)))
                                })
                                .collect();
                            // Java same-arity overloads (`IOUtils.consume(in)` for `consume(InputStream)`
                            // and `consume(Reader)`): the one the arguments prove. Otherwise up to
                            // three are all linked and marked ambiguous, so coverage reads partial;
                            // more never fan out. The class's own overloads come before a
                            // superclass's; an interface's implementations go first.
                            if src_file.language == Language::Java && matched.len() > 1 {
                                has_known_external_type = true;
                                if let Some(i) = java_pick(&matched) {
                                    resolved.push((matched[i], 0.94, "typed_recv_scoped"));
                                } else {
                                    java_own_overloads = true;
                                    if matched.len() <= 3 {
                                        java_overloads = matched;
                                    }
                                }
                            } else {
                                for dst in matched {
                                    resolved.push((dst, 0.96, "typed_recv_scoped"));
                                }
                            }
                        }
                        // Allow split-file `impl Type` / Go package / C++ header+source / C# partial / Ruby / Kotlin / Swift extension methods
                        if resolved.is_empty()
                            && matches!(
                                src_file.language,
                                Language::Rust
                                    | Language::Go
                                    | Language::CSharp
                                    | Language::Cpp
                                    | Language::Ruby
                                    | Language::Kotlin
                                    | Language::Swift
                            )
                        {
                            if let Some(list) =
                                syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
                            {
                                let cls_path = file_by_id
                                    .get(&cls.file_id)
                                    .map(|f| f.path.as_str())
                                    .unwrap_or("");
                                let same_scope: Vec<&&ResolverSymbol> = list
                                    .iter()
                                    .filter(|s| {
                                        let sp = file_by_id
                                            .get(&s.file_id)
                                            .map(|f| f.path.as_str())
                                            .unwrap_or("");
                                        extension_visible(s.file_id)
                                            && arg_count.map_or(true, |k| s.matches_arity(k))
                                            && (s.file_id == cls.file_id
                                                || (src_file.language == Language::Rust
                                                    && rust_ws.crate_prefix_of(sp)
                                                        == rust_ws.crate_prefix_of(cls_path))
                                                // A local trait implemented for a foreign type
                                                // (`impl PackageIdSpecQuery for PackageIdSpec`
                                                // in the caller's crate).
                                                || (src_file.language == Language::Rust
                                                    && rust_ws.same_target_or_lib(sp, &src_file.path))
                                                || (src_file.language == Language::Go
                                                    && parent_dir(sp) == parent_dir(cls_path))
                                                || (matches!(
                                                    src_file.language,
                                                    Language::Cpp
                                                        | Language::CSharp
                                                        | Language::Ruby
                                                        | Language::Kotlin
                                                        | Language::Swift
                                                ) && file_by_id
                                                    .get(&s.file_id)
                                                    .is_some_and(|f| {
                                                        languages_compatible(
                                                            src_file.language,
                                                            f.language,
                                                        )
                                                    })))
                                    })
                                    .collect();
                                if !same_scope.is_empty() && same_scope.len() <= 3 {
                                    for dst in same_scope {
                                        resolved.push((*dst, 0.94, "typed_recv_scoped"));
                                    }
                                }
                            }
                        }
                        // Walk ONLY this exact class's resolved base `sym_id`s (never another file's `Model`!)
                        if resolved.is_empty() && !java_own_overloads {
                            for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                                resolved.push((dst, 0.92, "typed_recv_inherited"));
                            }
                        }
                        // For TypeScript/JS interfaces (`private readonly routesResolver: Resolver`),
                        // interfaces don't have concrete `method_definition` bodies: dispatch to
                        // implementing classes (`RoutesResolver implements Resolver`) via `resolved_subs_by_sym_id`!
                        // Not for a Java static method (`IOIterator.adapt(it)`): no implementation
                        // inherits it.
                        let java_static = !java_overloads.is_empty() && java_overloads.iter().all(|m| m.is_static());
                        if resolved.is_empty() && cls.kind == SymbolKind::Interface && !java_static {
                            let mut visited_ids: HashSet<i64> = HashSet::new();
                            let mut id_q: std::collections::VecDeque<(i64, usize)> =
                                std::collections::VecDeque::new();
                            visited_ids.insert(cls.id);
                            id_q.push_back((cls.id, 0));
                            let mut impl_hits: Vec<&ResolverSymbol> = Vec::new();
                            while let Some((cur_id, depth)) = id_q.pop_front() {
                                if depth >= 4 {
                                    continue;
                                }
                                if let Some(subs) = resolved_subs_by_sym_id.get(&cur_id) {
                                    for &sub_id in subs {
                                        if !visited_ids.insert(sub_id) {
                                            continue;
                                        }
                                        if let Some(mlist) =
                                            methods_by_class_id.get(&(sub_id, callee_name.as_str()))
                                        {
                                            for dst in mlist {
                                                if Some(dst.id) == src_sym_id {
                                                    continue;
                                                }
                                                let dst_ok = file_by_id
                                                    .get(&dst.file_id)
                                                    .map(|df| {
                                                        languages_compatible(
                                                            src_file.language,
                                                            df.language,
                                                        ) && (src_is_test
                                                            || (!dst.is_test && !df.is_test))
                                                    })
                                                    .unwrap_or(false);
                                                if dst_ok
                                                    && !impl_hits.iter().any(|h| h.id == dst.id)
                                                {
                                                    impl_hits.push(*dst);
                                                }
                                            }
                                        }
                                        id_q.push_back((sub_id, depth + 1));
                                    }
                                }
                            }
                            if !impl_hits.is_empty() && impl_hits.len() <= 6 {
                                for dst in impl_hits {
                                    resolved.push((dst, 0.86, "interface_impl_method"));
                                }
                            }
                        }
                        // Rust: a method the type does not declare itself is a default method of a
                        // trait, and the language only allows the call when that trait is in scope:
                        // imported by name, or declared in this file or a glob-imported one.
                        if resolved.is_empty() && src_file.language == Language::Rust {
                            let is_trait_method = |m: &ResolverSymbol| {
                                m.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| {
                                    sym_by_file_qname
                                        .get(&(m.file_id, owner))
                                        .is_some_and(|o| o.kind == SymbolKind::Trait)
                                }) && arg_count.map_or(true, |k| m.matches_arity(k))
                            };
                            let mut in_scope: Vec<&ResolverSymbol> = Vec::new();
                            for fid in std::iter::once(file_id)
                                .chain(star_imported_files.get(file_id).into_iter().flatten())
                            {
                                for m in syms_by_file_name
                                    .get(&(*fid, callee_name.as_str()))
                                    .into_iter()
                                    .flatten()
                                {
                                    if is_trait_method(m) {
                                        in_scope.push(*m);
                                    }
                                }
                            }
                            for (dst_fid, trait_name) in
                                file_imp_binds.into_iter().flat_map(|m| m.targets())
                            {
                                let Some(list) =
                                    syms_by_type_method.get(&(trait_name, callee_name.as_str()))
                                else {
                                    continue;
                                };
                                if !list.iter().any(|m| is_trait_method(m)) {
                                    continue;
                                }
                                let Some((trait_fid, _)) = resolve_through_barrels(
                                    dst_fid,
                                    trait_name,
                                    &syms_by_file_name,
                                    &barrel_star,
                                    &barrel_named,
                                    barrel_cache,
                                ) else {
                                    continue;
                                };
                                in_scope.extend(
                                    list.iter()
                                        .copied()
                                        .filter(|m| m.file_id == trait_fid && is_trait_method(m)),
                                );
                            }
                            in_scope.sort_by_key(|m| m.id);
                            in_scope.dedup_by_key(|m| m.id);
                            if let [only] = in_scope.as_slice() {
                                resolved.push((*only, 0.92, "typed_recv_inherited"));
                            }
                        }
                        // Since `clean_type` resolved to a concrete local/imported class `cls` that
                        // does NOT have `callee_name`, block Priority 2d/5 from guessing an unrelated method!
                        // A guessed type may be the wrong class, so it never blocks them.
                        if resolved.is_empty() && ty_src != TySource::Guess {
                            has_known_external_type = true;
                        }
                    } else {
                        if let Some(list) =
                            syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
                        {
                            // Prefer methods in imported files or same file; for Java same-package
                            // siblings (no explicit import), link only when the method name is
                            // unambiguous (not overloaded) so calls like `IOUtils.copy(...)` are
                            // never fanned out across every overload.
                            let scoped: Vec<&&ResolverSymbol> = list
                                .iter()
                                .filter(|s| {
                                    s.file_id == *file_id
                                        || file_imports
                                            .map(|imps| imps.contains(&s.file_id))
                                            .unwrap_or(false)
                                })
                                .collect();
                            // Java siblings of the caller's package (no import needed). The package
                            // is read from the source layout, so `src/test/java/p` and
                            // `src/main/java/p` are one package.
                            let mut java_same_pkg: Vec<&ResolverSymbol> =
                                if scoped.is_empty() && src_file.language == Language::Java {
                                    let sp = java_package_dir(&src_file.path);
                                    list.iter()
                                        .copied()
                                        .filter(|s| {
                                            arg_count.map_or(true, |k| s.matches_arity(k))
                                                && file_by_id.get(&s.file_id).is_some_and(|f| {
                                                    f.language == Language::Java
                                                        && java_package_dir(&f.path) == sp
                                                })
                                        })
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                            let pkg_paths: Vec<&str> = java_same_pkg
                                .iter()
                                .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                                .collect();
                            prefer_caller_tree(&mut java_same_pkg, &src_file.path, &pkg_paths);
                            if !scoped.is_empty() {
                                for dst in scoped {
                                    resolved.push((*dst, 0.96, "typed_recv_scoped"));
                                }
                            } else if java_same_pkg.len() == 1 {
                                resolved.push((java_same_pkg[0], 0.96, "typed_recv_scoped"));
                            } else {
                                // Prefer exported (`pub`) production definitions over crate-internal helpers
                                // when multiple same-name types exist across modules (e.g. `runtime::Handle::current`
                                // vs internal `scheduler::Handle::current` / `time::Handle::current`).
                                let prod_list: Vec<&&ResolverSymbol> = list
                                    .iter()
                                    .filter(|s| {
                                        !s.is_test
                                            && file_by_id
                                                .get(&s.file_id)
                                                .map(|f| {
                                                    !f.is_test
                                                        && languages_compatible(
                                                            src_file.language,
                                                            f.language,
                                                        )
                                                        && (src_file.language != Language::Rust
                                                            || rust_ws.can_reach(
                                                                &src_file.path,
                                                                &f.path,
                                                                src_is_test,
                                                            ))
                                                })
                                                .unwrap_or(false)
                                    })
                                    .collect();
                                // Java: only the overloads that fit the arity, and of two copies of
                                // one source tree the one under the caller's root.
                                let java = src_file.language == Language::Java;
                                let narrow = |v: &mut Vec<&&ResolverSymbol>| {
                                    if !java {
                                        return;
                                    }
                                    if v.iter().any(|s| arg_count.map_or(true, |k| s.matches_arity(k))) {
                                        v.retain(|s| arg_count.map_or(true, |k| s.matches_arity(k)));
                                    }
                                    let paths: Vec<&str> = v
                                        .iter()
                                        .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                                        .collect();
                                    prefer_caller_tree(v, &src_file.path, &paths);
                                };
                                let mut prod_list = prod_list;
                                narrow(&mut prod_list);
                                let exported_prod: Vec<&&ResolverSymbol> = prod_list
                                    .iter()
                                    .copied()
                                    .filter(|s| s.exported)
                                    .collect();
                                let chosen: &[&&ResolverSymbol] =
                                    if !exported_prod.is_empty() && exported_prod.len() <= 3 {
                                        &exported_prod
                                    } else if !prod_list.is_empty() {
                                        &prod_list
                                    } else {
                                        &[]
                                    };
                                let mut all_list: Vec<&&ResolverSymbol> = list
                                    .iter()
                                    .filter(|s| {
                                        file_by_id.get(&s.file_id).is_some_and(|f| {
                                            languages_compatible(src_file.language, f.language)
                                        })
                                    })
                                    .collect();
                                narrow(&mut all_list);
                                if !chosen.is_empty() && chosen.len() <= 3 {
                                    for dst in chosen {
                                        resolved.push((**dst, 0.88, "typed_recv_global"));
                                    }
                                } else if all_list.len() <= 3 && src_file.language != Language::Rust {
                                    for dst in all_list {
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
                                &class_bases,
                                &syms_by_type_method,
                                &file_by_id,
                            ) {
                                resolved.push((dst, 0.92, "typed_recv_inherited"));
                            }
                        }
                    }
                    // Q3.4: C# extension methods (`static R M(this TargetType x, ...)`) on `clean_type`
                    // or any of its base classes / implemented interfaces.
                    if resolved.is_empty()
                        && src_file.language == Language::CSharp
                        && !csharp_ext_methods.is_empty()
                    {
                        let mut ext_targets: Vec<&str> = vec![clean_type.as_str()];
                        if let Some(cls) = lex_cls {
                            let mut seen_ids: HashSet<i64> = HashSet::new();
                            let mut q: std::collections::VecDeque<(i64, usize)> =
                                std::collections::VecDeque::new();
                            seen_ids.insert(cls.id);
                            q.push_back((cls.id, 0));
                            while let Some((cid, d)) = q.pop_front() {
                                if d >= 4 {
                                    continue;
                                }
                                if let Some(bases) = resolved_bases_by_sym_id.get(&cid) {
                                    for &bid in bases {
                                        if seen_ids.insert(bid) {
                                            if let Some(bs) = sym_by_id.get(&bid) {
                                                if !ext_targets.contains(&bs.name()) {
                                                    ext_targets.push(bs.name());
                                                }
                                            }
                                            q.push_back((bid, d + 1));
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(sups) = supertypes_by_class.get(clean_type.as_str()) {
                            for sup in sups {
                                if !ext_targets.contains(sup) {
                                    ext_targets.push(*sup);
                                }
                            }
                        }
                        for target_ty in ext_targets {
                            if let Some(hits) =
                                csharp_ext_methods.get(&(target_ty, callee_name.as_str()))
                            {
                                for &(ext_fid, ext_owner) in hits {
                                    if let Some(list) =
                                        syms_by_file_name.get(&(ext_fid, callee_name.as_str()))
                                    {
                                        for dst in list {
                                            let owner_ok = ext_owner.is_empty()
                                                || dst.qualified_name().rsplit_once_cc().is_some_and(
                                                    |(o, _)| {
                                                        o == ext_owner
                                                            || o.rsplit_cc().next()
                                                                == Some(ext_owner)
                                                    },
                                                );
                                            if owner_ok
                                                && arg_count.map_or(true, |k| {
                                                    dst.matches_arity(k.saturating_add(1))
                                                })
                                                && !resolved.iter().any(|(r, _, _)| r.id == dst.id)
                                            {
                                                resolved.push((*dst, 0.90, "csharp_ext_method"));
                                                has_known_external_type = false;
                                            }
                                        }
                                    }
                                }
                            }
                            if !resolved.is_empty() {
                                break;
                            }
                        }
                    }
                    // Kotlin: an extension function is in scope only in its package or through an
                    // import. One reached through the receiver's type from elsewhere is another
                    // package's same-named extension (`HttpMessage.contentLength()` in a file that
                    // imports only `ApplicationRequest.contentLength()`).
                    // A guessed receiver type that only reached such extensions was a wrong guess.
                    if src_file.language == Language::Kotlin && !resolved.is_empty() {
                        resolved.retain(|(d, _, _)| {
                            !d.is_kt_ext()
                                || extension_visible(d.file_id)
                                || kotlin_fn_visible(d.file_id, callee_name.as_str())
                        });
                        if resolved.is_empty() {
                            has_known_external_type = false;
                            if ty_src == TySource::Guess {
                                dispatch_type = None;
                            }
                        }
                    }
                    // If the receiver has a known UpperCamelCase type that does NOT exist in this repo
                    // (e.g. `self._pool = httpcore.ConnectionPool(...)`, `Generator`, `Vec`, `Context`),
                    // never fall through to untyped Priority 2d or Priority 5 and match an unrelated repo method!
                    // A guessed external type blocks them too, except in PHP, where a closure
                    // parameter or chain typed by name only is often the wrong class.
                    if resolved.is_empty()
                        && (ty_src != TySource::Guess || src_file.language != Language::Php)
                        && clean_type
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_uppercase())
                            .unwrap_or(false)
                        && !syms_by_name.contains_key(clean_type.as_str())
                        && !supertypes_by_class.contains_key(clean_type.as_str())
                    {
                        // Rust, Java and Kotlin only: in Swift a local of a library type (`let
                        // container = try decoder.container(...)`) and in JS a DOM object
                        // (`dispatchEvent`) share method names with repo types.
                        external_type_is_guess = !has_known_external_type
                            && ty_src == TySource::Guess
                            && matches!(
                                src_file.language,
                                Language::Rust | Language::Java | Language::Kotlin
                            );
                        external_type_unproven = !has_known_external_type
                            && (ty_src == TySource::Guess
                                || !names_library_type(src_file.language, &clean_type, type_from_receiver.get()));
                        has_known_external_type = true;
                    }
                    // Java, Kotlin, PHP: the receiver's type is a library's (`Entry` of `java.util.Map`,
                    // not the repo's `Multiset.Entry`), so no repo class of that name has the method.
                    // Kotlin extension functions still reach it. A receiver written with its package
                    // (`com.google.common.base.Optional.of(..)`) does not go through the import.
                    let with_package = recv.strip_suffix(clean_type.as_str()).is_some_and(|p| {
                        p.ends_with('.') && p.starts_with(|c: char| c.is_ascii_lowercase())
                    });
                    if ty_src != TySource::Guess
                        && !php_qualified
                        && !with_package
                        && java_outer.is_none()
                        && library_type(src_file, &clean_type)
                    {
                        resolved.retain(|(d, _, _)| d.is_kt_ext());
                        java_overloads.clear();
                        if resolved.is_empty() {
                            has_known_external_type = true;
                            external_type_is_guess = false;
                            external_type_unproven = false;
                            dispatch_class_id = None;
                        }
                    }
                    // TS/JS: the receiver's type is imported from an external package
                    // (`import { Worker } from 'node:worker_threads'; new Worker(..).on(..)`), even if the
                    // repo has its own symbols of that name.
                    if resolved.is_empty()
                        && matches!(
                            src_file.language,
                            Language::TypeScript | Language::Tsx | Language::JavaScript
                        )
                        && ts_external_bindings
                            .get(file_id)
                            .is_some_and(|s| s.contains(clean_type.as_str()))
                        && file_imp_binds.and_then(|m| m.get(clean_type.as_str())).is_none()
                    {
                        has_known_external_type = true;
                        external_type_is_guess = false;
                        external_type_unproven = outside(&[clean_type.as_str()]) != CallResult::Outside;
                    }
                }
            }
            if resolved.is_empty() && !java_overloads.is_empty() {
                for dst in java_overloads.drain(..) {
                    resolved.push((dst, 0.80, "overload_ambiguous"));
                }
            }
            // Swift: a call on a library type (`[1, 2].uniquing()`, `String(x).snakeCased()`)
            // reaches a method the repo adds in an extension of a library type or protocol
            // (`extension Sequence`). Link it when exactly one such method fits the labels.
            if resolved.is_empty()
                && src_file.language == Language::Swift
                && recv_tail != "Self"
                && recv_tail.starts_with(|c: char| c.is_ascii_uppercase())
                && recv_tail.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                let declares_type = |name: &str| {
                    syms_by_name.get(name).is_some_and(|v| {
                        v.iter().any(|s| {
                            matches!(
                                s.kind,
                                SymbolKind::Class
                                    | SymbolKind::Struct
                                    | SymbolKind::Enum
                                    | SymbolKind::Interface
                                    | SymbolKind::TypeAlias
                            )
                        })
                    })
                };
                if !declares_type(recv_tail) {
                    let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = syms_by_name
                        .get(callee_name.as_str())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|d| {
                            d.kind == SymbolKind::Method
                                && Some(d.id) != src_sym_id
                                && file_by_id.get(&d.file_id).is_some_and(|f| f.language == Language::Swift)
                                && d.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                                    let o = o.rsplit_cc().next().unwrap_or(o);
                                    !declares_type(o) && swift_stdlib_conforms(recv_tail, o)
                                })
                        })
                        .map(|d| (d, 0.7, "swift_libtype_ext"))
                        .collect();
                    if let Some(call) = call_labels {
                        swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
                    }
                    if hits.len() == 1 {
                        resolved.push(hits[0]);
                    }
                }
            }

            // 2d: Receiver is unknown:
            //   (i) First check same-file methods (`zones.when(...)` inside `ics.rs` where `Zones::when`
            //       is defined in the same file — never creates cross-file cycles!).
            //   (ii) Then check imported files for matching methods.
            // NEVER run 2d for:
            //   - `self.`/`this.`/`super.` calls
            //   - explicit UpperCamelCase type receivers (`Box::new`, `Vec::new`, `Map::new`):
            //     if 2b/2c didn't find `Type::method`, it is an external type (stdlib/third-party),
            //     NEVER an unrelated `Workspace::new` or `DocumentEditor::new`!
            //   - generic constructor/stdlib/trait names (`new`, `default`, `from`, `into`, `clone`, etc.)
            //   - Rust dot-calls (`cx.new(...)`) targeting associated functions without a `self` receiver!
            let recv_tail_is_type = recv_tail
                .chars()
                .next()
                .map(|c| c.is_ascii_uppercase())
                .unwrap_or(false);
            let is_generic_ctor_or_stdlib = matches!(
                callee_name.as_str(),
                "new"
                    | "default"
                    | "from"
                    | "into"
                    | "try_from"
                    | "try_into"
                    | "clone"
                    | "fmt"
                    | "drop"
                    | "eq"
                    | "ne"
                    | "cmp"
                    | "partial_cmp"
                    | "hash"
                    | "deref"
                    | "deref_mut"
                    | "as_ref"
                    | "as_mut"
                    | "borrow"
                    | "borrow_mut"
                    | "next"
                    | "poll"
            ) || ignored_calls.contains(callee_name.as_str());
            let is_rust_dot_call = src_file.language == Language::Rust && !recv_raw.contains("::");
            if resolved.is_empty()
                && !is_super_recv
                && !is_self_recv_call
                && !recv_tail_is_type
                && !has_known_external_type
                && (!is_generic_ctor_or_stdlib
                    || (src_file.language == Language::JavaScript && callee_name.as_str() == "clone"))
            {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                    let same_file_methods: Vec<&ResolverSymbol> = list
                        .iter()
                        .copied()
                        .filter(|dst| {
                            Some(dst.id) != src_sym_id
                                && (dst.kind == SymbolKind::Method
                                    // PHP `$x->f()` / `X::f()` never calls a plain function.
                                    || (!matches!(src_file.language, Language::Rust | Language::Php)
                                        && dst.kind == SymbolKind::Function))
                                && (!is_rust_dot_call || dst.has_rust_self_param())
                        })
                        .collect();
                    if same_file_methods.len() == 1 {
                        resolved.push((same_file_methods[0], 0.85, "same_file_method"));
                    }
                }
                if resolved.is_empty() {
                    if let Some(list) = escaping_by_file_name.get(&(*file_id, callee_name.as_str()))
                    {
                        let esc_hits: Vec<&ResolverSymbol> = list
                            .iter()
                            .copied()
                            .filter(|dst| Some(dst.id) != src_sym_id)
                            .collect();
                        if esc_hits.len() == 1 {
                            resolved.push((esc_hits[0], 0.85, "same_file_method"));
                        }
                    }
                }
            }
            if resolved.is_empty()
                && !is_super_recv
                && !is_self_recv_call
                && !recv_tail_is_type
                && !has_known_external_type
                && !is_generic_ctor_or_stdlib
            {
                if let Some(imps) = imports_by_path() {
                    let mut imp_hits: Vec<&ResolverSymbol> = Vec::new();
                    for dst_fid in imps {
                        let dst_ok = file_by_id
                            .get(dst_fid)
                            .map(|df| {
                                languages_compatible(src_file.language, df.language)
                                    && (src_file.language != Language::Rust
                                        || rust_ws.can_reach(&src_file.path, &df.path, src_is_test))
                            })
                            .unwrap_or(false);
                        if !dst_ok {
                            continue;
                        }
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                        {
                            let same_crate = src_file.language == Language::Rust
                                && rust_ws.crate_prefix_of(&src_file.path)
                                    == file_by_id
                                        .get(dst_fid)
                                        .and_then(|df| rust_ws.crate_prefix_of(&df.path));
                            for dst in list {
                                // In Rust, a dot-method call `x.foo()` cannot invoke a bare free function,
                                // an associated function without `self` (`Workspace::new`), or a private
                                // method defined in another crate!
                                if is_rust_dot_call {
                                    if dst.kind == SymbolKind::Function
                                        || !dst.has_rust_self_param()
                                    {
                                        continue;
                                    }
                                    if !dst.exported && !same_crate {
                                        continue;
                                    }
                                }
                                if dst.file_private && dst.file_id != *file_id {
                                    continue;
                                }
                                imp_hits.push(*dst);
                            }
                        }
                    }
                    if imp_hits.is_empty() {
                        for dst_fid in imps {
                            if let Some(list) =
                                escaping_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                            {
                                for dst in list {
                                    imp_hits.push(*dst);
                                }
                            }
                        }
                    }
                    if let Some(root) = recv_member_root.as_deref() {
                        let owned_by_root = imp_hits.iter().any(|d| {
                            d.qualified_name()
                                .rsplit_once_cc()
                                .is_some_and(|(owner, _)| owner.rsplit_cc().next() == Some(root))
                        });
                        if owned_by_root {
                            imp_hits.clear();
                        }
                    }
                    // PHP: `$builder->select()` with `select` in several imported files: keep the
                    // class this file imports under the variable's name (`use ...\Query\Builder;`
                    // rather than `use ...\Eloquent\Builder as EloquentBuilder;`).
                    if src_file.language == Language::Php && imp_hits.len() > 1 {
                        let mut chars = recv_tail.chars();
                        let class_name: Option<String> = chars
                            .next()
                            .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str());
                        let named_fid = class_name
                            .as_deref()
                            .and_then(|n| file_imp_binds.and_then(|b| b.get(n)))
                            .map(|(fid, _)| fid);
                        if let Some(fid) = named_fid {
                            if imp_hits.iter().any(|d| d.file_id == fid) {
                                imp_hits.retain(|d| d.file_id == fid);
                            }
                        }
                    }
                    if imp_hits.len() == 1 {
                        // Unknown-receiver heuristic dot-call: keep below `cycles` 0.80 confidence gate
                        resolved.push((imp_hits[0], 0.72, "imported_file_method"));
                    } else if imp_hits.len() == 2 {
                        for dst in imp_hits {
                            resolved.push((dst, 0.65, "imported_file_method_multi"));
                        }
                    }
                }
            }
            // C# extension method on a receiver of unknown type (`User.GetUserId()`, a property of
            // a framework base class): the extension methods of that name whose parameters fit the
            // call (the `this` parameter counts), when at most three do.
            // A receiver of a known non-repo type (`string key`) takes only extensions of that
            // type, of `object` or of a type parameter (`this T value`).
            let cs_recv_is_repo_type = !recv.contains('.')
                && !recv.contains('(')
                && known_class_names.contains(recv);
            // A repo type named like the receiver (`User.GetUserId()` next to a `User` entity)
            // that has no such member is not the receiver: C# would reject the call.
            let cs_recv_ty_hint = dispatch_type
                .as_deref()
                .or_else(|| cs_recv_is_repo_type.then_some(recv));
            // An instance method that takes other arguments does not hide an extension method
            // (`item.HasImage(type)` next to `BaseItem.HasImage(type, index)`).
            let cs_arity_miss = src_file.language == Language::CSharp
                && !resolved.is_empty()
                && arg_count.is_some_and(|k| {
                    resolved.iter().all(|(d, _, why)| {
                        !d.matches_arity(if *why == "csharp_ext_method" { k.saturating_add(1) } else { k })
                    })
                });
            if cs_arity_miss {
                resolved.clear();
            }
            if resolved.is_empty()
                && src_file.language == Language::CSharp
                && !is_super_recv
                && cs_recv_ty_hint.is_none_or(|t| {
                    !known_class_names.contains(t)
                        || cs_arity_miss
                        || syms_by_type_method.get(&(t, callee_name.as_str())).is_none()
                })
            {
                // The hint type and its supertypes, which its extensions may extend.
                let mut cs_hint_types: Vec<&str> = Vec::new();
                if let Some(t) = cs_recv_ty_hint {
                    cs_hint_types.push(t);
                    let mut i = 0;
                    while i < cs_hint_types.len() && cs_hint_types.len() < 32 {
                        if let Some(sups) = supertypes_by_class.get(cs_hint_types[i]) {
                            for sup in sups {
                                let sup = sup.split('<').next().unwrap_or(sup).trim();
                                if !cs_hint_types.contains(&sup) {
                                    cs_hint_types.push(sup);
                                }
                            }
                        }
                        i += 1;
                    }
                }
                if let Some(exts) = csharp_ext_by_name.get(callee_name.as_str()) {
                    let mut hits: Vec<&ResolverSymbol> = Vec::new();
                    for &(ext_fid, ext_owner, ext_ty) in exts {
                        // A typed receiver takes extensions of its type, `object` or a type
                        // parameter; a repo type (often guessed from a property name) also takes
                        // extensions of a non-repo type, which its typed tier never tried.
                        if let Some(t) = cs_recv_ty_hint {
                            let generic = ext_ty.len() <= 2 && ext_ty.starts_with('T')
                                || ext_ty.len() > 1 && ext_ty.starts_with('T') && ext_ty[1..].starts_with(|c: char| c.is_ascii_uppercase());
                            let foreign = known_class_names.contains(t) && !known_class_names.contains(ext_ty);
                            let inherited = cs_hint_types.contains(&ext_ty);
                            if !(ext_ty.eq_ignore_ascii_case(t) || ext_ty == "object" || generic || foreign || inherited) {
                                continue;
                            }
                        }
                        let Some(list) = syms_by_file_name.get(&(ext_fid, callee_name.as_str())) else {
                            continue;
                        };
                        for dst in list {
                            let owner_ok = ext_owner.is_empty()
                                || dst.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                                    o == ext_owner || o.rsplit_cc().next() == Some(ext_owner)
                                });
                            if owner_ok
                                && arg_count.is_none_or(|k| dst.matches_arity(k.saturating_add(1)))
                                && !hits.iter().any(|h| h.id == dst.id)
                            {
                                hits.push(*dst);
                            }
                        }
                    }
                    if hits.len() > 1 && !src_is_test {
                        hits.retain(|d| !d.is_test && !file_by_id.get(&d.file_id).is_some_and(|f| f.is_test));
                    }
                    if hits.len() == 1 {
                        resolved.push((hits[0], 0.75, "csharp_ext_untyped"));
                    } else if hits.len() <= 3 {
                        for dst in hits {
                            resolved.push((dst, 0.65, "csharp_ext_untyped"));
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
                    .map(|s| s.contains(callee_name.as_str()))
                    .unwrap_or(false)
                && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
            {
                results.set(CallResult::Outside);
                continue;
            }
            if src_file.language == Language::Python
                && py_external_bindings
                    .get(file_id)
                    .map(|s| s.contains(callee_name.as_str()))
                    .unwrap_or(false)
                && file_imp_binds.and_then(|m| m.get(callee_name.as_str())).is_none()
                && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
                && lookup_local_bind(callee_name).is_none()
            {
                results.set(outside(&[callee_name.as_str()]));
                continue;
            }
            // Destructured local: `(key, from_value)` for `@destr:<key>` (true) / `@param:<key>` (false).
            // Only the property key is ever looked up, never the local name.
            // (key, value-destructured, function the value came from, array element)
            let mut destr_key: Option<(String, bool, Option<String>, bool)> = None;
            // C# local function of the caller's method (or an enclosing one): it shadows every
            // member of that name.
            if src_file.language == Language::CSharp {
                if let Some(target_q) = lookup_local_bind(callee_name).and_then(|t| t.strip_prefix("@fn:")) {
                    if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.96, "local_fn"));
                        }
                    }
                }
            }
            // 0b: In TS/TSX/JS, skip bare calls to external package imports or local parameters/variables
            // (e.g. `new Promise((resolve) => { resolve(1); })`, `<ExternalDialog />`)
            if matches!(
                src_file.language,
                Language::TypeScript | Language::Tsx | Language::JavaScript
            ) {
                if ts_external_bindings
                    .get(file_id)
                    .map(|s| s.contains(callee_name.as_str()))
                    .unwrap_or(false)
                    && file_imp_binds.and_then(|m| m.get(callee_name.as_str())).is_none()
                    && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
                    && lookup_local_bind(callee_name).is_none()
                {
                    results.set(outside(&[callee_name.as_str()]));
                    continue;
                }
                if let Some(local_tag) = lookup_local_bind(callee_name) {
                    if let Some(target_q) = local_tag.strip_prefix("@fn:") {
                        if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                            if Some(dst.id) != src_sym_id {
                                resolved.push((*dst, 0.96, "local_fn"));
                            } else {
                                results.set(CallResult::Linked);
                                continue;
                            }
                        } else {
                            results.set(CallResult::LocalValue);
                            continue;
                        }
                    } else if local_tag == "@local"
                        || local_tag == crate::parser::TS_PATTERN_LOCAL_TAG
                        || local_tag.starts_with("@obj")
                    {
                        results.set(CallResult::LocalValue);
                        continue;
                    } else if let Some(key) = local_tag.strip_prefix("@destr:") {
                        let (key, hint) = split_destr_tag(key);
                        let (key, array) = match key.strip_prefix(crate::parser::TS_ARRAY_ELEM_MARK) {
                            Some(elem) => (elem, true),
                            None => (key, false),
                        };
                        destr_key = Some((key.to_string(), true, hint.map(str::to_string), array));
                    } else if let Some(key) = local_tag.strip_prefix("@param:") {
                        destr_key = Some((key.to_string(), false, None, false));
                    } else if matches!(local_tag, "any" | "unknown")
                        && is_fn_scope_bound(callee_name)
                    {
                        // Function-local value annotated `any` / `unknown` (`(handler: any) => handler()`):
                        // a parameter or variable of unknown type, never a declaration found by name.
                        results.set(CallResult::LocalValue);
                        continue;
                    }
                }
            }
            // Java: the calling class or one around it has a method of this name, its own or
            // inherited. An anonymous class (`java_anon`) has those of its supertype as well.
            let java_member_in_scope = || {
                let has = |id: i64| {
                    methods_by_class_id.get(&(id, callee_name.as_str())).is_some_and(|l| !l.is_empty())
                        || !resolve_method_in_base_ids(id, callee_name).is_empty()
                };
                let mut scope = owner_caller;
                while let Some((owner, _)) = scope.rsplit_once_cc() {
                    if sym_by_file_qname.get(&(*file_id, owner)).is_some_and(|c| has(c.id)) {
                        return true;
                    }
                    scope = owner;
                }
                java_anon.is_some_and(|ty| {
                    syms_by_name.get(ty).into_iter().flatten().any(|c| {
                        matches!(c.kind, SymbolKind::Class | SymbolKind::Interface)
                            && file_by_id.get(&c.file_id).is_some_and(|f| f.language == Language::Java)
                            && has(c.id)
                    })
                })
            };
            // 1a: Explicit imported symbol binding (a renamed destructured local never names an import;
            // `const { t } = useI18n()` next to `import { t }` keeps today's import link; an array
            // element is positional and never names an import)
            if resolved.is_empty()
                && destr_key
                    .as_ref()
                    .is_none_or(|(k, _, _, array)| !*array && k.as_str() == callee_name.as_str())
            {
                // Java: `import static a.b.C.m;` brings the methods `m` of class `C`, its own or
                // inherited, unless the calling class or one around it has an `m` too.
                if src_file.language == Language::Java {
                    for dst_fid in file_imp_binds.into_iter().flat_map(|b| b.files(callee_name.as_str())) {
                        let class = file_by_id.get(&dst_fid).and_then(|f| {
                            let stem = Path::new(&f.path).file_stem()?.to_str()?;
                            sym_by_file_qname.get(&(dst_fid, stem)).copied()
                        });
                        let mut found: Vec<&ResolverSymbol> = Vec::new();
                        if let Some(class) = class.filter(|_| !java_member_in_scope()) {
                            found.extend(methods_by_class_id.get(&(class.id, callee_name.as_str())).into_iter().flatten());
                            if found.is_empty() {
                                found = resolve_method_in_base_ids(class.id, callee_name);
                            }
                        }
                        found.retain(|m| arg_count.is_none_or(|k| m.matches_arity(k)));
                        resolved.extend(found.into_iter().map(|m| (m, 1.0, "imported_symbol")));
                    }
                } else if let Some(binds) = file_imp_binds {
                    if let Some((dst_fid, orig_name)) = binds.get(callee_name.as_str()) {
                        let target_name = orig_name.as_deref().unwrap_or(callee_name);
                        if let Some(list) =
                            syms_by_file_name.get(&(dst_fid, target_name))
                        {
                            for dst in list {
                                if matches!(
                                    src_file.language,
                                    Language::Rust
                                        | Language::Python
                                        | Language::TypeScript
                                        | Language::Tsx
                                        | Language::JavaScript
                                ) && dst.kind == SymbolKind::Method
                                {
                                    continue;
                                }
                                if matches!(
                                    src_file.language,
                                    Language::TypeScript | Language::Tsx | Language::JavaScript
                                ) && matches!(dst.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                                {
                                    continue;
                                }
                                resolved.push((*dst, 1.0, "imported_symbol"));
                            }
                        }
                    }
                }
            }

            // `@destr:<key>` / `@param:<key>`: skip every by-name tier (same file, Tauri, global) and
            // follow ONLY the destructured key into escaping closures (same file, then imported files);
            // a value-destructured key (`@destr:`) may also name an exported symbol of an imported file
            // (directly or through a re-export barrel). No match means no edge.
            if let Some((key, from_value, hint, array)) =
                destr_key.as_ref().map(|(k, v, h, a)| (k.as_str(), *v, h.as_deref(), *a))
            {
                // Array element `const [, startTransition] = useTransition()`: positional, so its own
                // name is followed ONLY to escaping closures in a file that declares the source hook
                // (any top-level symbol named `useTransition`, an alias constant included): the same
                // file first, then imported files. No test-nested helpers, exports or barrels; no hook,
                // or a hook declared elsewhere (`useNodesState()` from a package), means no edge.
                if resolved.is_empty() && array {
                    let declares_hook = |fid: i64| -> bool {
                        hint.is_some_and(|h| {
                            syms_by_file_name
                                .get(&(fid, h))
                                .is_some_and(|list| list.iter().any(|s| s.qualified_name() == h))
                        })
                    };
                    let closures_in = |fid: i64| -> Vec<&ResolverSymbol> {
                        if !declares_hook(fid) {
                            return Vec::new();
                        }
                        escaping_by_file_name
                            .get(&(fid, key))
                            .map(|list| {
                                list.iter()
                                    .copied()
                                    .filter(|dst| {
                                        Some(dst.id) != src_sym_id
                                            && dst.qualified_name().rsplit_once_cc().is_some_and(
                                                |(owner, _)| {
                                                    caller_qname.as_str() != owner
                                                        && !caller_qname
                                                            .strip_prefix(owner)
                                                            .is_some_and(|rest| rest.starts_with("::"))
                                                },
                                            )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                    let same = closures_in(*file_id);
                    if !same.is_empty() {
                        if same.len() == 1 {
                            resolved.push((same[0], 0.88, "same_file"));
                        }
                    } else if let Some(imps) = imports_by_path() {
                        let mut hits: Vec<&ResolverSymbol> = Vec::new();
                        for dst_fid in imps {
                            hits.extend(closures_in(*dst_fid));
                        }
                        if !hits.is_empty() && hits.len() <= 3 {
                            for dst in hits {
                                resolved.push((dst, 0.85, "imported_file"));
                            }
                        }
                    }
                    if resolved.is_empty() {
                        results.set(CallResult::NotVisible);
                        continue;
                    }
                }
                if resolved.is_empty() {
                    // `{ mutate: save } = useSave()` where the file holding an escaping closure also
                    // declares a top-level FUNCTION `useSave` (an alias constant such as
                    // `export const useSave = useSavePolyfill` does not count): closures owned by
                    // `useSave` win, and a closure owned by a DIFFERENT exported function is never what
                    // `useSave()` returns (`useInstallOrUpdate()` vs `useReferenceSettings::mutate`).
                    // Closures of non-exported functions stay (`useX = () => useXBase()` wrappers), as do
                    // test-file helpers, whose flat qnames carry no owner.
                    let source_owner = |fid: i64, dst: &ResolverSymbol| -> Option<bool> {
                        let h = hint?;
                        let (owner, _) = dst.qualified_name().rsplit_once_cc()?;
                        let owner_top = owner.split("::").next().unwrap_or(owner);
                        if owner_top == h {
                            return Some(true);
                        }
                        let defines_source = syms_by_file_name.get(&(fid, h)).is_some_and(|list| {
                            list.iter()
                                .any(|s| s.qualified_name() == h && s.kind == SymbolKind::Function)
                        });
                        let owner_exported = sym_by_file_qname
                            .get(&(fid, owner_top))
                            .is_some_and(|o| o.exported);
                        (defines_source && owner_exported).then_some(false)
                    };
                    // Keep hits owned by the source function when there are any, else drop the ones
                    // owned by another exported function.
                    let narrow_to_source = |hits: &mut Vec<(i64, &ResolverSymbol)>| {
                        if hits.iter().any(|(fid, d)| source_owner(*fid, d) == Some(true)) {
                            hits.retain(|(fid, d)| source_owner(*fid, d) == Some(true));
                        } else {
                            hits.retain(|(fid, d)| source_owner(*fid, d) != Some(false));
                        }
                    };
                    // A function never destructures its OWN closure out of a call result
                    // (`useConfig() { const { handleModelChanged: h } = useConfigVision(); h() }` must not
                    // pick `useConfig::handleModelChanged`), so skip same-file hits owned by the caller.
                    let not_own_closure = |dst: &&ResolverSymbol| -> bool {
                        if Some(dst.id) == src_sym_id {
                            return false;
                        }
                        match dst.qualified_name().rsplit_once_cc() {
                            Some((owner, _)) => {
                                caller_qname.as_str() != owner
                                    && !caller_qname
                                        .strip_prefix(owner)
                                        .is_some_and(|rest| rest.starts_with("::"))
                            }
                            None => true,
                        }
                    };
                    let mut esc_same_f: Vec<(i64, &ResolverSymbol)> = escaping_by_file_name
                        .get(&(*file_id, key))
                        .map(|list| {
                            list.iter().copied().filter(not_own_closure).map(|d| (*file_id, d)).collect()
                        })
                        .unwrap_or_default();
                    narrow_to_source(&mut esc_same_f);
                    let mut esc_same: Vec<&ResolverSymbol> = esc_same_f.into_iter().map(|(_, d)| d).collect();
                    let test_nested_same: Vec<&ResolverSymbol> = if esc_same.is_empty() {
                        test_nested_by_file_name(*file_id, key)
                            .into_iter()
                            .filter(|dst| Some(dst.id) != src_sym_id)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let factory_same: Vec<&ResolverSymbol> = if esc_same.len() == 1 || !from_value {
                        Vec::new()
                    } else {
                        same_file_factory_hits(
                            *file_id,
                            &[key, callee_name.as_str()],
                            hint,
                            hint.is_some_and(|h| {
                                file_imp_binds.is_some_and(|m| m.contains_key(h))
                                    || ts_external_bindings.get(file_id).is_some_and(|s| s.contains(h))
                            }),
                            src_sym_id,
                            &syms_by_file_name,
                            &nested_by_file,
                        )
                    };
                    if esc_same.len() == 1 {
                        resolved.push((esc_same.remove(0), 0.88, "same_file"));
                    } else if !factory_same.is_empty() {
                        for dst in factory_same {
                            resolved.push((dst, 0.92, "same_file"));
                        }
                    } else if !test_nested_same.is_empty() && test_nested_same.len() <= 3 {
                        // Test-nested helpers sit in `syms_by_file_name`, so the plain
                        // same-file tier would give them 0.92; keep that weight.
                        for dst in test_nested_same {
                            resolved.push((dst, 0.92, "same_file"));
                        }
                    } else if !ignored_calls.contains(key)
                        && !ignored_calls.contains(key.to_ascii_lowercase().as_str())
                    {
                        if let Some(imps) = imports_by_path() {
                            // Escaping closures of imported files first (`{ formatTime: f } = useTimestamp()`
                            // must reach `useTimestamp::formatTime`, not an exported `formatTime` of another
                            // imported file), then exported symbols by key (`{ fetchUser } = api`).
                            let mut imp_hits_f: Vec<(i64, &ResolverSymbol)> = Vec::new();
                            for dst_fid in imps {
                                if let Some(list) = escaping_by_file_name.get(&(*dst_fid, key)) {
                                    imp_hits_f.extend(list.iter().map(|d| (*dst_fid, *d)));
                                }
                                imp_hits_f.extend(
                                    test_nested_by_file_name(*dst_fid, key).into_iter().map(|d| (*dst_fid, d)),
                                );
                            }
                            narrow_to_source(&mut imp_hits_f);
                            let mut imp_hits: Vec<&ResolverSymbol> =
                                imp_hits_f.into_iter().map(|(_, d)| d).collect();
                            if imp_hits.is_empty() && from_value {
                                for dst_fid in imps {
                                    if let Some(list) = syms_by_file_name.get(&(*dst_fid, key)) {
                                        for dst in list {
                                            if dst.exported
                                                && dst.kind != SymbolKind::Method
                                                && !matches!(
                                                    dst.kind,
                                                    SymbolKind::Interface | SymbolKind::TypeAlias
                                                )
                                            {
                                                imp_hits.push(*dst);
                                            }
                                        }
                                    }
                                }
                            }
                            if imp_hits.is_empty() && from_value {
                                // `const { exportToSvg } = lib` with `lib: typeof import('pkg')`: follow
                                // the key through re-export barrels of imported files.
                                let mut seen_sids: HashSet<i64> = HashSet::new();
                                for &dst_fid in imps {
                                    if let Some((_rfid, rsid)) = resolve_through_barrels(
                                        dst_fid,
                                        key,
                                        &syms_by_file_name,
                                        &barrel_star,
                                        &barrel_named,
                                        barrel_cache,
                                    ) {
                                        if let Some(dst) = sym_by_id.get(&rsid) {
                                            if dst.exported
                                                && dst.kind != SymbolKind::Method
                                                && !matches!(
                                                    dst.kind,
                                                    SymbolKind::Interface | SymbolKind::TypeAlias
                                                )
                                                && seen_sids.insert(dst.id)
                                            {
                                                imp_hits.push(*dst);
                                            }
                                        }
                                    }
                                }
                            }
                            if !imp_hits.is_empty() && imp_hits.len() <= 3 {
                                for dst in imp_hits {
                                    resolved.push((dst, 0.85, "imported_file"));
                                }
                            }
                        }
                    }
                }
                if resolved.is_empty() {
                    results.set(CallResult::NotVisible);
                    continue;
                }
            }

            // 1a-ruby: Ruby receiver-less calls inside a class/module method resolve on `self`
            // in order: (1) own class's methods in same file, (2) reopened class across Ruby files,
            // (3) superclass & include/extend/prepend mixins, (4) existing fallback.
            if resolved.is_empty() && src_file.language == Language::Ruby {
                if let Some((owner, _)) = owner_caller
                    .rsplit_once_cc()
                    .or_else(|| owner_caller.rsplit_once('.'))
                {
                    let owner_short = owner
                        .rsplit_cc()
                        .next()
                        .unwrap_or(owner)
                        .rsplit('.')
                        .next()
                        .unwrap_or(owner);
                    let candidate_qname = format!("{}::{}", owner, callee_name);
                    if let Some(dst) = sym_by_file_qname.get(&(*file_id, candidate_qname.as_str())) {
                        if Some(dst.id) == src_sym_id {
                            resolved.push((*dst, 0.95, "recursive"));
                        } else {
                            resolved.push((*dst, 0.96, "self_method"));
                        }
                    }
                    // The class's own `attr_reader` / `attr_accessor` (`options[:message]`).
                    if resolved.is_empty() {
                        if let Some(dst) = ruby_attrs.get(&(*file_id, candidate_qname.as_str())) {
                            resolved.push((*dst, 0.96, "self_attr"));
                        }
                    }
                    // `alias captured_by_block? captured_by_block`: the old method or attribute.
                    if resolved.is_empty() && ruby_alias_names.contains(callee_name.as_str()) {
                        if let Some(old) = field_type_by_owner.get(&(owner_short, format!("@alias:{callee_name}").as_str())) {
                            let old_q = format!("{owner}::{old}");
                            if let Some(dst) = sym_by_file_qname
                                .get(&(*file_id, old_q.as_str()))
                                .or_else(|| ruby_attrs.get(&(*file_id, old_q.as_str())))
                            {
                                if Some(dst.id) != src_sym_id {
                                    resolved.push((*dst, 0.95, "self_alias"));
                                }
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some(list) = syms_by_type_method
                            .get(&(owner_short, callee_name.as_str()))
                        {
                            // A reopened class has the caller's qualified owner name, not just its
                            // short name (`Grape::Middleware::Base` is not
                            // `Grape::Validations::Validators::Base`).
                            let same_owner = |qn: &str| -> bool {
                                let Some((o, _)) = qn.rsplit_once_cc() else {
                                    return true;
                                };
                                o == owner
                                    || o.ends_with(&format!("::{owner}"))
                                    || owner.ends_with(&format!("::{o}"))
                            };
                            let reopened: Vec<&ResolverSymbol> = list
                                .iter()
                                .copied()
                                .filter(|s| {
                                    Some(s.id) != src_sym_id
                                        && same_owner(s.qualified_name())
                                        && file_by_id
                                            .get(&s.file_id)
                                            .is_some_and(|f| f.language == Language::Ruby)
                                })
                                .collect();
                            if !reopened.is_empty() && reopened.len() <= 3 {
                                for dst in reopened {
                                    resolved.push((dst, 0.95, "split_impl_self_method"));
                                }
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                            for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                                resolved.push((dst, 0.94, "inherited_self_method"));
                            }
                        } else {
                            for dst in resolve_in_ancestors(
                                owner,
                                callee_name,
                                *file_id,
                                file_imports,
                                &supertypes_by_class,
                                &class_bases,
                                &syms_by_type_method,
                                &file_by_id,
                            ) {
                                resolved.push((dst, 0.94, "inherited_self_method"));
                            }
                        }
                    }
                    // An ancestor's `attr_reader` (`config` of `RuboCop::Cop::Base` in a cop).
                    if resolved.is_empty() {
                        if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                            let mut seen: HashSet<i64> = HashSet::default();
                            seen.insert(cls.id);
                            let mut level: Vec<i64> = vec![cls.id];
                            for _ in 0..6 {
                                let mut next: Vec<i64> = Vec::new();
                                for id in &level {
                                    for &b in resolved_bases_by_sym_id.get(id).into_iter().flatten() {
                                        if !seen.insert(b) {
                                            continue;
                                        }
                                        let Some(base) = sym_by_id.get(&b) else {
                                            continue;
                                        };
                                        let qn = format!("{}::{}", base.qualified_name(), callee_name);
                                        if let Some(dst) = ruby_attrs.get(&(base.file_id, qn.as_str())) {
                                            resolved.push((*dst, 0.94, "inherited_self_attr"));
                                        }
                                        next.push(b);
                                    }
                                }
                                if !resolved.is_empty() || next.is_empty() {
                                    break;
                                }
                                level = next;
                            }
                        }
                    }
                }
            }

            if let Some(anon_ty) = java_anon.filter(|_| resolved.is_empty()) {
                let mut hits: Vec<&ResolverSymbol> = Vec::new();
                for cls in syms_by_name.get(anon_ty).into_iter().flatten() {
                    if !matches!(cls.kind, SymbolKind::Class | SymbolKind::Interface)
                        || file_by_id.get(&cls.file_id).is_none_or(|f| f.language != Language::Java)
                    {
                        continue;
                    }
                    let own = methods_by_class_id.get(&(cls.id, callee_name.as_str()));
                    let found: Vec<&ResolverSymbol> = match own {
                        Some(l) if !l.is_empty() => l.to_vec(),
                        _ => resolve_method_in_base_ids(cls.id, callee_name),
                    };
                    for m in found {
                        if arg_count.is_none_or(|k| m.matches_arity(k)) && !hits.iter().any(|h| h.id == m.id) {
                            hits.push(m);
                        }
                    }
                }
                let paths: Vec<&str> = hits
                    .iter()
                    .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                    .collect();
                prefer_caller_tree(&mut hits, &src_file.path, &paths);
                // A few twins at most (`guava` and `android/guava` copies): more is a name too
                // common to pin down.
                if hits.len() <= 2 {
                    for m in hits {
                        resolved.push((m, 0.9, "anon_class_method"));
                    }
                }
            }

            if rb_self_only && resolved.is_empty() {
                results.set(CallResult::NoMember);
                continue;
            }

            // 1b: Same-file symbol (plus Go same-package sibling `.go` files in the same directory)
            if resolved.is_empty() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                    // Recursion: a callable calling its own name with no receiver (or matching
                    // overload arity in Java/C#/C++). Keep the recursive edge with detail
                    // `"recursive"` (excluded from dead-code and cycles) and never fall through
                    // to a same-named symbol in another file.
                    let mut self_hit: Option<&ResolverSymbol> = None;
                    for dst in list {
                        if matches!(
                            src_file.language,
                            Language::Java | Language::CSharp | Language::Cpp
                        ) && !arg_count.map_or(true, |k| dst.matches_arity(k))
                        {
                            continue;
                        }
                        if Some(dst.id) == src_sym_id {
                            if src_sym.is_some_and(|s| s.kind != SymbolKind::Method)
                                || matches!(
                                    src_file.language,
                                    Language::Java | Language::CSharp | Language::Cpp
                                )
                            {
                                self_hit = Some(*dst);
                            }
                            continue;
                        }
                        if matches!(
                            src_file.language,
                            Language::Rust
                                | Language::Python
                                | Language::TypeScript
                                | Language::Tsx
                                | Language::JavaScript
                        ) && dst.kind == SymbolKind::Method
                        {
                            continue;
                        }
                        if matches!(
                            src_file.language,
                            Language::TypeScript | Language::Tsx | Language::JavaScript
                        ) && matches!(dst.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                        {
                            continue;
                        }
                        resolved.push((*dst, 0.92, "same_file"));
                    }
                    if let Some(sh) = self_hit {
                        if resolved.is_empty() {
                            resolved.push((sh, 0.95, "recursive"));
                        }
                    }
                }
                if resolved.is_empty()
                    && matches!(
                        src_file.language,
                        Language::Java
                            | Language::CSharp
                            | Language::Cpp
                            | Language::Kotlin
                            | Language::Swift
                    )
                {
                    if let Some((owner, _)) = owner_caller
                        .rsplit_once_cc()
                        .or_else(|| owner_caller.rsplit_once('.'))
                    {
                        if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                            for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                                if arg_count.map_or(true, |k| dst.matches_arity(k)) {
                                    resolved.push((dst, 0.93, "inherited_self_method"));
                                }
                            }
                        } else if matches!(src_file.language, Language::Kotlin | Language::Swift) {
                            let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
                            if let Some(list) =
                                syms_by_type_method.get(&(owner_short, callee_name.as_str()))
                            {
                                let ext_hits: Vec<&ResolverSymbol> = list
                                    .iter()
                                    .copied()
                                    .filter(|s| {
                                        extension_visible(s.file_id)
                                            && Some(s.id) != src_sym_id
                                            && file_by_id.get(&s.file_id).is_some_and(|f| {
                                                languages_compatible(src_file.language, f.language)
                                            })
                                    })
                                    .collect();
                                if !ext_hits.is_empty() && ext_hits.len() <= 3 {
                                    for dst in ext_hits {
                                        resolved.push((dst, 0.94, "split_impl_self_method"));
                                    }
                                }
                            }
                        }
                    }
                }
                if resolved.is_empty() {
                    if let Some(list) = escaping_by_file_name.get(&(*file_id, callee_name.as_str()))
                    {
                        let esc_hits: Vec<&ResolverSymbol> = list
                            .iter()
                            .copied()
                            .filter(|dst| Some(dst.id) != src_sym_id)
                            .collect();
                        if esc_hits.len() == 1 {
                            resolved.push((esc_hits[0], 0.88, "same_file"));
                        }
                    }
                }
            }
            if resolved.is_empty() && src_file.language == Language::Go {
                let src_dir = src_file
                    .path
                    .rsplit_once('/')
                    .map(|(d, _)| d)
                    .unwrap_or("");
                if let Some(siblings) = go_pkg_files_by_dir.get(src_dir) {
                    for &sib_fid in siblings {
                        if sib_fid == *file_id {
                            continue;
                        }
                        if let Some(list) = syms_by_file_name.get(&(sib_fid, callee_name.as_str())) {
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
            // In Python, `import rich` or `from rich.console import Console` does NOT bring
            // `rich.print` or `Console.print` into bare local scope — ONLY explicit `from mod import *`
            // (`star_imported_files`) does!
            if resolved.is_empty() && src_file.language == Language::Python {
                if let Some(star_fids) = star_imported_files.get(file_id) {
                    let mut star_hits: Vec<&ResolverSymbol> = Vec::new();
                    let mut seen_sids: HashSet<i64> = HashSet::new();
                    for &dst_fid in star_fids {
                        if let Some((_rfid, rsid)) = resolve_through_barrels(
                            dst_fid,
                            callee_name,
                            &syms_by_file_name,
                            &barrel_star,
                            &barrel_named,
                            barrel_cache,
                        ) {
                            if let Some(dst) = sym_by_id.get(&rsid) {
                                if dst.kind != SymbolKind::Method && seen_sids.insert(dst.id) {
                                    star_hits.push(*dst);
                                }
                            }
                        }
                    }
                    if !star_hits.is_empty() && star_hits.len() <= 3 {
                        for dst in star_hits {
                            resolved.push((dst, 0.85, "imported_file"));
                        }
                    }
                }
            } else if resolved.is_empty()
                && !ignored_calls.contains(callee_name.as_str())
                && !ignored_calls.contains(callee_name.to_ascii_lowercase().as_str())
            {
                if let Some(imps) = imports_by_path() {
                    let mut imp_hits: Vec<&ResolverSymbol> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                // A bare `resolve()` never calls another class's method
                                // (`Container::resolve`): PHP needs `$this->` or `X::` for that.
                                if matches!(
                                    src_file.language,
                                    Language::Rust
                                        | Language::TypeScript
                                        | Language::Tsx
                                        | Language::JavaScript
                                        | Language::Php
                                ) && dst.kind == SymbolKind::Method
                                {
                                    continue;
                                }
                                if matches!(
                                    src_file.language,
                                    Language::TypeScript | Language::Tsx | Language::JavaScript
                                ) && matches!(
                                    dst.kind,
                                    SymbolKind::Interface | SymbolKind::TypeAlias
                                ) {
                                    continue;
                                }
                                imp_hits.push(*dst);
                            }
                        }
                    }
                    if imp_hits.is_empty() {
                        for dst_fid in imps {
                            if let Some(list) =
                                escaping_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                            {
                                for dst in list {
                                    imp_hits.push(*dst);
                                }
                            }
                        }
                    }
                    // Swift overloads (`withTemporaryDirectory` x6) share a name: labels, closure
                    // arity and `await` pick among them before the count cap.
                    if src_file.language == Language::Swift && imp_hits.len() > 3 {
                        if let Some(call) = call_labels {
                            let mut fit: Vec<(&ResolverSymbol, f64, &'static str)> =
                                imp_hits.iter().map(|d| (*d, 0.85, "imported_file")).collect();
                            swift_pick_overloads(&mut fit, call, &swift_sigs, &swift_targets);
                            if !fit.is_empty() {
                                imp_hits = fit.into_iter().map(|(d, _, _)| d).collect();
                            }
                        }
                    }
                    if !imp_hits.is_empty() && imp_hits.len() <= 3 {
                        // ES-module visibility gate (counted above, filtered here: removal only).
                        // When every hit is gated, stop: falling through to the global tier
                        // could add an edge to a different same-named symbol.
                        for dst in imp_hits {
                            if !invisible_to_ts_caller(src_file, dst) {
                                resolved.push((dst, 0.85, "imported_file"));
                            }
                        }
                        if resolved.is_empty() {
                            results.set(CallResult::NotVisible);
                            continue;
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
                if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                    let tauri_hits: Vec<&ResolverSymbol> = all_hits
                        .iter()
                        .copied()
                        .filter(|s| {
                            file_by_id
                                .get(&s.file_id)
                                .map(|f| f.path.contains("src-tauri"))
                                .unwrap_or(false)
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

        // Ruby class body (`class Sub < Base; self.command_name = :sub`): the caller is the file
        // and `self` is the innermost class at the line; its own and its ancestors' methods
        // and attributes (`class << self; attr_accessor :command_name`) are in scope.
        if resolved.is_empty()
            && src_file.language == Language::Ruby
            && caller_qname == "<module>"
            && receiver.as_deref().is_none_or(|r| r.trim() == "self")
        {
            let cls = ruby_classes_by_file
                .get(file_id)
                .and_then(|v| v.iter().filter(|c| c.start_line <= *line && *line <= c.end_line).max_by_key(|c| c.start_line));
            if let Some(cls) = cls {
                let mut seen: HashSet<i64> = HashSet::default();
                seen.insert(cls.id);
                let mut level: Vec<i64> = vec![cls.id];
                for depth in 0..7 {
                    let mut next: Vec<i64> = Vec::new();
                    for id in &level {
                        let Some(c) = sym_by_id.get(id) else {
                            continue;
                        };
                        let q = format!("{}::{}", c.qualified_name(), callee_name);
                        if let Some(dst) = sym_by_file_qname
                            .get(&(c.file_id, q.as_str()))
                            .or_else(|| ruby_attrs.get(&(c.file_id, q.as_str())))
                        {
                            resolved.push((*dst, if depth == 0 { 0.96 } else { 0.94 }, "class_body_self"));
                        }
                        for &b in resolved_bases_by_sym_id.get(id).into_iter().flatten() {
                            if seen.insert(b) {
                                next.push(b);
                            }
                        }
                    }
                    if !resolved.is_empty() || next.is_empty() {
                        break;
                    }
                    level = next;
                }
            }
        }

        // Python callable-instance invocation (`highlighter(text)`, `self.highlighter(title)`, `c(4)`,
        // closure `highlighter(...)`, local copy `h = self.h; h(...)`, module-level `top = Marker(); top(5)`):
        // when calling a variable or attribute whose inferred type is a class with `__call__`
        // (directly or inherited), link directly to that class's `__call__` method!
        // Note: also run when Priority 1b only matched a module-level `SymbolKind::Constant` singleton
        // (e.g. `top = Marker()` under `if __name__ == "__main__":`).
        let only_const_matches = !resolved.is_empty()
            && resolved
                .iter()
                .all(|(s, _, _)| s.kind == SymbolKind::Constant);
        if src_file.language == Language::Python && (resolved.is_empty() || only_const_matches) {
            let caller_owner_short = owner_caller
                .split("::")
                .next()
                .filter(|_| owner_caller.contains("::"))
                .or_else(|| owner_caller.rsplit_once('.').map(|(o, _)| o))
                .map(|o| o.to_string());

            let lookup_owner_field_ty = |owner: &str, fname: &str| -> Option<String> {
                recv_types
                    .in_hierarchy(
                        &field_type_by_owner,
                        &field_owner_conflicts,
                        field_types_by_name.get(fname),
                        owner,
                        fname,
                    )
                    .map(str::to_string)
            };
            // A field typed on the caller's class, its ancestors, or once in the file and imports.
            let scoped_field_ty = |fname: &str| -> Option<String> {
                recv_types
                    .field(caller_owner_short.as_deref(), fname)
                    .filter(|(_, src)| *src != TySource::Guess)
                    .map(|(t, _)| t.to_string())
            };

            let inferred_callable_ty: Option<String> = if receiver.is_none() {
                let raw_bind = lookup_local_bind(callee_name);
                match raw_bind {
                    Some(ref s) if s.starts_with("@ret:") => recv_types
                        .ret(caller_owner_short.as_deref(), &s[5..])
                        .map(|(t, _)| t.to_string()),
                    Some(ref s) if s.starts_with("@field:") => scoped_field_ty(&s[7..]),
                    Some(s) if s.starts_with('@') => None,
                    other => other.map(str::to_string),
                }
            } else if let Some(recv_raw) = receiver.as_deref() {
                if recv_raw == "self" || recv_raw == "cls" {
                    scoped_field_ty(callee_name.as_str())
                } else {
                    let rtail = recv_raw.rsplit('.').next().unwrap_or(recv_raw);
                    let r_ty = lookup_local_bind(rtail).filter(|s| !s.starts_with('@'));
                    r_ty.and_then(|o| lookup_owner_field_ty(o, callee_name))
                }
            } else {
                None
            };

            if let Some(mut ty_name) = inferred_callable_ty {
                if let Some(aliased) = lookup_local_bind(&ty_name) {
                    if !aliased.starts_with('@') && aliased != ty_name.as_str() {
                        ty_name = aliased.to_string();
                    }
                }
                let clean_ty = ty_name
                    .split(['<', '['])
                    .next()
                    .unwrap_or(&ty_name)
                    .trim()
                    .rsplit_cc()
                    .next()
                    .unwrap_or(&ty_name)
                    .to_string();
                if clean_ty
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                {
                    dispatch_type = Some(clean_ty.clone());
                    let mut lex_cls: Option<&ResolverSymbol> = None;
                    if caller_qname != "<module>" {
                        let fn_cls_qname = format!("{}::{}", caller_qname, clean_ty);
                        if let Some(c) = sym_by_file_qname.get(&(*file_id, fn_cls_qname.as_str())) {
                            if is_class_like(c) {
                                lex_cls = Some(*c);
                            }
                        }
                    }
                    if lex_cls.is_none() {
                        if let Some(list) = syms_by_file_name.get(&(*file_id, clean_ty.as_str())) {
                            if let Some(c) = list
                                .iter()
                                .copied()
                                .find(|s| is_class_like(s) && s.qualified_name() == clean_ty)
                                .or_else(|| list.iter().copied().find(|s| is_class_like(s)))
                            {
                                lex_cls = Some(c);
                            }
                        }
                    }
                    if lex_cls.is_none() {
                        if let Some((dst_fid, orig_name)) =
                            file_imp_binds.and_then(|m| m.get(&clean_ty))
                        {
                            let lookup_name = orig_name.as_deref().unwrap_or(&clean_ty);
                            if let Some((_rfid, rsid)) = resolve_through_barrels(
                                dst_fid,
                                lookup_name,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                if let Some(c) = sym_by_id.get(&rsid) {
                                    if is_class_like(c) {
                                        lex_cls = Some(*c);
                                    }
                                }
                            }
                        }
                    }
                    let reason_label = if receiver.is_some() {
                        "py_field_dunder_call"
                    } else {
                        "py_dunder_call"
                    };
                    let mut call_targets: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
                    if let Some(cls) = lex_cls {
                        dispatch_class_id = Some(cls.id);
                        if let Some(mlist) =
                            methods_by_class_id.get(&(cls.id, "__call__"))
                        {
                            for dst in mlist {
                                call_targets.push((*dst, 0.94, reason_label));
                            }
                        }
                        if call_targets.is_empty() {
                            for dst in resolve_method_in_base_ids(cls.id, "__call__") {
                                call_targets.push((dst, 0.92, reason_label));
                            }
                        }
                    } else if clean_ty.len() >= 2 {
                        if let Some(list) =
                            syms_by_type_method.get(&(clean_ty.as_str(), "__call__"))
                        {
                            if list.len() <= 2 {
                                for dst in list {
                                    call_targets.push((*dst, 0.88, reason_label));
                                }
                            }
                        }
                        if call_targets.is_empty() {
                            for dst in resolve_in_ancestors(
                                &clean_ty,
                                "__call__",
                                *file_id,
                                file_imports,
                                &supertypes_by_class,
                                &class_bases,
                                &syms_by_type_method,
                                &file_by_id,
                            ) {
                                call_targets.push((dst, 0.88, reason_label));
                            }
                        }
                    }
                    if !call_targets.is_empty() {
                        resolved.extend(call_targets);
                    }
                }
            }
        }

        // Kotlin: receivers of the enclosing DSL lambdas (`param("x") { get { } }`: `Route`)
        // and their supertypes.
        // The receiver types of the enclosing DSL lambdas with their supertypes: all of them, and
        // those of the innermost lambda alone (Kotlin looks there first).
        let mut lam_types: Vec<&str> = Vec::new();
        let mut inner_types: Vec<&str> = Vec::new();
        let mut inner_own: Vec<&str> = Vec::new();
        for (level, c) in kt_lambdas.into_iter().flat_map(|l| l.split(',')).enumerate() {
            // Those of the functions the enclosing call resolved to; all same-named ones when it
            // did not resolve or they declare none.
            let mut own: Vec<&str> = Vec::new();
            for fid in kt_last_resolved.get(c).into_iter().flatten() {
                for t in kotlin_lambda_recv_by_file.get(&(*fid, c)).into_iter().flatten() {
                    if !own.contains(t) {
                        own.push(t);
                    }
                }
            }
            let all = kotlin_lambda_recv.get(c).map_or(&[][..], |v| v.as_slice());
            for t in own.iter().chain(all) {
                if !lam_types.contains(t) {
                    lam_types.push(t);
                }
            }
            if level == 0 {
                inner_own = own;
                inner_types.extend(all.iter().copied());
            }
        }
        fn expand<'t>(types: &mut Vec<&'t str>, sups_by: &HashMap<&str, Vec<&'t str>>) {
            let mut i = 0;
            while i < types.len() && types.len() < 32 {
                if let Some(sups) = sups_by.get(types[i]) {
                    for sup in sups {
                        let sup = sup.split('<').next().unwrap_or(sup).trim();
                        let sup = sup.rsplit('.').next().unwrap_or(sup);
                        if !types.contains(&sup) {
                            types.push(sup);
                        }
                    }
                }
                i += 1;
            }
        }
        expand(&mut lam_types, &supertypes_by_class);
        // The innermost lambda's receivers in lookup order: those of the function its call
        // resolved to and their supertypes first, then those of every same-named function.
        expand(&mut inner_own, &supertypes_by_class);
        expand(&mut inner_types, &supertypes_by_class);
        for t in std::mem::take(&mut inner_types) {
            if !inner_own.contains(&t) {
                inner_own.push(t);
            }
        }
        inner_types = inner_own;
        // A Kotlin bare call never reaches a private member of an unrelated class in another
        // file (`forEachSegment { }` in `SegmentedByteString` is not `Buffer`'s private one).
        if src_file.language == Language::Kotlin && receiver.is_none() && !kt_infix && !resolved.is_empty() {
            let related = |o: &str| owner_caller.split("::").any(|seg| seg == o) || lam_types.contains(&o);
            resolved.retain(|(d, _, _)| {
                !(d.kind == SymbolKind::Method
                    && !d.exported
                    && !d.is_kt_ext()
                    && d.file_id != *file_id
                    && d.qualified_name()
                        .rsplit_once_cc()
                        .is_some_and(|(o, _)| !related(o.rsplit_cc().next().unwrap_or(o))))
            });
        }
        // Kotlin extension function (`fun Buffer.commonRangeEquals(..)`) called on a receiver of
        // unknown type (`file.toPath().sink()`), on the implicit receiver of a lambda
        // (`test { client -> }`), on `this` (a bare call inside the extended class) or infix
        // (`b and 0xff`): the extensions of that name whose parameters fit the call, when at most
        // three do. A typed receiver takes only extensions of its type or its supertypes.
        if resolved.is_empty() && src_file.language == Language::Kotlin {
            let hint = dispatch_type.as_deref().map(|t| t.split('<').next().unwrap_or(t).trim());
            // A receiver naming a top-level property (`ByteArrayPool.useInstance { }`) has the
            // property's declared type.
            let val_ty = receiver
                .as_deref()
                .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_alphanumeric() || c == '_') && !hint.is_some_and(|t| known_class_names.contains(t)))
                .and_then(|r| {
                    let mut tys = free_fn_return_types_by_name
                        .get(r)?
                        .iter()
                        .filter(|(fid, _)| kotlin_fn_visible(*fid, r))
                        .map(|(_, t)| *t);
                    let first = tys.next()?;
                    tys.all(|t| t == first).then_some(first)
                });
            let hint = val_ty.or(hint);
            let mut hint_types: Vec<&str> = Vec::new();
            if let Some(t) = hint {
                hint_types.push(t.rsplit(['.', ':']).next().unwrap_or(t));
                let mut i = 0;
                while i < hint_types.len() && hint_types.len() < 32 {
                    if let Some(sups) = supertypes_by_class.get(hint_types[i]) {
                        for sup in sups {
                            let sup = sup.split('<').next().unwrap_or(sup).trim();
                            if !hint_types.contains(&sup) {
                                hint_types.push(sup);
                            }
                        }
                    }
                    i += 1;
                }
            }
            let hint_is_repo = hint_types.first().is_some_and(|t| known_class_names.contains(t));
            // A member of an implicit lambda receiver (`routing { route("/x") }` on `Routing`).
            // Only the innermost lambda's: an outer lambda's member loses to an extension of the
            // inner receiver (`application { install(X) }` in `testApplication { }`).
            if !inner_types.is_empty() {
                let mut members: Vec<&ResolverSymbol> = Vec::new();
                for t in &inner_types {
                    // A nested receiver (`Parameters.Builder`) is looked up by its last segment
                    // and must match the member's whole owner.
                    let (key_t, full) = match t.rsplit_once('.') {
                        Some((_, last)) => (last, Some(t.replace('.', "::"))),
                        None => (*t, None),
                    };
                    for s in syms_by_type_method.get(&(key_t, callee_name.as_str())).into_iter().flatten() {
                        if let Some(full) = &full {
                            let owner = s.qualified_name().rsplit_once_cc().map_or("", |(o, _)| o);
                            if !(owner == full || owner.strip_suffix(full.as_str()).is_some_and(|p| p.ends_with("::"))) {
                                continue;
                            }
                        }
                        if !s.is_kt_ext()
                            && Some(s.id) != src_sym_id
                            && arg_count.is_none_or(|k| s.matches_arity(k))
                            && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                            && !members.iter().any(|m| m.id == s.id)
                        {
                            members.push(*s);
                        }
                    }
                    if !members.is_empty() {
                        break;
                    }
                }
                if members.len() == 1 {
                    resolved.push((members[0], 0.8, "kotlin_lambda_member"));
                } else if members.len() <= 3 {
                    for dst in members {
                        resolved.push((dst, 0.7, "kotlin_lambda_member"));
                    }
                }
            }
            let all = syms_by_name.get(callee_name.as_str());
            // A bare call to a plain top-level function of that name is no extension call.
            let plain_fn = receiver.is_none()
                && !kt_infix
                && all.into_iter().flatten().any(|s| {
                    s.kind == SymbolKind::Function
                        && !s.is_kt_ext()
                        && Some(s.id) != src_sym_id
                        && !closed_here(s)
                        && arg_count.is_none_or(|k| s.matches_arity(k))
                        && kotlin_fn_visible(s.file_id, callee_name.as_str())
                        && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                });
            fn ext_ty(s: &ResolverSymbol) -> Option<&str> {
                (s.kind == SymbolKind::Method)
                    .then(|| s.qualified_name().rsplit_once_cc().map(|(o, _)| o.rsplit_cc().next().unwrap_or(o)))
                    .flatten()
            }
            let generic = |t: &str| t.len() == 1 && t.starts_with(|c: char| c.is_ascii_uppercase());
            let mut hits: Vec<&ResolverSymbol> = if !resolved.is_empty() {
                Vec::new()
            } else {
                all.into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| {
                        s.is_kt_ext()
                            && Some(s.id) != src_sym_id
                            && arg_count.is_none_or(|k| s.matches_arity(k))
                            && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                            && match (hint, ext_ty(s)) {
                                (None, _) => true,
                                (Some(_), None) => !hint_is_repo,
                                (Some(_), Some(e)) => {
                                    generic(e) || e == "Any" || hint_types.contains(&e) || (hint_is_repo && !known_class_names.contains(e))
                                }
                            }
                    })
                    .collect()
            };
            if hits.iter().any(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e))) {
                hits.retain(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e)));
            } else if plain_fn {
                // An extension of an implicit lambda receiver wins over a top-level function;
                // any other extension does not.
                hits.clear();
            }
            if hits.len() > 1 {
                // Prefer extensions of the enclosing class for a bare call (`this` is implicit).
                if receiver.is_none() && !kt_infix {
                    let owner = owner_caller.rsplit_once_cc().map(|(o, _)| o.rsplit_cc().next().unwrap_or(o));
                    if let Some(o) = owner {
                        if hits.iter().any(|s| ext_ty(s) == Some(o)) {
                            hits.retain(|s| ext_ty(s) == Some(o));
                        }
                    }
                }
            }
            let visible: Vec<&ResolverSymbol> = hits
                .iter()
                .copied()
                .filter(|s| extension_visible(s.file_id) || kotlin_fn_visible(s.file_id, callee_name.as_str()))
                .collect();
            // An extension from another package is callable only through an import.
            let mut hits = visible;
            if hits.len() > 1 && !src_is_test {
                hits.retain(|d| !d.is_test && !file_by_id.get(&d.file_id).is_some_and(|f| f.is_test));
            }
            // Extensions of different types while the receiver's type is unknown
            // (`x.buffer()` on `Source` or `Sink`): any pick is a guess, so none is linked.
            if hint.is_none() && hits.len() > 1 && !hits.iter().any(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e))) {
                // A builtin-type extension (`fun Int.f()`) is a `Function` without its type.
                let first = ext_ty(hits[0]);
                if hits.iter().any(|s| ext_ty(s) != first || s.kind == SymbolKind::Function) {
                    hits.clear();
                }
            }
            // An infix call on a builtin type (`b and 0xff`): the left operand's type is unknown
            // and the standard library defines the same operators for the other types.
            if kt_infix
                && hits.iter().any(|s| {
                    s.kind == SymbolKind::Function
                        || ext_ty(s).is_some_and(|e| {
                        matches!(
                            e,
                            "Byte" | "Short" | "Int" | "Long" | "Float" | "Double" | "Char" | "Boolean" | "String"
                                | "UByte" | "UShort" | "UInt" | "ULong" | "Number" | "CharSequence"
                        )
                    })
                })
            {
                hits.clear();
            }
            if hits.len() == 1 {
                resolved.push((hits[0], 0.7, "kotlin_ext"));
            } else if hits.len() <= 3 {
                for dst in hits {
                    resolved.push((dst, 0.6, "kotlin_ext"));
                }
            }
        }

        // Several candidates of a bare call in DSL lambdas: those of the lambdas' receivers.
        if resolved.len() > 1 && !lam_types.is_empty() {
            let owner_of = |d: &ResolverSymbol| -> bool {
                d.qualified_name()
                    .rsplit_once_cc()
                    .is_some_and(|(o, _)| lam_types.contains(&o.rsplit_cc().next().unwrap_or(o)))
            };
            if resolved.iter().any(|(d, _, _)| owner_of(d)) {
                resolved.retain(|(d, _, _)| owner_of(d));
            }
        }

        // Priority 5: Conservative global name fallback ONLY if unambiguous, same language family,
        // Cargo.toml-reachable, non-`self.` receiver, and visibility/kind-compatible.
        // Note: `unique_global` uses `weight = 0.55` (< 0.80 cycle gate), so `cycles` ignores it
        // while `impact`, `path`, and `find` follow genuine unique domain calls (`writer.remove_unused_images`).
        // For untyped dot-instance calls (`x.foo()`), we require:
        //   - target is NOT a free `Function` (blocks `meta.is_file()` -> `mcp/clients.rs:is_file`)
        //   - target is `exported` (blocks cross-file private `Zones::when` from GPUI `.when()`)
        //   - distinctive domain name (`snake_case` >= 7 chars OR any name >= 10 chars, blocking
        //     short fluent/builder methods like `.when()`, `.child()`, `.flex()`, `.focus()`, `.clear()`)
        let callee_lower = callee_name.to_ascii_lowercase();
        let is_dot_instance_call = receiver
            .as_deref()
            .map(|r| {
                // A call-result chain (`Type.factory().m()`) is an instance call on the result.
                let r = if recv_is_call { r.rsplit('.').next().unwrap_or(r) } else { r };
                !r.contains("::")
                    && r.chars()
                        .next()
                        .map(|c| c.is_ascii_lowercase() || c == '_')
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        let is_explicit_type_recv = recv_new_obj.is_none() && receiver
            .as_deref()
            .map(|r| {
                let tail = r
                    .trim()
                    .trim_end_lit("::")
                    .rsplit_cc()
                    .next()
                    .unwrap_or("")
                    .rsplit('.')
                    .next()
                    .unwrap_or("");
                tail.chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        let dot_name_is_distinctive =
            (callee_name.contains('_') && callee_name.len() >= 7) || callee_name.len() >= 10;
        if resolved.is_empty()
            && !kt_infix
            && !is_self_recv_call
            && !is_explicit_type_recv
            && (!has_known_external_type || external_type_is_guess)
            && (!is_dot_instance_call || dot_name_is_distinctive)
            && callee_name.len() >= 4
            && !ignored_calls.contains(callee_name.as_str())
            && !ignored_calls.contains(callee_lower.as_str())
        {
            if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                let code_hits: Vec<&ResolverSymbol> = all_hits
                    .iter()
                    .copied()
                    .filter(|s| {
                        // The caller itself stays in the candidate list for bare calls (see below);
                        // receiver calls (`self.inner.flush()` inside `flush`) are delegation, not recursion.
                        if s.kind == SymbolKind::Heading
                            || (receiver.is_some() && Some(s.id) == src_sym_id)
                        {
                            return false;
                        }
                        let Some(df) = file_by_id.get(&s.file_id) else {
                            return false;
                        };
                        if !languages_compatible(src_file.language, df.language) {
                            return false;
                        }
                        if receiver.is_none()
                            && matches!(
                                src_file.language,
                                Language::Rust
                                    | Language::Python
                                    | Language::TypeScript
                                    | Language::Tsx
                                    | Language::JavaScript
                            )
                            && s.kind == SymbolKind::Method
                        {
                            return false;
                        }
                        if src_file.language == Language::Rust {
                            if !rust_ws.can_reach(&src_file.path, &df.path, src_is_test) {
                                return false;
                            }
                            let same_crate = rust_ws.crate_prefix_of(&src_file.path)
                                == rust_ws.crate_prefix_of(&df.path);
                            let is_crate_visible = s.exported || (same_crate && s.is_pub_vis());
                            // Truly private Rust symbols cannot be called across files/modules via global fallback;
                            // `pub(crate)` / `pub(super)` symbols ARE callable across files within the same crate!
                            if !is_crate_visible
                                && s.file_id != *file_id
                                && !rust_private_visible(&df.path, &src_file.path)
                            {
                                return false;
                            }
                            if is_dot_instance_call
                                && (s.kind == SymbolKind::Function
                                    || !s.has_rust_self_param()
                                    || (!is_crate_visible && s.file_id != *file_id))
                            {
                                return false;
                            }
                        } else if is_dot_instance_call
                            && (s.kind == SymbolKind::Function
                                || (!s.exported && s.file_id != *file_id))
                        {
                            return false;
                        }
                        true
                    })
                    .collect();
                // A bare call whose candidates include the caller itself is recursion: with the caller
                // counted there is no unique hit, so two identical recursive functions in two files never
                // link to each other.
                let code_hits: Vec<&ResolverSymbol> =
                    if code_hits.iter().any(|s| Some(s.id) == src_sym_id) {
                        Vec::new()
                    } else {
                        code_hits
                    };
                let prod_hits: Vec<&ResolverSymbol> = code_hits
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
                let nested_comp = if receiver.is_none()
                    && matches!(
                        src_file.language,
                        Language::TypeScript | Language::Tsx | Language::JavaScript
                    )
                {
                    nested_name_counts
                        .get(callee_name.as_str())
                        .copied()
                        .unwrap_or(0)
                } else {
                    0
                };
                // ES-module visibility gate: candidates still count toward the ambiguity caps above
                // (a name declared in many files stays ambiguous), but an edge is never emitted to a
                // non-exported top-level declaration of another ES module. The gate only removes edges.
                if effective_hits.len() == 1 && nested_comp == 0 {
                    if !hidden_from_global(src_file, effective_hits[0]) {
                        resolved.push((effective_hits[0], 0.55, "unique_global"));
                    }
                } else if receiver.is_none() && effective_hits.len() + nested_comp <= 3 {
                    let exported: Vec<&ResolverSymbol> =
                        effective_hits.iter().copied().filter(|s| s.exported).collect();
                    let (chosen, chosen_total): (Vec<&ResolverSymbol>, usize) =
                        if !exported.is_empty() {
                            let n = exported.len();
                            (exported, n)
                        } else {
                            let n = effective_hits.len() + nested_comp;
                            (effective_hits, n)
                        };
                    if chosen_total <= 2 {
                        for dst in chosen {
                            if !hidden_from_global(src_file, dst) {
                                resolved.push((dst, 0.35, "low_conf_global"));
                            }
                        }
                    }
                }
            }
        }

        // However the receiver was typed.
        resolved.retain(|(dst, _, _)| !closed_here(dst));

        // `import kotlinx.coroutines.delay`: a call by that name is the library's, so a repo
        // declaration found by name alone is not it. What the calling class, its supertypes or the
        // receiver's type prove stays. In Java and PHP an import names bare calls only; in Kotlin
        // extension functions as well.
        if (receiver.is_none() || src_file.language == Language::Kotlin)
            && !resolved.is_empty()
            && library_names.contains(&(*file_id, callee_name.as_str()))
        {
            // In this file: a function, or a method of a class around the call.
            let around = |dst: &ResolverSymbol| {
                dst.file_id == *file_id
                    && dst.qualified_name().rsplit_once_cc().is_none_or(|(class, _)| {
                        let class = class.strip_suffix("::Companion").unwrap_or(class);
                        caller_qname.strip_prefix(class).is_some_and(|rest| rest.starts_with("::"))
                    })
            };
            resolved.retain(|(dst, _, why)| {
                around(dst)
                    || !matches!(
                        *why,
                        "same_file"
                            | "unique_global"
                            | "low_conf_global"
                            | "imported_file"
                            | "imported_file_method"
                            | "imported_file_method_multi"
                            | "kotlin_ext"
                    )
            });
        }

        // Polymorphic dispatch: when a call resolves to a base-class method (e.g.
        // `transport.handle_request(...)` -> `BaseTransport::handle_request`), also link to
        // subclass overrides (`MockTransport::handle_request`, `WSGITransport::handle_request`, ...)
        // at weight 0.78 (< 0.80 cycle gate so cycles stays cycle-free while impact/dead see overrides).
        let path_of = |m: &ResolverSymbol| file_by_id.get(&m.file_id).map_or("", |f| f.path.as_str());
        let mut overrides_left_out = false;
        if !resolved.is_empty() {
            // Java: a subclass method with other parameter types is another overload.
            let other_overload = |base: &ResolverSymbol, sub: &ResolverSymbol| {
                let params = |m: &ResolverSymbol| java_overload_params.get(&m.id);
                src_file.language == Language::Java
                    && matches!((params(base), params(sub)), (Some(b), Some(s)) if !b.may_override(s))
            };
            let mut poly_overrides: Vec<&ResolverSymbol> = Vec::new();
            let mut existing_ids: HashSet<i64> = resolved.iter().map(|(s, _, _)| s.id).collect();
            for (dst, _w, reason) in &resolved {
                // A Java static method (`ImmutableMultiset.copyOf`) is hidden by a subclass's
                // same-signature one, never overridden.
                if dst.kind != SymbolKind::Method
                    || anon_super.is_some()
                    || (dst.is_static() && src_file.language == Language::Java)
                    || !matches!(
                        *reason,
                        "typed_recv_scoped"
                            | "typed_recv_global"
                            | "typed_recv_inherited"
                            | "self_method"
                            | "inherited_self_method"
                            | "imported_file_method"
                            | "same_file_method"
                            | "py_dunder_call"
                            | "py_field_dunder_call"
                    )
                {
                    continue;
                }
                let Some((base_owner, _)) = dst
                    .qualified_name()
                    .rsplit_once_cc()
                    .or_else(|| dst.qualified_name().rsplit_once('.'))
                else {
                    continue;
                };
                // Rule: for an object of static type `T`, link to the method `T` inherits plus
                // overrides in subclasses of `T` ONLY — never sibling subclasses of `T`'s base!
                // Prefer exact `dispatch_class_id` traversal over `resolved_subs_by_sym_id` so
                // same-named test classes (`Model`) never inherit subclasses from unrelated files.
                let mut found_for_base: Vec<&ResolverSymbol> = Vec::new();
                if let Some(root_cls_id) = dispatch_class_id {
                    let mut visited_ids: HashSet<i64> = HashSet::new();
                    let mut id_q: std::collections::VecDeque<(i64, usize)> =
                        std::collections::VecDeque::new();
                    visited_ids.insert(root_cls_id);
                    id_q.push_back((root_cls_id, 0));
                    while let Some((cur_id, depth)) = id_q.pop_front() {
                        if depth >= 4 {
                            continue;
                        }
                        if let Some(subs) = resolved_subs_by_sym_id.get(&cur_id) {
                            for &sub_id in subs {
                                if !visited_ids.insert(sub_id) {
                                    continue;
                                }
                                if let Some(ov_list) =
                                    methods_by_class_id.get(&(sub_id, dst.name()))
                                {
                                    for ov in ov_list {
                                        if existing_ids.contains(&ov.id)
                                            || Some(ov.id) == src_sym_id
                                            || other_overload(dst, ov)
                                        {
                                            continue;
                                        }
                                        let Some(df) = file_by_id.get(&ov.file_id) else {
                                            continue;
                                        };
                                        if !languages_compatible(src_file.language, df.language) {
                                            continue;
                                        }
                                        if !src_is_test && (ov.is_test || df.is_test) {
                                            continue;
                                        }
                                        found_for_base.push(*ov);
                                    }
                                }
                                id_q.push_back((sub_id, depth + 1));
                            }
                        }
                    }
                } else {
                    let root_type = dispatch_type.as_deref().unwrap_or(base_owner);
                    if !subclasses_by_base.contains_key(root_type) {
                        continue;
                    }
                    let mut visited_subs: HashSet<String> = HashSet::new();
                    let mut sub_q: std::collections::VecDeque<(String, usize)> =
                        std::collections::VecDeque::new();
                    visited_subs.insert(root_type.to_string());
                    sub_q.push_back((root_type.to_string(), 0));
                    while let Some((cur, depth)) = sub_q.pop_front() {
                        if depth >= 4 {
                            continue;
                        }
                        if let Some(subs) = subclasses_by_base.get(cur.as_str()) {
                            for sub in subs {
                                if !visited_subs.insert(sub.to_string()) {
                                    continue;
                                }
                                if let Some(ov_list) =
                                    syms_by_type_method.get(&(*sub, dst.name()))
                                {
                                    for ov in ov_list {
                                        if existing_ids.contains(&ov.id)
                                            || Some(ov.id) == src_sym_id
                                            || other_overload(dst, ov)
                                        {
                                            continue;
                                        }
                                        let Some(df) = file_by_id.get(&ov.file_id) else {
                                            continue;
                                        };
                                        if !languages_compatible(src_file.language, df.language) {
                                            continue;
                                        }
                                        if !src_is_test && (ov.is_test || df.is_test) {
                                            continue;
                                        }
                                        found_for_base.push(*ov);
                                    }
                                }
                                sub_q.push_back((sub.to_string(), depth + 1));
                            }
                        }
                    }
                }
                if src_file.language == Language::Java {
                    let paths: Vec<&str> = found_for_base.iter().map(|m| path_of(m)).collect();
                    prefer_caller_tree(&mut found_for_base, &src_file.path, &paths);
                }
                overrides_left_out |= found_for_base.len() > 10;
                if !found_for_base.is_empty() && found_for_base.len() <= 10 {
                    for ov in found_for_base {
                        if existing_ids.insert(ov.id) {
                            poly_overrides.push(ov);
                        }
                    }
                }
            }
            for ov in poly_overrides {
                resolved.push((ov, 0.78, "polymorphic_override"));
            }
        }
        // Java: a call reaches one copy of a class, the one in the caller's tree.
        if src_file.language == Language::Java && resolved.len() > 1 {
            let paths: Vec<&str> = resolved.iter().map(|(m, _, _)| path_of(m)).collect();
            prefer_caller_tree(&mut resolved, &src_file.path, &paths);
        }

        // Kotlin multiplatform: a declaration in a source set of another platform family is not
        // visible to the caller (a `jvmTest` call never reaches a `nonJvmMain` or `nativeMain` one).
        if src_file.language == Language::Kotlin && resolved.len() > 1 {
            let visible = |d: &ResolverSymbol| {
                file_by_id
                    .get(&d.file_id)
                    .is_none_or(|f| f.language != Language::Kotlin || kotlin_platforms_compatible(&src_file.path, &f.path))
            };
            if resolved.iter().any(|(d, _, _)| visible(d)) {
                resolved.retain(|(d, _, _)| visible(d));
            }
        }

        // Kotlin multiplatform: a call that reaches an `actual` declaration also calls its
        // `expect` declaration (same package, same name and kind); common code calling the
        // `expect` stays a caller of each platform's `actual`.
        if src_file.language == Language::Kotlin && resolved.iter().any(|(d, _, _)| d.is_kt_actual()) {
            let mut seen: HashSet<i64> = resolved.iter().map(|(d, _, _)| d.id).collect();
            let mut extra: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            for &(d, w, why) in resolved.iter() {
                if !d.is_kt_actual() {
                    continue;
                }
                let expect = syms_by_name.get(d.name()).into_iter().flatten().copied().find(|e| {
                    e.is_kt_expect()
                        && e.kind == d.kind
                        && e.qualified_name() == d.qualified_name()
                        && kotlin_package.get(&e.file_id) == kotlin_package.get(&d.file_id)
                });
                if let Some(e) = expect {
                    if seen.insert(e.id) {
                        extra.push((e, w, why));
                    }
                }
            }
            resolved.extend(extra);
        }
        // Kotlin bare call: a top-level function it cannot see (another package, not imported)
        // gives way to the ones it can (`makeString(n)` with `import io.ktor.client.tests.utils.*`).
        if src_file.language == Language::Kotlin
            && receiver.is_none()
            && !kt_infix
            && resolved.iter().any(|(d, _, _)| {
                d.kind == SymbolKind::Function
                    && !d.qualified_name().contains("::")
                    && !kotlin_fn_visible(d.file_id, d.name())
            })
        {
            let visible: Vec<&ResolverSymbol> = syms_by_name
                .get(callee_name.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| {
                    s.kind == SymbolKind::Function
                        && !s.qualified_name().contains("::")
                        && !s.is_kt_ext()
                        && Some(s.id) != src_sym_id
                        && !closed_here(s)
                        && arg_count.is_none_or(|k| s.matches_arity(k))
                        && kotlin_fn_visible(s.file_id, s.name())
                        && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                })
                .collect();
            if !visible.is_empty() && visible.len() <= 3 {
                resolved.clear();
                let w = if visible.len() == 1 { 0.8 } else { 0.6 };
                for dst in visible {
                    resolved.push((dst, w, "kotlin_visible_fn"));
                }
            } else if !visible.is_empty() {
                resolved.clear();
            }
        }

        // The overrides and `actual` declarations added above can be private too.
        resolved.retain(|(dst, _, _)| !closed_here(dst));

        if matches!(
            src_file.language,
            Language::Java | Language::CSharp | Language::Cpp
        ) {
            if let Some(argc) = arg_count {
                resolved.retain(|(dst, _, reason)| {
                    if matches!(*reason, "csharp_ext_method" | "csharp_ext_untyped") {
                        dst.matches_arity(argc.saturating_add(1))
                    } else {
                        dst.matches_arity(argc)
                    }
                });
                // More than three C# extension overloads fit the argument count (Polly's
                // `WaitAndRetryAsync`: 17 fit two arguments) and differ in parameter types the
                // resolver does not know: any pick is a guess, and impact lists the site as
                // unresolved instead.
                let is_ext = |r: &str| matches!(r, "csharp_ext_method" | "csharp_ext_untyped");
                if src_file.language == Language::CSharp && resolved.iter().filter(|(_, _, r)| is_ext(r)).count() > 3 {
                    resolved.retain(|(_, _, r)| !is_ext(r));
                }
            }
        }

        if src_file.language == Language::C && resolved.len() == 1 {
            let header = resolved[0].0;
            if module_bindings.get(&header.file_id)
                .and_then(|b| b.get(header.name()))
                .is_some_and(|v| v == "@conditional_extern")
            {
                if let Some(defs) = syms_by_name.get(header.name()) {
                    let mut external = defs.iter().copied().filter(|s| {
                        s.kind == SymbolKind::Function && s.exported
                            && file_by_id.get(&s.file_id).is_some_and(|f| f.path.ends_with(".c"))
                            && imported_files.get(&s.file_id).is_some_and(|ids| ids.contains(&header.file_id))
                            && arg_count.is_none_or(|k| s.matches_arity(k))
                    });
                    if let (Some(def), None) = (external.next(), external.next()) {
                        resolved[0] = (def, 0.94, "conditional_extern");
                    }
                }
            }
        }

        // Swift finds a bare name in the innermost enclosing type first: its members shadow
        // same-named members of sibling or outer types (`emit(...)` inside one container of a
        // file that declares `emit` in three).
        if src_file.language == Language::Swift && receiver.is_none() && resolved.len() > 1 {
            let depth = |d: &ResolverSymbol| {
                d.qualified_name()
                    .rsplit_once_cc()
                    .filter(|(owner, _)| {
                        caller_qname
                            .as_str()
                            .strip_prefix(owner)
                            .is_some_and(|rest| rest.starts_with("::"))
                    })
                    .map_or(0, |(owner, _)| owner.len())
            };
            let best = resolved.iter().map(|(d, _, _)| depth(d)).max().unwrap_or(0);
            if best > 0 {
                resolved.retain(|(d, _, _)| depth(d) == best);
            }
        }
        // A function declared inside the caller's body shadows same-named local functions of
        // other bodies (`localExecute` in two test methods of one class).
        if src_file.language == Language::Swift && receiver.is_none() && resolved.len() > 1 {
            if let Some(s) = src_sym {
                let local = |d: &ResolverSymbol| {
                    d.file_id == s.file_id
                        && d.id != s.id
                        && s.start_line <= d.start_line
                        && d.end_line <= s.end_line
                };
                if resolved.iter().any(|(d, _, _)| local(d)) {
                    resolved.retain(|(d, _, _)| local(d));
                }
            }
        }
        if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
            if resolved.iter().any(|(d, _, _)| swift_sigs.contains_key(&d.id)) {
                let before = resolved.clone();
                swift_pick_overloads(&mut resolved, call, &swift_sigs, &swift_targets);
                if resolved.is_empty() {
                    // No overload of the resolved type fits the labels: the callee is a
                    // member its protocols or superclasses add (`emit(warning:)` from a
                    // protocol extension when the type declares only `emit(_:)`).
                    let mut seen: HashSet<i64> = HashSet::new();
                    for (d, w, _) in &before {
                        let Some((owner_q, _)) = d.qualified_name().rsplit_once_cc() else {
                            continue;
                        };
                        let owner_short = owner_q.rsplit_cc().next().unwrap_or(owner_q);
                        let mut queue: Vec<(i64, usize)> = syms_by_name
                            .get(owner_short)
                            .into_iter()
                            .flatten()
                            .filter(|o| {
                                o.qualified_name() == owner_q
                                    && swift_targets.contains_key(&o.file_id)
                                    && is_class_like(o)
                            })
                            .map(|o| (o.id, 0))
                            .collect();
                        let mut visited: HashSet<i64> = queue.iter().map(|q| q.0).collect();
                        while let Some((cid, depth)) = queue.pop() {
                            if depth >= 4 {
                                continue;
                            }
                            for &base_id in resolved_bases_by_sym_id.get(&cid).into_iter().flatten() {
                                if !visited.insert(base_id) {
                                    continue;
                                }
                                let Some(base) = sym_by_id.get(&base_id) else {
                                    continue;
                                };
                                for m in syms_by_type_method
                                    .get(&(base.name(), callee_name.as_str()))
                                    .into_iter()
                                    .flatten()
                                {
                                    if swift_targets.contains_key(&m.file_id)
                                        && Some(m.id) != src_sym_id
                                        && seen.insert(m.id)
                                    {
                                        resolved.push((*m, *w, "typed_recv_inherited"));
                                    }
                                }
                                queue.push((base_id, depth + 1));
                            }
                        }
                    }
                    swift_pick_overloads(&mut resolved, call, &swift_sigs, &swift_targets);
                }
            }
        }

        if src_file.language == Language::Kotlin && !resolved.is_empty() {
            let mut fids: Vec<i64> = resolved.iter().map(|(d, _, _)| d.file_id).collect();
            fids.dedup();
            kt_last_resolved.insert(callee_name_s, fids);
        }
        if resolved.is_empty() {
            results.set(if local_object {
                CallResult::LocalValue
            } else if external_type_is_guess || external_type_unproven {
                CallResult::OutsideGuess
            } else if let Some(class) = super_of {
                let bases = resolved_bases_by_sym_id.get(&class).into_iter().flatten();
                if bases.into_iter().any(|&base| may_have_member(base, callee_name.as_str(), src_file.language)) {
                    CallResult::MemberUnclear
                } else if library_below.contains(&class) {
                    CallResult::LibraryMember
                } else {
                    CallResult::NoMember
                }
            } else if let Some(class) = dispatch_class_id.filter(|_| is_self_recv_call || has_known_external_type || type_is_declared) {
                if may_have_member(class, callee_name.as_str(), src_file.language) {
                    CallResult::MemberUnclear
                } else if library_below.contains(&class) {
                    CallResult::LibraryMember
                } else if type_is_declared {
                    CallResult::NoMember
                } else {
                    CallResult::UnclearType
                }
            } else if has_known_external_type {
                CallResult::Outside
            } else if let Some(ty) = dispatch_type.as_deref() {
                if known_class_names.contains(ty) { CallResult::UnclearType } else { CallResult::OutsideGuess }
            } else if receiver.is_some() || kt_infix || kt_lambdas.is_some() {
                CallResult::NoType
            } else {
                CallResult::NotVisible
            });
        } else if overrides_left_out {
            results.set(CallResult::Capped);
        }
        let mut emitted_static_class_refs: HashSet<i64> = HashSet::new();
        for (dst, weight, reason) in resolved {
            let eff_reason = if Some(dst.id) == src_sym_id {
                "recursive"
            } else {
                reason
            };
            edges.push(ResolvedEdge {
                src_file_id: *file_id,
                dst_file_id: dst.file_id,
                src_symbol_id: src_sym_id,
                dst_symbol_id: Some(dst.id),
                kind: EdgeKind::Calls,
                weight,
                line: Some(*line),
                detail: Cow::Borrowed(eff_reason),
            });

            // When a call explicitly names a class/struct (`TidbService.method(...)`, `MyType::new(...)`),
            // also emit a `References` edge to the owner Class/Struct symbol so `impact TidbService`
            // surfaces static/class method call sites without affecting instance calls (`svc.method()`).
            // Not Swift: `Type.member(...)` there calls `member` and never constructs `Type`,
            // so the bench and agents read a `Type` edge as a wrong caller.
            if is_explicit_type_recv
                && dst.kind == SymbolKind::Method
                && reason != "polymorphic_override"
                && src_file.language != Language::Swift
            {
                let owner_cls: Option<&ResolverSymbol> = dispatch_class_id
                    .and_then(|cid| sym_by_id.get(&cid).copied())
                    .or_else(|| {
                        dst.qualified_name()
                            .rsplit_once_cc()
                            .and_then(|(owner_q, _)| {
                                sym_by_file_qname.get(&(dst.file_id, owner_q)).copied()
                            })
                    })
                    .filter(|c| {
                        matches!(
                            c.kind,
                            SymbolKind::Class
                                | SymbolKind::Struct
                                | SymbolKind::Interface
                                | SymbolKind::Trait
                        )
                    })
                    // The class the call names: `HeadersDataPool.borrow()` on an object that
                    // inherits `borrow` from `DefaultPool` names `HeadersDataPool`, not `DefaultPool`.
                    .filter(|c| {
                        let named = receiver
                            .as_deref()
                            .map(|r| {
                                let r = r.trim().trim_end_lit("::");
                                let r = r.split('<').next().unwrap_or(r);
                                r.rsplit_cc().next().unwrap_or(r).rsplit('.').next().unwrap_or(r).trim()
                            })
                            .unwrap_or("");
                        named.is_empty()
                            || matches!(named, "Self" | "Companion")
                            || !named.starts_with(|ch: char| ch.is_uppercase())
                            || c.name() == named
                    });
                if let Some(cls) = owner_cls {
                    let is_same_owner = *file_id == cls.file_id
                        && owner_caller
                            .rsplit_once_cc()
                            .or_else(|| owner_caller.rsplit_once('.'))
                            .map(|(o, _)| o == cls.qualified_name() || o == cls.name())
                            .unwrap_or(false);
                    if Some(cls.id) != src_sym_id
                        && !is_same_owner
                        && emitted_static_class_refs.insert(cls.id)
                    {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: cls.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(cls.id),
                            kind: EdgeKind::References,
                            weight: 0.78,
                            line: Some(*line),
                            detail: Cow::Borrowed("static_class_ref"),
                        });
                        if src_is_test {
                            let cls_is_test = cls.is_test
                                || file_by_id
                                    .get(&cls.file_id)
                                    .map(|f| f.is_test)
                                    .unwrap_or(false);
                            if !cls_is_test {
                                edges.push(ResolvedEdge {
                                    src_file_id: *file_id,
                                    dst_file_id: cls.file_id,
                                    src_symbol_id: src_sym_id,
                                    dst_symbol_id: Some(cls.id),
                                    kind: EdgeKind::TestOf,
                                    weight: 0.90,
                                    line: Some(*line),
                                    detail: Cow::Borrowed("test_static_class_ref"),
                                });
                            }
                        }
                    }
                }
            }

                if src_is_test {
                    let dst_is_test = dst.is_test
                        || file_by_id
                            .get(&dst.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !dst_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: dst.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(dst.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.92,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_call"),
                        });
                    }
                }
            }
                }
                settle_call(&mut results, &edges[edges_before..]);
                // Guaranteed direct-owner edge for every `@nested` symbol in this file so
                // enclosing components/functions are always reachable at hop 2 even if a
                // reference form wasn't explicitly matched above.
                if let Some(nested_list) = nested_by_file.get(file_id) {
                    let existing_pairs: HashSet<(i64, i64)> = edges
                        .iter()
                        .filter_map(|e| Some((e.src_symbol_id?, e.dst_symbol_id?)))
                        .collect();
                    for ns in nested_list {
                        if let Some((owner_q, _)) = ns.qualified_name().rsplit_once_cc() {
                            if let Some(owner_sym) = sym_by_file_qname.get(&(*file_id, owner_q)) {
                                if !existing_pairs.contains(&(owner_sym.id, ns.id)) {
                                    edges.push(ResolvedEdge {
                                        src_file_id: *file_id,
                                        dst_file_id: *file_id,
                                        src_symbol_id: Some(owner_sym.id),
                                        dst_symbol_id: Some(ns.id),
                                        kind: EdgeKind::References,
                                        weight: 0.78,
                                        line: Some(ns.start_line),
                                        detail: Cow::Borrowed("nested_def"),
                                    });
                                }
                            }
                        }
                    }
                }
                Some(ResolvedFile {
                    file_id: *file_id,
                    edges: dedup_resolved_edges(edges),
                    results: results.into_blob(),
                })
            };

    let append_nested_only_files = |fid_slice: &[i64], batch: &mut Vec<(i64, Vec<u8>, Vec<u8>)>| {
        let existing_len = batch.len();
        for &fid in fid_slice {
            if nested_by_file.contains_key(&fid)
                && batch[..existing_len]
                    .binary_search_by_key(&fid, |x| x.0)
                    .is_err()
            {
                batch.push((fid, Vec::new(), Vec::new()));
            }
        }
    };

    let mut prefetched_literals: Option<Vec<(i64, String, usize)>> = None;
    if all_target_fids.len() > 256 {
        // R-a: 3-stage pipeline: prefetch thread (own WAL connection) -> Rayon workers -> SQLite writer.
        // Files per prefetched batch, and batches buffered between stages. Each stage holds one
        // batch while one waits in its channel; 512 files and depth 1 measured the same layer-2
        // time as 1,024 and 2 with a lower peak.
        const L2_CHUNK: usize = 512;
        const L2_DEPTH: usize = 1;
        let prefetch_db_path = reader.db_path.clone();
        let (raw_tx, raw_rx) =
            std::sync::mpsc::sync_channel::<Result<Vec<(i64, Vec<u8>, Vec<u8>)>>>(L2_DEPTH);
        let (edge_tx, edge_rx) = std::sync::mpsc::sync_channel::<Result<Vec<ResolvedFile>>>(L2_DEPTH);
        let lit_slot: std::sync::Mutex<Option<Vec<(i64, String, usize)>>> =
            std::sync::Mutex::new(None);

        std::thread::scope(|s| -> Result<()> {
            let fids_ref = &all_target_fids;
            let read_ns_ref = &l2_read_ns;
            let resolve_ns_ref = &l2_resolve_ns;
            let append_nested = &append_nested_only_files;
            let resolve_fn = &resolve_file_l2;
            let lit_slot_ref = &lit_slot;

            // Stage 1: Prefetch raw call & binding blobs on a dedicated read-only WAL connection.
            s.spawn(move || {
                let conn_res = GraphStore::open_readonly_from_path(&prefetch_db_path);
                let prefetch_reader = match conn_res {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = raw_tx.send(Err(e));
                        return;
                    }
                };
                for fid_slice in fids_ref.chunks(L2_CHUNK) {
                    if fid_slice.is_empty() {
                        continue;
                    }
                    let t_read = if l2_timed {
                        Some(std::time::Instant::now())
                    } else {
                        None
                    };
                    let batch_res = if is_full_mode {
                        let min_fid = fid_slice[0];
                        let max_fid = *fid_slice.last().unwrap();
                        prefetch_reader.raw_call_and_binding_blobs_for_range(min_fid, max_fid)
                    } else {
                        prefetch_reader.raw_call_and_binding_blobs_for_files(fid_slice)
                    };
                    let batch_res = batch_res.map(|mut b| {
                        append_nested(fid_slice, &mut b);
                        b
                    });
                    if let Some(tr) = t_read {
                        read_ns_ref.fetch_add(
                            tr.elapsed().as_nanos() as u64,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    let is_err = batch_res.is_err();
                    if raw_tx.send(batch_res).is_err() || is_err {
                        break;
                    }
                }
                // Close raw_tx before prefetching literals so Stage 2 can finish immediately.
                drop(raw_tx);
                if is_full_mode {
                    if let Ok(lits) = prefetch_reader.raw_literals() {
                        *lit_slot_ref.lock().unwrap() = Some(lits);
                    }
                }
            });

            // Stage 2: Parallel resolve on Rayon pool using borrowed decoding and thread-local barrel caches.
            s.spawn(move || {
                for raw_batch_res in raw_rx {
                    let raw_batch = match raw_batch_res {
                        Ok(b) => b,
                        Err(e) => {
                            let _ = edge_tx.send(Err(e));
                            return;
                        }
                    };
                    if raw_batch.is_empty() {
                        continue;
                    }
                    let t_res = if l2_timed {
                        Some(std::time::Instant::now())
                    } else {
                        None
                    };
                    // Owned per file: each file's blobs are freed once it resolves, not when the
                    // whole batch is done.
                    let chunks: Vec<ResolvedFile> = raw_batch
                        .into_par_iter()
                        .map_init(BarrelCache::new, |barrel_cache, (fid, cblob, bblob)| {
                            resolve_fn(&fid, &cblob, &bblob, barrel_cache)
                        })
                        .flatten()
                        .collect();
                    if let Some(tr) = t_res {
                        resolve_ns_ref.fetch_add(
                            tr.elapsed().as_nanos() as u64,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    if edge_tx.send(Ok(chunks)).is_err() {
                        break;
                    }
                }
            });

            // Stage 3: Main thread writes resolved edge batches into SQLite concurrently.
            for chunks_res in edge_rx {
                let layer2_chunks = chunks_res?;
                let t_wr = if l2_timed {
                    Some(std::time::Instant::now())
                } else {
                    None
                };
                for file in layer2_chunks {
                    writer.write_edges(&file.edges)?;
                    writer.write_call_results(file.file_id, file.results)?;
                }
                if let Some(tw) = t_wr {
                    l2_write_ns += tw.elapsed().as_nanos();
                }
            }
            Ok(())
        })?;
        prefetched_literals = lit_slot.into_inner().unwrap();
    } else if !all_target_fids.is_empty() {
        // Direct low-overhead path for small scoped syncs (avoids thread/connection spawn overhead).
        let t_read = if l2_timed {
            Some(std::time::Instant::now())
        } else {
            None
        };
        let mut raw_batch = if is_full_mode {
            let min_fid = all_target_fids[0];
            let max_fid = *all_target_fids.last().unwrap();
            reader.raw_call_and_binding_blobs_for_range(min_fid, max_fid)?
        } else {
            reader.raw_call_and_binding_blobs_for_files(&all_target_fids)?
        };
        append_nested_only_files(&all_target_fids, &mut raw_batch);
        if let Some(tr) = t_read {
            l2_read_ns.fetch_add(
                tr.elapsed().as_nanos() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        if !raw_batch.is_empty() {
            let t_res = if l2_timed {
                Some(std::time::Instant::now())
            } else {
                None
            };
            let layer2_chunks: Vec<ResolvedFile> = if raw_batch.len() <= 4 {
                let mut bcache = BarrelCache::new();
                raw_batch
                    .iter()
                    .filter_map(|(fid, cblob, bblob)| {
                        resolve_file_l2(fid, cblob, bblob, &mut bcache)
                    })
                    .collect()
            } else {
                raw_batch
                    .par_iter()
                    .map_init(BarrelCache::new, |bcache, (fid, cblob, bblob)| {
                        resolve_file_l2(fid, cblob, bblob, bcache)
                    })
                    .flatten()
                    .collect()
            };
            if let Some(tr) = t_res {
                l2_resolve_ns.fetch_add(
                    tr.elapsed().as_nanos() as u64,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            let t_wr = if l2_timed {
                Some(std::time::Instant::now())
            } else {
                None
            };
            for file in layer2_chunks {
                writer.write_edges(&file.edges)?;
                writer.write_call_results(file.file_id, file.results)?;
            }
            if let Some(tw) = t_wr {
                l2_write_ns += tw.elapsed().as_nanos();
            }
        }
    }
    timer.mark(
        "layer2",
        &[
            (
                "read_ms",
                (l2_read_ns.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000) as u128,
            ),
            (
                "resolve_ms",
                (l2_resolve_ns.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000) as u128,
            ),
            ("write_ms", l2_write_ns / 1_000_000),
        ],
    );

    // =========================================================================
    // LAYER 3B: Shared API Routes / Event String Literals (Dynamic Coupling)
    // =========================================================================
    {
        let raw_literals = match scope {
            ResolveScope::Full { .. } => match prefetched_literals.take() {
                Some(lits) => lits,
                None => reader.raw_literals()?,
            },
            ResolveScope::Scoped { target_fids, .. } => {
                reader.raw_literals_touching_files(target_fids)?
            }
        };
        let mut literal_occ: HashMap<&str, Vec<(i64, usize)>> = HashMap::new();
        for (file_id, val, line) in &raw_literals {
            if file_by_id.get(file_id).map(|f| f.is_test).unwrap_or(true) {
                continue;
            }
            literal_occ
                .entry(val.as_str())
                .or_default()
                .push((*file_id, *line));
        }
        let mut route_edges: Vec<ResolvedEdge> = Vec::new();
        let mut seen_route_pairs: HashSet<(i64, i64)> = HashSet::new();
        // Content-determined labels: visit literals in sorted order (the smallest shared literal
        // claims a file pair) and use each file's FIRST line for it, independent of HashMap
        // iteration and of row order (fresh index vs incremental sync).
        let mut lits_sorted: Vec<(&str, &Vec<(i64, usize)>)> =
            literal_occ.iter().map(|(k, v)| (*k, v)).collect();
        lits_sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
        for (lit, occs) in lits_sorted {
            let mut by_file: HashMap<i64, usize> = HashMap::new();
            for &(fid, line) in occs {
                by_file
                    .entry(fid)
                    .and_modify(|l| *l = (*l).min(line))
                    .or_insert(line);
            }
            if by_file.len() < 2 || by_file.len() > MAX_ROUTE_FILES {
                continue;
            }
            let mut pairs: Vec<(i64, usize)> = by_file.into_iter().collect();
            pairs.sort_unstable();
            for i in 0..pairs.len() {
                for j in (i + 1)..pairs.len() {
                    let (f1, l1) = pairs[i];
                    let (f2, l2) = pairs[j];
                    if let Some(ref sset) = scoped_set {
                        if !sset.contains(&f1) && !sset.contains(&f2) {
                            continue;
                        }
                    }
                    let pair_key = if f1 < f2 { (f1, f2) } else { (f2, f1) };
                    if !seen_route_pairs.insert(pair_key) {
                        continue;
                    }
                    route_edges.push(ResolvedEdge {
                        src_file_id: f1,
                        dst_file_id: f2,
                        src_symbol_id: None,
                        dst_symbol_id: None,
                        kind: EdgeKind::RouteLink,
                        weight: 0.80,
                        line: Some(l1),
                        detail: Cow::Owned((*lit).to_string()),
                    });
                    route_edges.push(ResolvedEdge {
                        src_file_id: f2,
                        dst_file_id: f1,
                        src_symbol_id: None,
                        dst_symbol_id: None,
                        kind: EdgeKind::RouteLink,
                        weight: 0.80,
                        line: Some(l2),
                        detail: Cow::Owned((*lit).to_string()),
                    });
                }
            }
        }
        if !route_edges.is_empty() {
            writer.write_edges(&dedup_resolved_edges(route_edges))?;
        }
    }

    // =========================================================================
    // LAYER 3C: Markdown Documentation Mentions
    // =========================================================================
    if !headings.is_empty() {
        let mut heading_tokens: HashSet<&str> = HashSet::new();
        for (h_fid, _, _, h_name, h_doc) in &headings {
            if let Some(ref sset) = scoped_set {
                if !sset.contains(h_fid) {
                    continue;
                }
            }
            heading_tokens.extend(mention_tokens(h_name, h_doc));
        }
        let mut notable_syms: HashMap<&str, Vec<&ResolverSymbol>> = HashMap::new();
        if !heading_tokens.is_empty() {
            for s in &symbols {
                if s.kind != SymbolKind::Heading
                    && s.name().len() >= 6
                    && s.exported
                    && heading_tokens.contains(s.name())
                {
                    notable_syms.entry(s.name()).or_default().push(s);
                }
            }
        }
        let mut doc_edges: Vec<ResolvedEdge> = Vec::new();
        for (h_fid, h_id, h_line, h_name, h_doc) in &headings {
            if let Some(ref sset) = scoped_set {
                if !sset.contains(h_fid) {
                    continue;
                }
            }
            let tokens: HashSet<&str> = mention_tokens(h_name, h_doc).collect();
            for tok in tokens {
                if let Some(targets) = notable_syms.get(tok) {
                    if targets.len() <= 2 {
                        for dst in targets {
                            doc_edges.push(ResolvedEdge {
                                src_file_id: *h_fid,
                                dst_file_id: dst.file_id,
                                src_symbol_id: Some(*h_id),
                                dst_symbol_id: Some(dst.id),
                                kind: EdgeKind::DocMentions,
                                weight: 0.50,
                                line: Some(*h_line),
                                detail: Cow::Owned(tok.to_string()),
                            });
                        }
                    }
                }
            }
        }
        if !doc_edges.is_empty() {
            writer.write_edges(&dedup_resolved_edges(doc_edges))?;
        }
    }

    // =========================================================================
    // LAYER 3D: Git Co-Change Edges (Full mode only; Scoped preserves existing co_change)
    // =========================================================================
    if let ResolveScope::Full { history } = scope {
        // Join only when the writer needs the pairs, still inside the bulk transaction.
        let loaded;
        let cochange_pairs = match history {
            History::Ready(pairs) => pairs,
            History::Pending(worker, count) => {
                loaded = worker.join().map_err(|_| anyhow::anyhow!("Git history worker panicked"))?;
                *count = loaded.len();
                &loaded[..]
            }
        };
        if !cochange_pairs.is_empty() {
            let mut co_edges: Vec<ResolvedEdge> = Vec::with_capacity(cochange_pairs.len() * 2);
            for (p1, p2, weight) in cochange_pairs {
                if let (Some(&f1), Some(&f2)) =
                    (path_to_id.get(p1.as_str()), path_to_id.get(p2.as_str()))
                {
                    if f1 == f2 {
                        continue;
                    }
                    co_edges.push(ResolvedEdge {
                        src_file_id: f1,
                        dst_file_id: f2,
                        src_symbol_id: None,
                        dst_symbol_id: None,
                        kind: EdgeKind::CoChange,
                        weight: *weight,
                        line: None,
                        detail: Cow::Borrowed("git_cochange"),
                    });
                    co_edges.push(ResolvedEdge {
                        src_file_id: f2,
                        dst_file_id: f1,
                        src_symbol_id: None,
                        dst_symbol_id: None,
                        kind: EdgeKind::CoChange,
                        weight: *weight,
                        line: None,
                        detail: Cow::Borrowed("git_cochange"),
                    });
                }
            }
            if !co_edges.is_empty() {
                writer.write_edges(&dedup_resolved_edges(co_edges))?;
            }
        }
    }
    timer.mark("layer3", &[]);

    let _ = file_stem_path;
    Ok(())
}

/// Resolve an exact Rust submodule path (`super::state`, `crate::tabs::saved`, `self::state`, `state`)
/// to a `.rs` or `/mod.rs` file WITHOUT dropping the final segment (so `use crate::store::GraphStore;`
/// does NOT falsely treat `GraphStore` as a submodule, while `use super::state;` and `use super::{saved, state};`
/// bind directly to `state.rs` and `saved.rs`!).
fn resolve_rust_exact_submodule(
    src_file: &FileRecord,
    raw_path: &str,
    path_to_id: &HashMap<&str, i64>,
    rust_crates: &HashMap<String, String>,
) -> Option<i64> {
    let cleaned = raw_path.trim().trim_start_lit("::").trim_end_lit("::");
    let segments: Vec<&str> = cleaned.split("::").filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    let src_dir = parent_dir(&src_file.path);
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

    let file_name = src_file.path.rsplit('/').next().unwrap_or(&src_file.path);
    let is_mod_root = matches!(file_name, "lib.rs" | "main.rs" | "mod.rs");
    let rust2018_submod_dir = if !is_mod_root {
        Some(file_stem_path(&src_file.path))
    } else {
        None
    };

    let try_exact = |base: &str, segs: &[&str]| -> Option<i64> {
        if segs.is_empty() {
            return None;
        }
        let joined = if base.is_empty() {
            segs.join("/")
        } else {
            format!("{}/{}", base, segs.join("/"))
        };
        try_match_file(&joined, path_to_id)
    };

    match segments[0] {
        "crate" => try_exact(&crate_src, &segments[1..]),
        "self" => {
            if let Some(ref sub_dir) = rust2018_submod_dir {
                if let Some(id) = try_exact(sub_dir, &segments[1..]) {
                    return Some(id);
                }
            }
            try_exact(src_dir, &segments[1..])
        }
        "super" => {
            let mut super_count = 0usize;
            while super_count < segments.len() && segments[super_count] == "super" {
                super_count += 1;
            }
            let pops = if is_mod_root {
                super_count
            } else {
                super_count.saturating_sub(1)
            };
            let mut dir = src_dir.to_string();
            for _ in 0..pops {
                dir = parent_dir(&dir).to_string();
            }
            if let Some(id) = try_exact(&dir, &segments[super_count..]) {
                return Some(id);
            }
            if !is_mod_root {
                let up = parent_dir(&dir);
                if let Some(id) = try_exact(up, &segments[super_count..]) {
                    return Some(id);
                }
            }
            None
        }
        first => {
            if let Some(ws_src) = rust_crates.get(first) {
                if let Some(id) = try_exact(ws_src, &segments[1..]) {
                    return Some(id);
                }
            }
            if let Some(ref sub_dir) = rust2018_submod_dir {
                if let Some(id) = try_exact(sub_dir, &segments) {
                    return Some(id);
                }
            }
            try_exact(src_dir, &segments).or_else(|| try_exact(&crate_src, &segments))
        }
    }
}

/// Follow TS/JS barrel re-exports (`export * from './...'`, `export { Foo as Bar } from './...'`)
/// up to depth 6 using memoized BFS so cross-package imports link straight to defining symbols.
fn resolve_through_barrels<'a>(
    start_fid: i64,
    sym_name: &'a str,
    syms_by_file_name: &SymsByFileName,
    barrel_star: &HashMap<i64, Vec<i64>>,
    barrel_named: &'a BarrelNamed,
    cache: &mut BarrelCache,
) -> Option<(i64, i64)> {
    // Fast path: direct non-method value symbol in `start_fid` at depth 0 (avoids BFS and cache churn).
    if let Some(list) = syms_by_file_name.get(&(start_fid, sym_name)) {
        if let Some(s) = list.iter().find(|s| {
            !matches!(
                s.kind,
                SymbolKind::Method | SymbolKind::TypeAlias | SymbolKind::Interface
            )
        }) {
            return Some((start_fid, s.id));
        }
    }
    if let Some(&hit) = cache.get(&start_fid).and_then(|m| m.get(sym_name)) {
        return hit;
    }

    let mut visited: HashSet<(i64, &'a str)> = HashSet::new();
    let mut queue: std::collections::VecDeque<(i64, &'a str, usize)> =
        std::collections::VecDeque::new();
    visited.insert((start_fid, sym_name));
    queue.push_back((start_fid, sym_name, 0));

    let mut found: Option<(i64, i64)> = None;
    let mut found_depth: Option<usize> = None;
    while let Some((fid, name, depth)) = queue.pop_front() {
        if let Some(fd) = found_depth {
            if depth > fd {
                break;
            }
        }
        if let Some(list) = syms_by_file_name.get(&(fid, name)) {
            // Barrel / module exports target top-level value symbols (`Function | Class | Constant | Enum`)
            // over `TypeAlias | Interface` (e.g. NestJS exporting both `function Injectable` and `type Injectable`)
            // and never `Type::method` when a free symbol exists!
            let value_sym = list.iter().find(|s| {
                !matches!(
                    s.kind,
                    SymbolKind::Method | SymbolKind::TypeAlias | SymbolKind::Interface
                )
            });
            let non_method_sym = list.iter().find(|s| s.kind != SymbolKind::Method);
            if let Some(s) = value_sym {
                found = Some((fid, s.id));
                break;
            } else if found.is_none() {
                if let Some(s) = non_method_sym.or_else(|| list.first()) {
                    found = Some((fid, s.id));
                    found_depth = Some(depth);
                }
            }
        }
        if depth >= 6 {
            continue;
        }
        if let Some((next_fid, orig_name)) = barrel_named.get(&fid).and_then(|m| m.get(name)) {
            let next_name = orig_name;
            if visited.insert((next_fid, next_name)) {
                queue.push_back((next_fid, next_name, depth + 1));
            }
        }
        if let Some(star_targets) = barrel_star.get(&fid) {
            for &next_fid in star_targets {
                if visited.insert((next_fid, name)) {
                    queue.push_back((next_fid, name, depth + 1));
                }
            }
        }
    }

    cache
        .entry(start_fid)
        .or_default()
        .insert(sym_name.to_string(), found);
    found
}

fn is_python_stdlib_top_module(name: &str) -> bool {
    matches!(
        name,
        "abc"
            | "argparse"
            | "array"
            | "ast"
            | "asyncio"
            | "base64"
            | "bisect"
            | "builtins"
            | "calendar"
            | "cmath"
            | "codecs"
            | "collections"
            | "concurrent"
            | "configparser"
            | "contextlib"
            | "contextvars"
            | "copy"
            | "csv"
            | "ctypes"
            | "dataclasses"
            | "datetime"
            | "decimal"
            | "difflib"
            | "dis"
            | "doctest"
            | "email"
            | "enum"
            | "errno"
            | "fnmatch"
            | "fractions"
            | "functools"
            | "gc"
            | "glob"
            | "gzip"
            | "hashlib"
            | "heapq"
            | "hmac"
            | "html"
            | "http"
            | "importlib"
            | "inspect"
            | "io"
            | "ipaddress"
            | "itertools"
            | "json"
            | "linecache"
            | "locale"
            | "logging"
            | "math"
            | "mimetypes"
            | "multiprocessing"
            | "numbers"
            | "operator"
            | "os"
            | "pathlib"
            | "pdb"
            | "pickle"
            | "pkgutil"
            | "platform"
            | "pprint"
            | "queue"
            | "random"
            | "re"
            | "reprlib"
            | "runpy"
            | "sched"
            | "secrets"
            | "selectors"
            | "shlex"
            | "shutil"
            | "signal"
            | "site"
            | "socket"
            | "sqlite3"
            | "ssl"
            | "stat"
            | "statistics"
            | "string"
            | "struct"
            | "subprocess"
            | "sys"
            | "tarfile"
            | "tempfile"
            | "textwrap"
            | "threading"
            | "time"
            | "timeit"
            | "tokenize"
            | "tomllib"
            | "traceback"
            | "types"
            | "typing"
            | "unittest"
            | "urllib"
            | "uuid"
            | "warnings"
            | "weakref"
            | "xml"
            | "zipfile"
            | "zlib"
            | "zoneinfo"
    )
}

/// Resolve Python `from pkg import submod` / `from . import submod` to an actual submodule file
/// (`pkg/submod.py` or `pkg/submod/__init__.py`) when one exists in the repo.
fn resolve_py_submodule(
    src_file: &FileRecord,
    raw_module: &str,
    imported_name: &str,
    path_to_id: &HashMap<&str, i64>,
    py_roots: &[String],
    all_path_segments: &HashSet<&str>,
) -> Option<i64> {
    let raw = raw_module.trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty()
        || imported_name.is_empty()
        || imported_name == "*"
        || !all_path_segments.contains(imported_name)
    {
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
    let first_seg = raw.split('.').next().unwrap_or(raw);
    if !all_path_segments.contains(first_seg) {
        return None;
    }
    let base = format!("{}/{}", raw.replace('.', "/"), imported_name);
    // Nearest enclosing py_roots first (`py_roots` is pre-sorted by descending length!)
    for root in py_roots.iter().filter(|r| {
        src_file.path.starts_with(r.as_str())
            && src_file.path.as_bytes().get(r.len()) == Some(&b'/')
    }) {
        if let Some(id) = try_match_file(&format!("{}/{}", root, base), path_to_id) {
            return Some(id);
        }
    }
    // Walk up ancestor directories of `src_file`
    let mut cur = src_dir;
    while !cur.is_empty() {
        if let Some(id) = try_match_file(&format!("{}/{}", cur, base), path_to_id) {
            return Some(id);
        }
        if let Some(id) = try_match_file(&format!("{}/src/{}", cur, base), path_to_id) {
            return Some(id);
        }
        cur = parent_dir(cur);
    }
    if let Some(id) = try_match_file(&base, path_to_id) {
        return Some(id);
    }
    let mut other_roots: Vec<&String> = py_roots.iter().collect();
    other_roots.sort_by(|a, b| {
        common_dir_prefix_len(&src_file.path, b).cmp(&common_dir_prefix_len(&src_file.path, a))
    });
    for root in other_roots {
        if let Some(id) = try_match_file(&format!("{}/{}", root, base), path_to_id) {
            return Some(id);
        }
    }
    None
}

/// Walk class inheritance ancestors (`supertypes_by_class`) via BFS up to depth 6 to resolve
/// inherited `self.method()`, `cls.method()`, and `super().method()` calls without sibling cross-wiring.
/// Where a receiver type came from. Only `Guess` (a name unique in the whole repo, but not
/// declared on the caller's class, its ancestors, its file or its imports) may be wrong, so a
/// guessed type never vetoes the later by-name rules when it lacks the called method.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TySource {
    Hierarchy,
    Scoped,
    Guess,
}

/// Field and method-return types for receivers (`$this->compiler`, `self.store()`), shared by
/// every typed-receiver rule. Each lookup tries the caller's class, then its ancestors, then a
/// name declared only once in the file and its imports, then a name unique in the repo.
struct RecvTypes<'m, 'a> {
    field_type_by_owner: &'m HashMap<(&'a str, &'a str), &'a str>,
    /// Keys of `field_type_by_owner` whose short owner name has more than one type.
    field_owner_conflicts: &'m HashSet<(&'a str, &'a str)>,
    field_types_by_name: &'m HashMap<&'a str, Vec<(i64, &'a str)>>,
    fn_return_type_by_owner: &'m HashMap<(&'a str, &'a str), &'a str>,
    fn_return_owner_conflicts: &'m HashSet<(&'a str, &'a str)>,
    fn_return_types_by_name: &'m HashMap<&'a str, Vec<(i64, &'a str)>>,
    /// Supertypes per class definition, by short name: `(file, qualified name, bases)`.
    class_bases: &'m HashMap<&'a str, Vec<(i64, &'a str, Vec<&'a str>)>>,
    file_id: i64,
    file_imports: Option<&'m HashSet<i64>>,
    /// A type found by name alone is only a guess: PHP receivers drop `$`, so a local `$table`
    /// reads like the property `$this->table`, and chained calls (`->from()->where()`) are not
    /// marked as calls.
    names_are_guesses: bool,
    language: Language,
    /// The files, in a repo with languages that can't call each other.
    mixed_files: Option<&'m HashMap<i64, &'a FileRecord>>,
    anc_cache: std::cell::RefCell<HashMap<String, Vec<&'a str>>>,
}

impl<'m, 'a> RecvTypes<'m, 'a> {
    /// Whether a declaration in `file_id` says nothing about names here: a Rust field `runner`
    /// is not the type of a TypeScript `x.runner`.
    fn foreign(&self, file_id: i64) -> bool {
        self.mixed_files
            .and_then(|files| files.get(&file_id))
            .is_some_and(|f| !languages_compatible(self.language, f.language))
    }

    /// `owner.name` declared on `owner` (exact, then its short name) or its nearest ancestor.
    /// Owner keys are short names, which classes in different files can share (`AsList` nested
    /// in three files): the caller's class prefers the type declared in its own file, and an
    /// ancestor whose key has several types is skipped.
    fn in_hierarchy(
        &self,
        by_owner: &HashMap<(&'a str, &'a str), &'a str>,
        conflicts: &HashSet<(&'a str, &'a str)>,
        by_name: Option<&Vec<(i64, &'a str)>>,
        owner: &str,
        name: &str,
    ) -> Option<&'a str> {
        let in_this_file = || {
            let mut types = by_name?.iter().filter(|(fid, _)| *fid == self.file_id).map(|(_, t)| *t);
            let first = types.next()?;
            types.all(|t| t == first).then_some(first)
        };
        if let Some(t) = by_owner.get(&(owner, name)) {
            return Some(if conflicts.contains(&(owner, name)) {
                in_this_file().unwrap_or(*t)
            } else {
                *t
            });
        }
        let short = owner.rsplit_cc().next().unwrap_or(owner);
        let short = short.rsplit('.').next().unwrap_or(short);
        // A nested class (`Multimaps::AsMap::EntrySet`) is keyed by its short name, which other
        // files' classes share: take only a type declared in the caller's own file.
        if short != owner && by_owner.contains_key(&(short, name)) {
            if let Some(t) = in_this_file() {
                return Some(t);
            }
        }
        // The ancestors in walk order depend only on the owner: computed once per owner per file.
        let hit = |list: &[&'a str]| {
            list.iter()
                .find_map(|b| by_owner.get(&(*b, name)).filter(|_| !conflicts.contains(&(*b, name))).copied())
        };
        if let Some(list) = self.anc_cache.borrow().get(owner) {
            return hit(list);
        }
        let mut list: Vec<&'a str> = Vec::new();
        if self.bases(short, Some(owner)).is_some_and(|b| !b.is_empty()) {
            let mut q: std::collections::VecDeque<(&str, usize)> = std::collections::VecDeque::new();
            q.push_back((short, 0));
            while let Some((cur, depth)) = q.pop_front() {
                if depth >= 6 {
                    continue;
                }
                let qname = (depth == 0).then_some(owner);
                for b in self.bases(cur, qname).into_iter().flatten() {
                    if *b == short || list.contains(b) {
                        continue;
                    }
                    list.push(*b);
                    q.push_back((*b, depth + 1));
                }
            }
        }
        let r = hit(&list);
        self.anc_cache.borrow_mut().insert(owner.to_string(), list);
        r
    }

    /// Supertypes of the class `short`, when it names one class: the caller's own (`qname` in
    /// this file, else the only `short` here), else the only `short` in this file and its
    /// imports, else the only one in the repo. Many classes share a short name (`EntrySet`).
    fn bases(&self, short: &str, qname: Option<&str>) -> Option<&'m Vec<&'a str>> {
        let defs = self.class_bases.get(short)?;
        if let Some(q) = qname {
            if let Some(d) = defs.iter().find(|d| d.0 == self.file_id && d.1 == q) {
                return Some(&d.2);
            }
        }
        fn only<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
            match (it.next(), it.next()) {
                (Some(d), None) => Some(d),
                _ => None,
            }
        }
        only(defs.iter().filter(|d| d.0 == self.file_id))
            .or_else(|| {
                let imps = self.file_imports?;
                only(defs.iter().filter(|d| d.0 == self.file_id || imps.contains(&d.0)))
            })
            .or_else(|| only(defs.iter().filter(|d| !self.foreign(d.0))))
            .map(|d| &d.2)
    }

    /// A type for `name` from the by-name list: the only one declared in the file or its imports
    /// (`Scoped`), else the only one in the repo (`Guess`).
    fn by_name(&self, cands: Option<&Vec<(i64, &'a str)>>) -> Option<(&'a str, TySource)> {
        let cands = cands?;
        let mut scoped: Option<&str> = None;
        let mut scoped_many = false;
        let mut first: Option<&str> = None;
        let mut many = false;
        for (fid, ty) in cands {
            if self.foreign(*fid) {
                continue;
            }
            match first {
                None => first = Some(ty),
                Some(f) if f != *ty => many = true,
                _ => {}
            }
            if *fid == self.file_id || self.file_imports.is_some_and(|imps| imps.contains(fid)) {
                match scoped {
                    None => scoped = Some(ty),
                    Some(s) if s != *ty => scoped_many = true,
                    _ => {}
                }
            }
        }
        match (scoped, scoped_many, first, many) {
            (Some(s), false, _, _) if self.names_are_guesses => Some((s, TySource::Guess)),
            (Some(s), false, _, _) => Some((s, TySource::Scoped)),
            (_, _, Some(f), false) => Some((f, TySource::Guess)),
            _ => None,
        }
    }

    fn field(&self, owner: Option<&str>, name: &str) -> Option<(&'a str, TySource)> {
        let cands = self.field_types_by_name.get(name);
        owner
            .and_then(|o| {
                self.in_hierarchy(self.field_type_by_owner, self.field_owner_conflicts, cands, o, name)
            })
            .map(|t| (t, TySource::Hierarchy))
            .or_else(|| self.by_name(cands))
    }

    /// The type at the end of `Type::start.next.last`: what `last` returns on what `next` returns.
    fn chain(&self, chain: &'a str) -> Option<&'a str> {
        let returned = |owner: &str, name: &str| {
            let cands = self.fn_return_types_by_name.get(name);
            self.in_hierarchy(self.fn_return_type_by_owner, self.fn_return_owner_conflicts, cands, owner, name)
        };
        let (start, steps) = chain.split_once('.')?;
        let (class, start) = start.split_once("::")?;
        // A function whose return type is not known builds its own type.
        let first = returned(class, start).unwrap_or(class);
        steps.split('.').try_fold(first, |ty, step| returned(ty, step))
    }

    fn ret(&self, owner: Option<&str>, name: &str) -> Option<(&'a str, TySource)> {
        let cands = self.fn_return_types_by_name.get(name);
        owner
            .and_then(|o| {
                self.in_hierarchy(self.fn_return_type_by_owner, self.fn_return_owner_conflicts, cands, o, name)
            })
            .map(|t| (t, TySource::Hierarchy))
            .or_else(|| self.by_name(cands))
    }

    /// The type of a receiver named `name`: a property (`$this->compiler`) or a method's return
    /// value. A receiver marked as a call (`$this->compiler()`) is never a property; an unmarked
    /// one may still be a call (`$a->b()->c()`). Types on the caller's class and its ancestors
    /// win over file-scoped names, which win over repo-wide guesses; at a tie the property wins.
    fn receiver(&self, owner: Option<&str>, name: &str, is_call: bool) -> Option<(&'a str, TySource)> {
        let field = if is_call { None } else { self.field(owner, name) };
        let ret = self.ret(owner, name);
        match (field, ret) {
            (Some(f), Some(r)) => Some(if r.1 == TySource::Hierarchy && f.1 != TySource::Hierarchy
                || r.1 == TySource::Scoped && f.1 == TySource::Guess
            {
                r
            } else {
                f
            }),
            (f, r) => f.or(r),
        }
    }
}

fn resolve_in_ancestors<'a>(
    owner: &str,
    callee_name: &str,
    src_file_id: i64,
    file_imports: Option<&HashSet<i64>>,
    supertypes_by_class: &HashMap<&str, Vec<&str>>,
    class_bases: &HashMap<&str, Vec<(i64, &str, Vec<&str>)>>,
    syms_by_type_method: &SymsByTypeMethod<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Vec<&'a ResolverSymbol> {
    let owner_short = owner
        .rsplit_cc()
        .next()
        .unwrap_or(owner)
        .rsplit('.')
        .next()
        .unwrap_or(owner);
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<(String, usize)> = std::collections::VecDeque::new();
    visited.insert(owner_short.to_string());
    // Start from the owner's own class when it can be pinned down: exact (file, qname), else the
    // only same-named class in the caller's file, else the only one among its imported files.
    let own_bases: Option<&Vec<&str>> = class_bases.get(owner_short).and_then(|defs| {
        if let Some(d) = defs.iter().find(|d| d.0 == src_file_id && d.1 == owner) {
            return Some(&d.2);
        }
        let mut in_src = defs.iter().filter(|d| d.0 == src_file_id);
        if let (Some(d), None) = (in_src.next(), in_src.next()) {
            return Some(&d.2);
        }
        let imps = file_imports?;
        let mut imported = defs.iter().filter(|d| imps.contains(&d.0));
        match (imported.next(), imported.next()) {
            (Some(d), None) => Some(&d.2),
            _ => None,
        }
    });
    if let Some(parents) = own_bases.or_else(|| supertypes_by_class.get(owner_short)) {
        for p in parents {
            if visited.insert(p.to_string()) {
                queue.push_back((p.to_string(), 1));
            }
        }
    }

    while let Some((anc, depth)) = queue.pop_front() {
        if let Some(list) = syms_by_type_method.get(&(anc.as_str(), callee_name)) {
            let scoped: Vec<&'a ResolverSymbol> = list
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
            let prod: Vec<&'a ResolverSymbol> = list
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
                return list.to_vec();
            }
        }
        if depth < 6 {
            if let Some(parents) = supertypes_by_class.get(anc.as_str()) {
                for p in parents {
                    if visited.insert(p.to_string()) {
                        queue.push_back((p.to_string(), depth + 1));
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
    go_pkg_files_by_dir: &HashMap<&str, Vec<i64>>,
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
pub(crate) fn extract_signature_return_type(sig: &str) -> Option<String> {
    let trimmed_sig = sig.trim();
    let is_go_sig = trimmed_sig.starts_with("func ");
    let is_py_sig = trimmed_sig.starts_with("def ") || trimmed_sig.contains(" def ");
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
            .trim_start_lit("[]")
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
        let trimmed = if is_py_sig { trimmed.trim_matches(['"', '\'']) } else { trimmed };
        let (open, close) = if is_py_sig { ('[', ']') } else { ('<', '>') };
        if let Some(lt) = trimmed.find(open) {
            let outer = trimmed[..lt].trim().rsplit_cc().next().unwrap_or("");
            // `Ref<'_, T>`: other languages have a `Ref<T>` of their own.
            let has_lifetime = trimmed[lt + 1..].trim_start().starts_with('\'');
            // Python: a method is never called on the generator itself, but on what a fixture or
            // a context manager declared this way yields.
            let yields = is_py_sig && matches!(outer, "Generator" | "Iterator" | "AsyncGenerator" | "AsyncIterator");
            if yields || (outer == "Ref" && has_lifetime) || matches!(
                outer,
                "Result"
                    | "Option"
                    | "Arc"
                    | "Rc"
                    | "Box"
                    | "Pin"
                    | "MutexGuard"
                    | "RwLockReadGuard"
                    | "RwLockWriteGuard"
                    | "RefMut"
                    | "Promise"
                    | "Optional"
                    | "Cow"
            ) {
                if let Some(gt) = trimmed.rfind(close) {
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
                    cur = if has_lifetime {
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
        .rsplit_cc()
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

/// `true` unless the `@destr:` payload is an array element (`[]<name><-<fn>`) whose source hook the
/// current file does not declare (or that has no recorded hook).
fn destr_value_ref_allowed(payload: &str, file_declares: impl Fn(&str) -> bool) -> bool {
    let (key, hint) = split_destr_tag(payload);
    if !key.starts_with(crate::parser::TS_ARRAY_ELEM_MARK) {
        return true;
    }
    hint.is_some_and(file_declares)
}

/// Declarations named by a key destructured from a SAME-FILE factory call. `names` is the key first,
/// then the local name (`{ wrapper: EditorWrapper } = createWrapper()` returns `EditorWrapper`).
/// - The factory `hint` is a function of this file: only declarations INSIDE its body count, so
///   `const { Example } = await setupForm()` picks the `Example` declared in `setupForm`, not one of
///   14 same-named helpers elsewhere in the file (at most 3 hits).
/// - The factory is called but is neither a symbol of this file nor imported (a parse error dropped
///   it): a single same-file top-level declaration of that name is what it returns.
fn same_file_factory_hits<'a>(
    file_id: i64,
    names: &[&str],
    hint: Option<&str>,
    hint_known_elsewhere: bool,
    src_sym_id: Option<i64>,
    syms_by_file_name: &SymsByFileName<'a>,
    nested_by_file: &SymsByFile<'a>,
) -> Vec<&'a ResolverSymbol> {
    let Some(h) = hint else {
        return Vec::new();
    };
    // A test file indexes the factory's local `Wrapper` as the non-escaping `@nested`
    // `createWrapper::Wrapper`, which only this rule reaches.
    if let Some(nested) = nested_by_file.get(&file_id) {
        for name in names {
            let hits: Vec<&ResolverSymbol> = nested
                .iter()
                .copied()
                .filter(|s| {
                    s.name() == *name
                        && Some(s.id) != src_sym_id
                        && s.qualified_name().strip_suffix(*name).and_then(|o| o.strip_suffix("::")) == Some(h)
                })
                .collect();
            if hits.len() == 1 {
                return hits;
            }
        }
    }
    let decl = |s: &&ResolverSymbol| {
        matches!(s.kind, SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant)
            && Some(s.id) != src_sym_id
    };
    let factories: Vec<&ResolverSymbol> = syms_by_file_name
        .get(&(file_id, h))
        .map(|l| l.iter().copied().filter(|s| s.kind == SymbolKind::Function).collect())
        .unwrap_or_default();
    for name in names {
        if !factories.is_empty() {
            let hits: Vec<&ResolverSymbol> = syms_by_file_name
                .get(&(file_id, *name))
                .map(|l| {
                    l.iter()
                        .copied()
                        .filter(decl)
                        .filter(|s| {
                            factories.iter().any(|f| {
                                f.id != s.id && s.start_line > f.start_line && s.end_line <= f.end_line
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !hits.is_empty() && hits.len() <= 3 {
                return hits;
            }
        } else if !hint_known_elsewhere {
            let hits: Vec<&ResolverSymbol> = syms_by_file_name
                .get(&(file_id, *name))
                .map(|l| {
                    l.iter()
                        .copied()
                        .filter(decl)
                        .filter(|s| !s.qualified_name().contains("::"))
                        .collect()
                })
                .unwrap_or_default();
            if hits.len() == 1 {
                return hits;
            }
        }
    }
    Vec::new()
}

/// Split the payload of a `@destr:` binding tag into the destructured key and, when recorded, the
/// plain function the value came from (`mutate<-useSave` -> (`mutate`, Some(`useSave`))).
fn split_destr_tag(payload: &str) -> (&str, Option<&str>) {
    match payload.split_once("<-") {
        Some((k, h)) => (k, Some(h)),
        None => (payload, None),
    }
}
