//! `path`: the shortest ways from one symbol to another. Each step is a use in the code of the symbol before, as `callees`
//! lists it.

use super::*;
use crate::go_types::{may_be_same, method_shape};
use crate::graph::{closest_at, is_owner_type_kind, is_name_only_detail, narrow_path_candidates, shared_dir_prefix_depth};
use crate::model::{FastMap, FastSet};
use std::collections::hash_map::Entry;

/// How a way comes to a symbol. Only a use is a step: the others say what it runs without naming it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The symbol before uses it in this line.
    Use(Option<usize>),
    /// A constructor of the type before.
    Constructor,
    /// It overrides or implements the method before, so a call of that one can run it.
    Override,
    /// A method of the type before, which the question is about.
    Member,
    /// The type of the method before, which the question is about.
    Type,
}

impl Via {
    /// What the answer calls it, if it is no step.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Via::Use(_) => None,
            Via::Constructor => Some("constructor"),
            Via::Override => Some("override"),
            Via::Member => Some("member"),
            Via::Type => Some("type"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PathNode {
    pub symbol: Symbol,
    pub via: Via,
}

type Way = Vec<(i64, Via)>;

/// How many steps a symbol is from an end of the way.
type Steps = FastMap<i64, usize>;

/// A use of a symbol in the code of another one.
#[derive(Clone, Copy)]
struct Link {
    to: i64,
    /// What speaks against it, as `Use::doubt` counts it.
    doubt: usize,
    line: Option<usize>,
    /// The symbol that the line names, if `to` is only what runs: a class or the method of a type above.
    over: Option<(i64, Via)>,
}

/// A use of a symbol in the index.
#[derive(Clone, Copy)]
struct Use {
    /// The symbol with the use in its code, or the one that is used there.
    other: i64,
    kind: EdgeKind,
    /// Whether an override can run in place of the method: not if the line says `super`, and not if the object is of a
    /// type below that has the method from above, as the overrides of its neighbours are none of it.
    is_open: bool,
    /// Whether the call may mean another symbol.
    is_guess: bool,
    line: Option<usize>,
}

impl Use {
    /// Whether it runs what the symbol stands for too.
    fn runs(&self, via: Via) -> bool {
        match via {
            Via::Constructor => self.kind == EdgeKind::Calls,
            _ => self.is_open && self.kind != EdgeKind::Inherits,
        }
    }

    /// One guess is worse than all the uses on a way that are no calls, as that of a class in a type.
    fn doubt(&self, via: Option<Via>) -> usize {
        let guesses = usize::from(self.is_guess) + usize::from(via == Some(Via::Override));
        guesses * 100 + usize::from(self.kind != EdgeKind::Calls)
    }
}

/// What the lines of a file declare.
#[derive(Default)]
struct Places {
    is_python: bool,
    symbols: Vec<(i64, SymbolKind, usize, usize)>,
}

impl Places {
    /// Whose code a line is that is in the body of no function: the field or constant in it, and the type around it. Only
    /// Python has a use in the lines of a function that is not in its body: a decorator. Elsewhere one that starts in the
    /// line says nothing: `class A { int a = make(); int b() { } }`
    fn owners(&self, line: usize) -> impl Iterator<Item = i64> {
        let value = closest_at(self.symbols.iter().copied(), line).filter(|(_, kind)| kind.has_value());
        let around = self.symbols.iter().copied().filter(|&(_, kind, first, _)| match kind {
            SymbolKind::Function | SymbolKind::Method => self.is_python || first < line,
            _ => is_owner_type_kind(kind),
        });
        let around = closest_at(around, line).filter(|(_, kind)| self.is_python || is_owner_type_kind(*kind));
        value.into_iter().chain(around).map(|(id, _)| id)
    }
}

/// A method with its language, and its type with the kind of that.
struct Method {
    symbol: Symbol,
    language: Language,
    of: i64,
    of_kind: SymbolKind,
}

/// The methods that run when a type of this name is built.
fn constructor_names(type_name: &str, language: Language) -> Vec<&str> {
    match language {
        Language::Python => vec!["__init__", "__new__", "__post_init__"],
        Language::Ruby => vec!["initialize"],
        _ => constructor_name(type_name, language).into_iter().collect(),
    }
}

/// Whether `X()` has a link to the class only. In the other languages it has one to the constructor too, if it has one.
fn hides_constructor(language: Language) -> bool {
    language.is_js() || language == Language::Python
}

impl Method {
    fn by_place(&self, other: &Method) -> std::cmp::Ordering {
        let place = |m: &Method| (m.symbol.start_line, m.symbol.end_line);
        self.symbol.file_path.cmp(&other.symbol.file_path).then_with(|| place(self).cmp(&place(other)))
    }

    fn is_constructor(&self) -> bool {
        let of = self.symbol.qualified_name.rsplit("::").nth(1).unwrap_or_default();
        constructor_names(of, self.language).contains(&self.symbol.name.as_str())
    }

    fn says(&self, word: &str) -> bool {
        let signature = &self.symbol.signature;
        let head = signature.split(&format!("{}(", self.symbol.name)).next().unwrap_or(signature);
        // C++ has `override` at the end.
        let end = if self.language == Language::Cpp { signature.rsplit(')').next().unwrap_or_default() } else { "" };
        head.split_whitespace().chain(end.split_whitespace()).any(|w| w == word)
    }

    /// Go: whether an interface declares it.
    fn is_abstract(&self) -> bool {
        interface::is_abstract(self.language, self.symbol.kind, &self.symbol.signature)
    }

    /// Go: whether it is the method `of` that an interface asks for. A name with a small letter belongs to its package.
    fn fits(&self, of: &Method) -> bool {
        let [own, needed] = [self, of].map(|m| method_shape(&m.symbol.signature));
        may_be_same(&own, &needed) && (of.symbol.exported || dir_of(&self.symbol) == dir_of(&of.symbol))
    }

    /// Whether a call of `of`, a method of this name in a type above, can run this one.
    fn overrides(&self, of: &Method) -> bool {
        if [self, of].iter().any(|m| m.says("static") || m.says("private") || interface::is_kotlin_extension(&m.symbol.signature)) {
            return false;
        }
        match self.language {
            Language::Kotlin | Language::Swift | Language::CSharp if of.of_kind != SymbolKind::Interface => {
                if !self.says("override") && !self.says("actual") {
                    return false;
                }
            }
            Language::Cpp if !self.says("override") && !of.says("virtual") => return false,
            Language::Java | Language::Kotlin | Language::Swift | Language::CSharp | Language::Cpp => {}
            // No overloads.
            _ => return true,
        }
        match (self.parameters(), of.parameters()) {
            (Some(a), Some(b)) => a.can_be(&b) && self.type_parameters() == of.type_parameters(),
            _ => true,
        }
    }

    fn type_parameters(&self) -> u8 {
        interface::csharp_type_params(self.language, self.symbol.kind, &self.symbol.signature, &self.symbol.name)
    }

    /// None: the signature does not say them.
    fn parameters(&self) -> Option<Parameters> {
        let signature = &self.symbol.signature;
        let from_name = &signature[signature.find(&self.symbol.name)?..];
        let list = &from_name[from_name.find('(')? + 1..];
        let (mut depth, mut before, mut params, mut param) = (0, ' ', Vec::new(), String::new());
        let end = list.char_indices().find(|&(_, c)| {
            match c {
                ')' if depth == 0 => return true,
                ',' if depth == 0 => params.push(std::mem::take(&mut param)),
                '(' | '<' | '{' => depth += 1,
                ')' | '}' => depth -= 1,
                // `(Int) -> Unit`
                '>' if !matches!(before, '-' | '=') => depth -= 1,
                _ if depth == 0 => param.push(c),
                _ => {}
            }
            before = c;
            false
        });
        let is_cut = end.is_none();
        if !is_cut && !param.trim().is_empty() {
            params.push(param);
        }
        let type_of = |param: &String| {
            let param = param.split('=').next().unwrap_or(param).trim();
            let (ty, is_list) = match self.language {
                Language::Swift => (param.split([' ', ':']).next()?, false),
                Language::Kotlin => param.split_once(':').map(|(name, ty)| (ty, name.split_whitespace().any(|word| word == "vararg")))?,
                _ => param.rsplit_once(char::is_whitespace).map(|(ty, _)| (ty, ty.ends_with("...")))?,
            };
            let ty = ty.trim().trim_end_matches(['.', '?', '*', '&']);
            let ty = ty.rsplit(|c: char| c.is_whitespace() || c == '.').next()?;
            Some(if is_list { format!("{ty}[]") } else { ty.to_string() })
        };
        Some(Parameters { types: params.iter().map(type_of).collect::<Option<_>>()?, is_cut })
    }
}

fn dir_of(symbol: &Symbol) -> &str {
    symbol.file_path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The parameters of a method, as far as its signature says them.
struct Parameters {
    /// Without type arguments and packages, in Swift the labels: `["Action", "Context"]`.
    types: Vec<String>,
    /// A long signature has no end: there is at least one more.
    is_cut: bool,
}

impl Parameters {
    /// Whether they can be those of the same method.
    fn can_be(&self, other: &Parameters) -> bool {
        let (here, there) = (self.types.len(), other.types.len());
        let is_as_long = match (self.is_cut, other.is_cut) {
            (false, false) => here == there,
            (true, false) => here < there,
            (false, true) => there < here,
            (true, true) => true,
        };
        is_as_long && self.types.iter().zip(&other.types).all(|(a, b)| is_same_type(a, b))
    }
}

/// Whether two types of a parameter can be the same: a type variable stands for any type, but not `E...` for a `List`.
fn is_same_type(mut a: &str, mut b: &str) -> bool {
    while let (Some(of_a), Some(of_b)) = (a.strip_suffix("[]"), b.strip_suffix("[]")) {
        (a, b) = (of_a, of_b);
    }
    a == b || is_type_variable(a) || is_type_variable(b)
}

/// `T`, `K2`, `TResult`
fn is_type_variable(ty: &str) -> bool {
    crate::java_overload::is_type_var(ty) || ty.starts_with('T') && ty.chars().nth(1).is_some_and(|c| c.is_ascii_uppercase())
}

/// The ids that `known` does not have yet. It has them from then on.
fn new_in<T: Default>(known: &mut FastMap<i64, T>, ids: impl IntoIterator<Item = i64>) -> Vec<i64> {
    let is_new = |id: &i64| match known.entry(*id) {
        Entry::Vacant(entry) => {
            entry.insert(T::default());
            true
        }
        Entry::Occupied(_) => false,
    };
    ids.into_iter().filter(is_new).collect()
}

/// What the index says, as far as the search has read it.
struct Search<'s> {
    store: &'s GraphStore,
    /// Whether a call can run an override in a test.
    with_tests: bool,
    /// `Use` from a row of `edges`.
    columns: String,
    /// What a step is among the edges. Outside of all functions only calls count.
    is_step: String,
    links: FastMap<i64, Vec<Link>>,
    uses_of: FastMap<i64, Vec<Use>>,
    users: FastMap<i64, Vec<i64>>,
    /// What a use of the symbol can run without naming it, and the reverse.
    runs: FastMap<i64, Vec<(i64, Via)>>,
    run_by: FastMap<i64, Vec<(i64, Via)>>,
    /// The constructors among the symbols on both sides of a use, each with its type.
    builds: FastMap<i64, i64>,
    places: FastMap<i64, Places>,
    types_below: FastMap<i64, Vec<i64>>,
    types_above: FastMap<i64, Vec<i64>>,
    named: FastMap<String, Vec<Method>>,
}

impl<'s> Search<'s> {
    fn new(store: &'s GraphStore, with_tests: bool) -> Result<Self> {
        let (mut guesses, mut closed, mut no_steps) = (Vec::new(), Vec::new(), Vec::new());
        let mut stmt = store.conn.prepare("SELECT id, text FROM edge_details")?;
        let mut details = stmt.query([])?;
        while let Some(row) = details.next()? {
            let (id, detail) = (row.get::<_, i64>(0)?.to_string(), row.get_ref(1)?.as_str()?);
            let is_override = detail == "polymorphic_override";
            if detail == crate::graph::NESTED_DEF {
                no_steps.push(id.clone());
            }
            if is_override || detail.contains("super") || detail.contains("inherited") {
                closed.push(id.clone());
            }
            if is_override || is_name_only_detail(detail) {
                guesses.push(id);
            }
        }
        let (guesses, closed, no_steps) = (guesses.join(","), closed.join(","), no_steps.join(","));
        Ok(Search {
            store,
            with_tests,
            columns: format!("kind, detail_id NOT IN ({closed}), detail_id IN ({guesses}), line"),
            // That a function is declared in another one is no use of it.
            is_step: format!("(kind = 0 OR kind IN (4, 5) AND src_symbol_id IS NOT NULL) AND detail_id NOT IN ({no_steps})"),
            links: Default::default(),
            uses_of: Default::default(),
            users: Default::default(),
            runs: Default::default(),
            run_by: Default::default(),
            builds: Default::default(),
            places: Default::default(),
            types_below: Default::default(),
            types_above: Default::default(),
            named: Default::default(),
        })
    }

    /// The rows of a query about many ids or names, with `{}` in their place.
    fn rows<P: rusqlite::ToSql, T>(&self, sql: &str, of: &[P], mut row: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
        let mut out = Vec::new();
        for some in of.chunks(400) {
            let mut stmt = self.store.conn.prepare_cached(&sql.replace("{}", &vec!["?"; some.len()].join(",")))?;
            for found in stmt.query_map(rusqlite::params_from_iter(some), &mut row)? {
                out.push(found?);
            }
        }
        Ok(out)
    }

    fn symbols<P: rusqlite::ToSql>(&self, which: &str, of: &[P]) -> Result<Vec<(Symbol, Language)>> {
        let sql = format!(
            "SELECT s.id, s.file_id, f.path, s.name, s.qualified_name, s.kind, s.start_line, s.end_line, s.signature, '', s.exported,
                    s.is_test OR f.is_test, f.language
             FROM symbols s JOIN files f ON f.id = s.file_id WHERE {which}"
        );
        self.rows(&sql, of, |r| Ok((GraphStore::row_to_symbol(r)?, Language::from_str(r.get_ref(12)?.as_str()?))))
    }

    fn methods<P: rusqlite::ToSql>(&self, which: &str, of: &[P]) -> Result<Vec<Method>> {
        self.with_types(self.symbols(&format!("{which} AND s.kind = 'method'"), of)?)
    }

    /// The methods with their types: the one around it, else the only one of the name in the file, as for an `impl`, or in
    /// the repo, as for an extension. In Go that of its package.
    fn with_types(&self, methods: Vec<(Symbol, Language)>) -> Result<Vec<Method>> {
        fn of_name(s: &Symbol) -> &str {
            s.qualified_name.rsplit_once("::").map_or("", |(of, _)| of)
        }
        let mut names: Vec<&str> = methods.iter().map(|(m, _)| of_name(m)).collect();
        names.sort_unstable();
        names.dedup();
        let mut types: FastMap<String, Vec<(Symbol, Language)>> = FastMap::default();
        let is_type = "(s.kind IN ('class', 'struct', 'enum', 'interface', 'trait') OR s.kind = 'type' AND f.language = 'go')";
        for ty in self.symbols(&format!("s.qualified_name COLLATE NOCASE IN ({{}}) AND {is_type}"), &names)? {
            types.entry(ty.0.qualified_name.clone()).or_default().push(ty);
        }
        let with_type = |(symbol, language): (Symbol, Language)| {
            let types = types.get(of_name(&symbol))?;
            let is_around = |t: &Symbol| t.file_id == symbol.file_id && t.start_line <= symbol.start_line && symbol.end_line <= t.end_line;
            let around = types.iter().filter(|(t, _)| is_around(t)).max_by_key(|(t, _)| t.start_line);
            let is_go = language == Language::Go;
            let mut here = types.iter().filter(|(t, _)| t.file_id == symbol.file_id);
            let mut others = types.iter().filter(|(t, l)| language.can_call(*l) && (!is_go || dir_of(t) == dir_of(&symbol)));
            let around = around.or_else(|| here.next().filter(|_| here.next().is_none()));
            let (ty, _) = around.or_else(|| others.next().filter(|_| is_go || others.next().is_none()))?;
            Some(Method { of: ty.id, of_kind: ty.kind, symbol, language })
        };
        Ok(methods.into_iter().filter_map(with_type).collect())
    }

    fn load_places(&mut self, files: impl Iterator<Item = i64>) -> Result<()> {
        let mut files: Vec<i64> = files.filter(|file| !self.places.contains_key(file)).collect();
        files.sort_unstable();
        files.dedup();
        let sql = "SELECT s.file_id, f.language = 'python', s.id, s.kind, s.start_line, s.end_line
                   FROM symbols s JOIN files f ON f.id = s.file_id WHERE s.file_id IN ({})";
        let rows = self.rows(sql, &files, |r| {
            let lines = (r.get::<_, i64>(4)? as usize, r.get::<_, i64>(5)? as usize);
            Ok((r.get(0)?, r.get(1)?, (r.get(2)?, SymbolKind::from_str(r.get_ref(3)?.as_str()?), lines.0, lines.1)))
        })?;
        self.places.extend(files.into_iter().map(|file| (file, Places::default())));
        for (file, is_python, symbol) in rows {
            let places = self.places.entry(file).or_default();
            places.is_python = is_python;
            places.symbols.push(symbol);
        }
        Ok(())
    }

    /// A row with the columns of `Use` from `at` on.
    fn row_to_use(r: &rusqlite::Row, other: i64, at: usize) -> rusqlite::Result<Use> {
        let line = r.get::<_, Option<i64>>(at + 3)?.map(|line| line as usize);
        Ok(Use { other, kind: EdgeKind::from_code(r.get(at)?), is_open: r.get(at + 1)?, is_guess: r.get(at + 2)?, line })
    }

    /// Loads the uses in the code of each symbol: of each other symbol the best known one, then the first.
    fn load_links(&mut self, of: &[i64]) -> Result<()> {
        let new = new_in(&mut self.links, of.iter().copied());
        let uses = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, Self::row_to_use(r, r.get(1)?, 2)?));
        let (columns, is_step) = (&self.columns, &self.is_step);
        let sql = format!("SELECT src_symbol_id, dst_symbol_id, {columns} FROM edges WHERE src_symbol_id IN ({{}}) AND dst_symbol_id IS NOT NULL AND {is_step}");
        let mut found = self.rows(&sql, &new, uses)?;
        let files = "SELECT DISTINCT s.file_id FROM symbols s JOIN files f ON f.id = s.file_id
                     WHERE s.id IN ({}) AND (s.kind NOT IN ('function', 'method') OR f.language = 'python')";
        let mut files: Vec<i64> = self.rows(files, &new, |r| r.get(0))?;
        files.sort_unstable();
        files.dedup();
        let sql = format!(
            "SELECT src_file_id, dst_symbol_id, {columns} FROM edges
             WHERE src_file_id IN ({{}}) AND +src_symbol_id IS NULL AND dst_symbol_id IS NOT NULL AND {is_step}"
        );
        let in_no_function = self.rows(&sql, &files, uses)?;
        self.load_places(in_no_function.iter().map(|(file, _)| *file))?;
        let is_new: FastSet<i64> = new.iter().copied().collect();
        for (file, used) in in_no_function {
            let owners = self.places[&file].owners(used.line.unwrap_or(0));
            found.extend(owners.filter(|id| is_new.contains(id)).map(|id| (id, used)));
        }
        self.load_runs(found.iter().map(|(_, used)| used.other))?;
        for (from, used) in found {
            let links = self.links.entry(from).or_default();
            links.push(Link { to: used.other, doubt: used.doubt(None), line: used.line, over: None });
            let runs = self.runs[&used.other].iter().filter(|(_, via)| used.runs(*via));
            links.extend(runs.map(|&(to, via)| Link { to, doubt: used.doubt(Some(via)), line: used.line, over: Some((used.other, via)) }));
        }
        for id in new {
            let links = self.links.entry(id).or_default();
            let rank = |link: &Link| (link.to, link.doubt, link.over.is_some(), link.line);
            links.sort_unstable_by_key(rank);
            // The place of two such methods decides in `ways`, as an id says nothing.
            links.dedup_by(|next, link| next.to == link.to && rank(next) != rank(link));
        }
        Ok(())
    }

    /// Loads the symbols that use each one in their code.
    fn load_users(&mut self, of: &[i64]) -> Result<()> {
        let new = new_in(&mut self.users, of.iter().copied());
        self.load_run_by(&new)?;
        let run_by = new.iter().flat_map(|id| &self.run_by[id]).map(|(id, _)| *id);
        let used = new_in(&mut self.uses_of, new.iter().copied().chain(run_by));
        let sql = format!("SELECT dst_symbol_id, src_symbol_id, src_file_id, {} FROM edges WHERE dst_symbol_id IN ({{}}) AND {}", self.columns, self.is_step);
        let uses = self.rows(&sql, &used, |r| {
            let from = r.get::<_, Option<i64>>(1)?;
            Ok((r.get::<_, i64>(0)?, from.is_none().then_some(r.get::<_, i64>(2)?), Self::row_to_use(r, from.unwrap_or(0), 3)?))
        })?;
        self.load_places(uses.iter().filter_map(|(_, file, _)| *file))?;
        for (to, in_no_function, used) in uses {
            let uses = self.uses_of.entry(to).or_default();
            match in_no_function {
                None => uses.push(used),
                Some(file) => uses.extend(self.places[&file].owners(used.line.unwrap_or(0)).map(|other| Use { other, ..used })),
            }
        }
        for id in new {
            let named = self.uses_of[&id].iter().map(|used| used.other);
            let run = self.run_by[&id].iter().flat_map(|(of, via)| self.uses_of[of].iter().filter(|used| used.runs(*via)).map(|used| used.other));
            let mut users: Vec<i64> = named.chain(run).collect();
            users.sort_unstable();
            users.dedup();
            self.users.insert(id, users);
        }
        Ok(())
    }

    /// Loads what a use of each symbol can run without naming it: overrides, and the constructor that `X()` has no link to.
    fn load_runs(&mut self, of: impl Iterator<Item = i64>) -> Result<()> {
        let new = new_in(&mut self.runs, of);
        let symbols = self.symbols("s.id IN ({}) AND s.kind IN ('class', 'method')", &new)?;
        let (methods, mut types): (Vec<_>, Vec<_>) = symbols.into_iter().partition(|(s, _)| s.kind == SymbolKind::Method);
        types.retain(|(_, language)| hides_constructor(*language));
        for (constructor, of) in self.constructors(&types)? {
            self.runs.entry(of).or_default().push((constructor, Via::Constructor));
        }
        let methods = self.with_types(methods)?;
        self.builds.extend(methods.iter().filter(|m| m.is_constructor()).map(|m| (m.symbol.id, m.of)));
        for (method, by) in self.overrides(methods, true)? {
            self.runs.entry(method).or_default().push((by, Via::Override));
        }
        Ok(())
    }

    /// The reverse of `load_runs`.
    fn load_run_by(&mut self, of: &[i64]) -> Result<()> {
        let new = new_in(&mut self.run_by, of.iter().copied());
        let methods = self.methods("s.id IN ({})", &new)?;
        self.builds.extend(methods.iter().filter(|m| m.is_constructor()).map(|m| (m.symbol.id, m.of)));
        let constructors: Vec<&Method> = methods.iter().filter(|m| hides_constructor(m.language) && m.is_constructor()).collect();
        let of: Vec<i64> = constructors.iter().map(|m| m.of).collect();
        let below: Vec<i64> = self.family(&of, true)?.into_values().flatten().collect::<FastSet<_>>().into_iter().collect();
        let types = self.symbols("s.id IN ({}) AND s.kind = 'class'", &below)?;
        for (constructor, of) in self.constructors(&types)? {
            if constructors.iter().any(|m| m.symbol.id == constructor) {
                self.run_by.entry(constructor).or_default().push((of, Via::Constructor));
            }
        }
        for (method, of) in self.overrides(methods, false)? {
            self.run_by.entry(method).or_default().push((of, Via::Override));
        }
        Ok(())
    }

    /// Each type with all types below or above it, the nearest first.
    fn family(&mut self, of: &[i64], is_below: bool) -> Result<FastMap<i64, Vec<i64>>> {
        let (sql, known) = match is_below {
            true => ("SELECT dst_symbol_id, src_symbol_id FROM edges WHERE dst_symbol_id IN ({}) AND kind = 4 AND src_symbol_id IS NOT NULL", &mut self.types_below),
            false => ("SELECT src_symbol_id, dst_symbol_id FROM edges WHERE src_symbol_id IN ({}) AND kind = 4 AND dst_symbol_id IS NOT NULL", &mut self.types_above),
        };
        let mut known = std::mem::take(known);
        let mut open = of.to_vec();
        while !open.is_empty() {
            let new = new_in(&mut known, open);
            let rows = self.rows(sql, &new, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            open = rows.iter().map(|(_, to)| *to).collect();
            for (from, to) in rows {
                known.entry(from).or_default().push(to);
            }
        }
        let mut family: FastMap<i64, Vec<i64>> = FastMap::default();
        for &id in of {
            family.entry(id).or_insert_with(|| {
                let (mut all, mut seen, mut at) = (vec![id], FastSet::from_iter([id]), 0);
                while let Some(next) = all.get(at).map(|id| &known[id]) {
                    all.extend(next.iter().copied().filter(|id| seen.insert(*id)));
                    at += 1;
                }
                all
            });
        }
        *(if is_below { &mut self.types_below } else { &mut self.types_above }) = known;
        Ok(family)
    }

    /// The constructors that run when each type is built, each with the type: its own, else those that it has from the
    /// nearest type above.
    fn constructors(&mut self, types: &[(Symbol, Language)]) -> Result<Vec<(i64, i64)>> {
        let ids: Vec<i64> = types.iter().map(|(ty, _)| ty.id).collect();
        let above = self.family(&ids, false)?;
        let all: Vec<i64> = above.values().flatten().copied().collect::<FastSet<_>>().into_iter().collect();
        let mut names = Vec::new();
        for (ty, language) in self.symbols("s.id IN ({})", &all)? {
            names.extend(constructor_names(&ty.name, language).iter().map(|name| format!("{}::{name}", ty.qualified_name)));
        }
        let mut found = self.methods("s.qualified_name COLLATE NOCASE IN ({})", &names)?;
        found.retain(Method::is_constructor);
        found.sort_by(Method::by_place);
        let mut of_type: FastMap<(i64, &str), Vec<i64>> = FastMap::default();
        for m in &found {
            of_type.entry((m.of, &m.symbol.name)).or_default().push(m.symbol.id);
        }
        let mut out = Vec::new();
        for (ty, language) in types {
            for name in constructor_names(&ty.name, *language) {
                // One with the name of its type is for that one only.
                let from = if name == ty.name { &above[&ty.id][..1] } else { &above[&ty.id][..] };
                let nearest = from.iter().find_map(|id| of_type.get(&(*id, name)));
                out.extend(nearest.into_iter().flatten().map(|id| (*id, ty.id)));
            }
        }
        Ok(out)
    }

    /// Each method with its overrides in the types below, or with the methods in the types above that it overrides.
    fn overrides(&mut self, mut methods: Vec<Method>, is_below: bool) -> Result<Vec<(i64, i64)>> {
        methods.retain(|m| !m.is_constructor());
        let (of_go, mut methods): (Vec<_>, Vec<_>) = methods.into_iter().partition(|m| m.language == Language::Go);
        let mut out = self.go_overrides(&of_go, is_below)?;
        let of: Vec<i64> = methods.iter().map(|m| m.of).collect();
        let mut family: FastMap<i64, FastSet<i64>> = FastMap::default();
        for (of, all) in self.family(&of, is_below)? {
            family.insert(of, all.into_iter().skip(1).collect());
        }
        methods.retain(|m| !family[&m.of].is_empty());
        self.load_named(&methods)?;
        let named = std::mem::take(&mut self.named);
        let mut pairs: Vec<(&Method, &Method)> = Vec::new();
        for method in &methods {
            for other in named[&method.symbol.name].iter().filter(|other| family[&method.of].contains(&other.of)) {
                let (by, of) = if is_below { (other, method) } else { (method, other) };
                if by.overrides(of) && (self.with_tests || !by.symbol.is_test) {
                    pairs.push((method, other));
                }
            }
        }
        self.load_places(pairs.iter().flat_map(|(a, b)| [a.symbol.file_id, b.symbol.file_id]))?;
        pairs.retain(|(a, b)| self.is_of_type(a) && self.is_of_type(b));
        out.extend(pairs.iter().map(|(a, b)| (a.symbol.id, b.symbol.id)));
        self.named = named;
        Ok(out)
    }

    /// Loads all methods with the names of these.
    fn load_named(&mut self, like: &[Method]) -> Result<()> {
        let mut names: Vec<String> = like.iter().map(|m| m.symbol.name.clone()).filter(|name| !self.named.contains_key(name)).collect();
        names.sort_unstable();
        names.dedup();
        let mut named = self.methods("s.name COLLATE NOCASE IN ({})", &names)?;
        named.sort_by(Method::by_place);
        self.named.extend(names.into_iter().map(|name| (name, Vec::new())));
        for method in named {
            if let Some(named) = self.named.get_mut(&method.symbol.name) {
                named.push(method);
            }
        }
        Ok(())
    }

    /// `overrides` for Go: each method of an interface with those that a call of it can run, or the reverse. The code never
    /// says which types implement an interface: they have all its methods. A type in another one overrides nothing.
    fn go_overrides(&mut self, methods: &[Method], is_below: bool) -> Result<Vec<(i64, i64)>> {
        self.load_named(methods)?;
        let named = std::mem::take(&mut self.named);
        let mut pairs: Vec<(&Method, &Method)> = Vec::new();
        for method in methods {
            for other in &named[&method.symbol.name] {
                let (of, by) = if is_below { (method, other) } else { (other, method) };
                if of.is_abstract() && !by.is_abstract() && by.fits(of) && (self.with_tests || !by.symbol.is_test) {
                    pairs.push((of, by));
                }
            }
        }
        // The methods of each interface and of those in it.
        let in_interface = self.family(&pairs.iter().map(|(of, _)| of.of).collect::<Vec<_>>(), false)?;
        let inner: FastSet<i64> = in_interface.values().flatten().copied().collect();
        let files = self.rows("SELECT DISTINCT file_id FROM symbols WHERE id IN ({})", &inner.iter().copied().collect::<Vec<_>>(), |r| r.get::<_, i64>(0))?;
        let mut needed = self.methods("s.file_id IN ({})", &files)?;
        needed.retain(|m| m.is_abstract() && inner.contains(&m.of));
        // The types, those with one of them in it, and all types in these.
        let around = self.family(&pairs.iter().map(|(_, by)| by.of).collect::<Vec<_>>(), true)?;
        let in_type = self.family(&around.values().flatten().copied().collect::<Vec<_>>(), false)?;
        let found: Vec<(i64, i64, i64, i64)> = pairs.iter().map(|(of, by)| (of.symbol.id, of.of, by.symbol.id, by.of)).collect();
        self.named = named;
        self.load_named(&needed)?;
        let mut has: FastMap<(i64, &str), Vec<&Method>> = FastMap::default();
        for name in needed.iter().map(|m| &m.symbol.name).collect::<FastSet<_>>() {
            for method in &self.named[name] {
                has.entry((method.of, name)).or_default().push(method);
            }
        }
        let has_all = |ty: i64, interface: i64| {
            let has = |needed: &Method| in_type[&ty].iter().filter_map(|ty| has.get(&(*ty, needed.symbol.name.as_str()))).flatten().any(|m| m.fits(needed));
            needed.iter().filter(|m| in_interface[&interface].contains(&m.of)).all(has)
        };
        let fits = |&&(_, interface, _, ty): &&(i64, i64, i64, i64)| around[&ty].iter().any(|ty| has_all(*ty, interface));
        Ok(found.iter().filter(fits).map(|&(of, _, by, _)| if is_below { (of, by) } else { (by, of) }).collect())
    }

    /// Whether the method is one of its type, and not of an object that a function of the type makes:
    /// `fun stream() = object : Stream() { override fun close() {} }`
    fn is_of_type(&self, m: &Method) -> bool {
        let symbols = &self.places[&m.symbol.file_id].symbols;
        let (first, last) = (m.symbol.start_line, m.symbol.end_line);
        let ty = symbols.iter().find(|s| s.0 == m.of);
        let is_between = |&(_, kind, from, to): &(i64, SymbolKind, usize, usize)| {
            matches!(kind, SymbolKind::Function | SymbolKind::Method)
                && (from, to) != (first, last)
                && from <= first
                && last <= to
                && ty.is_none_or(|ty| ty.2 < from || to < ty.3)
        };
        !symbols.iter().any(is_between)
    }

    /// What the symbols use, or what uses them, on a way from one of `starts`.
    fn next_step(&mut self, ids: &[i64], forward: bool, starts: &[i64]) -> Result<Vec<i64>> {
        if forward {
            self.load_links(ids)?;
            let links = ids.iter().flat_map(|id| self.links[id].iter().map(move |link| (*id, link.to)));
            return Ok(links.filter(|(from, to)| self.is_step(*from, *to, starts)).map(|(_, to)| to).collect());
        }
        self.load_users(ids)?;
        let users = ids.iter().flat_map(|id| self.users[id].iter().map(move |from| (*from, *id)));
        Ok(users.filter(|(from, to)| self.is_step(*from, *to, starts)).map(|(from, _)| from).collect())
    }

    /// Whether a way goes from a symbol to another one that it uses. Not from a class to its constructor, if the class is not
    /// the start: a class with `static final Range ALL = new Range()` is not built by who names it.
    fn is_step(&self, from: i64, to: i64, starts: &[i64]) -> bool {
        self.builds.get(&to) != Some(&from) || starts.contains(&from)
    }

    /// The steps of the shortest ways, and how many are left from each symbol on them. None: there are more than `most`.
    fn distance(&mut self, from: &[i64], to: &[i64], most: usize) -> Result<Option<(usize, Steps)>> {
        /// The symbols within `at` steps of one end, and those that the last step added.
        struct Side {
            steps: Steps,
            last: Vec<i64>,
            at: usize,
        }
        let side = |ids: &[i64]| Side { steps: ids.iter().map(|id| (*id, 0)).collect(), last: ids.to_vec(), at: 0 };
        let (mut front, mut back) = (side(from), side(to));
        let mut is_found = from.iter().any(|id| back.steps.contains_key(id));
        while !is_found {
            // The side with fewer symbols goes on.
            let forward = front.last.len() <= back.last.len();
            let (this, other) = if forward { (&mut front, &back) } else { (&mut back, &front) };
            if this.last.is_empty() || this.at + other.at == most {
                return Ok(None);
            }
            this.at += 1;
            let mut next = self.next_step(&this.last, forward, from)?;
            next.retain(|id| match this.steps.entry(*id) {
                Entry::Vacant(entry) => {
                    entry.insert(this.at);
                    true
                }
                Entry::Occupied(_) => false,
            });
            is_found = next.iter().any(|id| other.steps.contains_key(id));
            this.last = next;
        }
        // Back to the start, only by symbols on the way.
        let steps = front.at + back.at;
        let mut last = back.last;
        last.retain(|id| front.steps.get(id) == Some(&front.at));
        let mut left = back.steps;
        for at in back.at + 1..=steps {
            last = self.next_step(&last, false, from)?;
            last.retain(|id| front.steps.get(id) == Some(&(steps - at)) && left.insert(*id, at).is_none());
        }
        Ok(Some((steps, left)))
    }

    /// Up to three of the shortest ways. Of two equally long ones, that with less doubt comes first, then the one that stays
    /// in the directory (`guava/` or `android/guava/`).
    fn ways(&mut self, from: i64, to: i64, steps: usize, left: &Steps) -> Result<Vec<Way>> {
        let mut layers = vec![vec![from]];
        let mut seen: FastSet<i64> = FastSet::default();
        for at in (0..steps).rev() {
            let mut next = self.next_step(&layers[layers.len() - 1], true, &[from])?;
            next.retain(|id| left.get(id) == Some(&at) && seen.insert(*id));
            layers.push(next);
        }
        let links = layers.iter().flatten().filter_map(|id| self.links.get(id)).flatten();
        let over = links.filter(|link| seen.contains(&link.to)).filter_map(|link| link.over).map(|(id, _)| id);
        let mut ids: Vec<i64> = seen.iter().copied().chain([from]).chain(over).collect();
        ids.sort_unstable();
        ids.dedup();
        let symbols: FastMap<i64, Symbol> = self.symbols("s.id IN ({})", &ids)?.into_iter().map(|(s, _)| (s.id, s)).collect();
        let path_of = |id: i64| symbols.get(&id).map_or("", |s| s.file_path.as_str());
        let place_of = |id: i64| symbols.get(&id).map(|s| (&s.file_path, s.start_line, &s.qualified_name));

        // From the end on: the links of each symbol that are on a way, the best first, and the doubt of its best way.
        let mut doubt: FastMap<i64, usize> = [(to, 0)].into_iter().collect();
        let mut after: FastMap<i64, Vec<Link>> = FastMap::default();
        for (at, layer) in layers.iter().rev().enumerate().skip(1) {
            for &id in layer {
                let on_way = |link: &&Link| left.get(&link.to) == Some(&(at - 1)) && doubt.contains_key(&link.to) && self.is_step(id, link.to, &[from]);
                let mut links: Vec<Link> = self.links[&id].iter().filter(on_way).copied().collect();
                links.sort_by_cached_key(|link| {
                    let near = |other: i64| std::cmp::Reverse(shared_dir_prefix_depth(path_of(link.to), path_of(other)));
                    let over = link.over.map(|(id, _)| place_of(id));
                    (link.doubt + doubt[&link.to], over.is_some(), near(id), near(to), place_of(link.to), link.line, over)
                });
                let mut seen = FastSet::default();
                links.retain(|link| seen.insert(link.to));
                if let Some(link) = links.first() {
                    doubt.insert(id, link.doubt + doubt[&link.to]);
                }
                after.insert(id, links);
            }
        }

        let mut found = Vec::new();
        let mut open: Vec<Way> = vec![vec![(from, Via::Use(None))]];
        while let Some(way) = open.pop().filter(|_| found.len() < 3) {
            let (id, _) = way[way.len() - 1];
            if id == to {
                found.push(way);
                continue;
            }
            for link in after.get(&id).into_iter().flatten().rev() {
                let mut way = way.clone();
                let step = Via::Use(link.line);
                match link.over {
                    Some((named, via)) => way.extend([(named, step), (link.to, via)]),
                    None => way.push((link.to, step)),
                }
                open.push(way);
            }
        }
        Ok(found)
    }

    /// The ways between the first two of the symbols that are the fewest steps apart.
    fn between(&mut self, from: &[i64], to: &[i64], mut most: usize) -> Result<Vec<Way>> {
        // A symbol that is on both sides is no answer.
        let each_alone = from.iter().any(|id| to.contains(id));
        let starts: Vec<&[i64]> = if each_alone { from.chunks(1).collect() } else { vec![from] };
        let mut nearest = None;
        for from in starts {
            let to: Vec<i64> = to.iter().copied().filter(|id| !from.contains(id)).collect();
            if let Some((steps, left)) = self.distance(from, &to, most)? {
                let start = from.iter().copied().find(|id| left.get(id) == Some(&steps));
                nearest = start.map(|start| (start, to, steps));
                most = steps - 1;
            }
        }
        let Some((start, to, steps)) = nearest else { return Ok(Vec::new()) };
        for end in to {
            if let Some((_, left)) = self.distance(&[start], &[end], steps)? {
                return self.ways(start, end, steps, &left);
            }
        }
        Ok(Vec::new())
    }

    /// The parts of a type: more than one only for a C# `partial` class.
    fn parts(&self, ty: &Symbol) -> Result<Vec<i64>> {
        Ok([ty.id].into_iter().chain(self.store.other_class_parts(ty)?).collect())
    }

    /// The methods that a type declares, in order.
    fn methods_of(&self, ty: &Symbol) -> Result<Vec<i64>> {
        let parts = self.parts(ty)?;
        let names = [format!("{}::", ty.qualified_name), format!("{}:;", ty.qualified_name)];
        let mut methods = self.methods("s.qualified_name >= ? COLLATE NOCASE AND s.qualified_name < ? COLLATE NOCASE", &names)?;
        methods.retain(|m| parts.contains(&m.of));
        methods.sort_by(|a, b| b.is_constructor().cmp(&a.is_constructor()).then_with(|| a.by_place(b)));
        Ok(methods.iter().map(|m| m.symbol.id).collect())
    }

    /// What the symbols stand for, each with the symbol: a type for the constructors that build it. If `all`, a type for its
    /// other methods too, and a method for its overrides.
    fn members(&mut self, of: &[Symbol], all: bool) -> Result<Vec<(i64, i64, Via)>> {
        let mut members = Vec::new();
        for symbol in of {
            if is_owner_type_kind(symbol.kind) {
                let types = self.symbols("s.id IN ({}) AND s.kind IN ('class', 'struct', 'enum')", &self.parts(symbol)?)?;
                let constructors: Vec<i64> = self.constructors(&types)?.into_iter().map(|(id, _)| id).collect();
                members.extend(constructors.iter().map(|id| (*id, symbol.id, Via::Constructor)));
                if all {
                    let others = self.methods_of(symbol)?.into_iter().filter(|id| !constructors.contains(id));
                    members.extend(others.map(|id| (id, symbol.id, Via::Member)));
                }
            } else if all {
                let method = self.methods("s.id IN ({})", &[symbol.id])?;
                let overrides = self.overrides(method, true)?;
                members.extend(overrides.into_iter().map(|(_, by)| (by, symbol.id, Via::Override)));
            }
        }
        Ok(members)
    }
}

impl GraphStore {
    /// Up to three of the shortest ways from one symbol to another with at most `most` steps, and the two symbols. Of several
    /// symbols that a query can mean, the best of each side count first.
    pub fn shortest_paths(&self, from_query: &str, to_query: &str, most: usize) -> Result<(Symbol, Symbol, Vec<Vec<PathNode>>)> {
        let meant = |query: &str, side: &str| -> Result<Vec<Symbol>> {
            let meant = narrow_path_candidates(self.find_target_symbols_sql(query, 32, true)?, query);
            anyhow::ensure!(!meant.is_empty(), "No {side} symbol matched '{query}'");
            Ok(meant)
        };
        let (from, to) = (meant(from_query, "source")?, meant(to_query, "destination")?);
        if from[0].id == to[0].id && from_query.trim().eq_ignore_ascii_case(to_query.trim()) {
            let node = PathNode { symbol: from[0].clone(), via: Via::Use(None) };
            return Ok((from[0].clone(), to[0].clone(), vec![vec![node]]));
        }
        let most = most.clamp(1, 10);
        let ids = |symbols: &[Symbol]| -> Vec<i64> { symbols.iter().map(|s| s.id).collect() };
        let (starts, ends) = (ids(&from), ids(&to));
        let both: Vec<i64> = starts.iter().chain(&ends).copied().collect();
        let mut search = Search::new(self, false)?;
        search.with_tests = search.symbols("s.id IN ({})", &both)?.iter().any(|(s, _)| s.is_test);

        // The best ones first. The constructor of a type is its code too.
        let with = |ids: &[i64], members: &[(i64, i64, Via)], others: &[i64]| -> Vec<i64> {
            let members = members.iter().filter(|m| ids.contains(&m.1) && !others.contains(&m.0));
            ids.iter().copied().chain(members.map(|m| m.0)).collect()
        };
        let (mut of_from, mut of_to) = (search.members(&from, false)?, Vec::new());
        let mut ways = search.between(&with(&starts[..1], &of_from, &ends), &ends[..1], most)?;
        if ways.is_empty() && both.len() > 2 {
            ways = search.between(&with(&starts, &of_from, &ends), &ends, most)?;
        }
        if ways.is_empty() {
            of_from = search.members(&from, true)?;
            for ty in to.iter().filter(|s| is_owner_type_kind(s.kind)) {
                of_to.extend(search.methods_of(ty)?.into_iter().map(|id| (id, ty.id, Via::Type)));
            }
            if let Some(member) = of_to.iter().find(|m| m.0 == starts[0]) {
                ways = vec![vec![(member.0, Via::Use(None)), (member.1, member.2)]];
            } else if let Some(member) = of_from.iter().find(|m| m.0 == ends[0]) {
                ways = vec![vec![(member.1, Via::Use(None)), (member.0, member.2)]];
            } else if !of_from.is_empty() || !of_to.is_empty() {
                ways = search.between(&with(&starts, &of_from, &ends), &with(&ends, &of_to, &starts), most)?;
            }
        }
        for way in &mut ways {
            if let Some((_, of, via)) = of_from.iter().find(|m| m.0 == way[0].0 && !starts.contains(&m.0)) {
                way[0].1 = *via;
                way.insert(0, (*of, Via::Use(None)));
            }
            let (last, _) = way[way.len() - 1];
            way.extend(of_to.iter().find(|m| m.0 == last && !ends.contains(&last)).map(|m| (m.1, m.2)));
        }

        let mut on_ways: Vec<i64> = ways.iter().flatten().map(|(id, _)| *id).collect();
        on_ways.sort_unstable();
        on_ways.dedup();
        let symbols: FastMap<i64, Symbol> = search.symbols("s.id IN ({})", &on_ways)?.into_iter().map(|(s, _)| (s.id, s)).collect();
        let node = |&(id, via): &(i64, Via)| symbols.get(&id).map(|symbol| PathNode { symbol: symbol.clone(), via });
        let ways: Vec<Vec<PathNode>> = ways.iter().map(|way| way.iter().filter_map(node).collect()).collect();
        let end_of = |meant: Vec<Symbol>, node: Option<&PathNode>| {
            let id = node.map(|node| node.symbol.id);
            let at = meant.iter().position(|s| Some(s.id) == id).unwrap_or(0);
            meant.into_iter().nth(at)
        };
        let (first, last) = (ways.first().and_then(|way| way.first()), ways.first().and_then(|way| way.last()));
        let (Some(from), Some(to)) = (end_of(from, first), end_of(to, last)) else { anyhow::bail!("No symbol matched") };
        Ok((from, to, ways))
    }
}
