use crate::model::StrCc as _;
use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{Connection, params};

use crate::model::{EdgeKind, FastMap, FastSet, SymbolKind};

use super::ResolvedEdge;

pub(crate) const DETAIL_CLASS_NONE: u8 = 0;
pub(crate) const DETAIL_CLASS_MOD_DECL: u8 = 1;
pub(crate) const DETAIL_CLASS_REEXPORT: u8 = 2;
pub(crate) const DETAIL_CLASS_LAZY_IMPORT: u8 = 3;
pub(crate) const DETAIL_CLASS_BARREL_RESOLVED: u8 = 4;
pub(crate) const DETAIL_CLASS_TYPE_CHECKING: u8 = 5;
pub(crate) const DETAIL_CLASS_TYPE_ONLY: u8 = 6;

const AGG_BLOB_VERSION: u8 = 1;
const COMMON_WEIGHTS: [f64; 15] = [
    1.0, 0.95, 0.9, 0.85, 0.8, 0.75, 0.7, 0.65, 0.6, 0.55, 0.5, 0.4, 0.35, 0.3, 0.25,
];

#[inline]
pub(crate) fn classify_detail(text: &str) -> u8 {
    if text.starts_with("mod_decl:") {
        DETAIL_CLASS_MOD_DECL
    } else if text.starts_with("reexport:") {
        DETAIL_CLASS_REEXPORT
    } else if text.starts_with("lazy_import:") {
        DETAIL_CLASS_LAZY_IMPORT
    } else if text.starts_with("barrel_resolved:") {
        DETAIL_CLASS_BARREL_RESOLVED
    } else if text.starts_with("type_checking:") {
        DETAIL_CLASS_TYPE_CHECKING
    } else if text.starts_with("type_only:") {
        DETAIL_CLASS_TYPE_ONLY
    } else {
        DETAIL_CLASS_NONE
    }
}

#[inline]
pub(crate) fn is_type_or_const_kind(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Interface
            | SymbolKind::Struct
            | SymbolKind::Trait
            | SymbolKind::Enum
            | SymbolKind::TypeAlias
            | SymbolKind::Constant
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SymbolCallerStats {
    pub prod_direct: u32,
    pub prod_import: u32,
    pub test_direct: u32,
    pub test_import: u32,
    pub prod_in_deg: u32,
    pub total_in_deg: u32,
    /// How many of `prod_direct` and `test_direct` are weak (`is_weak_use`).
    pub prod_weak: u32,
    pub test_weak: u32,
    /// How many of the others are mentions (`is_mention`).
    pub prod_mentions: u32,
    pub test_mentions: u32,
}

impl SymbolCallerStats {
    #[inline]
    pub(crate) fn is_zero(self) -> bool {
        self.total_in_deg == 0
    }

    /// Whether a use is a weak one or a mention.
    fn add_kind(&mut self, kind: EdgeKind, is_test: bool, detail: &str, to: Option<SymbolKind>) {
        let (weak, mentions) = match is_test {
            true => (&mut self.test_weak, &mut self.test_mentions),
            false => (&mut self.prod_weak, &mut self.prod_mentions),
        };
        let is_function = matches!(to, Some(SymbolKind::Function | SymbolKind::Method));
        match kind {
            EdgeKind::Calls | EdgeKind::References if crate::graph::is_weak_use(detail, to) => *weak += 1,
            _ => *mentions += u32::from(crate::graph::is_mention(kind, is_function)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileAggEntry {
    pub src_file_id: i64,
    pub dst_file_id: i64,
    pub kind: EdgeKind,
    pub detail_class: u8,
    pub weight_bits: u64,
    pub count: u32,
}

#[inline]
fn put_uvarint(buf: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        buf.push(((v as u8) & 0x7f) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

#[inline]
fn get_uvarint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        out |= ((b & 0x7f) as u64) << shift;
        if b < 0x80 {
            return Some(out);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

#[inline]
fn weight_to_code(bits: u64) -> Option<u8> {
    const W0: u64 = 1.0_f64.to_bits();
    const W1: u64 = 0.95_f64.to_bits();
    const W2: u64 = 0.9_f64.to_bits();
    const W3: u64 = 0.85_f64.to_bits();
    const W4: u64 = 0.8_f64.to_bits();
    const W5: u64 = 0.75_f64.to_bits();
    const W6: u64 = 0.7_f64.to_bits();
    const W7: u64 = 0.65_f64.to_bits();
    const W8: u64 = 0.6_f64.to_bits();
    const W9: u64 = 0.55_f64.to_bits();
    const W10: u64 = 0.5_f64.to_bits();
    const W11: u64 = 0.4_f64.to_bits();
    const W12: u64 = 0.35_f64.to_bits();
    const W13: u64 = 0.3_f64.to_bits();
    const W14: u64 = 0.25_f64.to_bits();
    match bits {
        W0 => Some(0),
        W2 => Some(2),
        W4 => Some(4),
        W6 => Some(6),
        W1 => Some(1),
        W3 => Some(3),
        W5 => Some(5),
        W7 => Some(7),
        W8 => Some(8),
        W9 => Some(9),
        W10 => Some(10),
        W11 => Some(11),
        W12 => Some(12),
        W13 => Some(13),
        W14 => Some(14),
        _ => None,
    }
}

/// Encode per-source-file cross-file edge aggregates deterministically.
/// Each item is `(dst_file_id, kind_code, detail_class, weight_bits, count)`.
pub(crate) fn encode_file_agg(entries: &mut [(i64, u8, u8, u64, u32)], out: &mut Vec<u8>) {
    out.clear();
    entries.sort_unstable_by_key(|&(dst, kind, cls, wb, _)| (dst, kind, cls, wb));
    out.push(AGG_BLOB_VERSION);
    put_uvarint(out, entries.len() as u64);
    let mut prev_dst = 0i64;
    for &(dst, kind, cls, wb, count) in entries.iter() {
        let delta = (dst - prev_dst) as u64;
        prev_dst = dst;
        put_uvarint(out, delta);
        out.push((kind << 4) | (cls & 0x0f));
        if let Some(code) = weight_to_code(wb) {
            out.push(code);
        } else {
            out.push(0xff);
            out.extend_from_slice(&wb.to_le_bytes());
        }
        put_uvarint(out, count as u64);
    }
}

/// Entry count from the start of a `file_edge_agg` blob (`None` if it is not a current blob).
pub(crate) fn agg_blob_len(prefix: &[u8]) -> Option<usize> {
    if prefix.first() != Some(&AGG_BLOB_VERSION) {
        return None;
    }
    let mut pos = 1usize;
    get_uvarint(prefix, &mut pos).map(|n| n as usize)
}

/// Decode a `file_edge_agg` blob for `src_file_id` into `out` (zero heap allocations per entry).
pub(crate) fn decode_file_agg_into(
    src_file_id: i64,
    blob: &[u8],
    out: &mut Vec<FileAggEntry>,
) -> bool {
    if blob.is_empty() || blob[0] != AGG_BLOB_VERSION {
        return false;
    }
    let mut pos = 1usize;
    let Some(n) = get_uvarint(blob, &mut pos) else {
        return false;
    };
    let n = n as usize;
    out.reserve(n);
    let mut dst = 0i64;
    for _ in 0..n {
        let Some(delta) = get_uvarint(blob, &mut pos) else {
            return false;
        };
        dst += delta as i64;
        if pos + 2 > blob.len() {
            return false;
        }
        let kd = blob[pos];
        let wcode = blob[pos + 1];
        pos += 2;
        let weight_bits = if wcode == 0xff {
            if pos + 8 > blob.len() {
                return false;
            }
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&blob[pos..pos + 8]);
            pos += 8;
            u64::from_le_bytes(arr)
        } else if (wcode as usize) < COMMON_WEIGHTS.len() {
            COMMON_WEIGHTS[wcode as usize].to_bits()
        } else {
            return false;
        };
        let Some(count) = get_uvarint(blob, &mut pos) else {
            return false;
        };
        out.push(FileAggEntry {
            src_file_id,
            dst_file_id: dst,
            kind: EdgeKind::from_code((kd >> 4) as i64),
            detail_class: kd & 0x0f,
            weight_bits,
            count: count as u32,
        });
    }
    pos == blob.len()
}

/// In-memory accumulator fed by bulk `EdgeBatchWriter::write_edges` so Q1 (`symbol_caller_stats`)
/// and Q2 (`file_edge_agg`) are built in a single pass with minimal RAM and zero SQLite scans.
pub(crate) struct BulkAggAccumulator {
    test_files: Vec<bool>,
    /// `TEST`, `FUNCTION` and `METHOD` of each symbol.
    sym_flags: Vec<u8>,
    nested_ancestors: FastMap<i64, Vec<i64>>,
    sym_stats: Vec<SymbolCallerStats>,
    sym_stats_overflow: FastMap<i64, SymbolCallerStats>,
    // Packed key for 99.9%+ edges (src_fid < 2^24, dst_fid < 2^24, common weight code 0..14):
    // `(src << 36) | (dst << 12) | (kd << 4) | wcode`.
    file_agg_common: FastMap<u64, u32>,
    file_agg_rare: FastMap<(i64, i64, u8, u64), u32>,
}

const TEST: u8 = 1;
const FUNCTION: u8 = 2;
const METHOD: u8 = 4;

impl BulkAggAccumulator {
    /// Build directly from resolver's already-loaded in-memory `files` and `symbols` slices
    /// (zero SQLite queries, avoiding a full `symbols` table scan during `layer1a`).
    pub(crate) fn new_from_resolver(
        files: &[crate::model::FileRecord],
        symbols: &[super::ResolverSymbol],
    ) -> Self {
        let max_fid = files.iter().map(|f| f.id).max().unwrap_or(0).max(0) as usize;
        let mut test_files = vec![false; max_fid + 1];
        for f in files {
            if f.is_test && f.id >= 0 {
                test_files[f.id as usize] = true;
            }
        }
        let max_sid = symbols.iter().map(|s| s.id).max().unwrap_or(0).max(0) as usize;
        let mut sym_flags = vec![0u8; max_sid + 1];
        let mut nested_files: FastSet<i64> = FastSet::default();
        let mut nested_idx: Vec<usize> = Vec::new();
        for (i, s) in symbols.iter().enumerate() {
            if s.id >= 0 {
                let kind = match s.kind {
                    SymbolKind::Function => FUNCTION,
                    SymbolKind::Method => METHOD,
                    _ => 0,
                };
                sym_flags[s.id as usize] = kind | if s.is_test { TEST } else { 0 };
            }
            if s.is_nested_local() {
                nested_files.insert(s.file_id);
                nested_idx.push(i);
            }
        }
        let mut nested_ancestors: FastMap<i64, Vec<i64>> = FastMap::default();
        if !nested_idx.is_empty() {
            let mut qname_to_ids: FastMap<(i64, &str), Vec<i64>> = FastMap::default();
            for s in symbols {
                if nested_files.contains(&s.file_id) {
                    qname_to_ids
                        .entry((s.file_id, s.qualified_name()))
                        .or_default()
                        .push(s.id);
                }
            }
            for i in nested_idx {
                let s = &symbols[i];
                let mut cur = s.qualified_name();
                while let Some((prefix, _)) = cur.rsplit_once_cc() {
                    if let Some(aids) = qname_to_ids.get(&(s.file_id, prefix)) {
                        nested_ancestors
                            .entry(s.id)
                            .or_default()
                            .extend(aids.iter().copied());
                    }
                    cur = prefix;
                }
            }
        }
        let sym_stats = if max_sid <= 2_000_000 {
            vec![SymbolCallerStats::default(); max_sid + 1]
        } else {
            Vec::new()
        };
        Self {
            test_files,
            sym_flags,
            nested_ancestors,
            sym_stats,
            sym_stats_overflow: FastMap::default(),
            file_agg_common: FastMap::default(),
            file_agg_rare: FastMap::default(),
        }
    }

    pub(crate) fn new_from_tx(tx: &Connection) -> Result<Self> {
        let max_fid: i64 =
            tx.query_row("SELECT COALESCE(MAX(id), 0) FROM files", [], |r| r.get(0))?;
        let mut test_files = vec![false; (max_fid.max(0) as usize) + 1];
        {
            let mut stmt = tx.prepare("SELECT id FROM files WHERE is_test = 1")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id = r.get::<_, i64>(0)? as usize;
                if id < test_files.len() {
                    test_files[id] = true;
                }
            }
        }

        let max_sid: i64 =
            tx.query_row("SELECT COALESCE(MAX(id), 0) FROM symbols", [], |r| r.get(0))?;
        let max_sid_u = max_sid.max(0) as usize;
        let mut sym_flags = vec![0u8; max_sid_u + 1];
        {
            let mut stmt = tx.prepare("SELECT id, kind = 'function' FROM symbols WHERE kind IN ('function', 'method')")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let Some(flags) = sym_flags.get_mut(r.get::<_, i64>(0)? as usize) {
                    *flags = if r.get(1)? { FUNCTION } else { METHOD };
                }
            }
        }
        let mut nested_rows: Vec<(i64, i64, String)> = Vec::new();
        let mut nested_files: FastSet<i64> = FastSet::default();
        {
            let mut stmt = tx.prepare(
                "SELECT id, file_id, qualified_name, signature, is_test
                 FROM symbols
                 WHERE is_test = 1
                    OR signature GLOB '@nested *'
                    OR signature GLOB '@escaping *'",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let sid: i64 = r.get(0)?;
                let is_test: i64 = r.get(4)?;
                if is_test != 0 && (sid as usize) < sym_flags.len() {
                    sym_flags[sid as usize] |= TEST;
                }
                let sig = r.get_ref(3)?.as_str()?;
                if crate::model::is_nested_sig(sig) {
                    let fid: i64 = r.get(1)?;
                    let qname: String = r.get(2)?;
                    nested_files.insert(fid);
                    nested_rows.push((sid, fid, qname));
                }
            }
        }

        let mut nested_ancestors: FastMap<i64, Vec<i64>> = FastMap::default();
        if !nested_rows.is_empty() {
            let mut qname_to_ids: FastMap<(i64, String), Vec<i64>> = FastMap::default();
            let fids_vec: Vec<i64> = nested_files.into_iter().collect();
            for chunk in fids_vec.chunks(400) {
                let ph = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT id, file_id, qualified_name FROM symbols WHERE file_id IN ({})",
                    ph
                );
                let mut stmt = tx.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    qname_to_ids
                        .entry((r.get(1)?, r.get(2)?))
                        .or_default()
                        .push(r.get(0)?);
                }
            }
            for (nsid, fid, qn) in nested_rows {
                let mut cur = qn.as_str();
                while let Some((prefix, _)) = cur.rsplit_once_cc() {
                    if let Some(aids) = qname_to_ids.get(&(fid, prefix.to_string())) {
                        nested_ancestors
                            .entry(nsid)
                            .or_default()
                            .extend(aids.iter().copied());
                    }
                    cur = prefix;
                }
            }
        }

        let sym_stats = if max_sid_u <= 2_000_000 {
            vec![SymbolCallerStats::default(); max_sid_u + 1]
        } else {
            Vec::new()
        };
        Ok(Self {
            test_files,
            sym_flags,
            nested_ancestors,
            sym_stats,
            sym_stats_overflow: FastMap::default(),
            file_agg_common: FastMap::default(),
            file_agg_rare: FastMap::default(),
        })
    }

    #[inline]
    fn is_test_edge(&self, src_file_id: i64, src_symbol_id: Option<i64>) -> bool {
        let f_test = self
            .test_files
            .get(src_file_id as usize)
            .copied()
            .unwrap_or(false);
        if f_test {
            return true;
        }
        src_symbol_id.is_some_and(|sid| self.flags(sid) & TEST != 0)
    }

    #[inline]
    fn flags(&self, sid: i64) -> u8 {
        self.sym_flags.get(sid as usize).copied().unwrap_or(0)
    }

    #[inline]
    fn is_nested_descendant(&self, src_symbol_id: Option<i64>, dst_symbol_id: i64) -> bool {
        if self.nested_ancestors.is_empty() {
            return false;
        }
        let Some(src_sid) = src_symbol_id else {
            return false;
        };
        self.nested_ancestors
            .get(&src_sid)
            .is_some_and(|ancs| ancs.contains(&dst_symbol_id))
    }

    #[inline]
    pub(crate) fn observe(&mut self, e: &ResolvedEdge) {
        let cross_file = e.src_file_id != e.dst_file_id;
        let cls = if cross_file || e.kind == EdgeKind::Imports {
            classify_detail(e.detail.as_ref())
        } else {
            DETAIL_CLASS_NONE
        };

        if let Some(dst_sid) = e.dst_symbol_id {
            let is_test = self.is_test_edge(e.src_file_id, e.src_symbol_id);
            let nested_desc = matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::Imports | EdgeKind::Inherits | EdgeKind::References
            ) && e.src_symbol_id != Some(dst_sid)
                && self.is_nested_descendant(e.src_symbol_id, dst_sid);
            let to = match self.flags(dst_sid) & (FUNCTION | METHOD) {
                FUNCTION => Some(SymbolKind::Function),
                METHOD => Some(SymbolKind::Method),
                _ => None,
            };
            let st = if dst_sid >= 0 && (dst_sid as usize) < self.sym_stats.len() {
                &mut self.sym_stats[dst_sid as usize]
            } else {
                self.sym_stats_overflow.entry(dst_sid).or_default()
            };
            st.total_in_deg += 1;
            if matches!(e.kind, EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits)
                && !is_test
            {
                st.prod_in_deg += 1;
            }
            if matches!(
                e.kind,
                EdgeKind::Calls | EdgeKind::Imports | EdgeKind::Inherits | EdgeKind::References
            ) && e.src_symbol_id != Some(dst_sid)
                && !crate::graph::is_place_only(&e.detail)
                && !nested_desc
            {
                let is_direct_or_reexp =
                    e.kind != EdgeKind::Imports || cls == DETAIL_CLASS_REEXPORT;
                match (is_test, is_direct_or_reexp) {
                    (false, true) => st.prod_direct += 1,
                    (false, false) => st.prod_import += 1,
                    (true, true) => st.test_direct += 1,
                    (true, false) => st.test_import += 1,
                }
                if is_direct_or_reexp {
                    st.add_kind(e.kind, is_test, &e.detail, to);
                }
            }
        }

        if cross_file {
            let code = e.kind.as_code() as u8;
            let kd = (code << 4) | (cls & 0x0f);
            let wb = e.weight.to_bits();
            if e.src_file_id >= 0
                && e.dst_file_id >= 0
                && (e.src_file_id as u64) < (1u64 << 24)
                && (e.dst_file_id as u64) < (1u64 << 24)
            {
                if let Some(wcode) = weight_to_code(wb) {
                    let packed = ((e.src_file_id as u64) << 36)
                        | ((e.dst_file_id as u64) << 12)
                        | ((kd as u64) << 4)
                        | (wcode as u64);
                    *self.file_agg_common.entry(packed).or_insert(0) += 1;
                    return;
                }
            }
            *self
                .file_agg_rare
                .entry((e.src_file_id, e.dst_file_id, kd, wb))
                .or_insert(0) += 1;
        }
    }

    pub(crate) fn write_to_tx(self, tx: &Connection) -> Result<()> {
        let has_sym_stats: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM symbol_caller_stats)", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(1)
            != 0;
        if has_sym_stats {
            tx.execute("DELETE FROM symbol_caller_stats", [])?;
        }
        let has_file_agg: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM file_edge_agg)", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(1)
            != 0;
        if has_file_agg {
            tx.execute("DELETE FROM file_edge_agg", [])?;
        }

        // Stream non-zero symbol_caller_stats directly in sorted symbol_id order via 128-row batches.
        const SYM_BATCH: usize = 128;
        {
            let batch_sql = super::multi_insert_sql(
                "INSERT INTO symbol_caller_stats (symbol_id, prod_direct, prod_import, test_direct, test_import, prod_in_deg, total_in_deg, prod_weak, test_weak, prod_mentions, test_mentions)",
                11,
                SYM_BATCH,
            );
            let mut batch_stmt = tx.prepare(&batch_sql)?;
            let mut single_stmt: Option<rusqlite::Statement<'_>> = None;
            let mut buf: Vec<(i64, SymbolCallerStats)> = Vec::with_capacity(SYM_BATCH);

            let mut flush_buf = |buf: &mut Vec<(i64, SymbolCallerStats)>| -> Result<()> {
                if buf.len() == SYM_BATCH {
                    for (i, &(sid, s)) in buf.iter().enumerate() {
                        let b = i * 11;
                        batch_stmt.raw_bind_parameter(b + 1, sid)?;
                        batch_stmt.raw_bind_parameter(b + 2, s.prod_direct as i64)?;
                        batch_stmt.raw_bind_parameter(b + 3, s.prod_import as i64)?;
                        batch_stmt.raw_bind_parameter(b + 4, s.test_direct as i64)?;
                        batch_stmt.raw_bind_parameter(b + 5, s.test_import as i64)?;
                        batch_stmt.raw_bind_parameter(b + 6, s.prod_in_deg as i64)?;
                        batch_stmt.raw_bind_parameter(b + 7, s.total_in_deg as i64)?;
                        batch_stmt.raw_bind_parameter(b + 8, s.prod_weak as i64)?;
                        batch_stmt.raw_bind_parameter(b + 9, s.test_weak as i64)?;
                        batch_stmt.raw_bind_parameter(b + 10, s.prod_mentions as i64)?;
                        batch_stmt.raw_bind_parameter(b + 11, s.test_mentions as i64)?;
                    }
                    batch_stmt.raw_execute()?;
                    buf.clear();
                }
                Ok(())
            };

            for (sid, s) in self.sym_stats.into_iter().enumerate() {
                if !s.is_zero() {
                    buf.push((sid as i64, s));
                    if buf.len() == SYM_BATCH {
                        flush_buf(&mut buf)?;
                    }
                }
            }
            if !self.sym_stats_overflow.is_empty() {
                let mut extra: Vec<(i64, SymbolCallerStats)> = self
                    .sym_stats_overflow
                    .into_iter()
                    .filter(|(_, s)| !s.is_zero())
                    .collect();
                extra.sort_unstable_by_key(|&(sid, _)| sid);
                for item in extra {
                    buf.push(item);
                    if buf.len() == SYM_BATCH {
                        flush_buf(&mut buf)?;
                    }
                }
            }
            if !buf.is_empty() {
                let single = single_stmt.get_or_insert(tx.prepare(
                    "INSERT INTO symbol_caller_stats (symbol_id, prod_direct, prod_import, test_direct, test_import, prod_in_deg, total_in_deg, prod_weak, test_weak, prod_mentions, test_mentions)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )?);
                for (sid, s) in buf {
                    single.execute(params![
                        sid,
                        s.prod_direct as i64,
                        s.prod_import as i64,
                        s.test_direct as i64,
                        s.test_import as i64,
                        s.prod_in_deg as i64,
                        s.total_in_deg as i64,
                        s.prod_weak as i64,
                        s.test_weak as i64,
                        s.prod_mentions as i64,
                        s.test_mentions as i64,
                    ])?;
                }
            }
        }

        // Group rare weights by src_file_id and sort packed common keys as u64 (16B vs 32B).
        let mut rare_by_src: FastMap<i64, Vec<(i64, u8, u8, u64, u32)>> = FastMap::default();
        for ((src, dst, kd, wb), cnt) in self.file_agg_rare {
            rare_by_src
                .entry(src)
                .or_default()
                .push((dst, kd >> 4, kd & 0x0f, wb, cnt));
        }
        let mut common_vec: Vec<(u64, u32)> = self.file_agg_common.into_iter().collect();
        common_vec.sort_unstable_by_key(|&(k, _)| k);

        const FILE_BATCH: usize = 64;
        if !common_vec.is_empty() || !rare_by_src.is_empty() {
            let batch_sql = super::multi_insert_sql(
                "INSERT INTO file_edge_agg (src_file_id, blob)",
                2,
                FILE_BATCH,
            );
            let mut batch_stmt = tx.prepare(&batch_sql)?;
            let mut single = tx.prepare(
                "INSERT INTO file_edge_agg (src_file_id, blob) VALUES (?1, ?2)",
            )?;
            let mut entries_buf: Vec<(i64, u8, u8, u64, u32)> = Vec::new();
            let mut pending: Vec<(i64, Vec<u8>)> = Vec::with_capacity(FILE_BATCH);

            let mut flush_file = |src: i64,
                                  entries_buf: &mut Vec<(i64, u8, u8, u64, u32)>,
                                  pending: &mut Vec<(i64, Vec<u8>)>|
             -> Result<()> {
                let mut blob = Vec::new();
                encode_file_agg(entries_buf, &mut blob);
                pending.push((src, blob));
                if pending.len() == FILE_BATCH {
                    for (j, (fid, b)) in pending.iter().enumerate() {
                        batch_stmt.raw_bind_parameter(j * 2 + 1, *fid)?;
                        batch_stmt.raw_bind_parameter(j * 2 + 2, b.as_slice())?;
                    }
                    batch_stmt.raw_execute()?;
                    pending.clear();
                }
                Ok(())
            };

            let mut i = 0usize;
            while i < common_vec.len() {
                let src = ((common_vec[i].0 >> 36) & 0xff_ffff) as i64;
                entries_buf.clear();
                while i < common_vec.len() && (((common_vec[i].0 >> 36) & 0xff_ffff) as i64) == src
                {
                    let (packed, cnt) = common_vec[i];
                    let dst = ((packed >> 12) & 0xff_ffff) as i64;
                    let kd = ((packed >> 4) & 0xff) as u8;
                    let wcode = (packed & 0x0f) as usize;
                    entries_buf.push((dst, kd >> 4, kd & 0x0f, COMMON_WEIGHTS[wcode].to_bits(), cnt));
                    i += 1;
                }
                if let Some(rare) = rare_by_src.remove(&src) {
                    entries_buf.extend(rare);
                }
                flush_file(src, &mut entries_buf, &mut pending)?;
            }
            if !rare_by_src.is_empty() {
                let mut rem_srcs: Vec<(i64, Vec<(i64, u8, u8, u64, u32)>)> =
                    rare_by_src.into_iter().collect();
                rem_srcs.sort_unstable_by_key(|&(src, _)| src);
                for (src, mut entries) in rem_srcs {
                    flush_file(src, &mut entries, &mut pending)?;
                }
            }
            for (fid, b) in pending {
                single.execute(params![fid, b.as_slice()])?;
            }
        }
        Ok(())
    }
}

/// Exact nested-descendant check matching `CodeGraph::is_nested_descendant_of`.
#[inline]
fn is_nested_descendant_fields(
    src_file_id: i64,
    src_sig: &str,
    src_qname: &str,
    dst_file_id: i64,
    dst_qname: &str,
) -> bool {
    if src_file_id != dst_file_id || !crate::model::is_nested_sig(src_sig) {
        return false;
    }
    let Some(rest) = src_qname.strip_prefix(dst_qname) else {
        return false;
    };
    rest.starts_with("::")
}

/// How many of the production uses that `prod_direct` counts are calls.
pub(crate) fn prod_calls(conn: &Connection, sids: &[i64]) -> Result<FastMap<i64, usize>> {
    let mut calls: FastMap<i64, usize> = FastMap::default();
    for chunk in sids.chunks(400) {
        let mut stmt = conn.prepare(&format!(
            "SELECT ds.id, ds.file_id, ds.qualified_name, ss.file_id, ss.signature, ss.qualified_name
             FROM edges e
             JOIN files sf ON sf.id = e.src_file_id
             JOIN symbols ds ON ds.id = e.dst_symbol_id
             LEFT JOIN symbols ss ON ss.id = e.src_symbol_id
             WHERE e.dst_symbol_id IN ({}) AND e.kind = {} AND e.src_symbol_id IS NOT e.dst_symbol_id
               AND sf.is_test = 0 AND COALESCE(ss.is_test, 0) = 0",
            vec!["?"; chunk.len()].join(","),
            EdgeKind::Calls.as_code()
        ))?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let nested = match r.get::<_, Option<i64>>(3)? {
                Some(file) => is_nested_descendant_fields(
                    file,
                    r.get_ref(4)?.as_str()?,
                    r.get_ref(5)?.as_str()?,
                    r.get(1)?,
                    r.get_ref(2)?.as_str()?,
                ),
                None => false,
            };
            if !nested {
                *calls.entry(r.get(0)?).or_default() += 1;
            }
        }
    }
    Ok(calls)
}

/// Incrementally recompute `symbol_caller_stats` for a bounded set of affected `dst_symbol_id`s.
pub(crate) fn recompute_symbol_caller_stats(
    tx: &Connection,
    dirty_sids: &HashSet<i64>,
) -> Result<()> {
    if dirty_sids.is_empty() {
        return Ok(());
    }
    let mut sids: Vec<i64> = dirty_sids.iter().copied().collect();
    sids.sort_unstable();
    let mut stats: FastMap<i64, SymbolCallerStats> = FastMap::default();
    for chunk in sids.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT e.dst_symbol_id, e.src_symbol_id, e.kind, d.text,
                    sf.is_test, COALESCE(ss.is_test, 0),
                    COALESCE(ss.file_id, -1), COALESCE(ss.signature, ''), COALESCE(ss.qualified_name, ''),
                    ds.file_id, ds.qualified_name, e.test_mirror, ds.kind
             FROM edges e
             JOIN files sf ON sf.id = e.src_file_id
             JOIN edge_details d ON d.id = e.detail_id
             JOIN symbols ds ON ds.id = e.dst_symbol_id
             LEFT JOIN symbols ss ON ss.id = e.src_symbol_id
             WHERE e.dst_symbol_id IN ({})",
            ph
        );
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let dst_sid: i64 = r.get(0)?;
            let src_sid: Option<i64> = r.get(1)?;
            let kind = EdgeKind::from_code(r.get(2)?);
            let detail_txt = r.get_ref(3)?.as_str()?;
            let is_test = r.get::<_, i64>(4)? != 0 || r.get::<_, i64>(5)? != 0;

            let st = stats.entry(dst_sid).or_default();
            // A `test_mirror` row also stands for its folded `test_of` twin.
            st.total_in_deg += 1 + r.get::<_, i64>(11)? as u32;
            if matches!(kind, EdgeKind::Calls | EdgeKind::References | EdgeKind::Inherits)
                && !is_test
            {
                st.prod_in_deg += 1;
            }
            if matches!(
                kind,
                EdgeKind::Calls | EdgeKind::Imports | EdgeKind::Inherits | EdgeKind::References
            ) && src_sid != Some(dst_sid)
                && !crate::graph::is_place_only(detail_txt)
            {
                let nested_desc = if src_sid.is_some() {
                    let ss_fid: i64 = r.get(6)?;
                    let ss_sig = r.get_ref(7)?.as_str()?;
                    let ss_qn = r.get_ref(8)?.as_str()?;
                    let ds_fid: i64 = r.get(9)?;
                    let ds_qn = r.get_ref(10)?.as_str()?;
                    is_nested_descendant_fields(ss_fid, ss_sig, ss_qn, ds_fid, ds_qn)
                } else {
                    false
                };
                if !nested_desc {
                    let is_direct_or_reexp =
                        kind != EdgeKind::Imports || detail_txt.starts_with("reexport:");
                    match (is_test, is_direct_or_reexp) {
                        (false, true) => st.prod_direct += 1,
                        (false, false) => st.prod_import += 1,
                        (true, true) => st.test_direct += 1,
                        (true, false) => st.test_import += 1,
                    }
                    if is_direct_or_reexp {
                        st.add_kind(kind, is_test, detail_txt, Some(SymbolKind::from_str(r.get_ref(12)?.as_str()?)));
                    }
                }
            }
        }
    }

    let mut del_stmt = tx.prepare_cached("DELETE FROM symbol_caller_stats WHERE symbol_id = ?1")?;
    let mut ins_stmt = tx.prepare_cached(
        "INSERT INTO symbol_caller_stats
             (symbol_id, prod_direct, prod_import, test_direct, test_import, prod_in_deg, total_in_deg, prod_weak, test_weak, prod_mentions, test_mentions)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(symbol_id) DO UPDATE SET
             prod_direct = excluded.prod_direct,
             prod_import = excluded.prod_import,
             test_direct = excluded.test_direct,
             test_import = excluded.test_import,
             prod_in_deg = excluded.prod_in_deg,
             total_in_deg = excluded.total_in_deg,
             prod_weak = excluded.prod_weak,
             test_weak = excluded.test_weak,
             prod_mentions = excluded.prod_mentions,
             test_mentions = excluded.test_mentions",
    )?;
    for sid in sids {
        match stats.get(&sid) {
            Some(s) if !s.is_zero() => {
                ins_stmt.execute(params![
                    sid,
                    s.prod_direct as i64,
                    s.prod_import as i64,
                    s.test_direct as i64,
                    s.test_import as i64,
                    s.prod_in_deg as i64,
                    s.total_in_deg as i64,
                    s.prod_weak as i64,
                    s.test_weak as i64,
                    s.prod_mentions as i64,
                    s.test_mentions as i64,
                ])?;
            }
            _ => {
                del_stmt.execute(params![sid])?;
            }
        }
    }
    Ok(())
}

/// Incrementally recompute `file_edge_agg` blobs for a bounded set of affected `src_file_id`s.
pub(crate) fn recompute_file_edge_agg(
    tx: &Connection,
    dirty_fids: &HashSet<i64>,
) -> Result<()> {
    if dirty_fids.is_empty() {
        return Ok(());
    }
    let mut fids: Vec<i64> = dirty_fids.iter().copied().collect();
    fids.sort_unstable();
    let mut agg: FastMap<i64, FastMap<(i64, u8, u64), u32>> = FastMap::default();
    for chunk in fids.chunks(400) {
        let sql = format!(
            "SELECT e.src_file_id, e.dst_file_id, e.kind, e.weight, d.text, e.test_mirror
             FROM edges e
             JOIN edge_details d ON d.id = e.detail_id
             WHERE {}
               AND e.src_file_id != e.dst_file_id
             ORDER BY e.src_file_id, e.id",
            super::edges_from_files("e.", &super::numbered_ph(chunk.len()))
        );
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let src: i64 = r.get(0)?;
            let dst: i64 = r.get(1)?;
            let kind_code: i64 = r.get(2)?;
            let weight: f64 = r.get(3)?;
            let cls = classify_detail(r.get_ref(4)?.as_str()?);
            let kd = ((kind_code as u8) << 4) | (cls & 0x0f);
            let per_dst = agg.entry(src).or_default();
            *per_dst.entry((dst, kd, weight.to_bits())).or_insert(0) += 1;
            if r.get::<_, i64>(5)? != 0 {
                let twin = super::test_mirror_of(&crate::model::GraphEdge {
                    src_file_id: src,
                    dst_file_id: dst,
                    src_symbol_id: None,
                    dst_symbol_id: None,
                    kind: EdgeKind::from_code(kind_code),
                    weight,
                    line: None,
                    detail: std::borrow::Cow::Borrowed(""),
                });
                let kd = ((twin.kind.as_code() as u8) << 4) | (classify_detail(&twin.detail) & 0x0f);
                *per_dst.entry((dst, kd, twin.weight.to_bits())).or_insert(0) += 1;
            }
        }
    }

    let mut del_stmt = tx.prepare_cached("DELETE FROM file_edge_agg WHERE src_file_id = ?1")?;
    let mut ins_stmt = tx.prepare_cached(
        "INSERT INTO file_edge_agg (src_file_id, blob) VALUES (?1, ?2)
         ON CONFLICT(src_file_id) DO UPDATE SET blob = excluded.blob",
    )?;
    let mut entries_buf: Vec<(i64, u8, u8, u64, u32)> = Vec::new();
    let mut blob_buf: Vec<u8> = Vec::new();
    for fid in fids {
        if let Some(map) = agg.remove(&fid) {
            if !map.is_empty() {
                entries_buf.clear();
                entries_buf.extend(
                    map.into_iter()
                        .map(|((dst, kd, wb), cnt)| (dst, kd >> 4, kd & 0x0f, wb, cnt)),
                );
                encode_file_agg(&mut entries_buf, &mut blob_buf);
                ins_stmt.execute(params![fid, blob_buf.as_slice()])?;
                continue;
            }
        }
        del_stmt.execute(params![fid])?;
    }
    Ok(())
}
