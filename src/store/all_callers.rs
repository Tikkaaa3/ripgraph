//! `impact --full`: every caller within the asked steps, in code and in tests. Without it the answer has to stay short, so the
//! later steps are about a choice of the callers.

use super::*;
use crate::graph::{is_nested_descendant_of, ValueLines, OBJECT_ENTRY};
use crate::model::{FastSet, ImpactCaller, ImpactReport};

const LINKS: &str = "0, 4, 5"; // calls, inherits, references

/// The strongest link of a caller into the step before it.
struct Link {
    /// None: code of the file outside of all functions.
    caller: Option<i64>,
    file: i64,
    line: usize,
    kind: EdgeKind,
    weight: f64,
    /// The caller in the step before, by its place in the list.
    to: usize,
}

fn place_of(c: &ImpactCaller) -> (&str, usize, Option<(usize, &str)>) {
    (&c.file_path, c.line, c.symbol.as_ref().map(|s| (s.start_line, s.qualified_name.as_str())))
}

impl GraphStore {
    /// Puts all callers in the later steps of the report, each function once and on a shortest way, and all test code among
    /// them in `tests`.
    pub(crate) fn add_all_callers(&self, report: &mut ImpactReport, depth: usize, all_files: Option<&HashMap<i64, FileRecord>>) -> Result<()> {
        let target = report.target.clone();
        let mut files: HashMap<i64, FileRecord> = HashMap::new();
        let mut symbols: HashMap<i64, Symbol> = report.hop1_callers.iter().filter_map(|c| c.symbol.clone()).map(|s| (s.id, s)).collect();
        let mut seen: FastSet<i64> = symbols.keys().copied().chain([target.id]).collect();
        let mut seen_files: FastSet<String> = report.hop1_callers.iter().filter(|c| c.symbol.is_none()).map(|c| c.file_path.clone()).collect();
        let mut seen_tests: FastSet<i64> = report.tests.iter().map(|t| t.id).collect();
        let mut steps = [Vec::new(), Vec::new()];
        let mut last = report.hop1_callers.clone();
        report.deeper_count = 0;
        report.deeper_entry_points.clear();
        for hop in 2..=depth.clamp(1, 3) + 1 {
            // The first place of each function: the list is in the order of the answer.
            let mut place: FastMap<i64, usize> = FastMap::default();
            for (i, caller) in last.iter().enumerate() {
                if let Some(s) = caller.symbol.as_ref().filter(|s| s.id != target.id) {
                    place.entry(s.id).or_insert(i);
                }
            }
            let mut links = self.links_into(&place, &mut symbols, all_files)?;
            let new_files: Vec<i64> = links.iter().map(|l| l.file).filter(|id| !files.contains_key(id)).collect::<FastSet<_>>().into_iter().collect();
            match all_files {
                Some(all) => files.extend(new_files.iter().filter_map(|id| Some((*id, all.get(id)?.clone())))),
                None => files.extend(self.files_by_ids(&new_files)?.into_iter().map(|f| (f.id, f))),
            }
            links.retain(|link| match link.caller {
                Some(id) => !seen.contains(&id) && symbols.get(&id).is_some_and(|s| !is_nested_descendant_of(s, &target)),
                None => files.get(&link.file).is_some_and(|f| !seen_files.contains(&f.path)),
            });
            // Their order in the index is by chance.
            links.sort_by_key(|link| (link.to, link.kind.as_str()));
            let mut callers: Vec<ImpactCaller> = links
                .iter()
                .filter_map(|link| {
                    let to = &last[link.to];
                    let path = files.get(&link.file)?.path.clone();
                    let symbol = link.caller.and_then(|id| symbols.get(&id)).cloned();
                    let name = symbol.as_ref().map_or("<module>", |s| &s.qualified_name);
                    let weight = (to.edge_weight * link.weight * if hop == 2 { 0.8 } else { 0.75 }).clamp(0.1, 1.0);
                    let next = to.symbol.as_ref()?;
                    let call_path = match &symbol {
                        _ if hop == 2 => format!("{path}:{name}:L{} -> {}", link.line, to.call_path),
                        Some(s) => format!("{path}:{name} (L{}-{}):L{} -> {}:{}", s.start_line, s.end_line, link.line, next.file_path, next.qualified_name),
                        None => format!("{path}:{name}:L{} -> {}:{}", link.line, next.file_path, next.qualified_name),
                    };
                    let (line, edge_kind) = (link.line, link.kind);
                    Some(ImpactCaller { symbol, file_path: path, line, hop, edge_kind, edge_weight: weight, relevance: weight, call_path, name_only: false })
                })
                .collect();
            // The strongest link of each, then by place, then to the first in the list before.
            callers.sort_by(|a, b| b.edge_weight.total_cmp(&a.edge_weight).then_with(|| place_of(a).cmp(&place_of(b))));
            callers.retain(|c| match &c.symbol {
                Some(s) => seen.insert(s.id),
                None => seen_files.insert(c.file_path.clone()),
            });
            let test_files: FastSet<&str> = files.values().filter(|f| f.is_test).map(|f| f.path.as_str()).collect();
            let is_test = |c: &ImpactCaller| c.symbol.as_ref().is_some_and(|s| s.is_test) || test_files.contains(c.file_path.as_str());
            if hop > depth.clamp(1, 3) {
                callers.retain(|c| !is_test(c) && c.symbol.is_some());
                report.deeper_count = callers.len();
                if callers.len() <= 8 {
                    report.deeper_entry_points = callers.into_iter().map(|c| c.call_path).collect();
                }
                break;
            }
            // For the code of a test file outside of all functions, its first symbol stands, as on the first step.
            let first_symbol = |path: &str| -> Result<Option<Symbol>> {
                let first = "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id WHERE f.path = ?1 ORDER BY s.id LIMIT 1";
                let id: Option<i64> = self.conn.query_row(first, [path], |r| r.get(0)).optional()?;
                Ok(self.symbols_by_ids_slim(&id.into_iter().collect::<Vec<_>>(), all_files)?.pop())
            };
            let around: HashMap<i64, Symbol> = self.tests_around_locals(callers.iter().filter_map(|c| c.symbol.as_ref()))?.into_iter().collect();
            for caller in callers.iter().filter(|c| is_test(c)) {
                let test = match &caller.symbol {
                    Some(s) => Some(around.get(&s.id).unwrap_or(s).clone()),
                    None => first_symbol(&caller.file_path)?,
                };
                report.tests.extend(test.filter(|t| seen_tests.insert(t.id)));
            }
            steps[hop - 2] = callers.clone();
            last = callers;
        }
        // There can be thousands, and their places say enough.
        let listed = steps.iter_mut().flatten().filter_map(|c| c.symbol.as_mut()).chain(&mut report.tests);
        listed.for_each(|s| s.signature.clear());
        [report.hop2_callers, report.hop3_callers] = steps;
        report.hop2_truncated = 0;
        report.cut_steps = None;
        report.full = true;
        Ok(())
    }

    /// The links into the functions of a step. Who calls a function that gives an object has those in it too (`OBJECT_ENTRY`).
    fn links_into(&self, place: &FastMap<i64, usize>, symbols: &mut HashMap<i64, Symbol>, files: Option<&HashMap<i64, FileRecord>>) -> Result<Vec<Link>> {
        let mut ids: Vec<i64> = place.keys().copied().collect();
        ids.sort_unstable();
        let mut edges = self.edges_by_id_col("dst_symbol_id", &ids, Some(LINKS))?;
        let mut makers: FastMap<i64, usize> = FastMap::default();
        for e in edges.iter().filter(|e| e.detail == OBJECT_ENTRY) {
            if let (Some(maker), Some(to)) = (e.src_symbol_id, e.dst_symbol_id) {
                makers.entry(maker).or_insert(place[&to]);
            }
        }
        let mut maker_ids: Vec<i64> = makers.keys().copied().filter(|id| !place.contains_key(id)).collect();
        maker_ids.sort_unstable();
        edges.extend(self.edges_by_id_col("dst_symbol_id", &maker_ids, Some(LINKS))?);
        edges.retain(|e| e.detail != OBJECT_ENTRY);

        let mut values = ValueLines::default();
        self.load_values(edges.iter(), &mut values, symbols, files)?;
        let links: Vec<Link> = edges
            .iter()
            .filter_map(|e| {
                let to = e.dst_symbol_id?;
                let to = *place.get(&to).or_else(|| makers.get(&to))?;
                Some(Link { caller: values.caller_of(e), file: e.src_file_id, line: e.line.unwrap_or(1), kind: e.kind, weight: e.weight, to })
            })
            .collect();
        let mut missing: Vec<i64> = links.iter().filter_map(|l| l.caller).filter(|id| !symbols.contains_key(id)).collect();
        missing.sort_unstable();
        missing.dedup();
        symbols.extend(self.symbols_by_ids_slim(&missing, files)?.into_iter().map(|s| (s.id, s)));
        Ok(links)
    }
}
