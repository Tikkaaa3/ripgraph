use crate::model::StrCc as _;
use crate::model::{Language, SkippedSummary};
use crate::script;
use anyhow::Result;
use ignore::WalkBuilder;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".ripgraph",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    "vendor",
    "coverage",
    ".turbo",
    ".cache",
];

pub(crate) fn is_resolver_config_filename(fname: &str) -> bool {
    matches!(
        fname,
        "tsconfig.json"
            | "jsconfig.json"
            | "package.json"
            | "pyproject.toml"
            | "setup.cfg"
            | "Cargo.toml"
            | "go.mod"
    ) || (fname.starts_with("tsconfig.") && fname.ends_with(".json"))
}

/// Below one of these folders, `build`, `target` and `coverage` are packages like any other
/// (`src/main/java/org/apache/commons/io/build`); beside a project's own files they are its output.
const SOURCE_ROOTS: &[&str] = &["src", "test", "tests", "internal", "pkg", "cmd", "java", "kotlin"];

/// Does the index leave out folder `name` in `parent` (relative to the repo, `/` between folders)?
pub(crate) fn skips_dir(parent: &str, name: &str) -> bool {
    SKIP_DIRS.contains(&name)
        && !(matches!(name, "build" | "target" | "coverage")
            && parent.split('/').any(|dir| SOURCE_ROOTS.contains(&dir)))
}

/// Is this file (relative to the repo, `/` between folders) in a folder the index leaves out?
fn in_skipped_dir(rel: &str) -> bool {
    rel.match_indices('/').any(|(end, _)| {
        let (parent, name) = rel[..end].rsplit_once('/').unwrap_or(("", &rel[..end]));
        skips_dir(parent, name)
    })
}

/// `skips_dir` for an entry of a walk over `repo_root`.
pub(crate) fn walk_skips(repo_root: &Path, entry: &ignore::DirEntry) -> bool {
    if entry.depth() == 0 || !entry.file_type().is_some_and(|t| t.is_dir()) {
        return false;
    }
    let name = entry.file_name().to_string_lossy();
    if !SKIP_DIRS.contains(&name.as_ref()) {
        return false;
    }
    let parent = entry.path().parent().and_then(|p| p.strip_prefix(repo_root).ok());
    skips_dir(&parent.map_or(String::new(), |p| p.to_string_lossy().replace('\\', "/")), &name)
}

#[test]
fn build_folders_below_a_source_root_are_source() {
    assert!(in_skipped_dir("build/gen/A.java"));
    assert!(in_skipped_dir("app/build/generated/A.java"));
    assert!(in_skipped_dir("web/src/vendor/a.js"));
    assert!(in_skipped_dir("src/app/node_modules/x/src/a.js"));
    assert!(!in_skipped_dir("src/main/java/org/x/build/A.java"));
    assert!(!in_skipped_dir("internal/build/a.go"));
    assert!(!in_skipped_dir("src/build.rs"));
    assert!(!in_skipped_dir("build"));
}

// Each worker must retain its smallest paths, regardless of parallel traversal order.
// The global smallest paths are then guaranteed to be in the merged sample.
fn sample_unsupported(paths: &mut Vec<String>, path: String) {
    if path.is_empty() {
        return;
    }
    if let Err(pos) = paths.binary_search(&path) {
        if pos < SkippedSummary::MAX_SAMPLE_PATHS {
            paths.insert(pos, path);
            paths.truncate(SkippedSummary::MAX_SAMPLE_PATHS);
        }
    }
}

#[test]
fn unsupported_samples_keep_smallest_paths_even_when_seen_last() {
    let mut paths = Vec::new();
    for path in ["z", "y", "x", "w", "v", "a", "a", "u", ""] {
        sample_unsupported(&mut paths, path.to_owned());
    }
    assert_eq!(paths, ["a", "u", "v", "w", "x"]);
}

/// Walk the repository in parallel, returning `(source_files_with_stats, config_files, dir_stats)` in one pass.
/// `dir_stats` holds `(normalized_dir_rel, mtime_ns)` for every visited non-ignored directory (with
/// `""` for `repo_root`) so `ensure_synced` can detect added/deleted/renamed files via parallel stat.
#[allow(clippy::type_complexity)]
pub(crate) fn list_repo_files_with_stats_configs_and_dirs(
    repo_root: &Path,
) -> Result<(
    Vec<(PathBuf, String, i64, i64)>,
    Vec<(PathBuf, String)>,
    Vec<(String, i64)>,
    (usize, Vec<String>),
)> {
    use ignore::WalkState;
    use std::sync::Mutex;
    let files_acc: Mutex<Vec<(PathBuf, String, i64, i64)>> = Mutex::new(Vec::new());
    let configs_acc: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
    let dirs_acc: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());
    let unsup_acc: Mutex<(usize, Vec<String>)> = Mutex::new((0, Vec::new()));

    struct ThreadBuf<'a> {
        files: Vec<(PathBuf, String, i64, i64)>,
        configs: Vec<(PathBuf, String)>,
        dirs: Vec<(String, i64)>,
        unsup_count: usize,
        unsup_samples: Vec<String>,
        files_acc: &'a Mutex<Vec<(PathBuf, String, i64, i64)>>,
        configs_acc: &'a Mutex<Vec<(PathBuf, String)>>,
        dirs_acc: &'a Mutex<Vec<(String, i64)>>,
        unsup_acc: &'a Mutex<(usize, Vec<String>)>,
    }
    impl Drop for ThreadBuf<'_> {
        fn drop(&mut self) {
            if !self.files.is_empty() {
                if let Ok(mut g) = self.files_acc.lock() {
                    g.append(&mut self.files);
                }
            }
            if !self.configs.is_empty() {
                if let Ok(mut g) = self.configs_acc.lock() {
                    g.append(&mut self.configs);
                }
            }
            if !self.dirs.is_empty() {
                if let Ok(mut g) = self.dirs_acc.lock() {
                    g.append(&mut self.dirs);
                }
            }
            if self.unsup_count > 0 {
                if let Ok(mut g) = self.unsup_acc.lock() {
                    g.0 += self.unsup_count;
                    g.1.append(&mut self.unsup_samples);
                }
            }
        }
    }

    let threads = rayon::current_num_threads().clamp(1, 12);
    let root = repo_root.to_path_buf();
    let walker = WalkBuilder::new(repo_root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .threads(threads)
        .filter_entry(move |entry| !walk_skips(&root, entry))
        .build_parallel();

    walker.run(|| {
        let mut buf = ThreadBuf {
            files: Vec::with_capacity(256),
            configs: Vec::with_capacity(16),
            dirs: Vec::with_capacity(64),
            unsup_count: 0,
            unsup_samples: Vec::new(),
            files_acc: &files_acc,
            configs_acc: &configs_acc,
            dirs_acc: &dirs_acc,
            unsup_acc: &unsup_acc,
        };
        Box::new(move |entry_res| {
            if let Ok(entry) = entry_res {
                if let Some(ft) = entry.file_type() {
                    if ft.is_dir() {
                        if let Ok(rel) = entry.path().strip_prefix(repo_root) {
                            let rel_norm = rel.to_string_lossy().replace('\\', "/");
                            let mtime_ns = entry
                                .metadata()
                                .ok()
                                .and_then(|m| m.modified().ok())
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_nanos() as i64)
                                .unwrap_or(0);
                            if mtime_ns > 0 {
                                buf.dirs.push((rel_norm, mtime_ns));
                            }
                        }
                    } else if ft.is_file() {
                        let abs = entry.path();
                        let is_cfg = entry
                            .file_name()
                            .to_str()
                            .map(is_resolver_config_filename)
                            .unwrap_or(false);
                        let ext = abs.extension().and_then(|e| e.to_str()).unwrap_or("");
                        let is_src = Language::from_extension(ext) != Language::Unknown
                            || script::language_of_file(abs).is_ok_and(|language| language != Language::Unknown);
                        if is_src || is_cfg {
                            if let Ok(rel) = abs.strip_prefix(repo_root) {
                                let rel_norm = rel.to_string_lossy().replace('\\', "/");
                                if !rel_norm.is_empty() {
                                    if is_src {
                                        let (mtime_ns, size) = if !entry.path_is_symlink() {
                                            entry
                                                .metadata()
                                                .ok()
                                                .map(|m| {
                                                    let ns = m
                                                        .modified()
                                                        .ok()
                                                        .and_then(|t| {
                                                            t.duration_since(
                                                                std::time::UNIX_EPOCH,
                                                            )
                                                            .ok()
                                                        })
                                                        .map(|d| d.as_nanos() as i64)
                                                        .unwrap_or(0);
                                                    (ns, m.len() as i64)
                                                })
                                                .unwrap_or((0, 0))
                                        } else {
                                            (0, 0)
                                        };
                                        buf.files.push((
                                            abs.to_path_buf(),
                                            rel_norm.clone(),
                                            mtime_ns,
                                            size,
                                        ));
                                    }
                                    if is_cfg {
                                        buf.configs.push((abs.to_path_buf(), rel_norm));
                                    }
                                }
                            }
                        } else {
                            buf.unsup_count += 1;
                            if let Ok(rel) = abs.strip_prefix(repo_root) {
                                let rel_norm = rel.to_string_lossy().replace('\\', "/");
                                sample_unsupported(&mut buf.unsup_samples, rel_norm);
                            }
                        }
                    }
                }
            }
            WalkState::Continue
        })
    });

    let mut files = files_acc.into_inner().unwrap_or_default();
    let mut configs = configs_acc.into_inner().unwrap_or_default();
    let mut dirs = dirs_acc.into_inner().unwrap_or_default();
    let (unsup_count, mut unsup_samples) = unsup_acc.into_inner().unwrap_or_default();
    files.sort_by(|a, b| a.1.cmp(&b.1));
    configs.sort_by(|a, b| a.1.cmp(&b.1));
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    dirs.dedup_by(|a, b| a.0 == b.0);
    unsup_samples.sort();
    unsup_samples.dedup();
    unsup_samples.truncate(SkippedSummary::MAX_SAMPLE_PATHS);
    Ok((files, configs, dirs, (unsup_count, unsup_samples)))
}

#[allow(clippy::type_complexity)]
pub fn list_repo_files_configs_and_dirs(
    repo_root: &Path,
) -> Result<(
    Vec<(PathBuf, String)>,
    Vec<(PathBuf, String)>,
    Vec<(String, i64)>,
)> {
    let (files, configs, dirs, _) = list_repo_files_with_stats_configs_and_dirs(repo_root)?;
    let files = files.into_iter().map(|(abs, rel, _, _)| (abs, rel)).collect();
    Ok((files, configs, dirs))
}

#[allow(clippy::type_complexity)]
pub fn list_repo_files_and_configs(
    repo_root: &Path,
) -> Result<(Vec<(PathBuf, String)>, Vec<(PathBuf, String)>)> {
    let (files, configs, _) = list_repo_files_configs_and_dirs(repo_root)?;
    Ok((files, configs))
}

/// Walk the repository respecting `.gitignore` and skipping heavy build/vendor folders.
/// Returns `(abs_path, normalized_rel_path)` pairs for supported languages.
pub fn list_repo_files(repo_root: &Path) -> Result<Vec<(PathBuf, String)>> {
    list_repo_files_and_configs(repo_root).map(|(f, _)| f)
}

/// Extract file co-change pairs from git history (`git log --name-only`).
/// Gracefully returns empty Vec if the directory is not a git repo or has no commits.
pub fn extract_git_cochanges(repo_root: &Path, max_commits: usize) -> Vec<(String, String, f64)> {
    if !repo_root.join(".git").exists() {
        return Vec::new();
    }

    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("log")
        .arg("--name-only")
        .arg("--pretty=format:---COMMIT---")
        .arg("-n")
        .arg(max_commits.to_string())
        .output();

    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut commits: Vec<Vec<String>> = Vec::new();
    let mut current: HashSet<String> = HashSet::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == "---COMMIT---" {
            if !current.is_empty() {
                commits.push(current.drain().collect());
            }
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        let norm = trimmed.replace('\\', "/");
        current.insert(norm);
    }
    if !current.is_empty() {
        commits.push(current.into_iter().collect());
    }

    let mut file_freq: HashMap<String, usize> = HashMap::new();
    let mut pair_freq: HashMap<(String, String), usize> = HashMap::new();

    for files in commits {
        // Ignore single-file commits or bulk formatting/migration commits (> 30 files)
        if files.len() < 2 || files.len() > 30 {
            continue;
        }
        let mut sorted = files;
        sorted.sort();
        for f in &sorted {
            *file_freq.entry(f.clone()).or_insert(0) += 1;
        }
        for i in 0..sorted.len() {
            for j in (i + 1)..sorted.len() {
                *pair_freq
                    .entry((sorted[i].clone(), sorted[j].clone()))
                    .or_insert(0) += 1;
            }
        }
    }

    let mut result = Vec::new();
    for ((a, b), count) in pair_freq {
        if count < 2 {
            continue;
        }
        let fa = *file_freq.get(&a).unwrap_or(&count) as f64;
        let fb = *file_freq.get(&b).unwrap_or(&count) as f64;
        let jaccard = (count as f64) / (fa + fb - (count as f64)).max(1.0);
        // Scale to [0.35, 0.90]
        let weight = (0.35 + jaccard * 0.55).clamp(0.35, 0.90);
        result.push((a, b, weight));
    }

    result.sort_by(|x, y| {
        y.2.partial_cmp(&x.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| x.0.cmp(&y.0))
            .then_with(|| x.1.cmp(&y.1))
    });
    result.truncate(2000);
    result
}

/// Resolve the `.git` directory for `repo_root`, supporting both normal repositories
/// (`.git/` directory) and git worktrees (`.git` file containing `gitdir: <path>`).
pub fn resolve_git_dir(repo_root: &Path) -> Option<PathBuf> {
    let dot_git = repo_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let line = raw.lines().next()?.trim();
        let target = line.strip_prefix("gitdir:")?.trim();
        if target.is_empty() {
            return None;
        }
        let p = PathBuf::from(target);
        let resolved = if p.is_absolute() {
            p
        } else {
            repo_root.join(p)
        };
        if resolved.is_dir() {
            return Some(resolved);
        }
    }
    None
}

/// Resolve the shared common git directory (where `info/exclude`, `hooks/`, and `refs/` live).
/// For normal repos this equals `.git/`; for git worktrees this follows `<gitdir>/commondir`.
pub fn resolve_git_common_dir(repo_root: &Path) -> Option<PathBuf> {
    let git_dir = resolve_git_dir(repo_root)?;
    let commondir_file = git_dir.join("commondir");
    if commondir_file.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&commondir_file) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                let resolved = if p.is_absolute() {
                    p
                } else {
                    git_dir.join(p)
                };
                if resolved.is_dir() {
                    return Some(resolved);
                }
            }
        }
    }
    Some(git_dir)
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn packed_head(common: &Path, name: &str) -> Option<String> {
    // Reftable uses a sentinel HEAD. Let Git interpret the repository format.
    if name == "refs/heads/.invalid" || common.join("reftable").is_dir() {
        return None;
    }
    let refs = std::fs::read(common.join("packed-refs")).ok()?;
    for line in refs.split(|&b| b == b'\n') {
        let Some(space) = line.iter().position(|&b| b == b' ') else { continue };
        let reference = &line[space + 1..];
        if reference.strip_suffix(b"\r").unwrap_or(reference) == name.as_bytes() {
            let oid = std::str::from_utf8(&line[..space]).ok()?;
            return valid_oid(oid).then(|| oid.to_owned());
        }
    }
    None
}

/// Read detached, loose and packed HEADs. Worktrees share their common refs.
pub fn git_head(repo_root: &Path) -> Option<String> {
    if !repo_root.join(".git").exists() {
        return None;
    }
    if let Some(dir) = resolve_git_dir(repo_root) {
        if let Ok(raw) = std::fs::read_to_string(dir.join("HEAD")) {
            let head = raw.trim();
            if let Some(name) = head.strip_prefix("ref: ") {
                let common = resolve_git_common_dir(repo_root).unwrap_or_else(|| dir.clone());
                let loose = std::fs::read_to_string(dir.join(name)).or_else(|e| {
                    if dir != common && e.kind() == std::io::ErrorKind::NotFound {
                        std::fs::read_to_string(common.join(name))
                    } else {
                        Err(e)
                    }
                });
                match loose {
                    Ok(oid) if valid_oid(oid.trim()) => return Some(oid.trim().to_owned()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if let Some(oid) = packed_head(&common, name) {
                            return Some(oid);
                        }
                    }
                    _ => {}
                }
            } else if valid_oid(head) {
                return Some(head.to_owned());
            }
        }
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("rev-parse")
        .arg("HEAD")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Returns true if a normalized repo-relative path is a workspace/resolver config file
/// whose modification invalidates cross-file path alias / package resolution.
pub fn is_config_file_path(norm: &str) -> bool {
    let fname = norm.rsplit('/').next().unwrap_or(norm);
    matches!(
        fname,
        "tsconfig.json"
            | "jsconfig.json"
            | "package.json"
            | "pyproject.toml"
            | "setup.cfg"
            | "Cargo.toml"
            | "go.mod"
    ) || (fname.starts_with("tsconfig.") && fname.ends_with(".json"))
}

/// Return `(changed_supported_files, any_config_changed)` between two git commits using
/// `git diff --name-only <old_head> <new_head>`. Returns `None` if git fails (e.g. pruned SHA).
pub fn changed_files_between_commits(
    repo_root: &Path,
    old_head: &str,
    new_head: &str,
) -> Option<(Vec<String>, bool)> {
    if old_head.is_empty()
        || new_head.is_empty()
        || old_head.starts_with('-')
        || new_head.starts_with('-')
        || !repo_root.join(".git").exists()
    {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("diff")
        .arg("--name-only")
        .arg(old_head)
        .arg(new_head)
        .arg("--")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut changed = Vec::new();
    let mut any_config_changed = false;
    for line in stdout.lines() {
        let norm = line.trim().trim_matches('"').replace('\\', "/");
        if norm.is_empty()
            || norm.starts_with(".ripgraph/")
            || in_skipped_dir(&norm)
        {
            continue;
        }
        if is_config_file_path(&norm) {
            any_config_changed = true;
        }
        let ext = Path::new(&norm)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        // Whether it is a program is seen when it is read: it can be one no longer, or be gone.
        if Language::from_extension(ext) != Language::Unknown || script::may_be(&norm) {
            changed.push(norm);
        }
    }
    changed.sort();
    changed.dedup();
    Some((changed, any_config_changed))
}

fn parse_porcelain_status(stdout: &str) -> (Vec<String>, bool) {
    let mut dirty = Vec::new();
    let mut any_config_dirty = false;
    for line in stdout.lines() {
        if line.len() < 4 {
            continue;
        }
        let path_part = line[3..].trim();
        let candidates: Vec<&str> = if let Some((old_p, new_p)) = path_part.split_once(" -> ") {
            vec![old_p.trim_matches('"'), new_p.trim_matches('"')]
        } else {
            vec![path_part.trim_matches('"')]
        };
        for raw in candidates {
            let norm = raw.replace('\\', "/");
            if norm.is_empty()
                || norm.starts_with(".ripgraph/")
                || in_skipped_dir(&norm)
            {
                continue;
            }
            if is_config_file_path(&norm) {
                any_config_dirty = true;
            }
            let ext = Path::new(&norm)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            if Language::from_extension(ext) != Language::Unknown || script::may_be(&norm) {
                dirty.push(norm);
            }
        }
    }
    dirty.sort();
    dirty.dedup();
    (dirty, any_config_dirty)
}

/// Fast working-tree dirty check via `git status --porcelain -uall` (~25ms even on 3,000+ file repos).
/// Returns `Some((dirty_supported_files, any_config_dirty))`, or `None` if not a git repo.
pub fn dirty_working_tree_status(repo_root: &Path) -> Option<(Vec<String>, bool)> {
    if !repo_root.join(".git").exists() {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("status")
        .arg("--porcelain")
        .arg("-uall")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Some(parse_porcelain_status(&stdout))
}

/// Pathspec-scoped `git status --porcelain -uall -- <dirs...>` used when the parallel stat cache
/// detects mtime changes in only a small set of directories (Phase 5.3).
pub fn dirty_working_tree_status_in_dirs(
    repo_root: &Path,
    dirs: &[String],
) -> Option<(Vec<String>, bool)> {
    if dirs.is_empty() || !repo_root.join(".git").exists() {
        return None;
    }
    if dirs.iter().any(|d| d.is_empty() || d.starts_with('-')) {
        return dirty_working_tree_status(repo_root);
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo_root)
        .arg("status")
        .arg("--porcelain")
        .arg("-uall")
        .arg("--");
    for d in dirs {
        cmd.arg(d);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Some(parse_porcelain_status(&stdout))
}

/// Fast working-tree dirty check via `git status --porcelain -uall` (~25ms even on 3,000+ file repos).
/// Returns `Some(vec)` of modified/untracked/deleted supported-language relative paths, or `None` if not a git repo.
pub fn dirty_supported_files(repo_root: &Path) -> Option<Vec<String>> {
    dirty_working_tree_status(repo_root).map(|(files, _)| files)
}

/// Parse `git diff --unified=0` hunks into `(rel_path, changed_new_lines)` for `ripgraph diff`.
/// Supports `base = None` (working tree vs HEAD), `Some("staged")` (`--cached`), or any git rev/range.
pub fn git_diff_changed_lines(
    repo_root: &Path,
    base: Option<&str>,
) -> Result<Vec<(String, Vec<usize>)>> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo_root).arg("diff").arg("--unified=0");
    match base.map(|s| s.trim()) {
        Some("staged") | Some("--cached") | Some("cached") => {
            cmd.arg("--cached");
        }
        Some(rev) if !rev.is_empty() => {
            if rev.starts_with('-') {
                anyhow::bail!("invalid git revision '{}': cannot start with '-'", rev);
            }
            cmd.arg(rev);
        }
        _ => {
            if git_head(repo_root).is_some() {
                cmd.arg("HEAD");
            }
        }
    }
    cmd.arg("--");
    let output = cmd.output()?;
    if !output.status.success() {
        return Ok(Vec::new());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut by_file: HashMap<String, Vec<usize>> = HashMap::new();
    let mut current_file: Option<String> = None;

    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            let norm = rest.trim().replace('\\', "/");
            if norm != "/dev/null" && !norm.is_empty() {
                current_file = Some(norm);
            } else {
                current_file = None;
            }
            continue;
        }
        if line.starts_with("@@ ") {
            let Some(ref file) = current_file else {
                continue;
            };
            if let Some(plus_pos) = line.find('+') {
                let after_plus = &line[plus_pos + 1..];
                let range_token = after_plus
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_lit("@@");
                let (start_str, count_str) = range_token
                    .split_once(',')
                    .unwrap_or((range_token, "1"));
                if let Ok(start) = start_str.parse::<usize>() {
                    let count = count_str.parse::<usize>().unwrap_or(1);
                    let lines = by_file.entry(file.clone()).or_default();
                    if count == 0 {
                        if start > 0 {
                            lines.push(start);
                        }
                    } else {
                        for ln in start..(start + count.min(200)) {
                            lines.push(ln);
                        }
                    }
                }
            }
        }
    }

    let mut out: Vec<(String, Vec<usize>)> = by_file
        .into_iter()
        .map(|(f, mut ls)| {
            ls.sort_unstable();
            ls.dedup();
            (f, ls)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
