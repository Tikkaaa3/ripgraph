use crate::model::StrCc as _;
use crate::model::{
    EdgeKind, FastCollectionExt as _, FastMap as HashMap, FastSet as HashSet, FileRecord, Language,
    SymbolKind,
};
use crate::c_macros::InMacro;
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

mod calls;
mod class_members;
mod config;
mod facts;
mod modules;
mod py_locals;
mod types;
use calls::*;
use class_members::*;
use config::*;
use facts::*;
pub(crate) use config::load_go_module_path;
pub(crate) use facts::is_cpp_pointer_class;
use crate::go_programs::{GoPrograms, Part};
use modules::*;
use py_locals::*;
use types::*;
pub use config::config_fingerprint;
pub(crate) use config::{config_scan, config_scan_from_persisted, folder_mains, invalidate_config_scan, seed_config_scan};
pub(crate) use modules::{kotlin_platforms_meet, swift_target};
pub(crate) use types::{extract_signature_return_type, rust_sig_has_self_param};

type BarrelNamed = HashMap<i64, BarrelBinds>;
type BarrelCache = HashMap<i64, HashMap<String, Option<(i64, i64)>>>;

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

use std::sync::{Arc, Mutex, OnceLock};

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

/// What the imports of one file lead to.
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

/// What one file's calls resolved to.
struct ResolvedFile {
    file_id: i64,
    edges: Vec<ResolvedEdge>,
    results: Vec<u8>,
}

/// The links of the last call, when it has any, decide its result.
fn settle_call(results: &mut CallResults, links: &[ResolvedEdge]) {
    if links.is_empty() || matches!(results.last(), CallResult::Capped | CallResult::Guessed) {
        return;
    }
    // `one_of_constructors`: the class is certain, and its callers are asked for more often.
    let guess = links.iter().filter(|e| e.detail != "one_of_constructors").any(|e| {
        crate::graph::is_name_only_detail(&e.detail)
            || e.detail == "imported_file_method_multi"
            || (e.detail == "kotlin_lambda_member" && e.weight < 0.75)
    });
    if guess {
        results.set(CallResult::Guessed);
    } else if results.last() != CallResult::LeftOut {
        results.set(CallResult::Linked);
    }
}

/// Most headers that a C/C++ file sees through the ones it includes itself. More than 256 changed no
/// link in the repos measured.
const MAX_FURTHER_HEADERS: usize = 256;

/// The header that a C/C++ source file defines the functions of: the one of its name that it
/// includes, best the one beside it. The tests of a header and a file elsewhere don't define them
/// when `chain.h` has a `chain.cpp` beside it.
fn headers_of_sources(files: &[FileRecord], includes: &HashMap<i64, Vec<i64>>) -> crate::graph::IdMap<i64> {
    let place = |path: &str| {
        let path = path.rsplit_once('.').map_or(path, |(before, _)| before);
        let name = path.rfind('/').map_or(0, |slash| slash + 1);
        (path.len(), name)
    };
    let c_files: crate::graph::IdMap<&FileRecord> =
        files.iter().filter(|f| f.language.is_c()).map(|f| (f.id, f)).collect();
    let mut found: Vec<(i64, i64, bool)> = Vec::new();
    for (source, headers) in includes {
        let Some(file) = c_files.get(source) else { continue };
        let (end, name) = place(&file.path);
        let of_name = headers.iter().filter_map(|header| {
            let of = c_files.get(header).filter(|of| of.is_test || !file.is_test)?;
            let (header_end, header_name) = place(&of.path);
            let is_same = file.path[name..end] == of.path[header_name..header_end];
            is_same.then(|| (*source, *header, file.path[..name] == of.path[..header_name]))
        });
        found.extend(of_name.min_by_key(|(.., beside)| !beside));
    }
    let beside: HashSet<i64> = found.iter().filter(|(.., beside)| *beside).map(|(_, header, _)| *header).collect();
    found.retain(|(_, header, is_beside)| *is_beside || !beside.contains(header));
    found.into_iter().map(|(source, header, _)| (source, header)).collect()
}

/// The headers a C/C++ file sees: the ones it includes and, nearest first, what those include
/// (`fmt/format.h` brings `fmt/core.h`). `includes` is in path order, so the limit leaves out the
/// same headers in every run.
fn visible_headers(fid: i64, includes: &HashMap<i64, Vec<i64>>) -> Option<HashSet<i64>> {
    let direct = includes.get(&fid)?;
    let mut seen: HashSet<i64> = direct.iter().copied().collect();
    let max = seen.len() + MAX_FURTHER_HEADERS;
    let mut queue: Vec<i64> = direct.clone();
    let mut at = 0;
    'walk: while let Some(header) = queue.get(at) {
        at += 1;
        for &next in includes.get(header).into_iter().flatten() {
            if next != fid && seen.insert(next) {
                queue.push(next);
                if seen.len() == max {
                    break 'walk;
                }
            }
        }
    }
    Some(seen)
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
    // Of Java and Go methods (`DecodedResolverFile::headers`).
    let mut headers: HashMap<i64, String> = HashMap::default();
    let mut csharp_returns: HashMap<i64, String> = HashMap::default();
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
                    let need_imps = matches!(f.language, Language::Kotlin | Language::C | Language::Cpp | Language::Go)
                        || !use_persisted_barrels
                        || scoped_set.as_ref().map_or(true, |s| s.contains(&f.id));
                    let rows = if need_imps {
                        ImportRows::All
                    } else if matches!(f.language, Language::Php | Language::CSharp) {
                        ImportRows::Namespace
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
                headers.extend(std::mem::take(&mut d.headers));
                csharp_returns.extend(std::mem::take(&mut d.csharp_returns));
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
        let (mut symbols, mut headings, mut fn_returns, returns) = reader.load_resolver_symbols()?;
        csharp_returns.extend(returns);
        headers.extend(reader.go_method_shapes()?);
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
                    .filter(|f| matches!(f.language, Language::Kotlin | Language::C | Language::Cpp | Language::Go) || sset.contains(&f.id))
                    .map(|f| f.id)
                    .collect();
                let mut rows = reader.raw_imports_for_file_ids(&ids)?;
                // Which PHP or C# file has a class depends on the namespace of every file, not only the scoped ones.
                if files.iter().any(|f| matches!(f.language, Language::Php | Language::CSharp)) {
                    let loaded: HashSet<i64> = ids.iter().copied().collect();
                    rows.extend(
                        reader
                            .raw_namespaces()?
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
    // C++: the default arguments of a function stand where it is first declared: in a header, or
    // in its class. The definition does not repeat them.
    let mut symbols: Vec<ResolverSymbol> = symbols;
    {
        let sources: HashSet<i64> = files.iter().filter(|f| f.language == Language::Cpp).map(|f| f.id).collect();
        let mut defaults: HashMap<&str, Vec<(u8, u8)>> = HashMap::default();
        for (_, function, _, counts) in raw_field_types.iter().filter(|f| f.2 == crate::parser::CPP_DEFAULTS) {
            let counts = counts.split_once('-').and_then(|(min, max)| Some((min.parse().ok()?, max.parse().ok()?)));
            defaults.entry(function).or_default().extend(counts);
        }
        for s in symbols.iter_mut().filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method) && sources.contains(&s.file_id)) {
            // The prototype with as many parameters: of the class, or of a namespace.
            let written = s.qualified_name();
            let member = written.rsplit_once_cc().map(|(class, _)| class.rsplit_cc().next().unwrap_or(class).len());
            let member = member.map(|class| &written[written.len() - s.name().len() - 2 - class..]);
            let known = member.and_then(|name| defaults.get(name)).or_else(|| defaults.get(s.name()));
            let fewest = known.into_iter().flatten().filter(|(_, max)| *max == s.arity_max).map(|(min, _)| *min).min();
            s.arity_min = fewest.unwrap_or(u8::MAX).min(s.arity_min);
        }
    }
    kotlin_members_of_expect(&mut symbols);
    kotlin_defaults_of_expect(&mut symbols);
    kotlin_defaults_of_base(&mut symbols, &raw_supertypes, &files);
    let symbols = symbols;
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

    let mut tsconfig = load_tsconfig_paths(repo_root, cfg_scan);
    tsconfig.find_sources(&files);
    let tsconfig = tsconfig;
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
    let mut ignored_names: HashMap<Language, HashSet<&str>> = HashMap::new();
    for f in &files {
        ignored_names.entry(f.language).or_insert_with(|| common_names(f.language));
    }
    timer.mark("resolver_configs", &[]);
    let py_locals = PyLocals::new(&symbols, &files);

    let is_member = |s: &&ResolverSymbol| {
        !(s.is_type_checking()
            || s.is_nested_local() && !(s.is_escaping_nested() && s.kind == SymbolKind::Method)
            || (s.kind.is_non_callable_member() && !(s.kind == SymbolKind::Property && s.name().ends_with('='))))
    };

    // R-c: build file maps and heavy symbol maps in parallel (one sequential pass per map
    // so first-wins / last-wins semantics remain identical to the single-threaded loop).
    let (
        (
            (file_by_id, path_to_id, stem_to_ids, go_pkg_files_by_dir, go_test_files_by_dir, all_path_segments),
            (
                sym_by_id,
                syms_by_file,
                nested_by_file,
                escaping_by_file_name,
                nested_name_counts,
                known_class_names,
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
                    let mut go_test_files_by_dir: HashMap<&str, Vec<i64>> = HashMap::new();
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
                            // No import means the program `exe/rubocop`: see `is_program`.
                            if !is_program(&f.path) {
                                stem_to_ids.entry(stem).or_default().push(f.id);
                            }
                        }
                        if f.language == Language::Go {
                            let dir = f
                                .path
                                .rsplit_once('/')
                                .map(|(d, _)| d)
                                .unwrap_or("");
                            let by_dir = if is_go_test(&f.path) { &mut go_test_files_by_dir } else { &mut go_pkg_files_by_dir };
                            by_dir.entry(dir).or_default().push(f.id);
                        }
                    }
                    (
                        file_by_id,
                        path_to_id,
                        stem_to_ids,
                        go_pkg_files_by_dir,
                        go_test_files_by_dir,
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
                    let mut known_class_names: calls::ByFamily<HashSet<&str>> = Default::default();
                    let language_of: crate::graph::IdMap<Language> = files.iter().map(|f| (f.id, f.language)).collect();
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
                            known_class_names.of_mut(language_of.get(&s.file_id).copied().unwrap_or(Language::Unknown)).insert(s.name());
                        }
                        if s.is_type_checking() {
                            continue;
                        }
                        if s.is_nested_local() && !s.is_js_entry() {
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
                                // A setter never replaces the property it shadows, nor a function
                                // the type it is named after: `fun Builder(): Builder` next to
                                // `interface Builder : Base`. Members and bases belong to the type.
                                sym_by_file_qname.insert_unless(s, |prev| {
                                    s.is_setter() && prev.is_property()
                                        || s.kind == SymbolKind::Function
                                            && matches!(
                                                prev.kind,
                                                SymbolKind::Class
                                                    | SymbolKind::Struct
                                                    | SymbolKind::Interface
                                                    | SymbolKind::Trait
                                                    | SymbolKind::Enum
                                            )
                                });
                            }
                            sym_by_file_qname.shrink_to_fit();
                            sym_by_file_qname
                        },
                        || {
                            SymsByFileName::build(symbols.iter().filter(|s| {
                                !(s.is_type_checking()
                                    || s.is_nested_local()
                                    || s.is_abstract
                                    || py_locals.contains(s)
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
                                    || s.is_abstract
                                    || s.kind.is_non_callable_member())
                            }))
                        },
                        || {
                            SymsByTypeMethod::build(symbols.iter().filter(is_member), HashMap::new())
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
    let mut csharp_ext_methods: HashMap<(&str, &str), Vec<(i64, &str, u8)>> = HashMap::new();
    let mut csharp_generic_bases: HashMap<(i64, &str, &str), Vec<(u8, u8)>> = HashMap::new();
    // The same entries by method name: `(file_id, defining_class)` of every C# extension method.
    let mut csharp_ext_by_name: HashMap<&str, Vec<(i64, &str, &str, u8)>> = HashMap::new();
    // Kotlin functions whose last parameter is a lambda with a receiver: name -> receiver types.
    let mut kotlin_lambda_recv: HashMap<&str, Vec<&str>> = HashMap::new();
    // The same per declaring file, for the functions a call resolved to.
    let mut kotlin_lambda_recv_by_file: HashMap<(i64, &str), Vec<&str>> = HashMap::new();
    // Kotlin functions that take a lambda last, by name.
    let mut kotlin_lambda_fns: HashMap<&str, Vec<calls::KotlinLambdaFn>> = HashMap::new();
    // Ruby `alias new old` names (pseudo-fields `@alias:<new>`), checked before a lookup.
    let mut ruby_alias_names: HashSet<&str> = HashSet::new();
    let mut ruby_own_new: HashSet<i64> = HashSet::new();
    let mut cpp_names = CppNames::default();
    // Swift `typealias`: the file, the full name and what it stands for, by the last name.
    let mut swift_aliases: HashMap<&str, Vec<(i64, &str, &str)>> = HashMap::new();
    let mut swift_alias_names: HashMap<&str, Vec<&str>> = HashMap::new();
    // The cases of Swift enums, with the last name of the enum.
    let mut swift_cases: HashSet<(&str, &str)> = HashSet::new();
    let mut go_outside_tests: HashSet<i64> = HashSet::new();
    // What a function gives by its `return` statements: file, class, function, type or path.
    let mut returned: Vec<(i64, &str, &str, &str)> = Vec::new();
    let language_of = |fid: &i64| file_by_id.get(fid).map_or(Language::Unknown, |f| f.language);
    let classes_of = |fid: &i64| known_class_names.of(language_of(fid));
    let is_swift = |fid: &i64| file_by_id.get(fid).is_some_and(|f| f.language == Language::Swift);
    let is_rust = |fid: &i64| language_of(fid) == Language::Rust;
    let rust_traits: HashSet<&str> = symbols.iter().filter(|s| s.kind == SymbolKind::Trait && is_rust(&s.file_id)).map(|s| s.name()).collect();
    let mut raw_field_types = raw_field_types;
    let is_rust_class = |name: &str| known_class_names.of(Language::Rust).contains(name);
    for (_, _, _, ty) in raw_field_types.iter_mut().filter(|row| is_rust(&row.0) && row.3.contains(crate::rust_types::BOUND)) {
        *ty = crate::rust_types::open_bounds(ty, |name| rust_traits.contains(name));
    }
    let ts_function_members = follow_ts_members(&mut raw_field_types, |fid| language_of(fid).is_js());
    for (fid, owner, _, ty) in raw_field_types.iter().filter(|f| f.2 == "=" && is_swift(&f.0)) {
        swift_aliases.entry(short_type_name(owner)).or_default().push((*fid, owner, ty));
        let names = swift_alias_names.entry(short_type_name(ty)).or_default();
        if !names.contains(&short_type_name(owner)) {
            names.push(short_type_name(owner));
        }
    }
    // Kotlin `typealias Call = ApplicationCall`, unless the name has another meaning too.
    let is_kotlin = |fid: &i64| file_by_id.get(fid).is_some_and(|f| f.language == Language::Kotlin);
    let mut kotlin_aliases: HashMap<&str, &str> = HashMap::new();
    // `typealias Handler = suspend Context.() -> Unit`
    let mut kotlin_fn_types: HashMap<&str, &str> = HashMap::new();
    for (_, alias, _, ty) in raw_field_types.iter().filter(|f| f.2 == "=" && is_kotlin(&f.0) && !known_class_names.of(Language::Kotlin).contains(f.1.as_str())) {
        if let Some(ty) = ty.strip_prefix(crate::parser::KOTLIN_FUNCTION_TYPE) {
            let known = kotlin_fn_types.entry(alias).or_insert(ty);
            if *known != ty {
                *known = "";
            }
            continue;
        }
        let known = kotlin_aliases.entry(alias).or_insert(ty);
        if *known != ty {
            *known = alias;
        }
    }
    let mut syms_by_type_method = syms_by_type_method;
    if !kotlin_aliases.is_empty() {
        // `fun Call.reply()` is a member of `ApplicationCall`.
        drop(syms_by_type_method);
        syms_by_type_method = SymsByTypeMethod::build(symbols.iter().filter(is_member), kotlin_aliases.clone());
    }
    let kotlin_type = |fid: &i64, ty: &'_ str| kotlin_aliases.get(ty).copied().filter(|_| is_kotlin(fid));
    // `extension Store: Client.Delegate` with `typealias Delegate = ClientDelegate` in `Client`.
    let mut raw_supertypes = raw_supertypes;
    // Rust: `impl Serialize for Unit` with the trait of a library says nothing about the repo.
    raw_supertypes.retain(|(fid, _, base)| !is_rust(fid) || rust_traits.contains(base.as_str()));
    for (_, _, base) in raw_supertypes.iter_mut().filter(|row| !kotlin_aliases.is_empty() && is_kotlin(&row.0)) {
        if let Some(ty) = kotlin_aliases.get(base.as_str()) {
            *base = ty.to_string();
        }
    }
    for (_, class, base) in raw_supertypes.iter_mut().filter(|row| !swift_aliases.is_empty() && is_swift(&row.0)) {
        for _ in 0..3 {
            let outer = base.rsplit_once_cc().map(|(outer, _)| short_type_name(outer));
            let fits = |name: &str| match (outer, name.rsplit_once_cc()) {
                (Some(outer), Some((owner, _))) => short_type_name(owner) == outer,
                (None, Some((owner, _))) => class.strip_prefix(owner).is_some_and(|rest| rest.starts_with("::")),
                (_, None) => true,
            };
            let types = swift_aliases.get(short_type_name(base)).into_iter().flatten();
            let types: Vec<_> = types.filter(|(_, name, _)| fits(name)).collect();
            let nearest = types.iter().map(|(_, name, _)| name.len()).max();
            let mut types = types.iter().filter(|(_, name, _)| outer.is_some() || Some(name.len()) == nearest).map(|(_, _, ty)| *ty);
            let Some(ty) = types.next().filter(|ty| types.all(|other| other == *ty)) else { break };
            *base = ty.to_string();
        }
    }
    let mut ts_given: Vec<(i64, &str, &str, &str)> = Vec::new();
    // `Signing::Checks` and `Checks` are one type.
    let mut kotlin_values: HashMap<(&str, &str), Vec<(i64, &str)>> = HashMap::new();
    let same_type = |a: &str, b: &str| a == b || (a.contains("::") != b.contains("::") && short_type_name(a) == short_type_name(b));
    let is_go = |fid: &i64| file_by_id.get(fid).is_some_and(|f| f.language == Language::Go);
    for (fid, owner, fname, fty) in &raw_field_types {
        // `GoPackages` has the others.
        if is_go(fid) {
            if owner == crate::parser::GO_OUTSIDE_TEST {
                go_outside_tests.insert(*fid);
            }
            continue;
        }
        let fty = if fty.contains("::") && is_swift(fid) { calls::swift_plain(fty, known_class_names.of(Language::Swift), &swift_aliases) } else { fty };
        let fty = kotlin_type(fid, fty).unwrap_or(fty);
        let fty = if is_rust(fid) { crate::rust_types::open_result(fty, is_rust_class) } else { fty };
        if fname == "=" {
            if file_by_id.get(fid).is_some_and(|f| f.language.is_c()) {
                cpp_names.add(*fid, owner, fty);
            }
            continue;
        }
        if fname == crate::parser::CPP_DEFAULTS {
            continue;
        }
        if let Some(function) = fname.strip_prefix(crate::parser::RETURNED) {
            returned.push((*fid, owner.as_str(), function, fty));
            continue;
        }
        if let Some(member) = fname.strip_prefix(crate::parser::TS_MEMBER_OF) {
            ts_given.push((*fid, owner.as_str(), member, fty));
            continue;
        }
        if fname == crate::parser::RUBY_OWN_NEW {
            let made = syms_by_file_name.get(&(*fid, "new")).into_iter().flatten();
            ruby_own_new.extend(made.filter(|s| fty.parse() == Ok(s.start_line)).map(|s| s.id));
            continue;
        }
        if let Some(new) = fname.strip_prefix("@alias:") {
            ruby_alias_names.insert(new);
        }
        if let Some(name) = fname.strip_prefix(crate::parser::KOTLIN_VALUE) {
            kotlin_values.entry((owner.as_str(), name)).or_default().push((*fid, fty));
            continue;
        }
        if let Some(on) = owner.strip_prefix(crate::parser::KOTLIN_LAMBDA) {
            let ty = short_type_name(on.trim_start_matches('+'));
            let takes = fty.strip_prefix('=').map_or(Some(fty), |alias| kotlin_fn_types.get(alias).copied());
            let Some((runs_on, gets)) = takes.and_then(|takes| takes.split_once('|')) else { continue };
            kotlin_lambda_fns.entry(fname.as_str()).or_default().push(calls::KotlinLambdaFn {
                file: *fid,
                on: kotlin_type(fid, ty).unwrap_or(ty),
                is_member: !on.is_empty() && !on.starts_with(['+', '*']),
                runs_on: kotlin_type(fid, runs_on).unwrap_or(runs_on),
                gets,
            });
            continue;
        }
        if owner == "@klr:" {
            let v = kotlin_lambda_recv.entry(fname.as_str()).or_default();
            if !v.contains(&fty) {
                v.push(fty);
            }
            let v = kotlin_lambda_recv_by_file.entry((*fid, fname.as_str())).or_default();
            if !v.contains(&fty) {
                v.push(fty);
            }
            continue;
        }
        if let Some(target_ty) = owner.strip_prefix("@ext:") {
            let type_args = crate::parser::type_arg_count(target_ty);
            let target_ty = target_ty.split('<').next().unwrap_or(target_ty);
            csharp_ext_methods.entry((target_ty, fname.as_str())).or_default().push((*fid, fty, type_args));
            csharp_ext_by_name.entry(fname.as_str()).or_default().push((*fid, fty, target_ty, type_args));
            continue;
        }
        if let Some(class) = owner.strip_prefix(crate::parser::CSHARP_BASE) {
            let counts = fty.split_once('>').and_then(|(own, base)| Some((own.parse().ok()?, base.parse().ok()?)));
            csharp_generic_bases.entry((*fid, class, fname.as_str())).or_default().extend(counts);
            continue;
        }
        let key = (owner.as_str(), fname.as_str());
        // An enum entry is known only through its enum: elsewhere `Default.run()` is more likely
        // an object of that name.
        if fty == "@entry" && is_swift(fid) {
            swift_cases.insert(key);
            continue;
        }
        if fty == "@entry" {
            field_type_by_owner.entry(key).or_insert(owner.as_str());
            continue;
        }
        // C#: `Policy` and `Policy<T>` both have a field `inner`, of the types `Policy` and `Policy<T>`.
        // `Policy<` is one of the two.
        let either = field_type_by_owner.get(&key).filter(|prev| **prev != fty && file_by_id.get(fid).is_some_and(|f| f.language == Language::CSharp));
        let either = either.and_then(|prev| calls::csharp_either(prev, fty));
        if let Some(either) = either {
            field_type_by_owner.insert(key, either);
            field_types_by_name.entry(fname.as_str()).or_default().push((*fid, fty));
            continue;
        }
        let should_insert = match field_type_by_owner.get(&key) {
            Some(prev) => {
                if *prev != fty && !(is_swift(fid) && same_type(prev, fty)) {
                    field_owner_conflicts.insert(key);
                }
                let class_names = classes_of(fid);
                let is_class = |ty: &str| class_names.contains(ty.split('<').next().unwrap_or(ty));
                let prev_is_cls = is_class(prev);
                let new_is_cls = is_class(fty);
                !prev_is_cls || new_is_cls
            }
            None => true,
        };
        if should_insert {
            field_type_by_owner.insert(key, fty);
        }
        field_types_by_name
            .entry(fname.as_str())
            .or_default()
            .push((*fid, fty));
    }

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
    let mut php_functions = PhpFunctions::new();
    for (fid, module, name, alias, _) in raw_imports.iter() {
        if let (Some(path), Some(name)) = (module.strip_prefix("function "), name) {
            let (namespace, name) = path.trim_start().rsplit_once('/').unwrap_or(("", name));
            php_functions.entry(fid).or_default().push((alias.unwrap_or(name).into(), namespace.into(), name.into()));
            continue;
        }
        if let Some(package) = module.strip_prefix("__kt_package__:") {
            declared.entry(fid).or_insert_with(|| package.into());
            continue;
        }
        if let Some(namespace) = module.strip_prefix("__cs_namespace__:") {
            declared.entry(fid).or_insert_with(|| namespace.into());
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
        Vec<usize>,
    )> = barrel_input
        .par_chunks(1024)
        .map(|chunk| {
            let mut stars = Vec::new();
            let mut named = Vec::new();
            let mut rust_reexp = Vec::new();
            let mut rust_open = Vec::new();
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
                    if raw_module == "self" {
                        rust_reexp.push(((file_id, alias.unwrap_or_default().to_string()), file_id));
                    } else if let Some(mod_fid) = resolve_mod_cached(&mod_resolve_cache, src_file, raw_module) {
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
                    // Rust: `use my_crate::util::prelude;` at the root of a binary: its modules can
                    // write `use crate::prelude::*`.
                    let is_root = ["main.rs", "lib.rs", "mod.rs"].iter().any(|name| {
                        src_file.path.strip_suffix(name).is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
                    });
                    if src_file.language == Language::Rust && is_root && iname.starts_with(|c: char| c.is_ascii_lowercase()) {
                        let path = format!("{}::{iname}", raw_module.trim_end_lit("::"));
                        let module = rust_module_file(src_file, &path, &path_to_id, &file_by_id, rust_crates, None);
                        if let Some((mod_fid, _)) = module.filter(|&(fid, left)| left == 0 && fid != file_id) {
                            rust_reexp.push(((file_id, alias.unwrap_or(iname).to_string()), mod_fid));
                        }
                    }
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
                    if src_file.language == Language::Rust {
                        rust_open.push(ridx);
                    }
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
            (stars, named, rust_reexp, rust_open)
        })
        .collect();
    drop(barrel_input);

    let mut fresh_stars: Vec<(i64, i64)> = Vec::new();
    let mut fresh_named: Vec<((i64, String), (i64, String))> = Vec::new();
    let mut fresh_rust: Vec<((i64, String), i64)> = Vec::new();
    let mut rust_open: Vec<usize> = Vec::new();
    for (mut stars, mut named, mut rust_reexp, mut open) in barrel_chunks {
        fresh_stars.append(&mut stars);
        fresh_named.append(&mut named);
        fresh_rust.append(&mut rust_reexp);
        rust_open.append(&mut open);
    }

    let mut barrel_star: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut barrel_named: HashMap<i64, HashMap<String, (i64, String)>> = HashMap::new();
    let mut rust_mod_reexports: RustModReexports = HashMap::new();
    let (p_stars, p_named, p_rust) = if use_persisted_barrels { reader.load_barrel_exports()? } else { Default::default() };
    for ((fid, exp_as), dst_fid) in p_rust {
        if !scoped_set.as_ref().unwrap().contains(&fid) {
            rust_mod_reexports.entry(fid).or_default().insert(exp_as, dst_fid);
        }
    }
    for ((fid, exp_as), v) in &fresh_rust {
        rust_mod_reexports.entry(*fid).or_default().insert(exp_as.clone(), *v);
    }
    // Rust: `pub use my_crate::prelude::*` where `prelude` is no file but `mod prelude { .. }` in one.
    for ridx in rust_open {
        let (fid, raw_module, name, alias, _) = raw_imports.get(ridx);
        let (Some(name), Some(src_file)) = (name, file_by_id.get(&fid)) else { continue };
        let path = raw_module.trim_start_lit("::").trim_end_lit("::");
        let module = rust_module_file(src_file, path, &path_to_id, &file_by_id, rust_crates, Some(&rust_mod_reexports));
        let Some((dst_fid, _)) = module.filter(|&(dst, left)| left == 0 && dst != fid) else { continue };
        if name == "__reexport__*" {
            fresh_stars.push((fid, dst_fid));
        } else if let Some(orig) = name.strip_prefix("__reexport__:") {
            fresh_named.push(((fid, alias.unwrap_or(orig).to_string()), (dst_fid, orig.to_string())));
        }
    }
    if use_persisted_barrels {
        let sset = scoped_set.as_ref().unwrap();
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

    // Every Go file implicitly sees all sibling files of its package, and a `_test.go` file the other ones of these there.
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
                let is_test = is_go_test(&f.path);
                if let Some(tests) = go_test_files_by_dir.get(dir).filter(|_| is_test) {
                    let is_outside = go_outside_tests.contains(&f.id);
                    let others = tests.iter().copied().filter(|id| *id != f.id && go_outside_tests.contains(id) == is_outside);
                    imported_files.entry(f.id).or_default().extend(others);
                }
                if let Some(siblings) = go_pkg_files_by_dir.get(dir) {
                    for &sib_id in siblings {
                        if sib_id != f.id {
                            imported_files.entry(f.id).or_default().insert(sib_id);
                            if is_test && emit_here {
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
                .is_some_and(|f| f.language.is_c()),
        };
        if needed {
            imports_by_file.entry(fid).or_default().push(idx);
        }
    }
    let mut imports_work: Vec<(i64, Vec<usize>)> = imports_by_file.into_iter().collect();
    imports_work.sort_unstable_by_key(|(fid, _)| *fid);
    let imports_work_len = imports_work.len() as u128;

    // Python: only what an import can start with, which is not a module inside a package.
    let packages: HashSet<&str> = files.iter().filter_map(|f| f.path.strip_suffix("/__init__.py")).collect();
    let mut folder_names: HashSet<&str> = HashSet::new();
    for f in &files {
        match f.language {
            Language::TypeScript | Language::Tsx | Language::JavaScript => folder_names.extend(parent_dir(&f.path).split('/')),
            Language::Python => {
                let mut path = f.path.strip_suffix(".py").unwrap_or(&f.path);
                if is_program(path) && path == f.path {
                    path = parent_dir(path);
                }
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
        if lang.is_js() {
            let words = if module.starts_with('@') { 2 } else { 1 };
            let end = module.match_indices('/').nth(words - 1).map_or(module.len(), |(at, _)| at);
            if tsconfig.packages.contains(&module[..end]) {
                return true;
            }
        }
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
            // `use a::One as S;` in one function and `use a::Two as S;` in another, with the lines.
            let mut f_other_binds: Vec<(usize, String, (i64, Option<String>))> = Vec::new();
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
                        .unwrap_or_else(|| go_package_name(raw_module))
                        .to_string();
                    let is_dot_import = alias.as_deref() == Some(".");
                    if let Some((_, pkg_fids)) = go_package_dir(
                        raw_module,
                        go_module_path.as_deref(),
                        &go_pkg_files_by_dir,
                    ) {
                        let mut valid_fids = Vec::new();
                        for &dst_fid in pkg_fids {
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
                        if is_dot_import {
                            f_go_pkg_binds.entry(".".to_string()).or_default().extend(valid_fids);
                        } else if !pkg_key.is_empty() && !valid_fids.is_empty() {
                            f_go_pkg_binds.insert(pkg_key, valid_fids);
                        }
                    } else if !is_dot_import && !pkg_key.is_empty() && alias.as_deref() != Some("_") {
                        if !is_std_package(raw_module, &pkg_key) {
                            f_go_ext.insert(format!("{pkg_key}{}", NOT_STD));
                        }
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
                                    let own = rust_module_file(src_file, &joined, &path_to_id, &file_by_id, rust_crates, Some(&rust_mod_reexports));
                                    own.filter(|&(_, left)| left == 0).map(|(fid, _)| fid)
                                })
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

                // Rust: what the own repo has at that path, also through a `use` at the root of the crate.
                let own_rust = if src_file.language == Language::Rust && !is_rust_mod_decl && submod_fid.is_none() {
                    let path = raw_module.trim_start_lit("::").trim_end_lit("::");
                    rust_module_file(src_file, path, &path_to_id, &file_by_id, rust_crates, Some(&rust_mod_reexports))
                        .filter(|&(_, left)| left == 0)
                        .map(|(fid, _)| fid)
                } else {
                    None
                };
                if src_file.language == Language::Rust && imported_name.as_deref() == Some("*") {
                    // `use crate::generated::*`: names that the repo has somewhere, but not in a file.
                    let first = raw_module.trim_start_lit("::").split("::").next().unwrap_or("");
                    let is_own = matches!(first, "crate" | "self" | "super") || rust_crates.contains_key(first);
                    let is_type = raw_module.trim_end_lit("::").rsplit_cc().next().is_some_and(|t| t.starts_with(|c: char| c.is_ascii_uppercase()));
                    if is_own && !is_type && own_rust.is_none() {
                        f_unsure.insert("*".to_string());
                    }
                }
                let Some(dst_file_id) = submod_fid.or(own_rust).or_else(|| {
                    resolve_mod_cached(mod_resolve_cache, src_file, raw_module)
                }) else {
                    if src_file.language == Language::Rust && !is_reexport {
                        let first_seg = raw_module
                            .trim_start_lit("::")
                            .split("::")
                            .next()
                            .unwrap_or("");
                        // A `mod util;` whose file is not here is no other crate either.
                        let is_local_root = matches!(first_seg, "crate" | "self" | "super")
                            || is_rust_mod_decl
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
                    } else if src_file.language.is_js() && !is_reexport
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
                    if let (Language::Rust, Some(name), Some(alias)) = (src_file.language, imported_name, alias) {
                        // `use super::run as run_all;` in a module inside the file.
                        if !is_reexport && !is_rust_mod_decl && syms_by_file_name.contains_key(&(dst_file_id, name)) {
                            f_imp_binds.insert(alias.to_string(), (dst_file_id, Some(name.to_string())));
                        }
                    }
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
                            && src_file.language.is_js()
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
                        && src_file.language.is_js()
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
                        && src_file.language.is_js()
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
                        Some((fid, orig))
                            if matches!(src_file.language, Language::Rust | Language::Python)
                                && (*fid != resolved_dst_fid || *orig != bound_orig_name) =>
                        {
                            f_other_binds.push((line, k, (resolved_dst_fid, bound_orig_name)));
                        }
                        _ => {
                            f_imp_binds.insert(k, (resolved_dst_fid, bound_orig_name));
                        }
                    }
                }
            }

            // An import in a function is one of that function.
            let mut f_inside: std::collections::BTreeMap<(usize, usize), HashMap<String, (i64, Option<String>)>> = Default::default();
            if !f_other_binds.is_empty() {
                let function_at = |line: usize| {
                    let around = syms_by_file.get(file_id).into_iter().flatten().filter(|s| {
                        matches!(s.kind, SymbolKind::Function | SymbolKind::Method) && s.spans(line)
                    });
                    around.map(|s| (s.start_line as usize, s.end_line as usize)).min_by_key(|(from, to)| to - from)
                };
                let mut names: Vec<String> = f_other_binds.iter().map(|(_, k, _)| k.clone()).collect();
                names.sort_unstable();
                names.dedup();
                for k in names {
                    let mut all: Vec<(usize, (i64, Option<String>))> =
                        f_other_binds.iter().filter(|(_, name, _)| *name == k).map(|(line, _, bind)| (*line, bind.clone())).collect();
                    // The other lines that import the name bring the first one.
                    let lines = idxs.iter().map(|&idx| raw_imports.get(idx)).filter(|(_, _, name, alias, _)| alias.or(*name) == Some(k.as_str()));
                    let lines = lines.map(|(.., line)| line).filter(|line| !all.iter().any(|(other, _)| other == line));
                    let first: Vec<_> = f_imp_binds.get(&k).into_iter().flat_map(|bind| lines.clone().map(|line| (line, bind.clone()))).collect();
                    all.extend(first);
                    all.sort_by_key(|(line, _)| *line);
                    let mut of_file = None;
                    for (line, bind) in &all {
                        match function_at(*line) {
                            Some(function) => {
                                f_inside.entry(function).or_default().insert(k.clone(), bind.clone());
                            }
                            None => of_file = Some(bind.clone()),
                        }
                    }
                    if let Some(bind) = of_file.or_else(|| all.pop().map(|(_, bind)| bind)) {
                        f_imp_binds.insert(k, bind);
                    }
                }
            }
            let f_inside = f_inside.into_iter().map(|(function, binds)| {
                let all = f_imp_binds.iter().filter(|(k, _)| !binds.contains_key(*k)).map(|(k, bind)| (k.clone(), bind.clone()));
                (function, ImportBinds::from_map(all.chain(binds.clone()).collect::<HashMap<_, _>>(), Vec::new()))
            });
            let f_inside: Vec<_> = f_inside.collect();

            Some(FileLayer1Out {
                fid: *file_id,
                edges: dedup_resolved_edges(f_edges),
                imp_files: f_imp_files,
                star_files: f_star_files,
                imp_binds: ImportBinds::from_map(f_imp_binds, f_more_binds).with_functions(f_inside),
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
    if let Some(targets) = &scoped_set {
        // Go: the type of a value can lead from one package to the next.
        if targets.iter().any(is_go) {
            missing.extend(files.iter().filter(|f| f.language == Language::Go && !targets.contains(&f.id)).map(|f| f.id));
        }
        // TypeScript: an import can give an object its type.
        missing.extend(ts_given.iter().map(|given| given.0).filter(|fid| !targets.contains(fid)));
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
    // A sync also needs to know which bases of the unchanged files are a library's, and which class
    // an extension in them means.
    let base_imports = match scoped_set {
        Some(_) => RawImports::from_rows(reader.raw_imports_of_bases()?),
        None => RawImports::default(),
    };
    {
        let mut packages: HashSet<&str> = HashSet::new();
        for (_, module, _, _, _) in raw_imports.iter() {
            let package = module.strip_prefix("__kt_package__:").or_else(|| module.strip_prefix("__php_ns__:"));
            packages.extend(package);
        }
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
        let whole_path = pkg_path;
        let mut pkg_path = pkg_path;
        while !package_ids.contains_key(pkg_path) {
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
        // `import a.Route.Tag` and `import a.Route.*`: classes in `Route`.
        let class = whole_path[pkg_path.len()..].trim_start_matches('.');
        if !class.is_empty() {
            let nested = format!("{}::{name}", class.replace('.', "::"));
            kotlin_named_imports.entry((fid, pkg)).or_default().push(nested.into());
        }
        if name == "*" && class.is_empty() {
            let v = kotlin_star_pkgs.entry(fid).or_default();
            if !v.contains(&pkg) {
                v.push(pkg);
            }
        } else if name != "*" {
            kotlin_named_imports.entry((fid, pkg)).or_default().push(name.into());
        }
    }
    let mut packages: HashMap<usize, Vec<i64>> = HashMap::new();
    let mut swift_targets = HashMap::new();
    let mut targets: HashMap<_, Vec<i64>> = HashMap::new();
    let mut kotlin_platforms_of_file = HashMap::new();
    let mut kotlin_module_of_file: HashMap<i64, u32> = HashMap::new();
    if files.iter().any(|f| f.language == Language::Kotlin) {
        let jvm = files.iter().filter(|f| f.language.is_jvm());
        kotlin_platforms_of_file.extend(jvm.clone().filter_map(|f| Some((f.id, kotlin_platforms(&f.path)?))));
        let mut numbers: HashMap<&str, u32> = HashMap::new();
        kotlin_module_of_file.extend(jvm.map(|f| {
            let next = numbers.len() as u32;
            (f.id, *numbers.entry(kotlin_module(&f.path)).or_insert(next))
        }));
    }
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
                    let sig = headers.get(&id).unwrap_or(&sig);
                    Some((id, crate::java_overload::param_types(sig)?))
                })
                .collect()
        }
    };
    // Kotlin: the parameters of the functions that share a name.
    let mut kotlin_params: HashMap<i64, crate::kotlin_overload::KotlinParams> = HashMap::default();
    if !kotlin_package.is_empty() {
        let is_kotlin = |s: &ResolverSymbol| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin);
        let takes_any = |s: &&ResolverSymbol| matches!(s.kind, SymbolKind::Function | SymbolKind::Method) && s.arity_max > 0;
        let mut named: Vec<(&str, i64)> = symbols.iter().filter(takes_any).filter(|s| is_kotlin(s)).map(|s| (s.name(), s.id)).collect();
        named.sort_unstable();
        let mut aliases = crate::kotlin_overload::KotlinAliases::default();
        let named_types: Vec<i64> = symbols.iter().filter(|s| s.kind == SymbolKind::TypeAlias && is_kotlin(s)).map(|s| s.id).collect();
        for (_, signature) in reader.signatures_for_ids(&named_types)? {
            aliases.add(&signature);
        }
        let ids: Vec<i64> = named.chunk_by(|a, b| a.0 == b.0).filter(|same| same.len() > 1).flatten().map(|(_, id)| *id).collect();
        for some in ids.chunks(4000) {
            let signatures = reader.signatures_for_ids(some)?.into_iter();
            kotlin_params.extend(signatures.filter_map(|(id, sig)| Some((id, crate::kotlin_overload::KotlinParams::of(&sig, &aliases)?))));
        }
    }
    let cpp_operator_params: HashMap<i64, Vec<String>> = {
        let free = symbols.iter().filter(|s| s.name().starts_with("operator") && s.kind == SymbolKind::Function);
        let ids: Vec<i64> = free.filter(|s| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Cpp)).map(|s| s.id).collect();
        let words = |sig: String| {
            let params = sig.split_once("operator").and_then(|(_, rest)| rest.trim_start_matches("()").split_once('(')).map_or("", |(_, params)| params);
            params.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(str::to_string).collect()
        };
        reader.signatures_for_ids(&ids)?.into_iter().map(|(id, sig)| (id, words(sig))).collect()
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
    // Swift variables outside all types, with their types.
    let mut swift_globals: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    if !swift_targets.is_empty() {
        for s in &symbols {
            if s.qualified_name() == s.name() && swift_targets.contains_key(&s.file_id) {
                let ty = module_bindings.get(&s.file_id).and_then(|names| names.get(s.name()));
                if let Some(ty) = ty.filter(|ty| !ty.starts_with('@')) {
                    swift_globals.entry(s.name()).or_default().push((s.file_id, ty));
                }
            }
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
    let is_scoped = |fid: &i64| scoped_set.as_ref().is_none_or(|set| set.contains(fid));
    // Swift: the unchanged files that give a class of another file its bases.
    let is_extension = |(fid, class, _): &&(i64, String, String)| {
        !is_scoped(fid) && swift_targets.contains_key(fid) && sym_by_file_qname.get(&(*fid, class.as_str())).is_none()
    };
    let extension_files: HashSet<i64> = raw_supertypes.iter().filter(is_extension).map(|row| row.0).collect();
    // Bound eager sibling expansion. Direct scope checks below also cover large targets.
    for group in packages.values().chain(targets.values()) {
        if (2..=256).contains(&group.len()) {
            for &fid in group {
                if is_scoped(&fid) || extension_files.contains(&fid) {
                    imported_files
                        .entry(fid)
                        .or_default()
                        .extend(group.iter().copied().filter(|&id| id != fid));
                }
            }
        }
    }
    // Swift: the module of the repo that a name means in a file that imports it.
    let mut swift_modules: HashMap<(i64, &str), (&str, bool, &str)> = HashMap::new();
    if !targets.is_empty() {
        // The packages that have a module of the name, in Swift or in C.
        let mut packages: HashMap<&str, Vec<&str>> = HashMap::new();
        for &(root, test, name) in targets.keys() {
            if !test {
                packages.entry(name).or_default().push(root);
            }
        }
        for f in files.iter().filter(|f| f.language.is_c()) {
            let (root, test, name) = swift_target(&f.path);
            if let Some(roots) = (!test && !name.is_empty()).then(|| packages.entry(name).or_default()) {
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
        let of_extensions = base_imports.iter().filter(|row| extension_files.contains(&row.0));
        for (fid, module, _, _, _) in raw_imports.iter().chain(of_extensions) {
            let Some(&(own, _, _)) = swift_targets.get(&fid) else {
                continue;
            };
            // Of several packages, the one that is nearest (`warnings/upstream` for `warnings/app`).
            let near = |root: &str| own.split('/').zip(root.split('/')).take_while(|(a, b)| a == b).count();
            let Some((&module, roots)) = packages.get_key_value(module) else { continue };
            let best = roots.iter().map(|root| near(root)).max().unwrap_or(0);
            let mut nearest = roots.iter().filter(|root| near(root) == best);
            let root = match (nearest.next(), nearest.next()) {
                _ if roots.contains(&own) => own,
                (Some(root), None) => root,
                _ => continue,
            };
            let key = (root, false, module);
            swift_modules.insert((fid, module), key);
            if let Some(ids) = targets.get(&key) {
                imported_files
                    .entry(fid)
                    .or_default()
                    .extend(ids.iter().copied().filter(|&id| id != fid));
            }
        }
    }
    let path_rank: crate::graph::IdMap<u32> = {
        let mut by_path: Vec<(&str, i64)> = files.iter().map(|f| (f.path.as_str(), f.id)).collect();
        by_path.sort_unstable();
        by_path.iter().zip(0..).map(|(&(_, id), rank)| (id, rank)).collect()
    };
    // C/C++: the headers each file includes, in path order. What it sees through them is worked out
    // where it is needed (`visible_headers`): kept for every file it would be most of the memory in
    // a large C repo.
    let includes: HashMap<i64, Vec<i64>> = files
        .iter()
        .filter(|f| f.language.is_c())
        .filter_map(|f| {
            let mut ids: Vec<i64> = imported_files.get(&f.id)?.iter().copied().collect();
            ids.sort_unstable_by_key(|id| path_rank.get(id).copied());
            Some((f.id, ids))
        })
        .collect();
    let header_of_source = headers_of_sources(&files, &includes);
    let go_programs = {
        let mains: HashSet<i64> = raw_field_types.iter().filter(|row| row.1 == crate::parser::GO_MAIN).map(|row| row.0).collect();
        let go_files = files.iter().filter(|f| f.language == Language::Go).map(|f| {
            let part = if is_go_test(&f.path) { Part::Test } else if mains.contains(&f.id) { Part::Main } else { Part::Library };
            (f.id, parent_dir(&f.path), part)
        });
        let is_go = |file: &i64| file_by_id.get(file).is_some_and(|f| f.language == Language::Go);
        let imports = raw_imports.iter().filter(|(file, ..)| is_go(file));
        let folders = imports.filter_map(|(file, module, ..)| Some((file, *go_package_dir(module, go_module_path.as_deref(), &go_pkg_files_by_dir)?.0)));
        GoPrograms::new(go_files, folders)
    };
    // Free Layer 1 raw import buffers before Layer 2!
    drop(imports_work);
    drop(mod_resolve_cache);
    drop(py_sub_resolve_cache);
    let package_ids: HashMap<Box<str>, usize> = package_ids.into_iter().map(|(name, id)| (name.into(), id)).collect();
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

    let is_class_like = |s: &ResolverSymbol| is_class_like(&file_by_id, s);
    let library_types = LibraryTypes {
        library_names: &library_names,
        syms_by_name: &syms_by_name,
        file_by_id: &file_by_id,
        kotlin_package: &kotlin_package,
    };
    let kotlin =
        KotlinScope { package: &kotlin_package, ids: &package_ids, star_packages: &kotlin_star_pkgs, named: &kotlin_named_imports, platforms: &kotlin_platforms_of_file, modules: &kotlin_module_of_file };
    // A library's base (`java.io.Reader`) must not lead to the repo class of that name.
    let library_base = |fid: i64, base: &str| {
        file_by_id.get(&fid).is_some_and(|f| {
            library_types.contains(f, base) || f.language == Language::Ruby && base.contains("::") && !has_ruby_path(base, &syms_by_name)
        })
    };
    let mut methods_by_class_id = ClassMembers::new(&symbols, &syms_by_file_name, &file_by_id, &declared, &py_locals);
    // C++: members defined outside their class (`uint256 CBlockHeader::GetHash() const` in
    // `block.cpp`), with the name of the class.
    let mut outside: Vec<(&ResolverSymbol, &str)> = Vec::new();
    for s in &symbols {
        // An extension is no member of its type, also not next to it in one file.
        if s.is_type_checking() || s.is_nested_local() || s.kind.is_non_callable_member() || s.is_kt_ext() {
            continue;
        }
        if let Some((owner_qname, _)) = s
            .qualified_name()
            .rsplit_once_cc()
            .or_else(|| s.qualified_name().rsplit_once('.'))
        {
            let twin = methods_by_class_id.twin_at(s.file_id, owner_qname, s.start_line as usize);
            let class = twin.or_else(|| sym_by_file_qname.get(&(s.file_id, owner_qname)).copied());
            if let Some(cls) = class.filter(|cls| is_class_like(cls)) {
                methods_by_class_id.add(cls.id, s);
            } else if s.kind == SymbolKind::Method && includes.contains_key(&s.file_id) {
                outside.push((s, owner_qname));
            } else if s.kind == SymbolKind::Method {
                // Go: the struct is in another file of the package.
                let folder = |s: &ResolverSymbol| file_by_id.get(&s.file_id).filter(|f| f.language == Language::Go).map(|f| parent_dir(&f.path));
                let Some(here) = folder(s) else { continue };
                let mut classes = syms_by_name.get(owner_qname).into_iter().flatten().filter(|c| is_class_like(c) && folder(c) == Some(here));
                if let (Some(class), None) = (classes.next(), classes.next()) {
                    methods_by_class_id.add(class.id, s);
                }
            }
        }
    }
    let mut ts_path_members: HashMap<(&str, &str), Option<&ResolverSymbol>> = HashMap::new();
    for TsMember { file, of, name, class, function } in &ts_function_members {
        let functions = syms_by_type_method.get(&(class.as_str(), function.as_str())).into_iter().flatten().filter(|s| language_of(&s.file_id).is_js());
        let function = ts_path_members.entry((of, name)).or_default();
        let of = sym_by_file_qname.get(&(*file, of)).filter(|of| matches!(of.kind, SymbolKind::Interface | SymbolKind::TypeAlias));
        if let (Some(of), [only]) = (of, functions.collect::<Vec<_>>().as_slice()) {
            methods_by_class_id.add_as(of.id, name, only);
            *function = Some(only);
        }
    }
    let mut cpp_class_of: HashMap<i64, Option<i64>> = HashMap::new();
    if !outside.is_empty() {
        let mut headers: Option<(i64, HashSet<i64>)> = None;
        for (s, owner) in outside {
            let short = owner.rsplit_cc().next().unwrap_or(owner);
            // `CWallet::Load` after `using namespace wallet;` is a member of `wallet::CWallet`.
            let mut classes: Vec<&ResolverSymbol> = syms_by_name
                .get(short)
                .into_iter()
                .flatten()
                .copied()
                .filter(|c| {
                    is_class_like(c)
                        && c.qualified_name().strip_suffix(owner).is_some_and(|ns| ns.is_empty() || ns.ends_with("::"))
                        && file_by_id.get(&c.file_id).is_some_and(|f| f.language.is_c())
                })
                .collect();
            let none = classes.is_empty();
            if classes.len() > 1 {
                if headers.as_ref().is_none_or(|(of, _)| *of != s.file_id) {
                    headers = visible_headers(s.file_id, &includes).map(|set| (s.file_id, set));
                }
                let seen = headers.as_ref().map(|(_, set)| set);
                classes.retain(|c| c.file_id == s.file_id || seen.is_some_and(|set| set.contains(&c.file_id)));
                // `Sender`, not the class `Pool::Sender`.
                if classes.iter().any(|c| c.qualified_name() == owner) {
                    classes.retain(|c| c.qualified_name() == owner);
                }
            }
            if let [class] = classes.as_slice() {
                methods_by_class_id.add(class.id, s);
                cpp_class_of.insert(s.id, Some(class.id));
            } else if none {
                cpp_class_of.insert(s.id, None);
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
    // Swift: the bases that extensions in other files give a class come last, as rows of the class,
    // with the file of the extension.
    let mut extended_in: Vec<i64> = Vec::new();
    // `extension String: Provider`: the bases that types from outside the repo get here.
    let mut swift_outside_bases: HashMap<String, Vec<String>> = HashMap::new();
    if !swift_targets.is_empty() {
        let is_own = |(fid, class, _): &(i64, String, String)| {
            !swift_targets.contains_key(fid) || sym_by_file_qname.get(&(*fid, class.as_str())).is_some()
        };
        let (own, extensions): (Vec<_>, Vec<_>) = raw_supertypes.into_iter().partition(is_own);
        raw_supertypes = own;
        let types = calls::SwiftTypes {
            syms_by_name: &syms_by_name,
            swift_targets: &swift_targets,
            swift_aliases: &swift_aliases,
            file_by_id: &file_by_id,
        };
        for (fid, class, base) in extensions {
            if let Some((class, _)) = types.find(fid, imported_files.get(&fid), &class, "") {
                raw_supertypes.push((class.file_id, class.qualified_name().to_string(), base));
                extended_in.push(fid);
            } else if !known_class_names.of(Language::Swift).contains(short_type_name(&class)) {
                let bases = swift_outside_bases.entry(short_type_name(&class).to_string()).or_default();
                if !bases.iter().any(|known| known == short_type_name(&base)) {
                    bases.push(short_type_name(&base).to_string());
                }
            }
        }
    }
    let first_extended = raw_supertypes.len() - extended_in.len();
    let base_types = named_types_of_bases(&raw_supertypes, csharp_generic_bases);
    let go = GoPackages::new(&file_by_id, &symbols, &raw_field_types, &fn_returns, &go_outside_tests, go_programs);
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
        let mut headers: Option<(i64, HashSet<i64>)> = None;
        let mut barrel_cache: BarrelCache = BarrelCache::new();
        // Java: the declared supertype names of each class, for member types inherited by
        // nested classes (`java_nested_supertype`).
        let mut java_supers_by_class: HashMap<(i64, &str), Vec<&str>> = HashMap::default();
        for (fid, q, sup) in &raw_supertypes {
            if file_by_id.get(fid).is_some_and(|f| f.language == Language::Java) {
                java_supers_by_class.entry((*fid, q.as_str())).or_default().push(sup.as_str());
            }
        }
        for (at, (file_id, sym_qname, supertype_name)) in raw_supertypes.iter().enumerate() {
            let extended_in = at.checked_sub(first_extended).map(|at| &extended_in[at]);
            if let Some(sset) = scoped_set.as_ref().filter(|_| extended_in.is_none()) {
                if !sset.contains(file_id) {
                    continue;
                }
            }
            let (own_types, types_of_base) = base_types.get(at).copied().unwrap_or((0, 0));
            let twin = methods_by_class_id.twin_with(*file_id, sym_qname, own_types);
            let mut src_sym = twin.or_else(|| sym_by_file_qname.get(&(*file_id, sym_qname.as_str())).copied());
            // `impl Store for Disk` with a `Disk` that the file imports.
            if src_sym.is_none() && is_rust(file_id) {
                let imported = import_bindings.get(file_id).and_then(|binds| binds.get(sym_qname.as_str()));
                let found = imported.and_then(|(fid, name)| {
                    let name = name.as_deref().unwrap_or(sym_qname);
                    resolve_through_barrels(fid, name, &syms_by_file_name, &barrel_star, &barrel_named, &mut barrel_cache)
                });
                src_sym = found.and_then(|(_, id)| sym_by_id.get(&id).copied()).filter(|s| is_class_like(s));
            }
            let src_sym_id = src_sym.map(|s| s.id);
            let src_line = src_sym.map(|s| s.start_line as usize);
            let file_id = extended_in.unwrap_or(file_id);
            let short_sup = supertype_name
                .rsplit_cc()
                .next()
                .unwrap_or(supertype_name)
                .rsplit('.')
                .next()
                .unwrap_or(supertype_name);
            let src_file_opt = file_by_id.get(file_id).copied();
            let mut short_sup = short_sup;
            let src_is_t = src_file_opt.map(|f| f.is_test).unwrap_or(false)
                || src_sym.map(|s| s.is_test).unwrap_or(false);
            if headers.as_ref().is_none_or(|(of, _)| of != file_id) {
                headers = visible_headers(*file_id, &includes).map(|set| (*file_id, set));
            }
            let file_imps = headers.as_ref().map(|(_, set)| set).or_else(|| imported_files.get(file_id));
            // `class CScript : public CScriptBase` after `using CScriptBase = prevector<28, uint8_t>;`
            let is_cpp = src_file_opt.is_some_and(|f| f.language == Language::Cpp);
            for _ in 0..if is_cpp { 4 } else { 0 } {
                let stands_for = cpp_names.seen_from(*file_id, file_imps, short_sup).flatten();
                let stands_for = stands_for.filter(|_| !known_class_names.of(Language::Cpp).contains(short_sup));
                let Some(class) = stands_for.and_then(|ty| ty.split('<').next()?.rsplit_cc().next()) else { break };
                short_sup = class;
            }
            let file_imp_binds = import_bindings.get(file_id);
            // `extends Reader` under `import java.io.Reader`: no class of the repo.
            if library_base(*file_id, supertype_name) {
                continue;
            }

            // `class Row : public a::Base` next to a `b::Base`. A macro may open the outer namespace, so
            // the name of the class may lack it.
            let written = supertype_name.trim_start_lit("::");
            let is_in_other_namespace = |s: &ResolverSymbol| {
                let name = s.qualified_name();
                let is_end_of = |end: &str, name: &str| name.strip_suffix(end).is_some_and(|outer| outer.is_empty() || outer.ends_with("::"));
                is_cpp && short_sup.len() < written.len() && written.ends_with(short_sup) && !is_end_of(written, name) && !is_end_of(name, written)
            };
            let mut scoped_chosen: Vec<&ResolverSymbol> = Vec::new();
            // `class Child < Base` in `Grape::Validators` is `Grape::Validators::Base`, not another `Base`, and
            // `class API < Grape::API` has not the `API` of another file above it.
            if src_file_opt.is_some_and(|f| f.language == Language::Ruby) {
                let around = sym_qname.rsplit_once_cc().map_or("", |(outer, _)| outer);
                scoped_chosen = ruby_constant(around, supertype_name, src_sym_id, &syms_by_name, &file_by_id);
                if scoped_chosen.is_empty() && supertype_name.contains("::") {
                    continue;
                }
            }
            // Go: `io.Closer` is a type of that package, `Closer` one of the own.
            if is_go(file_id) {
                scoped_chosen = match supertype_name.rsplit_once('.') {
                    Some((package, _)) => {
                        let file = go_pkg_import_bindings.get(file_id).and_then(|packages| packages.get(package)?.first());
                        file.into_iter().flat_map(|file| go.types_named(*file, short_sup)).collect()
                    }
                    None => go.types_named(*file_id, short_sup).collect(),
                };
                if scoped_chosen.is_empty() {
                    continue;
                }
            }
            let java_file = src_file_opt.filter(|f| f.language == Language::Java);
            if let (Some(file), Some((outer, inner))) = (java_file, supertype_name.rsplit_once('.')) {
                // `Outer.Inner` of a library has no class here.
                if !known_class_names.of(Language::Java).contains(outer) || library_types.contains(file, outer) {
                    continue;
                }
                scoped_chosen.extend(java_nested_class(outer, inner, file, file_imps, &syms_by_name, &file_by_id));
            } else if !scoped_chosen.is_empty() {
                // Ruby and Go: found above.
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
                // `class Meta(PriceForm.Meta)` with a `PriceForm` of the file has no other `Meta`.
                if scoped_chosen.is_empty() && src_file_opt.is_some_and(|f| f.language == Language::Python) {
                    let local = py_locals.class_seen_from(sym_qname, src_line.unwrap_or(0), *file_id, ns_part);
                    let outer = local.or_else(|| sym_by_file_qname.get(&(*file_id, ns_part)).copied());
                    if let Some(outer) = outer.filter(|s| is_class_like(s)) {
                        let inner = format!("{}::{cls_part}", outer.qualified_name());
                        scoped_chosen.extend(sym_by_file_qname.get(&(*file_id, inner.as_str())).filter(|s| is_class_like(s)));
                        if scoped_chosen.is_empty() {
                            continue;
                        }
                    }
                }
            } else {
                let local = py_locals.class_seen_from(sym_qname, src_line.unwrap_or(0), *file_id, short_sup);
                scoped_chosen.extend(local.filter(|s| s.qualified_name() != sym_qname));
                if let Some((enclosing_prefix, _)) = sym_qname.rsplit_once_cc().filter(|_| scoped_chosen.is_empty()) {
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
                            .filter(|s| Some(s.id) != src_sym_id && is_class_like(s) && !is_in_other_namespace(s))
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

            // Kotlin: a class of the package, or of a package imported with `.*`.
            if let Some(file) = src_file_opt.filter(|f| f.language == Language::Kotlin) {
                if scoped_chosen.is_empty() && supertype_name == short_sup {
                    let can_be = |s: &ResolverSymbol| Some(s.id) != src_sym_id && is_class_like(s);
                    scoped_chosen = kotlin.nearest(file, short_sup, can_be, &syms_by_name);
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
            scoped_chosen.retain(|s| s.kind == SymbolKind::Trait || !is_rust(file_id));
            let (chosen, inh_weight) = if !scoped_chosen.is_empty() {
                (scoped_chosen, 0.94)
            } else if let Some(targets) = syms_by_name.get(short_sup) {
                let mut compat_targets: Vec<&ResolverSymbol> = targets
                    .iter()
                    .copied()
                    .filter(|s| {
                        is_class_like(s)
                            && !py_locals.contains(s)
                            && match (src_file_opt, file_by_id.get(&s.file_id)) {
                                (Some(sf), Some(df)) => {
                                    languages_compatible(sf.language, df.language)
                                        && (sf.language != Language::Rust
                                            || s.kind == SymbolKind::Trait && rust_ws.can_reach(&sf.path, &df.path, src_is_t))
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
                // C#: each part of a partial class is the same class.
                let partial = methods_by_class_id.partial();
                compat_targets.retain(|s| partial.main_part(s.id) == s.id && s.type_param_count() == types_of_base);
                if src_file_opt.is_some_and(|f| f.language == Language::CSharp) {
                    keep_nearest_namespace_csharp(&mut compat_targets, *file_id, &declared);
                }
                if let Some(sf) = src_file_opt.filter(|f| f.language == Language::Kotlin) {
                    let same_platform = |s: &&ResolverSymbol| kotlin.reaches(sf.id, s);
                    if compat_targets.iter().any(same_platform) {
                        compat_targets.retain(same_platform);
                    }
                }
                let mut preferred: Vec<&ResolverSymbol> = compat_targets
                    .iter()
                    .copied()
                    .filter(|s| {
                        s.file_id == *file_id
                            || file_imps.map(|m| m.contains(&s.file_id)).unwrap_or(false)
                    })
                    .collect();
                if is_cpp && preferred.len() > 1 {
                    if preferred.iter().any(|s| !is_in_other_namespace(s)) {
                        preferred.retain(|s| !is_in_other_namespace(s));
                    }
                    let name = if written.ends_with(short_sup) { written } else { short_sup };
                    keep_nearest_namespace(&mut preferred, name, sym_qname);
                }
                if !preferred.is_empty() {
                    (preferred, 0.90)
                } else if at_most(2, &compat_targets) {
                    (compat_targets, 0.72)
                } else {
                    (Vec::new(), 0.72)
                }
            } else {
                (Vec::new(), 0.72)
            };
            let twins = src_sym.and_then(|s| py_locals.twins().get(&(s.file_id, s.qualified_name())));
            let same = twins.map_or_else(|| vec![(src_sym_id, src_line)], |all| all.iter().map(|s| (Some(s.id), Some(s.start_line as usize))).collect());
            for (dst, &(src_sym_id, src_line)) in chosen.iter().flat_map(|dst| same.iter().map(move |src| (*dst, src))) {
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
                // A stored link belongs to the file of the class, which a sync may not read. In Rust it comes from the
                // use of the trait, which has the line (`link_type_ref`).
                if extended_in.is_some() || is_rust(file_id) {
                    continue;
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
                        && dst.same_params(s)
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
                            line: Some(s.start_line as usize),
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
    for (at, (fid, class, base)) in raw_supertypes.iter().enumerate() {
        let base = base.rsplit_cc().next().unwrap_or(base);
        let twin = methods_by_class_id.twin_with(*fid, class, base_types.get(at).map_or(0, |(own, _)| *own));
        if let Some(class) = twin.or_else(|| sym_by_file_qname.get(&(*fid, class.as_str())).copied()) {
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
    let partial = methods_by_class_id.partial();
    partial.share(&mut resolved_bases_by_sym_id);
    partial.share(&mut resolved_subs_by_sym_id);
    partial.complete(&mut library_below);
    let mut below: Vec<i64> = library_below.iter().copied().collect();
    while let Some(class) = below.pop() {
        for sub in resolved_subs_by_sym_id.get(&class).into_iter().flatten() {
            if library_below.insert(*sub) {
                below.push(*sub);
            }
        }
    }
    // Build inheritance lookup for legacy fallback traversal. The lookups below borrow from
    // `raw_supertypes` and `fn_returns`, which stay alive, instead of copying ~10 strings per class.
    fn short_type_name(q: &str) -> &str {
        q.rsplit_cc().next().unwrap_or(q).rsplit('.').next().unwrap_or(q)
    }
    let mut supertypes_by_class: calls::ByFamily<HashMap<&str, Vec<&str>>> = Default::default();
    for (fid, sym_qname, supertype_name) in &raw_supertypes {
        let child_short = short_type_name(sym_qname);
        let sup_short = short_type_name(supertype_name);
        if !child_short.is_empty() && !sup_short.is_empty() && child_short != sup_short {
            let entry = supertypes_by_class.of_mut(language_of(fid)).entry(child_short).or_default();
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
    // Kotlin: what the overloads of a method give, when that is not the same.
    let mut kotlin_overloads: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    // Java, Kotlin: methods that return the type they are called on (`B setFile(..)` of
    // `AbstractBuilder<T, B extends AbstractBuilder<T, B>>`), by owner and name. Rust: those of a trait that
    // return `Self`.
    let mut returns_receiver: HashSet<(&str, &str)> = HashSet::new();
    // Return types of free functions only (no owner): `redirect()->route()` in PHP.
    let mut free_fn_return_types_by_name: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    // Kotlin: the properties outside of all classes, which stand among the functions here.
    let mut kotlin_properties: HashSet<&str> = HashSet::new();
    for fr in fn_returns.iter().filter(|fr| !is_go(&fr.file_id)) {
        let (file_id, name, qname) = (&fr.file_id, fr.name(), fr.qualified_name());
        let mut rty = fr.return_type();
        if rty.starts_with(crate::parser::GIVEN_TYPE) {
            if let Some((owner, _)) = qname.rsplit_once_cc().filter(|_| file_by_id.get(file_id).is_some_and(|f| f.language.is_js())) {
                returned.push((*file_id, owner, name, rty));
            }
            continue;
        }
        if rty.contains("::") && is_swift(file_id) {
            rty = calls::swift_plain(rty, known_class_names.of(Language::Swift), &swift_aliases);
        }
        rty = kotlin_type(file_id, rty).unwrap_or(rty);
        // `CargoResult<Package`: `type CargoResult<T> = Result<T, ..>`.
        if let Some((alias, held)) = rty.split_once('<').filter(|(alias, _)| alias.ends_with("Result")) {
            rty = if classes_of(&file_id).contains(alias) { alias } else { held };
        }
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
                    if file_by_id.get(file_id).is_some_and(|f| f.language.is_jvm()) || is_rust(file_id) && rust_traits.contains(clean_owner) {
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
            let owner_short = kotlin_type(file_id, owner_short).unwrap_or(owner_short);
            if !owner_short.is_empty() {
                let key = (owner_short, name);
                match fn_return_type_by_owner.get(&key) {
                    Some(prev) if *prev != rty && !(is_swift(file_id) && same_type(prev, rty)) => {
                        if is_kotlin(file_id) {
                            let types = kotlin_overloads.entry(key).or_insert_with(|| vec![*prev]);
                            if !types.contains(&rty) {
                                types.push(rty);
                            }
                        }
                        fn_return_owner_conflicts.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        fn_return_type_by_owner.insert(key, rty);
                    }
                }
            }
        }
        if name == qname && file_by_id.get(file_id).is_some_and(|f| f.language == Language::Kotlin) {
            let is_function = |s: &&ResolverSymbol| matches!(s.kind, SymbolKind::Function | SymbolKind::Method);
            if sym_by_file_qname.get(&(*file_id, qname)).filter(|s| is_function(s)).is_none() {
                kotlin_properties.insert(name);
            }
        }
        // TypeScript: a member of a type is only found by this type.
        let is_ts = matches!(language_of(file_id), Language::TypeScript | Language::Tsx);
        if is_ts && sym_by_file_qname.get(&(*file_id, qname)).is_some_and(|s| s.is_abstract) {
            continue;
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

    // `clone() { return new this.constructor().copy(this) }` gives what the steps of the path give.
    let mut fn_return_paths: HashMap<(&str, &str), &str> = HashMap::new();
    for (file_id, owner, name, ty) in returned {
        let owner = short_type_name(owner);
        // `const make = () => new Store()` in another function, or in the callback of `describe()`.
        // Kotlin: `fun String.store() = Store(this)`.
        let owner = if is_kotlin(&file_id) || classes_of(&file_id).contains(owner) { owner } else { "" };
        if let Some(path) = ty.strip_prefix(crate::parser::VALUE_PATH).or(ty.starts_with(crate::parser::GIVEN_TYPE).then_some(ty)) {
            let key = (owner, name);
            if owner.is_empty() {
                continue;
            }
            if fn_return_type_by_owner.contains_key(&key) || fn_return_paths.insert(key, path).is_some_and(|other| other != path) {
                fn_return_owner_conflicts.insert(key);
            }
            continue;
        }
        if owner.is_empty() {
            free_fn_return_types_by_name.entry(name).or_default().push((file_id, ty));
        } else {
            let key = (owner, name);
            if fn_return_paths.contains_key(&key) || fn_return_type_by_owner.insert(key, ty).is_some_and(|other| other != ty) {
                fn_return_owner_conflicts.insert(key);
            }
        }
        fn_return_types_by_name.entry(name).or_default().push((file_id, ty));
    }

    let mut subclasses_by_base: HashMap<&str, Vec<&str>> = HashMap::new();
    for (&child, bases) in supertypes_by_class.all().flatten() {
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

    // TypeScript: the functions that objects have for a member of their declared type, by the file and name of the type.
    let mut ts_members: HashMap<(i64, &str, &str), Vec<(i64, bool)>> = HashMap::new();
    let mut barrel_cache = BarrelCache::new();
    for (fid, function, member, ty) in ts_given {
        let (is_local, ty) = ty.strip_prefix(crate::parser::TS_ONLY_HERE).map_or((false, ty), |ty| (true, ty));
        // What is cast to a class is no object of it: `{ isStatic: () => true } as Wrapper`.
        let is_type = |s: &ResolverSymbol| matches!(s.kind, SymbolKind::Interface | SymbolKind::TypeAlias);
        let own = syms_by_file_name.get(&(fid, ty)).into_iter().flatten().copied().find(|s| is_type(s));
        let imported = || {
            let (file, name) = import_bindings.get(&fid).or_else(|| Some(&defining_scope(&fid)?.imp_binds))?.get(ty)?;
            let (_, id) = resolve_through_barrels(file, name.as_deref().unwrap_or(ty), &syms_by_file_name, &barrel_star, &barrel_named, &mut barrel_cache)?;
            sym_by_id.get(&id).copied().filter(|s| is_type(s))
        };
        let Some((of, function)) = own.or_else(imported).zip(sym_by_file_qname.get(&(fid, function))) else { continue };
        ts_members.entry((of.file_id, of.qualified_name(), member)).or_default().push((function.id, is_local));
    }

    let mut rust_impls: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for (fid, class, of) in raw_supertypes.iter().filter(|row| is_rust(&row.0)) {
        rust_impls.entry(of).or_default().push((*fid, class));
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
                    // The names of setters are those of Python and JS together.
                    for b in supertypes_by_class.all().filter_map(|classes| classes.get(cur.as_str())).flatten() {
                        if py_setter_owners.contains(&(*b, callee_name.as_str())) {
                            found = true;
                            break;
                        }
                        if visited.insert(b.to_string()) {
                            q.push_back((b.to_string(), depth + 1));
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

    let repo = Repo {
        file_by_id: &file_by_id,
        sym_by_id: &sym_by_id,
        sym_by_file_qname: &sym_by_file_qname,
        syms_by_name: &syms_by_name,
        syms_by_file_name: &syms_by_file_name,
        py_locals: &py_locals,
        escaping_by_file_name: &escaping_by_file_name,
        nested_by_file: &nested_by_file,
        syms_by_type_method: &syms_by_type_method,
        ts_path_members: &ts_path_members,
        methods_by_class_id: &methods_by_class_id,
        cpp_class_of: &cpp_class_of,
        cpp_names: &cpp_names,
        path_to_id: &path_to_id,
        path_rank: &path_rank,
        stem_to_ids: &stem_to_ids,
        all_path_segments: &all_path_segments,
        known_class_names: &known_class_names,
        nested_name_counts: &nested_name_counts,
        ignored_names: &ignored_names,
        supertypes_by_class: &supertypes_by_class,
        subclasses_by_base: &subclasses_by_base,
        subclasses_below: SubclassesBelow::default(),
        rust_impls: &rust_impls,
        ts_members: &ts_members,
        rust_traits: &rust_traits,
        go_shapes: &headers,
        go_targets: GoTargets::default(),
        class_bases: &class_bases,
        resolved_bases_by_sym_id: &resolved_bases_by_sym_id,
        resolved_subs_by_sym_id: &resolved_subs_by_sym_id,
        library_below: &library_below,
        field_type_by_owner: &field_type_by_owner,
        field_owner_conflicts: &field_owner_conflicts,
        field_types_by_name: &field_types_by_name,
        go: &go,
        fn_return_type_by_owner: &fn_return_type_by_owner,
        fn_return_paths: &fn_return_paths,
        kotlin_values: &kotlin_values,
        kotlin_overloads: &kotlin_overloads,
        kotlin_params: &kotlin_params,
        fn_return_owner_conflicts: &fn_return_owner_conflicts,
        fn_return_types_by_name: &fn_return_types_by_name,
        kotlin_properties: &kotlin_properties,
        free_fn_return_types_by_name: &free_fn_return_types_by_name,
        returns_receiver: &returns_receiver,
        imported_files: &imported_files,
        includes: &includes,
        header_of_source: &header_of_source,
        cpp_operator_params: &cpp_operator_params,
        star_imported_files: &star_imported_files,
        import_bindings: &import_bindings,
        module_bindings: &module_bindings,
        member_bindings: &member_bindings,
        unsure_bindings: &unsure_bindings,
        barrel_star: &barrel_star,
        barrel_named: &barrel_named,
        tsconfig: &tsconfig,
        ts_external_bindings: &ts_external_bindings,
        go_pkg_import_bindings: &go_pkg_import_bindings,
        go_external_pkg_bindings: &go_external_pkg_bindings,
        rust_ws: &rust_ws,
        rust_external_bindings: &rust_external_bindings,
        py_roots: &py_roots,
        py_external_bindings: &py_external_bindings,
        py_property_ids: &py_property_ids,
        py_property_names: &py_property_names,
        py_setter_ids: &py_setter_ids,
        py_setter_names: &py_setter_names,
        py_plain_attr_names: &py_plain_attr_names,
        java_overload_params: &java_overload_params,
        kotlin_package: &kotlin_package,
        kotlin,
        kotlin_lambda_recv: &kotlin_lambda_recv,
        kotlin_lambda_recv_by_file: &kotlin_lambda_recv_by_file,
        kotlin_lambda_fns: &kotlin_lambda_fns,
        kotlin_aliases: &kotlin_aliases,
        declared: &declared,
        php_functions: &php_functions,
        rust_mod_reexports: &rust_mod_reexports,
        csharp_ext_methods: &csharp_ext_methods,
        csharp_returns: &csharp_returns,
        csharp_ext_by_name: &csharp_ext_by_name,
        php_classes: &php_classes,
        ruby_alias_names: &ruby_alias_names,
        ruby_own_new: &ruby_own_new,
        ruby_attrs: &ruby_attrs,
        ruby_classes_by_file: &ruby_classes_by_file,
        swift_targets: &swift_targets,
        swift_modules: &swift_modules,
        swift_aliases: &swift_aliases,
        swift_alias_names: &swift_alias_names,
        swift_cases: &swift_cases,
        swift_outside_bases: &swift_outside_bases,
        swift_globals: &swift_globals,
        swift_sigs: &swift_sigs,
        swift_props: &swift_props,
        swift_enum_cases: &swift_enum_cases,
        swift_inits_by_label: &swift_inits_by_label,
        rust_crates,
        library_types,
        mixed_languages,
        defining_scope: &defining_scope,
        defining_imports: &defining_imports,
    };
    let resolve_file_l2 = |file_id: &i64, call_blob: &[u8], bind_blob: &[u8], barrel_cache: &mut BarrelCache| {
        resolve_file(&repo, file_id, call_blob, bind_blob, barrel_cache)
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
        // batch while one waits in its channel, so the batch size sets the peak memory of a large
        // repo: 256 files take as long as 512 and need 6 MB less in guava; 128 are slower.
        const L2_CHUNK: usize = 256;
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
            let is_notable = |s: &&ResolverSymbol| {
                s.kind != SymbolKind::Heading
                    && s.name().len() >= 6
                    && s.exported
                    && !(s.is_test && s.is_nested_local())
                    && heading_tokens.contains(s.name())
            };
            for s in symbols.iter().filter(|s| !s.is_abstract && is_notable(s)) {
                notable_syms.entry(s.name()).or_default().push(s);
            }
            // A method without code is only meant when nothing else has the name, and the name is no plain word.
            let is_word = |name: &str| !name.bytes().skip(1).any(|b| b.is_ascii_uppercase() || b == b'_');
            let declared = symbols.iter().filter(|s| s.is_abstract && is_notable(s) && !is_word(s.name()) && !notable_syms.contains_key(s.name()));
            for s in declared.collect::<Vec<_>>() {
                notable_syms.entry(s.name()).or_default().push(s);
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

