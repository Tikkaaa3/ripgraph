//! Python: the classes and functions that are defined in a function. Only code in that function can
//! name them.

use super::*;

#[derive(Default)]
pub(super) struct PyLocals<'a> {
    ids: HashSet<i64>,
    /// With the function around each, by file and name.
    by_name: HashMap<(i64, &'a str), Vec<(&'a str, &'a ResolverSymbol)>>,
    /// The classes that share a name in one function: `class Admin(..)` before each step of a test.
    twins: HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>>,
}

impl<'a> PyLocals<'a> {
    pub(super) fn new(symbols: &'a [ResolverSymbol], files: &[FileRecord]) -> Self {
        let python: HashSet<i64> = files.iter().filter(|f| f.language == Language::Python).map(|f| f.id).collect();
        let is_inner = |s: &&ResolverSymbol| {
            matches!(s.kind, SymbolKind::Class | SymbolKind::Function)
                && python.contains(&s.file_id)
                && s.qualified_name().rsplit_once_cc().is_some()
        };
        let inner: Vec<&ResolverSymbol> = if python.is_empty() { Vec::new() } else { symbols.iter().filter(is_inner).collect() };
        let mut around: HashSet<(i64, &str)> = HashSet::default();
        for s in &inner {
            let mut name: &'a str = s.qualified_name();
            while let Some((outer, _)) = name.rsplit_once_cc().filter(|(outer, _)| around.insert((s.file_id, *outer))) {
                name = outer;
            }
        }
        let mut functions: HashSet<(i64, &str)> = HashSet::default();
        for s in symbols.iter().filter(|s| !inner.is_empty() && matches!(s.kind, SymbolKind::Function | SymbolKind::Method)) {
            if around.contains(&(s.file_id, s.qualified_name())) {
                functions.insert((s.file_id, s.qualified_name()));
            }
        }
        let mut out = Self::default();
        for s in inner {
            let mut name: &'a str = s.qualified_name();
            let mut is_direct = true;
            while let Some((outer, _)) = name.rsplit_once_cc() {
                if functions.contains(&(s.file_id, outer)) {
                    out.ids.insert(s.id);
                    if s.kind == SymbolKind::Class {
                        out.twins.entry((s.file_id, s.qualified_name())).or_default().push(s);
                    }
                    // `Meta` of a class in the function is only `Form.Meta` there.
                    if is_direct {
                        out.by_name.entry((s.file_id, s.name())).or_default().push((outer, s));
                    }
                    break;
                }
                (name, is_direct) = (outer, false);
            }
        }
        out.twins.retain(|_, classes| classes.len() > 1);
        out
    }

    pub(super) fn twins(&self) -> &HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>> {
        &self.twins
    }

    pub(super) fn contains(&self, s: &ResolverSymbol) -> bool {
        self.ids.contains(&s.id)
    }

    /// What the name means in the function `scope`: the one of the nearest function around it.
    pub(super) fn seen_from(&self, scope: &str, file: i64, name: &str) -> Vec<&'a ResolverSymbol> {
        let holds = |function: &str| scope.strip_prefix(function).is_some_and(|rest| rest.is_empty() || rest.starts_with("::"));
        let mut seen: Vec<_> = self.by_name.get(&(file, name)).into_iter().flatten().filter(|(function, _)| holds(function)).collect();
        let nearest = seen.iter().map(|(function, _)| function.len()).max();
        seen.retain(|(function, _)| Some(function.len()) == nearest);
        seen.into_iter().map(|(_, s)| *s).collect()
    }

    /// The class that the name means on a line of the function `scope`.
    pub(super) fn class_seen_from(&self, scope: &str, line: usize, file: i64, name: &str) -> Option<&'a ResolverSymbol> {
        let classes: Vec<_> = self.seen_from(scope, file, name).into_iter().filter(|s| s.kind == SymbolKind::Class).collect();
        classes.iter().rfind(|s| s.start_line as usize <= line).or(classes.last()).copied()
    }
}
