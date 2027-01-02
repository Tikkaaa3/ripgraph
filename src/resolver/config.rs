//! What the project files of a repo declare: TypeScript paths, Rust workspaces, Python and Go roots.

use super::*;

#[derive(Default, Clone)]
pub(super) struct DirTsConfig {
    /// Repo-relative normalized baseUrl (if set in this config or its `extends` chain).
    /// Empty string `""` means repo root; `Some("apps/web")` means `apps/web`.
    pub(super) base_url: Option<String>,
    /// alias prefix (without trailing `*`) -> list of repo-relative target prefixes (without trailing `*`),
    /// sorted longest-prefix-first.
    pub(super) paths: Vec<(String, Vec<String>)>,
}

#[derive(Default)]
pub(super) struct TsConfigPaths {
    /// Config directory (repo-relative, `""` for repo root) -> resolved `DirTsConfig`
    pub(super) by_dir: HashMap<String, DirTsConfig>,
    /// Monorepo workspace package aliases `(prefix, Vec<target_prefix>)`, longest-prefix-first
    pub(super) workspace_paths: Vec<(String, Vec<String>)>,
    /// The names of the packages in the repo.
    pub(super) packages: HashSet<String>,
    /// The files that `require('..')` can mean, by the folder with the `package.json`.
    pub(super) folder_mains: HashMap<String, Vec<String>>,
}

impl TsConfigPaths {
    /// A package names the files that its build makes (`build/three.webgpu.js`). When none is where
    /// `pkg_build_target_to_src` looks, the source is the file below `src/` with that name in any
    /// case (`src/Three.WebGPU.js`), without the word for the kind of build (`three.module.js`).
    pub(super) fn find_sources(&mut self, files: &[FileRecord]) {
        fn key(path: &str) -> String {
            let mut stem = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
            for ext in [".js", ".mjs", ".cjs", ".jsx", ".ts", ".mts", ".cts", ".tsx"] {
                if let Some(cut) = stem.strip_suffix(ext).map(str::len) {
                    stem.truncate(cut);
                    break;
                }
            }
            for kind in [".min", ".module", ".esm", ".cjs", ".umd", ".development", ".production"] {
                if let Some(cut) = stem.strip_suffix(kind).map(str::len) {
                    stem.truncate(cut);
                }
            }
            stem
        }
        let built = |target: &str| {
            let (dir, name) = target.rsplit_once('/')?;
            (!name.is_empty() && (dir == "src" || dir.ends_with("/src"))).then(|| (dir.to_string(), key(name)))
        };
        let mut sources: HashMap<(String, String), Vec<&str>> = HashMap::new();
        for target in self.workspace_paths.iter().flat_map(|(_, targets)| targets) {
            if let Some(wanted) = built(target) {
                sources.entry(wanted).or_default();
            }
        }
        let dirs: HashSet<String> = sources.keys().map(|(dir, _)| dir.clone()).collect();
        for f in files.iter().filter(|f| f.language.is_js()) {
            for (at, _) in f.path.match_indices("src/").filter(|(at, _)| *at == 0 || f.path.as_bytes()[at - 1] == b'/') {
                let dir = &f.path[..at + 3];
                if dirs.contains(dir) {
                    if let Some(found) = sources.get_mut(&(dir.to_string(), key(&f.path))) {
                        found.push(&f.path);
                    }
                }
            }
        }
        for (_, targets) in &mut self.workspace_paths {
            let mut at = 0;
            while at < targets.len() {
                let found = built(&targets[at]).and_then(|wanted| sources.get(&wanted));
                at += 1;
                // The one nearest to `src/`. Two there leave it open.
                let depth = |path: &&&str| path.matches('/').count();
                let Some(first) = found.and_then(|all| all.iter().min_by_key(depth)) else { continue };
                let nearest = found.into_iter().flatten().filter(|path| depth(path) == depth(&first)).count();
                if nearest == 1 && !targets.iter().any(|t| t == first) {
                    targets.insert(at, first.to_string());
                    at += 1;
                }
            }
        }
    }
}

/// Strip `//` and `/* */` comments AND trailing commas outside string literals so JSONC
/// `tsconfig.json` / `jsconfig.json` files parse reliably with `serde_json`.
pub(super) fn strip_json_comments(input: &str) -> String {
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

#[derive(Debug, Clone)]
pub struct ConfigScan {
    pub files: Vec<(PathBuf, String)>,
    pub fingerprint: String,
}

pub(super) static CONFIG_SCAN_CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<ConfigScan>>>> = OnceLock::new();

pub(super) fn config_cache() -> &'static Mutex<HashMap<PathBuf, Arc<ConfigScan>>> {
    CONFIG_SCAN_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn compute_config_fingerprint_from_files(files: &[(PathBuf, String)]) -> String {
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

pub(super) fn walk_repo_config_files(repo_root: &Path) -> Vec<(PathBuf, String)> {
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
pub(super) fn join_ts_target_prefix(base_dir: &str, raw_target: &str) -> String {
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
pub(super) fn collect_pkg_export_targets(val: &serde_json::Value, out: &mut Vec<String>) {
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
pub(super) fn pkg_build_target_to_src(raw: &str) -> Option<String> {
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

pub(super) fn common_dir_prefix_len(a: &str, b: &str) -> usize {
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
pub(super) fn parse_tsconfig_chain(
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

/// The file that Node opens for the folder `dir`: the `main` of its `package.json`, and the source of a built one.
pub(crate) fn folder_mains(dir: &str, manifest: &serde_json::Value) -> Vec<String> {
    let Some(main) = manifest.get("main").and_then(|main| main.as_str()).map(str::trim).filter(|main| !main.is_empty()) else { return Vec::new() };
    let source = pkg_build_target_to_src(main);
    [Some(main), source.as_deref()].into_iter().flatten().map(|file| join_ts_target_prefix(dir, file)).filter(|file| !file.is_empty()).collect()
}

pub(super) fn load_tsconfig_paths(repo_root: &Path, cfg_scan: &ConfigScan) -> TsConfigPaths {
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
        // Empty for the manifest of the repo itself, whose tests and examples import it by name.
        let rel_base = parent_dir(rel);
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
        let mains = folder_mains(rel_base, &val);
        if !mains.is_empty() {
            cfg.folder_mains.insert(rel_base.to_string(), mains);
        }
        let Some(pkg_name) = val.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let pkg_name = pkg_name.trim();
        if pkg_name.is_empty() {
            continue;
        }
        cfg.packages.insert(pkg_name.to_string());
        if !rel_base.is_empty() {
            pkg_dir_by_name
                .entry(pkg_name.to_string())
                .or_default()
                .push(rel_base.to_string());
        }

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
        let below = |path: &str| if rel_base.is_empty() { path.to_string() } else { format!("{rel_base}/{path}") };
        push_ws(sub_prefix.clone(), below("src/"));
        push_ws(sub_prefix, below(""));
        push_ws(pkg_name.to_string(), below("src/index"));
        push_ws(pkg_name.to_string(), below("index"));
        push_ws(pkg_name.to_string(), below("src"));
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

/// Cargo workspace crate map + compiler-enforced transitive crate reachability graph.
/// Built directly from workspace `Cargo.toml` files (`[dependencies]` / `[dev-dependencies]`)
/// so heuristic cross-crate resolution can NEVER emit impossible edges (e.g. leaf `model` -> `calendar`).
pub(super) struct RustWorkspaceGraph {
    /// crate name (`my-crate`, `my_crate`, and dir name) -> repo-relative `src` dir (`"crates/core/src"`)
    pub(super) crates: HashMap<String, String>,
    /// known crate root prefixes (`"crates/core"`, `""` for root crate), sorted longest-first
    pub(super) crate_prefixes: Vec<String>,
    /// crate root prefix -> transitively reachable crate root prefixes for production code
    pub(super) prod_reachable: HashMap<String, HashSet<String>>,
    /// crate root prefix -> transitively reachable crate root prefixes for test code
    pub(super) test_reachable: HashMap<String, HashSet<String>>,
}

impl RustWorkspaceGraph {
    pub(super) fn crate_prefix_of<'a>(&'a self, path: &str) -> Option<&'a str> {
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
    pub(super) fn same_target_or_lib(&self, impl_path: &str, caller_path: &str) -> bool {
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
    pub(super) fn can_reach(&self, src_path: &str, dst_path: &str, src_is_test: bool) -> bool {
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
pub(super) fn load_rust_workspace_graph(repo_root: &Path) -> RustWorkspaceGraph {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut name_to_prefix: HashMap<String, String> = HashMap::new();
    let mut raw_prod_deps: HashMap<String, Vec<String>> = HashMap::new();
    let mut raw_dev_deps: HashMap<String, Vec<String>> = HashMap::new();
    let mut crate_prefixes: Vec<String> = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CargoSec {
        Other,
        Package,
        Lib,
        Deps,
        DevDeps,
    }
    /// What a `Cargo.toml` says of its crate.
    #[derive(Default)]
    struct Manifest {
        /// The name of the package, then that of `[lib]`.
        names: Vec<String>,
        /// `[lib] path`
        lib_path: Option<String>,
        deps: Vec<String>,
        dev_deps: Vec<String>,
    }
    fn quoted(value: &str) -> Option<String> {
        let value = value.split('#').next().unwrap_or(value).trim().trim_matches(['"', '\'']).trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    let parse_cargo_toml = |cargo_path: &Path| -> Option<Manifest> {
        let raw = fs::read_to_string(cargo_path).ok()?;
        let mut pkg_name: Option<String> = None;
        let mut lib_name: Option<String> = None;
        let mut lib_path: Option<String> = None;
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
                } else if header == "lib" {
                    sec = CargoSec::Lib;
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
                                pkg_name = quoted(val);
                            }
                        }
                    }
                }
                CargoSec::Lib => match trimmed.split_once('=').map(|(key, val)| (key.trim(), val)) {
                    Some(("name", val)) => lib_name = quoted(val),
                    Some(("path", val)) => lib_path = quoted(val),
                    _ => {}
                },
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
        Some(Manifest { names: pkg_name.into_iter().chain(lib_name).collect(), lib_path, deps, dev_deps })
    };

    let mut register = |crate_dir: &Path, crate_prefix: String| {
        let cargo_toml = crate_dir.join("Cargo.toml");
        if crate_prefixes.contains(&crate_prefix) || !cargo_toml.is_file() {
            return;
        }
        if let Some(Manifest { names, lib_path, deps, dev_deps }) = parse_cargo_toml(&cargo_toml) {
            // The folder of the library's `lib.rs`: `src`, or what `[lib] path` says.
            let lib_dir = match lib_path.as_deref() {
                Some(path) if crate_dir.join(path).is_file() => path.rsplit_once('/').map_or("", |(dir, _)| dir),
                _ if crate_dir.join("src").is_dir() => "src",
                _ => return,
            };
            let rel_src = [crate_prefix.as_str(), lib_dir].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/");
            for name in names {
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
            crate_prefixes.push(crate_prefix.clone());
            raw_prod_deps.entry(crate_prefix.clone()).or_default().extend(deps);
            raw_dev_deps.entry(crate_prefix).or_default().extend(dev_deps);
        }
    };

    if repo_root.join("src").is_dir() {
        register(repo_root, String::new());
    }

    for parent in ["crates", "packages", "libs", "apps", "modules"] {
        let dir_path = repo_root.join(parent);
        let Ok(entries) = fs::read_dir(&dir_path) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()).filter(|_| p.is_dir()) {
                register(&p, format!("{parent}/{fname}"));
            }
        }
    }

    if let Ok(entries) = fs::read_dir(repo_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()).filter(|_| p.is_dir()) {
                if !matches!(fname, "target" | ".git" | ".ripgraph") {
                    register(&p, fname.to_string());
                }
            }
        }
    }

    // `[workspace] members = ["credential/*", "benches/benchsuite"]`
    let members = fs::read_to_string(repo_root.join("Cargo.toml")).unwrap_or_default();
    let members = members.split_once("[workspace]").and_then(|(_, rest)| {
        let list = rest.split("\n[").next()?.split("\n").skip_while(|line| !line.trim_start().starts_with("members")).collect::<Vec<_>>().join("\n");
        Some(list.split_once('[')?.1.split(']').next()?.to_string())
    });
    for member in members.iter().flat_map(|list| list.split(['"', '\'']).skip(1).step_by(2)) {
        let member = member.trim_start_matches("./").trim_end_matches('/');
        match member.strip_suffix("/*") {
            Some(parent) => {
                let entries = fs::read_dir(repo_root.join(parent)).into_iter().flatten().flatten();
                let mut entries: Vec<PathBuf> = entries.map(|entry| entry.path()).filter(|p| p.is_dir()).collect();
                entries.sort();
                for p in entries {
                    if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                        register(&p, format!("{parent}/{fname}"));
                    }
                }
            }
            None if !member.contains('*') && !member.contains("..") && !member.is_empty() && member != "." => {
                register(&repo_root.join(member), member.to_string());
            }
            None => {}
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
pub(super) fn load_python_source_roots(repo_root: &Path, cfg_scan: &ConfigScan) -> Vec<String> {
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

pub(super) fn persist_config_files_meta(store: &GraphStore, cfg_scan: &ConfigScan) {
    let rels: Vec<&str> = cfg_scan.files.iter().map(|(_, r)| r.as_str()).collect();
    if let Ok(json) = serde_json::to_string(&rels) {
        let _ = store.set_meta("config_files", &json);
    }
}

fn is_in_folder(path: &str, folder: &str) -> bool {
    folder.is_empty() || path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The Go modules of the project: the path that each `go.mod` gives to its folder. A file that is in none of them may be of
/// a project without any, where an import means the folder with its ending.
#[derive(Default)]
pub(crate) struct GoModules {
    /// The path and the folder, the longest path first.
    paths: Vec<(String, String)>,
    /// The folders that have a `go.mod`.
    folders: Vec<String>,
}

impl GoModules {
    pub(crate) fn load<'a>(config_files: impl Iterator<Item = (impl AsRef<Path>, &'a str)>) -> Self {
        let mut out = Self::default();
        let mut replaced = Vec::new();
        for (file, rel) in config_files {
            let Some(folder) = rel.strip_suffix("go.mod").filter(|f| f.is_empty() || f.ends_with('/')) else { continue };
            let folder = folder.trim_end_matches('/');
            out.folders.push(folder.to_owned());
            let text = fs::read_to_string(file).unwrap_or_default();
            for line in text.lines().map(|line| line.split("//").next().unwrap_or("").trim()) {
                let mut words = line.split_whitespace().map(|word| word.trim_matches(['"', '`']));
                if let Some((from, to)) = line.split_once("=>") {
                    // `replace corp.io/kit v1.2.0 => ../kit`
                    let from = from.trim().trim_start_lit("replace ").split_whitespace().next();
                    if let (Some(from), Some(to)) = (from, to.split_whitespace().next().filter(|to| to.starts_with('.'))) {
                        replaced.push((from.trim_matches('"').to_owned(), normalize_rel_path(&format!("{folder}/{to}"))));
                    }
                } else if words.next() == Some("module") {
                    out.paths.extend(words.next().map(|path| (path.trim_end_matches('/').to_owned(), folder.to_owned())));
                }
            }
        }
        out.paths.extend(replaced);
        out.paths.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
        out
    }

    /// The folders that an import can mean in a file of the folder `of`, the best first.
    pub(crate) fn folders<'m>(&'m self, of: &str, import: &'m str) -> impl Iterator<Item = Cow<'m, str>> {
        let import = import.trim().trim_matches('"').trim_end_matches('/');
        let of = of.to_owned();
        let is_in_module = self.folders.iter().any(|folder| is_in_folder(&of, folder));
        let in_modules = self.paths.iter().filter_map(move |(path, folder)| {
            let rest = import.strip_prefix(path.as_str())?;
            // Examples often have the same path. A file means its own module.
            if !is_in_folder(&of, folder) && self.paths.iter().any(|(p, f)| p == path && is_in_folder(&of, f)) {
                return None;
            }
            match (rest.strip_prefix('/'), folder.is_empty()) {
                (None, _) => rest.is_empty().then_some(Cow::Borrowed(folder.as_str())),
                (Some(rest), true) => Some(Cow::Borrowed(rest)),
                (Some(rest), false) => Some(Cow::Owned(format!("{folder}/{rest}"))),
            }
        });
        let endings = import.match_indices('/').filter(move |_| !is_in_module).map(move |(at, _)| Cow::Borrowed(&import[at + 1..]));
        in_modules.chain(endings)
    }
}
