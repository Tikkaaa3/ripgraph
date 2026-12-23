use crate::model::StrCc as _;
use crate::model::{
    CallerFileSummary, CallerFunctionGroup, EdgeKind, FileRecord, GraphEdge, ImpactCaller,
    ImpactReport, RankedSymbol, Symbol, SymbolKind,
};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};

#[inline]
/// Edge details produced by the bare-name global tiers: the link rests on a name match alone.
pub fn is_name_only_detail(detail: &str) -> bool {
    matches!(
        detail,
        "unique_global" | "low_conf_global" | "py_property_unique_global" | "overload_ambiguous"
    )
}

/// Count matching leading directory segments between two repo-relative file paths
/// (ignoring the filenames). Used to prefer same-package / closer definitions and callers
/// over alphabetically earlier paths in monorepos (e.g. `guava/...` vs `android/guava/...`).
pub(crate) fn shared_dir_prefix_depth(a: &str, b: &str) -> usize {
    let dir_a = a.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let dir_b = b.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if dir_a.is_empty() || dir_b.is_empty() {
        return 0;
    }
    dir_a
        .split('/')
        .zip(dir_b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}

fn is_nested_descendant_of(src: &Symbol, ancestor: &Symbol) -> bool {
    src.file_id == ancestor.file_id
        && crate::model::is_nested_sig(&src.signature)
        && src.qualified_name.len() > ancestor.qualified_name.len() + 2
        && src.qualified_name.starts_with(&ancestor.qualified_name)
        && src.qualified_name.as_bytes()[ancestor.qualified_name.len()..].starts_with(b"::")
}

/// A single identifier (`caddycmd`, `os`): no member access, call, index or type assertion.
fn is_plain_ident(s: &str) -> bool {
    !s.is_empty()
        && s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

impl CodeGraph {
    /// Python narrows a receiver at run time (`isinstance(report, SubtestReport)`), so an
    /// override linked at a call site is as likely a callee as the declared type's method.
    fn dispatch_keeps_overrides(&self, file_id: i64) -> bool {
        self.files.get(&file_id).is_some_and(|f| f.language == crate::model::Language::Python)
    }
}

/// An operator function: its uses (`a < b`, `x[i]`, `f(x)` on a value, `x { }`) are not calls in
/// the syntax tree, so the index never records them.
fn is_operator_function(target: &Symbol, lang: crate::model::Language) -> bool {
    use crate::model::Language as L;
    if !matches!(target.kind, SymbolKind::Function | SymbolKind::Method) {
        return false;
    }
    let name = target.name.as_str();
    let starts_ident = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
    match lang {
        L::Swift | L::Ruby => !name.is_empty() && !starts_ident,
        L::Kotlin => {
            let head = target.signature.split_once("fun ").map_or("", |(h, _)| h);
            head.split_whitespace().any(|w| w == "operator")
        }
        L::CSharp | L::Cpp => name.strip_prefix("operator").is_some_and(|rest| {
            rest.chars()
                .next()
                .is_some_and(|c| !(c.is_alphanumeric() || c == '_'))
        }),
        L::Python => matches!(
            name,
            "__call__" | "__lt__" | "__le__" | "__gt__" | "__ge__" | "__eq__" | "__ne__"
                | "__getitem__" | "__setitem__" | "__delitem__" | "__contains__" | "__len__"
                | "__iter__" | "__next__" | "__bool__" | "__hash__" | "__enter__" | "__exit__"
                | "__aenter__" | "__aexit__" | "__aiter__" | "__anext__" | "__await__"
                | "__add__" | "__radd__" | "__iadd__" | "__sub__" | "__rsub__" | "__isub__"
                | "__mul__" | "__rmul__" | "__imul__" | "__matmul__" | "__rmatmul__"
                | "__truediv__" | "__rtruediv__" | "__itruediv__" | "__floordiv__"
                | "__rfloordiv__" | "__mod__" | "__rmod__" | "__pow__" | "__rpow__"
                | "__and__" | "__rand__" | "__iand__" | "__or__" | "__ror__" | "__ior__"
                | "__xor__" | "__rxor__" | "__ixor__" | "__lshift__" | "__rshift__"
                | "__neg__" | "__pos__" | "__invert__" | "__abs__"
        ),
        _ => false,
    }
}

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

#[derive(Debug, Clone)]
pub struct UnresolvedSliceSpec {
    pub spec: String,
    pub reason: String,
    pub suggestions: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CommunityCluster {
    pub id: usize,
    pub name: String,
    pub files: Vec<String>,
    pub total_lines: usize,
    pub total_symbols: usize,
    pub pagerank_sum: f64,
    pub top_symbols: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct GodNode {
    pub file_path: String,
    pub pagerank: f64,
    pub in_degree: usize,
    pub out_degree: usize,
    pub symbols: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeadSymbolEntry {
    pub symbol: Symbol,
    pub test_callers: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeadCodeReport {
    pub unused: Vec<DeadSymbolEntry>,
    pub test_only: Vec<DeadSymbolEntry>,
    pub scanned_symbols: usize,
}

#[derive(Debug, Clone)]
pub struct FindFilter<'a> {
    pub kind: Option<SymbolKind>,
    pub path_prefix: Option<&'a str>,
    pub name_contains: Option<&'a str>,
    pub min_callers: Option<usize>,
    pub max_callers: Option<usize>,
    pub exported_only: bool,
    pub unused_only: bool,
    pub include_tests: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FindResultItem {
    pub symbol: Symbol,
    pub prod_callers: usize,
    pub test_callers: usize,
}

/// Names a Louvain cluster lists as `top_symbols`.
pub(crate) const CLUSTER_TOP_SYMBOLS: usize = 6;

pub struct CodeGraph {
    pub files: IdMap<FileRecord>,
    pub symbols: IdMap<Symbol>,
    pub symbols_by_file: IdMap<Vec<i64>>,
    /// Edges in loader (row) order; use `edges_ordered()` where iteration order matters.
    pub edges: Vec<GraphEdge>,
    /// Indices into `edges` in content-stable order (see `content_stable_edge_order`).
    pub edge_order: Vec<u32>,
    pub sym_out: IdMap<Vec<usize>>,
    pub sym_in: IdMap<Vec<usize>>,
    pub file_out: IdMap<Vec<usize>>,
    pub file_in: IdMap<Vec<usize>>,
    /// Raw AST calls indexed by `callee_name` for deterministic `coverage="exact"|"partial"` diagnostics.
    pub raw_calls_by_callee: HashMap<String, Vec<(i64, String, Option<String>, usize)>>,
    /// Files that see the `impact` target through a package or module import rather than a
    /// file import (Kotlin `import pkg.*`, the same Kotlin package or Swift module).
    pub extra_importers: HashSet<i64>,
    /// Owner-type facts for the `impact` target, set by the lazy subgraph loader.
    pub owner_facts: Option<OwnerFacts>,
    /// Files the index skipped that call something named like the `impact` target.
    pub skipped_callers: Vec<String>,
}

/// Facts about an `impact` target's owner type used to judge same-name raw calls.
#[derive(Debug, Default, Clone)]
pub struct OwnerFacts {
    /// Lower-case names of the owner's transitive subtypes.
    pub inheritors: HashSet<String>,
    /// Names of the owner's value members (enum entries, constants, fields, properties).
    pub member_names: HashSet<String>,
    /// Any conforming type may be a call's receiver: a Swift protocol, or an extension of a
    /// type the repo does not declare.
    pub any_conformer: bool,
}

/// Depth of the subtype walk in `OwnerFacts::inheritors`.
pub const OWNER_INHERITOR_DEPTH: usize = 8;

/// Symbol kinds that declare a type (an owner whose subtypes and members matter).
pub fn is_owner_type_kind(k: SymbolKind) -> bool {
    matches!(
        k,
        SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Enum
    )
}

/// `OwnerFacts` from the owner's declarations and members in the target's file, the owner's
/// subtype names, and whether the repo declares a type named like the owner anywhere.
pub fn owner_facts_from<'a>(
    target: &Symbol,
    lang: Option<crate::model::Language>,
    target_file_syms: impl Iterator<Item = &'a Symbol>,
    inheritors: HashSet<String>,
    owner_type_declared: impl FnOnce(&str) -> bool,
) -> OwnerFacts {
    let Some(oq) = target.qualified_name.rsplit_once_cc().map(|(o, _)| o) else {
        return OwnerFacts::default();
    };
    let mut owner_kinds: Vec<SymbolKind> = Vec::new();
    let mut member_names: HashSet<String> = HashSet::new();
    for s in target_file_syms {
        if s.qualified_name == oq && is_owner_type_kind(s.kind) {
            owner_kinds.push(s.kind);
        } else if matches!(
            s.kind,
            SymbolKind::Field | SymbolKind::Property | SymbolKind::Constant | SymbolKind::Variable
        ) && s.qualified_name.rsplit_once_cc().is_some_and(|(o, _)| o == oq)
        {
            member_names.insert(s.name.clone());
        }
    }
    let any_conformer = lang == Some(crate::model::Language::Swift)
        && (owner_kinds.contains(&SymbolKind::Interface)
            || (owner_kinds.is_empty() && !owner_type_declared(oq.rsplit_cc().next().unwrap_or(oq))));
    OwnerFacts {
        inheritors,
        member_names,
        any_conformer,
    }
}

/// A Swift type, or a Swift initializer: an `.init(..)` whose type the code does not name may
/// build it, so `impact` counts unresolved ones in the files that see the type.
pub fn swift_init_target(target: &Symbol, lang: Option<crate::model::Language>) -> bool {
    lang == Some(crate::model::Language::Swift)
        && (matches!(target.kind, SymbolKind::Struct | SymbolKind::Class | SymbolKind::Enum)
            || (target.kind == SymbolKind::Method && target.name == "init"))
}

pub fn canonical_ident(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl CodeGraph {
    pub fn build(files: Vec<FileRecord>, symbols: Vec<Symbol>, edges: Vec<GraphEdge>) -> Self {
        let mut file_map: IdMap<FileRecord> = IdMap::with_capacity_and_hasher(files.len(), Default::default());
        for f in files {
            file_map.insert(f.id, f);
        }

        let mut sym_map: IdMap<Symbol> = IdMap::with_capacity_and_hasher(symbols.len(), Default::default());
        let mut syms_by_file: IdMap<Vec<i64>> = IdMap::default();
        for s in symbols {
            syms_by_file.entry(s.file_id).or_default().push(s.id);
            sym_map.insert(s.id, s);
        }
        // Loader row order varies (lean/targeted loads, sync vs fresh): keep per-file symbol
        // lists in id (= source) order so `first()`/`take(n)` and tie-breaks are deterministic.
        for v in syms_by_file.values_mut() {
            v.sort_unstable();
        }

        // Integer-keyed maps with a multiplicative hasher: ~4M inserts per full build, where
        // SipHash dominated the adjacency pass.
        let mut sym_out: IdMap<Vec<usize>> = IdMap::default();
        let mut sym_in: IdMap<Vec<usize>> = IdMap::default();
        let mut file_out: IdMap<Vec<usize>> = IdMap::default();
        let mut file_in: IdMap<Vec<usize>> = IdMap::default();

        // Edge row ids follow parse/resolve completion order (fresh index) or append order
        // (sync), so adjacency lists built in row order made BFS/PPR first-visit choices and
        // capped walks differ between two indexes of the same tree. Fill them in content order
        // instead (lists come out sorted; `edges` itself is not moved).
        let edge_order = content_stable_edge_order(&edges, &file_map, &sym_map);

        for &idx in &edge_order {
            let idx = idx as usize;
            let e = &edges[idx];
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
            edge_order,
            sym_out,
            sym_in,
            file_out,
            file_in,
            raw_calls_by_callee: HashMap::new(),
            extra_importers: HashSet::new(),
            owner_facts: None,
            skipped_callers: Vec::new(),
        }
    }

    pub fn with_extra_importers(mut self, files: HashSet<i64>) -> Self {
        self.extra_importers = files;
        self
    }

    pub fn with_skipped_callers(mut self, paths: Vec<String>) -> Self {
        self.skipped_callers = paths;
        self
    }

    pub fn with_owner_facts(mut self, facts: Option<OwnerFacts>) -> Self {
        self.owner_facts = facts;
        self
    }

    /// `OwnerFacts` from the symbols and edges in memory (a fully loaded graph).
    fn owner_facts_in_memory(&self, target: &Symbol) -> OwnerFacts {
        let Some(oq) = target.qualified_name.rsplit_once_cc().map(|(o, _)| o) else {
            return OwnerFacts::default();
        };
        let file_syms: Vec<&Symbol> = self
            .symbols_by_file
            .get(&target.file_id)
            .map(|v| v.iter().filter_map(|id| self.symbols.get(id)).collect())
            .unwrap_or_default();
        let mut frontier: Vec<i64> = file_syms
            .iter()
            .filter(|s| s.qualified_name == oq && is_owner_type_kind(s.kind))
            .map(|s| s.id)
            .collect();
        let mut seen: HashSet<i64> = frontier.iter().copied().collect();
        let mut inheritors: HashSet<String> = HashSet::new();
        for _ in 0..OWNER_INHERITOR_DEPTH {
            let mut next = Vec::new();
            for id in &frontier {
                for &ei in self.sym_in.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                    let e = &self.edges[ei];
                    if e.kind != EdgeKind::Inherits {
                        continue;
                    }
                    if let Some(sid) = e.src_symbol_id.filter(|sid| seen.insert(*sid)) {
                        if let Some(s) = self.symbols.get(&sid) {
                            inheritors.insert(s.name.to_ascii_lowercase());
                        }
                        next.push(sid);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        let lang = self.files.get(&target.file_id).map(|f| f.language);
        owner_facts_from(target, lang, file_syms.into_iter(), inheritors, |short| {
            self.symbols
                .values()
                .any(|s| s.name == short && (is_owner_type_kind(s.kind) || s.kind == SymbolKind::TypeAlias))
        })
    }

    /// Content-stable symbol order (file path, start line, qualified name) for score ties:
    /// symbol row ids are assigned in parse-completion order, so ids alone differ between
    /// two fresh indexes of the same tree (they are source-ordered only within one file).
    fn sym_content_cmp(&self, a: i64, b: i64) -> std::cmp::Ordering {
        match (self.symbols.get(&a), self.symbols.get(&b)) {
            (Some(x), Some(y)) => x
                .file_path
                .cmp(&y.file_path)
                .then_with(|| x.start_line.cmp(&y.start_line))
                .then_with(|| x.qualified_name.cmp(&y.qualified_name))
                .then_with(|| a.cmp(&b)),
            _ => a.cmp(&b),
        }
    }

    /// All edges in content-stable order (identical across indexes of the same tree).
    pub fn edges_ordered(&self) -> impl Iterator<Item = &GraphEdge> + '_ {
        self.edge_order.iter().map(move |&i| &self.edges[i as usize])
    }

    pub fn with_raw_calls(
        mut self,
        raw_calls: Vec<(i64, String, Option<String>, String, usize)>,
    ) -> Self {
        let mut map: HashMap<String, Vec<(i64, String, Option<String>, usize)>> = HashMap::new();
        for (fid, caller, recv, callee, line) in raw_calls {
            // Kotlin `@kl:<callees>` marks a bare call inside DSL lambdas, Java `@anon:<T>` one inside
            // an anonymous class: still a bare call here.
            let recv = recv.filter(|r| !r.starts_with("@kl:") && !r.starts_with("@anon:"));
            map.entry(callee).or_default().push((fid, caller, recv, line));
        }
        self.raw_calls_by_callee = map;
        self
    }

    /// Incrementally populate `raw_calls_by_callee` from indexed SQLite lookups (used by `impact`
    /// so we only fetch raw calls matching the target symbol instead of loading 1M+ rows).
    pub fn insert_raw_calls(
        &mut self,
        raw_calls: Vec<(i64, String, Option<String>, String, usize)>,
    ) {
        if raw_calls.is_empty() {
            return;
        }
        let mut seen: crate::model::FastMap<String, crate::model::FastSet<(i64, String, Option<String>, usize)>> =
            crate::model::FastMap::default();
        for (fid, caller, recv, callee, line) in raw_calls {
            let recv = recv.filter(|r| !r.starts_with("@kl:") && !r.starts_with("@anon:"));
            let entry = self.raw_calls_by_callee.entry(callee.clone()).or_default();
            let set = seen.entry(callee).or_insert_with(|| {
                let mut s = crate::model::FastSet::with_capacity_and_hasher(entry.len(), Default::default());
                for existing in entry.iter() {
                    s.insert(existing.clone());
                }
                s
            });
            let item = (fid, caller, recv, line);
            if set.insert(item.clone()) {
                entry.push(item);
            }
        }
    }

    /// Return file IDs that import `file_id` (plus `file_id` itself).
    pub fn importing_file_ids_for(&self, file_id: i64) -> Vec<i64> {
        let mut set: HashSet<i64> = self
            .file_in
            .get(&file_id)
            .map(|idxs| {
                idxs.iter()
                    .filter_map(|&i| {
                        let e = &self.edges[i];
                        if e.kind == EdgeKind::Imports {
                            Some(e.src_file_id)
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        set.insert(file_id);
        set.into_iter().collect()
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
        Self::file_pagerank_from_ids(
            self.files.keys().copied(),
            self.files.len(),
            self.edges
                .iter()
                .map(|e| (e.src_file_id, e.dst_file_id, e.kind, e.weight)),
            seeds,
            damping,
            iters,
        )
    }

    /// Standalone file PageRank over raw `files` and `edges` without building a full `CodeGraph`.
    pub fn compute_file_pagerank(
        files: &[FileRecord],
        edges: &[GraphEdge],
        seeds: Option<&HashMap<i64, f64>>,
        damping: f64,
        iters: usize,
    ) -> HashMap<i64, f64> {
        Self::file_pagerank_from_ids(
            files.iter().map(|f| f.id),
            files.len(),
            edges
                .iter()
                .map(|e| (e.src_file_id, e.dst_file_id, e.kind, e.weight)),
            seeds,
            damping,
            iters,
        )
    }

    /// Streaming Q2 PageRank over `for_each_file_edge_agg` (avoids allocating a giant `Vec<FileAggEntry>`).
    pub(crate) fn compute_file_pagerank_stream(
        files: &[FileRecord],
        store: &crate::store::GraphStore,
        damping: f64,
        iters: usize,
    ) -> anyhow::Result<HashMap<i64, f64>> {
        let n = files.len();
        if n == 0 {
            return Ok(HashMap::new());
        }
        const RSCALE: f64 = 72_057_594_037_927_936.0; // 2^56
        const WSCALE: f64 = 1_073_741_824.0; // 2^30
        let q = |x: f64| (x * RSCALE) as i64;

        let mut idx_of: crate::model::FastMap<i64, u32> =
            crate::model::FastMap::with_capacity_and_hasher(n, Default::default());
        let mut ids: Vec<i64> = Vec::with_capacity(n);
        for f in files {
            idx_of.entry(f.id).or_insert_with(|| {
                ids.push(f.id);
                (ids.len() - 1) as u32
            });
        }
        let n_files = ids.len();
        let mut is_dst = vec![false; n_files];
        let mut links: Vec<(u32, u32, f64, i64)> = Vec::new();
        store.for_each_file_edge_agg(|entries| {
            for e in entries {
                if e.src_file_id == e.dst_file_id || e.count == 0 {
                    continue;
                }
                let ew = f64::from_bits(e.weight_bits);
                let w = match e.kind {
                    EdgeKind::Calls => ew * 1.2,
                    EdgeKind::References => ew * 1.05,
                    EdgeKind::Imports => ew * 1.0,
                    EdgeKind::Inherits => ew * 1.1,
                    EdgeKind::RouteLink => ew * 0.9,
                    EdgeKind::CoChange => ew * 0.6,
                    EdgeKind::TestOf => ew * 0.3,
                    EdgeKind::DocMentions => ew * 0.4,
                };
                let s_i = *idx_of.entry(e.src_file_id).or_insert_with(|| {
                    ids.push(e.src_file_id);
                    is_dst.push(false);
                    (ids.len() - 1) as u32
                });
                let d_i = *idx_of.entry(e.dst_file_id).or_insert_with(|| {
                    ids.push(e.dst_file_id);
                    is_dst.push(false);
                    (ids.len() - 1) as u32
                });
                is_dst[d_i as usize] = true;
                links.push((s_i, d_i, w, e.count as i64));
            }
        })?;
        drop(idx_of);
        let m = ids.len();
        let mut out_w = vec![0i64; m];
        let mut has_out = vec![false; m];
        for &(s_i, _, w, cnt) in &links {
            out_w[s_i as usize] += cnt * ((w * WSCALE) as i64);
            has_out[s_i as usize] = true;
        }
        let share: Vec<f64> = links
            .iter()
            .map(|&(s_i, _, w, _)| {
                let total = (out_w[s_i as usize] as f64 / WSCALE).max(1e-9);
                damping * (w / total)
            })
            .collect();

        let mut teleport = vec![0.0f64; m];
        let uniform = 1.0 / (n as f64);
        teleport[..n_files].iter_mut().for_each(|t| *t = uniform);

        let mut rank = teleport.clone();
        let mut next = vec![0i64; m];
        for _ in 0..iters {
            let mut dangling_q: i64 = 0;
            for i in 0..m {
                if !has_out[i] {
                    dangling_q += q(rank[i]);
                }
            }
            let dangling_mass = dangling_q as f64 / RSCALE;
            for (i, slot) in next.iter_mut().enumerate() {
                *slot = if i < n_files {
                    q((1.0 - damping) * teleport[i] + damping * dangling_mass * teleport[i])
                } else {
                    0
                };
            }
            for (&(s_i, d_i, _, cnt), &sh) in links.iter().zip(&share) {
                next[d_i as usize] += cnt * q(rank[s_i as usize] * sh);
            }
            for i in 0..m {
                rank[i] = next[i] as f64 / RSCALE;
            }
        }

        let mut out: HashMap<i64, f64> = HashMap::with_capacity(m);
        let max_v = (0..m)
            .filter(|&i| i < n_files || is_dst[i])
            .map(|i| rank[i])
            .fold(0.0_f64, f64::max)
            .max(1e-12);
        for i in 0..m {
            if i < n_files || is_dst[i] {
                out.insert(ids[i], rank[i] / max_v);
            }
        }
        Ok(out)
    }

    /// Standalone file PageRank over Q2 per-source-file aggregated edge blobs (`count * trunc` exact).
    pub(crate) fn compute_file_pagerank_agg(
        files: &[FileRecord],
        agg: &[crate::store::readagg::FileAggEntry],
        damping: f64,
        iters: usize,
    ) -> HashMap<i64, f64> {
        let n = files.len();
        if n == 0 {
            return HashMap::new();
        }
        const RSCALE: f64 = 72_057_594_037_927_936.0; // 2^56
        const WSCALE: f64 = 1_073_741_824.0; // 2^30
        let q = |x: f64| (x * RSCALE) as i64;

        let mut idx_of: crate::model::FastMap<i64, u32> =
            crate::model::FastMap::with_capacity_and_hasher(n, Default::default());
        let mut ids: Vec<i64> = Vec::with_capacity(n);
        for f in files {
            idx_of.entry(f.id).or_insert_with(|| {
                ids.push(f.id);
                (ids.len() - 1) as u32
            });
        }
        let n_files = ids.len();
        let mut is_dst = vec![false; n_files];
        // Each link carries its exact multiplicity `count` (100% identical to adding `count` copies).
        let mut links: Vec<(u32, u32, f64, i64)> = Vec::with_capacity(agg.len());
        for e in agg {
            if e.src_file_id == e.dst_file_id || e.count == 0 {
                continue;
            }
            let ew = f64::from_bits(e.weight_bits);
            let w = match e.kind {
                EdgeKind::Calls => ew * 1.2,
                EdgeKind::References => ew * 1.05,
                EdgeKind::Imports => ew * 1.0,
                EdgeKind::Inherits => ew * 1.1,
                EdgeKind::RouteLink => ew * 0.9,
                EdgeKind::CoChange => ew * 0.6,
                EdgeKind::TestOf => ew * 0.3,
                EdgeKind::DocMentions => ew * 0.4,
            };
            let mut slot = |id: i64, ids: &mut Vec<i64>, is_dst: &mut Vec<bool>| -> u32 {
                *idx_of.entry(id).or_insert_with(|| {
                    ids.push(id);
                    is_dst.push(false);
                    (ids.len() - 1) as u32
                })
            };
            let s_i = slot(e.src_file_id, &mut ids, &mut is_dst);
            let d_i = slot(e.dst_file_id, &mut ids, &mut is_dst);
            is_dst[d_i as usize] = true;
            links.push((s_i, d_i, w, e.count as i64));
        }
        let m = ids.len();
        let mut out_w = vec![0i64; m];
        let mut has_out = vec![false; m];
        for &(s_i, _, w, cnt) in &links {
            // Truncate per-link before multiplying by count: exact integer equality with unaggregated loop.
            out_w[s_i as usize] += cnt * ((w * WSCALE) as i64);
            has_out[s_i as usize] = true;
        }
        let share: Vec<f64> = links
            .iter()
            .map(|&(s_i, _, w, _)| {
                let total = (out_w[s_i as usize] as f64 / WSCALE).max(1e-9);
                damping * (w / total)
            })
            .collect();

        let mut teleport = vec![0.0f64; m];
        let uniform = 1.0 / (n as f64);
        teleport[..n_files].iter_mut().for_each(|t| *t = uniform);

        let mut rank = teleport.clone();
        let mut next = vec![0i64; m];
        for _ in 0..iters {
            let mut dangling_q: i64 = 0;
            for i in 0..m {
                if !has_out[i] {
                    dangling_q += q(rank[i]);
                }
            }
            let dangling_mass = dangling_q as f64 / RSCALE;
            for (i, slot) in next.iter_mut().enumerate() {
                *slot = if i < n_files {
                    q((1.0 - damping) * teleport[i] + damping * dangling_mass * teleport[i])
                } else {
                    0
                };
            }
            for (&(s_i, d_i, _, cnt), &sh) in links.iter().zip(&share) {
                next[d_i as usize] += cnt * q(rank[s_i as usize] * sh);
            }
            for i in 0..m {
                rank[i] = next[i] as f64 / RSCALE;
            }
        }

        let mut out: HashMap<i64, f64> = HashMap::with_capacity(m);
        let max_v = (0..m)
            .filter(|&i| i < n_files || is_dst[i])
            .map(|i| rank[i])
            .fold(0.0_f64, f64::max)
            .max(1e-12);
        for i in 0..m {
            if i < n_files || is_dst[i] {
                out.insert(ids[i], rank[i] / max_v);
            }
        }
        out
    }

    fn file_pagerank_from_ids<I, E>(
        file_ids: I,
        n: usize,
        edges: E,
        seeds: Option<&HashMap<i64, f64>>,
        damping: f64,
        iters: usize,
    ) -> HashMap<i64, f64>
    where
        I: Iterator<Item = i64>,
        E: IntoIterator<Item = (i64, i64, EdgeKind, f64)>,
    {
        if n == 0 {
            return HashMap::new();
        }
        // Dense arrays + fixed-point accumulation: f64 sums depended on HashMap / edge row
        // order (last-bit drift flipped near-ties in `arch`/`report`/`query`), and per-iteration
        // HashMaps dominated the cost. Mass never exceeds 1, so i64 at 2^56 has headroom (128)
        // and plain truncating casts compile to single instructions.
        const RSCALE: f64 = 72_057_594_037_927_936.0; // 2^56
        const WSCALE: f64 = 1_073_741_824.0; // 2^30: out-weight sums stay far below 2^33
        let q = |x: f64| (x * RSCALE) as i64;

        let mut idx_of: HashMap<i64, u32> = HashMap::with_capacity(n);
        let mut ids: Vec<i64> = Vec::with_capacity(n);
        for fid in file_ids {
            idx_of.entry(fid).or_insert_with(|| {
                ids.push(fid);
                (ids.len() - 1) as u32
            });
        }
        let n_files = ids.len();
        let mut is_dst = vec![false; n_files];
        let mut links: Vec<(u32, u32, f64)> = Vec::new();
        for (src_file_id, dst_file_id, kind, weight) in edges {
            if src_file_id == dst_file_id {
                continue;
            }
            let w = match kind {
                EdgeKind::Calls => weight * 1.2,
                EdgeKind::References => weight * 1.05,
                EdgeKind::Imports => weight * 1.0,
                EdgeKind::Inherits => weight * 1.1,
                EdgeKind::RouteLink => weight * 0.9,
                EdgeKind::CoChange => weight * 0.6,
                EdgeKind::TestOf => weight * 0.3,
                EdgeKind::DocMentions => weight * 0.4,
            };
            let mut slot = |id: i64, ids: &mut Vec<i64>, is_dst: &mut Vec<bool>| -> u32 {
                *idx_of.entry(id).or_insert_with(|| {
                    ids.push(id);
                    is_dst.push(false);
                    (ids.len() - 1) as u32
                })
            };
            let s_i = slot(src_file_id, &mut ids, &mut is_dst);
            let d_i = slot(dst_file_id, &mut ids, &mut is_dst);
            is_dst[d_i as usize] = true;
            links.push((s_i, d_i, w));
        }
        let m = ids.len();
        let mut out_w = vec![0i64; m];
        let mut has_out = vec![false; m];
        for &(s_i, _, w) in &links {
            out_w[s_i as usize] += (w * WSCALE) as i64;
            has_out[s_i as usize] = true;
        }
        // Per-link share of its source's rank (deterministic: depends only on the link set).
        let share: Vec<f64> = links
            .iter()
            .map(|&(s_i, _, w)| {
                let total = (out_w[s_i as usize] as f64 / WSCALE).max(1e-9);
                damping * (w / total)
            })
            .collect();

        let mut teleport = vec![0.0f64; m];
        let uniform = 1.0 / (n as f64);
        match seeds {
            Some(s) => {
                // Sum in sorted order: deterministic regardless of HashMap iteration order.
                let mut vals: Vec<f64> = s.values().copied().filter(|v| *v > 0.0).collect();
                vals.sort_unstable_by(|a, b| a.total_cmp(b));
                let sum: f64 = vals.iter().sum();
                for i in 0..n_files {
                    teleport[i] = if sum > 0.0 {
                        s.get(&ids[i]).copied().unwrap_or(0.0).max(0.0) / sum
                    } else {
                        uniform
                    };
                }
            }
            None => teleport[..n_files].iter_mut().for_each(|t| *t = uniform),
        }

        let mut rank = teleport.clone();
        let mut next = vec![0i64; m];
        for _ in 0..iters {
            let mut dangling_q: i64 = 0;
            for i in 0..m {
                if !has_out[i] {
                    dangling_q += q(rank[i]);
                }
            }
            let dangling_mass = dangling_q as f64 / RSCALE;
            for (i, slot) in next.iter_mut().enumerate() {
                *slot = if i < n_files {
                    q((1.0 - damping) * teleport[i] + damping * dangling_mass * teleport[i])
                } else {
                    0
                };
            }
            for (&(s_i, d_i, _), &sh) in links.iter().zip(&share) {
                next[d_i as usize] += q(rank[s_i as usize] * sh);
            }
            for i in 0..m {
                rank[i] = next[i] as f64 / RSCALE;
            }
        }

        // Same key set as before: every file plus every edge destination.
        let mut out: HashMap<i64, f64> = HashMap::with_capacity(m);
        let max_v = (0..m)
            .filter(|&i| i < n_files || is_dst[i])
            .map(|i| rank[i])
            .fold(0.0_f64, f64::max)
            .max(1e-12);
        for i in 0..m {
            if i < n_files || is_dst[i] {
                out.insert(ids[i], rank[i] / max_v);
            }
        }
        out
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
        self.retrieve_query_candidates_with_file_fts(task, fts_hits, &[], depth, max_candidates)
    }

    /// Hybrid whole-file FTS5 BM25 (`files_fts`) + symbol FTS5 BM25 (`symbols_fts`)
    /// + exact identifier + Personalized PageRank + Hop-1..depth call-graph retrieval.
    pub fn retrieve_query_candidates_with_file_fts(
        &self,
        task: &str,
        fts_hits: &[(i64, f64)],
        file_fts_hits: &[(i64, f64)],
        depth: usize,
        max_candidates: usize,
    ) -> (Vec<RankedSymbol>, Vec<String>, bool) {
        self.retrieve_query_candidates_with_signals(
            task,
            fts_hits,
            file_fts_hits,
            &[],
            depth,
            max_candidates,
        )
    }

    /// Full multi-signal hybrid retrieval fusing `symbols_fts`, whole-file `files_fts`,
    /// in-file line-to-symbol density (`line_sym_hits`, `(symbol_id, raw_score, distinct_terms)`),
    /// exact identifiers, and capped PPR neighborhood expansion.
    pub fn retrieve_query_candidates_with_signals(
        &self,
        task: &str,
        fts_hits: &[(i64, f64)],
        file_fts_hits: &[(i64, f64)],
        line_sym_hits: &[(i64, f64, usize)],
        depth: usize,
        max_candidates: usize,
    ) -> (Vec<RankedSymbol>, Vec<String>, bool) {
        let tokens = tokenize_query(task);
        let task_words: Vec<&str> = task.split_whitespace().collect();
        let is_short_lookup = task_words.len() <= 4;
        let task_lower = task.to_ascii_lowercase();
        // Explicit test-search intent only: avoid false positives on substrings inside
        // `"pytest"`, `"unittest"`, `"conftest"`, `"latest"`, `"specific"`, `"inspect"`, `"respect"`.
        let mentions_test = task_words.iter().any(|w| {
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

        let is_file_test = |fid: i64| -> bool {
            self.files
                .get(&fid)
                .map(|f| {
                    let pl = f.path.to_ascii_lowercase();
                    f.is_test || pl.starts_with("testing/") || pl.contains("/testing/")
                })
                .unwrap_or(false)
        };
        let is_vendored_static = |path_l: &str| -> bool {
            path_l.contains("/static/")
                || path_l.contains("/vendor/")
                || path_l.contains("/_vendor/")
                || path_l.contains("/vendored/")
                || path_l.contains("/third_party/")
                || path_l.contains("/node_modules/")
                || (path_l.contains("/packages/") && path_l.ends_with(".py"))
                || path_l.contains("jquery")
                || path_l.ends_with(".min.js")
                || path_l.ends_with(".bundle.js")
        };
        let asks_static = task_lower.contains("static")
            || task_lower.contains("jquery")
            || task_lower.contains("vendor");

        // Normalize FTS5 scores over eligible production candidates when `!mentions_test`
        // so verbose test fixtures or vendored JS bundles never squash production BM25 scores.
        let max_fts = fts_hits
            .iter()
            .filter(|&&(sid, _)| {
                mentions_test
                    || self
                        .symbols
                        .get(&sid)
                        .map(|s| {
                            let pl = s.file_path.to_ascii_lowercase();
                            !s.is_test
                                && !is_file_test(s.file_id)
                                && (asks_static || !is_vendored_static(&pl))
                        })
                        .unwrap_or(false)
            })
            .map(|(_, s)| *s)
            .fold(0.0_f64, f64::max)
            .max(1e-9);
        let fts_norm: HashMap<i64, f64> = fts_hits
            .iter()
            .map(|&(sid, s)| (sid, (s / max_fts).clamp(0.0, 1.0)))
            .collect();

        let max_file_fts = file_fts_hits
            .iter()
            .filter(|&&(fid, _)| {
                mentions_test
                    || (!is_file_test(fid)
                        && self
                            .files
                            .get(&fid)
                            .map(|f| asks_static || !is_vendored_static(&f.path.to_ascii_lowercase()))
                            .unwrap_or(false))
            })
            .map(|(_, s)| *s)
            .fold(0.0_f64, f64::max)
            .max(1e-9);
        let file_fts_norm: HashMap<i64, f64> = file_fts_hits
            .iter()
            .map(|&(fid, s)| (fid, (s / max_file_fts).clamp(0.0, 1.0)))
            .collect();

        // Only treat a query term as an "exact code symbol hit" if the user typed an actual
        // code-shaped identifier (snake_case, camelCase, Type::method) OR a short <=4-word lookup.
        // Long natural-language questions containing plain English words like "challenge" or
        // "mutation" remain conceptual queries so the Adaptive `auto` Gate invokes Laya/Clef-Flash!
        // Generic structural/lifecycle method names that appear on nearly every class (`constructor`,
        // `init`, `default`, `new`, `render`, ...) should NOT receive the flat exact-symbol bonus on
        // multi-word prose queries like `"resolve constructor dependencies injector"`.
        let is_generic_query_ident = |w: &str| -> bool {
            matches!(
                w,
                "constructor"
                    | "init"
                    | "new"
                    | "default"
                    | "main"
                    | "render"
                    | "close"
                    | "destroy"
                    | "dispose"
                    | "setup"
                    | "teardown"
                    | "index"
                    | "value"
                    | "error"
                    | "options"
                    | "config"
            )
        };
        let code_shaped_words: HashSet<String> = task
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':' && c != '.')
            .map(|w| w.trim_matches('.'))
            .filter(|w| {
                let has_snake = w.contains('_');
                let has_colon = w.contains("::");
                let has_dot_member = w.contains('.')
                    && !w.ends_with(".py")
                    && !w.ends_with(".ts")
                    && !w.ends_with(".rs")
                    && !w.ends_with(".js")
                    && !w.ends_with(".go");
                let has_camel = w.chars().any(|c| c.is_ascii_lowercase())
                    && w.chars().skip(1).any(|c| c.is_ascii_uppercase());
                let short_plain = is_short_lookup
                    && w.len() >= 4
                    && (tokens.len() == 1 || !is_generic_query_ident(&w.to_ascii_lowercase()));
                has_snake || has_colon || has_dot_member || has_camel || short_plain
            })
            .map(canonical_ident)
            .filter(|w| w.len() >= 4)
            .collect();
        let dotted_code_words: HashSet<String> = task
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':' && c != '.')
            .map(|w| w.trim_matches('.').replace("::", ".").to_ascii_lowercase())
            .filter(|w| {
                w.contains('.')
                    && w.len() >= 5
                    && !w.ends_with(".py")
                    && !w.ends_with(".ts")
                    && !w.ends_with(".rs")
                    && !w.ends_with(".js")
                    && !w.ends_with(".go")
            })
            .collect();

        let asks_docs = task_lower.contains("readme")
            || task_lower.contains("doc")
            || task_lower.contains("guide")
            || task_lower.contains("architecture")
            || task_lower.contains("skill")
            || task_lower.contains("rule")
            || task_lower.contains("migration")
            || task_lower.contains("script");

        let mut sym_scores: HashMap<i64, f64> = HashMap::new();
        let mut sym_reasons: HashMap<i64, String> = HashMap::new();
        let mut file_seeds: HashMap<i64, f64> = HashMap::new();
        let mut has_exact_symbol_hit = false;

        // Compute true IDF (Inverse Document Frequency) across all symbols for query tokens
        // so rare domain terms (`idempotency`, `replay`, `freshness`) massively outweigh common
        // repo-wide words (`directory`, `server`, `http`).
        let total_syms = (self.symbols.len().max(1)) as f64;
        let has_short_token = tokens.iter().any(|t| t.len() < 3);

        let expand_zero_stripped = |parts: &mut crate::model::FastSet<String>| {
            let extras: Vec<String> = parts
                .iter()
                .filter(|t| t.len() >= 2 && t.starts_with('0') && t.bytes().all(|b| b.is_ascii_digit()))
                .filter_map(|t| {
                    let s = t.trim_start_matches('0');
                    if s.is_empty() { None } else { Some(s.to_string()) }
                })
                .collect();
            for e in extras {
                parts.insert(e);
            }
        };

        // Q5: Lowercase and tokenize each file path ONCE per file instead of once per symbol.
        let mut file_path_cache: crate::model::FastMap<
            i64,
            (String, crate::model::FastSet<String>),
        > = crate::model::FastMap::with_capacity_and_hasher(self.files.len(), Default::default());
        for (&fid, f) in &self.files {
            let pl = f.path.to_ascii_lowercase();
            let mut pp: crate::model::FastSet<String> =
                tokenize_identifier(&f.path).into_iter().collect();
            expand_zero_stripped(&mut pp);
            file_path_cache.insert(fid, (pl, pp));
        }
        let mut df_counts = vec![0usize; tokens.len()];
        for s in self.symbols.values() {
            let name_l = s.name.to_ascii_lowercase();
            let sig_l = s.signature.to_ascii_lowercase();
            let (path_l, path_parts_opt) = match file_path_cache.get(&s.file_id) {
                Some((pl, pp)) => (pl.as_str(), Some(pp)),
                None => ("", None),
            };
            let fallback_path_l;
            let path_l = if path_parts_opt.is_some() {
                path_l
            } else {
                fallback_path_l = s.file_path.to_ascii_lowercase();
                fallback_path_l.as_str()
            };
            let name_parts: Option<crate::model::FastSet<String>> = if has_short_token {
                Some(tokenize_identifier(&s.name).into_iter().collect())
            } else {
                None
            };
            let fallback_path_parts: Option<crate::model::FastSet<String>> =
                if has_short_token && path_parts_opt.is_none() {
                    Some(tokenize_identifier(&s.file_path).into_iter().collect())
                } else {
                    None
                };
            for (ti, tok) in tokens.iter().enumerate() {
                let hit = if tok.len() < 3 {
                    name_l == *tok
                        || name_parts
                            .as_ref()
                            .is_some_and(|np| np.contains(tok.as_str()))
                        || path_parts_opt
                            .or(fallback_path_parts.as_ref())
                            .is_some_and(|pp| pp.contains(tok.as_str()))
                } else {
                    name_l.contains(tok.as_str())
                        || path_l.contains(tok.as_str())
                        || sig_l.contains(tok.as_str())
                };
                if hit {
                    df_counts[ti] += 1;
                }
            }
        }
        // Q5: Precompute `(tok, idf, idf^1.35)` once per query token.
        let tok_weights: Vec<(&str, f64, f64)> = tokens
            .iter()
            .enumerate()
            .map(|(ti, t)| {
                let df = df_counts[ti] as f64;
                let idf = ((total_syms + 1.0) / (df + 1.0)).ln() + 1.0;
                (t.as_str(), idf, idf.powf(1.35))
            })
            .collect();

        let asks_scripts = task_lower.contains("script")
            || task_lower.contains("gate")
            || task_lower.contains(".ps1")
            || task_lower.contains("powershell")
            || task_lower.contains("bash")
            || task_lower.contains("shell");
        let asks_sql = task_lower.contains("migration")
            || task_lower.contains("sql")
            || task_lower.contains("schema")
            || task_lower.contains("table");
        let has_code_ident = task.split_whitespace().any(|raw_w| {
            let w = raw_w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
            w.contains('_')
                || (w.len() >= 3
                    && w.chars().skip(1).any(|c| c.is_ascii_uppercase())
                    && w.chars().any(|c| c.is_ascii_lowercase()))
        });
        let is_nl_sentence = tokens.len() >= 4 && !has_code_ident;
        let asks_consts_or_errors = task_lower.contains("const")
            || task_lower.contains("lifetime")
            || task_lower.contains("limit")
            || task_lower.contains("error")
            || task_lower.contains("variant");

        // Q5: Hoist query-invariant flags and token sets out of the per-symbol loop.
        let long_nl_query = tokens.len() >= 6;
        let task_lower_trimmed = task_lower.trim();
        let task_trimmed_canon = canonical_ident(task.trim());
        let raw_words_lower: crate::model::FastSet<&str> = task_lower
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty())
            .collect();
        let is_code_shaped_query = task.split_whitespace().any(|raw_w| {
            let w = raw_w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != ':' && c != '.');
            w.contains('_')
                || w.contains("::")
                || (w.chars().any(|c| c.is_ascii_lowercase())
                    && w.chars().skip(1).any(|c| c.is_ascii_uppercase()))
        });

        // Track the best production symbol per rare query token so a single huge file matching
        // generic terms never hides sibling subsystems (e.g. DB repository / correlation / errors).
        let mut best_sym_for_token: HashMap<&str, (i64, f64)> = HashMap::new();
        let mut file_top_scores: HashMap<i64, Vec<f64>> = HashMap::new();

        for s in self.symbols.values() {
            let name_l = s.name.to_ascii_lowercase();
            let sig_l = s.signature.to_ascii_lowercase();
            let qname_l = s.qualified_name.to_ascii_lowercase();
            let name_canon = canonical_ident(&s.name);
            let doc_l = if s.doc.is_empty() {
                String::new()
            } else {
                s.doc.to_ascii_lowercase()
            };
            let fallback_path;
            let (path_l, path_parts): (&str, &crate::model::FastSet<String>) =
                if let Some((pl, pp)) = file_path_cache.get(&s.file_id) {
                    (pl.as_str(), pp)
                } else {
                    let mut pp: crate::model::FastSet<String> =
                        tokenize_identifier(&s.file_path).into_iter().collect();
                    expand_zero_stripped(&mut pp);
                    fallback_path = (s.file_path.to_ascii_lowercase(), pp);
                    (fallback_path.0.as_str(), &fallback_path.1)
                };

            let mut score = 0.0;
            let mut matched_terms = 0usize;
            let mut exact_hit = false;
            let mut matched_toks: Vec<&str> = Vec::new();

            let qname_dot_l = qname_l.replace("::", ".");
            let is_nested_local_fn =
                s.kind == SymbolKind::Function && !s.exported && s.qualified_name.contains("::");
            let is_exact_whole_query_name =
                name_l == task_lower_trimmed || name_canon == task_trimmed_canon;
            if !dotted_code_words.is_empty() && dotted_code_words.contains(&qname_dot_l) {
                score += if long_nl_query { 55.0 } else { 140.0 };
                matched_terms += 2;
                exact_hit = true;
            } else if dotted_code_words.is_empty()
                && !is_nested_local_fn
                && name_canon.len() >= 5
                && (is_exact_whole_query_name
                    || (is_code_shaped_query && code_shaped_words.contains(&name_canon)))
            {
                score += if long_nl_query { 26.0 } else { 110.0 };
                matched_terms += 2;
                exact_hit = true;
            } else if dotted_code_words.is_empty()
                && name_canon.len() >= 5
                && code_shaped_words.contains(&name_canon)
                && (tokens.len() == 1 || !is_generic_query_ident(&name_l))
            {
                score += if long_nl_query { 26.0 } else { 65.0 };
                matched_terms += 2;
                exact_hit = true;
            } else if qname_l.len() >= 6
                && (qname_l.contains("::") || qname_l.contains('.') || qname_l.contains('_'))
                && (task_lower.contains(&qname_l) || task_lower.contains(&qname_dot_l))
            {
                score += if long_nl_query { 24.0 } else { 65.0 };
                matched_terms += 2;
                exact_hit = true;
            } else if is_short_lookup
                && dotted_code_words.is_empty()
                && name_l.len() >= 4
                && raw_words_lower.contains(name_l.as_str())
                && (tokens.len() == 1 || !is_generic_query_ident(&name_l))
            {
                score += 48.0;
                matched_terms += 2;
                exact_hit = true;
            }

            let mut name_parts: crate::model::FastSet<String> =
                tokenize_identifier(&s.name).into_iter().collect();
            expand_zero_stripped(&mut name_parts);

            let mut path_matched_terms = 0usize;
            let mut name_matched_any = false;
            for &(tok, _, w) in &tok_weights {
                let mut hit_this_tok = false;

                if name_l == tok {
                    let mult = if tokens.len() >= 2 && name_l == "constructor" {
                        0.45
                    } else {
                        3.2
                    };
                    score += mult * w;
                    hit_this_tok = true;
                    if name_l != "constructor" {
                        name_matched_any = true;
                    }
                } else if name_parts.contains(tok) {
                    score += 2.2 * w;
                    hit_this_tok = true;
                    name_matched_any = true;
                } else if tok.len() >= 3 && name_l.contains(tok) {
                    score += 1.2 * w;
                    hit_this_tok = true;
                    name_matched_any = true;
                }

                if path_parts.contains(tok) {
                    score += 0.65 * w;
                    path_matched_terms += 1;
                    hit_this_tok = true;
                } else if tok.len() >= 3 && path_l.contains(tok) {
                    score += 0.25 * w;
                }

                if tok.len() >= 3 && sig_l.contains(tok) {
                    score += 0.75 * w;
                    hit_this_tok = true;
                }
                if tok.len() >= 3 && !doc_l.is_empty() && doc_l.contains(tok) {
                    score += 0.65 * w;
                    hit_this_tok = true;
                }
                if hit_this_tok {
                    matched_terms += 1;
                    matched_toks.push(tok);
                }
            }
            if name_matched_any && name_l != "constructor" {
                if let Some((owner, _)) = s.qualified_name.rsplit_once_cc() {
                    let qname_owner_parts: crate::model::FastSet<String> =
                        tokenize_identifier(owner).into_iter().collect();
                    if !qname_owner_parts.is_empty() {
                        for &(tok, _, w) in &tok_weights {
                            if qname_owner_parts.contains(tok) && !name_parts.contains(tok) {
                                score += 1.1 * w;
                                if !matched_toks.contains(&tok) {
                                    matched_terms += 1;
                                    matched_toks.push(tok);
                                }
                            }
                        }
                    }
                }
            }
            // Multi-token path/filename boost (`scripts/check-backup.ps1` for "check-backup gate script",
            // `migrations/042_exact_border.sql` for "migration 42 exact border")
            if path_matched_terms >= 2 {
                score += 18.0 * (path_matched_terms as f64);
            }

            // Fuse SQLite FTS5 BM25 (Porter-stemmed metadata + symbol body search)
            let fts_val = fts_norm.get(&s.id).copied().unwrap_or(0.0);
            if fts_val > 0.0 {
                // When the query has multiple domain tokens and this symbol matched ZERO tokens
                // in its name/path/signature/doc (body-only FTS coincidence), dampen weak hits
                // so multi-term symbol matches decisively win over incidental body mentions.
                let fts_weight = if tokens.len() >= 2 && matched_terms == 0 && fts_val < 0.70 {
                    18.0
                } else {
                    36.0
                };
                score += fts_weight * fts_val;
            }

            if score > 0.0 {
                if s.exported {
                    score *= 1.05;
                }
                if s.kind == SymbolKind::Function && !s.exported && s.qualified_name.contains("::") {
                    // Nested local helpers/closures inside another function or method
                    // (e.g. `DigestAuth::_build_auth_header::digest`) shouldn't outrank top-level
                    // exported classes/methods (`DigestAuth`) for concept queries.
                    score *= 0.55;
                }
                if s.signature.starts_with("@type_checking ") {
                    // `if TYPE_CHECKING:` method stubs shouldn't outrank real runtime methods.
                    score *= 0.45;
                }
                if s.kind == SymbolKind::Heading {
                    score *= if asks_docs { 0.85 } else { 0.22 };
                }
                if let Some(f) = self.files.get(&s.file_id) {
                    if asks_scripts
                        && matches!(
                            f.language,
                            crate::model::Language::PowerShell | crate::model::Language::Shell
                        )
                    {
                        score *= 1.55;
                    }
                    if asks_sql && f.language == crate::model::Language::Sql {
                        score *= 1.55;
                    } else if !asks_sql && is_nl_sentence && f.language == crate::model::Language::Sql {
                        score *= 0.42;
                    }
                }
                if (matches!(s.kind, SymbolKind::Constant) || s.kind.is_non_callable_member())
                    && !asks_consts_or_errors
                    && fts_val < 0.65
                {
                    score *= 0.65;
                }
                // Dampen generic base error/exception classes and tiny generic utility helpers/constructors
                // when the query has >= 3 domain terms so PageRank/body matches don't push `RuntimeException`,
                // `isNil`, or `Failure::new` ahead of specific domain symbols.
                if (matches!(
                    s.name.as_str(),
                    "RuntimeException"
                        | "Exception"
                        | "Error"
                        | "BaseException"
                        | "HttpException"
                        | "new"
                        | "default"
                        | "from"
                        | "into"
                        | "isNil"
                        | "isUndefined"
                        | "isString"
                        | "isObject"
                        | "isFunction"
                        | "isEmpty"
                        | "isSymbol"
                )) && tokens.len() >= 3
                    && !exact_hit
                {
                    score *= 0.30;
                }
                let is_test = s.is_test
                    || self
                        .files
                        .get(&s.file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false)
                    || path_l.starts_with("testing/")
                    || path_l.contains("/testing/");
                if is_test && !mentions_test {
                    score *= 0.08;
                }
                if !asks_static && is_vendored_static(&path_l) {
                    score *= 0.12;
                }
                if matched_terms >= 2 {
                    score *= 1.0 + (1.0 + matched_terms.min(8) as f64).ln() * 0.32;
                }
                if exact_hit && s.kind != SymbolKind::Heading && !is_test {
                    has_exact_symbol_hit = true;
                }
                if (!is_test || mentions_test) && s.kind != SymbolKind::Heading {
                    for &mt in &matched_toks {
                        best_sym_for_token
                            .entry(mt)
                            .and_modify(|prev| {
                                // Equal scores: content order, not symbol-map iteration order.
                                if score > prev.1
                                    || (score == prev.1
                                        && self.sym_content_cmp(s.id, prev.0)
                                            == std::cmp::Ordering::Less)
                                {
                                    *prev = (s.id, score);
                                }
                            })
                            .or_insert((s.id, score));
                    }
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
                file_top_scores.entry(s.file_id).or_default().push(score);
            }
        }

        // 1a. Fuse exact in-file line-to-symbol hit density (`line_sym_hits`) for top `files_fts` files!
        //     Maps whole-file matches directly onto the exact enclosing function/method whose lines
        //     actually contain the query terms & hyphenated phrases, lifting Function Recall@5 and
        //     rewarding files where multiple query terms cluster inside a single function.
        if !line_sym_hits.is_empty() {
            let mut per_file_max: HashMap<i64, f64> = HashMap::new();
            for &(sid, raw, _) in line_sym_hits {
                if let Some(s) = self.symbols.get(&sid) {
                    per_file_max
                        .entry(s.file_id)
                        .and_modify(|m| {
                            if raw > *m {
                                *m = raw;
                            }
                        })
                        .or_insert(raw);
                }
            }
            for &(sid, raw, distinct_terms) in line_sym_hits {
                let Some(s) = self.symbols.get(&sid) else {
                    continue;
                };
                if !mentions_test && (s.is_test || is_file_test(s.file_id)) {
                    continue;
                }
                let fval = file_fts_norm.get(&s.file_id).copied().unwrap_or(0.0);
                if fval <= 0.05 {
                    continue;
                }
                let fmax = per_file_max.get(&s.file_id).copied().unwrap_or(1.0).max(1e-9);
                let local_norm = (raw / fmax).clamp(0.0, 1.0);
                // Reward exact in-function term clustering (`>= 2` distinct terms inside one function)
                let cluster_bonus = if distinct_terms >= 3 {
                    12.0
                } else if distinct_terms == 2 {
                    6.0
                } else {
                    0.0
                };
                let add = (34.0 * local_norm + cluster_bonus) * fval;
                *sym_scores.entry(sid).or_insert(0.0) += add;
                sym_reasons
                    .entry(sid)
                    .or_insert_with(|| "line_body_match".to_string());
                file_top_scores.entry(s.file_id).or_default().push(add);
            }
        }

        // 1b. Fuse whole-file Okapi BM25 (`files_fts`) into symbol ranking and file PageRank seeds!
        //     Boosts the top 2 highest-scoring symbols inside top-ranked BM25 files (preserving exact
        //     function-level localization), and seeds the best symbol of any high-BM25 file that had
        //     zero symbol-level hits (e.g. module-level code or beyond body_snippet cap).
        if !file_fts_norm.is_empty() {
            let mut syms_per_file: HashMap<i64, Vec<(i64, f64)>> = HashMap::new();
            for (&sid, &sc) in &sym_scores {
                if let Some(s) = self.symbols.get(&sid) {
                    syms_per_file.entry(s.file_id).or_default().push((sid, sc));
                }
            }
            for (&fid, &fval) in &file_fts_norm {
                if fval <= 0.05 {
                    continue;
                }
                if !mentions_test && is_file_test(fid) {
                    continue;
                }
                let Some(frec) = self.files.get(&fid) else {
                    continue;
                };
                let fp_l = frec.path.to_ascii_lowercase();
                if !asks_static && is_vendored_static(&fp_l) {
                    continue;
                }
                // Dampen markdown docs unless asked for docs, and dampen SQL migration files on
                // natural-language code questions (`"where are unused images deleted at launch"`)
                // while keeping exact SQL column/identifier lookups (`"border_hex"`) at full strength!
                let file_w = if frec.language == crate::model::Language::Markdown && !asks_docs {
                    0.20
                } else if frec.language == crate::model::Language::Sql
                    && !asks_sql
                    && is_nl_sentence
                {
                    0.35
                } else {
                    1.0
                };
                let boost = 58.0 * fval * file_w;

                if let Some(list) = syms_per_file.get_mut(&fid) {
                    list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
                    for (rank_idx, &(sid, _)) in list.iter().enumerate() {
                        let mult = match rank_idx {
                            0 => 1.0,
                            1 => 0.68,
                            _ => 0.20,
                        };
                        if let Some(sc) = sym_scores.get_mut(&sid) {
                            *sc += boost * mult;
                        }
                    }
                    file_top_scores.entry(fid).or_default().push(boost);
                } else if fval >= 0.25 {
                    // File matched strongly in whole-file BM25 but had 0 symbol hits:
                    // pick its best non-test callable/type symbol so the file still surfaces!
                    if let Some(sids) = self.symbols_by_file.get(&fid) {
                        let best_sid = sids
                            .iter()
                            .filter_map(|sid| self.symbols.get(sid))
                            .filter(|s| mentions_test || !s.is_test)
                            .max_by_key(|s| {
                                let kind_prio: usize = match s.kind {
                                    SymbolKind::Function | SymbolKind::Method => 3,
                                    SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface => 2,
                                    SymbolKind::Module => 2,
                                    _ => 1,
                                };
                                let span = s.end_line.saturating_sub(s.start_line);
                                (kind_prio, s.exported as usize, span.min(200))
                            })
                            .map(|s| s.id);
                        if let Some(sid) = best_sid {
                            let seed_sc = boost * 0.94;
                            sym_scores.insert(sid, seed_sc);
                            sym_reasons.insert(sid, "fts5_file_match".to_string());
                            file_top_scores.entry(fid).or_default().push(seed_sc);
                        }
                    }
                }
            }
        }

        // Prevent a single large file with 15+ matching helpers from dominating PageRank teleportation:
        // aggregate only each file's top-2 symbol scores (`best + 0.35 * second_best`).
        for (fid, mut scs) in file_top_scores {
            scs.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let agg = scs[0] + scs.get(1).copied().unwrap_or(0.0) * 0.35;
            file_seeds.insert(fid, agg);
        }

        // 2. Personalized PageRank as a MULTIPLICATIVE tie-breaker (never lets unrelated hubs like
        //    `Failure::new` jump ahead of actual query matches!).
        //    When `file_seeds` is empty (ZERO lexical or FTS5 matches), DO NOT hallucinate unrelated
        //    PageRank hub files — return empty candidates so the caller gets an honest "no matches"
        //    diagnostic instead of misleading unrelated code.
        if file_seeds.is_empty() {
            return (Vec::new(), Vec::new(), false);
        }

        let pr = self.file_pagerank(Some(&file_seeds), 0.85, 20);
        {
            for (&sid, sc) in sym_scores.iter_mut() {
                if let Some(s) = self.symbols.get(&sid) {
                    let pr_val = pr.get(&s.file_id).copied().unwrap_or(0.0);
                    *sc *= 1.0 + 0.22 * pr_val;
                }
            }
            // Multi-hit file coherence boost: when two files define the same exact symbol name
            // (e.g. `fields/related.py:resolve_relation` vs `migrations/utils.py:resolve_relation`),
            // prefer the file that also matched other query symbols (`lazy_related_operation`).
            let mut strong_hits_per_file: HashMap<i64, usize> = HashMap::new();
            for (&sid, &sc) in &sym_scores {
                if sc >= 10.0 {
                    if let Some(s) = self.symbols.get(&sid) {
                        *strong_hits_per_file.entry(s.file_id).or_insert(0) += 1;
                    }
                }
            }
            for (&sid, sc) in sym_scores.iter_mut() {
                let is_exact = sym_reasons
                    .get(&sid)
                    .map(|r| r == "exact_symbol")
                    .unwrap_or(false);
                if is_exact {
                    if let Some(s) = self.symbols.get(&sid) {
                        if *strong_hits_per_file.get(&s.file_id).unwrap_or(&0) >= 2 {
                            *sc *= 1.18;
                        }
                    }
                }
            }
        }

        let is_ppr_noise = |sym: &Symbol| -> bool {
            matches!(
                sym.name.as_str(),
                "RuntimeException"
                    | "Exception"
                    | "Error"
                    | "BaseException"
                    | "HttpException"
                    | "new"
                    | "default"
                    | "from"
                    | "into"
                    | "clone"
                    | "fmt"
                    | "drop"
                    | "isNil"
                    | "isUndefined"
                    | "isString"
                    | "isObject"
                    | "isFunction"
                    | "isEmpty"
                    | "isSymbol"
            )
        };

        // 3. Graph Neighborhood Expansion (1..=depth hops from file-diversified seed symbols + rare-token coverage)
        let mut all_seeds: Vec<(i64, f64)> = sym_scores.iter().map(|(&k, &v)| (k, v)).collect();
        all_seeds.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| self.sym_content_cmp(a.0, b.0)));
        let mut seed_list: Vec<(i64, f64)> = Vec::new();
        let mut seed_seen: HashSet<i64> = HashSet::new();
        let mut seed_per_file: HashMap<i64, usize> = HashMap::new();
        for (sid, sc) in &all_seeds {
            if seed_list.len() >= 10 {
                break;
            }
            if let Some(sym) = self.symbols.get(sid) {
                let cnt = seed_per_file.entry(sym.file_id).or_insert(0);
                if *cnt >= 2 {
                    continue;
                }
                *cnt += 1;
                seed_seen.insert(*sid);
                seed_list.push((*sid, *sc));
            }
        }
        // For multi-subsystem conceptual queries (>= 4 tokens), promote the top production hit of each
        // rare query token into the seed set and apply a gentle coverage floor so distinct subsystems
        // (e.g. DB repository, correlation, error enums) are never drowned out by one large file.
        let mut rare_coverage_sids: HashSet<i64> = HashSet::new();
        if tokens.len() >= 4 && !all_seeds.is_empty() {
            let top_raw = all_seeds[0].1;
            let mut sorted_toks: Vec<(&str, f64)> =
                tok_weights.iter().map(|&(t, idf, _)| (t, idf)).collect();
            sorted_toks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
            for (tok, idf) in sorted_toks.into_iter().take(6) {
                if tok.len() < 5 || idf < 2.2 {
                    continue;
                }
                if let Some(&(sid, raw_sc)) = best_sym_for_token.get(tok) {
                    let sym_opt = self.symbols.get(&sid);
                    let is_noise = sym_opt.map(|s| is_ppr_noise(s)).unwrap_or(true);
                    let in_name = sym_opt
                        .map(|s| s.name.to_ascii_lowercase().contains(tok))
                        .unwrap_or(false);
                    let min_ratio = if in_name { 0.14 } else { 0.25 };
                    if !is_noise && raw_sc >= top_raw * min_ratio {
                        rare_coverage_sids.insert(sid);
                        if seed_seen.insert(sid) && seed_list.len() < 14 {
                            seed_list.push((sid, raw_sc.max(top_raw * 0.55)));
                        }
                    }
                }
            }
        }

        let pre_ppr_max = sym_scores
            .values()
            .copied()
            .fold(0.0_f64, f64::max)
            .max(1e-9);
        let mut ppr_added: HashMap<i64, f64> = HashMap::new();
        let ppr_cap = pre_ppr_max * 0.32;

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

                let src_is_test = src_sym.is_test
                    || self
                        .files
                        .get(&src_sym.file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false);

                if let Some(eidxs) = self.sym_out.get(&sid) {
                    for &eidx in eidxs {
                        let e = &self.edges[eidx];
                        if e.kind == EdgeKind::TestOf && !mentions_test {
                            continue;
                        }
                        if let Some(dst_sid) = e.dst_symbol_id {
                            if let Some(dst_sym) = self.symbols.get(&dst_sid) {
                                let dst_fp_l = dst_sym.file_path.to_ascii_lowercase();
                                let dst_is_test = dst_sym.is_test
                                    || self
                                        .files
                                        .get(&dst_sym.file_id)
                                        .map(|f| f.is_test)
                                        .unwrap_or(false)
                                    || dst_fp_l.starts_with("testing/")
                                    || dst_fp_l.contains("/testing/");
                                if dst_is_test && !mentions_test {
                                    continue;
                                }
                                // Never let PPR bounce generic constructors (`Failure::new`) or base
                                // exceptions (`Inherits -> RuntimeException`) back into top results!
                                if is_ppr_noise(dst_sym)
                                    && sym_reasons.get(&dst_sid).map(|r| r.as_str()) != Some("exact_symbol")
                                {
                                    continue;
                                }
                                let cross_factor = if dst_sym.file_id != src_sym.file_id {
                                    0.72
                                } else {
                                    0.38
                                };
                                let contrib = seed_score * decay * e.weight * cross_factor;
                                *next_frontier.entry(dst_sid).or_insert(0.0) += contrib;
                                let prev_added = ppr_added.get(&dst_sid).copied().unwrap_or(0.0);
                                let room = (ppr_cap - prev_added).max(0.0);
                                let eff = contrib.min(room);
                                if eff > 0.0 {
                                    *ppr_added.entry(dst_sid).or_insert(0.0) += eff;
                                    *sym_scores.entry(dst_sid).or_insert(0.0) += eff;
                                }
                                sym_reasons.entry(dst_sid).or_insert_with(|| {
                                    format!("hop{}_callee_of:{}", hop, src_sym.name)
                                });
                                if e.kind != EdgeKind::TestOf
                                    && (mentions_test || (!src_is_test && !dst_is_test))
                                {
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
                }

                if let Some(eidxs) = self.sym_in.get(&sid) {
                    if eidxs.len() <= 35 {
                        for &eidx in eidxs {
                            let e = &self.edges[eidx];
                            if e.kind == EdgeKind::TestOf && !mentions_test {
                                continue;
                            }
                            if let Some(caller_sid) = e.src_symbol_id {
                                if let Some(caller_sym) = self.symbols.get(&caller_sid) {
                                    let is_test = caller_sym.is_test
                                        || self
                                            .files
                                            .get(&caller_sym.file_id)
                                            .map(|f| f.is_test)
                                            .unwrap_or(false);
                                    // Never let test callers pollute non-test conceptual/design queries!
                                    if is_test && !mentions_test {
                                        continue;
                                    }
                                    let cross_factor = if caller_sym.file_id != src_sym.file_id {
                                        0.72
                                    } else {
                                        0.38
                                    };
                                    let contrib = seed_score * decay * e.weight * cross_factor;
                                    *next_frontier.entry(caller_sid).or_insert(0.0) += contrib;
                                    let prev_added = ppr_added.get(&caller_sid).copied().unwrap_or(0.0);
                                    let room = (ppr_cap - prev_added).max(0.0);
                                    let eff = contrib.min(room);
                                    if eff > 0.0 {
                                        *ppr_added.entry(caller_sid).or_insert(0.0) += eff;
                                        *sym_scores.entry(caller_sid).or_insert(0.0) += eff;
                                    }
                                    sym_reasons.entry(caller_sid).or_insert_with(|| {
                                        format!("hop{}_caller_of:{}", hop, src_sym.name)
                                    });
                                    if e.kind != EdgeKind::TestOf
                                        && (mentions_test || (!is_test && !src_is_test))
                                    {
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
            nf_vec.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| self.sym_content_cmp(a.0, b.0)));
            // Diversify PPR frontier (<= 2 nodes per file) so expansion crosses crate/file boundaries
            let mut nf_diverse: Vec<(i64, f64)> = Vec::new();
            let mut nf_per_file: HashMap<i64, usize> = HashMap::new();
            for (sid, sc) in nf_vec {
                if nf_diverse.len() >= 12 {
                    break;
                }
                if let Some(sym) = self.symbols.get(&sid) {
                    let cnt = nf_per_file.entry(sym.file_id).or_insert(0);
                    if *cnt >= 2 {
                        continue;
                    }
                    *cnt += 1;
                    nf_diverse.push((sid, sc));
                }
            }
            frontier = nf_diverse;
            if frontier.is_empty() {
                break;
            }
        }

        // Apply gentle rare-token coverage floor (0.56 * max_raw) to distinct-subsystem rare-token winners
        // BEFORE per-file decay so every major concept in a multi-subsystem query surfaces in top results.
        let pre_max = sym_scores
            .values()
            .copied()
            .fold(0.0_f64, f64::max)
            .max(1e-9);
        for sid in &rare_coverage_sids {
            if let Some(sc) = sym_scores.get_mut(sid) {
                let floor = pre_max * 0.56;
                if *sc < floor {
                    *sc = floor;
                }
            }
        }

        // Diminish repeated non-exact hits within the same file (1st: 1.00, 2nd: 0.90, 3rd: 0.60, 4th+: 0.40)
        // so one huge file never monopolizes slots #1-#6 and hides sibling subsystems.
        let mut by_file_order: Vec<(i64, f64)> = sym_scores.iter().map(|(&k, &v)| (k, v)).collect();
        by_file_order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| self.sym_content_cmp(a.0, b.0)));
        let mut seen_in_file: HashMap<i64, usize> = HashMap::new();
        for (sid, _) in by_file_order {
            if let Some(sym) = self.symbols.get(&sid) {
                let is_exact = sym_reasons
                    .get(&sid)
                    .map(|r| r == "exact_symbol")
                    .unwrap_or(false);
                if is_exact {
                    continue;
                }
                let rank_in_file = *seen_in_file.entry(sym.file_id).or_insert(0);
                *seen_in_file.get_mut(&sym.file_id).unwrap() += 1;
                let decay = match rank_in_file {
                    0 => 1.0,
                    1 => 0.90,
                    2 => 0.60,
                    _ => 0.40,
                };
                if decay < 1.0 {
                    if let Some(sc) = sym_scores.get_mut(&sid) {
                        *sc *= decay;
                    }
                }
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

        // When the query does not ask about tests and production matches exist, exclude test symbols
        // completely so `tests/*` and `testing/*` fixtures never crowd out production code in `<symbol>` or `<related_symbols>`.
        if !mentions_test {
            let is_test_or_testing = |r: &RankedSymbol| {
                let fp_l = r.symbol.file_path.to_ascii_lowercase();
                r.symbol.is_test
                    || self
                        .files
                        .get(&r.symbol.file_id)
                        .map(|f| f.is_test)
                        .unwrap_or(false)
                    || fp_l.starts_with("testing/")
                    || fp_l.contains("/testing/")
            };
            let has_prod = ranked.iter().any(|r| !is_test_or_testing(r));
            if has_prod {
                ranked.retain(|r| !is_test_or_testing(r));
            }
        }

        ranked.sort_by(|a, b| {
            b.structural_score
                .partial_cmp(&a.structural_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
                .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
                .then_with(|| a.symbol.qualified_name.cmp(&b.symbol.qualified_name))
                .then_with(|| a.symbol.id.cmp(&b.symbol.id))
        });
        ranked.truncate(max_candidates);

        (ranked, call_paths, has_exact_symbol_hit)
    }

    /// Split a `path:symbol` spec at the first single `:` (never splitting inside `::` and
    /// skipping Windows drive prefixes like `C:\...`), so `tsdb/compact.go:LeveledCompactor::Plan`
    /// cleanly splits into `("tsdb/compact.go", "LeveledCompactor::Plan")`.
    pub fn split_path_and_sym(q: &str) -> Option<(&str, &str)> {
        let bytes = q.as_bytes();
        for i in 0..bytes.len() {
            if bytes[i] == b':' {
                let prev_colon = i > 0 && bytes[i - 1] == b':';
                let next_colon = i + 1 < bytes.len() && bytes[i + 1] == b':';
                if prev_colon || next_colon {
                    continue;
                }
                // Skip Windows drive letter prefix (`C:\...` or `C:/...`)
                if i == 1 && bytes[0].is_ascii_alphabetic() {
                    continue;
                }
                let left = &q[..i];
                let right = &q[i + 1..];
                if !right.is_empty() && (left.contains('/') || left.contains('\\') || left.contains('.')) {
                    return Some((left, right));
                }
            }
        }
        None
    }

    /// Find matching target symbols for `ripgraph impact` and `ripgraph slice`.
    pub fn find_target_symbols(&self, query: &str) -> Vec<Symbol> {
        let q = query.trim();
        let q_lower = q.to_ascii_lowercase();

        let (path_filter, orig_sym_query, sym_query) = if let Some((left, right)) = Self::split_path_and_sym(q) {
            (
                Some(left.replace('\\', "/").to_ascii_lowercase()),
                right.to_string(),
                right.to_ascii_lowercase(),
            )
        } else {
            (None, q.to_string(), q_lower.clone())
        };

        // Support `path:line` / `path:Lline` / `path:start-end` (e.g. `httpx/_models.py:607`)
        // so `impact` and `path` can target setters, overloads, or any symbol directly by line number.
        if let Some(ref pf) = path_filter {
            let line_str = orig_sym_query
                .trim()
                .trim_start_matches(['L', 'l'])
                .split('-')
                .next()
                .unwrap_or("");
            if !line_str.is_empty() && line_str.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(target_line) = line_str.parse::<usize>() {
                    let mut line_hits: Vec<(u8, usize, usize, usize, &Symbol)> = Vec::new();
                    for s in self.symbols.values() {
                        let fp_l = s.file_path.to_ascii_lowercase();
                        let path_tier: u8 = if fp_l == *pf {
                            0
                        } else if fp_l.ends_with(&format!("/{}", pf)) {
                            1
                        } else if fp_l.contains(pf) {
                            2
                        } else {
                            continue;
                        };
                        if s.start_line <= target_line && target_line <= s.end_line {
                            let span = s.end_line.saturating_sub(s.start_line);
                            let dist = target_line.saturating_sub(s.start_line);
                            line_hits.push((path_tier, s.file_path.len(), span, dist, s));
                        }
                    }
                    if !line_hits.is_empty() {
                        // Prefer full path match over suffix match over substring match, then
                        // shortest matching path, then narrowest enclosing symbol (method over class).
                        line_hits.sort_by(|a, b| {
                            a.0.cmp(&b.0)
                                .then_with(|| a.1.cmp(&b.1))
                                .then_with(|| a.2.cmp(&b.2))
                                .then_with(|| a.3.cmp(&b.3))
                                .then_with(|| a.4.file_path.cmp(&b.4.file_path))
                                .then_with(|| a.4.qualified_name.cmp(&b.4.qualified_name))
                                .then_with(|| a.4.signature.cmp(&b.4.signature))
                                .then_with(|| a.4.id.cmp(&b.4.id))
                        });
                        // Several symbols start on the queried line (a C# record's positional
                        // properties, a Kotlin `data class X(val a: A)`): the declaration that
                        // encloses the others is what the line names.
                        let best_file = line_hits[0].4.file_path.clone();
                        let starts_here: Vec<usize> = (0..line_hits.len())
                            .filter(|&i| line_hits[i].4.file_path == best_file && line_hits[i].4.start_line == target_line)
                            .collect();
                        if starts_here.len() >= 2 {
                            let encloses_all = starts_here.iter().copied().find(|&i| {
                                let o = line_hits[i].4;
                                starts_here.iter().all(|&j| {
                                    let m = line_hits[j].4;
                                    o.start_line <= m.start_line && m.end_line <= o.end_line
                                })
                            });
                            if let Some(i) = encloses_all.filter(|&i| i != 0) {
                                let hit = line_hits.remove(i);
                                line_hits.insert(0, hit);
                            }
                        }
                        return line_hits.into_iter().map(|(_, _, _, _, s)| s.clone()).collect();
                    }
                }
            }
        }
        let orig_sym_query_norm = orig_sym_query.replace("::", ".");
        let sym_query_norm = sym_query.replace("::", ".");
        let sym_query_canon = canonical_ident(&sym_query_norm);
        // Optional `mod::fn` lookup (`coop::budget` -> file stem or parent dir `coop` + symbol `budget`)
        let mod_leaf_query: Option<(&str, &str)> = if path_filter.is_none() {
            sym_query_norm
                .rsplit_once('.')
                .filter(|(m, l)| m.len() >= 2 && !l.is_empty())
        } else {
            None
        };

        let mut scored: Vec<(i32, usize, usize, usize, &Symbol)> = Vec::new();
        for s in self.symbols.values() {
            if let Some(ref pf) = path_filter {
                if !s.file_path.to_ascii_lowercase().contains(pf) {
                    continue;
                }
            }
            let name_l = s.name.to_ascii_lowercase();
            let qname_l = s.qualified_name.to_ascii_lowercase();
            let qname_norm = qname_l.replace("::", ".");
            let qname_orig_norm = s.qualified_name.replace("::", ".");
            let name_canon = canonical_ident(&s.name);
            let fp_lower_pre = s.file_path.to_ascii_lowercase();
            let mod_path_match = mod_leaf_query.map(|(mod_part, leaf)| {
                if name_l != leaf && qname_norm != leaf {
                    return false;
                }
                let mod_seg = mod_part.rsplit('.').next().unwrap_or(mod_part);
                let file_stem = fp_lower_pre
                    .rsplit('/')
                    .next()
                    .unwrap_or(&fp_lower_pre)
                    .split('.')
                    .next()
                    .unwrap_or("");
                let parent_dir = fp_lower_pre
                    .rsplit_once('/')
                    .map(|(d, _)| d.rsplit('/').next().unwrap_or(d))
                    .unwrap_or("");
                file_stem == mod_seg || (file_stem == "mod" && parent_dir == mod_seg) || parent_dir == mod_seg
            }).unwrap_or(false);
            let mut rank = if qname_norm == sym_query_norm {
                100
            } else if name_l == sym_query_norm {
                90
            } else if mod_path_match {
                88
            } else if qname_norm.ends_with(&format!(".{}", sym_query_norm)) {
                85
            } else if sym_query_canon.len() >= 4 && name_canon == sym_query_canon {
                82
            } else if name_l.contains(&sym_query_norm) || qname_norm.contains(&sym_query_norm) {
                50
            } else {
                continue;
            };

            // Exact-case preference so `Atomic` resolves to `class Atomic` rather than `def atomic`
            if s.name == orig_sym_query || qname_orig_norm == orig_sym_query_norm {
                rank += 15;
            }
            // Exact path filter preference so `packages/sdk/src/index.ts:foo` always beats
            // `_migration/packages/sdk/src/index.ts:foo` (which only matches as a suffix/substring).
            if let Some(ref pf) = path_filter {
                if fp_lower_pre == *pf {
                    rank += 40;
                } else if fp_lower_pre.ends_with(&format!("/{}", pf)) {
                    rank += 15;
                }
            }

            // Bare lookups should not let an outline-only binding mask a callable.
            if path_filter.is_none() && s.kind.is_non_callable_member() && !sym_query_norm.contains('.') {
                rank -= 12;
            }
            if s.exported {
                rank += 5;
            }
            if s.signature.starts_with("@property ") {
                rank += 6;
            } else if s.signature.starts_with("@setter ") {
                rank -= 4;
            }
            if crate::model::is_nested_sig(&s.signature) {
                rank -= 12;
            }
            if s.kind == SymbolKind::TypeAlias {
                rank -= 8;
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
            // Penalize static frontend assets (`/static/`, `/assets/`, `/vendor/`, `.min.js`) so backend
            // core methods (`django/apps/registry.py:Apps::populate`) always beat bundled JS (`prepopulate.js`).
            let fp_lower = s.file_path.to_ascii_lowercase();
            if fp_lower.contains("/static/")
                || fp_lower.starts_with("static/")
                || fp_lower.contains("/assets/")
                || fp_lower.contains("/vendor/")
                || fp_lower.ends_with(".min.js")
                || fp_lower.ends_with(".bundle.js")
            {
                rank -= 22;
            }
            if fp_lower.ends_with(".d.ts")
                || fp_lower.ends_with(".d.mts")
                || fp_lower.ends_with(".d.cts")
            {
                rank -= 18;
            }
            let mut prod_in_deg = 0usize;
            let mut total_in_deg = 0usize;
            if let Some(in_edges) = self.sym_in.get(&s.id) {
                total_in_deg = in_edges.len();
                for &eidx in in_edges {
                    let e = &self.edges[eidx];
                    if !matches!(e.kind, EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits) {
                        continue;
                    }
                    let src_is_test = e
                        .src_symbol_id
                        .and_then(|sid| self.symbols.get(&sid))
                        .map(|sym| sym.is_test)
                        .unwrap_or(false)
                        || self
                            .files
                            .get(&e.src_file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !src_is_test {
                        prod_in_deg += 1;
                    }
                }
            }
            let prod_file_in = self
                .file_in
                .get(&s.file_id)
                .map(|v| {
                    v.iter()
                        .filter(|&&eidx| {
                            let e = &self.edges[eidx];
                            matches!(
                                e.kind,
                                EdgeKind::Imports | EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                            )
                                && !self
                                    .files
                                    .get(&e.src_file_id)
                                    .map(|f| f.is_test)
                                    .unwrap_or(false)
                        })
                        .count()
                })
                .unwrap_or(0);
            scored.push((rank, prod_in_deg, prod_file_in, total_in_deg, s));
        }
        // A bare name means a function, method or type when one has it: a field, property or
        // variable of that name (`$env` on some class) then ranks below all of them, tests included.
        if path_filter.is_none() && !sym_query_norm.contains('.') {
            let named_callable = scored.iter().any(|e| {
                e.4.kind.is_callable_or_type() && e.4.name.eq_ignore_ascii_case(&sym_query_norm)
            });
            if named_callable {
                for e in scored.iter_mut().filter(|e| e.4.kind.is_non_callable_member()) {
                    e.0 -= 60;
                }
            }
        }

        let has_path_filter = path_filter.is_some();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.4.name.len().cmp(&b.4.name.len()))
                .then_with(|| {
                    if has_path_filter {
                        a.4.file_path.len().cmp(&b.4.file_path.len())
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.4.file_path.cmp(&b.4.file_path))
                .then_with(|| a.4.start_line.cmp(&b.4.start_line))
                .then_with(|| a.4.qualified_name.cmp(&b.4.qualified_name))
                .then_with(|| a.4.signature.cmp(&b.4.signature))
                .then_with(|| a.4.id.cmp(&b.4.id))
        });

        scored.into_iter().map(|(_, _, _, _, s)| s.clone()).collect()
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
        let other_match_counts: Vec<(usize, usize)> = other_matches
            .iter()
            .map(|s| {
                let (prod, test, _) = self.symbol_caller_counts(s);
                (prod, test)
            })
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
        // (file_path, is_test) -> caller_qname -> (def_lines, call lines, name_only, inherit lines)
        let mut all_hop1_map: HashMap<
            (String, bool),
            HashMap<String, (Option<(usize, usize)>, Vec<usize>, bool, Vec<usize>)>,
        > = HashMap::new();
        // Distinct hop-1 callers whose edge to `target` is a name-only match (no import, receiver
        // type or same-file scope backs it). Keyed by (caller file, caller symbol) for determinism.
        let mut name_only_caller_keys: HashSet<(i64, Option<i64>)> = HashSet::new();
        let mut tests: Vec<Symbol> = Vec::new();
        let mut test_ids: HashSet<i64> = HashSet::new();

        let is_self_or_nested_desc = |src_sid: Option<i64>| -> bool {
            src_sid == Some(target.id)
                || src_sid
                    .and_then(|id| self.symbols.get(&id))
                    .map(|s| is_nested_descendant_of(s, &target))
                    .unwrap_or(false)
        };

        // Precompute files that already have a direct call/reference/inheritance edge to `target`
        // so import/re-export lines never inflate caller lists alongside real calls!
        let direct_usage_fids: HashSet<i64> = self
            .sym_in
            .get(&target.id)
            .map(|eidxs| {
                eidxs
                    .iter()
                    .filter_map(|&eidx| {
                        let e = &self.edges[eidx];
                        if !is_self_or_nested_desc(e.src_symbol_id)
                            && matches!(
                                e.kind,
                                EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                            )
                        {
                            Some(e.src_file_id)
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        // A Kotlin `actual` is also reached through calls to its `expect` (the resolver links a
        // call in shared code to the `expect` only). Keep a caller of the `expect` unless it sits
        // closer to another `actual` of it than to the target (a sibling platform source set).
        let mut via_expect_eidxs: Vec<usize> = Vec::new();
        for &oi in self.sym_out.get(&target.id).map(|v| v.as_slice()).unwrap_or(&[]) {
            let oe = &self.edges[oi];
            if oe.kind != EdgeKind::Inherits || oe.detail != "kt_actual" {
                continue;
            }
            let Some(expect_id) = oe.dst_symbol_id else {
                continue;
            };
            let expect_in = self.sym_in.get(&expect_id).map(|v| v.as_slice()).unwrap_or(&[]);
            let other_actual_paths: Vec<&str> = expect_in
                .iter()
                .map(|&i| &self.edges[i])
                .filter(|e| e.kind == EdgeKind::Inherits && e.detail == "kt_actual")
                .filter_map(|e| e.src_symbol_id)
                .filter(|&sid| sid != target.id)
                .filter_map(|sid| self.symbols.get(&sid))
                .map(|s| s.file_path.as_str())
                .collect();
            for &ii in expect_in {
                let e = &self.edges[ii];
                if !matches!(e.kind, EdgeKind::Calls | EdgeKind::References)
                    || e.src_symbol_id == Some(expect_id)
                {
                    continue;
                }
                let Some(cf) = self.files.get(&e.src_file_id) else {
                    continue;
                };
                let own = shared_dir_prefix_depth(&cf.path, &target.file_path);
                if other_actual_paths
                    .iter()
                    .any(|p| shared_dir_prefix_depth(&cf.path, p) > own)
                {
                    continue;
                }
                via_expect_eidxs.push(ii);
            }
        }
        let target_in_eidxs: Vec<usize> = if via_expect_eidxs.is_empty() {
            Vec::new()
        } else {
            let mut v: Vec<usize> = self.sym_in.get(&target.id).cloned().unwrap_or_default();
            v.extend(via_expect_eidxs);
            v
        };

        // 1. Direct incoming symbol-level edges (Calls, Inherits, TestOf, DocMentions)
        if let Some(eidxs) = (!target_in_eidxs.is_empty())
            .then_some(&target_in_eidxs)
            .or_else(|| self.sym_in.get(&target.id))
        {
            for &eidx in eidxs {
                let e = &self.edges[eidx];
                // A recursive call is a real call site of the target: list it (the target as its
                // own hop-1 caller) but never expand it to deeper hops or count it as a test.
                let is_recursive = e.src_symbol_id == Some(target.id)
                    && matches!(e.kind, EdgeKind::Calls | EdgeKind::References)
                    && !target.is_test;
                if is_self_or_nested_desc(e.src_symbol_id) && !is_recursive {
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
                    EdgeKind::Calls
                        | EdgeKind::References
                        | EdgeKind::Inherits
                        | EdgeKind::Imports
                        | EdgeKind::DocMentions
                ) {
                    continue;
                }
                // Never list import/re-export lines as callers of a function or method,
                // never list Java/C#/C/C++/PHP/Ruby import statements as T2 references,
                // and for TS/JS/Python/Rust/Go types/consts skip redundant import lines when
                // the file already has direct usages.
                if e.kind == EdgeKind::Imports
                    && (matches!(
                        src_file.language,
                        crate::model::Language::Java
                            | crate::model::Language::CSharp
                            | crate::model::Language::C
                            | crate::model::Language::Cpp
                            | crate::model::Language::Php
                            | crate::model::Language::Ruby
                            | crate::model::Language::Kotlin
                            | crate::model::Language::Swift
                    ) || !is_type_or_const
                        || direct_usage_fids.contains(&src_file.id))
                {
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

                let count_as_direct_consumer = matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                ) || (is_type_or_const && e.kind == EdgeKind::Imports);
                let name_only = matches!(e.kind, EdgeKind::Calls | EdgeKind::References)
                    && is_name_only_detail(&e.detail);
                if name_only {
                    name_only_caller_keys.insert((src_file.id, e.src_symbol_id));
                }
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
                        .or_insert_with(|| (def_lines, Vec::new(), false, Vec::new()));
                    if e.kind == EdgeKind::Inherits {
                        g_entry.3.push(line);
                    } else {
                        g_entry.1.push(line);
                    }
                    g_entry.2 |= name_only;
                }

                if let Some(ref s) = src_sym {
                    if !is_recursive {
                        hop1_sym_ids.insert(s.id);
                    }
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
                    name_only,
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
                            name_only: false,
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
                EdgeKind::References => 1,
                EdgeKind::Inherits => 2,
                EdgeKind::Imports => 3,
                EdgeKind::RouteLink => 4,
                EdgeKind::DocMentions => 5,
                _ => 6,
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
                .then_with(|| caller_qname_of(a).cmp(caller_qname_of(b)))
        });

        let files_with_direct_usage: HashSet<&str> = hop1_callers
            .iter()
            .filter(|c| {
                matches!(
                    c.edge_kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                )
            })
            .map(|c| c.file_path.as_str())
            .collect();

        let prod_hop1_count = hop1_callers
            .iter()
            .filter(|c| {
                !is_caller_test(c)
                    && (matches!(
                        c.edge_kind,
                        EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                    ) || (is_type_or_const
                        && c.edge_kind == EdgeKind::Imports
                        && !files_with_direct_usage.contains(c.file_path.as_str())))
            })
            .count();

        let test_hop1_count = hop1_callers
            .iter()
            .filter(|c| {
                is_caller_test(c)
                    && (matches!(
                        c.edge_kind,
                        EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                    ) || (is_type_or_const
                        && c.edge_kind == EdgeKind::Imports
                        && !files_with_direct_usage.contains(c.file_path.as_str())))
            })
            .count();

        let mut all_hop1_files: Vec<CallerFileSummary> = all_hop1_map
            .into_iter()
            .map(|((file_path, is_test), grp_map)| {
                let mut groups: Vec<CallerFunctionGroup> = grp_map
                    .into_iter()
                    .map(|(caller_qname, (def_lines, mut call_lines, name_only, mut inherit_lines))| {
                        call_lines.sort_unstable();
                        call_lines.dedup();
                        inherit_lines.sort_unstable();
                        inherit_lines.dedup();
                        CallerFunctionGroup {
                            caller_qname,
                            def_lines,
                            call_lines,
                            name_only,
                            inherit_lines,
                        }
                    })
                    .collect();
                let first_line = |g: &CallerFunctionGroup| {
                    let c = g.call_lines.first().copied().unwrap_or(usize::MAX);
                    let i = g.inherit_lines.first().copied().unwrap_or(usize::MAX);
                    c.min(i)
                };
                groups.sort_by(|a, b| {
                    first_line(a)
                        .cmp(&first_line(b))
                        .then_with(|| a.caller_qname.cmp(&b.caller_qname))
                        .then_with(|| a.def_lines.cmp(&b.def_lines))
                });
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
        // `target.name` whose `(file_id, line)` was NOT statically resolved to any symbol.
        // When `target` is a class/struct method (`Class::method`), scope unresolved hits to files that
        // import `target.file_id`, equal `target.file_id`, or use a receiver mentioning the owning type
        // so generic method names like `create`/`get`/`run` don't flood `<unresolved_same_name>` with 80+ noise sites!
        // A guess (a name-only tier, one of several imported methods, one of several lambda
        // members) to ANOTHER same-named symbol does not prove the site is not the target's.
        let mut resolved_call_names_at_line: HashSet<(i64, usize, &str)> = HashSet::new();
        // Those guesses by site, checked below against the site's receiver: a guess that is the
        // more specific match still rules the site out.
        let mut guessed_other_at_line: HashMap<(i64, usize, &str), Vec<i64>> = HashMap::new();
        for e in &self.edges {
            if e.kind == EdgeKind::Calls || e.kind == EdgeKind::References {
                let guess = is_name_only_detail(&e.detail)
                    || e.detail == "imported_file_method_multi"
                    || (e.detail == "kotlin_lambda_member" && e.weight < 0.75);
                if guess && e.dst_symbol_id != Some(target.id) {
                    if let (Some(ln), Some(dst_id)) = (e.line, e.dst_symbol_id) {
                        if let Some(dst_sym) = self.symbols.get(&dst_id) {
                            guessed_other_at_line
                                .entry((e.src_file_id, ln, dst_sym.name.as_str()))
                                .or_default()
                                .push(dst_id);
                        }
                    }
                    continue;
                }
                if let (Some(ln), Some(dst_id)) = (e.line, e.dst_symbol_id) {
                    if let Some(dst_sym) = self.symbols.get(&dst_id) {
                        resolved_call_names_at_line.insert((
                            e.src_file_id,
                            ln,
                            dst_sym.name.as_str(),
                        ));
                    }
                }
            }
        }
        let owner_type_lower: Option<String> = target
            .qualified_name
            .rsplit_once_cc()
            .map(|(owner, _)| owner.rsplit_cc().next().unwrap_or(owner).to_ascii_lowercase())
            .filter(|o| o.len() >= 3);
        let importing_files: HashSet<i64> = if owner_type_lower.is_some() {
            let mut s: HashSet<i64> = self
                .file_in
                .get(&target.file_id)
                .map(|idxs| {
                    idxs.iter()
                        .filter_map(|&i| {
                            let e = &self.edges[i];
                            if e.kind == EdgeKind::Imports {
                                Some(e.src_file_id)
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            s.insert(target.file_id);
            s.extend(self.extra_importers.iter().copied());
            s
        } else {
            HashSet::new()
        };

        let mut unres_by_file: HashMap<String, Vec<usize>> = HashMap::new();
        // A non-exported top-level TS/JS function / constant / class of a (non-test) ES module cannot be
        // reached from another TS/JS file at all, so same-name calls there are never its callers (they are
        // locals, other modules' functions, or framework globals). Same rule as the resolver's visibility gate.
        let is_js_lang = |l: crate::model::Language| {
            matches!(
                l,
                crate::model::Language::TypeScript
                    | crate::model::Language::Tsx
                    | crate::model::Language::JavaScript
            )
        };
        let target_unimportable = self.files.get(&target.file_id).is_some_and(|f| {
            is_js_lang(f.language) && f.is_module && !f.is_test
        }) && !target.exported
            && matches!(
                target.kind,
                SymbolKind::Function | SymbolKind::Constant | SymbolKind::Class
            )
            && !target.qualified_name.contains("::")
            && !target.signature.starts_with("@nested ")
            && !target.signature.starts_with("@escaping ")
            && !target.signature.starts_with("declare ")
            && !target.signature.contains("export default");
        let target_is_nested = target.signature.starts_with("@nested ");
        let target_cs_ext = target.kind == SymbolKind::Method
            && target.signature.contains("(this ")
            && self.files.get(&target.file_id).is_some_and(|f| f.language == crate::model::Language::CSharp);
        // The owner type: its transitive inheritors (a `self` call there can reach the target),
        // its own members (an enum entry or constant receiver is a value of the owner), and
        // whether any conforming type may be the receiver (a Swift protocol, or an extension of a
        // type the repo does not declare). A lazily loaded subgraph gets them from the store.
        let facts_computed;
        let facts: &OwnerFacts = match &self.owner_facts {
            Some(f) => f,
            None => {
                facts_computed = self.owner_facts_in_memory(&target);
                &facts_computed
            }
        };
        let target_nested_owner = if target_is_nested {
            target.qualified_name.rsplit_once_cc().map(|(o, _)| o)
        } else {
            None
        };
        if let Some(raw_list) = self.raw_calls_by_callee.get(&target.name) {
            for (fid, caller_qname, recv, line) in raw_list {
                if target_unimportable
                    && *fid != target.file_id
                    && self.files.get(fid).is_some_and(|f| is_js_lang(f.language))
                {
                    continue;
                }
                // A bare recursive call inside another file's same-named function calls that function
                // (the resolver omits self-edges), never this target.
                if recv.is_none()
                    && *fid != target.file_id
                    && caller_qname.rsplit_cc().next() == Some(target.name.as_str())
                {
                    continue;
                }
                if target_is_nested {
                    if *fid != target.file_id {
                        continue;
                    }
                    if let Some(owner_q) = target_nested_owner {
                        let in_owner_subtree = caller_qname == owner_q
                            || (caller_qname.len() > owner_q.len() + 2
                                && caller_qname.starts_with(owner_q)
                                && caller_qname.as_bytes()[owner_q.len()..].starts_with(b"::"));
                        if !in_owner_subtree {
                            continue;
                        }
                    }
                }
                if recv.as_deref() == Some("@type")
                    || recv.as_deref() == Some("@val")
                    || recv.as_deref() == Some("@py_task")
                    || recv
                        .as_deref()
                        .map(|r| r.starts_with("@val:") || r.starts_with("@py_task:"))
                        .unwrap_or(false)
                {
                    continue;
                }
                let is_py_prop_raw = recv
                    .as_deref()
                    .map(|r| r.starts_with("@prop:"))
                    .unwrap_or(false);
                let is_py_prop_set_raw = recv
                    .as_deref()
                    .map(|r| r.starts_with("@prop_set:"))
                    .unwrap_or(false);
                let target_is_py_prop = target.signature.starts_with("@property ");
                let target_is_py_setter = target.signature.starts_with("@setter ");
                if is_py_prop_raw && !target_is_py_prop {
                    continue;
                }
                if is_py_prop_set_raw && !target_is_py_setter {
                    continue;
                }
                // Skip obvious Rust stdlib module calls (`std::fs::remove_file`, `fs::remove_file`, `io::...`)
                // so stdlib functions never pollute `<unresolved_same_name>` for local functions with the same name.
                if let Some(r) = recv.as_deref() {
                    let clean_r = r.trim().trim_start_lit("::").trim_end_lit("::");
                    let first_seg = clean_r.split("::").next().unwrap_or("");
                    let tail_seg = clean_r.rsplit_cc().next().unwrap_or(clean_r);
                    let is_rust_file = self
                        .files
                        .get(fid)
                        .map(|f| f.language == crate::model::Language::Rust)
                        .unwrap_or(false);
                    if is_rust_file
                        && (matches!(first_seg, "std" | "core" | "alloc")
                            || matches!(
                                tail_seg,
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
                            ))
                    {
                        continue;
                    }
                }
                if resolved_call_names_at_line.contains(&(*fid, *line, target.name.as_str())) {
                    continue;
                }
                // A guess to another same-named symbol rules the site out when it is the more
                // specific match: the receiver names the guessed symbol's owner type and not the
                // target's (`val.(ConfigLoader).LoadConfig()`), or the guessed symbol is in the
                // calling file or a file it imports while the target is in another file.
                if let Some(dsts) = guessed_other_at_line.get(&(*fid, *line, target.name.as_str())) {
                    let rl = recv.as_deref().unwrap_or("").to_ascii_lowercase();
                    let target_owner_l = target
                        .qualified_name
                        .rsplit_once_cc()
                        .map(|(o, _)| o.rsplit_cc().next().unwrap_or(o).to_ascii_lowercase())
                        .unwrap_or_default();
                    let names_target_owner = target_owner_l.len() >= 3 && rl.contains(&target_owner_l);
                    let caller_imports = |dst_file: i64| {
                        self.file_out.get(fid).is_some_and(|v| {
                            v.iter().any(|&i| {
                                let e = &self.edges[i];
                                e.kind == EdgeKind::Imports && e.dst_file_id == dst_file
                            })
                        })
                    };
                    let more_specific = *fid != target.file_id
                        && !names_target_owner
                        && dsts.iter().filter_map(|d| self.symbols.get(d)).any(|d| {
                            let d_owner_l = d
                                .qualified_name
                                .rsplit_once_cc()
                                .map(|(o, _)| o.rsplit_cc().next().unwrap_or(o).to_ascii_lowercase())
                                .unwrap_or_default();
                            (d_owner_l.len() >= 3 && rl.contains(&d_owner_l))
                                || d.file_id == *fid
                                || (caller_imports(d.file_id) && !caller_imports(target.file_id))
                        });
                    if more_specific {
                        continue;
                    }
                }
                // Inside the target's own body, a bare or `self`-like call that no edge resolved is
                // treated as recursion the resolver left unlinked (or a call to the parent's method);
                // a call on another receiver (a call result, a local) may be a real unlinked site.
                if *fid == target.file_id && *line >= target.start_line && *line <= target.end_line {
                    let self_like = match recv.as_deref().map(str::trim) {
                        None | Some("") => true,
                        Some(r) => {
                            matches!(
                                r,
                                "self" | "this" | "$this" | "Self" | "static" | "cls" | "super"
                                    | "parent" | "base" | "@implicit"
                            ) || r.starts_with("this@")
                                || r.starts_with("super@")
                        }
                    };
                    if self_like {
                        continue;
                    }
                    // Another receiver in the target's own body is usually delegation to another
                    // type's same-named method (`os.Open(name)` in `OsFS.Open`, `self.seq.is_exact()`
                    // in `is_exact`). It may be the target only when the receiver names the owner
                    // type, or is a parameter the signature declares with the owner type
                    // (`other.compareTo(..)` in `compareTo(Foo other)`).
                    let r = recv.as_deref().map(str::trim).unwrap_or("");
                    let owner_short = target
                        .qualified_name
                        .rsplit_once_cc()
                        .map(|(o, _)| o.rsplit_cc().next().unwrap_or(o))
                        .unwrap_or("");
                    let rl = r.to_ascii_lowercase();
                    let names_owner = !owner_short.is_empty() && rl.contains(&owner_short.to_ascii_lowercase());
                    let root = r
                        .trim_start_matches(['&', '*', '$', '('])
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .next()
                        .unwrap_or("");
                    let param_of_owner_type = !root.is_empty()
                        && !owner_short.is_empty()
                        && target.signature.split_once('(').is_some_and(|(_, params)| {
                            params.split([',', '(', ')']).any(|p| {
                                let words: Vec<&str> = p
                                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                                    .filter(|w| !w.is_empty())
                                    .collect();
                                words.contains(&root) && words.contains(&owner_short)
                            })
                        });
                    if !names_owner && !param_of_owner_type {
                        continue;
                    }
                }
                // Skip raw calls in incompatible languages (e.g. `.mjs` script vs `.rs` target)
                let src_lang = self.files.get(fid).map(|f| f.language);
                let tgt_lang = self.files.get(&target.file_id).map(|f| f.language);
                if let (Some(sl), Some(tl)) = (src_lang, tgt_lang) {
                    let is_js = |l: crate::model::Language| {
                        matches!(
                            l,
                            crate::model::Language::TypeScript
                                | crate::model::Language::Tsx
                                | crate::model::Language::JavaScript
                        )
                    };
                    let is_c = |l: crate::model::Language| {
                        matches!(l, crate::model::Language::C | crate::model::Language::Cpp)
                    };
                    let compat = sl == tl || (is_js(sl) && is_js(tl)) || (is_c(sl) && is_c(tl));
                    if !compat {
                        continue;
                    }
                }
                // When targeting a free function (no enclosing struct/class), exclude dot-method calls
                // like `self.clean_unused_images(cx)` or `meta.is_file()` in Rust (which cannot invoke
                // a bare free function) and `self.`/`this.`/`super.` method calls in any language.
                if owner_type_lower.is_none() && target.kind == SymbolKind::Function {
                    if recv.is_none()
                        && src_lang == Some(crate::model::Language::Python)
                        && matches!(
                            target.name.as_str(),
                            "print"
                                | "format"
                                | "open"
                                | "set"
                                | "list"
                                | "dict"
                                | "type"
                                | "id"
                                | "dir"
                                | "min"
                                | "max"
                                | "sum"
                                | "all"
                                | "any"
                                | "next"
                                | "iter"
                                | "len"
                                | "str"
                                | "int"
                                | "repr"
                                | "hash"
                                | "input"
                                | "range"
                                | "zip"
                                | "map"
                                | "filter"
                        )
                    {
                        continue;
                    }
                    if let Some(r) = recv.as_deref() {
                        let rt = r.trim();
                        if matches!(rt, "self" | "this" | "Self" | "cls" | "super")
                            || rt.starts_with("self.")
                            || rt.starts_with("this.")
                            || rt.starts_with("super(")
                        {
                            continue;
                        }
                        if src_lang == Some(crate::model::Language::Rust)
                            && !rt.contains("::")
                            && rt
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_lowercase() || c == '_')
                                .unwrap_or(false)
                        {
                            continue;
                        }
                        // Go reaches a free function through a package name only
                        // (`caddycmd.LoadConfig`): a call on a value (`x.y.F()`, `f().F()`) is a
                        // method call.
                        // Go package names are lower case, so `ConfigLoader` (from
                        // `val.(ConfigLoader)`) is a type.
                        if src_lang == Some(crate::model::Language::Go)
                            && (!is_plain_ident(rt) || rt.starts_with(|c: char| c.is_uppercase()))
                        {
                            continue;
                        }
                    }
                }
                if let Some(ref owner_l) = owner_type_lower {
                    // A bare call (`print("hi")`, `format(...)`) with NO receiver cannot invoke
                    // a class/struct method (`Console::print`) in Python/Rust/TS/JS/Go, where
                    // `self.`/`this.` is mandatory; in Java/C#/C++/Ruby/PHP, bare calls inside the
                    // same class or subclass CAN invoke a method, so keep them when in-scope.
                    let bare_method_possible = matches!(
                        src_lang,
                        Some(
                            crate::model::Language::Java
                                | crate::model::Language::CSharp
                                | crate::model::Language::Cpp
                                | crate::model::Language::Ruby
                                | crate::model::Language::Php
                                | crate::model::Language::Kotlin
                                | crate::model::Language::Swift
                        )
                    );
                    if recv.is_none() && target.kind == SymbolKind::Method && !bare_method_possible {
                        continue;
                    }
                    // When target is a scoped `Type::method` (e.g. `SearcherBuilder::new`, `Store::clean_unused_images`),
                    // skip `self.`/`this.` calls from a DIFFERENT unrelated enclosing `impl OtherType`
                    // (keep `super`/`parent` and calls from classes that inherit from `owner_l`).
                    if let Some(r) = recv.as_deref() {
                        let rt = r
                            .strip_prefix("@prop:")
                            .or_else(|| r.strip_prefix("@prop_set:"))
                            .unwrap_or(r)
                            .trim();
                        if matches!(rt, "self" | "this" | "$this" | "Self" | "cls") {
                            if let Some((caller_owner, _)) = caller_qname
                                .rsplit_once_cc()
                                .or_else(|| caller_qname.rsplit_once('.'))
                            {
                                let co_short = caller_owner
                                    .rsplit_cc()
                                    .next()
                                    .unwrap_or(caller_owner)
                                    .rsplit('.')
                                    .next()
                                    .unwrap_or(caller_owner)
                                    .to_ascii_lowercase();
                                let is_related_owner = co_short.is_empty()
                                    || co_short == *owner_l
                                    || facts.inheritors.contains(&co_short)
                                    || self.sym_in.get(&target.id).is_some_and(|ins| {
                                        ins.iter().any(|&ei| {
                                            let e = &self.edges[ei];
                                            e.kind == EdgeKind::Inherits
                                                && e.src_symbol_id
                                                    .and_then(|sid| self.symbols.get(&sid))
                                                    .is_some_and(|s| {
                                                        s.name.eq_ignore_ascii_case(&co_short)
                                                    })
                                        })
                                    });
                                if !is_related_owner {
                                    continue;
                                }
                            }
                        }
                        // In Rust, a lowercase dot-method call (`cx.new(...)`) can NEVER invoke an
                        // associated function that takes no `self` receiver (`Workspace::new(cx: &mut Context<Self>)`).
                        if src_lang == Some(crate::model::Language::Rust)
                            && !rt.contains("::")
                            && rt
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_lowercase() || c == '_')
                                .unwrap_or(false)
                        {
                            let after_fn = target
                                .signature
                                .find("fn ")
                                .map(|i| &target.signature[i + 3..])
                                .unwrap_or(&target.signature);
                            let has_self = after_fn
                                .find('(')
                                .map(|open| {
                                    let fp = after_fn[open + 1..]
                                        .split([',', ')'])
                                        .next()
                                        .unwrap_or("")
                                        .trim();
                                    let mut s = fp.trim_start_matches('&').trim_start();
                                    if s.starts_with('\'') {
                                        s = s
                                            .split_once(char::is_whitespace)
                                            .map(|(_, r)| r.trim_start())
                                            .unwrap_or("");
                                    }
                                    if let Some(am) = s.strip_prefix("mut") {
                                        if am
                                            .chars()
                                            .next()
                                            .map(|c| c.is_ascii_whitespace())
                                            .unwrap_or(false)
                                        {
                                            s = am.trim_start();
                                        }
                                    }
                                    s.strip_prefix("self")
                                        .map(|a| {
                                            a.chars()
                                                .next()
                                                .map(|c| c.is_ascii_whitespace() || c == ':')
                                                .unwrap_or(true)
                                        })
                                        .unwrap_or(false)
                                })
                                .unwrap_or(false);
                            if !has_self {
                                continue;
                            }
                        }
                        let r_tail = r
                            .rsplit_cc()
                            .next()
                            .unwrap_or(r)
                            .rsplit('.')
                            .next()
                            .unwrap_or(r)
                            .trim();
                        if r_tail.len() >= 2
                            && r_tail
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_uppercase())
                                .unwrap_or(false)
                            && r_tail != "Self"
                            && r_tail.to_ascii_lowercase() != *owner_l
                            // A call result (`Lookup().HasKey()`) is no type name, and a C#
                            // extension method is called on values of other types
                            // (`item.Owner.HasKey()`), PascalCase properties included.
                            && !r_tail.ends_with(')')
                            && !target_cs_ext
                            && !facts.any_conformer
                            && !facts.member_names.contains(r_tail)
                        {
                            continue;
                        }
                    }
                    let recv_matches = recv
                        .as_deref()
                        .map(|r| {
                            let rl = r.to_ascii_lowercase();
                            let last = rl
                                .rsplit(['.', ':', '>'])
                                .next()
                                .unwrap_or(rl.as_str())
                                .trim_start_matches('$');
                            rl.contains(owner_l.as_str())
                                || (rl.len() >= 5 && owner_l.contains(rl.as_str()))
                                || (last.len() >= 5 && owner_l.contains(last))
                        })
                        .unwrap_or(false);
                    // Java classes of one package see each other without an import: a call on a
                    // call result there (`delegate.getComparator().asComparator()`) may be the
                    // target's. Plain variable receivers are left to the receiver checks, so
                    // library calls (`list.size()`) in a large package never count.
                    let java_same_pkg_call_result = recv.as_deref().is_some_and(|r| r.trim_end().ends_with(')'))
                        // A static method is never called on a value.
                        && !target.signature.split('(').next().unwrap_or("").split_whitespace().any(|w| w == "static")
                        && match (self.files.get(fid), self.files.get(&target.file_id)) {
                            (Some(cf), Some(tf)) => {
                                cf.language == crate::model::Language::Java
                                    && tf.language == crate::model::Language::Java
                                    && crate::resolver::java_package_dir(&cf.path)
                                        == crate::resolver::java_package_dir(&tf.path)
                            }
                            _ => false,
                        };
                    if !importing_files.contains(fid) && !recv_matches && !java_same_pkg_call_result {
                        continue;
                    }
                }
                if let Some(f) = self.files.get(fid) {
                    unres_by_file.entry(f.path.clone()).or_default().push(*line);
                }
            }
        }
        // For Python `__call__` targets (e.g. `Highlighter::__call__`), ambiguous callable-alias
        // invocations like `highlighter(text)` or `self._highlighter(text)` have callee name
        // `highlighter` rather than `__call__`. Surface unresolved calls whose lowercase/underscore
        // callee name mentions the owning class name in files that import the target module so
        // `coverage` honestly reports `partial` instead of silently saying `exact`!
        if target.name == "__call__" {
            if let Some(ref owner_l) = owner_type_lower {
                if owner_l.len() >= 4
                    && self
                        .files
                        .get(&target.file_id)
                        .map(|f| f.language == crate::model::Language::Python)
                        .unwrap_or(false)
                {
                    for (callee_k, raw_list) in &self.raw_calls_by_callee {
                        if callee_k == "__call__" {
                            continue;
                        }
                        let starts_var = callee_k
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_lowercase() || c == '_')
                            .unwrap_or(false);
                        if !starts_var || !callee_k.to_ascii_lowercase().contains(owner_l.as_str()) {
                            continue;
                        }
                        for (fid, _caller_qname, recv, line) in raw_list {
                            if !importing_files.contains(fid) {
                                continue;
                            }
                            if recv
                                .as_deref()
                                .map(|r| {
                                    r == "@type"
                                        || r.starts_with("@prop:")
                                        || r.starts_with("@prop_set:")
                                })
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            if resolved_call_names_at_line.contains(&(*fid, *line, "__call__"))
                                || resolved_call_names_at_line.contains(&(
                                    *fid,
                                    *line,
                                    callee_k.as_str(),
                                ))
                            {
                                continue;
                            }
                            if *fid == target.file_id
                                && *line >= target.start_line
                                && *line <= target.end_line
                            {
                                continue;
                            }
                            if let Some(f) = self.files.get(fid) {
                                if f.language == crate::model::Language::Python {
                                    unres_by_file.entry(f.path.clone()).or_default().push(*line);
                                }
                            }
                        }
                    }
                }
            }
        }
        // For constructor targets (`Class::Class`, `Class::__construct`, `Class::initialize`,
        // `Class::__init__`), also surface unresolved `new Class(...)` (`@new` / `@type`) sites
        // in files that import or share the target's language so coverage stays honest.
        if let Some(ref owner_l) = owner_type_lower {
            let is_ctor_target = target.name.eq_ignore_ascii_case(owner_l)
                || matches!(
                    target.name.as_str(),
                    "__construct" | "initialize" | "__init__" | "constructor"
                );
            if is_ctor_target {
                let owner_exact = target
                    .qualified_name
                    .rsplit_once_cc()
                    .map(|(o, _)| o.rsplit_cc().next().unwrap_or(o))
                    .unwrap_or("");
                if !owner_exact.is_empty() {
                    if let Some(raw_list) = self.raw_calls_by_callee.get(owner_exact) {
                        for (fid, _caller_qname, recv, line) in raw_list {
                            if !(matches!(recv.as_deref(), Some("@new") | Some("@type"))
                                || recv.as_deref().is_some_and(|r| r.starts_with("@new:")))
                            {
                                continue;
                            }
                            if resolved_call_names_at_line.contains(&(*fid, *line, target.name.as_str()))
                                || resolved_call_names_at_line.contains(&(*fid, *line, owner_exact))
                            {
                                continue;
                            }
                            if *fid == target.file_id
                                && *line >= target.start_line
                                && *line <= target.end_line
                            {
                                continue;
                            }
                            if !importing_files.contains(fid) {
                                continue;
                            }
                            if let Some(f) = self.files.get(fid) {
                                unres_by_file.entry(f.path.clone()).or_default().push(*line);
                            }
                        }
                    }
                }
            }
        }
        // Swift `.init(..)` whose type the code does not name, in files that see the type.
        if swift_init_target(&target, self.files.get(&target.file_id).map(|f| f.language)) {
            let type_name = if target.name == "init" {
                target
                    .qualified_name
                    .rsplit_once_cc()
                    .map(|(o, _)| o.rsplit_cc().next().unwrap_or(o))
                    .unwrap_or("")
            } else {
                target.name.as_str()
            };
            for (fid, _caller, recv, line) in self.raw_calls_by_callee.get("init").into_iter().flatten() {
                if recv.as_deref() != Some("@implicit")
                    || (*fid != target.file_id && !self.extra_importers.contains(fid))
                    || resolved_call_names_at_line.contains(&(*fid, *line, "init"))
                    || resolved_call_names_at_line.contains(&(*fid, *line, type_name))
                {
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
        // Name-only hop-1 links are guesses, so they make coverage `partial` just like unresolved
        // same-name call sites do.
        let name_only_callers = name_only_caller_keys.len();
        // Uses of an operator (`a < b`, `x[i]`, `x { }`) are not calls in the syntax tree and are
        // never recorded, so an empty or short caller list for one cannot be called complete.
        let operator_target = self
            .files
            .get(&target.file_id)
            .is_some_and(|f| is_operator_function(&target, f.language));
        // A skipped file that calls this name may hold callers nobody can list. A nested function or
        // one its module does not export can't be called from there.
        let skipped_callers = if target_is_nested || target_unimportable {
            &[][..]
        } else {
            &self.skipped_callers[..]
        };
        let coverage_note = if operator_target {
            "operator uses are not indexed".to_string()
        } else if let Some(first) = skipped_callers.first() {
            let more = match skipped_callers.len() - 1 {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            format!("possible calls in a file the index skipped: {first}{more}")
        } else {
            String::new()
        };
        let coverage = if unresolved_same_name.is_empty() && name_only_callers == 0 && coverage_note.is_empty() {
            "exact".to_string()
        } else {
            "partial".to_string()
        };

        // 2. Hop-2 callers (reverse callers of non-hub Hop-1 symbols)
        let mut hop2_callers: Vec<ImpactCaller> = Vec::new();
        let mut hop2_sym_ids: HashSet<i64> = HashSet::new();
        let mut hop2_seen: HashSet<(Option<i64>, i64, usize)> = HashSet::new();
        // Track files already represented in the impact answer (target + Hop-1 + selected Hop-2/3)
        // so capped fan-in selections prefer callers from new files and paths close to the target
        // rather than crowding all slots with alphabetically-early duplicates.
        let mut answer_file_ids: HashSet<i64> = HashSet::new();
        answer_file_ids.insert(target.file_id);
        for h1 in &hop1_callers {
            if let Some(ref s) = h1.symbol {
                answer_file_ids.insert(s.file_id);
            }
        }

        let select_capped_edges = |prod_in_edges: &mut Vec<usize>,
                                   cap: usize,
                                   parent_path: &str,
                                   seen_files: &mut HashSet<i64>|
         -> Vec<usize> {
            prod_in_edges.sort_by(|&a_idx, &b_idx| {
                let ea = &self.edges[a_idx];
                let eb = &self.edges[b_idx];
                let sa = ea.src_symbol_id.and_then(|id| self.symbols.get(&id));
                let sb = eb.src_symbol_id.and_then(|id| self.symbols.get(&id));
                let fa_seen = sa
                    .map(|s| seen_files.contains(&s.file_id))
                    .unwrap_or(true);
                let fb_seen = sb
                    .map(|s| seen_files.contains(&s.file_id))
                    .unwrap_or(true);
                let pa = sa.map(|s| s.file_path.as_str()).unwrap_or("");
                let pb = sb.map(|s| s.file_path.as_str()).unwrap_or("");
                let ta = shared_dir_prefix_depth(pa, &target.file_path);
                let tb = shared_dir_prefix_depth(pb, &target.file_path);
                let pra = shared_dir_prefix_depth(pa, parent_path);
                let prb = shared_dir_prefix_depth(pb, parent_path);
                eb.weight
                    .partial_cmp(&ea.weight)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| fa_seen.cmp(&fb_seen))
                    .then_with(|| tb.cmp(&ta))
                    .then_with(|| prb.cmp(&pra))
                    .then_with(|| pa.cmp(pb))
                    .then_with(|| {
                        ea.line
                            .or_else(|| sa.map(|s| s.start_line))
                            .cmp(&eb.line.or_else(|| sb.map(|s| s.start_line)))
                    })
                    .then_with(|| {
                        sa.map(|s| s.qualified_name.as_str())
                            .cmp(&sb.map(|s| s.qualified_name.as_str()))
                    })
            });

            if prod_in_edges.len() <= cap {
                for &eidx in prod_in_edges.iter() {
                    if let Some(sid) = self.edges[eidx].src_symbol_id {
                        if let Some(s) = self.symbols.get(&sid) {
                            seen_files.insert(s.file_id);
                        }
                    }
                }
                return prod_in_edges.clone();
            }

            let mut selected: Vec<usize> = Vec::with_capacity(cap);
            let mut deferred: Vec<usize> = Vec::new();
            let mut picked_files_here: HashSet<i64> = HashSet::new();
            for &eidx in prod_in_edges.iter() {
                if selected.len() >= cap {
                    break;
                }
                let fid = self.edges[eidx]
                    .src_symbol_id
                    .and_then(|id| self.symbols.get(&id))
                    .map(|s| s.file_id);
                if let Some(f) = fid {
                    if picked_files_here.insert(f) {
                        seen_files.insert(f);
                        selected.push(eidx);
                        continue;
                    }
                }
                deferred.push(eidx);
            }
            for eidx in deferred {
                if selected.len() >= cap {
                    break;
                }
                selected.push(eidx);
            }
            selected
        };

        if max_depth >= 2 {
            for h1 in hop1_callers.iter().take(24) {
                let Some(ref h1_sym) = h1.symbol else {
                    continue;
                };
                if h1_sym.id == target.id || is_caller_test(h1) {
                    continue;
                }
                let Some(in_edges) = self.sym_in.get(&h1_sym.id) else {
                    continue;
                };
                // Filter to ONLY production Calls/Inherits edges before applying hub threshold,
                // so heavy test_of / imports edges never cause real prod Hop-2 chains to be dropped!
                let mut prod_in_edges: Vec<usize> = in_edges
                    .iter()
                    .copied()
                    .filter(|&eidx| {
                        let e = &self.edges[eidx];
                        if !matches!(e.kind, EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits) {
                            return false;
                        }
                        let Some(h2_sid) = e.src_symbol_id else {
                            return false;
                        };
                        if h2_sid == target.id
                            || hop1_sym_ids.contains(&h2_sid)
                            || is_self_or_nested_desc(Some(h2_sid))
                        {
                            return false;
                        }
                        let Some(h2_sym) = self.symbols.get(&h2_sid) else {
                            return false;
                        };
                        let is_t = h2_sym.is_test
                            || self
                                .files
                                .get(&h2_sym.file_id)
                                .map(|f| f.is_test)
                                .unwrap_or(false);
                        if is_t {
                            if test_ids.insert(h2_sid) {
                                tests.push(h2_sym.clone());
                            }
                            return false;
                        }
                        true
                    })
                    .collect();

                // Diversify Hop-2 across Hop-1 symbols: when a target has multiple distinct Hop-1
                // prod callers, cap each Hop-1 symbol to at most 4 Hop-2 callers (or 3 for >20 fan-in)
                // so a single popular helper like `reverse` never crowds out HTTP/exception/middleware chains!
                let multi_h1 = hop1_sym_ids.len() >= 3;
                let edge_cap = if prod_in_edges.len() > 20 {
                    3
                } else if multi_h1 {
                    4
                } else {
                    prod_in_edges.len()
                };
                let kept_edges = select_capped_edges(
                    &mut prod_in_edges,
                    edge_cap,
                    &h1_sym.file_path,
                    &mut answer_file_ids,
                );
                for eidx in kept_edges {
                    let e = &self.edges[eidx];
                    let Some(h2_sid) = e.src_symbol_id else {
                        continue;
                    };
                    let Some(h2_sym) = self.symbols.get(&h2_sid) else {
                        continue;
                    };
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
                        name_only: false,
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
                .then_with(|| caller_qname_of(a).cmp(caller_qname_of(b)))
        });

        // 3. Hop-3 entry-point callers (compact 1-line chains when max_depth >= 3)
        let mut hop3_callers: Vec<ImpactCaller> = Vec::new();
        let mut hop3_sym_ids: HashSet<i64> = HashSet::new();
        let mut hop3_seen_pair: HashSet<(i64, i64)> = HashSet::new();
        let pre_hop3_files = answer_file_ids.clone();

        if max_depth >= 3 {
            let multi_h2 = hop2_callers.len() >= 3;
            for h2 in hop2_callers.iter().take(16) {
                let Some(ref h2_sym) = h2.symbol else {
                    continue;
                };
                let Some(in_edges) = self.sym_in.get(&h2_sym.id) else {
                    continue;
                };
                let mut prod_in_edges: Vec<usize> = in_edges
                    .iter()
                    .copied()
                    .filter(|&eidx| {
                        let e = &self.edges[eidx];
                        if !matches!(e.kind, EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits) {
                            return false;
                        }
                        let Some(h3_sid) = e.src_symbol_id else {
                            return false;
                        };
                        if h3_sid == target.id
                            || hop1_sym_ids.contains(&h3_sid)
                            || hop2_sym_ids.contains(&h3_sid)
                            || is_self_or_nested_desc(Some(h3_sid))
                        {
                            return false;
                        }
                        let Some(h3_sym) = self.symbols.get(&h3_sid) else {
                            return false;
                        };
                        !(h3_sym.is_test
                            || self
                                .files
                                .get(&h3_sym.file_id)
                                .map(|f| f.is_test)
                                .unwrap_or(false))
                    })
                    .collect();

                // Diversify Hop-3 across Hop-2 callers (at most 3 distinct Hop-3 callers per Hop-2
                // symbol when multiple Hop-2 chains exist) so one popular helper never hogs all slots.
                let per_h2_cap = if multi_h2 || prod_in_edges.len() > 20 {
                    3
                } else {
                    prod_in_edges.len()
                };
                let kept_edges = select_capped_edges(
                    &mut prod_in_edges,
                    per_h2_cap,
                    &h2_sym.file_path,
                    &mut answer_file_ids,
                );
                let mut added_for_h2 = 0usize;
                for eidx in kept_edges {
                    if added_for_h2 >= per_h2_cap {
                        break;
                    }
                    let e = &self.edges[eidx];
                    let Some(h3_sid) = e.src_symbol_id else {
                        continue;
                    };
                    let Some(h3_sym) = self.symbols.get(&h3_sid) else {
                        continue;
                    };
                    let line = e.line.unwrap_or(h3_sym.start_line);
                    if !hop3_seen_pair.insert((h3_sid, h2_sym.id)) {
                        continue;
                    }
                    added_for_h2 += 1;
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
                        name_only: false,
                    });
                }
            }
        }
        if hop3_callers.len() > 16 {
            hop3_callers.sort_by(|a, b| {
                let fa_seen = a
                    .symbol
                    .as_ref()
                    .map(|s| pre_hop3_files.contains(&s.file_id))
                    .unwrap_or(true);
                let fb_seen = b
                    .symbol
                    .as_ref()
                    .map(|s| pre_hop3_files.contains(&s.file_id))
                    .unwrap_or(true);
                let ta = shared_dir_prefix_depth(&a.file_path, &target.file_path);
                let tb = shared_dir_prefix_depth(&b.file_path, &target.file_path);
                b.edge_weight
                    .partial_cmp(&a.edge_weight)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| fa_seen.cmp(&fb_seen))
                    .then_with(|| tb.cmp(&ta))
                    .then_with(|| a.file_path.cmp(&b.file_path))
                    .then_with(|| a.line.cmp(&b.line))
                    .then_with(|| caller_qname_of(a).cmp(caller_qname_of(b)))
            });
            let mut kept: Vec<ImpactCaller> = Vec::with_capacity(16);
            let mut deferred: Vec<ImpactCaller> = Vec::new();
            let mut picked_h3_files: HashSet<String> = HashSet::new();
            for item in hop3_callers {
                if kept.len() < 16 && picked_h3_files.insert(item.file_path.clone()) {
                    kept.push(item);
                } else {
                    deferred.push(item);
                }
            }
            for item in deferred {
                if kept.len() >= 16 {
                    break;
                }
                kept.push(item);
            }
            hop3_callers = kept;
        }
        hop3_callers.sort_by(|a, b| {
            b.edge_weight
                .partial_cmp(&a.edge_weight)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| caller_qname_of(a).cmp(caller_qname_of(b)))
        });

        // 4. Deeper production frontier (Hop 4+ when max_depth>=3, or Hop 3+ when max_depth==2).
        // When max_depth >= 3 and the production Hop-4 frontier is compact (1..=10), preserve
        // up to 8 compact entry-point paths so upstream entrypoints at Hop 4 are never hidden behind a bare count.
        let frontier_for_deeper: Vec<i64> = if max_depth >= 3 {
            hop3_sym_ids.iter().copied().collect()
        } else if max_depth >= 2 {
            hop2_sym_ids.iter().copied().collect()
        } else {
            hop1_sym_ids.iter().copied().collect()
        };
        let mut deeper_syms: HashSet<i64> = HashSet::new();
        let mut deeper_candidates: Vec<(f64, String, usize, String)> = Vec::new();
        let mut deeper_seen_pair: HashSet<(i64, i64)> = HashSet::new();
        for sid in frontier_for_deeper {
            let Some(dst_sym) = self.symbols.get(&sid) else {
                continue;
            };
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
                                let Some(src_sym) = self.symbols.get(&src_sid) else {
                                    continue;
                                };
                                let src_is_test = src_sym.is_test
                                    || self
                                        .files
                                        .get(&src_sym.file_id)
                                        .map(|f| f.is_test)
                                        .unwrap_or(false);
                                if src_is_test {
                                    continue;
                                }
                                deeper_syms.insert(src_sid);
                                if max_depth >= 3 && deeper_seen_pair.insert((src_sid, sid)) {
                                    let line = e.line.unwrap_or(src_sym.start_line);
                                    let call_path = format!(
                                        "{}:{} (L{}-{}):L{} -> {}:{}",
                                        src_sym.file_path,
                                        src_sym.qualified_name,
                                        src_sym.start_line,
                                        src_sym.end_line,
                                        line,
                                        dst_sym.file_path,
                                        dst_sym.qualified_name
                                    );
                                    deeper_candidates.push((
                                        e.weight,
                                        src_sym.file_path.clone(),
                                        line,
                                        call_path,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        let deeper_entry_points: Vec<String> =
            if max_depth >= 3 && hop3_callers.len() <= 6 && !deeper_syms.is_empty() && deeper_syms.len() <= 8 {
            deeper_candidates.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.3.cmp(&b.3))
            });
            deeper_candidates
                .into_iter()
                .take(8)
                .map(|(_, _, _, p)| p)
                .collect()
        } else {
            Vec::new()
        };

        // 5. Callees only. Preserve inheritance and references for reverse impact.
        let mut forward_deps: Vec<Symbol> = Vec::new();
        let mut fwd_seen = HashSet::new();
        // A Swift type's callees include the calls of its inits and properties (initializers,
        // getters, wrapper attributes); the subgraph loads those edges.
        let mut fwd_srcs: Vec<i64> = vec![target.id];
        if matches!(target.kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum) {
            let init_qn = format!("{}::init", target.qualified_name);
            let prefix = format!("{}::", target.qualified_name);
            // Another declaration with this qualified name (test files each declaring `struct Foo`)
            // owns the members inside it; extensions declare no symbol.
            let others: Vec<(i64, usize, usize)> = self
                .symbols
                .values()
                .filter(|s| {
                    s.id != target.id
                        && s.qualified_name == target.qualified_name
                        && matches!(s.kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum)
                })
                .map(|s| (s.file_id, s.start_line, s.end_line))
                .collect();
            let mut inits: Vec<i64> = self
                .symbols
                .values()
                .filter(|s| {
                    s.kind == SymbolKind::Method && s.qualified_name == init_qn
                        || s.kind == SymbolKind::Property
                            && s.file_path.ends_with(".swift")
                            && s.qualified_name
                                .strip_prefix(&prefix)
                                .is_some_and(|rest| !rest.contains("::"))
                })
                .filter(|s| {
                    let line = s.start_line;
                    s.file_id == target.file_id
                        && target.start_line <= line
                        && line <= target.end_line
                        || !others
                            .iter()
                            .any(|&(fid, a, b)| fid == s.file_id && a <= line && line <= b)
                })
                .map(|s| s.id)
                .collect();
            inits.sort_unstable();
            fwd_srcs.extend(inits);
        }
        let fwd_out: Vec<usize> = fwd_srcs
            .iter()
            .filter_map(|sid| self.sym_out.get(sid))
            .flatten()
            .copied()
            .collect();
        if !fwd_out.is_empty() {
            let out_edges = &fwd_out;
            let mut scored_fwd: Vec<(f64, &Symbol)> = Vec::new();
            // At a site linked to its static method, the override links are dispatch guesses
            // for callers of the overrides, not callees of this function (see the hop list).
            let static_sites: HashSet<(Option<i64>, usize)> = out_edges
                .iter()
                .map(|&i| &self.edges[i])
                .filter(|e| e.kind == EdgeKind::Calls && e.detail != "polymorphic_override")
                .filter_map(|e| e.line.map(|l| (e.src_symbol_id, l)))
                .collect();
            for &eidx in out_edges {
                let e = &self.edges[eidx];
                if e.kind != EdgeKind::Calls {
                    continue;
                }
                if e.detail == "polymorphic_override"
                    && e.line.is_some_and(|l| static_sites.contains(&(e.src_symbol_id, l)))
                    && !self.dispatch_keeps_overrides(e.src_file_id)
                {
                    continue;
                }
                if let Some(dst_sid) = e.dst_symbol_id {
                    if !fwd_srcs.contains(&dst_sid) {
                        if let Some(s) = self.symbols.get(&dst_sid) {
                            if fwd_seen.insert((s.id, e.line)) {
                                scored_fwd.push((e.weight, s));
                            }
                        }
                    }
                }
            }
            scored_fwd.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.file_path.cmp(&b.1.file_path))
                    .then_with(|| a.1.start_line.cmp(&b.1.start_line))
                    .then_with(|| a.1.qualified_name.cmp(&b.1.qualified_name))
            });
            let mut unique = HashSet::new();
            forward_deps = scored_fwd
                .into_iter()
                .filter(|(_, dst)| unique.insert(dst.id))
                .take(10)
                .map(|(_, s)| s.clone())
                .collect();
        }

        // 5b. Multi-hop production forward call chains (Hop 1..max_depth via `sym_out`) for `--direction callees|both`
        // Hop 1 lists every direct callee (the packer's token budget bounds the output and reports
        // what it cuts); deeper hops keep 6 per caller and 22 lines in all.
        let mut forward_chains: Vec<String> = Vec::new();
        let mut forward_hop1 = 0usize;
        {
            let mut visited_fwd: HashSet<i64> = fwd_srcs.iter().copied().collect();
            let mut fwd_frontier: Vec<(i64, String)> = fwd_srcs
                .iter()
                .filter_map(|sid| self.symbols.get(sid))
                .map(|s| (s.id, format!("{}:{}", s.file_path, s.qualified_name)))
                .collect();
            let mut deeper_lines = 0usize;
            for hop in 1..=max_depth.min(3) {
                let mut next_frontier: Vec<(i64, String)> = Vec::new();
                for (cur_sid, cur_chain) in &fwd_frontier {
                    let Some(out_edges) = self.sym_out.get(cur_sid) else {
                        continue;
                    };
                    let mut cands: Vec<(f64, usize, &Symbol)> = Vec::new();
                    // A call the resolver linked to its static method also links to that method's
                    // overrides (`polymorphic_override`, for callers of an override). As a callee
                    // the call names the static method: list only that one at such a site.
                    let static_lines: HashSet<usize> = out_edges
                        .iter()
                        .map(|&i| &self.edges[i])
                        .filter(|e| e.kind == EdgeKind::Calls && e.detail != "polymorphic_override")
                        .filter_map(|e| e.line)
                        .collect();
                    for &eidx in out_edges {
                        let e = &self.edges[eidx];
                        if e.kind != EdgeKind::Calls {
                            continue;
                        }
                        if e.detail == "polymorphic_override"
                            && e.line.is_some_and(|l| static_lines.contains(&l))
                            && !self.dispatch_keeps_overrides(e.src_file_id)
                        {
                            continue;
                        }
                        let Some(dst_sid) = e.dst_symbol_id else {
                            continue;
                        };
                        if visited_fwd.contains(&dst_sid) {
                            continue;
                        }
                        let Some(dst_sym) = self.symbols.get(&dst_sid) else {
                            continue;
                        };
                        let dst_is_test = dst_sym.is_test
                            || self
                                .files
                                .get(&dst_sym.file_id)
                                .map(|f| f.is_test)
                                .unwrap_or(false);
                        if dst_is_test {
                            continue;
                        }
                        cands.push((e.weight, e.line.unwrap_or(dst_sym.start_line), dst_sym));
                    }
                    cands.sort_by(|a, b| {
                        b.0.partial_cmp(&a.0)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| a.1.cmp(&b.1))
                            .then_with(|| a.2.file_path.cmp(&b.2.file_path))
                            .then_with(|| a.2.qualified_name.cmp(&b.2.qualified_name))
                    });
                    let mut sites = HashSet::new();
                    for (_, call_line, dst_sym) in cands.into_iter()
                        .filter(|(_, line, dst)| sites.insert((*line, dst.id)))
                        .take(if hop == 1 { usize::MAX } else { 6 })
                    {
                        if !visited_fwd.insert(dst_sym.id) {
                            continue;
                        }
                        let next_chain = format!(
                            "{}:L{} -> {}:{} (L{}-{})",
                            cur_chain,
                            call_line,
                            dst_sym.file_path,
                            dst_sym.qualified_name,
                            dst_sym.start_line,
                            dst_sym.end_line
                        );
                        if hop == 1 {
                            forward_hop1 += 1;
                            forward_chains.push(format!("[hop{}] {}", hop, next_chain));
                        } else if deeper_lines < 22 {
                            deeper_lines += 1;
                            forward_chains.push(format!("[hop{}] {}", hop, next_chain));
                        }
                        if next_frontier.len() < 12 {
                            next_frontier.push((
                                dst_sym.id,
                                format!("{}:{}", dst_sym.file_path, dst_sym.qualified_name),
                            ));
                        }
                    }
                }
                fwd_frontier = next_frontier;
                if fwd_frontier.is_empty() || deeper_lines >= 22 {
                    break;
                }
            }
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
        cochange_files.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
        cochange_files.truncate(6);

        Ok(ImpactReport {
            target,
            coverage,
            coverage_note,
            name_only_callers,
            unresolved_same_name,
            unresolved_verdicts: Vec::new(),
            risk_triage: Vec::new(),
            related_types,
            other_matches,
            other_match_counts,
            hop1_callers,
            prod_hop1_count,
            test_hop1_count,
            hop1_truncated: 0,
            all_hop1_files,
            hop2_callers,
            hop2_truncated: 0,
            hop3_callers,
            deeper_count: deeper_syms.len(),
            deeper_entry_points,
            forward_deps,
            forward_chains,
            forward_hop1,
            tests,
            cochange_files,
        })
    }

    /// Resolve a batch of slice targets (`path:start-end`, `path:line` -> enclosing function, or `SymbolName`).
    pub fn resolve_slice_specs(&self, specs: &[String]) -> Vec<ResolvedSlice> {
        let (resolved, _) = self.resolve_slice_specs_with_diagnostics(specs, None, |_| Vec::new());
        resolved
    }

    /// Resolve a batch of slice targets while also returning actionable `UnresolvedSliceSpec`
    /// diagnostics (`did_you_mean` hints when a symbol lives in another file, or closest file paths)
    /// and supporting bare-file slicing for any existing repo file (e.g. `Cargo.toml`, scripts).
    /// The type `ctor` constructs when `ctor` is a constructor named after a type among `hits`
    /// in the same file (`Foo::Foo` in class `Foo`).
    fn type_of_constructor<'s>(ctor: &Symbol, hits: &'s [Symbol]) -> Option<&'s Symbol> {
        if ctor.kind != SymbolKind::Method {
            return None;
        }
        let (owner, leaf) = ctor.qualified_name.rsplit_once_cc()?;
        if leaf != ctor.name || owner.rsplit_cc().next() != Some(ctor.name.as_str()) {
            return None;
        }
        hits.iter().find(|t| {
            t.file_id == ctor.file_id
                && t.qualified_name == owner
                && matches!(t.kind, SymbolKind::Class | SymbolKind::Struct)
        })
    }

    pub fn resolve_slice_specs_with_diagnostics<F>(
        &self,
        specs: &[String],
        repo_root: Option<&std::path::Path>,
        mut global_symbol_lookup: F,
    ) -> (Vec<ResolvedSlice>, Vec<UnresolvedSliceSpec>)
    where
        F: FnMut(&str) -> Vec<Symbol>,
    {
        let mut out = Vec::new();
        let mut unresolved = Vec::new();
        for raw in specs {
            let spec = raw.trim();
            if spec.is_empty() {
                continue;
            }
            // Check `path:start-end` or `path:line`
            if let Some((left, right)) = spec.rsplit_once(':') {
                let norm_path = left.replace('\\', "/").trim_start_lit("./").to_string();
                let r_clean = right.trim_start_matches('L').trim_start_matches('l');
                if let Some((a_s, b_s)) = r_clean.split_once('-') {
                    let b_clean = b_s.trim_start_matches('L').trim_start_matches('l');
                    if let (Ok(a), Ok(b)) = (a_s.parse::<usize>(), b_clean.parse::<usize>()) {
                        let resolved_path = self
                            .resolve_indexed_file_path(&norm_path)
                            .unwrap_or_else(|| norm_path.clone());
                        let start = a.max(1);
                        let end = b.max(start);
                        let enc = self.find_overlapping_symbols_label(&resolved_path, start, end);
                        out.push(ResolvedSlice {
                            label: spec.to_string(),
                            file_path: resolved_path,
                            start_line: start,
                            end_line: end,
                            enclosing_symbol: enc,
                        });
                        continue;
                    }
                } else if let Ok(line_no) = r_clean.parse::<usize>() {
                    let resolved_path = self
                        .resolve_indexed_file_path(&norm_path)
                        .unwrap_or_else(|| norm_path.clone());
                    if let Some(enc) = self.find_enclosing_symbol(&resolved_path, line_no) {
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
                            file_path: resolved_path,
                            start_line: line_no.saturating_sub(10).max(1),
                            end_line: line_no + 15,
                            enclosing_symbol: None,
                        });
                    }
                    continue;
                }
            }

            // Otherwise treat as a symbol query (`Type::method`, `ApiError`, `file:Type::method`),
            // OR as a bare indexed/on-disk file path (`tokio/src/runtime/runtime.rs`, `Cargo.toml`).
            let hits = self.find_target_symbols(spec);
            if let Some(first) = hits.first() {
                // A constructor shares its type's name (C#, Java, C++), and a name means the type:
                // the type replaces its constructors.
                let first = Self::type_of_constructor(first, &hits).unwrap_or(first);
                // Overloads: every definition of that name in the same file, in line order. A
                // `file:name` spec without a type also takes same-name members of other types
                // there (two `validate` methods in one file): the spec cannot tell them apart.
                let short_in_file = Self::split_path_and_sym(spec).and_then(|(_, sym)| {
                    let unqualified = !sym.contains("::") && !sym.contains('.') && !sym.contains('#');
                    (unqualified && first.name == sym).then_some(sym)
                });
                let mut same: Vec<&Symbol> = hits
                    .iter()
                    .filter(|s| {
                        s.file_id == first.file_id
                            && (s.qualified_name == first.qualified_name
                                || short_in_file.is_some_and(|n| {
                                    let callable = |k: SymbolKind| matches!(k, SymbolKind::Function | SymbolKind::Method);
                                    s.name == n && (s.kind == first.kind || (callable(s.kind) && callable(first.kind)))
                                }))
                    })
                    .collect();
                same.sort_by_key(|s| (s.start_line, s.end_line));
                same.dedup_by_key(|s| (s.start_line, s.end_line));
                for sym in same {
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
                continue;
            }

            if !spec.contains(':') && (spec.contains('/') || spec.contains('\\') || spec.contains('.')) {
                let norm = spec.replace('\\', "/").trim_start_lit("./").to_string();
                if let Some(f) = self.find_indexed_file(&norm) {
                    out.push(ResolvedSlice {
                        label: spec.to_string(),
                        file_path: f.path.clone(),
                        start_line: 1,
                        end_line: f.line_count.max(1),
                        enclosing_symbol: None,
                    });
                    continue;
                }
                // Fallback: allow bare-file slice on ANY existing non-indexed repo file (e.g. Cargo.toml, scripts)
                if let Some(root) = repo_root {
                    let candidate = root.join(&norm);
                    if candidate.is_file() {
                        if let (Ok(canon_root), Ok(canon_cand)) =
                            (std::fs::canonicalize(root), std::fs::canonicalize(&candidate))
                        {
                            if canon_cand.starts_with(&canon_root) {
                                let line_count = std::fs::read_to_string(&canon_cand)
                                    .map(|s| s.lines().count().max(1))
                                    .unwrap_or(1);
                                out.push(ResolvedSlice {
                                    label: spec.to_string(),
                                    file_path: norm,
                                    start_line: 1,
                                    end_line: line_count,
                                    enclosing_symbol: None,
                                });
                                continue;
                            }
                        }
                    }
                }
            }

            // Emit actionable diagnostic + did_you_mean hints so misses are never silent!
            if let Some((path_part, sym_part)) = Self::split_path_and_sym(spec) {
                let norm_path = path_part.replace('\\', "/").trim_start_lit("./").to_string();
                let mut suggestions: Vec<String> = global_symbol_lookup(sym_part)
                    .into_iter()
                    .take(5)
                    .map(|s| {
                        format!(
                            "{}:{} (L{}-{})",
                            s.file_path, s.qualified_name, s.start_line, s.end_line
                        )
                    })
                    .collect();
                let file_exists_in_idx = self.find_indexed_file(&norm_path).is_some();
                let reason = if !file_exists_in_idx {
                    if suggestions.is_empty() {
                        suggestions = self.suggest_similar_files(&norm_path, 4);
                    }
                    format!("file '{}' not found in index", path_part)
                } else {
                    if suggestions.is_empty() {
                        if let Some(f) = self.find_indexed_file(&norm_path) {
                            if let Some(sids) = self.symbols_by_file.get(&f.id) {
                                suggestions = sids
                                    .iter()
                                    .filter_map(|id| self.symbols.get(id))
                                    .take(5)
                                    .map(|s| format!("{}:{}", f.path, s.qualified_name))
                                    .collect();
                            }
                        }
                    }
                    format!("symbol '{}' not found in '{}'", sym_part, path_part)
                };
                unresolved.push(UnresolvedSliceSpec {
                    spec: spec.to_string(),
                    reason,
                    suggestions,
                });
            } else {
                let mut suggestions: Vec<String> = global_symbol_lookup(spec)
                    .into_iter()
                    .take(5)
                    .map(|s| {
                        format!(
                            "{}:{} (L{}-{})",
                            s.file_path, s.qualified_name, s.start_line, s.end_line
                        )
                    })
                    .collect();
                if suggestions.is_empty() && (spec.contains('/') || spec.contains('\\') || spec.contains('.')) {
                    suggestions = self.suggest_similar_files(spec, 4);
                }
                unresolved.push(UnresolvedSliceSpec {
                    spec: spec.to_string(),
                    reason: format!("no file or symbol matched '{}'", spec),
                    suggestions,
                });
            }
        }
        (out, unresolved)
    }

    fn find_indexed_file(&self, norm: &str) -> Option<&FileRecord> {
        let lower = norm.trim_start_lit("./").to_ascii_lowercase();
        self.files
            .values()
            .filter(|f| f.path.eq_ignore_ascii_case(&lower))
            .min_by_key(|f| &f.path)
            .or_else(|| {
                self.files
                    .values()
                    .filter(|f| f.path.to_ascii_lowercase().ends_with(&format!("/{}", lower)))
                    .min_by_key(|f| (f.path.len(), &f.path))
            })
    }

    fn resolve_indexed_file_path(&self, norm: &str) -> Option<String> {
        self.find_indexed_file(norm).map(|f| f.path.clone())
    }

    fn suggest_similar_files(&self, raw_path: &str, limit: usize) -> Vec<String> {
        let norm = raw_path.replace('\\', "/").to_ascii_lowercase();
        let tail = norm.rsplit('/').next().unwrap_or(&norm);
        let stem = tail.split('.').next().unwrap_or(tail);
        if stem.len() < 2 {
            return Vec::new();
        }
        let mut hits: Vec<&str> = self
            .files
            .values()
            .filter(|f| {
                let fp = f.path.to_ascii_lowercase();
                fp.contains(tail) || fp.contains(stem)
            })
            .map(|f| f.path.as_str())
            .collect();
        hits.sort_by_key(|p| (usize::from(!p.to_ascii_lowercase().ends_with(tail)), p.len(), *p));
        hits.into_iter().take(limit).map(|s| s.to_string()).collect()
    }

    /// Resolve a batch of file paths (exact or suffix match) into compact AST outlines (`ripgraph slice --outline`).
    pub fn resolve_file_outlines(&self, specs: &[String]) -> Vec<(&FileRecord, Vec<&Symbol>)> {
        let mut out = Vec::new();
        let mut seen_fids: HashSet<i64> = HashSet::new();
        for raw in specs {
            let norm = raw.trim().replace('\\', "/");
            if norm.is_empty() {
                continue;
            }
            let lower = norm.to_ascii_lowercase();
            // Exact match first, then suffix match (prefer shortest path)
            let matched = self
                .files
                .values()
                .filter(|f| f.path.eq_ignore_ascii_case(&lower))
                .min_by_key(|f| &f.path)
                .or_else(|| {
                    self.files
                        .values()
                        .filter(|f| {
                            let fp = f.path.to_ascii_lowercase();
                            fp.ends_with(&lower) || fp.contains(&lower)
                        })
                        .min_by_key(|f| (f.path.len(), &f.path))
                });
            if let Some(file) = matched {
                if !seen_fids.insert(file.id) {
                    continue;
                }
                let mut syms: Vec<&Symbol> = self
                    .symbols_by_file
                    .get(&file.id)
                    .map(|ids| ids.iter().filter_map(|id| self.symbols.get(id)).collect())
                    .unwrap_or_default();
                syms.sort_by_key(|s| s.content_key());
                out.push((file, syms));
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
            .min_by_key(|s| (s.end_line.saturating_sub(s.start_line), s.id))
    }

    fn find_overlapping_symbols_label(&self, rel_path: &str, start: usize, end: usize) -> Option<String> {
        let lower = rel_path.to_ascii_lowercase();
        let file = self
            .files
            .values()
            .find(|f| f.path.to_ascii_lowercase() == lower || f.path.to_ascii_lowercase().ends_with(&lower))?;
        let sids = self.symbols_by_file.get(&file.id)?;
        let mut syms: Vec<&Symbol> = sids
            .iter()
            .filter_map(|id| self.symbols.get(id))
            .filter(|s| s.start_line <= end && s.end_line >= start)
            .collect();
        if syms.is_empty() {
            return None;
        }
        // Prefer symbols that start inside [start..=end] over trailing tails of earlier functions
        syms.sort_by_key(|s| (usize::from(s.start_line < start), s.start_line));
        let labels: Vec<String> = syms
            .iter()
            .take(3)
            .map(|s| format!("{} (L{}-{})", s.qualified_name, s.start_line, s.end_line))
            .collect();
        Some(labels.join(", "))
    }

    /// Find up to 3 shortest directed call/inheritance paths between two symbols (`from_query` -> `to_query`)
    /// using BFS up to `max_hops`. When `from_query` or `to_query` is ambiguous (e.g. multiple `main`
    /// functions in a Cargo workspace), checks the top matching pair first and automatically falls back
    /// across other matching candidates so `path main target_fn` finds the connected `main`!
    pub fn find_shortest_paths(
        &self,
        from_query: &str,
        to_query: &str,
        max_hops: usize,
    ) -> anyhow::Result<(Symbol, Symbol, Vec<Vec<(Symbol, Option<usize>)>>)> {
        let from_cands: Vec<Symbol> = narrow_path_candidates(
            self.find_target_symbols(from_query)
                .into_iter()
                .take(32)
                .collect(),
            from_query,
        );
        if from_cands.is_empty() {
            bail!("No source symbol matched '{}'", from_query);
        }
        let mut to_cands: Vec<Symbol> = narrow_path_candidates(
            self.find_target_symbols(to_query)
                .into_iter()
                .take(32)
                .collect(),
            to_query,
        );
        if to_cands.is_empty() {
            bail!("No destination symbol matched '{}'", to_query);
        }
        let allow_self_path = from_query.trim().eq_ignore_ascii_case(to_query.trim());
        if from_cands.len() == 1 && to_cands.len() > 1 {
            let from_p = from_cands[0].file_path.clone();
            to_cands.sort_by_key(|s| std::cmp::Reverse(shared_dir_prefix_depth(&s.file_path, &from_p)));
        }

        let limit = max_hops.clamp(1, 10);
        let bfs_pair = |src_id: i64, dst_id: i64| -> Vec<Vec<(i64, Option<usize>)>> {
            if src_id == dst_id {
                return if allow_self_path {
                    vec![vec![(src_id, None)]]
                } else {
                    Vec::new()
                };
            }
            let mut queue: std::collections::VecDeque<Vec<(i64, Option<usize>)>> =
                std::collections::VecDeque::new();
            queue.push_back(vec![(src_id, None)]);
            let mut best_len: Option<usize> = None;
            let mut found: Vec<Vec<(i64, Option<usize>)>> = Vec::new();
            let mut visited_depth: HashMap<i64, usize> = HashMap::new();
            visited_depth.insert(src_id, 0);

            while let Some(path) = queue.pop_front() {
                let cur_hops = path.len() - 1;
                if let Some(bl) = best_len {
                    if cur_hops >= bl {
                        continue;
                    }
                }
                if cur_hops >= limit {
                    continue;
                }
                let cur_id = path.last().unwrap().0;
                if let Some(out_edges) = self.sym_out.get(&cur_id) {
                    let mut nexts: Vec<(i64, Option<usize>)> = Vec::new();
                    for &eidx in out_edges {
                        let e = &self.edges[eidx];
                        if !matches!(
                            e.kind,
                            EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                        ) || e.detail.as_ref() == "nested_def"
                        {
                            continue;
                        }
                        let Some(dst) = e.dst_symbol_id else {
                            continue;
                        };
                        if path.iter().any(|(id, _)| *id == dst) {
                            continue;
                        }
                        nexts.push((dst, e.line));
                    }
                    // Keep the earliest call site per destination before the three-path cap.
                    // Prefer neighbors sharing a longer directory prefix with the current node and
                    // destination so monorepos (e.g. `guava/` vs `android/guava/`) stay in-tree
                    // instead of drifting toward alphabetically earlier paths.
                    let cur_path = self
                        .symbols
                        .get(&cur_id)
                        .map(|s| s.file_path.as_str())
                        .unwrap_or("");
                    let dst_goal_path = self
                        .symbols
                        .get(&dst_id)
                        .map(|s| s.file_path.as_str())
                        .unwrap_or("");
                    nexts.sort_by_key(|(id, ln)| (*id, *ln));
                    nexts.dedup_by_key(|(id, _)| *id);
                    nexts.sort_by_key(|(id, ln)| {
                        let s = self.symbols.get(id);
                        let p = s.map(|sym| sym.file_path.as_str()).unwrap_or("");
                        (
                            std::cmp::Reverse(shared_dir_prefix_depth(p, cur_path)),
                            std::cmp::Reverse(shared_dir_prefix_depth(p, dst_goal_path)),
                            s.map(Symbol::content_key),
                            *ln,
                        )
                    });

                    for (dst, line) in nexts {
                        let next_hops = cur_hops + 1;
                        if dst == dst_id {
                            let mut full = path.clone();
                            full.push((dst, line));
                            best_len = Some(next_hops);
                            found.push(full);
                            if found.len() >= 3 {
                                break;
                            }
                            continue;
                        }
                        let prev_d = visited_depth.get(&dst).copied().unwrap_or(usize::MAX);
                        if next_hops <= prev_d {
                            visited_depth.insert(dst, next_hops);
                            let mut next_path = path.clone();
                            next_path.push((dst, line));
                            queue.push_back(next_path);
                        }
                    }
                    if found.len() >= 3 {
                        break;
                    }
                }
            }
            found
        };

        // 1. Try top-ranked pair first; if connected, return immediately
        let mut chosen_from = from_cands[0].clone();
        let mut chosen_to = to_cands[0].clone();
        let mut best_found = bfs_pair(chosen_from.id, chosen_to.id);

        // 2. If top pair has no directed path, search remaining matching candidates (preferring shortest hop count)
        if best_found.is_empty() && (from_cands.len() > 1 || to_cands.len() > 1) {
            let mut best_hops = usize::MAX;
            for f in &from_cands {
                for t in &to_cands {
                    if (f.id == chosen_from.id && t.id == chosen_to.id) || f.id == t.id {
                        continue;
                    }
                    let paths = bfs_pair(f.id, t.id);
                    if let Some(first_p) = paths.first() {
                        let hops = first_p.len().saturating_sub(1);
                        if hops < best_hops {
                            best_hops = hops;
                            chosen_from = f.clone();
                            chosen_to = t.clone();
                            best_found = paths;
                        }
                    }
                }
            }
        }

        let resolved_paths: Vec<Vec<(Symbol, Option<usize>)>> = best_found
            .into_iter()
            .map(|p| {
                p.into_iter()
                    .filter_map(|(sid, ln)| self.symbols.get(&sid).cloned().map(|s| (s, ln)))
                    .collect()
            })
            .collect();

        Ok((chosen_from, chosen_to, resolved_paths))
    }

    /// Map a `(rel_path, line)` to its narrowest enclosing AST symbol.
    pub fn enclosing_symbol_at(&self, rel_path: &str, line: usize) -> Option<Symbol> {
        let norm = rel_path.replace('\\', "/").to_ascii_lowercase();
        let fid = self
            .files
            .values()
            .find(|f| f.path.to_ascii_lowercase() == norm)
            .map(|f| f.id)?;
        let syms = self.symbols_by_file.get(&fid)?;
        syms.iter()
            .filter_map(|sid| self.symbols.get(sid))
            .filter(|s| s.start_line <= line && line <= s.end_line)
            .min_by_key(|s| (s.end_line.saturating_sub(s.start_line), s.id))
            .cloned()
    }

    /// Map a `(rel_path, line)` to its narrowest non-`@nested` enclosing AST symbol (used by `diff`
    /// so editing several handlers inside one React component collapses to the component).
    pub fn enclosing_non_nested_symbol_at(&self, rel_path: &str, line: usize) -> Option<Symbol> {
        let norm = rel_path.replace('\\', "/").to_ascii_lowercase();
        let fid = self
            .files
            .values()
            .find(|f| f.path.to_ascii_lowercase() == norm)
            .map(|f| f.id)?;
        let syms = self.symbols_by_file.get(&fid)?;
        syms.iter()
            .filter_map(|sid| self.symbols.get(sid))
            .filter(|s| {
                !crate::model::is_nested_sig(&s.signature)
                    && s.start_line <= line
                    && line <= s.end_line
            })
            .min_by_key(|s| (s.end_line.saturating_sub(s.start_line), s.id))
            .cloned()
            .or_else(|| self.enclosing_symbol_at(rel_path, line))
    }

    /// Detect circular dependencies among non-test code files using Tarjan's SCC algorithm (<5ms).
    pub fn find_file_cycles(&self) -> Vec<Vec<String>> {
        self.find_file_cycles_with_options(false)
    }

    pub fn find_file_cycles_with_options(&self, include_type_only: bool) -> Vec<Vec<String>> {
        let mut adj: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut nodes: Vec<i64> = self
            .files
            .values()
            .filter(|f| !f.is_test && f.language.is_code())
            .map(|f| f.id)
            .collect();
        nodes.sort_unstable();
        let node_set: HashSet<i64> = nodes.iter().copied().collect();

        for e in self.edges_ordered() {
            if e.src_file_id == e.dst_file_id {
                continue;
            }
            if !matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
            ) {
                continue;
            }
            // Only traverse high-confidence structural edges (`weight >= 0.80`) within compatible
            // language families so heuristic `unique_global` (0.55) / `low_conf_global` (0.35) guesses
            // or cross-language `.mjs` <-> `.rs` collisions never collapse workspaces into giant fake cycles!
            if e.weight < 0.80 {
                continue;
            }
            let (Some(sf), Some(df)) = (
                self.files.get(&e.src_file_id),
                self.files.get(&e.dst_file_id),
            ) else {
                continue;
            };
            let is_js = |l: crate::model::Language| {
                matches!(
                    l,
                    crate::model::Language::TypeScript
                        | crate::model::Language::Tsx
                        | crate::model::Language::JavaScript
                )
            };
            // In Python and TypeScript/JS, circular dependencies are top-level load-time import cycles:
            // `if TYPE_CHECKING:` / `import type` / erased `interface`/`type` imports, lazy in-function
            // imports, and runtime method calls never cause load-time circular dependencies!
            if sf.language == crate::model::Language::Python
                && df.language == crate::model::Language::Python
            {
                if e.kind != EdgeKind::Imports
                    || e.detail.starts_with("lazy_import:")
                    || (!include_type_only && e.detail.starts_with("type_checking:"))
                {
                    continue;
                }
            }
            if is_js(sf.language) && is_js(df.language) {
                if e.kind != EdgeKind::Imports
                    || e.detail.starts_with("lazy_import:")
                    || e.detail.starts_with("barrel_resolved:")
                    || (!include_type_only
                        && (e.detail.starts_with("type_checking:")
                            || e.detail.starts_with("type_only:")))
                {
                    continue;
                }
            }
            // In Go, all `.go` files in the same directory belong to a single Go package
            // (one compilation unit), so cross-file references within the same directory are never cycles.
            if sf.language == crate::model::Language::Go
                && df.language == crate::model::Language::Go
            {
                let sp = sf.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                let dp = df.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                if sp == dp {
                    continue;
                }
            }
            // In Rust, `mod foo;` (`mod_decl:`) in `lib.rs`/`mod.rs` is module-tree ownership,
            // and Rust/Python barrel `reexport:` facades (`lib.rs`/`mod.rs`/`__init__.py`) re-export
            // child modules — neither is a circular runtime dependency when a child writes `use crate::...`!
            // NOTE: TypeScript/JS `index.ts`/`index.js` barrels ARE evaluated at runtime in ESM/CJS,
            // so a child file importing back through its own barrel forms a real runtime cycle!
            if e.kind == EdgeKind::Imports {
                if e.detail.starts_with("mod_decl:") {
                    continue;
                }
                let is_barrel_file = sf.path.ends_with("/lib.rs")
                    || sf.path == "src/lib.rs"
                    || sf.path.ends_with("/mod.rs")
                    || sf.path.ends_with("/__init__.py");
                if is_barrel_file && e.detail.starts_with("reexport:") {
                    continue;
                }
            }
            let is_c = |l: crate::model::Language| {
                matches!(l, crate::model::Language::C | crate::model::Language::Cpp)
            };
            let lang_ok = sf.language == df.language
                || (is_js(sf.language) && is_js(df.language))
                || (is_c(sf.language) && is_c(df.language));
            if !lang_ok {
                continue;
            }
            if node_set.contains(&e.src_file_id) && node_set.contains(&e.dst_file_id) {
                adj.entry(e.src_file_id).or_default().push(e.dst_file_id);
            }
        }
        for list in adj.values_mut() {
            list.sort_unstable();
            list.dedup();
        }

        let sccs = tarjan_sccs(&nodes, &adj);
        let mut cycles: Vec<Vec<String>> = sccs
            .into_iter()
            .filter(|scc| scc.len() >= 2)
            .map(|scc| {
                let mut paths: Vec<String> = scc
                    .into_iter()
                    .filter_map(|id| self.files.get(&id).map(|f| f.path.clone()))
                    .collect();
                paths.sort();
                paths
            })
            .collect();
        cycles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        cycles
    }

    /// Detect circular dependencies at the 2-segment module level using Tarjan's SCC algorithm.
    pub fn find_module_cycles(&self) -> Vec<Vec<String>> {
        self.find_module_cycles_with_options(false)
    }

    pub fn find_module_cycles_with_options(&self, include_type_only: bool) -> Vec<Vec<String>> {
        let mod_of = |path: &str| -> String {
            let parts: Vec<&str> = path.split('/').collect();
            if parts.len() <= 1 {
                "<root>".to_string()
            } else if parts.len() == 2 {
                parts[0].to_string()
            } else {
                format!("{}/{}", parts[0], parts[1])
            }
        };

        let mut mod_to_id: HashMap<String, i64> = HashMap::new();
        let mut id_to_mod: Vec<String> = Vec::new();
        let mut intern = |m: String| -> i64 {
            if let Some(&id) = mod_to_id.get(&m) {
                id
            } else {
                let id = id_to_mod.len() as i64;
                id_to_mod.push(m.clone());
                mod_to_id.insert(m, id);
                id
            }
        };

        let mut adj: HashMap<i64, Vec<i64>> = HashMap::new();
        for e in self.edges_ordered() {
            if !matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
            ) {
                continue;
            }
            if e.weight < 0.80 {
                continue;
            }
            let (Some(sf), Some(df)) = (
                self.files.get(&e.src_file_id),
                self.files.get(&e.dst_file_id),
            ) else {
                continue;
            };
            let is_js = |l: crate::model::Language| {
                matches!(
                    l,
                    crate::model::Language::TypeScript
                        | crate::model::Language::Tsx
                        | crate::model::Language::JavaScript
                )
            };
            // In Python and TypeScript/JS, circular dependencies are top-level load-time import cycles:
            // `if TYPE_CHECKING:` / `import type` / erased `interface`/`type` imports, lazy in-function
            // imports, and runtime method calls never cause load-time circular dependencies!
            if sf.language == crate::model::Language::Python
                && df.language == crate::model::Language::Python
            {
                if e.kind != EdgeKind::Imports
                    || e.detail.starts_with("lazy_import:")
                    || (!include_type_only && e.detail.starts_with("type_checking:"))
                {
                    continue;
                }
            }
            if is_js(sf.language) && is_js(df.language) {
                if e.kind != EdgeKind::Imports
                    || e.detail.starts_with("lazy_import:")
                    || e.detail.starts_with("barrel_resolved:")
                    || (!include_type_only
                        && (e.detail.starts_with("type_checking:")
                            || e.detail.starts_with("type_only:")))
                {
                    continue;
                }
            }
            // In Go, all `.go` files in the same directory belong to a single Go package
            // (one compilation unit), so cross-file references within the same directory are never cycles.
            if sf.language == crate::model::Language::Go
                && df.language == crate::model::Language::Go
            {
                let sp = sf.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                let dp = df.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                if sp == dp {
                    continue;
                }
            }
            // In Rust, `mod foo;` (`mod_decl:`) in `lib.rs`/`mod.rs` is module-tree ownership,
            // and Rust/Python barrel `reexport:` facades (`lib.rs`/`mod.rs`/`__init__.py`) re-export
            // child modules — neither is a circular runtime dependency when a child writes `use crate::...`!
            // NOTE: TypeScript/JS `index.ts`/`index.js` barrels ARE evaluated at runtime in ESM/CJS,
            // so a child file importing back through its own barrel forms a real runtime cycle!
            if e.kind == EdgeKind::Imports {
                if e.detail.starts_with("mod_decl:") {
                    continue;
                }
                let is_barrel_file = sf.path.ends_with("/lib.rs")
                    || sf.path == "src/lib.rs"
                    || sf.path.ends_with("/mod.rs")
                    || sf.path.ends_with("/__init__.py");
                if is_barrel_file && e.detail.starts_with("reexport:") {
                    continue;
                }
            }
            if sf.is_test || df.is_test || !sf.language.is_code() || !df.language.is_code() {
                continue;
            }
            let is_c = |l: crate::model::Language| {
                matches!(l, crate::model::Language::C | crate::model::Language::Cpp)
            };
            if !(sf.language == df.language
                || (is_js(sf.language) && is_js(df.language))
                || (is_c(sf.language) && is_c(df.language)))
            {
                continue;
            }
            let sm = mod_of(&sf.path);
            let dm = mod_of(&df.path);
            if sm != dm {
                let sid = intern(sm);
                let did = intern(dm);
                adj.entry(sid).or_default().push(did);
            }
        }
        for list in adj.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        let nodes: Vec<i64> = (0..id_to_mod.len() as i64).collect();
        let sccs = tarjan_sccs(&nodes, &adj);
        let mut cycles: Vec<Vec<String>> = sccs
            .into_iter()
            .filter(|scc| scc.len() >= 2)
            .map(|scc| {
                let mut mods: Vec<String> = scc
                    .into_iter()
                    .filter_map(|id| id_to_mod.get(id as usize).cloned())
                    .collect();
                mods.sort();
                mods
            })
            .collect();
        cycles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        cycles
    }

    /// Streaming Q2 fast path for `ripgraph cycles` (streams `file_edge_agg` per file into a tiny
    /// reusable buffer so peak private RAM stays ~11 MB instead of materializing all 350k agg entries).
    pub(crate) fn find_cycles_stream(
        files: &[FileRecord],
        store: &crate::store::GraphStore,
        module_level: bool,
        include_type_only: bool,
    ) -> anyhow::Result<Vec<Vec<String>>> {
        use crate::store::readagg::{
            DETAIL_CLASS_BARREL_RESOLVED, DETAIL_CLASS_LAZY_IMPORT, DETAIL_CLASS_MOD_DECL,
            DETAIL_CLASS_REEXPORT, DETAIL_CLASS_TYPE_CHECKING, DETAIL_CLASS_TYPE_ONLY,
        };
        let is_js = |l: crate::model::Language| {
            matches!(
                l,
                crate::model::Language::TypeScript
                    | crate::model::Language::Tsx
                    | crate::model::Language::JavaScript
            )
        };
        let is_c = |l: crate::model::Language| {
            matches!(l, crate::model::Language::C | crate::model::Language::Cpp)
        };

        let mut file_by_id: crate::model::FastMap<i64, &FileRecord> =
            crate::model::FastMap::with_capacity_and_hasher(files.len(), Default::default());
        for f in files {
            if !f.is_test && f.language.is_code() {
                file_by_id.insert(f.id, f);
            }
        }

        if !module_level {
            let mut nodes: Vec<i64> = file_by_id.keys().copied().collect();
            nodes.sort_unstable();
            let mut adj: HashMap<i64, Vec<i64>> = HashMap::new();
            store.for_each_file_edge_agg(|entries| {
                for e in entries {
                    if e.src_file_id == e.dst_file_id {
                        continue;
                    }
                    if !matches!(
                        e.kind,
                        EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
                    ) || f64::from_bits(e.weight_bits) < 0.80
                    {
                        continue;
                    }
                    let (Some(&sf), Some(&df)) = (
                        file_by_id.get(&e.src_file_id),
                        file_by_id.get(&e.dst_file_id),
                    ) else {
                        continue;
                    };
                    if sf.language == crate::model::Language::Python
                        && df.language == crate::model::Language::Python
                    {
                        if e.kind != EdgeKind::Imports
                            || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                            || (!include_type_only && e.detail_class == DETAIL_CLASS_TYPE_CHECKING)
                        {
                            continue;
                        }
                    }
                    if is_js(sf.language) && is_js(df.language) {
                        if e.kind != EdgeKind::Imports
                            || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                            || e.detail_class == DETAIL_CLASS_BARREL_RESOLVED
                            || (!include_type_only
                                && (e.detail_class == DETAIL_CLASS_TYPE_CHECKING
                                    || e.detail_class == DETAIL_CLASS_TYPE_ONLY))
                        {
                            continue;
                        }
                    }
                    if sf.language == crate::model::Language::Go
                        && df.language == crate::model::Language::Go
                    {
                        let sp = sf.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                        let dp = df.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                        if sp == dp {
                            continue;
                        }
                    }
                    if e.kind == EdgeKind::Imports {
                        if e.detail_class == DETAIL_CLASS_MOD_DECL {
                            continue;
                        }
                        let is_barrel_file = sf.path.ends_with("/lib.rs")
                            || sf.path == "src/lib.rs"
                            || sf.path.ends_with("/mod.rs")
                            || sf.path.ends_with("/__init__.py");
                        if is_barrel_file && e.detail_class == DETAIL_CLASS_REEXPORT {
                            continue;
                        }
                    }
                    if !(sf.language == df.language
                        || (is_js(sf.language) && is_js(df.language))
                        || (is_c(sf.language) && is_c(df.language)))
                    {
                        continue;
                    }
                    adj.entry(e.src_file_id).or_default().push(e.dst_file_id);
                }
            })?;
            for list in adj.values_mut() {
                list.sort_unstable();
                list.dedup();
            }
            let sccs = tarjan_sccs(&nodes, &adj);
            let mut cycles: Vec<Vec<String>> = sccs
                .into_iter()
                .filter(|scc| scc.len() >= 2)
                .map(|scc| {
                    let mut paths: Vec<String> = scc
                        .into_iter()
                        .filter_map(|id| file_by_id.get(&id).map(|f| f.path.clone()))
                        .collect();
                    paths.sort();
                    paths
                })
                .collect();
            cycles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
            return Ok(cycles);
        }

        let mut mod_to_id: crate::model::FastMap<String, i64> = crate::model::FastMap::default();
        let mut id_to_mod: Vec<String> = Vec::new();
        let mut file_mod: crate::model::FastMap<i64, i64> =
            crate::model::FastMap::with_capacity_and_hasher(file_by_id.len(), Default::default());
        for (&fid, &f) in &file_by_id {
            let mut parts = f.path.split('/');
            let m = match (parts.next(), parts.next(), parts.next()) {
                (Some(a), Some(b), Some(_)) => format!("{}/{}", a, b),
                (Some(a), Some(_), None) => a.to_string(),
                _ => "<root>".to_string(),
            };
            let mid = if let Some(&id) = mod_to_id.get(&m) {
                id
            } else {
                let id = id_to_mod.len() as i64;
                id_to_mod.push(m.clone());
                mod_to_id.insert(m, id);
                id
            };
            file_mod.insert(fid, mid);
        }

        let mut adj: HashMap<i64, Vec<i64>> = HashMap::new();
        store.for_each_file_edge_agg(|entries| {
            for e in entries {
                if !matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
                ) || f64::from_bits(e.weight_bits) < 0.80
                {
                    continue;
                }
                let (Some(&sf), Some(&df)) = (
                    file_by_id.get(&e.src_file_id),
                    file_by_id.get(&e.dst_file_id),
                ) else {
                    continue;
                };
                if sf.language == crate::model::Language::Python
                    && df.language == crate::model::Language::Python
                {
                    if e.kind != EdgeKind::Imports
                        || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                        || (!include_type_only && e.detail_class == DETAIL_CLASS_TYPE_CHECKING)
                    {
                        continue;
                    }
                }
                if is_js(sf.language) && is_js(df.language) {
                    if e.kind != EdgeKind::Imports
                        || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                        || e.detail_class == DETAIL_CLASS_BARREL_RESOLVED
                        || (!include_type_only
                            && (e.detail_class == DETAIL_CLASS_TYPE_CHECKING
                                || e.detail_class == DETAIL_CLASS_TYPE_ONLY))
                    {
                        continue;
                    }
                }
                if sf.language == crate::model::Language::Go
                    && df.language == crate::model::Language::Go
                {
                    let sp = sf.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                    let dp = df.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                    if sp == dp {
                        continue;
                    }
                }
                if e.kind == EdgeKind::Imports {
                    if e.detail_class == DETAIL_CLASS_MOD_DECL {
                        continue;
                    }
                    let is_barrel_file = sf.path.ends_with("/lib.rs")
                        || sf.path == "src/lib.rs"
                        || sf.path.ends_with("/mod.rs")
                        || sf.path.ends_with("/__init__.py");
                    if is_barrel_file && e.detail_class == DETAIL_CLASS_REEXPORT {
                        continue;
                    }
                }
                if !(sf.language == df.language
                    || (is_js(sf.language) && is_js(df.language))
                    || (is_c(sf.language) && is_c(df.language)))
                {
                    continue;
                }
                let sm = file_mod[&e.src_file_id];
                let dm = file_mod[&e.dst_file_id];
                if sm != dm {
                    adj.entry(sm).or_default().push(dm);
                }
            }
        })?;
        for list in adj.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        let nodes: Vec<i64> = (0..id_to_mod.len() as i64).collect();
        let sccs = tarjan_sccs(&nodes, &adj);
        let mut cycles: Vec<Vec<String>> = sccs
            .into_iter()
            .filter(|scc| scc.len() >= 2)
            .map(|scc| {
                let mut mods: Vec<String> = scc
                    .into_iter()
                    .filter_map(|id| id_to_mod.get(id as usize).cloned())
                    .collect();
                mods.sort();
                mods
            })
            .collect();
        cycles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        Ok(cycles)
    }

    /// Q2 fast path: detect file or module cycles directly from `files` + `file_edge_agg`
    /// without scanning `edges` or building `CodeGraph`.
    pub(crate) fn find_cycles_from_agg(
        files: &[FileRecord],
        agg: &[crate::store::readagg::FileAggEntry],
        module_level: bool,
        include_type_only: bool,
    ) -> Vec<Vec<String>> {
        use crate::store::readagg::{
            DETAIL_CLASS_BARREL_RESOLVED, DETAIL_CLASS_LAZY_IMPORT, DETAIL_CLASS_MOD_DECL,
            DETAIL_CLASS_REEXPORT, DETAIL_CLASS_TYPE_CHECKING, DETAIL_CLASS_TYPE_ONLY,
        };
        let is_js = |l: crate::model::Language| {
            matches!(
                l,
                crate::model::Language::TypeScript
                    | crate::model::Language::Tsx
                    | crate::model::Language::JavaScript
            )
        };
        let is_c = |l: crate::model::Language| {
            matches!(l, crate::model::Language::C | crate::model::Language::Cpp)
        };

        let mut file_by_id: crate::model::FastMap<i64, &FileRecord> =
            crate::model::FastMap::with_capacity_and_hasher(files.len(), Default::default());
        for f in files {
            if !f.is_test && f.language.is_code() {
                file_by_id.insert(f.id, f);
            }
        }

        if !module_level {
            let mut nodes: Vec<i64> = file_by_id.keys().copied().collect();
            nodes.sort_unstable();
            let mut adj: HashMap<i64, Vec<i64>> = HashMap::new();
            for e in agg {
                if e.src_file_id == e.dst_file_id {
                    continue;
                }
                if !matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
                ) || f64::from_bits(e.weight_bits) < 0.80
                {
                    continue;
                }
                let (Some(&sf), Some(&df)) = (
                    file_by_id.get(&e.src_file_id),
                    file_by_id.get(&e.dst_file_id),
                ) else {
                    continue;
                };
                if sf.language == crate::model::Language::Python
                    && df.language == crate::model::Language::Python
                {
                    if e.kind != EdgeKind::Imports
                        || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                        || (!include_type_only && e.detail_class == DETAIL_CLASS_TYPE_CHECKING)
                    {
                        continue;
                    }
                }
                if is_js(sf.language) && is_js(df.language) {
                    if e.kind != EdgeKind::Imports
                        || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                        || e.detail_class == DETAIL_CLASS_BARREL_RESOLVED
                        || (!include_type_only
                            && (e.detail_class == DETAIL_CLASS_TYPE_CHECKING
                                || e.detail_class == DETAIL_CLASS_TYPE_ONLY))
                    {
                        continue;
                    }
                }
                if sf.language == crate::model::Language::Go
                    && df.language == crate::model::Language::Go
                {
                    let sp = sf.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                    let dp = df.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                    if sp == dp {
                        continue;
                    }
                }
                if e.kind == EdgeKind::Imports {
                    if e.detail_class == DETAIL_CLASS_MOD_DECL {
                        continue;
                    }
                    let is_barrel_file = sf.path.ends_with("/lib.rs")
                        || sf.path == "src/lib.rs"
                        || sf.path.ends_with("/mod.rs")
                        || sf.path.ends_with("/__init__.py");
                    if is_barrel_file && e.detail_class == DETAIL_CLASS_REEXPORT {
                        continue;
                    }
                }
                if !(sf.language == df.language
                    || (is_js(sf.language) && is_js(df.language))
                    || (is_c(sf.language) && is_c(df.language)))
                {
                    continue;
                }
                adj.entry(e.src_file_id).or_default().push(e.dst_file_id);
            }
            for list in adj.values_mut() {
                list.sort_unstable();
                list.dedup();
            }
            let sccs = tarjan_sccs(&nodes, &adj);
            let mut cycles: Vec<Vec<String>> = sccs
                .into_iter()
                .filter(|scc| scc.len() >= 2)
                .map(|scc| {
                    let mut paths: Vec<String> = scc
                        .into_iter()
                        .filter_map(|id| file_by_id.get(&id).map(|f| f.path.clone()))
                        .collect();
                    paths.sort();
                    paths
                })
                .collect();
            cycles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
            return cycles;
        }

        // Module-level cycles: precompute module id per file once (Q7).
        let mut mod_to_id: crate::model::FastMap<String, i64> = crate::model::FastMap::default();
        let mut id_to_mod: Vec<String> = Vec::new();
        let mut file_mod: crate::model::FastMap<i64, i64> =
            crate::model::FastMap::with_capacity_and_hasher(file_by_id.len(), Default::default());
        for (&fid, &f) in &file_by_id {
            let mut parts = f.path.split('/');
            let p0 = parts.next();
            let p1 = parts.next();
            let p2 = parts.next();
            let m = match (p0, p1, p2) {
                (Some(a), Some(b), Some(_)) => format!("{}/{}", a, b),
                (Some(a), Some(_), None) => a.to_string(),
                _ => "<root>".to_string(),
            };
            let mid = if let Some(&id) = mod_to_id.get(&m) {
                id
            } else {
                let id = id_to_mod.len() as i64;
                id_to_mod.push(m.clone());
                mod_to_id.insert(m, id);
                id
            };
            file_mod.insert(fid, mid);
        }

        let mut adj: HashMap<i64, Vec<i64>> = HashMap::new();
        for e in agg {
            if !matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
            ) || f64::from_bits(e.weight_bits) < 0.80
            {
                continue;
            }
            let (Some(&sf), Some(&df)) = (
                file_by_id.get(&e.src_file_id),
                file_by_id.get(&e.dst_file_id),
            ) else {
                continue;
            };
            if sf.language == crate::model::Language::Python
                && df.language == crate::model::Language::Python
            {
                if e.kind != EdgeKind::Imports
                    || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                    || (!include_type_only && e.detail_class == DETAIL_CLASS_TYPE_CHECKING)
                {
                    continue;
                }
            }
            if is_js(sf.language) && is_js(df.language) {
                if e.kind != EdgeKind::Imports
                    || e.detail_class == DETAIL_CLASS_LAZY_IMPORT
                    || e.detail_class == DETAIL_CLASS_BARREL_RESOLVED
                    || (!include_type_only
                        && (e.detail_class == DETAIL_CLASS_TYPE_CHECKING
                            || e.detail_class == DETAIL_CLASS_TYPE_ONLY))
                {
                    continue;
                }
            }
            if sf.language == crate::model::Language::Go
                && df.language == crate::model::Language::Go
            {
                let sp = sf.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                let dp = df.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                if sp == dp {
                    continue;
                }
            }
            if e.kind == EdgeKind::Imports {
                if e.detail_class == DETAIL_CLASS_MOD_DECL {
                    continue;
                }
                let is_barrel_file = sf.path.ends_with("/lib.rs")
                    || sf.path == "src/lib.rs"
                    || sf.path.ends_with("/mod.rs")
                    || sf.path.ends_with("/__init__.py");
                if is_barrel_file && e.detail_class == DETAIL_CLASS_REEXPORT {
                    continue;
                }
            }
            if !(sf.language == df.language
                || (is_js(sf.language) && is_js(df.language))
                || (is_c(sf.language) && is_c(df.language)))
            {
                continue;
            }
            let sm = file_mod[&e.src_file_id];
            let dm = file_mod[&e.dst_file_id];
            if sm != dm {
                adj.entry(sm).or_default().push(dm);
            }
        }
        for list in adj.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        let nodes: Vec<i64> = (0..id_to_mod.len() as i64).collect();
        let sccs = tarjan_sccs(&nodes, &adj);
        let mut cycles: Vec<Vec<String>> = sccs
            .into_iter()
            .filter(|scc| scc.len() >= 2)
            .map(|scc| {
                let mut mods: Vec<String> = scc
                    .into_iter()
                    .filter_map(|id| id_to_mod.get(id as usize).cloned())
                    .collect();
                mods.sort();
                mods
            })
            .collect();
        cycles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        cycles
    }

    /// Q6: Dense Louvain modularity move loop with sorted neighbor lists and reused scratch buffer
    /// (bit-identical to original `Vec<HashMap<usize, FixedSum>>` loop).
    fn run_louvain_dense_moves(adj: &[Vec<(usize, FixedSum)>]) -> Vec<usize> {
        let n = adj.len();
        let mut ki = vec![FixedSum::default(); n];
        let mut total = FixedSum::default();
        for (degree, neighbors) in ki.iter_mut().zip(adj) {
            for &(_, weight) in neighbors {
                degree.0 += weight.0;
            }
            total.0 += degree.0;
        }
        let total_m2 = total.value();

        let mut comm: Vec<usize> = (0..n).collect();
        if total_m2 <= 1e-9 {
            return comm;
        }
        let mut sigma_tot = ki.clone();
        let mut neigh_weights = vec![0i128; n];
        let mut seen_mark = vec![0u32; n];
        let mut mark_epoch = 0u32;
        let mut touched: Vec<usize> = Vec::with_capacity(64);

        for _pass in 0..12 {
            let mut moved = false;
            for i in 0..n {
                if adj[i].is_empty() {
                    continue;
                }
                let c_old = comm[i];
                sigma_tot[c_old].0 -= ki[i].0;

                mark_epoch = mark_epoch.wrapping_add(1);
                if mark_epoch == 0 {
                    seen_mark.fill(0);
                    mark_epoch = 1;
                }
                touched.clear();
                for &(nbr, w) in &adj[i] {
                    let c = comm[nbr];
                    if seen_mark[c] != mark_epoch {
                        seen_mark[c] = mark_epoch;
                        neigh_weights[c] = w.0;
                        touched.push(c);
                    } else {
                        neigh_weights[c] += w.0;
                    }
                }
                touched.sort_unstable();

                let ki_val = ki[i].value();
                let mut best_c = c_old;
                let mut best_gain = 0.0_f64;
                for &c in &touched {
                    let k_i_in = FixedSum(neigh_weights[c]);
                    let gain = k_i_in.value() - (sigma_tot[c].value() * ki_val) / total_m2;
                    if gain > best_gain + 1e-9 {
                        best_gain = gain;
                        best_c = c;
                    }
                }

                comm[i] = best_c;
                sigma_tot[best_c].0 += ki[i].0;
                if best_c != c_old {
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
        comm
    }

    /// Q2 + Q6: Deterministic dense Louvain community detection directly from `files`,
    /// per-file `(symbol_count, exported_non_test_non_heading_qnames)`, and `file_edge_agg`.
    pub(crate) fn detect_louvain_communities_from_agg(
        files: &[FileRecord],
        sym_info_by_file: &crate::model::FastMap<i64, (usize, Vec<String>)>,
        agg: &[crate::store::readagg::FileAggEntry],
        focus: Option<&str>,
        precomputed_pr: Option<&HashMap<i64, f64>>,
    ) -> (Vec<CommunityCluster>, Vec<((String, String), usize)>, Vec<GodNode>) {
        let owned_pr;
        let pr = if let Some(p) = precomputed_pr {
            p
        } else {
            owned_pr = Self::compute_file_pagerank_agg(files, agg, 0.85, 20);
            &owned_pr
        };
        let focus_l = focus
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut selected: Vec<&FileRecord> = files
            .iter()
            .filter(|f| {
                if f.is_test {
                    return false;
                }
                if let Some(ref fl) = focus_l {
                    f.path.to_ascii_lowercase().contains(fl)
                } else {
                    true
                }
            })
            .collect();
        selected.sort_by(|a, b| a.path.cmp(&b.path));
        if selected.is_empty() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let n = selected.len();
        let fid_to_idx: crate::model::FastMap<i64, usize> =
            selected.iter().enumerate().map(|(i, f)| (f.id, i)).collect();

        // Collect undirected weighted pairs, then compact into dense sorted neighbor vectors.
        // Count each node's pushes first so every list is allocated once at its exact size
        // (32-byte entries; doubling would leave up to half of them unused).
        let louvain_pair = |e: &crate::store::readagg::FileAggEntry| -> Option<(usize, usize)> {
            if e.src_file_id == e.dst_file_id
                || e.count == 0
                || matches!(e.kind, EdgeKind::TestOf | EdgeKind::DocMentions)
            {
                return None;
            }
            Some((*fid_to_idx.get(&e.src_file_id)?, *fid_to_idx.get(&e.dst_file_id)?))
        };
        let mut push_counts = vec![0usize; n];
        for e in agg {
            if let Some((u, v)) = louvain_pair(e) {
                push_counts[u] += 1;
                push_counts[v] += 1;
            }
        }
        let mut raw_adj: Vec<Vec<(usize, FixedSum)>> =
            push_counts.iter().map(|&c| Vec::with_capacity(c)).collect();
        drop(push_counts);
        let mut in_deg = vec![0usize; n];
        let mut out_deg = vec![0usize; n];
        for e in agg {
            let Some((u, v)) = louvain_pair(e) else {
                continue;
            };
            let ew = f64::from_bits(e.weight_bits);
            let w = match e.kind {
                EdgeKind::Calls => ew * 1.4,
                EdgeKind::References => ew * 1.2,
                EdgeKind::Imports => ew * 1.0,
                EdgeKind::Inherits => ew * 1.3,
                EdgeKind::RouteLink => ew * 1.0,
                EdgeKind::CoChange => ew * 0.5,
                EdgeKind::TestOf | EdgeKind::DocMentions => continue,
            };
            let mut fx = FixedSum::default();
            if w.is_finite() {
                fx.0 = (e.count as i128) * ((w * FixedSum::SCALE).round() as i128);
            }
            raw_adj[u].push((v, fx));
            raw_adj[v].push((u, fx));
            out_deg[u] += e.count as usize;
            in_deg[v] += e.count as usize;
        }
        for nbrs in &mut raw_adj {
            if nbrs.len() > 1 {
                nbrs.sort_unstable_by_key(|&(v, _)| v);
                let mut write = 0usize;
                for read in 1..nbrs.len() {
                    if nbrs[read].0 == nbrs[write].0 {
                        nbrs[write].1.0 += nbrs[read].1.0;
                    } else {
                        write += 1;
                        nbrs[write] = nbrs[read];
                    }
                }
                nbrs.truncate(write + 1);
                nbrs.shrink_to_fit();
            }
        }

        let comm = Self::run_louvain_dense_moves(&raw_adj);
        drop(raw_adj);

        let mut by_comm: crate::model::FastMap<usize, Vec<usize>> = crate::model::FastMap::default();
        for (idx, &c) in comm.iter().enumerate() {
            by_comm.entry(c).or_default().push(idx);
        }
        let mut raw_clusters: Vec<(String, Vec<usize>)> = Vec::new();
        let mut name_counts: crate::model::FastMap<String, usize> = crate::model::FastMap::default();
        let mut ordered_comms: Vec<(usize, Vec<usize>)> = by_comm.into_iter().collect();
        ordered_comms.sort_by_key(|(c, _)| *c);

        for (_, idxs) in ordered_comms {
            let mut dir_counts: crate::model::FastMap<&str, usize> = crate::model::FastMap::default();
            for &idx in &idxs {
                let path = &selected[idx].path;
                let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("<root>");
                *dir_counts.entry(dir).or_insert(0) += 1;
            }
            let top_dir = dir_counts
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(d, _)| d.to_string())
                .unwrap_or_else(|| "cluster".to_string());
            let top_file = idxs
                .iter()
                .max_by(|&&a, &&b| {
                    pr.get(&selected[a].id)
                        .copied()
                        .unwrap_or(0.0)
                        .partial_cmp(&pr.get(&selected[b].id).copied().unwrap_or(0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| selected[b].path.cmp(&selected[a].path))
                })
                .map(|&idx| {
                    selected[idx]
                        .path
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .split('.')
                        .next()
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_default();
            let base_name = if idxs.len() == 1 && !top_file.is_empty() {
                format!("{}/{}", top_dir, top_file)
            } else if !top_file.is_empty() && top_dir != "<root>" {
                format!("{} ({})", top_dir, top_file)
            } else {
                top_dir
            };
            let seq = name_counts.entry(base_name.clone()).or_insert(0);
            *seq += 1;
            let final_name = if *seq == 1 {
                base_name
            } else {
                format!("{} #{}", base_name, seq)
            };
            raw_clusters.push((final_name, idxs));
        }

        let mut idx_to_cluster_name: Vec<String> = vec![String::new(); n];
        let mut clusters: Vec<CommunityCluster> = Vec::with_capacity(raw_clusters.len());
        for (cid, (name, idxs)) in raw_clusters.into_iter().enumerate() {
            let mut file_paths = Vec::with_capacity(idxs.len());
            let mut total_lines = 0usize;
            let mut total_symbols = 0usize;
            let mut pr_sum_fx = FixedSum::default();
            let mut sym_cands: Vec<(f64, &str)> = Vec::new();
            for &idx in &idxs {
                idx_to_cluster_name[idx] = name.clone();
                let f = selected[idx];
                let fpr = pr.get(&f.id).copied().unwrap_or(0.0);
                file_paths.push(f.path.clone());
                total_lines += f.line_count;
                pr_sum_fx.add(fpr);
                if let Some((cnt, qnames)) = sym_info_by_file.get(&f.id) {
                    total_symbols += *cnt;
                    for qn in qnames {
                        sym_cands.push((fpr, qn.as_str()));
                    }
                }
            }
            file_paths.sort();
            sym_cands.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(b.1))
            });
            let mut top_symbols: Vec<String> = Vec::new();
            for (_, sn) in sym_cands {
                if top_symbols.len() >= CLUSTER_TOP_SYMBOLS {
                    break;
                }
                if !top_symbols.iter().any(|s| s == sn) {
                    top_symbols.push(sn.to_string());
                }
            }
            clusters.push(CommunityCluster {
                id: cid,
                name,
                files: file_paths,
                total_lines,
                total_symbols,
                pagerank_sum: (pr_sum_fx.value() * 100.0).round() / 100.0,
                top_symbols,
            });
        }
        clusters.sort_by(|a, b| {
            b.pagerank_sum
                .partial_cmp(&a.pagerank_sum)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.files.len().cmp(&a.files.len()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.files.cmp(&b.files))
        });

        let mut cross_edges_map: crate::model::FastMap<(&str, &str), usize> =
            crate::model::FastMap::default();
        for e in agg {
            if !matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
            ) || e.count == 0
            {
                continue;
            }
            let (Some(&u), Some(&v)) = (
                fid_to_idx.get(&e.src_file_id),
                fid_to_idx.get(&e.dst_file_id),
            ) else {
                continue;
            };
            let cu = idx_to_cluster_name[u].as_str();
            let cv = idx_to_cluster_name[v].as_str();
            if cu != cv {
                *cross_edges_map.entry((cu, cv)).or_insert(0) += e.count as usize;
            }
        }
        let mut cross_edges: Vec<((String, String), usize)> = cross_edges_map
            .into_iter()
            .map(|((a, b), c)| ((a.to_string(), b.to_string()), c))
            .collect();
        cross_edges.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut god_nodes: Vec<GodNode> = (0..n)
            .map(|i| {
                let f = selected[i];
                GodNode {
                    file_path: f.path.clone(),
                    pagerank: (pr.get(&f.id).copied().unwrap_or(0.0) * 100.0).round() / 100.0,
                    in_degree: in_deg[i],
                    out_degree: out_deg[i],
                    symbols: sym_info_by_file.get(&f.id).map(|(c, _)| *c).unwrap_or(0),
                }
            })
            .collect();
        let hub_score = |g: &GodNode| -> f64 { g.pagerank * ((g.in_degree as f64) + 1.0).ln() };
        god_nodes.sort_by(|a, b| {
            hub_score(b)
                .partial_cmp(&hub_score(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.in_degree.cmp(&a.in_degree))
                .then_with(|| a.file_path.cmp(&b.file_path))
        });
        god_nodes.truncate(12);

        (clusters, cross_edges, god_nodes)
    }

    /// Pure-Rust deterministic Louvain modularity community detection over structural file edges,
    /// returning `(clusters, cross_cluster_edges, top_god_nodes)`.
    pub fn detect_louvain_communities(
        &self,
        focus: Option<&str>,
    ) -> (Vec<CommunityCluster>, Vec<((String, String), usize)>, Vec<GodNode>) {
        let pr = self.file_pagerank(None, 0.85, 20);
        let focus_l = focus
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut fids: Vec<i64> = self
            .files
            .values()
            .filter(|f| {
                if f.is_test {
                    return false;
                }
                if let Some(ref fl) = focus_l {
                    f.path.to_ascii_lowercase().contains(fl)
                } else {
                    true
                }
            })
            .map(|f| f.id)
            .collect();
        fids.sort_by(|a, b| self.files[a].path.cmp(&self.files[b].path));
        if fids.is_empty() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let fid_to_idx: HashMap<i64, usize> =
            fids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let n = fids.len();

        // Build dense sorted undirected adjacency for Louvain modularity + directed degree counts for God Nodes
        let mut raw_adj: Vec<Vec<(usize, FixedSum)>> = vec![Vec::new(); n];
        let mut in_deg = vec![0usize; n];
        let mut out_deg = vec![0usize; n];
        for e in self.edges_ordered() {
            if e.src_file_id == e.dst_file_id {
                continue;
            }
            let (Some(&u), Some(&v)) = (
                fid_to_idx.get(&e.src_file_id),
                fid_to_idx.get(&e.dst_file_id),
            ) else {
                continue;
            };
            let w = match e.kind {
                EdgeKind::Calls => e.weight * 1.4,
                EdgeKind::References => e.weight * 1.2,
                EdgeKind::Imports => e.weight * 1.0,
                EdgeKind::Inherits => e.weight * 1.3,
                EdgeKind::RouteLink => e.weight * 1.0,
                EdgeKind::CoChange => e.weight * 0.5,
                EdgeKind::TestOf | EdgeKind::DocMentions => continue,
            };
            let mut fx = FixedSum::default();
            fx.add(w);
            raw_adj[u].push((v, fx));
            raw_adj[v].push((u, fx));
            out_deg[u] += 1;
            in_deg[v] += 1;
        }
        for nbrs in &mut raw_adj {
            if nbrs.len() > 1 {
                nbrs.sort_unstable_by_key(|&(v, _)| v);
                let mut write = 0usize;
                for read in 1..nbrs.len() {
                    if nbrs[read].0 == nbrs[write].0 {
                        nbrs[write].1.0 += nbrs[read].1.0;
                    } else {
                        write += 1;
                        nbrs[write] = nbrs[read];
                    }
                }
                nbrs.truncate(write + 1);
                nbrs.shrink_to_fit();
            }
        }

        let comm = Self::run_louvain_dense_moves(&raw_adj);
        drop(raw_adj);

        // Group files by detected community (merge isolated singletons with same directory prefix)
        let mut by_comm: HashMap<usize, Vec<usize>> = HashMap::new();
        for (idx, &c) in comm.iter().enumerate() {
            by_comm.entry(c).or_default().push(idx);
        }

        let mut raw_clusters: Vec<(String, Vec<usize>)> = Vec::new();
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        let mut ordered_comms: Vec<(usize, Vec<usize>)> = by_comm.into_iter().collect();
        ordered_comms.sort_by_key(|(c, _)| *c);

        for (_, idxs) in ordered_comms {
            // Infer human-readable cluster name from dominant directory prefix or top PageRank file
            let mut dir_counts: HashMap<String, usize> = HashMap::new();
            for &idx in &idxs {
                let path = &self.files[&fids[idx]].path;
                let dir = path
                    .rsplit_once('/')
                    .map(|(d, _)| d.to_string())
                    .unwrap_or_else(|| "<root>".to_string());
                *dir_counts.entry(dir).or_insert(0) += 1;
            }
            let top_dir = dir_counts
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(d, _)| d)
                .unwrap_or_else(|| "cluster".to_string());
            let top_file = idxs
                .iter()
                .max_by(|&&a, &&b| {
                    pr.get(&fids[a])
                        .copied()
                        .unwrap_or(0.0)
                        .partial_cmp(&pr.get(&fids[b]).copied().unwrap_or(0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| {
                            self.files[&fids[b]].path.cmp(&self.files[&fids[a]].path)
                        })
                })
                .map(|&idx| {
                    self.files[&fids[idx]]
                        .path
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .split('.')
                        .next()
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_default();
            let base_name = if idxs.len() == 1 && !top_file.is_empty() {
                format!("{}/{}", top_dir, top_file)
            } else if !top_file.is_empty() && top_dir != "<root>" {
                format!("{} ({})", top_dir, top_file)
            } else {
                top_dir
            };
            let seq = name_counts.entry(base_name.clone()).or_insert(0);
            *seq += 1;
            let final_name = if *seq == 1 {
                base_name
            } else {
                format!("{} #{}", base_name, seq)
            };
            raw_clusters.push((final_name, idxs));
        }

        let mut idx_to_cluster_name: HashMap<usize, String> = HashMap::new();
        let mut clusters: Vec<CommunityCluster> = Vec::new();
        for (cid, (name, idxs)) in raw_clusters.into_iter().enumerate() {
            let mut file_paths = Vec::new();
            let mut total_lines = 0usize;
            let mut total_symbols = 0usize;
            let mut pr_sum_fx = FixedSum::default();
            let mut sym_cands: Vec<(f64, String)> = Vec::new();
            for &idx in &idxs {
                idx_to_cluster_name.insert(idx, name.clone());
                let f = &self.files[&fids[idx]];
                let fpr = pr.get(&f.id).copied().unwrap_or(0.0);
                file_paths.push(f.path.clone());
                total_lines += f.line_count;
                pr_sum_fx.add(fpr);
                if let Some(sids) = self.symbols_by_file.get(&f.id) {
                    total_symbols += sids.len();
                    for &sid in sids {
                        if let Some(s) = self.symbols.get(&sid) {
                            if s.exported && !s.is_test && s.kind != SymbolKind::Heading {
                                sym_cands.push((fpr, s.qualified_name.clone()));
                            }
                        }
                    }
                }
            }
            file_paths.sort();
            sym_cands.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
            let mut top_symbols = Vec::new();
            for (_, sn) in sym_cands {
                if top_symbols.len() >= CLUSTER_TOP_SYMBOLS {
                    break;
                }
                if !top_symbols.contains(&sn) {
                    top_symbols.push(sn);
                }
            }
            clusters.push(CommunityCluster {
                id: cid,
                name,
                files: file_paths,
                total_lines,
                total_symbols,
                pagerank_sum: (pr_sum_fx.value() * 100.0).round() / 100.0,
                top_symbols,
            });
        }
        clusters.sort_by(|a, b| {
            b.pagerank_sum
                .partial_cmp(&a.pagerank_sum)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.files.len().cmp(&a.files.len()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.files.cmp(&b.files))
        });

        let mut cross_edges_map: HashMap<(String, String), usize> = HashMap::new();
        for e in self.edges_ordered() {
            if !matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::References | EdgeKind::Imports | EdgeKind::Inherits
            ) {
                continue;
            }
            let (Some(&u), Some(&v)) = (
                fid_to_idx.get(&e.src_file_id),
                fid_to_idx.get(&e.dst_file_id),
            ) else {
                continue;
            };
            if let (Some(cu), Some(cv)) = (idx_to_cluster_name.get(&u), idx_to_cluster_name.get(&v)) {
                if cu != cv {
                    *cross_edges_map.entry((cu.clone(), cv.clone())).or_insert(0) += 1;
                }
            }
        }
        let mut cross_edges: Vec<((String, String), usize)> = cross_edges_map.into_iter().collect();
        cross_edges.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut god_nodes: Vec<GodNode> = (0..n)
            .map(|i| {
                let f = &self.files[&fids[i]];
                GodNode {
                    file_path: f.path.clone(),
                    pagerank: (pr.get(&f.id).copied().unwrap_or(0.0) * 100.0).round() / 100.0,
                    in_degree: in_deg[i],
                    out_degree: out_deg[i],
                    symbols: self.symbols_by_file.get(&f.id).map(|v| v.len()).unwrap_or(0),
                }
            })
            .collect();
        // Weight PageRank by log fan-in so isolated 2-file co-change loops (`install.sh <-> install.ps1`)
        // never outrank genuine architectural hubs (`model.rs`, `store.rs`, `graph.rs`).
        let hub_score = |g: &GodNode| -> f64 { g.pagerank * ((g.in_degree as f64) + 1.0).ln() };
        god_nodes.sort_by(|a, b| {
            hub_score(b)
                .partial_cmp(&hub_score(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.in_degree.cmp(&a.in_degree))
                .then_with(|| a.file_path.cmp(&b.file_path))
        });
        god_nodes.truncate(12);

        (clusters, cross_edges, god_nodes)
    }

    /// Count `(prod_callers, test_callers, test_caller_labels)` for a symbol using incoming
    /// Calls, References, Inherits, and (for types/consts) Imports edges.
    fn symbol_caller_counts(&self, s: &Symbol) -> (usize, usize, Vec<String>) {
        let is_type_or_const = matches!(
            s.kind,
            SymbolKind::Class
                | SymbolKind::Interface
                | SymbolKind::Struct
                | SymbolKind::Trait
                | SymbolKind::Enum
                | SymbolKind::TypeAlias
                | SymbolKind::Constant
        );
        let mut prod = 0usize;
        let mut test = 0usize;
        let mut test_files: Vec<String> = Vec::new();
        if let Some(in_edges) = self.sym_in.get(&s.id) {
            for &eidx in in_edges {
                let e = &self.edges[eidx];
                if e.src_symbol_id == Some(s.id)
                    || e.src_symbol_id
                        .and_then(|id| self.symbols.get(&id))
                        .map(|src| is_nested_descendant_of(src, s))
                        .unwrap_or(false)
                {
                    continue;
                }
                let is_reexport_edge = e.kind == EdgeKind::Imports
                    && e.detail.starts_with("reexport:");
                let relevant = matches!(
                    e.kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                ) || is_reexport_edge
                    || (is_type_or_const && e.kind == EdgeKind::Imports);
                if !relevant {
                    continue;
                }
                let src_file = self.files.get(&e.src_file_id);
                let src_sym = e.src_symbol_id.and_then(|id| self.symbols.get(&id));
                let is_test = src_file.map(|f| f.is_test).unwrap_or(false)
                    || src_sym.map(|sym| sym.is_test).unwrap_or(false);
                if is_test {
                    test += 1;
                    if let Some(sf) = src_file {
                        let label = match src_sym {
                            Some(sym) => format!("{}:{}", sf.path, sym.qualified_name),
                            None => sf.path.clone(),
                        };
                        if !test_files.contains(&label) {
                            test_files.push(label);
                        }
                    }
                } else {
                    prod += 1;
                }
            }
        }
        test_files.sort();
        (prod, test, test_files)
    }

    /// Audit unreferenced (`unused`) vs `test_only` code symbols, automatically excluding common
    /// entrypoints (`main`, trait/dunder methods, route targets, and optionally `pub`/exported APIs).
    pub fn find_dead_symbols(
        &self,
        path_prefix: Option<&str>,
        include_exported: bool,
        kind_filter: Option<SymbolKind>,
    ) -> DeadCodeReport {
        let pref_l = path_prefix
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let route_target_files: HashSet<i64> = self
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::RouteLink)
            .map(|e| e.dst_file_id)
            .collect();

        // TypeScript/Java/C# interface declarations: their `method_signature` members are pure
        // type contracts (not dead executable implementations) so `dead` skips them.
        let interface_owners: HashSet<(i64, &str)> = self
            .symbols
            .values()
            .filter(|s| s.kind == SymbolKind::Interface)
            .map(|s| (s.file_id, s.qualified_name.as_str()))
            .collect();

        // Callable owners (`Function | Method`) per file: anonymous object-literal methods nested
        // inside a function/method body (e.g. Rollup/Vite/Multer/Fastify plugin hooks like
        // `lazyChunksPlugin::generateBundle`, `diskStorage::_removeFile`, `storage::del`) are
        // duck-typed callback objects handed to callers/frameworks, not statically typed classes.
        let callable_owners: HashSet<(i64, &str)> = self
            .symbols
            .values()
            .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
            .map(|s| (s.file_id, s.qualified_name.as_str()))
            .collect();

        // Precompute statically resolved `(src_file_id, line, dst_symbol_name)` triples once
        // so `test_only` can hold back when a symbol still has an unresolved production call or
        // property read (consistent with `impact`'s `coverage="partial"` diagnostic).
        let mut resolved_call_names_at_line: HashSet<(i64, usize, &str)> = HashSet::new();
        for e in &self.edges {
            if e.kind == EdgeKind::Calls || e.kind == EdgeKind::References {
                if let (Some(ln), Some(dst_id)) = (e.line, e.dst_symbol_id) {
                    if let Some(dst_sym) = self.symbols.get(&dst_id) {
                        resolved_call_names_at_line.insert((
                            e.src_file_id,
                            ln,
                            dst_sym.name.as_str(),
                        ));
                    }
                }
            }
        }

        let has_unresolved_prod_call = |s: &Symbol| -> bool {
            if !matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
                return false;
            }
            let Some(raw_list) = self.raw_calls_by_callee.get(&s.name) else {
                return false;
            };
            let tgt_lang = self.files.get(&s.file_id).map(|f| f.language);
            let target_is_prop = s.signature.starts_with("@property ");
            let target_is_setter = s.signature.starts_with("@setter ");
            let owner_type_lower: Option<String> = s
                .qualified_name
                .rsplit_once_cc()
                .map(|(owner, _)| owner.rsplit_cc().next().unwrap_or(owner).to_ascii_lowercase())
                .filter(|o| o.len() >= 3);
            let importing_files: HashSet<i64> = {
                let mut set: HashSet<i64> = self
                    .file_in
                    .get(&s.file_id)
                    .map(|idxs| {
                        idxs.iter()
                            .filter_map(|&i| {
                                let e = &self.edges[i];
                                if e.kind == EdgeKind::Imports {
                                    Some(e.src_file_id)
                                } else {
                                    None
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                set.insert(s.file_id);
                set
            };
            for (fid, caller_qname, recv, line) in raw_list {
                if recv.as_deref() == Some("@type")
                    || recv.as_deref() == Some("@val")
                    || recv.as_deref() == Some("@py_task")
                    || recv
                        .as_deref()
                        .map(|r| r.starts_with("@val:") || r.starts_with("@py_task:"))
                        .unwrap_or(false)
                {
                    continue;
                }
                let is_prop_raw = recv
                    .as_deref()
                    .map(|r| r.starts_with("@prop:"))
                    .unwrap_or(false);
                let is_prop_set_raw = recv
                    .as_deref()
                    .map(|r| r.starts_with("@prop_set:"))
                    .unwrap_or(false);
                if is_prop_raw && !target_is_prop {
                    continue;
                }
                if is_prop_set_raw && !target_is_setter {
                    continue;
                }
                if resolved_call_names_at_line.contains(&(*fid, *line, s.name.as_str())) {
                    continue;
                }
                if *fid == s.file_id && *line >= s.start_line && *line <= s.end_line {
                    continue;
                }
                let Some(frec) = self.files.get(fid) else {
                    continue;
                };
                if frec.is_test {
                    continue;
                }
                if let Some(tl) = tgt_lang {
                    let is_js = |l: crate::model::Language| {
                        matches!(
                            l,
                            crate::model::Language::TypeScript
                                | crate::model::Language::Tsx
                                | crate::model::Language::JavaScript
                        )
                    };
                    let is_c = |l: crate::model::Language| {
                        matches!(l, crate::model::Language::C | crate::model::Language::Cpp)
                    };
                    let sl = frec.language;
                    if !(sl == tl || (is_js(sl) && is_js(tl)) || (is_c(sl) && is_c(tl))) {
                        continue;
                    }
                }
                if let Some(ref owner_l) = owner_type_lower {
                    if recv.is_none() && s.kind == SymbolKind::Method {
                        continue;
                    }
                    if !importing_files.contains(fid) {
                        continue;
                    }
                    let mut recv_matches = false;
                    if let Some(r) = recv.as_deref() {
                        let rt = r
                            .strip_prefix("@prop:")
                            .or_else(|| r.strip_prefix("@prop_set:"))
                            .unwrap_or(r)
                            .trim();
                        if matches!(rt, "self" | "this" | "Self" | "cls") {
                            if let Some((caller_owner, _)) = caller_qname
                                .rsplit_once_cc()
                                .or_else(|| caller_qname.rsplit_once('.'))
                            {
                                let co_short = caller_owner
                                    .rsplit_cc()
                                    .next()
                                    .unwrap_or(caller_owner)
                                    .rsplit('.')
                                    .next()
                                    .unwrap_or(caller_owner)
                                    .to_ascii_lowercase();
                                if co_short == *owner_l {
                                    recv_matches = true;
                                } else {
                                    continue;
                                }
                            }
                        } else {
                            let r_tail = rt
                                .rsplit_cc()
                                .next()
                                .unwrap_or(rt)
                                .rsplit('.')
                                .next()
                                .unwrap_or(rt)
                                .trim();
                            if r_tail.len() >= 2
                                && r_tail
                                    .chars()
                                    .next()
                                    .map(|c| c.is_ascii_uppercase())
                                    .unwrap_or(false)
                                && r_tail != "Self"
                                && r_tail.to_ascii_lowercase() != *owner_l
                            {
                                continue;
                            }
                            let rl = r_tail.trim_start_matches('_').to_ascii_lowercase();
                            recv_matches = rl == *owner_l
                                || rl.ends_with(owner_l.as_str())
                                || (rl.len() >= 5 && owner_l.ends_with(rl.as_str()));
                        }
                    }
                    let prop_name_matches_owner = target_is_prop
                        && s.name.len() >= 6
                        && owner_l.ends_with(&s.name.to_ascii_lowercase());
                    if !recv_matches && !prop_name_matches_owner {
                        continue;
                    }
                    return true;
                } else {
                    if recv.is_some() {
                        continue;
                    }
                    if importing_files.contains(fid) {
                        return true;
                    }
                }
            }
            false
        };

        let is_entrypoint_or_trait_method = |s: &Symbol| -> bool {
            let nl = s.name.to_ascii_lowercase();
            if matches!(
                nl.as_str(),
                "main"
                    | "init"
                    | "new"
                    | "default"
                    | "constructor"
                    | "__init__"
                    | "__str__"
                    | "__repr__"
                    | "__eq__"
                    | "__hash__"
                    | "__len__"
                    | "__iter__"
                    | "__next__"
                    | "__enter__"
                    | "__exit__"
                    | "fmt"
                    | "drop"
                    | "clone"
                    | "from"
                    | "into"
                    | "try_from"
                    | "try_into"
                    | "as_ref"
                    | "as_mut"
                    | "deref"
                    | "deref_mut"
                    | "eq"
                    | "ne"
                    | "cmp"
                    | "partial_cmp"
                    | "hash"
                    | "next"
                    | "poll"
                    | "servehttp"
                    | "error"
                    | "string"
                    | "render"
            ) {
                return true;
            }
            // Skip Python `if TYPE_CHECKING:` stubs, TypeScript ambient `declare` / `.d.ts` declarations,
            // computed runtime method names (`[self.staticMethodKey]`, `[Symbol.iterator]`),
            // throwaway `_` names (`type _ = Assert<...>`), and interface method signatures.
            if crate::model::is_nested_sig(&s.signature)
                || s.signature.starts_with("@type_checking ")
                || s.signature.contains("@registered ")
                || s.signature.starts_with("declare ")
                || s.signature.starts_with("export declare ")
                || (s.kind == SymbolKind::Method
                    && (s.signature.starts_with("override ")
                        || s.signature.contains(" override ")))
                || s.file_path.ends_with(".d.ts")
                || s.name == "_"
                || (s.name.starts_with('[') && s.name.ends_with(']'))
            {
                return true;
            }
            if s.kind == SymbolKind::Method {
                if let Some((owner_q, _)) = s.qualified_name.rsplit_once_cc() {
                    if interface_owners.contains(&(s.file_id, owner_q)) {
                        return true;
                    }
                    // Skip anonymous object-literal hook methods nested inside a TS/JS function or method
                    // (e.g. `lazyChunksPlugin::generateBundle`, `diskStorage::_removeFile`, `storage::del`)
                    let is_ts_js = s.file_path.ends_with(".ts")
                        || s.file_path.ends_with(".tsx")
                        || s.file_path.ends_with(".js")
                        || s.file_path.ends_with(".jsx")
                        || s.file_path.ends_with(".mts")
                        || s.file_path.ends_with(".cts")
                        || s.file_path.ends_with(".mjs")
                        || s.file_path.ends_with(".cjs");
                    if is_ts_js {
                        let mut cur = owner_q;
                        loop {
                            if callable_owners.contains(&(s.file_id, cur)) {
                                return true;
                            }
                            if let Some((parent, _)) = cur.rsplit_once_cc() {
                                cur = parent;
                            } else {
                                break;
                            }
                        }
                    }
                }
            }
            // Skip all Python dunder protocol methods (`__lt__`, `__new__`, `__aenter__`, etc.)
            // and stdlib `urllib.request`/`http.cookiejar` duck-typed adapter hooks.
            if s.file_path.ends_with(".py") {
                if s.name.starts_with("__") && s.name.ends_with("__") && s.name.len() > 4 {
                    return true;
                }
                if matches!(
                    nl.as_str(),
                    "add_unredirected_header"
                        | "get_full_url"
                        | "get_header"
                        | "has_header"
                        | "header_items"
                        | "is_unverifiable"
                        | "origin_req_host"
                        | "get_origin_req_host"
                        | "get_type"
                        | "get_host"
                        | "unverifiable"
                        | "info"
                        | "get_all"
                        | "from_param"
                ) {
                    return true;
                }
            }
            // Skip `lib.rs` / `index.ts` / `__init__.py` top-level exported API symbols unless `--include-exported`
            if s.exported
                && (s.file_path.ends_with("/lib.rs")
                    || s.file_path == "src/lib.rs"
                    || s.file_path.ends_with("/index.ts")
                    || s.file_path.ends_with("/__init__.py"))
            {
                return true;
            }
            false
        };

        let mut unused = Vec::new();
        let mut test_only = Vec::new();
        let mut scanned = 0usize;

        let mut syms: Vec<&Symbol> = self.symbols.values().collect();
        syms.sort_by_key(|s| s.content_key());

        for s in syms {
            if matches!(s.kind, SymbolKind::Heading | SymbolKind::Module) {
                continue;
            }
            // Skip constants by default unless `--kind const` is explicitly requested (constants
            // are read by value rather than invoked, avoiding ALL_CAPS constant noise).
            if kind_filter.is_none()
                && (s.kind == SymbolKind::Constant || s.kind.is_non_callable_member())
            {
                continue;
            }
            if let Some(kf) = kind_filter {
                if s.kind != kf {
                    continue;
                }
            }
            let src_file = self.files.get(&s.file_id);
            let file_is_test = src_file.map(|f| f.is_test).unwrap_or(false);
            if s.is_test || file_is_test {
                continue;
            }
            // SQL triggers/views/tables are executed by the database engine, never invoked by code.
            if src_file
                .map(|f| f.language == crate::model::Language::Sql)
                .unwrap_or(false)
            {
                continue;
            }
            // Skip Windows COM interface implementations (`*_Impl::*`, e.g. `windows-rs` `#[implement(...)]`)
            if s.qualified_name.contains("_Impl::") {
                continue;
            }
            // Skip benchmark/example harness files and build/tool config files (`vite.config.*`,
            // `docusaurus.config.*`, `webpack.config.*`, etc.) in repo-wide dead-code scans unless
            // `--in` targets them (outgoing calls from them still count as real callers!).
            let fp_l = s.file_path.to_ascii_lowercase();
            let is_js_tool_config = fp_l.ends_with(".config.ts")
                || fp_l.ends_with(".config.js")
                || fp_l.ends_with(".config.mjs")
                || fp_l.ends_with(".config.cjs")
                || fp_l.ends_with(".config.mts")
                || fp_l.ends_with(".config.cts");
            if pref_l.is_none()
                && (is_js_tool_config
                    || fp_l.starts_with("bench/")
                    || fp_l.contains("/bench/")
                    || fp_l.starts_with("benchmarks/")
                    || fp_l.contains("/benchmarks/")
                    || fp_l.starts_with("benches/")
                    || fp_l.contains("/benches/")
                    || fp_l.starts_with("example/")
                    || fp_l.starts_with("examples/")
                    || fp_l.contains("/example/")
                    || fp_l.contains("/examples/")
                    || (fp_l.ends_with(".mjs") && fp_l.contains("bench")))
            {
                continue;
            }
            if let Some(ref pl) = pref_l {
                if !fp_l.contains(pl) {
                    continue;
                }
            }
            if !include_exported && s.exported {
                continue;
            }
            if is_entrypoint_or_trait_method(s) {
                continue;
            }
            // Skip functions inside HTTP route-linked handler files if exported
            if s.exported && route_target_files.contains(&s.file_id) {
                continue;
            }
            scanned += 1;

            let (prod, test, test_callers) = self.symbol_caller_counts(s);
            if prod == 0 {
                if test > 0 {
                    // Exclude dedicated test-helper functions (`test_*`, `mock_*`, `stub_*`, `fake_*`, `fixture_*`)
                    let nl = s.name.to_ascii_lowercase();
                    let is_test_helper_name = nl.starts_with("test_")
                        || nl.starts_with("mock_")
                        || nl.starts_with("stub_")
                        || nl.starts_with("fake_")
                        || nl.starts_with("fixture_")
                        || nl.starts_with("make_test_")
                        || nl.starts_with("create_test_")
                        || nl.starts_with("setup_test_")
                        || nl.ends_with("_for_test")
                        || nl.ends_with("_for_tests");
                    if !is_test_helper_name && !has_unresolved_prod_call(s) {
                        test_only.push(DeadSymbolEntry {
                            symbol: s.clone(),
                            test_callers,
                        });
                    }
                } else {
                    // Check if any raw unresolved call matches `s.name` (avoid false positives on dynamic/callback calls)
                    let has_raw = self
                        .raw_calls_by_callee
                        .get(&s.name)
                        .map(|list| {
                            list.iter().any(|(fid, _, recv, ln)| {
                                recv.as_deref() != Some("@type")
                                    && recv.as_deref() != Some("@val")
                                    && !recv
                                        .as_deref()
                                        .map(|r| r.starts_with("@val:"))
                                        .unwrap_or(false)
                                    && !(*fid == s.file_id
                                        && *ln >= s.start_line
                                        && *ln <= s.end_line)
                            })
                        })
                        .unwrap_or(false);
                    if !has_raw {
                        unused.push(DeadSymbolEntry {
                            symbol: s.clone(),
                            test_callers: Vec::new(),
                        });
                    }
                }
            }
        }

        DeadCodeReport {
            unused,
            test_only,
            scanned_symbols: scanned,
        }
    }

    /// Ergonomic structural graph filter (`ripgraph find --kind ... --in ... --min-callers ...`).
    pub fn find_symbols_filtered(&self, filter: &FindFilter<'_>) -> Vec<FindResultItem> {
        self.find_symbols_filtered_in(filter, None)
    }

    /// Filter symbols restricted to an optional SQL-prefiltered `candidate_ids` set (Phase 5.1).
    pub fn find_symbols_filtered_in(
        &self,
        filter: &FindFilter<'_>,
        candidate_ids: Option<&HashSet<i64>>,
    ) -> Vec<FindResultItem> {
        let pref_l = filter
            .path_prefix
            .map(|s| s.trim().replace('\\', "/").to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let name_l = filter
            .name_contains
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let mut items = Vec::new();
        for s in self.symbols.values() {
            if let Some(cands) = candidate_ids {
                if !cands.contains(&s.id) {
                    continue;
                }
            }
            if name_l.is_none() && crate::model::is_nested_sig(&s.signature) {
                continue;
            }
            if let Some(kf) = filter.kind {
                if s.kind != kf {
                    continue;
                }
            }
            let is_test = s.is_test
                || self
                    .files
                    .get(&s.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !filter.include_tests && is_test {
                continue;
            }
            if filter.exported_only && !s.exported {
                continue;
            }
            if let Some(ref pl) = pref_l {
                if !s.file_path.to_ascii_lowercase().contains(pl) {
                    continue;
                }
            }
            if let Some(ref nl) = name_l {
                if !s.name.to_ascii_lowercase().contains(nl)
                    && !s.qualified_name.to_ascii_lowercase().contains(nl)
                {
                    continue;
                }
            }
            let (prod_callers, test_callers, _) = self.symbol_caller_counts(s);
            if filter.unused_only && prod_callers > 0 {
                continue;
            }
            if let Some(min_c) = filter.min_callers {
                if prod_callers < min_c {
                    continue;
                }
            }
            if let Some(max_c) = filter.max_callers {
                if prod_callers > max_c {
                    continue;
                }
            }
            items.push(FindResultItem {
                symbol: s.clone(),
                prod_callers,
                test_callers,
            });
        }

        let name_orig = filter
            .name_contains
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        items.sort_by(|a, b| {
            let name_ord = match (name_l.as_deref(), name_orig) {
                (Some(nl), Some(no)) => {
                    find_name_sort_key(&a.symbol, nl, no).cmp(&find_name_sort_key(&b.symbol, nl, no))
                }
                _ => std::cmp::Ordering::Equal,
            };
            name_ord
                .then_with(|| b.prod_callers.cmp(&a.prod_callers))
                .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
                .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
                .then_with(|| a.symbol.qualified_name.cmp(&b.symbol.qualified_name))
                .then_with(|| a.symbol.id.cmp(&b.symbol.id))
        });
        if filter.limit > 0 {
            items.truncate(filter.limit);
        }
        items
    }
}

/// Deterministic iterative Tarjan Strongly Connected Components over integer node IDs
/// (heap-allocated call stack so arbitrarily large cyclic graphs can never overflow the stack).
fn tarjan_sccs(nodes: &[i64], adj: &HashMap<i64, Vec<i64>>) -> Vec<Vec<i64>> {
    let mut index = 0usize;
    let mut indices: HashMap<i64, usize> = HashMap::new();
    let mut lowlink: HashMap<i64, usize> = HashMap::new();
    let mut on_stack: HashSet<i64> = HashSet::new();
    let mut tarjan_stack: Vec<i64> = Vec::new();
    let mut sccs: Vec<Vec<i64>> = Vec::new();

    for &start in nodes {
        if indices.contains_key(&start) {
            continue;
        }
        // `(node, next_neighbor_idx)`
        let mut call_stack: Vec<(i64, usize)> = vec![(start, 0)];
        indices.insert(start, index);
        lowlink.insert(start, index);
        index += 1;
        tarjan_stack.push(start);
        on_stack.insert(start);

        while let Some((v, ni)) = call_stack.last_mut() {
            let v_id = *v;
            let nbrs = adj.get(&v_id).map(|v| v.as_slice()).unwrap_or(&[]);
            if *ni < nbrs.len() {
                let w = nbrs[*ni];
                *ni += 1;
                if !indices.contains_key(&w) {
                    indices.insert(w, index);
                    lowlink.insert(w, index);
                    index += 1;
                    tarjan_stack.push(w);
                    on_stack.insert(w);
                    call_stack.push((w, 0));
                } else if on_stack.contains(&w) {
                    let iw = indices[&w];
                    let lv = lowlink.get_mut(&v_id).unwrap();
                    if iw < *lv {
                        *lv = iw;
                    }
                }
            } else {
                call_stack.pop();
                if lowlink[&v_id] == indices[&v_id] {
                    let mut comp = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack.remove(&w);
                        comp.push(w);
                        if w == v_id {
                            break;
                        }
                    }
                    sccs.push(comp);
                }
                if let Some(&(parent, _)) = call_stack.last() {
                    let lv = lowlink[&v_id];
                    let lp = lowlink.get_mut(&parent).unwrap();
                    if lv < *lp {
                        *lp = lv;
                    }
                }
            }
        }
    }
    sccs
}

/// Apply hub caps after optional System-1 reranking so the highest-relevance callers survive,
/// with round-robin file diversity first (1 top prod caller per distinct file before repeating)
/// and accurate production-only truncation counts so agents don't retry when all sites are in `<all_caller_files>`.
pub fn apply_impact_caps(report: &mut ImpactReport, hop1_cap: usize, hop2_cap: usize) {
    let test_paths: HashSet<&str> = report
        .all_hop1_files
        .iter()
        .filter(|f| f.is_test)
        .map(|f| f.file_path.as_str())
        .collect();
    let is_test_caller = |c: &ImpactCaller| -> bool {
        c.symbol.as_ref().map(|s| s.is_test).unwrap_or(false)
            || test_paths.contains(c.file_path.as_str())
    };

    // Round-robin production non-import callers by file first so every distinct prod caller file
    // gets a Hop-1 snippet before any single file takes multiple slots.
    let mut prod_first_pass = Vec::new();
    let mut prod_rest = Vec::new();
    let mut other = Vec::new();
    let mut seen_prod_files: HashSet<String> = HashSet::new();
    for c in std::mem::take(&mut report.hop1_callers) {
        if !is_test_caller(&c)
            && matches!(
                c.edge_kind,
                EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
            )
        {
            if seen_prod_files.insert(c.file_path.clone()) {
                prod_first_pass.push(c);
            } else {
                prod_rest.push(c);
            }
        } else {
            other.push(c);
        }
    }
    let mut ordered = prod_first_pass;
    ordered.extend(prod_rest);
    ordered.extend(other);

    let total_before = ordered.len();
    if ordered.len() > hop1_cap {
        ordered.truncate(hop1_cap);
    }
    report.hop1_callers = ordered;

    let kept_prod = report
        .hop1_callers
        .iter()
        .filter(|c| {
            !is_test_caller(c)
                && matches!(
                    c.edge_kind,
                    EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits
                )
        })
        .count();
    let prod_trunc = report.prod_hop1_count.saturating_sub(kept_prod);
    let cap_trunc = total_before.saturating_sub(report.hop1_callers.len());
    report.hop1_truncated = cap_trunc.max(prod_trunc);

    if report.hop2_callers.len() > hop2_cap {
        report.hop2_truncated = report.hop2_callers.len() - hop2_cap;
        report.hop2_callers.truncate(hop2_cap);
    }
}

/// Restrict `path` fallback candidates to the best-ranked match tier so exact name matches
/// (e.g. `buildHooks`, `copy`) never fall back to substring matches (`Hooks`, `copyLarge`).
pub(crate) fn narrow_path_candidates(cands: Vec<Symbol>, query: &str) -> Vec<Symbol> {
    if cands.len() <= 1 {
        return cands;
    }
    let q = query.trim();
    let (_, sym_part) = CodeGraph::split_path_and_sym(q)
        .map(|(p, s)| (Some(p), s))
        .unwrap_or((None, q));
    let sym_l = sym_part.to_ascii_lowercase().replace("::", ".");
    let line_str = sym_part
        .trim()
        .trim_start_matches(['L', 'l'])
        .split('-')
        .next()
        .unwrap_or("");
    if !line_str.is_empty() && line_str.chars().all(|c| c.is_ascii_digit()) {
        // `path:line` query: keep only symbols matching the top candidate's file.
        let top_fp = cands[0].file_path.clone();
        return cands.into_iter().filter(|s| s.file_path == top_fp).collect();
    }
    let sym_canon = canonical_ident(&sym_l);
    let tier_of = |s: &Symbol| -> u8 {
        let nl = s.name.to_ascii_lowercase();
        let ql = s.qualified_name.to_ascii_lowercase().replace("::", ".");
        if ql == sym_l || nl == sym_l {
            0
        } else if ql.ends_with(&format!(".{}", sym_l)) {
            1
        } else if sym_canon.len() >= 4 && canonical_ident(&s.name) == sym_canon {
            2
        } else {
            3
        }
    };
    let best_tier = cands.iter().map(tier_of).min().unwrap_or(3);
    cands.into_iter().filter(|s| tier_of(s) == best_tier).collect()
}

/// Exact-first sort key for `find --name`:
/// 0. Name match tier: exact name/qname (0) < qualified tail `::name` (1) < name prefix (2) < substring (3)
/// 1. Exact case match (0) < case-folded match (1)
/// 2. Code symbol (0) < Markdown heading (1)
/// 3. Implementation file (0) < `.d.ts`/`.d.mts`/`.d.cts` declaration file (1)
pub(crate) fn find_name_sort_key(s: &Symbol, name_l: &str, name_orig: &str) -> (u8, u8, u8, u8) {
    let s_name_l = s.name.to_ascii_lowercase();
    let s_qname_l = s.qualified_name.to_ascii_lowercase();
    let name_norm = name_l.replace("::", ".");
    let qname_norm = s_qname_l.replace("::", ".");
    let match_tier = if s_name_l == name_l || s_qname_l == name_l || qname_norm == name_norm {
        0
    } else if qname_norm.ends_with(&format!(".{}", name_norm)) {
        1
    } else if s_name_l.starts_with(name_l) {
        2
    } else {
        3
    };
    let case_tier = if s.name == name_orig
        || s.qualified_name == name_orig
        || s.qualified_name.replace("::", ".") == name_orig.replace("::", ".")
    {
        0
    } else {
        1
    };
    let kind_tier = if s.kind == SymbolKind::Heading {
        2
    } else {
        u8::from(s.kind.is_non_callable_member())
    };
    let fp_l = s.file_path.to_ascii_lowercase();
    let dts_tier =
        if fp_l.ends_with(".d.ts") || fp_l.ends_with(".d.mts") || fp_l.ends_with(".d.cts") {
            2
        } else if fp_l.ends_with(".kt")
            && (s.signature.starts_with("actual ") || s.signature.contains(" actual "))
        {
            1
        } else {
            0
        };
    (match_tier, case_tier, kind_tier, dts_tier)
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

/// Stable final tie-break key for impact callers sharing `(weight, file, line)`.
fn caller_qname_of(c: &crate::model::ImpactCaller) -> &str {
    c.symbol.as_ref().map(|s| s.qualified_name.as_str()).unwrap_or("")
}

/// Order-independent f64 accumulator (exact 2^-80 fixed point in `i128`). Float addition is not
/// associative, so summing the same PageRank contributions in HashMap / row-id order gave
/// last-bit differences between runs and flipped near-ties in `arch`/`report`/`query` rankings.
#[derive(Clone, Copy, Default)]
pub struct FixedSum(i128);

impl FixedSum {
    const SCALE: f64 = 1_208_925_819_614_629_174_706_176.0; // 2^80
    #[inline]
    pub fn add(&mut self, v: f64) {
        if v.is_finite() {
            self.0 += (v * Self::SCALE).round() as i128;
        }
    }
    #[inline]
    pub fn value(self) -> f64 {
        self.0 as f64 / Self::SCALE
    }
}

/// Edge indices ordered by (src file path, dst file path, kind, src symbol line, dst symbol line,
/// line, detail, qualified names, weight): identical for any two indexes of the same tree.
/// Sorts 16 B/edge keys and leaves `edges` in place: moving the edges themselves cost ~70 ms on
/// dify's 980K edges (random swaps of ~100 B structs).
fn content_stable_edge_order(
    edges: &[GraphEdge],
    files: &IdMap<FileRecord>,
    syms: &IdMap<Symbol>,
) -> Vec<u32> {
    use rayon::prelude::*;
    let n = edges.len();
    if n > u32::MAX as usize {
        panic!("edge count exceeds u32");
    }
    if n < 2 {
        return (0..n as u32).collect();
    }
    let mut by_path: Vec<(&str, i64)> = files.values().map(|f| (f.path.as_str(), f.id)).collect();
    by_path.sort_unstable();
    let frank: IdMap<u32> = by_path
        .iter()
        .enumerate()
        .map(|(i, &(_, id))| (id, i as u32))
        .collect();
    let fr = |id: i64| frank.get(&id).copied().unwrap_or(u32::MAX) as u64;
    let sline = |sid: Option<i64>| -> u64 {
        match sid {
            None => 0,
            Some(s) => syms
                .get(&s)
                .map(|s| (s.start_line as u64 + 1).min(u32::MAX as u64))
                .unwrap_or(u32::MAX as u64),
        }
    };
    let qn = |sid: Option<i64>| -> &str {
        sid.and_then(|s| syms.get(&s))
            .map(|s| s.qualified_name.as_str())
            .unwrap_or("")
    };
    // 16 B/edge: (src file rank | dst file rank | kind) packed in one u64 plus the index; ties
    // (same file pair and kind) are settled by symbol lines / line / detail in the comparator.
    debug_assert!(by_path.len() < (1 << 30));
    let mut keys: Vec<(u64, u32)> = edges
        .par_iter()
        .enumerate()
        .map(|(i, e)| {
            let k = (fr(e.src_file_id) & 0x3FFF_FFFF) << 34
                | (fr(e.dst_file_id) & 0x3FFF_FFFF) << 4
                | (e.kind as u64 & 0xF);
            (k, i as u32)
        })
        .collect();
    keys.par_sort_unstable_by(|(ka, ia), (kb, ib)| {
        ka.cmp(kb).then_with(|| {
            let (a, b) = (&edges[*ia as usize], &edges[*ib as usize]);
            sline(a.src_symbol_id)
                .cmp(&sline(b.src_symbol_id))
                .then_with(|| sline(a.dst_symbol_id).cmp(&sline(b.dst_symbol_id)))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.detail.cmp(&b.detail))
                .then_with(|| qn(a.src_symbol_id).cmp(qn(b.src_symbol_id)))
                .then_with(|| qn(a.dst_symbol_id).cmp(qn(b.dst_symbol_id)))
                .then_with(|| a.weight.total_cmp(&b.weight))
        })
    });
    // Fresh allocation: an in-place `into_iter().collect()` would keep the 32 B/edge key buffer.
    let mut order: Vec<u32> = Vec::with_capacity(n);
    order.extend(keys.iter().map(|k| k.1));
    order
}

/// Fx-style multiplicative hasher for integer row-id keys (no DoS exposure: keys are local DB ids).
#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);

impl IdHasher {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    #[inline]
    fn mix(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(Self::K);
    }
}

impl std::hash::Hasher for IdHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.mix(b as u64);
        }
    }
    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.mix(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }
}

pub type IdMap<V> = HashMap<i64, V, std::hash::BuildHasherDefault<IdHasher>>;
