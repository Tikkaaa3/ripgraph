//! `cycles --level function`: the functions that call each other in a circle.
//!
//! A circle is a claim about each of its calls, so only calls count whose function is known. Guesses by name and calls that
//! fit several overloads close circles that do not exist: 43 of 47 in commons-io.

use crate::graph::tarjan_sccs;
use crate::model::{FastMap, Symbol};
use crate::packer::OutputFormat;
use crate::store::{is_constructor_name, FunctionCall, GraphStore};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};

/// How much the text formats show. JSON has everything.
const SHOWN_CYCLES: usize = 40;
const SHOWN_FUNCTIONS: usize = 20;

const NOTE: &str = "Only calls whose function is known count. A circle through an interface, a callback or a choice of overloads can be missing.";

/// Functions of which each one reaches all the others.
struct Cycle {
    functions: Vec<Symbol>,
    /// The shortest circle among them: each function with the line where it calls the next one.
    circle: Vec<(usize, usize)>,
}

pub fn is_function_level(level: &str) -> bool {
    matches!(level.to_ascii_lowercase().as_str(), "function" | "functions" | "fn")
}

/// The number of the group of each function that is in a circle.
fn groups(calls: &[&FunctionCall]) -> FastMap<i64, usize> {
    let mut calls_of: HashMap<i64, Vec<i64>> = HashMap::new();
    for call in calls {
        calls_of.entry(call.from).or_default().push(call.to);
    }
    let mut functions: Vec<i64> = calls_of.keys().copied().collect();
    functions.sort_unstable();
    let circles = tarjan_sccs(&functions, &calls_of).into_iter().filter(|group| group.len() > 1);
    circles.enumerate().flat_map(|(i, group)| group.into_iter().map(move |id| (id, i))).collect()
}

/// The calls inside of a group.
fn within<'a>(calls: &[&'a FunctionCall]) -> Vec<&'a FunctionCall> {
    let group = groups(calls);
    let is_within = |call: &&&FunctionCall| group.get(&call.from).is_some_and(|g| group.get(&call.to) == Some(g));
    calls.iter().filter(is_within).copied().collect()
}

/// What the text of a call says: `new A(new B())` calls two functions named `__construct`, so there it is `A::__construct`.
fn called_name(function: &Symbol) -> &str {
    if !is_constructor_name(&function.name) && function.name != "new" {
        return &function.name;
    }
    let name = &function.qualified_name;
    let owner = name.rfind("::").map_or(0, |at| name[..at].rfind("::").map_or(0, |at| at + 2));
    &name[owner..]
}

/// Whether a call of `a` may be one of `b` instead. Without overloads, two functions of one name are the same one for two
/// platforms, and the call is for both.
fn is_rival(a: &Symbol, b: &Symbol, has_overloads: bool) -> bool {
    a.id != b.id && called_name(a) == called_name(b) && (has_overloads || a.qualified_name != b.qualified_name)
}

fn find(store: &GraphStore, include_tests: bool) -> Result<Vec<Cycle>> {
    let calls = store.calls_between_functions(include_tests)?;
    let at_place_of = |call: &FunctionCall| {
        let place = (call.from, call.line);
        let first = calls.partition_point(|other| (other.from, other.line) < place);
        &calls[first..calls.partition_point(|other| (other.from, other.line) <= place)]
    };
    // Most functions are in no circle at all, so the names are read for those only that may be. A function that calls itself
    // is no circle of several.
    let sure = within(&calls.iter().filter(|call| call.sure && call.from != call.to).collect::<Vec<_>>());
    let mut ids: Vec<i64> = sure.iter().flat_map(|call| at_place_of(call).iter().map(|other| other.to).chain([call.from])).collect();
    ids.sort_unstable();
    ids.dedup();
    let functions: FastMap<i64, Symbol> = store.symbols_by_ids_slim(&ids, None)?.into_iter().map(|s| (s.id, s)).collect();
    let is_known = |call: &&&FunctionCall| {
        !at_place_of(call).iter().any(|other| is_rival(&functions[&call.to], &functions[&other.to], call.has_overloads))
    };
    let known: Vec<&FunctionCall> = sure.iter().filter(is_known).copied().collect();

    let mut members: Vec<Vec<i64>> = Vec::new();
    for (id, group) in groups(&known) {
        members.resize_with(members.len().max(group + 1), Vec::new);
        members[group].push(id);
    }
    let mut cycles: Vec<Cycle> = members
        .into_iter()
        .map(|ids| {
            let mut functions: Vec<Symbol> = ids.iter().map(|id| functions[id].clone()).collect();
            functions.sort_by(|a, b| (&a.file_path, a.start_line, a.id).cmp(&(&b.file_path, b.start_line, b.id)));
            let index: FastMap<i64, usize> = functions.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
            let mut calls = vec![Vec::new(); functions.len()];
            for call in &known {
                if let (Some(&from), Some(&to)) = (index.get(&call.from), index.get(&call.to)) {
                    calls[from].push((to, call.line));
                }
            }
            calls.iter_mut().for_each(|calls| calls.sort_unstable());
            Cycle { circle: shortest_circle(&calls), functions }
        })
        .collect();
    let first = |cycle: &Cycle| (cycle.functions[0].file_path.clone(), cycle.functions[0].start_line, cycle.functions[0].id);
    cycles.sort_by(|a, b| b.functions.len().cmp(&a.functions.len()).then_with(|| first(a).cmp(&first(b))));
    Ok(cycles)
}

/// The shortest circle, or the first of several. `calls` has the function and the line of each call.
fn shortest_circle(calls: &[Vec<(usize, usize)>]) -> Vec<(usize, usize)> {
    let mut best: Vec<(usize, usize)> = Vec::new();
    for start in 0..calls.len() {
        // The call that was the first to reach each function.
        let mut reached: Vec<Option<(usize, usize)>> = vec![None; calls.len()];
        let mut queue = VecDeque::from([(start, 1)]);
        while let Some((function, length)) = queue.pop_front() {
            if reached[start].is_some() || !best.is_empty() && length >= best.len() {
                break;
            }
            for &(to, line) in &calls[function] {
                if reached[to].is_none() {
                    reached[to] = Some((function, line));
                    queue.push_back((to, length + 1));
                }
            }
        }
        if let Some(mut call) = reached[start] {
            best = vec![call];
            while call.0 != start {
                call = reached[call.0].expect("each function on the way was reached");
                best.push(call);
            }
            best.reverse();
        }
        if best.len() == 2 {
            break;
        }
    }
    best
}

pub(crate) fn run(store: &GraphStore, repo: &str, include_tests: bool, format: OutputFormat) -> Result<String> {
    let cycles = find(store, include_tests)?;
    Ok(match format {
        OutputFormat::Json => as_json(repo, &cycles)?,
        _ => as_text(repo, &cycles, format),
    })
}

fn as_json(repo: &str, cycles: &[Cycle]) -> Result<String> {
    let function = |f: &Symbol| json!({ "symbol": f.qualified_name, "file": f.file_path, "line": f.start_line, "end_line": f.end_line });
    let cycles: Vec<Value> = cycles
        .iter()
        .map(|cycle| {
            let steps = cycle.circle.iter().enumerate().map(|(i, &(from, line))| {
                let next = cycle.circle[(i + 1) % cycle.circle.len()].0;
                let (from, to) = (&cycle.functions[from], &cycle.functions[next]);
                json!({ "from": from.qualified_name, "to": to.qualified_name, "file": from.file_path, "line": line })
            });
            json!({
                "size": cycle.functions.len(),
                "functions": cycle.functions.iter().map(function).collect::<Vec<_>>(),
                "shortest_circle": steps.collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(serde_json::to_string_pretty(&json!({ "repo": repo, "level": "function", "count": cycles.len(), "note": NOTE, "cycles": cycles }))?)
}

fn as_text(repo: &str, cycles: &[Cycle], format: OutputFormat) -> String {
    let is_xml = format == OutputFormat::Xml;
    let mut out = match is_xml {
        true => format!("<cycles repo=\"{repo}\" level=\"function\" count=\"{}\">\n  <note>{NOTE}</note>\n", cycles.len()),
        false => format!("## Call Cycles (`{repo}` · function level · {} cycles)\n\n_{NOTE}_\n\n", cycles.len()),
    };
    for (i, cycle) in cycles.iter().take(SHOWN_CYCLES).enumerate() {
        let size = cycle.functions.len();
        let names: Vec<String> = cycle.circle.iter().map(|&(f, line)| format!("{}:{line}", cycle.functions[f].qualified_name)).collect();
        let circle = format!("{} -> {}", names.join(" -> "), cycle.functions[cycle.circle[0].0].qualified_name);
        out += &match is_xml {
            true => format!("  <cycle index=\"{}\" size=\"{size}\" circle=\"{circle}\">\n", i + 1),
            false => format!("{}. ({size} functions) `{circle}`\n", i + 1),
        };
        for f in cycle.functions.iter().take(SHOWN_FUNCTIONS) {
            out += &match is_xml {
                true => format!("    {}:{} {}\n", f.file_path, f.start_line, f.qualified_name),
                false => format!("   - `{}:L{}` `{}`\n", f.file_path, f.start_line, f.qualified_name),
            };
        }
        if size > SHOWN_FUNCTIONS {
            out += &format!("    ... +{} more functions (`--format json` has all)\n", size - SHOWN_FUNCTIONS);
        }
        if is_xml {
            out += "  </cycle>\n";
        }
    }
    if cycles.len() > SHOWN_CYCLES {
        out += &format!("  ... +{} more cycles (`--format json` has all)\n", cycles.len() - SHOWN_CYCLES);
    }
    if is_xml {
        out += "</cycles>\n";
    }
    out
}
