use crate::model::StrCc as _;
mod broken_files;
pub mod call_result;
pub mod callblob;
pub mod cpp_prepass;
pub mod git;
pub mod graph;
pub mod laya;
#[cfg(feature = "memprof")]
pub mod memprof;
#[cfg(feature = "memprof")]
#[global_allocator]
static MEMPROF: memprof::Counting = memprof::Counting;
pub mod model;
mod open_calls;
pub mod packer;
#[cfg(windows)]
mod loopback;
mod java_overload;
mod kotlin_overload;
pub mod parser;
pub(crate) mod parser_tables;
pub mod reranker;
mod rust_types;
pub mod resolver;
pub mod setup;
mod script;
mod skipped;
pub mod store;
pub(crate) mod swift_args;
pub(crate) mod symindex;
pub mod ui;

use crate::graph::{apply_impact_caps, CodeGraph};
use crate::model::{EdgeKind, ImpactDirection};
use crate::packer::OutputFormat;
use crate::reranker::ClassifierBackend;
use crate::store::GraphStore;
use anyhow::Result;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

thread_local! {
    static ONE_SHOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Only for the binary's single-command thread. Never set on server or watch paths.
#[doc(hidden)]
pub fn enable_one_shot_graph_cleanup() {
    ONE_SHOT.set(true);
}

fn release_graph(graph: CodeGraph) {
    // The OS reclaims these heap-only data structures on exit. SQLite handles,
    // output streams and other resources still run their normal destructors.
    if ONE_SHOT.get() && (graph.edges.len() >= 10_000 || graph.symbols.len() >= 10_000) {
        std::mem::forget(graph);
    }
}

#[derive(Debug, Clone)]
pub struct IndexStats {
    pub files_total: usize,
    pub files_parsed: usize,
    pub files_removed: usize,
    pub symbols_total: usize,
    pub edges_total: usize,
    pub cochange_pairs: usize,
    pub elapsed_ms: u128,
    pub skipped: crate::model::SkippedSummary,
}

pub fn timings_enabled() -> bool {
    std::env::var("RIPGRAPH_TIMINGS")
        .map(|v| {
            let vl = v.trim().to_ascii_lowercase();
            matches!(vl.as_str(), "1" | "true" | "yes" | "on")
        })
        .unwrap_or(false)
}

pub(crate) static TIMINGS_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(crate) static PARSE_CPU_NS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) static WALK_CPU_NS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) static WRITER_WAIT_NS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[inline]
pub(crate) fn timings_active() -> bool {
    TIMINGS_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn reset_parse_timings() {
    PARSE_CPU_NS.store(0, std::sync::atomic::Ordering::Relaxed);
    WALK_CPU_NS.store(0, std::sync::atomic::Ordering::Relaxed);
    WRITER_WAIT_NS.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub struct StageTimer {
    t0: Instant,
    last: Instant,
    enabled: bool,
}

impl StageTimer {
    pub fn new() -> Self {
        let enabled = timings_enabled();
        TIMINGS_ACTIVE.store(enabled, std::sync::atomic::Ordering::Relaxed);
        let now = Instant::now();
        Self {
            t0: now,
            last: now,
            enabled,
        }
    }

    pub fn disabled() -> Self {
        let now = Instant::now();
        Self {
            t0: now,
            last: now,
            enabled: false,
        }
    }

    #[inline]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    // Preserve stage coverage on the no-work path. The elapsed time for
    // comparing inputs stays in the surrounding measured stages.
    fn skip_resolution(&self, index: bool) {
        if !self.enabled { return; }
        let total = self.t0.elapsed().as_millis();
        for name in [if index { "edge_indexes" } else { "edge_delete" },
            "resolver_load","resolver_order","resolver_configs","resolver_maps",
            "layer1a","layer1","layer1b","layer2","layer3","edge_commit"] {
            eprintln!("[ripgraph timings] stage={name} ms=0 total_ms={total} skipped=1");
        }
    }

    pub fn mark(&mut self, name: &str, extra: &[(&str, u128)]) {
        #[cfg(feature = "dhat-heap")]
        if std::env::var("RG_DHAT_STOP").ok().as_deref() == Some(name) {
            // Diagnostic: write the live heap at this stage (dhat "t-end") and stop.
            drop(DHAT_PROFILER.lock().unwrap().take());
            std::process::exit(0);
        }
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        let ms = now.duration_since(self.last).as_millis();
        let total_ms = now.duration_since(self.t0).as_millis();
        self.last = now;
        #[cfg(feature = "memprof")]
        let mem = memprof::stage_fields();
        #[cfg(not(feature = "memprof"))]
        let mem = "";
        if extra.is_empty() {
            eprintln!(
                "[ripgraph timings] stage={} ms={} total_ms={}{}",
                name, ms, total_ms, mem
            );
        } else {
            let mut out = format!(
                "[ripgraph timings] stage={} ms={} total_ms={}",
                name, ms, total_ms
            );
            for (k, v) in extra {
                use std::fmt::Write;
                let _ = write!(&mut out, " {}={}", k, v);
            }
            out.push_str(&mem);
            eprintln!("{}", out);
        }
    }
}

/// Diagnostic heap profiler (`--features dhat-heap`), dropped early by `RG_DHAT_STOP=<stage>`.
#[cfg(feature = "dhat-heap")]
pub static DHAT_PROFILER: std::sync::Mutex<Option<dhat::Profiler>> = std::sync::Mutex::new(None);

/// Files that cost at least this much ([`large_parse_cost`]) count against [`LARGE_PARSE_BUDGET`].
const LARGE_PARSE_MIN: i64 = 64 * 1024;
/// Source bytes of large files parsed at the same time (see [`large_parse_cost`]). A
/// tree-sitter tree costs about 50 bytes per source byte (a 480 KB PHP file builds a 25 MB
/// tree), so large files that happen to be parsed together set the parse-phase peak, and more
/// parse threads make that likelier. 1 MiB caps it; smaller budgets serialized enough large
/// files to slow Prometheus and Laravel by half or more.
const LARGE_PARSE_BUDGET: i64 = 1024 * 1024;

/// What a file counts against [`LARGE_PARSE_BUDGET`]: its bytes, or fewer once there are 12 parse
/// threads: half of them for a Swift or Java file, four fifths for a C or C++ file. The budget caps
/// tree memory, and the trees of these languages hold 0.20 to 0.24 nodes per source byte against 0.32
/// for PHP and 0.34 to 0.49 for JavaScript. On a many-core machine one MiB serialized
/// swift-package-manager (40 files over 64 KiB, 5.8 MB; wall time doubled with most threads idle) and
/// redis (55 files, 8.6 of its 15.9 MB). Half for C++ took 62 MB for fmt instead of 42. A two-MiB
/// budget for every language raised the three.js peak by 65 MB on 16 threads, so the denser languages
/// keep one MiB.
fn large_parse_cost(rel_path: &str, size: i64) -> i64 {
    if rayon::current_num_threads() < 12 {
        return size;
    }
    match rel_path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("swift" | "java") => size / 2,
        Some("c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx") => size * 4 / 5,
        _ => size,
    }
}

#[test]
fn sparse_files_count_less_with_many_threads() {
    let cost = |threads: usize, path: &str| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| large_parse_cost(path, 200_000))
    };
    for path in ["b/A.java", "A.swift"] {
        assert_eq!((cost(16, path), cost(8, path)), (100_000, 200_000), "{path}");
    }
    for path in ["src/server.c", "src/server.h", "a.cpp"] {
        assert_eq!((cost(16, path), cost(8, path)), (160_000, 200_000), "{path}");
    }
    for path in ["build/three.js", "a.php", "a.go", "cpp", "src/a.cs"] {
        assert_eq!(cost(16, path), 200_000, "{path}");
    }
}

/// Parse `items` on the current Rayon pool and send each result to `tx`.
///
/// Large files (at least [`LARGE_PARSE_MIN`]) wait in one queue, largest first, and are parsed
/// whenever the large files in flight leave room under [`LARGE_PARSE_BUDGET`] (one large file
/// always fits). Workers take them before each small file, so the large files run from the start
/// alongside the small ones and the largest parse trees never pile up. Queued only once they
/// collided, as before, a file far over the budget reached late in path order held back every
/// other large file into a tail where a few budget-bound parses ran with most threads idle and
/// the writer starved (Dify: 4.7 s parse instead of 3.9 s). Any large files still queued when the
/// small files are done are parsed last under the same budget.
fn parse_bounded<I: Send, T: Send>(
    items: Vec<I>,
    size_of: impl Fn(&I) -> i64 + Sync,
    parse: &(impl Fn(I) -> Option<T> + Sync),
    tx: std::sync::mpsc::SyncSender<T>,
) {
    let budget = LARGE_PARSE_BUDGET;
    struct Budget<I> {
        large_bytes: i64,
        set_aside: std::collections::VecDeque<(i64, I)>,
    }
    impl<I> Budget<I> {
        fn fits(&self, size: i64, budget: i64) -> bool {
            self.large_bytes == 0 || self.large_bytes + size <= budget
        }
        /// The next queued large file (the largest still waiting), if it fits now.
        fn take_set_aside(&mut self, budget: i64) -> Option<(i64, I)> {
            let &(size, _) = self.set_aside.front()?;
            if !self.fits(size, budget) {
                return None;
            }
            self.large_bytes += size;
            self.set_aside.pop_front()
        }
    }
    let (mut large, small): (Vec<(i64, I)>, Vec<(i64, I)>) = items
        .into_iter()
        .map(|item| (size_of(&item), item))
        .partition(|&(size, _)| size >= LARGE_PARSE_MIN);
    // Largest first: the longest parses start earliest and the shortest fill in at the end.
    large.sort_by(|a, b| b.0.cmp(&a.0));
    let state = std::sync::Mutex::new(Budget { large_bytes: 0, set_aside: large.into() });
    let freed = std::sync::Condvar::new();
    let lock = || state.lock().unwrap_or_else(|e| e.into_inner());
    /// Returns a large file's bytes to the budget when its parse ends, also by panic, so
    /// waiting workers never wait for a parse that is gone.
    struct Release<'q, I> {
        state: &'q std::sync::Mutex<Budget<I>>,
        freed: &'q std::sync::Condvar,
        size: i64,
    }
    impl<I> Drop for Release<'_, I> {
        fn drop(&mut self) {
            if self.size > 0 {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).large_bytes -= self.size;
                self.freed.notify_all();
            }
        }
    }
    let run = |tx: &std::sync::mpsc::SyncSender<T>, size: i64, item: I| {
        let release = Release { state: &state, freed: &freed, size };
        let out = parse(item);
        drop(release);
        if let Some(out) = out {
            let _ = tx.send(out);
        }
    };
    small.into_par_iter().for_each_with(tx.clone(), |tx, (_, item)| {
        loop {
            // Bind first: the guard must be released before `run` returns budget.
            let next = lock().take_set_aside(budget);
            let Some((size, item)) = next else { break };
            run(tx, size, item);
        }
        run(tx, 0, item);
    });
    // Large files still waiting: parse them under the same budget.
    let tail = !lock().set_aside.is_empty();
    if tail {
        rayon::scope(|s| {
            for _ in 0..rayon::current_num_threads() {
                let tx = tx.clone();
                let (run, lock, freed) = (&run, &lock, &freed);
                s.spawn(move |_| loop {
                    let next = {
                        let mut b = lock();
                        loop {
                            if b.set_aside.is_empty() {
                                break None;
                            }
                            if let Some(next) = b.take_set_aside(budget) {
                                break Some(next);
                            }
                            b = freed.wait(b).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    match next {
                        Some((size, item)) => run(&tx, size, item),
                        None => return,
                    }
                });
            }
        });
    }
}

fn dirty_files_fingerprint(repo_root: &Path, dirty: &[String]) -> String {
    let mut hasher = blake3::Hasher::new();
    for rel in dirty {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        let abs = repo_root.join(rel);
        match fs::metadata(&abs) {
            Ok(m) => {
                hasher.update(&m.len().to_le_bytes());
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0u128);
                hasher.update(&mt.to_le_bytes());
            }
            Err(_) => {
                hasher.update(b"MISSING");
            }
        }
        hasher.update(b"\0");
    }
    hasher.finalize().to_hex().to_string()
}

fn save_dirty_tree_state(store: &GraphStore, repo_root: &Path, dirty: &[String]) {
    let dfp = dirty_files_fingerprint(repo_root, dirty);
    let _ = store.set_meta("dirty_tree_fp", &dfp);
    let mut sorted = dirty.to_vec();
    sorted.sort();
    sorted.dedup();
    let _ = store.set_meta("dirty_files_list", &sorted.join("\n"));
}

fn load_prev_dirty_files(store: &GraphStore) -> Vec<String> {
    store
        .get_meta("dirty_files_list")
        .ok()
        .flatten()
        .map(|raw| {
            raw.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn union_dirty_paths(cur_dirty: &[String], prev_dirty: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::with_capacity(cur_dirty.len() + prev_dirty.len());
    all.extend(cur_dirty.iter().cloned());
    all.extend(prev_dirty.iter().cloned());
    all.sort();
    all.dedup();
    all
}

fn file_mtime_and_ns(path: &Path) -> (i64, i64) {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs() as i64, d.as_nanos() as i64))
        .unwrap_or((0, 0))
}

fn file_mtime(path: &Path) -> i64 {
    file_mtime_and_ns(path).0
}

fn path_mtime_ns_and_size(path: &Path) -> Option<(i64, i64)> {
    Some(mtime_ns_and_size(&fs::metadata(path).ok()?))
}

fn mtime_ns_and_size(meta: &fs::Metadata) -> (i64, i64) {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    (mtime_ns, meta.len() as i64)
}

#[inline]
fn hash_entry_name(name: &str) -> u64 {
    // 64-bit FNV-1a with avalanche mix so XOR across directory entries is order-independent
    // and collides with probability ~2^-64.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
    h ^= h >> 33;
    h
}

fn entry_fingerprint(entry: &fs::DirEntry, name: &str) -> u64 {
    let mut hash = hash_entry_name(name);
    let stat = if matches!(name, ".gitignore" | ".ignore") {
        path_mtime_ns_and_size(&entry.path())
    } else if script::may_be(name) && entry.file_type().is_ok_and(|t| t.is_file()) {
        // An edit can make a program of a file without an ending, which nothing else watches.
        entry.metadata().ok().map(|meta| mtime_ns_and_size(&meta))
    } else {
        None
    };
    if let Some((m, size)) = stat {
        hash ^= (m as u64).rotate_left(17) ^ size as u64;
    }
    hash
}

fn dir_entries_hash(repo_root: &Path, dir: &str) -> Option<i64> {
    let rd = fs::read_dir(repo_root.join(dir)).ok()?;
    let mut xor_acc: u64 = 0;
    let mut count: u64 = 0;
    for entry_res in rd.flatten() {
        let Ok(name) = entry_res.file_name().into_string() else {
            continue;
        };
        if git::skips_dir(dir, &name) {
            continue;
        }
        xor_acc ^= entry_fingerprint(&entry_res, &name);
        count += 1;
    }
    let combined = xor_acc ^ count.wrapping_mul(0x9e3779b97f4a7c15);
    Some((combined as i64) | 1) // guarantee non-zero sentinel
}

fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn save_config_file_stats(store: &GraphStore, cfg_files: &[(PathBuf, String)]) {
    let mut stats: Vec<(String, i64, i64)> = Vec::with_capacity(cfg_files.len());
    for (abs, rel) in cfg_files {
        let (m, sz) = path_mtime_ns_and_size(abs).unwrap_or((0, 0));
        stats.push((rel.clone(), m, sz));
    }
    if let Ok(json) = serde_json::to_string(&stats) {
        let _ = store.set_meta("config_file_stats", &json);
    }
}

// A root entry or a touched config can force the cache to fall back to
// Git indefinitely. Verify membership and config content before accepting
// new timestamps: a changed ignore rule can hide an indexed source from Git.
fn refresh_clean_cache(store: &mut GraphStore, root: &Path) -> Result<()> {
    let (files, configs, dirs) = git::list_repo_files_configs_and_dirs(root)?;
    let mut known: HashSet<_> = store.file_stat_cache()?.into_iter().map(|r| r.0).collect();
    if let Some(inputs) = index_inputs(store, root) {
        known.extend(inputs.skipped.into_iter().map(|r| r.0));
    }
    if files.len() != known.len() || files.iter().any(|(_, rel)| !known.contains(rel)) {
        return Ok(());
    }
    let scan = resolver::seed_config_scan(root, configs);
    if store.get_meta("config_fingerprint")?.as_deref() != Some(scan.fingerprint.as_str()) {
        return Ok(());
    }
    let hashes: Option<Vec<_>> = dirs.into_par_iter().map(|(rel, _)| {
        dir_entries_hash(root, &rel).map(|hash| (rel, hash))
    }).collect();
    if let Some(hashes) = hashes {
        store.replace_dir_stats(&hashes)?;
        save_config_file_stats(store, &scan.files);
    }
    Ok(())
}

fn refresh_dir_stats_for_paths(store: &mut GraphStore, repo_root: &Path, rel_paths: &[String]) {
    let mut dirs: HashSet<String> = HashSet::new();
    for rel in rel_paths {
        let mut cur = rel.as_str();
        while let Some((parent, _)) = cur.rsplit_once('/') {
            dirs.insert(parent.to_string());
            cur = parent;
        }
        dirs.insert(String::new());
    }
    let mut updates: Vec<(String, i64)> = Vec::new();
    for d in dirs {
        if let Some(h) = dir_entries_hash(repo_root, &d) {
            updates.push((d, h));
        }
    }
    let _ = store.upsert_dir_stats(&updates);
}

enum StatCacheCheck {
    Clean,
    CleanAfterDirRefresh(Vec<(String, i64)>),
    DirtyTargets {
        targets: Vec<String>,
        refreshed_dirs: Vec<(String, i64)>,
    },
    /// A config file came, went or was written; git may still call it clean (a restored file).
    ConfigTouched,
    Fallback,
}

fn config_differs(store: &GraphStore, repo_root: &Path) -> bool {
    resolver::invalidate_config_scan(repo_root);
    let current = resolver::config_fingerprint(repo_root);
    store.get_meta("config_fingerprint").ok().flatten().as_deref() != Some(current.as_str())
}

/// Parallel `rayon` stat-cache check for Phase 5.3 auto-sync (used when HEAD is unchanged):
/// runs ONE `fs::read_dir` per tracked directory so every file's `(mtime_ns, size)` comes straight
/// from the directory scan (zero per-file `stat` syscalls on Windows `WIN32_FIND_DATAW`) AND
/// order-independent `dir_entries_hash` catches creates/deletes/renames/new-subdirs reliably
/// across NTFS/APFS/ext4 without relying on lazy parent dir mtime propagation.
fn check_stat_cache(store: &GraphStore, repo_root: &Path) -> StatCacheCheck {
    let Ok(dir_stats) = store.dir_stat_cache() else {
        return StatCacheCheck::Fallback;
    };
    if dir_stats.is_empty() {
        return StatCacheCheck::Fallback;
    }
    let Some(cfg_stats_raw) = store.get_meta("config_file_stats").ok().flatten() else {
        return StatCacheCheck::Fallback;
    };
    let Ok(cfg_stats) = serde_json::from_str::<Vec<(String, i64, i64)>>(&cfg_stats_raw) else {
        return StatCacheCheck::Fallback;
    };
    for (rel, old_m, old_sz) in &cfg_stats {
        if *old_m <= 0 {
            return StatCacheCheck::Fallback;
        }
        match path_mtime_ns_and_size(&repo_root.join(rel)) {
            Some((cur_m, cur_sz)) if cur_m == *old_m && cur_sz == *old_sz => {}
            _ => return StatCacheCheck::ConfigTouched,
        }
    }
    let known_configs: HashSet<&str> = cfg_stats.iter().map(|c| c.0.as_str()).collect();
    let new_config = std::sync::atomic::AtomicBool::new(false);

    let file_cap = store.file_count().unwrap_or(0);
    if file_cap == 0 {
        return StatCacheCheck::Fallback;
    }
    let mut dir_idx: crate::model::FastMap<&str, u32> =
        crate::model::FastMap::with_capacity_and_hasher(dir_stats.len(), Default::default());
    for (i, (d, _)) in dir_stats.iter().enumerate() {
        dir_idx.insert(d.as_str(), i as u32);
    }
    let mut dir_counts = vec![0usize; dir_stats.len()];
    let mut fname_buf = String::with_capacity(file_cap.saturating_mul(20));
    let mut raw_entries: Vec<(u32, u32, u32, i64, i64)> = Vec::with_capacity(file_cap);
    let mut expect = |rel: &str, old_m: i64, old_sz: i64| {
        if old_m <= 0 {
            return false;
        }
        let (dir_rel, fname) = match rel.rsplit_once('/') {
            Some((d, f)) => (d, f),
            None => ("", rel),
        };
        let Some(&idx) = dir_idx.get(dir_rel) else {
            return false;
        };
        let start = fname_buf.len() as u32;
        fname_buf.push_str(fname);
        let end = fname_buf.len() as u32;
        dir_counts[idx as usize] += 1;
        raw_entries.push((idx, start, end, old_m, old_sz));
        true
    };
    // A skipped file is watched too: an edit can make it readable.
    let stream_ok = store.for_each_file_stat(&mut expect).unwrap_or(false)
        && store
            .skipped_file_stats()
            .is_ok_and(|s| s.iter().all(|(rel, (m, sz))| expect(rel, *m, *sz)));
    drop(dir_idx);
    if !stream_ok || raw_entries.is_empty() {
        return StatCacheCheck::Fallback;
    }

    let mut dir_offsets = Vec::with_capacity(dir_stats.len() + 1);
    let mut running = 0usize;
    dir_offsets.push(0);
    for &c in &dir_counts {
        running += c;
        dir_offsets.push(running);
    }
    let mut flat_files: Vec<(u32, u32, i64, i64)> = vec![(0, 0, 0, 0); running];
    let mut write_pos = dir_offsets[..dir_stats.len()].to_vec();
    for (idx, start, end, old_m, old_sz) in raw_entries {
        let pos = write_pos[idx as usize];
        flat_files[pos] = (start, end, old_m, old_sz);
        write_pos[idx as usize] = pos + 1;
    }
    drop(dir_counts);
    drop(write_pos);
    for i in 0..dir_stats.len() {
        let slice = &mut flat_files[dir_offsets[i]..dir_offsets[i + 1]];
        if slice.len() > 8 {
            slice.sort_unstable_by(|a, b| {
                fname_buf[a.0 as usize..a.1 as usize].cmp(&fname_buf[b.0 as usize..b.1 as usize])
            });
        }
    }

    let scan_results: Vec<(Vec<String>, Option<(String, Option<i64>)>)> = dir_stats
        .par_iter()
        .enumerate()
        .filter_map(|(i, (dir_rel, old_dir_hash))| {
            let ef = &flat_files[dir_offsets[i]..dir_offsets[i + 1]];
            let exp_files = (!ef.is_empty()).then_some(ef);
            let abs_dir = if dir_rel.is_empty() {
                repo_root.to_path_buf()
            } else {
                repo_root.join(dir_rel)
            };
            let rd = match fs::read_dir(&abs_dir) {
                Ok(rd) => rd,
                Err(_) => {
                    let mut df = Vec::new();
                    if let Some(ef) = exp_files {
                        for &(start, end, _, _) in ef {
                            let fname = &fname_buf[start as usize..end as usize];
                            df.push(join_rel(dir_rel, fname));
                        }
                    }
                    return Some((df, Some((dir_rel.clone(), None))));
                }
            };

            let mut xor_acc: u64 = 0;
            let mut count: u64 = 0;
            let mut has_new_config = false;
            let mut matched_mask: u64 = 0;
            let mut matched_vec: Vec<bool> = match exp_files {
                Some(ef) if ef.len() > 64 => vec![false; ef.len()],
                _ => Vec::new(),
            };

            for entry_res in rd.flatten() {
                let Ok(name) = entry_res.file_name().into_string() else {
                    continue;
                };
                if git::skips_dir(dir_rel, &name) {
                    continue;
                }
                xor_acc ^= entry_fingerprint(&entry_res, &name);
                count += 1;
                has_new_config |= git::is_config_file_path(&name)
                    && !known_configs.contains(join_rel(dir_rel, &name).as_str());
                if let Some(ef) = exp_files {
                    let found = if ef.len() <= 8 {
                        ef.iter()
                            .position(|&(s, e, _, _)| &fname_buf[s as usize..e as usize] == name.as_str())
                    } else {
                        ef.binary_search_by(|&(s, e, _, _)| {
                            fname_buf[s as usize..e as usize].cmp(name.as_str())
                        })
                        .ok()
                    };
                    if let Some(pos) = found {
                        let (_, _, old_m, old_sz) = ef[pos];
                        if let Ok(meta) = entry_res.metadata() {
                            if !meta.is_dir() {
                                let mtime_ns = meta
                                    .modified()
                                    .ok()
                                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                    .map(|d| d.as_nanos() as i64)
                                    .unwrap_or(0);
                                if mtime_ns == old_m && meta.len() as i64 == old_sz {
                                    if ef.len() <= 64 {
                                        matched_mask |= 1u64 << pos;
                                    } else {
                                        matched_vec[pos] = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let cur_dir_hash = ((xor_acc ^ count.wrapping_mul(0x9e3779b97f4a7c15)) as i64) | 1;
            let dir_diff = if cur_dir_hash != *old_dir_hash {
                if has_new_config {
                    new_config.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                Some((dir_rel.clone(), Some(cur_dir_hash)))
            } else {
                None
            };

            let mut d_files: Vec<String> = Vec::new();
            if let Some(ef) = exp_files {
                let all_matched = if ef.len() <= 64 {
                    let full_mask = if ef.len() == 64 {
                        u64::MAX
                    } else {
                        (1u64 << ef.len()) - 1
                    };
                    matched_mask == full_mask
                } else {
                    false
                };
                if !all_matched {
                    for (pos, &(start, end, _, _)) in ef.iter().enumerate() {
                        let ok = if ef.len() <= 64 {
                            (matched_mask & (1u64 << pos)) != 0
                        } else {
                            matched_vec[pos]
                        };
                        if !ok {
                            let fname = &fname_buf[start as usize..end as usize];
                            d_files.push(join_rel(dir_rel, fname));
                        }
                    }
                }
            }

            if d_files.is_empty() && dir_diff.is_none() {
                None
            } else {
                Some((d_files, dir_diff))
            }
        })
        .collect();

    let mut dirty_files: Vec<String> = Vec::new();
    let mut dirty_dirs_res: Vec<(String, Option<i64>)> = Vec::new();
    for (df, dd) in scan_results {
        dirty_files.extend(df);
        if let Some(d) = dd {
            dirty_dirs_res.push(d);
        }
    }

    if dirty_files.is_empty() && dirty_dirs_res.is_empty() {
        return StatCacheCheck::Clean;
    }
    if new_config.into_inner() {
        return StatCacheCheck::ConfigTouched;
    }

    let mut refreshed_dirs: Vec<(String, i64)> = Vec::new();
    if !dirty_dirs_res.is_empty() {
        if dirty_dirs_res.len() > 32
            || dirty_dirs_res
                .iter()
                .any(|(d, m)| d.is_empty() || m.is_none())
        {
            return StatCacheCheck::Fallback;
        }
        let changed_dir_rels: Vec<String> = dirty_dirs_res.iter().map(|(d, _)| d.clone()).collect();
        for (d, m) in dirty_dirs_res {
            if let Some(mv) = m {
                refreshed_dirs.push((d, mv));
            }
        }
        let Some((dir_dirty, any_cfg)) =
            git::dirty_working_tree_status_in_dirs(repo_root, &changed_dir_rels)
        else {
            return StatCacheCheck::Fallback;
        };
        if any_cfg {
            return StatCacheCheck::Fallback;
        }
        dirty_files.extend(dir_dirty);
        // A deleted file that git brought back is clean for git, but not in the index.
        dirty_files.extend(load_prev_dirty_files(store).into_iter().filter(|rel| {
            changed_dir_rels
                .iter()
                .any(|d| rel.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/')))
                && repo_root.join(rel).is_file()
        }));
    }

    dirty_files.sort();
    dirty_files.dedup();
    if dirty_files.is_empty() {
        return StatCacheCheck::CleanAfterDirRefresh(refreshed_dirs);
    }
    StatCacheCheck::DirtyTargets {
        targets: dirty_files,
        refreshed_dirs,
    }
}

fn append_prev_dirty_files(store: &GraphStore, extra: &[String]) {
    let mut prev = load_prev_dirty_files(store);
    prev.extend(extra.iter().cloned());
    prev.sort();
    prev.dedup();
    let _ = store.set_meta("dirty_files_list", &prev.join("\n"));
    let _ = store.set_meta("dirty_tree_fp", "");
}

#[derive(Clone)]
enum SyncDirtyMode {
    RunGit,
    Precomputed(Vec<String>, bool),
    StatCacheVerified,
}

fn clean_canonicalize(p: &Path) -> PathBuf {
    match fs::canonicalize(p) {
        Ok(canon) => {
            let s = canon.to_string_lossy();
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                PathBuf::from(stripped)
            } else {
                canon
            }
        }
        Err(_) => p.to_path_buf(),
    }
}

/// Walk upward from `start_dir` to discover the nearest repository root containing either
/// `.git` (directory or worktree file) or an existing `.ripgraph/index.db`.
/// Prevents creating stray `.ripgraph/` folders when invoked from a subdirectory.
pub fn discover_repo_root(start_dir: &Path) -> PathBuf {
    let start = clean_canonicalize(start_dir);
    for anc in start.ancestors() {
        if anc.join(".git").exists() || anc.join(".ripgraph").join("index.db").is_file() {
            return anc.to_path_buf();
        }
    }
    start
}

/// Normalize a user-provided file path or `path:rhs` spec from `cwd` into a clean `repo_root`-relative
/// path when invoked from a subdirectory (or with an absolute path inside `repo_root`).
pub fn normalize_spec_from_cwd(repo_root: &Path, cwd: &Path, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let root = clean_canonicalize(repo_root);
    let cur = clean_canonicalize(cwd);

    // Split optional single `:` suffix (e.g. `file.rs:10-40`, `file.rs:Sym1,Sym2`) without splitting `::` or `C:\`
    let (left, rhs_opt) = if let Some((l, r)) = CodeGraph::split_path_and_sym(trimmed) {
        (l, Some(r))
    } else {
        (trimmed, None)
    };

    let rebuild = |rel_path: &Path| -> String {
        let norm = rel_path.to_string_lossy().replace('\\', "/");
        match rhs_opt {
            Some(r) => format!("{}:{}", norm, r),
            None => norm,
        }
    };

    let left_path = Path::new(left);
    if left_path.is_absolute() {
        let canon_left = clean_canonicalize(left_path);
        if let Ok(rel) = canon_left.strip_prefix(&root) {
            return rebuild(rel);
        }
        return trimmed.to_string();
    }

    // If `cwd` is a subdirectory of `repo_root`, prefer an existing cwd-relative file
    // whenever `repo_root.join(left)` does not exist (e.g. `cd crates/app && ripgraph slice src/lib.rs:foo`).
    if cur != root && cur.starts_with(&root) {
        let from_root = root.join(left_path);
        if !from_root.exists() {
            let from_cwd = cur.join(left_path);
            if from_cwd.exists() {
                let canon_cwd = clean_canonicalize(&from_cwd);
                if let Ok(rel) = canon_cwd.strip_prefix(&root) {
                    return rebuild(rel);
                }
            }
        }
    }

    trimmed.to_string()
}

fn repo_display_name(repo_root: &Path) -> String {
    repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo")
        .to_string()
}

// Even a commit with no indexed files can evict pairs from the history window.
fn refresh_cochanges(repo_root: &Path, store: &mut GraphStore, limit: usize) -> Result<usize> {
    let pairs = git::extract_git_cochanges(repo_root, limit);
    store_cochanges(store, &pairs)
}

fn store_cochanges(store: &mut GraphStore, pairs: &[(String, String, f64)]) -> Result<usize> {
    let edges = resolver::build_cochange_edges(store, pairs)?;
    store.replace_cochange_edges(&edges)?;
    store.set_meta("cochange_pairs", &pairs.len().to_string())?;
    store.set_meta("cochange_limit", "")?;
    Ok(pairs.len())
}

// A directory name hash alone cannot detect an edited ignore rule or a
// previously skipped (e.g. oversized) source becoming indexable.
// Cap the stored skipped list so repos with hundreds/thousands of unparsed files
// (e.g. broken or unsupported grammars) never bloat `meta.index_inputs`.
const MAX_STORED_SKIPPED_INPUTS: usize = 32;

#[derive(serde::Serialize, serde::Deserialize)]
struct IndexInputs {
    skipped: Vec<(String, i64, i64)>,
    exclude: Option<(i64, i64)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    skipped_overflow: bool,
}

fn exclude_stat(root: &Path) -> Option<(i64, i64)> {
    path_mtime_ns_and_size(&git::resolve_git_common_dir(root)?.join("info/exclude"))
}

fn index_inputs(store: &GraphStore, root: &Path) -> Option<IndexInputs> {
    let inputs: IndexInputs = serde_json::from_str(&store.get_meta("index_inputs").ok()??).ok()?;
    if inputs.skipped_overflow
        || inputs.exclude != exclude_stat(root)
        || inputs.skipped.iter().any(|(rel, m, size)| {
            *m <= 0 || path_mtime_ns_and_size(&root.join(rel)) != Some((*m, *size))
        })
    {
        return None;
    }
    Some(inputs)
}

/// Full or incremental repository index: walks files, parses only changed files in parallel with Rayon,
/// extracts git co-change history, resolves 3-layer edges, and writes to `.ripgraph/index.db`.
pub fn index_repo(repo_root: &Path, max_commits: usize, force: bool) -> Result<IndexStats> {
    let t0 = Instant::now();
    let mut timer = StageTimer::new();
    reset_parse_timings();
    resolver::invalidate_config_scan(repo_root);
    let mut store = if force && !store::resolve_db_path(repo_root).exists() {
        GraphStore::open_for_bulk(repo_root)?
    } else {
        GraphStore::open(repo_root)?
    };
    if force {
        store.clear_all_data()?;
    }
    timer.mark("open", &[]);
    if !force && store.get_meta("config_fingerprint")?.is_some() {
        // Explicit sync invalidates these inputs. Skip the Git process when
        // a full walk is already required.
        if let Some(inputs) = index_inputs(&store, repo_root) {
            if git::git_head(repo_root) == store.get_meta("git_head")?
                && store.has_edges()?
                && matches!(check_stat_cache(&store, repo_root), StatCacheCheck::Clean)
            {
                timer.mark("list_files", &[("stat_cache", 1)]);
                // The old walk retried skipped files on every index. Retain
                // those timing slots, explicitly labelling the work skipped.
                if !inputs.skipped.is_empty() {
                    timer.mark("parse_write_stream", &[("skipped", 1)]);
                    timer.mark("ingest_commit", &[("skipped", 1)]);
                }
                let (files_total, symbols_total, edges_total) = store.counts()?;
                let cochange_pairs = store.get_meta("cochange_pairs")?
                    .and_then(|v| v.parse().ok()).unwrap_or(0);
                let prev_skipped = store
                    .get_meta("last_index_skipped")
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<crate::model::SkippedSummary>(&s).ok())
                    .unwrap_or_default();
                timer.mark("meta", &[]);
                return Ok(IndexStats {
                    files_total, files_parsed: 0, files_removed: 0, symbols_total, edges_total,
                    cochange_pairs, elapsed_ms: t0.elapsed().as_millis(),
                    skipped: prev_skipped,
                });
            }
        }
    }
    let existing = if force { HashMap::new() } else { store.index_file_stats()? };
    let skipped = std::sync::Mutex::new(Vec::new());
    let skipped_summary_acc = std::sync::Mutex::new(crate::model::SkippedSummary::default());
    let skipped_before = store.skipped_file_stats()?;
    let skipped_files = std::sync::Mutex::new(Vec::new());
    store.set_meta("index_inputs", "")?;

    let (repo_files, repo_configs, repo_dirs, (unsup_count, unsup_samples)) =
        git::list_repo_files_with_stats_configs_and_dirs(repo_root)?;
    let cfg_scan = resolver::seed_config_scan(repo_root, repo_configs);
    let cpp_ctx = cpp_prepass::scan_cpp_repo_context(&repo_files);
    let cpp_macro_changed = !force
        && cpp_ctx.has_c_or_cpp
        && store.get_meta("c_macro_fp")?.as_deref() != Some(cpp_ctx.fingerprint.as_str());
    let removed_paths: Vec<_> = if existing.is_empty() {
        Vec::new()
    } else {
        let keep: HashSet<_> = repo_files.iter().map(|(_, rel, _, _)| rel.as_str()).collect();
        existing.keys().filter(|rel| !keep.contains(rel.as_str())).cloned().collect()
    };
    // Removal needs only the walked relative paths. Everything else moves out of `repo_files`
    // below, so the walked list is not held (and its paths not duplicated) through the parse
    // and resolve stages.
    let keep_paths: Option<HashSet<String>> = (!removed_paths.is_empty())
        .then(|| repo_files.iter().map(|(_, rel, _, _)| rel.clone()).collect());

    // Keep SQLite writes on the owning thread. Indexed parallel collection
    // preserves walk order even when file reads finish out of order.
    let mut to_parse: Vec<(PathBuf, String, i64, Option<(Vec<u8>, i64, i64)>)> = Vec::new();
    if force {
        to_parse.extend(
            repo_files
                .into_iter()
                .map(|(abs, rel, _, size)| (abs, rel, size, None)),
        );
    } else {
        enum Check {
            Clean,
            Refresh(i64, i64),
            Parse(Option<(Vec<u8>, i64, i64)>),
        }
        let checks: Vec<_> = repo_files.par_iter().map(|(abs, rel, walk_ns, walk_size)| {
            if cpp_macro_changed {
                let ext = Path::new(rel).extension().and_then(|e| e.to_str()).unwrap_or("");
                if cpp_prepass::is_c_or_cpp_ext(ext) {
                    return Check::Parse(None);
                }
            }
            let Some((hash, old_ns, old_size)) = existing.get(rel) else {
                return Check::Parse(None);
            };
            let (ns, size) = if *walk_ns > 0 {
                (*walk_ns, *walk_size)
            } else {
                path_mtime_ns_and_size(abs).unwrap_or_default()
            };
            if ns > 0 && ns == *old_ns && size == *old_size {
                return Check::Clean;
            }
            match fs::read(abs) {
                Ok(bytes) if blake3::hash(&bytes).to_hex().as_str() == hash => Check::Refresh(ns, size),
                Ok(bytes) => Check::Parse(Some((bytes, ns / 1_000_000_000, ns))),
                Err(_) => Check::Parse(None),
            }
        }).collect();
        for ((abs, rel, _, size), check) in repo_files.into_iter().zip(checks) {
            match check {
                Check::Clean => {}
                Check::Refresh(ns, size) => store.refresh_unchanged_stat(&rel, &existing[&rel].0, ns, size)?,
                Check::Parse(data) => to_parse.push((abs, rel, size, data)),
            }
        }
    }
    timer.mark("list_files", &[]);

    // Stream parsing + FTS tokenization across all CPU cores into ONE bulk SQLite transaction
    // via a bounded `sync_channel` so parsing and DB writes overlap continuously while
    // keeping peak RAM strictly bounded. On fresh/`--force` bulk builds, defer secondary indexes
    // and use `PRAGMA synchronous = OFF` until commit (restoring `NORMAL` immediately after).
    let is_bulk_empty = force || existing.is_empty();
    let defer_indexes = is_bulk_empty && to_parse.len() >= 500;
    if defer_indexes {
        store.set_bulk_mode(true)?;
        store.drop_ingest_indexes()?;
    }

    let config_changed =
        store.get_meta("config_fingerprint")?.as_deref() != Some(&cfg_scan.fingerprint);
    let small = !is_bulk_empty && !config_changed && to_parse.len() + removed_paths.len() <= 100;
    let cpp_ctx_ref = cpp_ctx.has_c_or_cpp.then_some(&cpp_ctx);
    let parse = |(abs, rel, _size, preloaded): (PathBuf, String, i64, Option<(Vec<u8>, i64, i64)>)| {
        let outcome = match preloaded {
            Some((bytes, mtime, mtime_ns)) => parser::parse_file_with_bytes_detailed_with_cpp(
                repo_root,
                &abs,
                &rel,
                bytes,
                mtime,
                mtime_ns,
                cpp_ctx_ref,
            ),
            None => parser::parse_file_detailed_with_cpp(repo_root, &abs, &rel, cpp_ctx_ref),
        };
        match outcome {
            parser::ParseOutcome::Parsed(pf) => Some(store::prepare_parsed_file(pf)),
            parser::ParseOutcome::Skipped {
                reason,
                language,
                detail: _,
            } => {
                let (m, size) = if reason == crate::model::SkipReason::ReadError {
                    (0, 0) // Retry transient read errors on the next walk.
                } else {
                    path_mtime_ns_and_size(&abs).unwrap_or_default()
                };
                skipped_summary_acc
                    .lock()
                    .unwrap()
                    .record(reason, language, Some(&rel));
                // A recorded file that can't be read right now keeps its record.
                let unreadable = !skipped::is_recorded(reason) && skipped_before.contains_key(&rel);
                if skipped::is_recorded(reason) || unreadable {
                    let unchanged = unreadable || skipped_before.get(&rel) == Some(&(m, size));
                    let file = skipped::SkippedFile {
                        path: rel.clone(),
                        language,
                        reason,
                        size,
                        mtime_ns: m,
                        names: (!unchanged).then(|| skipped::called_names(&abs, language)),
                    };
                    skipped_files.lock().unwrap().push(file);
                }
                skipped.lock().unwrap().push((rel, m, size));
                None
            }
        }
    };
    let bulk_res: Result<(usize, usize, usize)> = (|| {
        // Only a bounded batch is materialized. Large indexes keep the streaming writer.
        let batch: Vec<_> = if small {
            std::mem::take(&mut to_parse).into_par_iter().filter_map(parse).collect()
        } else {
            Vec::new()
        };
        // A file indexed before and skipped now: its old symbols and links are stale.
        let newly_skipped = || -> Vec<String> {
            let files = skipped_files.lock().unwrap();
            files.iter().map(|f| &f.path).filter(|p| existing.contains_key(*p)).cloned().collect()
        };
        let changes = if small {
            let gone: Vec<_> = removed_paths.iter().cloned().chain(newly_skipped()).collect();
            store::ChangeSet::capture(&store, repo_root, &batch, &gone)?
        } else {
            None
        };
        let mut files_removed = match &keep_paths {
            Some(keep) => store.remove_missing_files(keep)?,
            None => 0,
        };
        files_removed += store.remove_files_by_paths(&newly_skipped())?;
        let (files_parsed, precomputed_cochanges) = if !batch.is_empty() {
            (store.write_changes(&batch, &mut timer)?, None)
        } else if !to_parse.is_empty() {
            // E3: during bulk streaming with concurrent main + FTS5 SQLite writers, reserve 2
            // logical threads on >=6-thread hosts when using the default global thread count.
            // Scoping a dedicated parse pool also releases thread-local tree-sitter parsers as
            // soon as `parse_write_stream` ends, lowering peak private memory.
            let avail = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1);
            let use_scoped_pool = is_bulk_empty
                && to_parse.len() >= 500
                && avail >= 6
                && rayon::current_num_threads() == avail;
            let worker_threads = if use_scoped_pool {
                avail - 2
            } else {
                rayon::current_num_threads()
            };
            let chan_cap = std::cmp::max(32, 2 * worker_threads);
            let (tx, rx) = std::sync::mpsc::sync_channel::<store::PreparedParsedFile>(chan_cap);
            std::thread::scope(|s| -> Result<(usize, Option<Vec<(String, String, f64)>>)> {
                let cochange_handle = s.spawn(move || git::extract_git_cochanges(repo_root, max_commits));
                s.spawn(move || {
                    if use_scoped_pool {
                        if let Ok(pool) = rayon::ThreadPoolBuilder::new()
                            .num_threads(worker_threads)
                            .build()
                        {
                            pool.install(|| parse_bounded(to_parse, |x| large_parse_cost(&x.1, x.2), &parse, tx));
                            return;
                        }
                    }
                    parse_bounded(to_parse, |x| large_parse_cost(&x.1, x.2), &parse, tx);
                });
                let parsed_n = store.upsert_prepared_stream(is_bulk_empty, rx.iter(), &mut timer)?;
                let cochanges = cochange_handle.join().ok();
                Ok((parsed_n, cochanges))
            })?
        } else {
            (0, None)
        };
        let mut ingest_indexes_built = !defer_indexes;
        // The streaming writer learns only now which files it skipped.
        files_removed += store.remove_files_by_paths(&newly_skipped())?;

        let cfg_fp = &cfg_scan.fingerprint;
        let need_edges = force || files_parsed > 0 || files_removed > 0
            || config_changed || !store.has_edges()?;
        let mut scoped = false;
        if let Some(changes) = changes {
            let membership = changes.membership_changed();
            if let Some(targets) = changes.targets(&store, &batch, None)? {
                if targets.is_empty() {
                    timer.skip_resolution(true);
                } else {
                    resolver::resolve_and_store_scoped_edges(
                        repo_root, &mut store, &targets, membership,
                        Some(std::sync::Arc::clone(&cfg_scan)), &mut timer,
                    )?;
                }
                scoped = true;
            }
        }
        let mut cochange_count = 0usize;
        if need_edges && !scoped {
            let cochanges = precomputed_cochanges
                .unwrap_or_else(|| git::extract_git_cochanges(repo_root, max_commits));
            cochange_count = cochanges.len();
            resolver::resolve_and_store_all_edges_bulk(
                repo_root,
                &mut store,
                &cochanges,
                Some(std::sync::Arc::clone(&cfg_scan)),
                defer_indexes,
                &mut timer,
            )?;
            if defer_indexes {
                ingest_indexes_built = true;
            }
            store.set_meta("cochange_pairs", &cochange_count.to_string())?;
            store.set_meta("config_fingerprint", cfg_fp)?;
        } else if git::git_head(repo_root) != store.get_meta("git_head")?
            || (scoped && (files_removed > 0 || batch.iter().any(|f| !existing.contains_key(&f.parsed.rel_path))
                || store.get_meta("cochange_limit")?.as_deref() != Some(&max_commits.to_string())))
        {
            cochange_count = refresh_cochanges(repo_root, &mut store, max_commits)?;
        } else if let Some(v) = store.get_meta("cochange_pairs")? {
            cochange_count = v.parse().unwrap_or(0);
        }
        if !ingest_indexes_built {
            store.create_ingest_indexes()?;
            timer.mark("ingest_indexes", &[]);
        }
        if need_edges {
            store.set_meta("cochange_limit", &max_commits.to_string())?;
        }
        Ok((files_parsed, files_removed, cochange_count))
    })();
    let (files_parsed, files_removed, cochange_count) = match bulk_res {
        Ok(v) => v,
        Err(e) => {
            if defer_indexes {
                let _ = store.set_bulk_mode(false);
            }
            return Err(e);
        }
    };

    let skipped_files = skipped_files.into_inner().unwrap();
    let still: HashSet<&str> = skipped_files.iter().map(|f| f.path.as_str()).collect();
    let readable_again: Vec<String> =
        skipped_before.keys().filter(|p| !still.contains(p.as_str())).cloned().collect();
    store.update_skipped_files(skipped_files, &readable_again)?;

    let mut final_skipped = skipped_summary_acc.into_inner().unwrap();
    final_skipped.add_unsupported(unsup_count, &unsup_samples);
    final_skipped.finalize();
    if final_skipped.unexpected_total() > 0 {
        let reasons: Vec<String> = final_skipped
            .by_reason
            .iter()
            .filter(|(k, _)| k.as_str() != crate::model::SkipReason::UnsupportedExtension.as_str())
            .map(|(k, v)| format!("{}={}", k, v))
            .collect();
        let sample_note = if final_skipped.sample_paths.is_empty() {
            String::new()
        } else {
            format!(" (e.g. {})", final_skipped.sample_paths.join(", "))
        };
        eprintln!(
            "[ripgraph] warning: skipped {} file(s) during index ({}){}",
            final_skipped.unexpected_total(),
            reasons.join(", "),
            sample_note
        );
    }

    let post_res: Result<(usize, usize, usize)> = (|| {
        let head = git::git_head(repo_root);
        let (dirty_res, dir_hashes): (Option<(Vec<String>, bool)>, Vec<(String, i64)>) =
            std::thread::scope(|s| {
                let dirty_h = head
                    .as_ref()
                    .map(|_| s.spawn(|| git::dirty_working_tree_status(repo_root)));
                let hashes: Vec<(String, i64)> = repo_dirs
                    .par_iter()
                    .filter_map(|(rel, _)| dir_entries_hash(repo_root, rel).map(|h| (rel.clone(), h)))
                    .collect();
                let dirty = dirty_h.and_then(|h| h.join().ok()).flatten();
                (dirty, hashes)
            });
        let mut meta_owned: Vec<(&'static str, String)> = Vec::with_capacity(6);
        if let Some(head) = head {
            meta_owned.push(("git_head", head));
            if let Some((dirty, _)) = dirty_res {
                let dfp = dirty_files_fingerprint(repo_root, &dirty);
                let mut sorted = dirty;
                sorted.sort();
                sorted.dedup();
                meta_owned.push(("dirty_tree_fp", dfp));
                meta_owned.push(("dirty_files_list", sorted.join("\n")));
            }
        }
        let mut cfg_stats: Vec<(String, i64, i64)> = Vec::with_capacity(cfg_scan.files.len());
        for (abs, rel) in &cfg_scan.files {
            let (m, sz) = path_mtime_ns_and_size(abs).unwrap_or((0, 0));
            cfg_stats.push((rel.clone(), m, sz));
        }
        if let Ok(json) = serde_json::to_string(&cfg_stats) {
            meta_owned.push(("config_file_stats", json));
        }
        if dir_hashes.len() == repo_dirs.len() {
            let mut skipped_vec = skipped.into_inner().unwrap();
            let skipped_overflow = skipped_vec.len() > MAX_STORED_SKIPPED_INPUTS;
            if skipped_overflow {
                skipped_vec.clear();
            } else {
                skipped_vec.sort_unstable();
            }
            let inputs = IndexInputs {
                skipped: skipped_vec,
                exclude: exclude_stat(repo_root),
                skipped_overflow,
            };
            meta_owned.push(("index_inputs", serde_json::to_string(&inputs)?));
        }
        if final_skipped.total > 0 {
            if let Ok(json) = serde_json::to_string(&final_skipped) {
                meta_owned.push(("last_index_skipped", json));
            }
        } else {
            meta_owned.push(("last_index_skipped", String::new()));
        }
        if cpp_ctx.has_c_or_cpp {
            meta_owned.push(("c_macro_fp", cpp_ctx.fingerprint.clone()));
        }
        let meta_refs: Vec<(&str, &str)> = meta_owned
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .collect();
        store.replace_dir_stats_and_meta(&dir_hashes, &meta_refs)?;

        let counts = if is_bulk_empty && files_removed == 0 {
            (files_parsed, store.last_bulk_symbols(), store.edge_count()?)
        } else {
            store.counts()?
        };
        timer.mark("meta", &[]);
        Ok(counts)
    })();
    if defer_indexes {
        let _ = store.set_bulk_mode(false);
    }
    let (files_total, symbols_total, edges_total) = post_res?;

    Ok(IndexStats {
        files_total,
        files_parsed,
        files_removed,
        symbols_total,
        edges_total,
        cochange_pairs: cochange_count,
        elapsed_ms: t0.elapsed().as_millis(),
        skipped: final_skipped,
    })
}

/// Fast incremental sync for specific modified file paths (or all dirty files if `paths` is empty).
pub fn sync_files(repo_root: &Path, paths: &[String]) -> Result<IndexStats> {
    sync_files_impl(repo_root, paths, false)
}

/// For each sync target whose file exists only under a different letter case (case-insensitive
/// NTFS/APFS after `git mv a.ts A.ts` or an editor rename), mark the stored spelling stale and
/// add the real on-disk spelling as a target. No-op on case-sensitive filesystems.
fn expand_case_only_renames(repo_root: &Path, paths: &[String]) -> (Vec<String>, HashSet<String>) {
    let mut out: Vec<String> = Vec::with_capacity(paths.len());
    let mut stale: HashSet<String> = HashSet::new();
    let mut listings: HashMap<PathBuf, Vec<std::ffi::OsString>> = HashMap::new();
    for raw in paths {
        out.push(raw.clone());
        if !cfg!(any(windows, target_os = "macos")) {
            continue;
        }
        let rel = raw.replace('\\', "/");
        let abs = repo_root.join(&rel);
        let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) else {
            continue;
        };
        if !abs.exists() {
            continue;
        }
        let names = listings.entry(parent.to_path_buf()).or_insert_with(|| {
            fs::read_dir(parent)
                .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
                .unwrap_or_default()
        });
        if names.iter().any(|n| n == name) {
            continue;
        }
        let want = name.to_string_lossy().to_lowercase();
        let Some(actual) = names
            .iter()
            .find(|n| n.to_string_lossy().to_lowercase() == want)
            .map(|n| n.to_string_lossy().into_owned())
        else {
            continue;
        };
        let new_rel = match rel.rsplit_once('/') {
            Some((d, _)) => format!("{}/{}", d, actual),
            None => actual,
        };
        stale.insert(rel);
        if !paths.contains(&new_rel) && !out.contains(&new_rel) {
            out.push(new_rel);
        }
    }
    (out, stale)
}

fn sync_files_impl(
    repo_root: &Path,
    paths: &[String],
    known_cfg_unchanged: bool,
) -> Result<IndexStats> {
    let mut timer = StageTimer::new();
    reset_parse_timings();
    sync_files_with_timer(
        repo_root,
        paths,
        known_cfg_unchanged,
        SyncDirtyMode::RunGit,
        &mut timer,
    )
}

fn sync_files_with_timer(
    repo_root: &Path,
    paths: &[String],
    known_cfg_unchanged: bool,
    dirty_mode: SyncDirtyMode,
    timer: &mut StageTimer,
) -> Result<IndexStats> {
    if paths.is_empty() {
        let t0 = Instant::now();
        let db_path = store::resolve_db_path(repo_root);
        if db_path.exists() {
            if let Ok(mut store) = GraphStore::open(repo_root) {
                let (files_total, symbols_total, edges_total) = store.counts()?;
                if files_total > 0
                    && store.get_meta("config_fingerprint").ok().flatten().is_some()
                {
                    if let (Some(cur_head), Some(stored_head)) = (
                        git::git_head(repo_root),
                        store.get_meta("git_head").ok().flatten(),
                    ) {
                        if cur_head == stored_head {
                            match check_stat_cache(&store, repo_root) {
                                StatCacheCheck::Clean => {
                                    timer.mark("stat_cache", &[("dirty", 0)]);
                                    let cochange_pairs = store
                                        .get_meta("cochange_pairs")
                                        .ok()
                                        .flatten()
                                        .and_then(|v| v.parse().ok())
                                        .unwrap_or(0);
                                    return Ok(IndexStats {
                                        files_total,
                                        files_parsed: 0,
                                        files_removed: 0,
                                        symbols_total,
                                        edges_total,
                                        cochange_pairs,
                                        elapsed_ms: t0.elapsed().as_millis(),
                                        skipped: Default::default(),
                                    });
                                }
                                StatCacheCheck::CleanAfterDirRefresh(dirs) => {
                                    let _ = store.upsert_dir_stats(&dirs);
                                    timer.mark("stat_cache", &[("dirty", 0)]);
                                    let cochange_pairs = store
                                        .get_meta("cochange_pairs")
                                        .ok()
                                        .flatten()
                                        .and_then(|v| v.parse().ok())
                                        .unwrap_or(0);
                                    return Ok(IndexStats {
                                        files_total,
                                        files_parsed: 0,
                                        files_removed: 0,
                                        symbols_total,
                                        edges_total,
                                        cochange_pairs,
                                        elapsed_ms: t0.elapsed().as_millis(),
                                        skipped: Default::default(),
                                    });
                                }
                                StatCacheCheck::DirtyTargets {
                                    targets,
                                    refreshed_dirs,
                                } => {
                                    timer.mark("stat_cache", &[("dirty", targets.len() as u128)]);
                                    drop(store);
                                    let stats = sync_files_with_timer(
                                        repo_root,
                                        &targets,
                                        true,
                                        SyncDirtyMode::StatCacheVerified,
                                        timer,
                                    )?;
                                    // Only now: a folder saved as seen hides its files.
                                    if !refreshed_dirs.is_empty() {
                                        GraphStore::open(repo_root)?.upsert_dir_stats(&refreshed_dirs)?;
                                    }
                                    return Ok(stats);
                                }
                                StatCacheCheck::ConfigTouched if config_differs(&store, repo_root) => {
                                    drop(store);
                                    return index_repo(repo_root, 300, false);
                                }
                                StatCacheCheck::ConfigTouched | StatCacheCheck::Fallback => {}
                            }
                            if let Some((dirty, any_config_dirty)) =
                                git::dirty_working_tree_status(repo_root)
                            {
                                if !any_config_dirty {
                                    let cur_dfp = dirty_files_fingerprint(repo_root, &dirty);
                                    let stored_dfp =
                                        store.get_meta("dirty_tree_fp").ok().flatten();
                                    let prev_dirty = load_prev_dirty_files(&store);
                                    let unchanged = match stored_dfp.as_deref() {
                                        Some(s) if !s.is_empty() => s == cur_dfp.as_str(),
                                        Some(_) => false,
                                        None => dirty.is_empty() && prev_dirty.is_empty(),
                                    };
                                    timer.mark("git_status", &[]);
                                    if unchanged {
                                        refresh_clean_cache(&mut store, repo_root)?;
                                        let cochange_pairs = store
                                            .get_meta("cochange_pairs")
                                            .ok()
                                            .flatten()
                                            .and_then(|v| v.parse().ok())
                                            .unwrap_or(0);
                                        return Ok(IndexStats {
                                            files_total,
                                            files_parsed: 0,
                                            files_removed: 0,
                                            symbols_total,
                                            edges_total,
                                            cochange_pairs,
                                            elapsed_ms: t0.elapsed().as_millis(),
                                            skipped: Default::default(),
                                        });
                                    }
                                    let sync_targets = union_dirty_paths(&dirty, &prev_dirty);
                                    if !sync_targets.is_empty() {
                                        drop(store);
                                        return sync_files_with_timer(
                                            repo_root,
                                            &sync_targets,
                                            true,
                                            SyncDirtyMode::Precomputed(dirty, any_config_dirty),
                                            timer,
                                        );
                                    }
                                }
                            }
                        } else if let (
                            Some((commit_changed, any_commit_cfg)),
                            Some((dirty, any_config_dirty)),
                        ) = (
                            git::changed_files_between_commits(repo_root, &stored_head, &cur_head),
                            git::dirty_working_tree_status(repo_root),
                        ) {
                            timer.mark("git_status", &[]);
                            if !any_commit_cfg && !any_config_dirty {
                                let prev_dirty = load_prev_dirty_files(&store);
                                let mut sync_targets = union_dirty_paths(&dirty, &prev_dirty);
                                sync_targets.extend(commit_changed);
                                sync_targets.sort();
                                sync_targets.dedup();
                                if sync_targets.is_empty() {
                                    let cochange_pairs = refresh_cochanges(repo_root, &mut store, 300)?;
                                    store.set_meta("git_head", &cur_head)?;
                                    save_dirty_tree_state(&store, repo_root, &dirty);
                                    let edges_total = store.edge_count()?;
                                    return Ok(IndexStats {
                                        files_total,
                                        files_parsed: 0,
                                        files_removed: 0,
                                        symbols_total,
                                        edges_total,
                                        cochange_pairs,
                                        elapsed_ms: t0.elapsed().as_millis(),
                                        skipped: Default::default(),
                                    });
                                }
                                if sync_targets.len() <= 100 {
                                    drop(store);
                                    return sync_files_with_timer(
                                        repo_root,
                                        &sync_targets,
                                        true,
                                        SyncDirtyMode::Precomputed(dirty, any_config_dirty),
                                        timer,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        return index_repo(repo_root, 300, false);
    }

    let t0 = Instant::now();
    let mut store = GraphStore::open_for_lookup(repo_root)?;
    let has_existing_files = store.has_files()?;

    let mut parsed_vec = Vec::new();
    let mut deleted_rels = Vec::new();
    let mut any_path_is_cfg = false;

    // Case-only renames (`a.ts` -> `A.ts`) on case-insensitive filesystems: the old path still
    // "exists" through the OS, so treat it as deleted and index the on-disk spelling instead.
    let (paths, case_stale_rels) = expand_case_only_renames(repo_root, paths);

    let any_c_or_cpp = paths.iter().any(|p| {
        let ext = Path::new(p).extension().and_then(|e| e.to_str()).unwrap_or("");
        cpp_prepass::is_c_or_cpp_ext(ext)
    });
    let sync_cpp_ctx = if any_c_or_cpp {
        let mut c_count = 0usize;
        let mut cpp_count = 0usize;
        let mut c_paths: Vec<PathBuf> = Vec::new();
        if let Ok(existing_files) = store.all_files() {
            // The same files a full index reads, or the comparison below would always fail.
            let unread = store.skipped_file_stats()?;
            for path in existing_files.iter().map(|f| &f.path).chain(unread.keys()) {
                let ext = Path::new(path)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if cpp_prepass::is_c_or_cpp_ext(&ext) {
                    if ext == "c" {
                        c_count += 1;
                    } else if ext != "h" {
                        cpp_count += 1;
                    }
                    let abs = repo_root.join(path);
                    if abs.metadata().is_ok_and(|m| m.is_file() && m.len() <= cpp_prepass::MAX_MACRO_FILE) {
                        c_paths.push(abs);
                    }
                }
            }
        }
        for raw in &paths {
            let abs = if Path::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                repo_root.join(raw)
            };
            let ext = abs
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if cpp_prepass::is_c_or_cpp_ext(&ext) && abs.is_file() && !c_paths.contains(&abs) {
                if ext == "c" {
                    c_count += 1;
                } else if ext != "h" {
                    cpp_count += 1;
                }
                c_paths.push(abs);
            }
        }
        let refs: Vec<&PathBuf> = c_paths.iter().collect();
        if refs.is_empty() {
            None
        } else {
            Some(cpp_prepass::scan_cpp_paths(&refs, cpp_count > c_count))
        }
    } else {
        None
    };
    // A header that came, went or changed can define macros other files are read with
    // (`GTEST_API_`): then every C and C++ file is read again, as in an index run.
    if let Some(ctx) = &sync_cpp_ctx {
        if store.get_meta("c_macro_fp")?.is_some_and(|fp| fp != ctx.fingerprint) {
            drop(store);
            return index_repo(repo_root, 300, false);
        }
    }

    let parse = |raw: &String| {
        let candidate = Path::new(raw);
        let abs = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            repo_root.join(candidate)
        };
        let rel = abs
            .strip_prefix(repo_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| raw.replace('\\', "/"));

        let missing = case_stale_rels.contains(&rel) || !abs.exists();
        let outcome = if missing {
            None
        } else {
            Some(parser::parse_file_detailed_with_cpp(
                repo_root,
                &abs,
                &rel,
                sync_cpp_ctx.as_ref(),
            ))
        };
        let skipped_file = match &outcome {
            Some(parser::ParseOutcome::Skipped { reason, language, .. }) if skipped::is_recorded(*reason) => {
                let (mtime_ns, size) = path_mtime_ns_and_size(&abs).unwrap_or_default();
                Some(skipped::SkippedFile {
                    path: rel.clone(),
                    language: *language,
                    reason: *reason,
                    size,
                    mtime_ns,
                    names: Some(skipped::called_names(&abs, *language)),
                })
            }
            _ => None,
        };
        (rel, missing, outcome, skipped_file)
    };
    let parsed_items: Vec<_> = if paths.len() > 1 {
        paths.par_iter().map(parse).collect()
    } else {
        paths.iter().map(parse).collect()
    };
    let existing = store.existing_file_hashes_for_paths(
        parsed_items.iter().map(|(rel, ..)| rel.as_str()),
    )?;
    let mut sync_skipped = crate::model::SkippedSummary::default();
    let mut had_transient_skip = false;
    let skipped_before = store.skipped_file_stats()?;
    let mut skipped_files = Vec::new();
    let mut readable_again = Vec::new();
    for (rel, missing, outcome, skipped_file) in parsed_items {
        match skipped_file {
            Some(f) => {
                // Its old symbols and links are stale.
                if existing.contains_key(&rel) {
                    deleted_rels.push(rel.clone());
                }
                skipped_files.push(f);
            }
            // `#!/usr/bin/env ruby` is gone from the file without an ending.
            None if matches!(&outcome, Some(parser::ParseOutcome::Skipped { reason: crate::model::SkipReason::UnsupportedExtension, .. })) => {
                if existing.contains_key(&rel) {
                    deleted_rels.push(rel.clone());
                }
                if skipped_before.contains_key(&rel) {
                    readable_again.push(rel.clone());
                }
            }
            None if matches!(&outcome, Some(parser::ParseOutcome::Skipped { .. })) => {}
            None if skipped_before.contains_key(&rel) => readable_again.push(rel.clone()),
            None => {}
        }
        if git::is_config_file_path(&rel) {
            any_path_is_cfg = true;
        }
        if missing {
            if existing.contains_key(&rel) {
                deleted_rels.push(rel);
            }
        } else if let Some(out) = outcome {
            match out {
                parser::ParseOutcome::Parsed(pf) => {
                    if let Some((_, hash, _)) = existing.get(&rel) {
                        if hash == &pf.hash {
                            store.refresh_unchanged_stat(&rel, hash, pf.mtime_ns, pf.file_size)?;
                            continue;
                        }
                    }
                    parsed_vec.push(pf);
                }
                parser::ParseOutcome::Skipped {
                    reason,
                    language,
                    detail,
                } => {
                    sync_skipped.record(reason, language, Some(&rel));
                    if reason == crate::model::SkipReason::ReadError {
                        had_transient_skip = true;
                    }
                    if reason != crate::model::SkipReason::UnsupportedExtension {
                        let extra = detail
                            .as_deref()
                            .map(|d| format!(": {}", d))
                            .unwrap_or_default();
                        eprintln!(
                            "[ripgraph] warning: skipping {} during sync ({}{})",
                            rel,
                            reason.as_str(),
                            extra
                        );
                    }
                }
            }
        }
    }
    sync_skipped.finalize();
    store.update_skipped_files(skipped_files, &readable_again)?;

    let files_parsed = parsed_vec.len();
    let prepared: Vec<_> = parsed_vec.into_iter().map(store::prepare_parsed_file).collect();
    let changes = if !any_path_is_cfg && has_existing_files {
        store::ChangeSet::capture(&store, repo_root, &prepared, &deleted_rels)?
    } else {
        None
    };

    let removed = if !deleted_rels.is_empty() {
        store.remove_files_by_paths(&deleted_rels)?
    } else {
        0
    };

    if !prepared.is_empty() {
        store.upsert_prepared_files(&prepared)?;
    }
    timer.mark("parse_upsert", &[("parsed", files_parsed as u128), ("removed", removed as u128)]);

    // Fast config check: if HEAD is unchanged and `git status` reports zero dirty config files
    // and none of `paths` is a config file, skip walking the entire repo tree for `config_fingerprint`!
    let cur_head = git::git_head(repo_root);
    let stored_head = store.get_meta("git_head").ok().flatten();
    let head_unchanged = cur_head.is_some() && cur_head == stored_head;
    let stat_cache_verified = matches!(dirty_mode, SyncDirtyMode::StatCacheVerified);
    if !stat_cache_verified {
        // Explicit sync can refresh directory hashes without visiting every new sibling.
        store.set_meta("index_inputs", "")?;
    }
    let dirty_status = match dirty_mode {
        SyncDirtyMode::RunGit => git::dirty_working_tree_status(repo_root),
        SyncDirtyMode::Precomputed(dirty, any_cfg) => Some((dirty, any_cfg)),
        SyncDirtyMode::StatCacheVerified => None,
    };
    let stored_cfg_fp = store.get_meta("config_fingerprint")?;
    let cfg_proved_unchanged = !any_path_is_cfg
        && stored_cfg_fp.is_some()
        && (known_cfg_unchanged
            || stat_cache_verified
            || (head_unchanged
                && dirty_status
                    .as_ref()
                    .map(|(_, any_cfg)| !*any_cfg)
                    .unwrap_or(false)));
    if any_path_is_cfg || !cfg_proved_unchanged {
        resolver::invalidate_config_scan(repo_root);
    }
    let (config_changed, fresh_cfg_fp, sync_cfg_scan) = if cfg_proved_unchanged {
        let fast_cfg = stored_cfg_fp.clone().and_then(|fp| {
            let raw = store.get_meta("config_files").ok().flatten()?;
            let rels: Vec<String> = serde_json::from_str(&raw).ok()?;
            resolver::config_scan_from_persisted(repo_root, &rels, fp)
        });
        (false, None, fast_cfg)
    } else {
        let scan = resolver::config_scan(repo_root);
        let ch = stored_cfg_fp.as_deref() != Some(scan.fingerprint.as_str());
        let fp = scan.fingerprint.clone();
        (ch, Some(fp), Some(scan))
    };
    timer.mark("git_status", &[]);

    let mut cochange_count: usize = store
        .get_meta("cochange_pairs")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    if files_parsed > 0 || removed > 0 || config_changed {
        let mut did_scoped = false;
        if let Some(changes) = changes.filter(|_| !config_changed) {
            let files_added_or_deleted = changes.membership_changed();
            if let Some(affected_vec) = changes.targets(&store, &prepared, Some(timer))? {
                if affected_vec.is_empty() {
                    timer.skip_resolution(false);
                }
                let pairs = std::thread::scope(|scope| -> Result<_> {
                    let log = (!head_unchanged).then(|| {
                        scope.spawn(|| git::extract_git_cochanges(repo_root, 300))
                    });
                    resolver::resolve_and_store_scoped_edges(
                        repo_root,
                        &mut store,
                        &affected_vec,
                        files_added_or_deleted,
                        sync_cfg_scan.clone(),
                        timer,
                    )?;
                    log.map(|h| h.join().map_err(|_| anyhow::anyhow!("Git history worker panicked")))
                        .transpose()
                })?;
                if let Some(pairs) = pairs {
                    cochange_count = store_cochanges(&mut store, &pairs)?;
                    if let Some(ref h) = cur_head {
                        let _ = store.set_meta("git_head", h);
                    }
                }
                did_scoped = true;
            }
        }

        if !did_scoped {
            std::thread::scope(|scope| {
                let log = scope.spawn(|| git::extract_git_cochanges(repo_root, 300));
                resolver::resolve_with_history(
                    repo_root,
                    &mut store,
                    resolver::History::Pending(log, &mut cochange_count),
                    sync_cfg_scan.clone(),
                    timer,
                )
            })?;
            store.set_meta("cochange_pairs", &cochange_count.to_string())?;
            store.set_meta("cochange_limit", "300")?;
            if let Some(ref fp) = fresh_cfg_fp {
                store.set_meta("config_fingerprint", fp)?;
            }
            if let Some(ref h) = cur_head {
                let _ = store.set_meta("git_head", h);
            }
        } else if let Some(ref fp) = fresh_cfg_fp {
            store.set_meta("config_fingerprint", fp)?;
        }
    } else if !head_unchanged {
        cochange_count = refresh_cochanges(repo_root, &mut store, 300)?;
        if let Some(ref h) = cur_head {
            let _ = store.set_meta("git_head", h);
        }
    }

    if !had_transient_skip {
        if let Some((dirty, _)) = dirty_status {
            save_dirty_tree_state(&store, repo_root, &dirty);
        } else if stat_cache_verified {
            let mut touched_rels: Vec<String> = prepared.iter().map(|p| p.parsed.rel_path.clone()).collect();
            touched_rels.extend(deleted_rels.iter().cloned());
            if !touched_rels.is_empty() {
                append_prev_dirty_files(&store, &touched_rels);
            }
        }
    }
    let mut dir_refresh_rels: Vec<String> = prepared.iter().map(|p| p.parsed.rel_path.clone()).collect();
    dir_refresh_rels.extend(deleted_rels.iter().cloned());
    if !dir_refresh_rels.is_empty() {
        refresh_dir_stats_for_paths(&mut store, repo_root, &dir_refresh_rels);
    }
    if fresh_cfg_fp.is_some() {
        if let Some(ref scan) = sync_cfg_scan {
            save_config_file_stats(&store, &scan.files);
        }
    }

    let (files_total, symbols_total, edges_total) = store.counts()?;
    timer.mark("meta", &[]);

    Ok(IndexStats {
        files_total,
        files_parsed,
        files_removed: removed,
        symbols_total,
        edges_total,
        cochange_pairs: cochange_count,
        elapsed_ms: t0.elapsed().as_millis(),
        skipped: sync_skipped,
    })
}

fn ensure_synced(repo_root: &Path, auto_sync: bool) -> Result<GraphStore> {
    ensure_synced_with(repo_root, auto_sync, GraphStore::open)
}

fn ensure_synced_with(
    repo_root: &Path,
    auto_sync: bool,
    open: fn(&Path) -> Result<GraphStore>,
) -> Result<GraphStore> {
    let db_path = store::resolve_db_path(repo_root);
    if !db_path.exists() {
        let _ = index_repo(repo_root, 400, false)?;
        return open(repo_root);
    }
    if auto_sync {
        let mut store = open(repo_root)?;
        // After a schema upgrade (or interrupted first build), the DB file exists but `files` is empty:
        // always rebuild automatically so upgrades never require a manual `ripgraph index`.
        if !store.has_files()? {
            drop(store);
            let _ = index_repo(repo_root, 400, false)?;
            return open(repo_root);
        }
        // Fast path on git repos: if HEAD matches last indexed commit, check the parallel stat
        // cache first (Phase 5.3: ~25-40ms vs ~115ms for `git status`), falling back to git status
        // if configs changed or >32 dirs changed.
        let stored_cfg_fp = store.get_meta("config_fingerprint").ok().flatten();
        if stored_cfg_fp.is_some() {
            if let (Some(cur_head), Some(stored_head)) = (
                git::git_head(repo_root),
                store.get_meta("git_head").ok().flatten(),
            ) {
                if cur_head == stored_head {
                    match check_stat_cache(&store, repo_root) {
                        StatCacheCheck::Clean => {
                            return Ok(store);
                        }
                        StatCacheCheck::CleanAfterDirRefresh(dirs) => {
                            let _ = store.upsert_dir_stats(&dirs);
                            return Ok(store);
                        }
                        StatCacheCheck::DirtyTargets {
                            targets,
                            refreshed_dirs,
                        } => {
                            drop(store);
                            let mut timer = StageTimer::new();
                            reset_parse_timings();
                            let _ = sync_files_with_timer(
                                repo_root,
                                &targets,
                                true,
                                SyncDirtyMode::StatCacheVerified,
                                &mut timer,
                            )?;
                            let mut store = open(repo_root)?;
                            let _ = store.upsert_dir_stats(&refreshed_dirs);
                            return Ok(store);
                        }
                        StatCacheCheck::ConfigTouched if config_differs(&store, repo_root) => {
                            drop(store);
                            let _ = index_repo(repo_root, 400, false)?;
                            return open(repo_root);
                        }
                        StatCacheCheck::ConfigTouched | StatCacheCheck::Fallback => {}
                    }
                    if let Some((dirty, any_config_dirty)) =
                        git::dirty_working_tree_status(repo_root)
                    {
                        if !any_config_dirty {
                            let cur_dfp = dirty_files_fingerprint(repo_root, &dirty);
                            let stored_dfp = store.get_meta("dirty_tree_fp").ok().flatten();
                            let prev_dirty = load_prev_dirty_files(&store);
                            let unchanged = match stored_dfp.as_deref() {
                                Some(s) if !s.is_empty() => s == cur_dfp.as_str(),
                                Some(_) => false,
                                None => dirty.is_empty() && prev_dirty.is_empty(),
                            };
                            if unchanged {
                                refresh_clean_cache(&mut store, repo_root)?;
                                return Ok(store);
                            }
                            let sync_targets = union_dirty_paths(&dirty, &prev_dirty);
                            if !sync_targets.is_empty() {
                                drop(store);
                                let mut timer = StageTimer::new();
                                reset_parse_timings();
                                let _ = sync_files_with_timer(
                                    repo_root,
                                    &sync_targets,
                                    true,
                                    SyncDirtyMode::Precomputed(dirty, any_config_dirty),
                                    &mut timer,
                                )?;
                                return open(repo_root);
                            }
                        }
                    }
                } else if let (
                    Some((commit_changed, any_commit_cfg)),
                    Some((dirty, any_config_dirty)),
                ) = (
                    git::changed_files_between_commits(repo_root, &stored_head, &cur_head),
                    git::dirty_working_tree_status(repo_root),
                ) {
                    if !any_commit_cfg && !any_config_dirty {
                        let prev_dirty = load_prev_dirty_files(&store);
                        let mut sync_targets = union_dirty_paths(&dirty, &prev_dirty);
                        sync_targets.extend(commit_changed);
                        sync_targets.sort();
                        sync_targets.dedup();
                        if sync_targets.is_empty() {
                            refresh_cochanges(repo_root, &mut store, 300)?;
                            store.set_meta("git_head", &cur_head)?;
                            save_dirty_tree_state(&store, repo_root, &dirty);
                            return Ok(store);
                        }
                        if sync_targets.len() <= 100 {
                            drop(store);
                            let mut timer = StageTimer::new();
                            reset_parse_timings();
                            let _ = sync_files_with_timer(
                                repo_root,
                                &sync_targets,
                                true,
                                SyncDirtyMode::Precomputed(dirty, any_config_dirty),
                                &mut timer,
                            )?;
                            return open(repo_root);
                        }
                    }
                }
            }
        }
        resolver::invalidate_config_scan(repo_root);
        let cfg_fp = resolver::config_fingerprint(repo_root);
        let config_changed = stored_cfg_fp.as_deref() != Some(cfg_fp.as_str());
        if !config_changed {
            if let (Some(cur_head), Some(stored_head)) = (
                git::git_head(repo_root),
                store.get_meta("git_head").ok().flatten(),
            ) {
                if cur_head == stored_head {
                    if let Some(dirty) = git::dirty_supported_files(repo_root) {
                        let prev_dirty = load_prev_dirty_files(&store);
                        let cur_dfp = dirty_files_fingerprint(repo_root, &dirty);
                        let stored_dfp = store.get_meta("dirty_tree_fp").ok().flatten();
                        let unchanged = match stored_dfp.as_deref() {
                            Some(s) => s == cur_dfp.as_str(),
                            None => dirty.is_empty() && prev_dirty.is_empty(),
                        };
                        if unchanged {
                            return Ok(store);
                        }
                        let sync_targets = union_dirty_paths(&dirty, &prev_dirty);
                        if !sync_targets.is_empty() {
                            drop(store);
                            let _ = sync_files(repo_root, &sync_targets)?;
                            return open(repo_root);
                        }
                    }
                }
            }
        }
        drop(store);
        let _ = index_repo(repo_root, 400, false)?;
    }
    open(repo_root)
}

/// Extract hyphenated CLI flags / config options / error codes (e.g. `unused-import`,
/// `ignore-paths`, `private-members`, `setup-show`) for exact FTS5 phrase matching.
fn extract_hyphenated_phrases(task: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in task.split_whitespace() {
        let cleaned = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        if cleaned.contains('-') {
            let parts: Vec<&str> = cleaned.split('-').filter(|p| p.len() >= 2).collect();
            if parts.len() >= 2 && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_alphanumeric())) {
                let low = cleaned.to_ascii_lowercase();
                if seen.insert(low.clone()) {
                    out.push(low);
                }
            }
        }
    }
    out
}

/// Fast line-level scan over the top `files_fts` production files (`<= 12` files, `<2ms`) that maps
/// matching source lines directly onto their innermost enclosing function/method/class symbol.
fn score_top_file_symbols_by_lines(
    repo_root: &Path,
    graph: &CodeGraph,
    file_fts_hits: &[(i64, f64)],
    q_tokens: &[String],
    hyphen_phrases: &[String],
    mentions_test: bool,
) -> Vec<(i64, f64, usize)> {
    if file_fts_hits.is_empty() || q_tokens.is_empty() {
        return Vec::new();
    }

    // Build weighted search needles (hyphenated phrases + query tokens >= 3 chars)
    let mut needles: Vec<(String, f64)> = Vec::new();
    let mut seen_needles = HashSet::new();
    for ph in hyphen_phrases {
        if seen_needles.insert(ph.clone()) {
            needles.push((ph.clone(), 4.5));
        }
        let under = ph.replace('-', "_");
        if seen_needles.insert(under.clone()) {
            needles.push((under, 4.0));
        }
    }
    for tok in q_tokens {
        let low = tok.to_ascii_lowercase();
        if low.len() < 3 || !seen_needles.insert(low.clone()) {
            continue;
        }
        let w = if low.contains('_') || low.len() >= 9 {
            3.0
        } else if low.len() >= 6 {
            2.0
        } else {
            1.1
        };
        needles.push((low, w));
        if needles.len() >= 24 {
            break;
        }
    }
    if needles.is_empty() {
        return Vec::new();
    }

    // Filter to top 12 eligible production files with score >= 25% of top production file
    let mut top_fids: Vec<(i64, f64)> = Vec::new();
    for &(fid, sc) in file_fts_hits {
        let Some(frec) = graph.files.get(&fid) else {
            continue;
        };
        let pl = frec.path.to_ascii_lowercase();
        let is_t = frec.is_test || pl.starts_with("testing/") || pl.contains("/testing/");
        if !mentions_test && is_t {
            continue;
        }
        if pl.contains("/static/")
            || pl.contains("/vendor/")
            || pl.contains("/_vendor/")
            || pl.contains("/third_party/")
            || (pl.contains("/packages/") && pl.ends_with(".py"))
            || pl.contains("jquery")
        {
            continue;
        }
        top_fids.push((fid, sc));
        if top_fids.len() >= 12 {
            break;
        }
    }
    let max_f = top_fids.first().map(|x| x.1).unwrap_or(0.0).max(1e-9);
    let mut results: Vec<(i64, f64, usize)> = Vec::new();

    for (fid, fsc) in top_fids {
        if fsc < max_f * 0.25 {
            break;
        }
        let Some(frec) = graph.files.get(&fid) else {
            continue;
        };
        let Some(sids) = graph.symbols_by_file.get(&fid) else {
            continue;
        };
        if sids.is_empty() {
            continue;
        }
        let abs = repo_root.join(&frec.path);
        let Ok(content) = std::fs::read_to_string(&abs) else {
            continue;
        };
        if content.len() > 250_000 {
            continue;
        }

        // Collect candidate symbols in this file ordered innermost-first (prefer Function/Method over Class)
        let mut syms: Vec<&crate::model::Symbol> = sids
            .iter()
            .filter_map(|id| graph.symbols.get(id))
            .filter(|s| mentions_test || !s.is_test)
            .filter(|s| {
                !matches!(
                    s.kind,
                    crate::model::SymbolKind::Heading | crate::model::SymbolKind::Module
                )
            })
            .collect();
        if syms.is_empty() {
            continue;
        }
        syms.sort_by_key(|s| {
            let is_callable = matches!(
                s.kind,
                crate::model::SymbolKind::Function | crate::model::SymbolKind::Method
            );
            let span = s.end_line.saturating_sub(s.start_line);
            (!is_callable as usize, span)
        });

        // Map matched lines to enclosing symbols, tracking distinct matched needle indices per symbol
        let mut sym_needles: std::collections::HashMap<i64, HashSet<usize>> =
            std::collections::HashMap::new();
        let mut sym_hits: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();

        for (idx0, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let line_l = line.to_ascii_lowercase();
            let mut matched_idx: Vec<usize> = Vec::new();
            for (ni, (needle, _)) in needles.iter().enumerate() {
                if line_l.contains(needle.as_str()) {
                    matched_idx.push(ni);
                }
            }
            if matched_idx.is_empty() {
                continue;
            }
            let ln = idx0 + 1;
            // Find the innermost enclosing symbol covering `ln`
            if let Some(enclosing) = syms.iter().find(|s| s.start_line <= ln && ln <= s.end_line) {
                let set = sym_needles.entry(enclosing.id).or_default();
                let mut line_w = 0.0;
                for &ni in &matched_idx {
                    let is_new = set.insert(ni);
                    let w = needles[ni].1;
                    // Count first occurrence of a term in a function at full weight, repeats at 0.18x
                    line_w += if is_new { w } else { w * 0.18 };
                }
                // Extra bonus when >= 2 query terms appear on the SAME line!
                if matched_idx.len() >= 2 {
                    line_w *= 1.35;
                }
                *sym_hits.entry(enclosing.id).or_insert(0.0) += line_w;
            }
        }

        for (sid, raw_w) in sym_hits {
            let distinct = sym_needles.get(&sid).map(|s| s.len()).unwrap_or(0);
            if distinct > 0 {
                let score = raw_w * (1.0 + (distinct as f64).ln() * 0.45);
                results.push((sid, score, distinct));
            }
        }
    }

    results
}

pub fn run_query(
    repo_root: &Path,
    task: &str,
    budget_tokens: usize,
    depth: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let q_tokens = graph::tokenize_query(task);
    let hyphen_phrases = extract_hyphenated_phrases(task);
    // Q5: Run symbol FTS and file FTS (+ optional phrase FTS) concurrently for heavier multi-term
    // or phrase queries. For short 1-2 term queries without hyphen phrases, `fts_search_files`
    // completes in <1 ms on the already-open connection, whereas opening a second WAL+FTS handle
    // incurs ~10 ms of SQLite 3.54+ Windows SHM open/close overhead.
    let (fts_hits, mut file_fts_hits, phrase_hits) =
        if q_tokens.len() <= 2 && hyphen_phrases.is_empty() {
            (
                store.fts_search_symbols(&q_tokens, 200).unwrap_or_default(),
                store.fts_search_files(&q_tokens, 60).unwrap_or_default(),
                Vec::new(),
            )
        } else {
            std::thread::scope(|scope| {
                let db_path = &store.db_path;
                let q_toks = &q_tokens;
                let h_phrases = &hyphen_phrases;
                let file_handle = scope.spawn(move || {
                    let Ok(ro) = GraphStore::open_readonly_with_fts(db_path) else {
                        return None;
                    };
                    let fh = ro.fts_search_files(q_toks, 60).unwrap_or_default();
                    let ph = if !h_phrases.is_empty() {
                        ro.fts_search_file_phrases(h_phrases, 35)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    Some((fh, ph))
                });
                let sh = store.fts_search_symbols(&q_tokens, 200).unwrap_or_default();
                let (fh, ph) = match file_handle.join().ok().flatten() {
                    Some(pair) => pair,
                    None => (
                        store.fts_search_files(&q_tokens, 60).unwrap_or_default(),
                        if !hyphen_phrases.is_empty() {
                            store
                                .fts_search_file_phrases(&hyphen_phrases, 35)
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        },
                    ),
                };
                (sh, fh, ph)
            })
        };

    // Fuse exact hyphenated phrase hits (`unused-import`, `ignore-paths`, `private-members`)
    if !phrase_hits.is_empty() {
        if !phrase_hits.is_empty() {
            let max_base = file_fts_hits
                .iter()
                .map(|x| x.1)
                .fold(0.0_f64, f64::max)
                .max(1.0);
            let max_ph = phrase_hits
                .iter()
                .map(|x| x.1)
                .fold(0.0_f64, f64::max)
                .max(1e-9);
            let mut merged: std::collections::HashMap<i64, f64> =
                file_fts_hits.into_iter().collect();
            for (fid, psc) in phrase_hits {
                let norm_boost = (psc / max_ph) * max_base * 0.70;
                *merged.entry(fid).or_insert(0.0) += norm_boost;
            }
            let mut v: Vec<(i64, f64)> = merged.into_iter().collect();
            // File ids follow parse-completion order: break score ties by path instead.
            let ids: Vec<i64> = v.iter().map(|x| x.0).collect();
            let paths: HashMap<i64, String> = store
                .files_by_ids(&ids)
                .unwrap_or_default()
                .into_iter()
                .map(|f| (f.id, f.path))
                .collect();
            v.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| paths.get(&a.0).cmp(&paths.get(&b.0)))
                    .then_with(|| a.0.cmp(&b.0))
            });
            file_fts_hits = v;
        }
    }

    let total_files = store.file_count().unwrap_or(0);

    let graph = if total_files > 120 {
        // Fast lazy subgraph path for medium/large repos: avoids deserializing 8K+ symbols and
        // 32K+ edges on every cold CLI call (`~98ms` -> `~25-35ms`).
        let mut cand_fids: HashSet<i64> = file_fts_hits.iter().map(|&(fid, _)| fid).collect();
        let sym_ids: Vec<i64> = fts_hits.iter().map(|&(sid, _)| sid).collect();
        for fid in store.file_ids_for_symbol_ids(&sym_ids).unwrap_or_default() {
            cand_fids.insert(fid);
        }
        // Also pull exact symbol-name matches via SQLite index (`idx_symbols_name`)
        let exact_names: Vec<String> = task
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| w.len() >= 4)
            .map(|w| w.to_ascii_lowercase())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .take(24)
            .collect();
        for fid in store
            .file_ids_for_exact_names(&exact_names)
            .unwrap_or_default()
        {
            cand_fids.insert(fid);
        }

        if cand_fids.is_empty() {
            CodeGraph::build(Vec::new(), Vec::new(), Vec::new())
        } else {
            // Only paths are needed to select candidates and break ties.
            let path_of = store.file_paths_by_id()?;
            let path_fn = |id: i64| path_of.get(&id).map(String::as_str).unwrap_or("");
            let mut fid_vec: Vec<i64> = cand_fids.iter().copied().collect();
            // `edges_for_file_ids` only scans the first 200 ids: order by path (content-stable)
            // rather than by row id, which differs between a fresh index and a synced DB.
            fid_vec.sort_unstable_by(|a, b| {
                path_fn(*a).cmp(path_fn(*b)).then(a.cmp(b))
            });
            let edges = store.edges_for_file_ids(&fid_vec, 3500, &path_fn)?;
            // Pull top 1-hop neighbor files connected to our candidate set (capped at 35)
            let mut neighbor_counts: std::collections::HashMap<i64, usize> =
                std::collections::HashMap::new();
            for e in &edges {
                if !cand_fids.contains(&e.src_file_id) {
                    *neighbor_counts.entry(e.src_file_id).or_insert(0) += 1;
                }
                if !cand_fids.contains(&e.dst_file_id) {
                    *neighbor_counts.entry(e.dst_file_id).or_insert(0) += 1;
                }
            }
            let mut nb_vec: Vec<(i64, usize)> = neighbor_counts.into_iter().collect();
            // Tie-break equal neighbor counts by path so the 35-file cut is deterministic.
            nb_vec.sort_by(|a, b| {
                b.1.cmp(&a.1).then_with(|| path_fn(a.0).cmp(path_fn(b.0)))
            });
            drop(path_of);
            for (nfid, _) in nb_vec.into_iter().take(35) {
                cand_fids.insert(nfid);
            }

            let mut all_fids: Vec<i64> = cand_fids.iter().copied().collect();
            all_fids.sort_unstable();
            let mut files = store.files_by_ids(&all_fids)?;
            files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
            let symbols = store.symbols_for_file_ids(&all_fids)?;
            let filtered_edges: Vec<crate::model::GraphEdge> = edges
                .into_iter()
                .filter(|e| cand_fids.contains(&e.src_file_id) && cand_fids.contains(&e.dst_file_id))
                .collect();
            CodeGraph::build(files, symbols, filtered_edges)
        }
    } else {
        let files = store.all_files()?;
        let symbols = store.all_symbols()?;
        let edges = store.all_edges()?;
        CodeGraph::build(files, symbols, edges)
    };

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

    let line_sym_hits = score_top_file_symbols_by_lines(
        repo_root,
        &graph,
        &file_fts_hits,
        &q_tokens,
        &hyphen_phrases,
        mentions_test,
    );

    let (mut candidates, call_paths, has_exact) = graph.retrieve_query_candidates_with_signals(
        task,
        &fts_hits,
        &file_fts_hits,
        &line_sym_hits,
        depth,
        40,
    );
    release_graph(graph);

    let clf_used =
        reranker::rerank_query_candidates(repo_root, task, &mut candidates, has_exact, classifier);

    Ok(packer::pack_query_result(
        repo_root,
        &repo_display_name(repo_root),
        task,
        &clf_used,
        &candidates,
        &call_paths,
        budget_tokens,
        format,
    ))
}

pub fn run_impact(
    repo_root: &Path,
    symbol_query: &str,
    task_hint: Option<&str>,
    depth: usize,
    hub_cap: usize,
    budget_tokens: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_multi_impact(
        repo_root,
        &[symbol_query.to_string()],
        task_hint,
        depth,
        hub_cap,
        budget_tokens,
        classifier,
        format,
        auto_sync,
        false,
        ImpactDirection::Callers,
    )
}

pub fn run_multi_impact(
    repo_root: &Path,
    symbol_queries: &[String],
    task_hint: Option<&str>,
    depth: usize,
    hub_cap: usize,
    budget_tokens: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
    include_tests: bool,
    direction: ImpactDirection,
) -> Result<String> {
    run_multi_impact_with_options(
        repo_root,
        symbol_queries,
        task_hint,
        depth,
        hub_cap,
        budget_tokens,
        false,
        classifier,
        format,
        auto_sync,
        include_tests,
        direction,
    )
}

/// When the asked line starts a function in the target that is no symbol (`handler: () => 1` in a test), the callees are
/// those of that function.
fn callees_of_asked_function(
    repo_root: &Path,
    graph: &mut CodeGraph,
    report: &mut model::ImpactReport,
    query: &str,
    depth: usize,
    direction: ImpactDirection,
    asked: &mut Option<parser::JsFile>,
) -> Result<()> {
    let line = CodeGraph::split_path_and_sym(query.trim()).and_then(|(_, line)| line.parse::<usize>().ok());
    let Some(line) = line.filter(|&line| direction != ImpactDirection::Callers && report.target.start_line < line) else { return Ok(()) };
    let path = repo_root.join(&report.target.file_path);
    let file = match asked.take() {
        Some(file) if file.path == path => asked.insert(file),
        _ => asked.insert(parser::JsFile::read(path)),
    };
    let Some(inner) = file.function_at(line) else { return Ok(()) };
    graph.keep_calls_on(report.target.id, inner.start_line..=inner.end_line);
    let own = graph.compute_impact(query, depth)?;
    (report.forward_deps, report.forward_chains, report.forward_hop1) = (own.forward_deps, own.forward_chains, own.forward_hop1);
    report.callees_of = Some(inner);
    Ok(())
}

pub fn run_multi_impact_with_options(
    repo_root: &Path,
    symbol_queries: &[String],
    task_hint: Option<&str>,
    depth: usize,
    hub_cap: usize,
    budget_tokens: usize,
    budget_per_symbol: bool,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
    include_tests: bool,
    direction: ImpactDirection,
) -> Result<String> {
    let t_total = Instant::now();
    let t_sync = Instant::now();
    let store = if symbol_queries.len() == 1 {
        if !auto_sync {
            match GraphStore::try_open_readonly_for_lookup(repo_root)? {
                Some(s) => s,
                None => ensure_synced_with(repo_root, false, GraphStore::open_for_lookup)?,
            }
        } else {
            ensure_synced_with(repo_root, true, GraphStore::open_for_lookup)?
        }
    } else {
        ensure_synced(repo_root, auto_sync)?
    };
    let sync_ms = t_sync.elapsed().as_millis();

    let per_budget = if budget_per_symbol {
        budget_tokens.max(500)
    } else {
        (budget_tokens / symbol_queries.len().max(1)).max(500)
    };

    let mut chunks = Vec::new();
    let mut seen_targets: HashSet<(i64, Option<usize>)> = HashSet::new();
    let t_fc = Instant::now();
    let file_cache: Option<HashMap<i64, model::FileRecord>> = if symbol_queries.len() > 1 {
        Some(
            store
                .all_files()?
                .into_iter()
                .map(|f| (f.id, f))
                .collect(),
        )
    } else {
        None
    };
    let mut load_ms = if file_cache.is_some() {
        t_fc.elapsed().as_millis()
    } else {
        0u128
    };
    let mut query_ms = 0u128;
    let mut pack_ms = 0u128;
    let mut sub_files_sum = 0usize;
    let mut sub_syms_sum = 0usize;
    let mut sub_edges_sum = 0usize;

    let mut asked = None;
    for q in symbol_queries {
        let t_load = Instant::now();
        let mut graph = store.load_impact_subgraph_cached(q, depth, direction, file_cache.as_ref())?;
        load_ms += t_load.elapsed().as_millis();
        sub_files_sum += graph.files.len();
        sub_syms_sum += graph.symbols.len();
        sub_edges_sum += graph.edges.len();

        let t_q = Instant::now();
        let mut report = graph.compute_impact(q, depth)?;
        callees_of_asked_function(repo_root, &mut graph, &mut report, q, depth, direction, &mut asked)?;
        if !seen_targets.insert((report.target.id, report.callees_of.as_ref().map(|inner| inner.start_line))) {
            query_ms += t_q.elapsed().as_millis();
            continue;
        }
        let test_paths = graph.test_file_paths();
        let clf_used = if direction == ImpactDirection::Callees {
            "structural(callees)".to_string()
        } else {
            let mut clf_label = if let Some(t) = task_hint {
                let (name, triage) = reranker::triage_impact_callers(
                    repo_root,
                    t,
                    &report.target,
                    &mut report.hop1_callers,
                    report.prod_hop1_count,
                    hub_cap,
                    &test_paths,
                    classifier,
                );
                report.risk_triage = triage;
                name
            } else {
                "structural(auto-fit)".to_string()
            };

            if !report.unresolved_same_name.is_empty() {
                let verdicts = reranker::disambiguate_unresolved_calls(
                    repo_root,
                    &report.target,
                    &report.unresolved_same_name,
                    classifier,
                );
                if !verdicts.is_empty() {
                    // Laya only vets unresolved call sites; name-only resolved callers keep
                    // coverage `partial`.
                    if verdicts.iter().all(|v| !v.likely_match)
                        && report.name_only_callers == 0
                        && report.coverage_note.is_empty()
                    {
                        report.coverage = "semantic-verified".to_string();
                    }
                    report.unresolved_verdicts = verdicts;
                    if !clf_label.starts_with("laya") && !clf_label.starts_with("clef") {
                        clf_label = "laya(disambig)".to_string();
                    }
                }
            }
            clf_label
        };

        apply_impact_caps(&mut report, hub_cap, hub_cap + 6);
        query_ms += t_q.elapsed().as_millis();

        let t_pack = Instant::now();
        chunks.push(packer::pack_impact_result(
            repo_root,
            &report,
            &clf_used,
            per_budget,
            format,
            include_tests,
            direction,
        ));
        pack_ms += t_pack.elapsed().as_millis();
    }

    if timings_enabled() {
        eprintln!(
            "[ripgraph timings] cmd=impact count={} sync={}ms load={}ms query={}ms pack={}ms total={}ms (sub_files={} sub_syms={} sub_edges={})",
            symbol_queries.len(),
            sync_ms,
            load_ms,
            query_ms,
            pack_ms,
            t_total.elapsed().as_millis(),
            sub_files_sum,
            sub_syms_sum,
            sub_edges_sum
        );
    }

    if chunks.len() == 1 {
        Ok(chunks.into_iter().next().unwrap())
    } else if format == OutputFormat::Xml {
        let total_b = if budget_per_symbol {
            per_budget * chunks.len()
        } else {
            budget_tokens
        };
        Ok(format!(
            "<multi_impact_pack count=\"{}\" total_budget=\"{}\">\n{}</multi_impact_pack>\n",
            chunks.len(),
            total_b,
            chunks.join("\n")
        ))
    } else {
        Ok(chunks.join("\n---\n\n"))
    }
}

/// Streaming batch impact mode (`ripgraph impact --stdin`): opens SQLite ONCE and answers each
/// target symbol via indexed SQLite subgraph lookups. Emits compact JSON Lines (`--format json`)
/// or per-symbol XML/Markdown packs without aborting the batch on individual misses.
pub fn run_impact_stream<W: std::io::Write>(
    repo_root: &Path,
    symbol_queries: &[String],
    task_hint: Option<&str>,
    depth: usize,
    hub_cap: usize,
    budget_per_sym: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
    include_tests: bool,
    direction: ImpactDirection,
    writer: &mut W,
) -> Result<()> {
    let t_total = Instant::now();
    let t_sync = Instant::now();
    let store = if symbol_queries.len() == 1 {
        if !auto_sync {
            match GraphStore::try_open_readonly_for_lookup(repo_root)? {
                Some(s) => s,
                None => ensure_synced_with(repo_root, false, GraphStore::open_for_lookup)?,
            }
        } else {
            ensure_synced_with(repo_root, true, GraphStore::open_for_lookup)?
        }
    } else {
        ensure_synced(repo_root, auto_sync)?
    };
    let sync_ms = t_sync.elapsed().as_millis();

    let eff_budget = budget_per_sym.max(500);
    let t_fc = Instant::now();
    let file_cache: Option<HashMap<i64, model::FileRecord>> = if symbol_queries.len() > 1 {
        Some(
            store
                .all_files()?
                .into_iter()
                .map(|f| (f.id, f))
                .collect(),
        )
    } else {
        None
    };
    let mut load_ms = if file_cache.is_some() {
        t_fc.elapsed().as_millis()
    } else {
        0u128
    };
    let mut query_ms = 0u128;
    let mut pack_ms = 0u128;
    let mut ok_count = 0usize;
    let mut err_count = 0usize;

    let mut asked = None;
    for q in symbol_queries {
        let t_load = Instant::now();
        let mut graph = store.load_impact_subgraph_cached(q, depth, direction, file_cache.as_ref())?;
        load_ms += t_load.elapsed().as_millis();

        let t_q = Instant::now();
        let mut report = match graph.compute_impact(q, depth) {
            Ok(r) => r,
            Err(err) => {
                err_count += 1;
                if format == OutputFormat::Json {
                    let line = serde_json::to_string(&serde_json::json!({
                        "query": q,
                        "error": err.to_string(),
                    }))?;
                    writeln!(writer, "{}", line)?;
                } else {
                    writeln!(writer, "<!-- ripgraph error for {}: {} -->", q, err)?;
                }
                writer.flush()?;
                continue;
            }
        };
        callees_of_asked_function(repo_root, &mut graph, &mut report, q, depth, direction, &mut asked)?;
        let test_paths = graph.test_file_paths();
        let clf_used = if direction == ImpactDirection::Callees {
            "structural(callees)".to_string()
        } else {
            let mut clf_label = if let Some(t) = task_hint {
                let (name, triage) = reranker::triage_impact_callers(
                    repo_root,
                    t,
                    &report.target,
                    &mut report.hop1_callers,
                    report.prod_hop1_count,
                    hub_cap,
                    &test_paths,
                    classifier,
                );
                report.risk_triage = triage;
                name
            } else {
                "structural(auto-fit)".to_string()
            };

            if !report.unresolved_same_name.is_empty() {
                let verdicts = reranker::disambiguate_unresolved_calls(
                    repo_root,
                    &report.target,
                    &report.unresolved_same_name,
                    classifier,
                );
                if !verdicts.is_empty() {
                    // Laya only vets unresolved call sites; name-only resolved callers keep
                    // coverage `partial`.
                    if verdicts.iter().all(|v| !v.likely_match)
                        && report.name_only_callers == 0
                        && report.coverage_note.is_empty()
                    {
                        report.coverage = "semantic-verified".to_string();
                    }
                    report.unresolved_verdicts = verdicts;
                    if !clf_label.starts_with("laya") && !clf_label.starts_with("clef") {
                        clf_label = "laya(disambig)".to_string();
                    }
                }
            }
            clf_label
        };

        apply_impact_caps(&mut report, hub_cap, hub_cap + 6);
        query_ms += t_q.elapsed().as_millis();

        let t_pack = Instant::now();
        if format == OutputFormat::Json {
            let mut answer = packer::impact_json(&report, &clf_used, eff_budget, direction);
            answer["query"] = serde_json::json!(q);
            writeln!(writer, "{}", answer)?;
        } else {
            let packed = packer::pack_impact_result(
                repo_root,
                &report,
                &clf_used,
                eff_budget,
                format,
                include_tests,
                direction,
            );
            write!(writer, "{}", packed)?;
            if !packed.ends_with('\n') {
                writeln!(writer)?;
            }
        }
        writer.flush()?;
        pack_ms += t_pack.elapsed().as_millis();
        ok_count += 1;
    }

    if timings_enabled() {
        eprintln!(
            "[ripgraph timings] cmd=impact(--stdin) ok={} err={} sync={}ms load={}ms query={}ms pack={}ms total={}ms",
            ok_count,
            err_count,
            sync_ms,
            load_ms,
            query_ms,
            pack_ms,
            t_total.elapsed().as_millis()
        );
    }

    Ok(())
}

fn match_file_ids_for_paths(files: &[model::FileRecord], paths: &[String]) -> Vec<i64> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for raw in paths {
        let norm = raw.trim().replace('\\', "/").to_ascii_lowercase();
        if norm.is_empty() {
            continue;
        }
        let matched = files
            .iter()
            .find(|f| f.path.to_ascii_lowercase() == norm)
            .or_else(|| {
                files
                    .iter()
                    .filter(|f| {
                        let fp = f.path.to_ascii_lowercase();
                        fp.ends_with(&norm) || fp.contains(&norm)
                    })
                    .min_by_key(|f| f.path.len())
            });
        if let Some(f) = matched {
            if seen.insert(f.id) {
                ids.push(f.id);
            }
        }
    }
    ids
}

/// Fast targeted freshness check for file-scoped commands (`slice` on file specs and `slice --outline`):
/// instead of spawning `git status --porcelain` across thousands of files (~90-130ms), verify ONLY
/// the requested files' on-disk `mtime` directly against SQLite (`<1ms`) and sync only changed/new files.
fn ensure_files_fresh(
    repo_root: &Path,
    raw_paths: &[String],
    auto_sync: bool,
) -> Result<(GraphStore, Vec<crate::model::FileRecord>, Vec<i64>)> {
    let db_path = store::resolve_db_path(repo_root);
    if !db_path.exists() {
        let _ = index_repo(repo_root, 400, false)?;
    }
    let mut store = GraphStore::open(repo_root)?;
    let mut files = store.all_files()?;
    if files.is_empty() {
        drop(store);
        let _ = index_repo(repo_root, 400, false)?;
        store = GraphStore::open(repo_root)?;
        files = store.all_files()?;
    }
    let fids = match_file_ids_for_paths(&files, raw_paths);

    if !auto_sync {
        return Ok((store, files, fids));
    }

    let file_by_id: HashMap<i64, &crate::model::FileRecord> =
        files.iter().map(|f| (f.id, f)).collect();
    let mut dirty_paths: Vec<String> = Vec::new();
    for &fid in &fids {
        if let Some(f) = file_by_id.get(&fid) {
            let abs = repo_root.join(&f.path);
            let cur_mtime = file_mtime(&abs);
            if !abs.exists() || cur_mtime != f.mtime {
                dirty_paths.push(f.path.clone());
            }
        }
    }
    // Also catch newly created files that were not yet in the SQLite index
    for raw in raw_paths {
        let norm = raw.trim().replace('\\', "/").trim_start_lit("./").to_string();
        if !norm.is_empty()
            && !files.iter().any(|f| f.path == norm || f.path.ends_with(&format!("/{}", norm)))
            && repo_root.join(&norm).is_file()
        {
            dirty_paths.push(norm);
        }
    }

    if dirty_paths.is_empty() {
        return Ok((store, files, fids));
    }
    drop(store);
    let _ = sync_files(repo_root, &dirty_paths)?;
    let mut store = GraphStore::open(repo_root)?;
    let mut files = store.all_files()?;
    if files.is_empty() {
        drop(store);
        let _ = index_repo(repo_root, 400, false)?;
        store = GraphStore::open(repo_root)?;
        files = store.all_files()?;
    }
    let fids = match_file_ids_for_paths(&files, raw_paths);
    Ok((store, files, fids))
}

/// Expand multi-target slice shorthand (`path/to/file.rs:Sym1,Sym2,10-20` -> 3 individual specs).
fn expand_slice_specs(specs: &[String]) -> Vec<String> {
    let mut expanded = Vec::new();
    for raw in specs {
        let s = raw.trim();
        let bytes = s.as_bytes();
        let mut split_idx = None;
        for i in 0..bytes.len() {
            if bytes[i] == b':' {
                let prev_c = i > 0 && bytes[i - 1] == b':';
                let next_c = i + 1 < bytes.len() && bytes[i + 1] == b':';
                if prev_c || next_c || (i == 1 && bytes[0].is_ascii_alphabetic()) {
                    continue;
                }
                let left = &s[..i];
                let right = &s[i + 1..];
                if !right.is_empty()
                    && right.contains(',')
                    && (left.contains('/') || left.contains('\\') || left.contains('.'))
                {
                    split_idx = Some(i);
                    break;
                }
            }
        }
        if let Some(i) = split_idx {
            let left = &s[..i];
            for item in s[i + 1..].split(',') {
                let t = item.trim();
                if !t.is_empty() {
                    expanded.push(format!("{}:{}", left, t));
                }
            }
        } else if !s.is_empty() {
            expanded.push(s.to_string());
        }
    }
    expanded
}

pub fn run_slice(
    repo_root: &Path,
    specs: &[String],
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let specs_owned = expand_slice_specs(specs);
    let specs = specs_owned.as_slice();
    // Fast path: when EVERY spec specifies a file path (`path:start-end`, `path:line`,
    // `path:Type::Method`, or bare `path/to/file.ext`), verify only those files' mtimes
    // (<1ms, zero `git` subprocess spawns) and load only their symbols!
    let mut file_paths = Vec::new();
    let mut all_file_specs = !specs.is_empty();
    for raw in specs {
        let s = raw.trim();
        let mut extracted_path: Option<&str> = None;
        // Scan for first single `:` (not `::`, skipping Windows drive letter `C:`)
        let bytes = s.as_bytes();
        for i in 0..bytes.len() {
            if bytes[i] == b':' {
                let prev_c = i > 0 && bytes[i - 1] == b':';
                let next_c = i + 1 < bytes.len() && bytes[i + 1] == b':';
                if prev_c || next_c || (i == 1 && bytes[0].is_ascii_alphabetic()) {
                    continue;
                }
                let left = &s[..i];
                let right = &s[i + 1..];
                if !right.is_empty() && (left.contains('/') || left.contains('\\') || left.contains('.')) {
                    extracted_path = Some(left);
                    break;
                }
            }
        }
        if extracted_path.is_none() && !s.contains(':') && (s.contains('/') || s.contains('\\')) {
            extracted_path = Some(s);
        }
        if let Some(p) = extracted_path {
            file_paths.push(p.to_string());
        } else {
            all_file_specs = false;
            break;
        }
    }

    let (store, files, symbols) = if all_file_specs {
        let (store, files, fids) = ensure_files_fresh(repo_root, &file_paths, auto_sync)?;
        let symbols = store.symbols_for_file_ids(&fids)?;
        (store, files, symbols)
    } else {
        // Q9: Resolve bare symbol specs via SQL `find_target_symbols_sql` instead of loading all
        // files and all 190k symbols. Fall back to `all_files()` only when a spec misses so
        // `suggest_similar_files` diagnostics stay identical.
        let store = ensure_synced(repo_root, auto_sync)?;
        let mut matched_fids: Vec<i64> = Vec::new();
        let mut matched_syms: Vec<model::Symbol> = Vec::new();
        let mut seen_sym_ids: HashSet<i64> = HashSet::new();
        let mut any_miss = false;
        for raw_spec in specs {
            let s = raw_spec.trim();
            if s.is_empty() {
                continue;
            }
            if let Some((left, right)) = CodeGraph::split_path_and_sym(s) {
                let fids = store.file_ids_matching_path_spec(left)?;
                if fids.is_empty() {
                    any_miss = true;
                } else {
                    matched_fids.extend(fids.iter().copied());
                    let is_range = right
                        .trim_start_matches(['L', 'l'])
                        .split('-')
                        .next()
                        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
                    if is_range {
                        for sym in store.symbols_for_file_ids(&fids)? {
                            if seen_sym_ids.insert(sym.id) {
                                matched_syms.push(sym);
                            }
                        }
                    } else {
                        let hits = store.find_target_symbols_sql(s, 1, false)?;
                        if hits.is_empty() {
                            any_miss = true;
                        }
                        for sym in hits {
                            matched_fids.push(sym.file_id);
                            // Every definition of that name in the file (overloads, and
                            // same-name members of other types), whatever else the batch holds.
                            for o in store.symbols_in_file_named(sym.file_id, &sym.name)? {
                                if seen_sym_ids.insert(o.id) {
                                    matched_syms.push(o);
                                }
                            }
                            if seen_sym_ids.insert(sym.id) {
                                matched_syms.push(sym);
                            }
                        }
                    }
                }
            } else {
                // Callers break ties between same-ranked definitions (`Fn` in `src/` over a
                // vendored `libs/` copy), as `impact` does.
                let hits = store.find_target_symbols_sql(s, 1, true)?;
                if !hits.is_empty() {
                    for sym in hits {
                        matched_fids.push(sym.file_id);
                        // Its overloads: same file, same qualified name; for a constructor, also
                        // its type, which the name means.
                        let owner = sym.qualified_name.rsplit_once_cc().map(|(o, _)| o);
                        for o in store.symbols_in_file_named(sym.file_id, &sym.name)?
                            .into_iter()
                            .filter(|o| o.qualified_name == sym.qualified_name || Some(o.qualified_name.as_str()) == owner) {
                            if seen_sym_ids.insert(o.id) {
                                matched_syms.push(o);
                            }
                        }
                        if seen_sym_ids.insert(sym.id) {
                            matched_syms.push(sym);
                        }
                    }
                } else {
                    let fids = store.file_ids_matching_path_spec(s)?;
                    if fids.is_empty() {
                        any_miss = true;
                    } else {
                        matched_fids.extend(fids);
                    }
                }
            }
        }
        matched_fids.sort_unstable();
        matched_fids.dedup();
        let files = if any_miss {
            store.all_files()?
        } else {
            store.files_by_ids(&matched_fids)?
        };
        (store, files, matched_syms)
    };

    let graph = CodeGraph::build(files, symbols, Vec::new());
    let (resolved, unresolved) =
        graph.resolve_slice_specs_with_diagnostics(specs, Some(repo_root), |sym_name| {
            store.find_symbols_by_name_ci(sym_name, 5).unwrap_or_default()
        });
    Ok(packer::pack_slices_with_unresolved(
        repo_root,
        &resolved,
        &unresolved,
        budget_tokens,
        format,
    ))
}

pub fn run_outline(
    repo_root: &Path,
    specs: &[String],
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let (store, mut files, fids) = ensure_files_fresh(repo_root, specs, auto_sync)?;
    let symbols = store.symbols_for_file_ids(&fids)?;

    // Path matching already selected one file per spec. Only those files
    // have symbols, so avoid building a repository-wide map for the outline.
    let matched: HashSet<_> = fids.into_iter().collect();
    files.retain(|file| matched.contains(&file.id));
    let graph = CodeGraph::build(files, symbols, Vec::new());
    let outlines = graph.resolve_file_outlines(specs);
    Ok(packer::pack_file_outlines(&outlines, budget_tokens, format))
}

pub fn run_map(
    repo_root: &Path,
    focus: Option<&str>,
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_map_with_options(
        repo_root,
        focus,
        budget_tokens,
        format,
        auto_sync,
        false,
        ClassifierBackend::Auto,
    )
}

pub fn run_map_with_options(
    repo_root: &Path,
    focus: Option<&str>,
    budget_tokens: usize,
    format: OutputFormat,
    auto_sync: bool,
    semantic: bool,
    classifier: ClassifierBackend,
) -> Result<String> {
    let mut store = ensure_synced(repo_root, auto_sync)?;
    let cache_key = if !semantic {
        Some(format!(
            "map|repo={}|focus={}|budget={}|fmt={:?}",
            repo_display_name(repo_root),
            focus.unwrap_or(""),
            budget_tokens,
            format
        ))
    } else {
        None
    };
    if let Some(ref key) = cache_key {
        if let Ok(Some(cached)) = store.get_cmd_cache(key) {
            return Ok(cached);
        }
    }
    let files = store.all_files()?;
    let pr = CodeGraph::compute_file_pagerank_stream(&files, &store, 0.85, 20)?;

    // Rank filtered files first so we only load symbols for files that can possibly fit
    // inside `budget_tokens` (each file entry consumes >= 20 tokens; 10 tok/file is a safe
    // upper bound, slashing `map` symbol load from 190k to ~2k on large repos).
    let mut ranked: Vec<(&model::FileRecord, f64)> = files
        .iter()
        .filter(|f| {
            if let Some(pref) = focus {
                let p = pref.trim().replace('\\', "/").to_ascii_lowercase();
                if !p.is_empty() {
                    return f.path.to_ascii_lowercase().contains(&p);
                }
            }
            true
        })
        .map(|f| {
            let mut r = pr.get(&f.id).copied().unwrap_or(0.0);
            if f.is_test {
                r *= 0.4;
            }
            (f, r)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.path.cmp(&b.0.path))
    });
    let max_needed = ((budget_tokens.max(300) / 10).max(120)).min(ranked.len());
    let top_fids: Vec<i64> = ranked.iter().take(max_needed).map(|(f, _)| f.id).collect();
    // Skeletons only need each file's first top-level symbols and a count, so stream them
    // instead of loading every symbol (with docs) of every candidate file.
    let mut skeleton_parts: HashMap<i64, packer::FileSkeleton> = HashMap::new();
    store.for_each_symbol_for_file_ids(&top_fids, |s| {
        skeleton_parts
            .entry(s.file_id)
            .or_default()
            .push(s.start_line, s.end_line, s.exported, s.signature);
    })?;
    let skeletons: HashMap<i64, String> = skeleton_parts
        .into_iter()
        .map(|(fid, sk)| (fid, sk.finish()))
        .collect();

    let (file_roles, role_source): (Option<HashMap<String, (String, f64)>>, Option<String>) =
        if semantic {
            let top_files: Vec<&model::FileRecord> =
                ranked.iter().take(12).map(|(f, _)| *f).collect();
            let top_ids: Vec<i64> = top_files.iter().map(|f| f.id).collect();
            let symbols = store.symbols_for_file_ids(&top_ids)?;
            let mut syms_by_file: HashMap<i64, Vec<&model::Symbol>> = HashMap::new();
            for s in &symbols {
                syms_by_file.entry(s.file_id).or_default().push(s);
            }

            let cached = store.get_file_roles().unwrap_or_default();
            let (clf_name, newly) =
                reranker::classify_file_roles(&top_files, &syms_by_file, &cached, classifier, 12);
            if !newly.is_empty() {
                let _ = store.upsert_file_roles(&newly);
            }
            let mut merged: HashMap<String, (String, f64)> = HashMap::new();
            for f in &top_files {
                if let Some((h, role, conf)) = cached.get(&f.path) {
                    if h == &f.hash {
                        merged.insert(f.path.clone(), (role.clone(), *conf));
                    }
                }
            }
            for (path, _, role, conf) in newly {
                merged.insert(path, (role, conf));
            }
            let src = if let Some(n) = clf_name {
                Some(n.to_string())
            } else if !merged.is_empty() {
                Some("laya(cached)".to_string())
            } else {
                None
            };
            (if merged.is_empty() { None } else { Some(merged) }, src)
        } else {
            (None, None)
        };

    let out = packer::pack_repo_map(
        &repo_display_name(repo_root),
        &files,
        &skeletons,
        &pr,
        focus,
        budget_tokens,
        format,
        file_roles.as_ref(),
        role_source.as_deref(),
    );
    if let Some(ref key) = cache_key {
        let _ = store.put_cmd_cache(key, &out);
    }
    Ok(out)
}

/// Lightweight foreground file watcher that incrementally syncs modified files on a polling interval.
/// Pass `max_ticks = Some(n)` for bounded/test runs, or `None` to watch until Ctrl+C.
pub fn run_watch(repo_root: &Path, interval_ms: u64, max_ticks: Option<usize>) -> Result<usize> {
    let _ = ensure_synced(repo_root, false)?;
    let poll = std::time::Duration::from_millis(interval_ms.max(250));
    let mut ticks = 0usize;
    let mut total_synced = 0usize;

    loop {
        if let Some(limit) = max_ticks {
            if ticks >= limit {
                break;
            }
        }
        ticks += 1;

        let store = GraphStore::open(repo_root)?;
        let head_changed = git::git_head(repo_root) != store.get_meta("git_head")?;
        let check = if head_changed || index_inputs(&store, repo_root).is_none() {
            StatCacheCheck::Fallback
        } else {
            check_stat_cache(&store, repo_root)
        };
        drop(store);
        let stats = match check {
            StatCacheCheck::Clean => None,
            StatCacheCheck::DirtyTargets { targets, refreshed_dirs } if refreshed_dirs.is_empty() => {
                Some(sync_files_with_timer(
                    repo_root, &targets, true, SyncDirtyMode::StatCacheVerified, &mut StageTimer::new(),
                )?)
            }
            // Re-evaluate ignore rules, config and repository membership on directory changes.
            _ => Some(index_repo(repo_root, 400, false)?),
        };
        if let Some(stats) = stats {
            if stats.files_parsed > 0 || stats.files_removed > 0 {
                total_synced += stats.files_parsed + stats.files_removed;
                let prefix = if head_changed { "HEAD changed -> " } else { "" };
                eprintln!(
                    "[ripgraph watch] {prefix}synced {} parsed, {} removed in {} ms",
                    stats.files_parsed, stats.files_removed, stats.elapsed_ms
                );
            }
        }

        if max_ticks.map(|l| ticks >= l).unwrap_or(false) {
            break;
        }
        std::thread::sleep(poll);
    }
    Ok(total_synced)
}

/// Shortest directed call/inheritance path(s) between two symbols (`ripgraph path <from> <to>`).
pub fn run_path(
    repo_root: &Path,
    from_query: &str,
    to_query: &str,
    max_hops: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let cache_key = format!(
        "path|from={}|to={}|hops={}|fmt={:?}",
        from_query, to_query, max_hops, format
    );
    if let Ok(Some(cached)) = store.get_cmd_cache(&cache_key) {
        return Ok(cached);
    }
    let (from_sym, to_sym, paths) =
        store.find_shortest_paths_sql(from_query, to_query, max_hops)?;

    if format == OutputFormat::Json {
        let json_paths: Vec<Vec<serde_json::Value>> = paths
            .iter()
            .map(|p| {
                p.iter()
                    .map(|(s, ln)| {
                        serde_json::json!({
                            "file": s.file_path,
                            "symbol": s.qualified_name,
                            "lines": format!("{}-{}", s.start_line, s.end_line),
                            "call_line": ln,
                        })
                    })
                    .collect()
            })
            .collect();
        let out = serde_json::to_string_pretty(&serde_json::json!({
            "from": format!("{}:{}", from_sym.file_path, from_sym.qualified_name),
            "to": format!("{}:{}", to_sym.file_path, to_sym.qualified_name),
            "found": !paths.is_empty(),
            "hops": paths.first().map(|p| p.len().saturating_sub(1)),
            "paths": json_paths,
        }))?;
        let _ = store.put_cmd_cache(&cache_key, &out);
        return Ok(out);
    }

    let mut out = String::new();
    if format == OutputFormat::Xml {
        out.push_str(&format!(
            "<call_paths from=\"{}:{}\" to=\"{}:{}\" count=\"{}\" max_hops=\"{}\">\n",
            from_sym.file_path,
            from_sym.qualified_name,
            to_sym.file_path,
            to_sym.qualified_name,
            paths.len(),
            max_hops
        ));
        if paths.is_empty() {
            out.push_str("  <!-- No directed call path found within max_hops. -->\n");
        }
        for (idx, p) in paths.iter().enumerate() {
            let hops = p.len().saturating_sub(1);
            let chain: Vec<String> = p
                .iter()
                .map(|(s, ln)| match ln {
                    Some(l) => format!("{}:{} (via L{})", s.file_path, s.qualified_name, l),
                    None => format!("{}:{} (L{}-{})", s.file_path, s.qualified_name, s.start_line, s.end_line),
                })
                .collect();
            out.push_str(&format!(
                "  <path index=\"{}\" hops=\"{}\">{}</path>\n",
                idx + 1,
                hops,
                chain.join(" -> ")
            ));
        }
        out.push_str("</call_paths>\n");
    } else {
        out.push_str(&format!(
            "## Call Path: `{}:{}` -> `{}:{}`\n\n",
            from_sym.file_path, from_sym.qualified_name, to_sym.file_path, to_sym.qualified_name
        ));
        if paths.is_empty() {
            out.push_str("_No directed call path found within max_hops._\n");
        } else {
            for (idx, p) in paths.iter().enumerate() {
                let hops = p.len().saturating_sub(1);
                let chain: Vec<String> = p
                    .iter()
                    .map(|(s, ln)| match ln {
                        Some(l) => format!("`{}:{}` (L{})", s.file_path, s.qualified_name, l),
                        None => format!("`{}:{}`", s.file_path, s.qualified_name),
                    })
                    .collect();
                out.push_str(&format!("{}. ({} hops) {}\n", idx + 1, hops, chain.join(" → ")));
            }
        }
    }
    let _ = store.put_cmd_cache(&cache_key, &out);
    Ok(out)
}

/// Map `git diff` hunks to enclosing AST symbols and compute combined blast radius (`ripgraph diff`).
pub fn run_diff(
    repo_root: &Path,
    base: Option<&str>,
    budget_tokens: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_diff_with_options(
        repo_root,
        base,
        budget_tokens,
        classifier,
        format,
        auto_sync,
        false,
        false,
    )
}

/// Extended `ripgraph diff` supporting `--tests` (change-aware test selection) and `--format plain`
/// (one test file per line for piping into test runners).
#[allow(clippy::too_many_arguments)]
pub fn run_diff_with_options(
    repo_root: &Path,
    base: Option<&str>,
    budget_tokens: usize,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
    tests_only: bool,
    plain_format: bool,
) -> Result<String> {
    let changed = git::git_diff_changed_lines(repo_root, base)?;
    if changed.is_empty() {
        if plain_format {
            return Ok(String::new());
        }
        return Ok(match format {
            OutputFormat::Json => serde_json::to_string_pretty(&serde_json::json!({
                "base": base.unwrap_or("HEAD"),
                "changed_files": 0,
                "changed_symbols": [],
                "impacted_test_files": [],
                "impacted_tests": [],
            }))?,
            OutputFormat::Xml => format!(
                "<diff_impact base=\"{}\" changed_files=\"0\" changed_symbols=\"0\">\n<!-- No git diff hunks found. -->\n</diff_impact>\n",
                base.unwrap_or("HEAD")
            ),
            OutputFormat::Markdown => "## ripgraph Diff Impact\n\n_No git diff hunks found._\n".to_string(),
        });
    }

    let store = ensure_synced(repo_root, auto_sync)?;

    // Q9: Load symbols ONLY for changed files to map diff hunks -> changed symbols, then compute
    // each changed symbol's blast radius with a lazy reverse impact subgraph (zero full-graph load).
    let mut changed_fids: Vec<i64> = Vec::new();
    for (rel, _) in &changed {
        if let Some(fid) = store.file_id_by_path_ci(rel)? {
            changed_fids.push(fid);
        }
    }
    changed_fids.sort_unstable();
    changed_fids.dedup();
    let changed_files = store.files_by_ids(&changed_fids)?;
    let changed_file_syms = store.symbols_for_file_ids(&changed_fids)?;
    let changed_graph = CodeGraph::build(changed_files, changed_file_syms, Vec::new());

    let mut changed_syms: Vec<model::Symbol> = Vec::new();
    let mut seen_ids: HashSet<i64> = HashSet::new();
    let mut impacted_test_files: Vec<String> = Vec::new();
    let mut impacted_test_syms: Vec<String> = Vec::new();
    let mut seen_tfiles: HashSet<String> = HashSet::new();
    let mut seen_tsyms: HashSet<String> = HashSet::new();

    for (rel, lines) in &changed {
        if parser::detect_is_test(rel) && seen_tfiles.insert(rel.clone()) {
            impacted_test_files.push(rel.clone());
        }
        for &ln in lines {
            if let Some(sym) = changed_graph.enclosing_non_nested_symbol_at(rel, ln) {
                if seen_ids.insert(sym.id) {
                    changed_syms.push(sym);
                }
            }
        }
    }
    drop(changed_graph);
    changed_syms.truncate(if tests_only { 24 } else { 12 });

    let file_cache: HashMap<i64, model::FileRecord> = if !changed_syms.is_empty() {
        store
            .all_files()?
            .into_iter()
            .map(|f| (f.id, f))
            .collect()
    } else {
        HashMap::new()
    };

    let mut entries = Vec::new();
    for sym in &changed_syms {
        let query = format!("{}:{}", sym.file_path, sym.qualified_name);
        let sub_res = store.load_diff_impact_subgraph(&query, 3, Some(&file_cache));
        if let Ok(sub) = sub_res {
            if let Ok(rep) = sub.compute_impact(&query, 3) {
                let prod_files: Vec<String> = rep
                    .all_hop1_files
                    .iter()
                    .filter(|f| !f.is_test)
                    .map(|f| f.file_path.clone())
                    .collect();
                let mut test_files: Vec<String> = rep
                    .all_hop1_files
                    .iter()
                    .filter(|f| f.is_test)
                    .map(|f| f.file_path.clone())
                    .collect();
                for file in rep.constant_users.iter().flat_map(|u| &u.test_files) {
                    if !test_files.contains(file) {
                        test_files.push(file.clone());
                    }
                }
                for ts in &rep.tests {
                    if !test_files.contains(&ts.file_path) {
                        test_files.push(ts.file_path.clone());
                    }
                    if seen_tfiles.insert(ts.file_path.clone()) {
                        impacted_test_files.push(ts.file_path.clone());
                    }
                    let label = format!("{}:{}", ts.file_path, ts.qualified_name);
                    if seen_tsyms.insert(label.clone()) {
                        impacted_test_syms.push(label);
                    }
                }
                for tf in &test_files {
                    if seen_tfiles.insert(tf.clone()) {
                        impacted_test_files.push(tf.clone());
                    }
                }
                entries.push((sym.clone(), rep.prod_hop1_count, prod_files, test_files, rep.coverage));
            }
        }
    }
    impacted_test_files.sort();
    impacted_test_syms.sort();

    let _ = (budget_tokens, classifier);
    if plain_format {
        return Ok(if impacted_test_files.is_empty() {
            String::new()
        } else {
            format!("{}\n", impacted_test_files.join("\n"))
        });
    }

    if tests_only {
        if format == OutputFormat::Json {
            return Ok(serde_json::to_string_pretty(&serde_json::json!({
                "base": base.unwrap_or("HEAD"),
                "changed_files": changed.len(),
                "changed_symbols": entries.len(),
                "impacted_test_files": impacted_test_files,
                "impacted_tests": impacted_test_syms,
            }))?);
        }
        let mut out = String::new();
        if format == OutputFormat::Xml {
            out.push_str(&format!(
                "<diff_tests base=\"{}\" changed_symbols=\"{}\" test_files=\"{}\" tests=\"{}\">\n",
                base.unwrap_or("HEAD"),
                entries.len(),
                impacted_test_files.len(),
                impacted_test_syms.len()
            ));
            for tf in &impacted_test_files {
                out.push_str(&format!("  <test_file>{}</test_file>\n", tf));
            }
            for ts in impacted_test_syms.iter().take(40) {
                out.push_str(&format!("  <test>{}</test>\n", ts));
            }
            out.push_str("</diff_tests>\n");
        } else {
            out.push_str(&format!(
                "## Impacted Tests (`{}` · {} files · {} tests)\n\n",
                base.unwrap_or("HEAD"),
                impacted_test_files.len(),
                impacted_test_syms.len()
            ));
            for tf in &impacted_test_files {
                out.push_str(&format!("- `{}`\n", tf));
            }
        }
        return Ok(out);
    }

    if format == OutputFormat::Json {
        let items: Vec<serde_json::Value> = entries
            .iter()
            .map(|(s, cnt, pf, tf, cov)| {
                serde_json::json!({
                    "file": s.file_path,
                    "symbol": s.qualified_name,
                    "lines": format!("{}-{}", s.start_line, s.end_line),
                    "prod_callers": cnt,
                    "prod_caller_files": pf,
                    "test_files": tf,
                    "coverage": cov,
                })
            })
            .collect();
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "base": base.unwrap_or("HEAD"),
            "changed_files": changed.len(),
            "changed_symbols": items,
            "impacted_test_files": impacted_test_files,
            "impacted_tests": impacted_test_syms,
        }))?);
    }

    let mut out = String::new();
    if format == OutputFormat::Xml {
        out.push_str(&format!(
            "<diff_impact base=\"{}\" changed_files=\"{}\" changed_symbols=\"{}\" impacted_test_files=\"{}\">\n",
            base.unwrap_or("HEAD"),
            changed.len(),
            entries.len(),
            impacted_test_files.len()
        ));
        for (s, cnt, pf, tf, cov) in &entries {
            out.push_str(&format!(
                "  <changed_symbol path=\"{}\" name=\"{}\" lines=\"{}-{}\" prod_callers=\"{}\" test_files=\"{}\" coverage=\"{}\">\n",
                s.file_path, s.qualified_name, s.start_line, s.end_line, cnt, tf.len(), cov
            ));
            if !pf.is_empty() {
                out.push_str(&format!("    <prod_caller_files>{}</prod_caller_files>\n", pf.iter().take(10).cloned().collect::<Vec<_>>().join(", ")));
            }
            if !tf.is_empty() {
                out.push_str(&format!("    <test_files>{}</test_files>\n", tf.iter().take(6).cloned().collect::<Vec<_>>().join(", ")));
            }
            out.push_str("  </changed_symbol>\n");
        }
        out.push_str("</diff_impact>\n");
    } else {
        out.push_str(&format!(
            "## ripgraph Diff Impact (`{}` · {} changed files · {} changed symbols · {} impacted test files)\n\n",
            base.unwrap_or("HEAD"),
            changed.len(),
            entries.len(),
            impacted_test_files.len()
        ));
        for (s, cnt, pf, tf, cov) in &entries {
            out.push_str(&format!(
                "- **`{}:{}`** (L{}-{}) — {} prod callers ({}), {} test files\n",
                s.file_path, s.qualified_name, s.start_line, s.end_line, cnt, cov, tf.len()
            ));
            if !pf.is_empty() {
                out.push_str(&format!("  - Prod caller files: `{}`\n", pf.iter().take(8).cloned().collect::<Vec<_>>().join("`, `")));
            }
        }
    }
    Ok(out)
}

fn module_key_for_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() <= 1 {
        "<root>".to_string()
    } else if parts.len() == 2 {
        parts[0].to_string()
    } else {
        format!("{}/{}", parts[0], parts[1])
    }
}

/// High-level module architecture overview (`ripgraph arch [--clusters] [--semantic]`).
pub fn run_arch(
    repo_root: &Path,
    focus: Option<&str>,
    budget_tokens: usize,
    semantic: bool,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_arch_with_options(
        repo_root,
        focus,
        budget_tokens,
        semantic,
        false,
        classifier,
        format,
        auto_sync,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_arch_with_options(
    repo_root: &Path,
    focus: Option<&str>,
    budget_tokens: usize,
    semantic: bool,
    clusters: bool,
    classifier: ClassifierBackend,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    if clusters {
        let store = ensure_synced(repo_root, auto_sync)?;
        let cache_key = format!(
            "arch|repo={}|focus={}|budget={}|clusters=1|fmt={:?}",
            repo_display_name(repo_root),
            focus.unwrap_or(""),
            budget_tokens,
            format
        );
        if let Ok(Some(cached)) = store.get_cmd_cache(&cache_key) {
            return Ok(cached);
        }
        let files = store.all_files()?;
        let sym_info = store.file_symbol_summary_for_arch(
            true,
            store::ExportedNames::SmallestDistinct(graph::CLUSTER_TOP_SYMBOLS),
        )?;
        let agg = store.load_file_edge_agg()?;
        let (mut comms, mut cross_edges, god_nodes) =
            CodeGraph::detect_louvain_communities_from_agg(&files, &sym_info, &agg, focus, None);
        let cycles = CodeGraph::find_cycles_from_agg(&files, &agg, false, false);
        drop(agg);
        drop(sym_info);
        let max_c = (budget_tokens / 100).clamp(6, 25);
        comms.truncate(max_c);
        cross_edges.truncate(24);

        if format == OutputFormat::Json {
            let ce: Vec<serde_json::Value> = cross_edges
                .iter()
                .map(|((a, b), w)| serde_json::json!({"from": a, "to": b, "edges": w}))
                .collect();
            let out = serde_json::to_string_pretty(&serde_json::json!({
                "repo": repo_display_name(repo_root),
                "mode": "louvain_clusters",
                "clusters": comms,
                "dependencies": ce,
                "god_nodes": god_nodes,
                "cycles": cycles,
            }))?;
            let _ = store.put_cmd_cache(&cache_key, &out);
            return Ok(out);
        }

        let mut out = String::new();
        if format == OutputFormat::Xml {
            out.push_str(&format!(
                "<architecture repo=\"{}\" mode=\"louvain_clusters\" clusters=\"{}\" cycles=\"{}\">\n",
                repo_display_name(repo_root),
                comms.len(),
                cycles.len()
            ));
            for c in &comms {
                out.push_str(&format!(
                    "  <cluster name=\"{}\" files=\"{}\" lines=\"{}\" symbols=\"{}\" rank=\"{:.2}\">{}</cluster>\n",
                    c.name,
                    c.files.len(),
                    c.total_lines,
                    c.total_symbols,
                    c.pagerank_sum,
                    c.top_symbols.join(", ")
                ));
            }
            if !god_nodes.is_empty() {
                out.push_str("  <god_nodes>\n");
                for g in god_nodes.iter().take(8) {
                    out.push_str(&format!(
                        "    {} (rank {:.2}, in={}, out={}, symbols={})\n",
                        g.file_path, g.pagerank, g.in_degree, g.out_degree, g.symbols
                    ));
                }
                out.push_str("  </god_nodes>\n");
            }
            if !cross_edges.is_empty() {
                out.push_str("  <dependencies>\n");
                for ((a, b), w) in &cross_edges {
                    out.push_str(&format!("    {} -> {} ({} edges)\n", a, b, w));
                }
                out.push_str("  </dependencies>\n");
            }
            if !cycles.is_empty() {
                out.push_str(&format!("  <cycles count=\"{}\">\n", cycles.len()));
                for cyc in cycles.iter().take(10) {
                    out.push_str(&format!("    {}\n", cyc.join(" <-> ")));
                }
                out.push_str("  </cycles>\n");
            }
            out.push_str("</architecture>\n");
        } else {
            out.push_str(&format!(
                "## Architecture Clusters (`{}` · {} Louvain communities · {} file cycles)\n\n",
                repo_display_name(repo_root),
                comms.len(),
                cycles.len()
            ));
            for c in &comms {
                out.push_str(&format!(
                    "- **`{}`** ({} files · {} lines · {} symbols · rank {:.2})\n",
                    c.name,
                    c.files.len(),
                    c.total_lines,
                    c.total_symbols,
                    c.pagerank_sum
                ));
            }
            if !god_nodes.is_empty() {
                out.push_str("\n### Top God Nodes\n");
                for g in god_nodes.iter().take(8) {
                    out.push_str(&format!(
                        "- `{}` (rank {:.2} · in {} / out {} · {} symbols)\n",
                        g.file_path, g.pagerank, g.in_degree, g.out_degree, g.symbols
                    ));
                }
            }
            if !cycles.is_empty() {
                out.push_str("\n### Circular Dependencies\n");
                for cyc in cycles.iter().take(10) {
                    out.push_str(&format!("- `{}`\n", cyc.join("` ↔ `")));
                }
            }
        }
        let _ = store.put_cmd_cache(&cache_key, &out);
        return Ok(out);
    }
    let mut store = ensure_synced(repo_root, auto_sync)?;
    let cache_key = if !semantic {
        Some(format!(
            "arch|repo={}|focus={}|budget={}|clusters=0|fmt={:?}",
            repo_display_name(repo_root),
            focus.unwrap_or(""),
            budget_tokens,
            format
        ))
    } else {
        None
    };
    if let Some(ref key) = cache_key {
        if let Ok(Some(cached)) = store.get_cmd_cache(key) {
            return Ok(cached);
        }
    }
    let files = store.all_files()?;
    let agg = store.load_file_edge_agg()?;
    let pr = CodeGraph::compute_file_pagerank_agg(&files, &agg, 0.85, 20);

    let filtered_files: Vec<&model::FileRecord> = files
        .iter()
        .filter(|f| {
            if let Some(pref) = focus {
                let p = pref.trim().replace('\\', "/").to_ascii_lowercase();
                if !p.is_empty() {
                    return f.path.to_ascii_lowercase().contains(&p);
                }
            }
            true
        })
        .collect();

    // Optional cached/live Laya role labeling for top 12 files
    let mut file_roles: HashMap<String, String> = HashMap::new();
    let mut role_source: Option<String> = None;
    let sym_summary = if semantic {
        let mut ranked: Vec<(&model::FileRecord, f64)> = filtered_files
            .iter()
            .map(|&f| (f, pr.get(&f.id).copied().unwrap_or(0.0)))
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.path.cmp(&b.0.path)));
        let top12: Vec<&model::FileRecord> = ranked.into_iter().take(12).map(|(f, _)| f).collect();
        let top12_ids: Vec<i64> = top12.iter().map(|f| f.id).collect();
        let top12_syms = store.symbols_for_file_ids(&top12_ids)?;
        let mut syms_by_file: HashMap<i64, Vec<&model::Symbol>> = HashMap::new();
        for s in &top12_syms {
            syms_by_file.entry(s.file_id).or_default().push(s);
        }
        let cached = store.get_file_roles().unwrap_or_default();
        let (clf, newly) =
            reranker::classify_file_roles(&top12, &syms_by_file, &cached, classifier, 12);
        if !newly.is_empty() {
            let _ = store.upsert_file_roles(&newly);
        }
        for f in &filtered_files {
            if let Some((h, role, _)) = cached.get(&f.path) {
                if h == &f.hash {
                    file_roles.insert(f.path.clone(), role.clone());
                }
            }
        }
        for (p, _, r, _) in newly {
            file_roles.insert(p, r);
        }
        role_source = clf.map(|s| s.to_string()).or_else(|| {
            if !file_roles.is_empty() {
                Some("laya(cached)".to_string())
            } else {
                None
            }
        });
        store.file_symbol_summary_for_arch(false, store::ExportedNames::FirstN(4))?
    } else {
        store.file_symbol_summary_for_arch(false, store::ExportedNames::FirstN(4))?
    };

    // Aggregate modules and precompute module key once per file (Q7).
    #[derive(Default)]
    struct ModAgg {
        files: usize,
        lines: usize,
        symbols: usize,
        pr_sum: f64,
        pr_fx: graph::FixedSum,
        roles: HashMap<String, usize>,
        top_syms: Vec<(f64, String)>,
    }
    let mut mods: HashMap<String, ModAgg> = HashMap::new();
    let mut file_mod: crate::model::FastMap<i64, String> =
        crate::model::FastMap::with_capacity_and_hasher(filtered_files.len(), Default::default());
    for f in &filtered_files {
        let mk = module_key_for_path(&f.path);
        file_mod.insert(f.id, mk.clone());
        let entry = mods.entry(mk).or_default();
        entry.files += 1;
        entry.lines += f.line_count;
        let fpr = pr.get(&f.id).copied().unwrap_or(0.0);
        entry.pr_fx.add(fpr);
        entry.pr_sum = entry.pr_fx.value();
        if let Some(role) = file_roles.get(&f.path) {
            *entry.roles.entry(role.clone()).or_insert(0) += 1;
        }
        if let Some((sym_cnt, exp_qnames)) = sym_summary.get(&f.id) {
            entry.symbols += *sym_cnt;
            for qn in exp_qnames {
                entry.top_syms.push((fpr, qn.clone()));
            }
        }
    }

    // Cross-module dependency edges directly from Q2 file_edge_agg using precomputed module keys.
    let mut mod_edges: crate::model::FastMap<(&str, &str), usize> = crate::model::FastMap::default();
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
        if sm != dm {
            *mod_edges.entry((sm.as_str(), dm.as_str())).or_insert(0) += e.count as usize;
        }
    }

    let mut mod_list: Vec<(String, ModAgg)> = mods.into_iter().collect();
    mod_list.sort_by(|a, b| {
        b.1.pr_sum
            .partial_cmp(&a.1.pr_sum)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.files.cmp(&a.1.files))
            .then_with(|| a.0.cmp(&b.0))
    });
    let max_mods = (budget_tokens / 90).clamp(8, 30);
    mod_list.truncate(max_mods);

    let mut edge_list: Vec<((String, String), usize)> = mod_edges
        .into_iter()
        .map(|((s, d), c)| ((s.to_string(), d.to_string()), c))
        .collect();
    edge_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    edge_list.truncate(24);

    if format == OutputFormat::Json {
        let modules_json: Vec<serde_json::Value> = mod_list
            .iter()
            .map(|(name, m)| {
                let mut syms = m.top_syms.clone();
                syms.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
                let key_syms: Vec<String> = syms.into_iter().take(6).map(|(_, n)| n).collect();
                let top_role = m.roles.iter().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))).map(|(r, _)| r.clone());
                serde_json::json!({
                    "module": name,
                    "files": m.files,
                    "lines": m.lines,
                    "symbols": m.symbols,
                    "rank": (m.pr_sum * 100.0).round() / 100.0,
                    "role": top_role,
                    "key_symbols": key_syms,
                })
            })
            .collect();
        let edges_json: Vec<serde_json::Value> = edge_list
            .iter()
            .map(|((s, d), c)| serde_json::json!({"from": s, "to": d, "edges": c}))
            .collect();
        let out = serde_json::to_string_pretty(&serde_json::json!({
            "repo": repo_display_name(repo_root),
            "semantic": role_source,
            "modules": modules_json,
            "dependencies": edges_json,
        }))?;
        if let Some(ref key) = cache_key {
            let _ = store.put_cmd_cache(key, &out);
        }
        return Ok(out);
    }

    let mut out = String::new();
    if format == OutputFormat::Xml {
        let sem = role_source
            .as_deref()
            .map(|s| format!(" semantic=\"{}\"", s))
            .unwrap_or_default();
        out.push_str(&format!(
            "<architecture repo=\"{}\" modules=\"{}\" total_files=\"{}\"{}>\n",
            repo_display_name(repo_root),
            mod_list.len(),
            filtered_files.len(),
            sem
        ));
        for (name, m) in &mod_list {
            let mut syms = m.top_syms.clone();
            syms.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
            let mut uniq_syms = Vec::new();
            for (_, s) in syms {
                if !uniq_syms.contains(&s) {
                    uniq_syms.push(s);
                    if uniq_syms.len() >= 6 {
                        break;
                    }
                }
            }
            let role_attr = m
                .roles
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(r, _)| format!(" role=\"{}\"", r))
                .unwrap_or_default();
            out.push_str(&format!(
                "  <module name=\"{}\" files=\"{}\" lines=\"{}\" symbols=\"{}\" rank=\"{:.2}\"{}>",
                name, m.files, m.lines, m.symbols, m.pr_sum, role_attr
            ));
            out.push_str(&uniq_syms.join(", "));
            out.push_str("</module>\n");
        }
        if !edge_list.is_empty() {
            out.push_str("  <dependencies>\n");
            for ((s, d), c) in &edge_list {
                out.push_str(&format!("    {} -> {} ({} edges)\n", s, d, c));
            }
            out.push_str("  </dependencies>\n");
        }
        out.push_str("</architecture>\n");
    } else {
        out.push_str(&format!(
            "## Architecture Overview (`{}` · {} modules · {} files)\n\n",
            repo_display_name(repo_root),
            mod_list.len(),
            filtered_files.len()
        ));
        for (name, m) in &mod_list {
            let role_str = m
                .roles
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(r, _)| format!(" · role: `{}`", r))
                .unwrap_or_default();
            out.push_str(&format!(
                "- **`{}`** ({} files · {} lines · {} symbols{})\n",
                name, m.files, m.lines, m.symbols, role_str
            ));
        }
        if !edge_list.is_empty() {
            out.push_str("\n### Module Dependencies\n");
            for ((s, d), c) in &edge_list {
                out.push_str(&format!("- `{}` → `{}` ({} edges)\n", s, d, c));
            }
        }
    }
    if let Some(ref key) = cache_key {
        let _ = store.put_cmd_cache(key, &out);
    }
    Ok(out)
}

/// Check if `ident` appears as a whole ASCII identifier in `line` (ignoring `//` and `#` comments).
fn line_contains_whole_ident(line: &str, ident: &str) -> bool {
    let code_part = line
        .split("//")
        .next()
        .unwrap_or(line);
    let bytes = code_part.as_bytes();
    let needle = ident.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let is_id_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let left_ok = i == 0 || !is_id_byte(bytes[i - 1]);
            let right_ok = i + needle.len() == bytes.len() || !is_id_byte(bytes[i + needle.len()]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Audit unreferenced (`unused`) vs `test_only` symbols (`ripgraph dead`). Exported ones that nothing uses
/// (`exported_unused`) are a list of their own, or with `include_exported` a part of the others.
pub fn run_dead(
    repo_root: &Path,
    path_prefix: Option<&str>,
    include_exported: bool,
    kind_filter: Option<model::SymbolKind>,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_dead_with_limit(
        repo_root,
        path_prefix,
        include_exported,
        kind_filter,
        80,
        format,
        auto_sync,
    )
}

/// Audit unreferenced (`unused`) vs `test_only` symbols with configurable output `--limit` (`0` = unlimited)
/// and whole-word value/callback/re-export/macro reference verification against `files_fts`.
pub fn run_dead_with_limit(
    repo_root: &Path,
    path_prefix: Option<&str>,
    include_exported: bool,
    kind_filter: Option<model::SymbolKind>,
    limit: usize,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let cache_key = format!(
        "dead|repo={}|in={}|exported={}|kind={}|lim={}|fmt={:?}",
        repo_display_name(repo_root),
        path_prefix.unwrap_or(""),
        if include_exported { "included" } else { "apart" },
        kind_filter.map(|k| k.as_str()).unwrap_or(""),
        limit,
        format
    );
    if let Ok(Some(cached)) = store.get_cmd_cache(&cache_key) {
        return Ok(cached);
    }
    let (mut rep, files_by_id, known_py_classes, known_ts_classes) =
        store.compute_dead_code_sql(path_prefix, true, kind_filter)?;

    // Filter out false positives where a function/symbol is:
    //  1) a Rust trait implementation method (`impl SomeTrait for MyType { fn ... }`), required by the trait contract
    //  2) referenced by value (e.g. `.map(group_json)`, window procedure `Some(close_requests)`,
    //     `pub use foo::canvas_file_name`, or `#[serde(default = "...")]`)
    // checked via `files_fts` + exact whole-word non-comment occurrences outside the symbol's own lines!
    let is_rust_trait_impl_method = |lines: &[&str], start_line: usize| -> bool {
        if start_line <= 1 || lines.is_empty() {
            return false;
        }
        let mut depth: i32 = 0;
        let mut idx = (start_line - 1).min(lines.len());
        while idx > 0 {
            idx -= 1;
            let raw = lines[idx];
            let code = raw.split("//").next().unwrap_or(raw);
            for ch in code.chars().rev() {
                if ch == '}' {
                    depth += 1;
                } else if ch == '{' {
                    depth -= 1;
                    if depth < 0 {
                        // Collect up to 6 lines of the enclosing header (`impl<...> Trait for Type {`)
                        let hdr_start = idx.saturating_sub(5);
                        let mut hdr = String::new();
                        for l in &lines[hdr_start..=idx] {
                            let c = l.split("//").next().unwrap_or(l).trim();
                            if !hdr.is_empty() {
                                hdr.push(' ');
                            }
                            hdr.push_str(c);
                        }
                        let before_brace = hdr.rsplit_once('{').map(|(a, _)| a).unwrap_or(&hdr);
                        let Some(impl_pos) = before_brace.rfind("impl") else {
                            return false;
                        };
                        let after_impl = &before_brace[impl_pos + 4..];
                        // Ensure `impl` was a standalone keyword (followed by whitespace or `<`)
                        if !after_impl
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_whitespace() || c == '<')
                            .unwrap_or(false)
                        {
                            return false;
                        }
                        let before_where = after_impl
                            .split(" where ")
                            .next()
                            .unwrap_or(after_impl);
                        // Check for ` for ` at angle-bracket depth 0 (`impl<T> Trait<T> for Type`)
                        let bytes = before_where.as_bytes();
                        let mut angle: i32 = 0;
                        let mut i = 0;
                        while i < bytes.len() {
                            match bytes[i] {
                                b'<' => angle += 1,
                                b'>' => angle = (angle - 1).max(0),
                                _ => {
                                    if angle == 0
                                        && i + 5 <= bytes.len()
                                        && &bytes[i..i + 5] == b" for "
                                    {
                                        return true;
                                    }
                                }
                            }
                            i += 1;
                        }
                        return false;
                    }
                }
            }
        }
        false
    };

    let is_ts_js_path = |p: &str| {
        p.ends_with(".ts")
            || p.ends_with(".tsx")
            || p.ends_with(".js")
            || p.ends_with(".jsx")
            || p.ends_with(".mts")
            || p.ends_with(".cts")
            || p.ends_with(".mjs")
            || p.ends_with(".cjs")
    };

    let ts_external_base_defines_method =
        |base_tail: &str, method_name: &str, is_test_only: bool| -> bool {
        match base_tail {
            "Transform" | "Duplex" | "Writable" | "Readable" | "PassThrough" | "Stream" => {
                matches!(
                    method_name,
                    "_transform"
                        | "_flush"
                        | "_write"
                        | "_writev"
                        | "_read"
                        | "_final"
                        | "_destroy"
                        | "_construct"
                )
            }
            "EventEmitter" => matches!(
                method_name,
                "on" | "once"
                    | "off"
                    | "emit"
                    | "addListener"
                    | "removeListener"
                    | "removeAllListeners"
                    | "listeners"
                    | "rawListeners"
                    | "listenerCount"
                    | "eventNames"
                    | "setMaxListeners"
                    | "getMaxListeners"
                    | "prependListener"
                    | "prependOnceListener"
            ),
            "Map" | "WeakMap" | "Set" | "WeakSet" | "Array" => matches!(
                method_name,
                "get" | "set"
                    | "has"
                    | "delete"
                    | "clear"
                    | "keys"
                    | "values"
                    | "entries"
                    | "forEach"
                    | "add"
                    | "toJSON"
                    | "toString"
                    | "valueOf"
            ),
            "HTMLElement" | "Element" => matches!(
                method_name,
                "connectedCallback"
                    | "disconnectedCallback"
                    | "adoptedCallback"
                    | "attributeChangedCallback"
            ),
            "Component" | "PureComponent" => matches!(
                method_name,
                "render"
                    | "componentDidMount"
                    | "componentDidUpdate"
                    | "componentWillUnmount"
                    | "shouldComponentUpdate"
                    | "getSnapshotBeforeUpdate"
                    | "componentDidCatch"
                    | "getDerivedStateFromError"
                    | "getDerivedStateFromProps"
            ),
            "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError"
            | "AggregateError" => matches!(method_name, "toString" | "toJSON"),
            "Object" | "Promise" | "Date" | "RegExp" => false,
            other => {
                if other.ends_with("Error") || other.ends_with("Exception") {
                    matches!(method_name, "toString" | "toJSON")
                } else {
                    // For unknown third-party external bases (e.g. Lexical `DecoratorNode`/`TextNode`,
                    // TipTap/ProseMirror/Lit/NestJS framework classes), allow skipping zero-caller
                    // `unused` overrides (matching Python's external-base rule), while never dropping
                    // custom methods from `test_only`!
                    !is_test_only
                }
            }
        }
    };

    let ts_supertypes: HashMap<String, Vec<String>> = {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        if let Ok(raw_sup) = store.raw_supertypes() {
            for (fid, cls_name, sup_name) in raw_sup {
                let is_ts = files_by_id
                    .get(&fid)
                    .map(|f| {
                        matches!(
                            f.language,
                            crate::model::Language::TypeScript
                                | crate::model::Language::Tsx
                                | crate::model::Language::JavaScript
                        )
                    })
                    .unwrap_or(false);
                if is_ts {
                    let cls_short = cls_name.rsplit_cc().next().unwrap_or(&cls_name).trim();
                    let sup_short = sup_name
                        .split('<')
                        .next()
                        .unwrap_or(&sup_name)
                        .rsplit('.')
                        .next()
                        .unwrap_or(&sup_name)
                        .trim();
                    if !cls_short.is_empty() && !sup_short.is_empty() {
                        map.entry(cls_short.to_string())
                            .or_default()
                            .push(sup_short.to_string());
                    }
                }
            }
        }
        map
    };

    let is_ts_external_base_method =
        |lines: &[&str], start_line_1: usize, method_name: &str, is_test_only: bool| -> bool {
            if start_line_1 == 0 || lines.is_empty() {
                return false;
            }
            let idx = (start_line_1 - 1).min(lines.len() - 1);
            let mut depth: i32 = 0;
            let mut i = idx;
            while i > 0 {
                i -= 1;
                let code = lines[i].split("//").next().unwrap_or(&lines[i]);
                for ch in code.chars().rev() {
                    if ch == '}' {
                        depth += 1;
                    } else if ch == '{' {
                        depth -= 1;
                        if depth < 0 {
                            let hdr_start = i.saturating_sub(4);
                            let hdr = lines[hdr_start..=i]
                                .iter()
                                .map(|l| l.split("//").next().unwrap_or(l).trim())
                                .collect::<Vec<_>>()
                                .join(" ");
                            let before_brace = hdr.rsplit_once('{').map(|(a, _)| a).unwrap_or(&hdr);
                            if let Some((_, after_ext)) = before_brace.split_once(" extends ") {
                                let ext_part = after_ext
                                    .split(" implements ")
                                    .next()
                                    .unwrap_or(after_ext)
                                    .split('<')
                                    .next()
                                    .unwrap_or(after_ext)
                                    .trim();
                                let base_tail = ext_part
                                    .split_whitespace()
                                    .next()
                                    .unwrap_or("")
                                    .rsplit('.')
                                    .next()
                                    .unwrap_or("")
                                    .trim();
                                if !base_tail.is_empty() {
                                    // Walk 1..=4 hops up `ts_supertypes` so both direct (`extends DecoratorNode`)
                                    // and indirect (`extends BaseBlockNode` -> `extends DecoratorNode`) external
                                    // framework overrides are recognized.
                                    let mut seen_bases: HashSet<String> = HashSet::new();
                                    let mut q: std::collections::VecDeque<(String, usize)> =
                                        std::collections::VecDeque::new();
                                    seen_bases.insert(base_tail.to_string());
                                    q.push_back((base_tail.to_string(), 0));
                                    while let Some((cur_base, depth)) = q.pop_front() {
                                        if !known_ts_classes.contains(cur_base.as_str()) {
                                            if ts_external_base_defines_method(
                                                cur_base.as_str(),
                                                method_name,
                                                is_test_only,
                                            ) {
                                                return true;
                                            }
                                        } else if depth < 4 {
                                            if let Some(parents) = ts_supertypes.get(cur_base.as_str())
                                            {
                                                for p in parents {
                                                    if seen_bases.insert(p.clone()) {
                                                        q.push_back((p.clone(), depth + 1));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            return false;
                        }
                    }
                }
            }
            false
        };

    let py_external_base_defines_method = |base_tail: &str, method_name: &str, is_test_only: bool| -> bool {
        match base_tail {
            "Mapping" | "MutableMapping" | "dict" | "UserDict" | "OrderedDict" | "defaultdict" => {
                matches!(
                    method_name,
                    "keys"
                        | "values"
                        | "items"
                        | "get"
                        | "copy"
                        | "pop"
                        | "popitem"
                        | "clear"
                        | "update"
                        | "setdefault"
                        | "fromkeys"
                )
            }
            "Sequence" | "MutableSequence" | "list" | "UserList" => matches!(
                method_name,
                "index"
                    | "count"
                    | "insert"
                    | "append"
                    | "clear"
                    | "reverse"
                    | "extend"
                    | "pop"
                    | "remove"
                    | "copy"
                    | "sort"
            ),
            "Set" | "AbstractSet" | "MutableSet" | "set" | "frozenset" => matches!(
                method_name,
                "add"
                    | "discard"
                    | "pop"
                    | "clear"
                    | "remove"
                    | "isdisjoint"
                    | "issubset"
                    | "issuperset"
                    | "union"
                    | "intersection"
                    | "difference"
                    | "symmetric_difference"
                    | "copy"
                    | "update"
            ),
            "IO" | "TextIO" | "BinaryIO" | "IOBase" | "RawIOBase" | "BufferedIOBase"
            | "TextIOBase" | "StringIO" | "BytesIO" | "FileIO" => matches!(
                method_name,
                "close"
                    | "closed"
                    | "fileno"
                    | "flush"
                    | "isatty"
                    | "readable"
                    | "readline"
                    | "readlines"
                    | "seek"
                    | "seekable"
                    | "tell"
                    | "truncate"
                    | "writable"
                    | "writelines"
                    | "read"
                    | "read1"
                    | "readall"
                    | "readinto"
                    | "readinto1"
                    | "write"
                    | "detach"
                    | "encoding"
                    | "errors"
                    | "newlines"
                    | "buffer"
                    | "line_buffering"
                    | "reconfigure"
                    | "mode"
                    | "name"
            ),
            "BaseException" | "Exception" => {
                matches!(method_name, "add_note" | "with_traceback")
            }
            "Request" | "CookieJar" => matches!(
                method_name,
                "get_full_url"
                    | "get_host"
                    | "get_origin_req_host"
                    | "get_type"
                    | "get_header"
                    | "has_header"
                    | "add_header"
                    | "add_unredirected_header"
                    | "header_items"
                    | "is_unverifiable"
                    | "unverifiable"
                    | "origin_req_host"
                    | "host"
                    | "type"
            ),
            "Handler" | "StreamHandler" | "FileHandler" | "NullHandler" | "Formatter" | "Filter" => {
                matches!(
                    method_name,
                    "format"
                        | "formatTime"
                        | "formatException"
                        | "formatStack"
                        | "formatMessage"
                        | "emit"
                        | "handle"
                        | "filter"
                        | "flush"
                        | "close"
                        | "acquire"
                        | "release"
                        | "createLock"
                        | "handleError"
                )
            }
            "Thread" | "Process" => matches!(method_name, "run" | "start" | "join"),
            "Structure" | "Union" | "BigEndianStructure" | "LittleEndianStructure"
            | "_SimpleCData" => matches!(method_name, "from_param"),
            "JSONEncoder" | "JSONDecoder" => {
                matches!(method_name, "default" | "encode" | "iterencode" | "decode" | "raw_decode")
            }
            "HTMLParser" => matches!(
                method_name,
                "handle_starttag"
                    | "handle_endtag"
                    | "handle_startendtag"
                    | "handle_data"
                    | "handle_entityref"
                    | "handle_charref"
                    | "handle_comment"
                    | "handle_decl"
                    | "handle_pi"
                    | "unknown_decl"
                    | "error"
            ),
            "NodeVisitor" | "NodeTransformer" => {
                matches!(method_name, "visit" | "generic_visit") || method_name.starts_with("visit_")
            }
            "TestCase" => matches!(
                method_name,
                "setUp"
                    | "tearDown"
                    | "setUpClass"
                    | "tearDownClass"
                    | "runTest"
                    | "shortDescription"
            ),
            "Iterator" | "Iterable" | "Generator" | "Coroutine" | "AsyncGenerator"
            | "AsyncIterator" | "Awaitable" => matches!(method_name, "send" | "throw" | "close"),
            "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag" => {
                matches!(method_name, "_generate_next_value_" | "_missing_")
            }
            "str" | "bytes" | "bytearray" | "int" | "float" | "bool" | "tuple" | "complex" => false,
            other => {
                // Exception subclasses (`*Error`, `*Warning`, `*Exception`) only inherit `add_note`/`with_traceback`
                if other.ends_with("Error")
                    || other.ends_with("Warning")
                    || other.ends_with("Exception")
                {
                    matches!(method_name, "add_note" | "with_traceback")
                } else {
                    // For unknown third-party external bases (e.g. framework hooks), allow skipping
                    // zero-caller `unused` entries, but NEVER drop custom methods from `test_only`!
                    !is_test_only
                }
            }
        }
    };

    let is_python_external_base_method =
        |lines: &[&str], start_line_1: usize, method_name: &str, is_test_only: bool| -> bool {
            if start_line_1 == 0 || lines.is_empty() {
                return false;
            }
            let idx = (start_line_1 - 1).min(lines.len() - 1);
            let method_indent = lines[idx].chars().take_while(|c| *c == ' ' || *c == '\t').count();
            for l in lines[..idx].iter().rev() {
                let trimmed = l.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let indent = l.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                if indent < method_indent {
                    if let Some(rest) = trimmed.strip_prefix("class ") {
                        if let Some(open) = rest.find('(') {
                            if let Some(close) = rest[open + 1..].rfind(')') {
                                let bases_raw = &rest[open + 1..open + 1 + close];
                                for part in bases_raw.split(',') {
                                    let clean = part
                                        .split('[')
                                        .next()
                                        .unwrap_or(part)
                                        .split('=')
                                        .next()
                                        .unwrap_or(part)
                                        .trim();
                                    if clean.is_empty() || clean.contains(' ') {
                                        continue;
                                    }
                                    let tail = clean.rsplit('.').next().unwrap_or(clean).trim();
                                    if !tail.is_empty()
                                        && !matches!(
                                            tail,
                                            "object"
                                                | "ABC"
                                                | "Generic"
                                                | "Protocol"
                                                | "NamedTuple"
                                                | "TypedDict"
                                        )
                                        && !known_py_classes.contains(tail)
                                        && py_external_base_defines_method(
                                            tail,
                                            method_name,
                                            is_test_only,
                                        )
                                    {
                                        return true;
                                    }
                                }
                            }
                        }
                        return false;
                    }
                }
            }
            false
        };

    // Detect Python dynamic `getattr(self, ...)` f-string dispatch patterns across the full file
    // (handles multi-line `getattr(\n self,\n f'{schema["type"]}_schema')` and indirect
    // `name = f'{key}_schema'; getattr(self, name)`).
    let extract_py_dynamic_getattr_patterns =
        |lines: &[&str]| -> Vec<(String, String)> {
            let content = lines.join("\n");
            if !content.contains("getattr(") || !content.contains("self") {
                return Vec::new();
            }
            let mut pats: Vec<(String, String)> = Vec::new();
            let bytes = content.as_bytes();
            let mut i = 0;
            while i + 2 < bytes.len() {
                let is_f_prefix = (bytes[i] == b'f' || bytes[i] == b'F')
                    && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"')
                    && (i == 0
                        || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'));
                if !is_f_prefix {
                    i += 1;
                    continue;
                }
                let quote = bytes[i + 1];
                if i + 3 < bytes.len() && bytes[i + 2] == quote && bytes[i + 3] == quote {
                    i += 4;
                    continue;
                }
                let start = i + 2;
                let mut j = start;
                let mut brace_depth = 0usize;
                while j < bytes.len() {
                    let b = bytes[j];
                    if b == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                        continue;
                    }
                    if b == b'{' {
                        brace_depth += 1;
                    } else if b == b'}' {
                        brace_depth = brace_depth.saturating_sub(1);
                    } else if b == quote && brace_depth == 0 {
                        break;
                    } else if b == b'\n' && brace_depth == 0 {
                        break;
                    }
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == quote {
                    let body = &content[start..j];
                    if let (Some(open), Some(close)) = (body.find('{'), body.rfind('}')) {
                        if close > open {
                            let prefix = &body[..open];
                            let suffix = &body[close + 1..];
                            let valid = |s: &str| {
                                s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            };
                            let has_affix = (suffix.starts_with('_') && suffix.len() >= 4)
                                || (prefix.ends_with('_') && prefix.len() >= 4);
                            if has_affix && valid(prefix) && valid(suffix) {
                                let pat = (prefix.to_string(), suffix.to_string());
                                if !pats.contains(&pat) {
                                    pats.push(pat);
                                }
                            }
                        }
                    }
                    i = j + 1;
                } else {
                    i += 2;
                }
            }
            pats
        };

    let is_generated_source = |lines: &[&str]| -> bool {
        let mut has_heap_u8 = false;
        let mut has_heap_32 = false;
        for line in lines.iter().take(80) {
            let low = line.to_ascii_lowercase();
            if low.contains("@generated")
                || low.contains("do not edit")
                || low.contains("auto-generated")
                || low.contains("automatically generated")
                || low.contains("this file is generated")
                || low.contains("this file was generated")
                || low.contains("generated by ")
                || low.contains("emscripten")
                || low.contains("wasm-bindgen")
            {
                return true;
            }
            if line.contains("HEAPU8") {
                has_heap_u8 = true;
            }
            if line.contains("HEAP32") {
                has_heap_32 = true;
            }
            if has_heap_u8 && has_heap_32 {
                return true;
            }
        }
        false
    };
    // Q4: Group own-file heuristic checks by `file_id` and run in parallel, reading each file ONCE
    // and dropping its text immediately (eliminates the ~200 MB `file_text_cache` in RAM).
    let check_unused_file = |entries: Vec<(usize, crate::graph::DeadSymbolEntry)>| -> Vec<(usize, crate::graph::DeadSymbolEntry)> {
        let Some((_, first)) = entries.first() else {
            return Vec::new();
        };
        let is_program = script::may_be(&first.symbol.file_path);
        let needs_read = path_prefix.is_none()
            || is_program
            || entries.iter().any(|(_, e)| {
                e.symbol.kind == crate::model::SymbolKind::Method
                    && (e.symbol.file_path.ends_with(".rs")
                        || e.symbol.file_path.ends_with(".py")
                        || is_ts_js_path(&e.symbol.file_path))
            });
        if !needs_read {
            return entries;
        }
        let own_text = std::fs::read_to_string(repo_root.join(&first.symbol.file_path)).unwrap_or_default();
        let own_lines: Vec<&str> = own_text.lines().collect();
        if path_prefix.is_none() && is_generated_source(&own_lines) {
            return Vec::new();
        }
        let is_python = first.symbol.file_path.ends_with(".py")
            || is_program && script::language(own_text.as_bytes()) == crate::model::Language::Python;
        let dyn_pats: Option<Vec<(String, String)>> = if is_python
            && entries
                .iter()
                .any(|(_, e)| e.symbol.kind == crate::model::SymbolKind::Method)
        {
            Some(extract_py_dynamic_getattr_patterns(&own_lines))
        } else {
            None
        };
        let mut kept = Vec::with_capacity(entries.len());
        for (orig_idx, entry) in entries {
            let s = &entry.symbol;
            if s.kind == crate::model::SymbolKind::Method && s.file_path.ends_with(".rs") {
                if is_rust_trait_impl_method(&own_lines, s.start_line) {
                    continue;
                }
            } else if s.kind == crate::model::SymbolKind::Method && is_python {
                if is_python_external_base_method(&own_lines, s.start_line, &s.name, false) {
                    continue;
                }
                if let Some(ref pats) = dyn_pats {
                    if pats.iter().any(|(pref, suff)| {
                        (pref.is_empty() || s.name.starts_with(pref.as_str()))
                            && (suff.is_empty() || s.name.ends_with(suff.as_str()))
                            && s.name.len() > pref.len() + suff.len()
                    }) {
                        continue;
                    }
                }
            } else if s.kind == crate::model::SymbolKind::Method && is_ts_js_path(&s.file_path) {
                if is_ts_external_base_method(&own_lines, s.start_line, &s.name, false) {
                    continue;
                }
            }
            kept.push((orig_idx, entry));
        }
        kept
    };

    let mut unused_by_file: crate::model::FastMap<i64, Vec<(usize, crate::graph::DeadSymbolEntry)>> =
        crate::model::FastMap::default();
    for (idx, entry) in rep.unused.into_iter().enumerate() {
        unused_by_file
            .entry(entry.symbol.file_id)
            .or_default()
            .push((idx, entry));
    }
    let mut prefiltered_pairs: Vec<(usize, crate::graph::DeadSymbolEntry)> = unused_by_file
        .into_values()
        .collect::<Vec<_>>()
        .into_par_iter()
        .flat_map(check_unused_file)
        .collect();
    prefiltered_pairs.sort_unstable_by_key(|(idx, _)| *idx);
    let prefiltered_unused: Vec<crate::graph::DeadSymbolEntry> = prefiltered_pairs
        .into_iter()
        .map(|(_, e)| e)
        .collect();

    // Deduplicate unique candidate names and run cached FTS searches in parallel across read-only handles.
    let mut unique_names: Vec<String> = prefiltered_unused
        .iter()
        .map(|e| e.symbol.name.clone())
        .collect();
    unique_names.sort();
    unique_names.dedup();

    let fts_by_name: crate::model::FastMap<String, Vec<i64>> = if unique_names.len() >= 16 {
        let n_workers = 8usize.min(unique_names.len());
        let chunk_sz = unique_names.len().div_ceil(n_workers);
        let db_path = &store.db_path;
        let parts: Vec<Vec<(String, Vec<i64>)>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(n_workers);
            for chunk in unique_names.chunks(chunk_sz) {
                handles.push(scope.spawn(move || {
                    let ro = GraphStore::open_readonly_with_fts(db_path).ok();
                    let mut local = Vec::with_capacity(chunk.len());
                    for name in chunk {
                        let hits = ro
                            .as_ref()
                            .and_then(|r| r.fts_search_files_for_ident(name, 48).ok())
                            .unwrap_or_default();
                        local.push((name.clone(), hits));
                    }
                    local
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });
        parts.into_iter().flatten().collect()
    } else {
        unique_names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    store.fts_search_files_for_ident(name, 48).unwrap_or_default(),
                )
            })
            .collect()
    };

    // Build integer IDs for pure ASCII-identifier candidate names so each code file is read and
    // scanned ONCE in parallel into a compact `ident_id -> sorted 1-based line numbers` index.
    let mut wanted_ident_ids: crate::model::FastMap<String, usize> =
        crate::model::FastMap::default();
    let mut fallback_non_ident: crate::model::FastSet<String> = crate::model::FastSet::default();
    for name in &unique_names {
        let is_pure_ident = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if is_pure_ident {
            let id = wanted_ident_ids.len();
            wanted_ident_ids.insert(name.clone(), id);
        } else {
            fallback_non_ident.insert(name.clone());
        }
    }

    // Collect every unique code file referenced by any candidate (own file or FTS candidate).
    let mut code_fids: Vec<i64> = Vec::new();
    {
        let mut seen_fids: crate::model::FastSet<i64> = crate::model::FastSet::default();
        for entry in &prefiltered_unused {
            let s = &entry.symbol;
            if files_by_id
                .get(&s.file_id)
                .is_some_and(|f| f.language.is_code())
                && seen_fids.insert(s.file_id)
            {
                code_fids.push(s.file_id);
            }
            if let Some(cands) = fts_by_name.get(&s.name) {
                for &fid in cands {
                    if files_by_id.get(&fid).is_some_and(|f| f.language.is_code())
                        && seen_fids.insert(fid)
                    {
                        code_fids.push(fid);
                    }
                }
            }
        }
    }

    // Non-identifier names cannot use the token scan, so match them with
    // `line_contains_whole_ident` during the same single read, only in the files their
    // candidates check, keeping line numbers instead of every file's lines.
    let fallback_ids: crate::model::FastMap<&str, usize> = fallback_non_ident
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), wanted_ident_ids.len() + i))
        .collect();
    let mut fallback_needs: crate::model::FastMap<i64, Vec<(usize, &str)>> =
        crate::model::FastMap::default();
    if !fallback_ids.is_empty() {
        for entry in &prefiltered_unused {
            let s = &entry.symbol;
            let Some((&name, &id)) = fallback_ids.get_key_value(s.name.as_str()) else {
                continue;
            };
            let cands = fts_by_name.get(&s.name).map(|v| v.as_slice()).unwrap_or(&[]);
            for &fid in std::iter::once(&s.file_id).chain(cands) {
                fallback_needs.entry(fid).or_default().push((id, name));
            }
        }
        for needs in fallback_needs.values_mut() {
            needs.sort_unstable();
            needs.dedup();
        }
    }
    let per_file_index: crate::model::FastMap<i64, crate::model::FastMap<usize, Vec<usize>>> = code_fids
        .par_iter()
        .map(|&fid| {
            let mut idx_map: crate::model::FastMap<usize, Vec<usize>> =
                crate::model::FastMap::default();
            let content_opt = files_by_id
                .get(&fid)
                .and_then(|frec| std::fs::read_to_string(repo_root.join(&frec.path)).ok());
            if let Some(content) = content_opt {
                if !wanted_ident_ids.is_empty() {
                    for (idx0, line) in content.lines().enumerate() {
                        let code_part = line.split("//").next().unwrap_or(line);
                        let bytes = code_part.as_bytes();
                        let len = bytes.len();
                        let mut i = 0usize;
                        while i < len {
                            if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
                                let start = i;
                                i += 1;
                                while i < len
                                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                                {
                                    i += 1;
                                }
                                let tok = &code_part[start..i];
                                if let Some(&ident_id) = wanted_ident_ids.get(tok) {
                                    let ln = idx0 + 1;
                                    let vec = idx_map.entry(ident_id).or_default();
                                    if vec.last().copied() != Some(ln) {
                                        vec.push(ln);
                                    }
                                }
                            } else {
                                i += 1;
                            }
                        }
                    }
                }
                if let Some(needs) = fallback_needs.get(&fid) {
                    for (idx0, line) in content.lines().enumerate() {
                        for &(id, name) in needs {
                            if line_contains_whole_ident(line, name) {
                                idx_map.entry(id).or_default().push(idx0 + 1);
                            }
                        }
                    }
                }
            }
            (fid, idx_map)
        })
        .collect();

    // Verify all candidates in parallel, then merge in exact original `prefiltered_unused` order.
    enum UnusedVerdict {
        UsedInProd,
        TestOnly(crate::graph::DeadSymbolEntry, Vec<String>),
        Unused(crate::graph::DeadSymbolEntry),
    }
    let verdicts: Vec<UnusedVerdict> = prefiltered_unused
        .into_par_iter()
        .map(|entry| {
            let s = &entry.symbol;
            let ident_id_opt = wanted_ident_ids
                .get(&s.name)
                .or_else(|| fallback_ids.get(s.name.as_str()))
                .copied();
            let cand_fids = fts_by_name
                .get(&s.name)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let mut used_in_prod = false;
            let mut test_ref_files: Vec<String> = Vec::new();

            let mut check_fids: Vec<i64> = Vec::with_capacity(1 + cand_fids.len());
            check_fids.push(s.file_id);
            for &fid in cand_fids {
                if fid != s.file_id {
                    check_fids.push(fid);
                }
            }

            for fid in check_fids {
                let Some(frec) = files_by_id.get(&fid) else {
                    continue;
                };
                if !frec.language.is_code() {
                    continue;
                }
                let Some(idx_map) = per_file_index.get(&fid) else {
                    continue;
                };
                let found_here = if let Some(ident_id) = ident_id_opt {
                    idx_map.get(&ident_id).is_some_and(|lines| {
                        if fid != s.file_id {
                            !lines.is_empty()
                        } else {
                            lines
                                .iter()
                                .any(|&ln| ln < s.start_line || ln > s.end_line)
                        }
                    })
                } else {
                    false
                };
                if found_here {
                    let pl = frec.path.to_ascii_lowercase();
                    let is_t =
                        frec.is_test || pl.starts_with("testing/") || pl.contains("/testing/");
                    if is_t {
                        if !test_ref_files.contains(&frec.path) {
                            test_ref_files.push(frec.path.clone());
                        }
                    } else {
                        used_in_prod = true;
                        break;
                    }
                }
            }

            if used_in_prod {
                UnusedVerdict::UsedInProd
            } else if !test_ref_files.is_empty() {
                UnusedVerdict::TestOnly(entry, test_ref_files)
            } else {
                UnusedVerdict::Unused(entry)
            }
        })
        .collect();

    let mut verified_unused = Vec::with_capacity(verdicts.len());
    for verdict in verdicts {
        match verdict {
            UnusedVerdict::UsedInProd => {}
            UnusedVerdict::TestOnly(entry, test_ref_files) => {
                let nl = entry.symbol.name.to_ascii_lowercase();
                let is_test_helper = nl.starts_with("test_")
                    || nl.starts_with("mock_")
                    || nl.starts_with("stub_")
                    || nl.starts_with("fake_")
                    || nl.starts_with("fixture_");
                if !is_test_helper {
                    rep.test_only.push(crate::graph::DeadSymbolEntry {
                        symbol: entry.symbol,
                        test_callers: test_ref_files,
                    });
                }
            }
            UnusedVerdict::Unused(entry) => {
                verified_unused.push(entry);
            }
        }
    }
    rep.unused = verified_unused;
    // Also filter Rust trait impl methods and Python external-base interface overrides
    // (e.g. `NullFile(IO[str])`, `FileProxy(io.TextIOBase)`, `WindowsCoordinates(ctypes.Structure)`)
    // out of `test_only`, matching `unused`! Like `check_unused_file`, read each file ONCE and
    // drop its text, instead of caching every file's lines for the rest of the command.
    let check_test_only_file = |entries: Vec<(usize, crate::graph::DeadSymbolEntry)>| -> Vec<(usize, crate::graph::DeadSymbolEntry)> {
        let Some((_, first)) = entries.first() else {
            return Vec::new();
        };
        let is_program = script::may_be(&first.symbol.file_path);
        let needs_read = path_prefix.is_none()
            || is_program
            || entries.iter().any(|(_, e)| {
                e.symbol.kind == crate::model::SymbolKind::Method
                    && (e.symbol.file_path.ends_with(".rs")
                        || e.symbol.file_path.ends_with(".py")
                        || is_ts_js_path(&e.symbol.file_path))
            });
        if !needs_read {
            return entries;
        }
        let own_text = std::fs::read_to_string(repo_root.join(&first.symbol.file_path)).unwrap_or_default();
        let own_lines: Vec<&str> = own_text.lines().collect();
        if path_prefix.is_none() && is_generated_source(&own_lines) {
            return Vec::new();
        }
        let is_python = first.symbol.file_path.ends_with(".py")
            || is_program && script::language(own_text.as_bytes()) == crate::model::Language::Python;
        let mut dyn_pats: Option<Vec<(String, String)>> = None;
        let mut kept = Vec::with_capacity(entries.len());
        for (orig_idx, entry) in entries {
            let s = &entry.symbol;
            if s.kind == crate::model::SymbolKind::Method && s.file_path.ends_with(".rs") {
                if is_rust_trait_impl_method(&own_lines, s.start_line) {
                    continue;
                }
            } else if s.kind == crate::model::SymbolKind::Method && is_python {
                if is_python_external_base_method(&own_lines, s.start_line, &s.name, true) {
                    continue;
                }
                let pats = dyn_pats.get_or_insert_with(|| extract_py_dynamic_getattr_patterns(&own_lines));
                if pats.iter().any(|(pref, suff)| {
                    (pref.is_empty() || s.name.starts_with(pref.as_str()))
                        && (suff.is_empty() || s.name.ends_with(suff.as_str()))
                        && s.name.len() > pref.len() + suff.len()
                }) {
                    continue;
                }
            } else if s.kind == crate::model::SymbolKind::Method && is_ts_js_path(&s.file_path) {
                if is_ts_external_base_method(&own_lines, s.start_line, &s.name, true) {
                    continue;
                }
            }
            kept.push((orig_idx, entry));
        }
        kept
    };
    let mut test_only_by_file: crate::model::FastMap<i64, Vec<(usize, crate::graph::DeadSymbolEntry)>> =
        crate::model::FastMap::default();
    for (idx, entry) in std::mem::take(&mut rep.test_only).into_iter().enumerate() {
        test_only_by_file
            .entry(entry.symbol.file_id)
            .or_default()
            .push((idx, entry));
    }
    let mut kept_test_only: Vec<(usize, crate::graph::DeadSymbolEntry)> = test_only_by_file
        .into_values()
        .collect::<Vec<_>>()
        .into_par_iter()
        .flat_map(check_test_only_file)
        .collect();
    kept_test_only.sort_unstable_by_key(|(idx, _)| *idx);
    rep.test_only = kept_test_only.into_iter().map(|(_, e)| e).collect();
    if !include_exported {
        rep.set_exported_apart();
    }

    if format == OutputFormat::Json {
        let out = serde_json::to_string_pretty(&rep)?;
        let _ = store.put_cmd_cache(&cache_key, &out);
        return Ok(out);
    }

    let eff_limit = if limit == 0 { usize::MAX } else { limit };
    let unused_shown = rep.unused.len().min(eff_limit);
    let unused_trunc = rep.unused.len().saturating_sub(unused_shown);
    let test_shown = rep.test_only.len().min(eff_limit);
    let test_trunc = rep.test_only.len().saturating_sub(test_shown);

    let dead_kind_label = |s: &crate::model::Symbol| -> &'static str {
        if s.signature.starts_with("@setter ") {
            "setter"
        } else if s.signature.starts_with("@property ") {
            "property"
        } else {
            s.kind.as_str()
        }
    };

    let mut out = String::new();
    if format == OutputFormat::Xml {
        out.push_str(&format!(
            "<dead_code repo=\"{}\" scanned=\"{}\" unused=\"{}\" unused_shown=\"{}\" unused_truncated=\"{}\" exported_unused=\"{}\" test_only=\"{}\" test_only_shown=\"{}\" test_only_truncated=\"{}\" include_exported=\"{}\">\n",
            repo_display_name(repo_root),
            rep.scanned_symbols,
            rep.unused.len(),
            unused_shown,
            unused_trunc,
            rep.exported_unused.len(),
            rep.test_only.len(),
            test_shown,
            test_trunc,
            include_exported
        ));
        for (tag, note, label, items) in [
            ("unused", "", "unused", &rep.unused),
            ("exported_unused", " note=\"exported, but nothing in this repository uses it\"", "exported unused", &rep.exported_unused),
        ] {
            if items.is_empty() {
                continue;
            }
            let shown = items.len().min(eff_limit);
            let truncated = items.len() - shown;
            out.push_str(&format!("  <{tag} shown=\"{shown}\" total=\"{}\" truncated=\"{truncated}\"{note}>\n", items.len()));
            for item in &items[..shown] {
                let s = &item.symbol;
                out.push_str(&format!(
                    "    {}:L{}-{} | {} ({})\n",
                    s.file_path,
                    s.start_line,
                    s.end_line,
                    s.qualified_name,
                    dead_kind_label(s)
                ));
            }
            if truncated > 0 {
                out.push_str(&format!(
                    "    <!-- ... (+{truncated} more {label} symbols omitted; pass --in <path>, --limit 0, or --format json to view all) -->\n"
                ));
            }
            out.push_str(&format!("  </{tag}>\n"));
        }
        if !rep.test_only.is_empty() {
            out.push_str(&format!(
                "  <test_only shown=\"{}\" total=\"{}\" truncated=\"{}\">\n",
                test_shown,
                rep.test_only.len(),
                test_trunc
            ));
            for item in rep.test_only.iter().take(eff_limit) {
                let s = &item.symbol;
                out.push_str(&format!(
                    "    {}:L{}-{} | {} ({}) — tests: {}\n",
                    s.file_path,
                    s.start_line,
                    s.end_line,
                    s.qualified_name,
                    dead_kind_label(s),
                    item.test_callers.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if test_trunc > 0 {
                out.push_str(&format!(
                    "    <!-- ... (+{} more test-only symbols omitted; pass --in <path>, --limit 0, or --format json to view all) -->\n",
                    test_trunc
                ));
            }
            out.push_str("  </test_only>\n");
        }
        out.push_str("</dead_code>\n");
    } else {
        out.push_str(&format!(
            "## Dead Code Audit (`{}` · {} scanned · {} unused · {} exported unused · {} test-only)\n\n",
            repo_display_name(repo_root),
            rep.scanned_symbols,
            rep.unused.len(),
            rep.exported_unused.len(),
            rep.test_only.len()
        ));
        for (title, items) in [
            ("Unreferenced Symbols", &rep.unused),
            ("Exported, but Nothing in This Repository Uses It", &rep.exported_unused),
        ] {
            if items.is_empty() {
                continue;
            }
            let shown = items.len().min(eff_limit);
            let truncated = items.len() - shown;
            out.push_str(&format!("### {title} (showing {shown}/{})\n", items.len()));
            for item in &items[..shown] {
                let s = &item.symbol;
                out.push_str(&format!(
                    "- `{}:L{}-{}` `{}` ({})\n",
                    s.file_path,
                    s.start_line,
                    s.end_line,
                    s.qualified_name,
                    dead_kind_label(s)
                ));
            }
            if truncated > 0 {
                out.push_str(&format!(
                    "\n_... +{truncated} more omitted (pass `--in <path>`, `--limit 0`, or `--format json` to view all)_\n"
                ));
            }
            out.push('\n');
        }
        if !rep.test_only.is_empty() {
            out.push_str(&format!(
                "### Test-Only Symbols (showing {}/{})\n",
                test_shown,
                rep.test_only.len()
            ));
            for item in rep.test_only.iter().take(eff_limit) {
                let s = &item.symbol;
                out.push_str(&format!(
                    "- `{}:L{}-{}` `{}` ({}) — tests: `{}`\n",
                    s.file_path,
                    s.start_line,
                    s.end_line,
                    s.qualified_name,
                    dead_kind_label(s),
                    item.test_callers.iter().take(4).cloned().collect::<Vec<_>>().join("`, `")
                ));
            }
            if test_trunc > 0 {
                out.push_str(&format!(
                    "\n_... +{} more omitted (pass `--in <path>`, `--limit 0`, or `--format json` to view all)_\n",
                    test_trunc
                ));
            }
        }
    }
    let _ = store.put_cmd_cache(&cache_key, &out);
    Ok(out)
}

/// Detect circular dependencies at the file or module level (`ripgraph cycles`).
pub fn run_cycles(
    repo_root: &Path,
    level: &str,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    run_cycles_with_options(repo_root, level, false, format, auto_sync)
}

/// Detect circular dependencies with optional `--include-type-only` flag (includes TS `import type`
/// / erased interface imports and Python `if TYPE_CHECKING:` imports).
pub fn run_cycles_with_options(
    repo_root: &Path,
    level: &str,
    include_type_only: bool,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let is_mod = level.eq_ignore_ascii_case("module") || level.eq_ignore_ascii_case("mod");
    let level_label = if is_mod { "module" } else { "file" };
    let cache_key = format!(
        "cycles|repo={}|level={}|type_only={}|fmt={:?}",
        repo_display_name(repo_root),
        level_label,
        include_type_only,
        format
    );
    if let Ok(Some(cached)) = store.get_cmd_cache(&cache_key) {
        return Ok(cached);
    }
    let files = store.load_non_test_files_for_cycles()?;
    let cycles = CodeGraph::find_cycles_stream(&files, &store, is_mod, include_type_only)?;
    drop(files);

    if format == OutputFormat::Json {
        let out = serde_json::to_string_pretty(&serde_json::json!({
            "repo": repo_display_name(repo_root),
            "level": level_label,
            "count": cycles.len(),
            "cycles": cycles,
        }))?;
        let _ = store.put_cmd_cache(&cache_key, &out);
        return Ok(out);
    }
    let mut out = String::new();
    if format == OutputFormat::Xml {
        out.push_str(&format!(
            "<cycles repo=\"{}\" level=\"{}\" count=\"{}\">\n",
            repo_display_name(repo_root),
            level_label,
            cycles.len()
        ));
        for (idx, c) in cycles.iter().enumerate() {
            out.push_str(&format!(
                "  <cycle index=\"{}\" size=\"{}\">{}</cycle>\n",
                idx + 1,
                c.len(),
                c.join(" <-> ")
            ));
        }
        out.push_str("</cycles>\n");
    } else {
        out.push_str(&format!(
            "## Circular Dependencies (`{}` · {} level · {} cycles)\n\n",
            repo_display_name(repo_root),
            level_label,
            cycles.len()
        ));
        if cycles.is_empty() {
            out.push_str("_No circular dependencies detected._\n");
        } else {
            for (idx, c) in cycles.iter().enumerate() {
                out.push_str(&format!("{}. ({} nodes) `{}`\n", idx + 1, c.len(), c.join("` ↔ `")));
            }
        }
    }
    let _ = store.put_cmd_cache(&cache_key, &out);
    Ok(out)
}

/// Structural symbol filter (`ripgraph find --kind ... --in ... --min-callers ...`).
pub fn run_find(
    repo_root: &Path,
    filter: &graph::FindFilter<'_>,
    format: OutputFormat,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let cache_key = format!(
        "find|repo={}|k={}|in={}|n={}|min={:?}|max={:?}|exp={}|un={}|t={}|lim={}|fmt={:?}",
        repo_display_name(repo_root),
        filter.kind.map(|k| k.as_str()).unwrap_or(""),
        filter.path_prefix.unwrap_or(""),
        filter.name_contains.unwrap_or(""),
        filter.min_callers,
        filter.max_callers,
        filter.exported_only,
        filter.unused_only,
        filter.include_tests,
        filter.limit,
        format
    );
    if let Ok(Some(cached)) = store.get_cmd_cache(&cache_key) {
        return Ok(cached);
    }
    let items = store.find_symbols_with_caller_stats(filter)?;

    if format == OutputFormat::Json {
        let out = serde_json::to_string_pretty(&serde_json::json!({
            "repo": repo_display_name(repo_root),
            "count": items.len(),
            "items": items,
        }))?;
        let _ = store.put_cmd_cache(&cache_key, &out);
        return Ok(out);
    }
    let mut out = String::new();
    if format == OutputFormat::Xml {
        out.push_str(&format!(
            "<find_results repo=\"{}\" count=\"{}\">\n",
            repo_display_name(repo_root),
            items.len()
        ));
        for it in &items {
            let s = &it.symbol;
            out.push_str(&format!(
                "  <symbol path=\"{}\" lines=\"{}-{}\" name=\"{}\" kind=\"{}\" exported=\"{}\" prod_callers=\"{}\" prod_calls=\"{}\" test_callers=\"{}\" sure_callers=\"{}\">{}</symbol>\n",
                s.file_path,
                s.start_line,
                s.end_line,
                s.qualified_name,
                s.kind.as_str(),
                s.exported,
                it.prod_callers,
                it.prod_calls,
                it.test_callers,
                it.sure_callers,
                s.signature
            ));
        }
        out.push_str("</find_results>\n");
    } else {
        out.push_str(&format!(
            "## ripgraph Find ({} matches)\n\n",
            items.len()
        ));
        if items.iter().any(|it| it.sure_callers != it.callers(filter.include_tests)) {
            out.push_str("Ordered by `sure`: the callers without guesses, and without the `new X()` of a constructor, which count for its class.\n\n");
        }
        for it in &items {
            let s = &it.symbol;
            out.push_str(&format!(
                "- `{}:L{}-{}` **`{}`** ({} · prod callers: {}, calls among them: {}, test callers: {}{})\n",
                s.file_path,
                s.start_line,
                s.end_line,
                s.qualified_name,
                s.kind.as_str(),
                it.prod_callers,
                it.prod_calls,
                it.test_callers,
                if it.sure_callers == it.callers(filter.include_tests) { String::new() } else { format!(", sure: {}", it.sure_callers) }
            ));
        }
    }
    let _ = store.put_cmd_cache(&cache_key, &out);
    Ok(out)
}

/// Generate a deterministic zero-LLM Markdown architecture & health report (`ripgraph report`).
pub fn run_report(
    repo_root: &Path,
    out_path: Option<&Path>,
    auto_sync: bool,
) -> Result<String> {
    let store = ensure_synced(repo_root, auto_sync)?;
    let roles_gen = store.file_roles_gen().unwrap_or(0);
    let cache_key = format!(
        "report|repo={}|roles_gen={}",
        repo_display_name(repo_root),
        roles_gen
    );
    if let Ok(Some(cached)) = store.get_cmd_cache(&cache_key) {
        if let Some(p) = out_path {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            fs::write(p, &cached)?;
        }
        return Ok(cached);
    }

    let files = store.all_files()?;
    let (_, symbols_len, edges_len) = store.counts()?;
    let agg = store.load_file_edge_agg()?;
    let cached_roles = store.get_file_roles().unwrap_or_default();

    let files_len = files.len();

    let mut lang_counts: HashMap<&'static str, usize> = HashMap::new();
    for f in &files {
        *lang_counts.entry(f.language.as_str()).or_insert(0) += 1;
    }
    let mut lang_vec: Vec<(&str, usize)> = lang_counts.into_iter().collect();
    lang_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let entrypoints = store.entrypoints_for_report()?;
    let sym_info = store.file_symbol_summary_for_arch(
        true,
        store::ExportedNames::SmallestDistinct(graph::CLUSTER_TOP_SYMBOLS),
    )?;
    let (clusters, cross_edges, god_nodes) =
        CodeGraph::detect_louvain_communities_from_agg(&files, &sym_info, &agg, None, None);
    let file_cycles = CodeGraph::find_cycles_from_agg(&files, &agg, false, false);
    drop(agg);
    drop(sym_info);
    drop(files);

    let dead = store.compute_dead_code_for_report()?;

    let mut md = String::new();
    md.push_str(&format!("# Repository Graph Report: `{}`\n\n", repo_display_name(repo_root)));
    md.push_str(&format!(
        "- **Files:** {} · **Symbols:** {} · **Edges:** {}\n",
        files_len,
        symbols_len,
        edges_len
    ));
    let langs_str: Vec<String> = lang_vec
        .iter()
        .map(|(l, c)| format!("{} ({})", l, c))
        .collect();
    md.push_str(&format!("- **Languages:** {}\n", langs_str.join(", ")));
    md.push_str(&format!(
        "- **Health:** {} Louvain communities · {} file cycle(s) · {} unreferenced / {} test-only internal symbols\n\n",
        clusters.len(),
        file_cycles.len(),
        dead.unused.len(),
        dead.test_only.len()
    ));

    md.push_str("## Top God Nodes (Highest Structural Centrality)\n\n");
    md.push_str("| File | PageRank | Fan-In | Fan-Out | Symbols | Role |\n");
    md.push_str("| :--- | ---: | ---: | ---: | ---: | :--- |\n");
    for g in god_nodes.iter().take(10) {
        let role = cached_roles
            .get(&g.file_path)
            .map(|(_, r, _)| r.as_str())
            .unwrap_or("—");
        md.push_str(&format!(
            "| `{}` | {:.2} | {} | {} | {} | {} |\n",
            g.file_path, g.pagerank, g.in_degree, g.out_degree, g.symbols, role
        ));
    }

    md.push_str("\n## Louvain Functional Communities\n\n");
    for c in clusters.iter().take(15) {
        let syms_preview = if c.top_symbols.is_empty() {
            String::new()
        } else {
            format!(" — key: `{}`", c.top_symbols.join("`, `"))
        };
        md.push_str(&format!(
            "- **`{}`** ({} files · {} lines · {} symbols · rank {:.2}){}\n",
            c.name,
            c.files.len(),
            c.total_lines,
            c.total_symbols,
            c.pagerank_sum,
            syms_preview
        ));
    }

    if !cross_edges.is_empty() {
        md.push_str("\n## Strongest Cross-Community Couplings\n\n");
        for ((a, b), w) in cross_edges.iter().take(12) {
            md.push_str(&format!("- `{}` → `{}` ({} edges)\n", a, b, w));
        }
    }

    md.push_str("\n## Circular Dependencies\n\n");
    if file_cycles.is_empty() {
        md.push_str("_None detected at file level._\n");
    } else {
        for (i, cyc) in file_cycles.iter().take(12).enumerate() {
            md.push_str(&format!("{}. ({} files) `{}`\n", i + 1, cyc.len(), cyc.join("` ↔ `")));
        }
    }

    if !entrypoints.is_empty() {
        md.push_str("\n## Key Entrypoints\n\n");
        for ep in entrypoints.iter().take(15) {
            md.push_str(&format!("- {}\n", ep));
        }
    }

    md.push_str("\n## Dead / Test-Only Internal Symbols\n\n");
    if dead.unused.is_empty() && dead.test_only.is_empty() {
        md.push_str("_No unreferenced or test-only internal symbols found._\n");
    } else {
        for item in dead.unused.iter().take(20) {
            let s = &item.symbol;
            md.push_str(&format!(
                "- `[unused]` `{}:L{}-{}` `{}` ({})\n",
                s.file_path,
                s.start_line,
                s.end_line,
                s.qualified_name,
                s.kind.as_str()
            ));
        }
        for item in dead.test_only.iter().take(20) {
            let s = &item.symbol;
            md.push_str(&format!(
                "- `[test-only]` `{}:L{}-{}` `{}` — used by `{}`\n",
                s.file_path,
                s.start_line,
                s.end_line,
                s.qualified_name,
                item.test_callers.iter().take(3).cloned().collect::<Vec<_>>().join("`, `")
            ));
        }
    }

    let _ = store.put_cmd_cache(&cache_key, &md);
    if let Some(p) = out_path {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(p, &md)?;
    }
    Ok(md)
}

pub fn collect_stats_json(repo_root: &Path) -> Result<serde_json::Value> {
    let db_path = store::resolve_db_path(repo_root);
    let ro_result = if db_path.exists() {
        GraphStore::open_readonly_main(repo_root).ok().and_then(|ro| {
            if ro.schema_is_current() && ro.has_files().unwrap_or(false) {
                ro.stats_summary().ok().map(|s| (ro.db_path.clone(), s))
            } else {
                None
            }
        })
    } else {
        None
    };
    let (db_path, (files_count, symbols_count, edges_count, langs, edge_kinds, parse_errors)) =
        if let Some(res) = ro_result {
            res
        } else {
            let store = ensure_synced(repo_root, false)?;
            let summary = store.stats_summary()?;
            (store.db_path.clone(), summary)
        };

    let db_bytes = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);

    let (laya_up, clef_up) = reranker::classifier_status();

    let _ = EdgeKind::Calls;
    Ok(serde_json::json!({
        "repo": repo_root.display().to_string(),
        "db_path": db_path.display().to_string(),
        "db_bytes": db_bytes,
        "files": files_count,
        "symbols": symbols_count,
        "edges": edges_count,
        "languages": langs,
        "parse_errors_by_language": parse_errors,
        "edge_kinds": edge_kinds,
        "classifiers": {
            "laya_url": laya::effective_laya_url(),
            "laya_8081": laya_up,
            "clef_flash_8082": clef_up,
        }
    }))
}
