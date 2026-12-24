//! Kotlin: what a name without a receiver means.

use super::*;

impl<'a> Call<'_, 'a> {
    /// The functions and classes that the name of the call means, by the first of: declared in a class
    /// around the call, imported by name, in the package of the file, imported with `.*`. None when
    /// nothing there fits the arguments, or when the file has the name from a library.
    pub(super) fn kotlin_in_scope(&self) -> Vec<&'a ResolverSymbol> {
        let &Call { file, ref callee_name, arg_count, owner_caller, .. } = self;
        let &File { repo, src_file, file_id, .. } = file;
        let &Repo { file_by_id, syms_by_name, syms_by_file_name, library_types, .. } = repo;
        let name = callee_name.as_str();
        let can_be = |s: &ResolverSymbol| match s.kind {
            // `Listener { .. }` makes one of a `fun interface Listener`.
            SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface => true,
            SymbolKind::Function => !s.is_kt_ext() && arg_count.is_none_or(|k| s.matches_arity(k)),
            _ => false,
        };
        let mut hits: Vec<&ResolverSymbol> = Vec::new();
        let in_file = syms_by_file_name.get(&(*file_id, name));
        let mut scope = owner_caller;
        while hits.is_empty() && !scope.is_empty() {
            let owner = |s: &ResolverSymbol| s.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| owner == scope);
            hits.extend(in_file.into_iter().flatten().copied().filter(|s| owner(s) && can_be(s)));
            scope = scope.rsplit_once_cc().map_or("", |(around, _)| around);
        }
        if hits.is_empty() && !library_types.library_names.contains(&(*file_id, name)) {
            let mut best = u8::MAX;
            for s in syms_by_name.get(name).into_iter().flatten().copied() {
                if !can_be(s) || self.closed_here(s) {
                    continue;
                }
                let Some(level) = repo.kotlin_scope(*file_id, s).filter(|level| *level <= best) else {
                    continue;
                };
                if !file_by_id.get(&s.file_id).is_some_and(|f| kotlin_platforms_compatible(&src_file.path, s, &f.path)) {
                    continue;
                }
                if level < best {
                    best = level;
                    hits.clear();
                }
                hits.push(s);
            }
        }
        if hits.iter().any(|s| s.kind != SymbolKind::Interface) {
            hits.retain(|s| s.kind != SymbolKind::Interface);
        }
        if !self.src_is_test && hits.iter().any(|s| !s.is_test) {
            hits.retain(|s| !s.is_test);
        }
        // Modules that do not know each other can use the same names in the same package.
        let module = kotlin_module(&src_file.path);
        let is_near = |s: &ResolverSymbol| kotlin_module(repo.path_of(s)) == module;
        let near: Vec<&ResolverSymbol> = hits.iter().copied().filter(|s| is_near(s)).collect();
        if !near.is_empty() {
            let same = |a: &ResolverSymbol, b: &ResolverSymbol| a.kind == b.kind && a.arity_max == b.arity_max;
            hits.retain(|s| is_near(s) || !near.iter().any(|n| same(n, s)));
        }
        hits
    }

    /// The links for a plain call of such a name, or why there is none.
    pub(super) fn kotlin_scope_links(&self, found: &mut Found<'a>) -> Option<CallResult> {
        let mut hits = self.kotlin_in_scope();
        hits.retain(|s| Some(s.id) != self.src_sym_id);
        if !few(&hits) {
            return Some(CallResult::Capped);
        }
        let (weight, rule) = if at_most(1, &hits) { (0.9, "kotlin_visible_fn") } else { (0.6, "overload_ambiguous") };
        found.resolved.extend(hits.into_iter().map(|s| (s, weight, rule)));
        None
    }
}

impl Repo<'_> {
    /// How near a Kotlin declaration is to the names of file `from`: 0 when the file imports it, 1 in
    /// the package of the file, 2 when it is imported with `.*`. `None`: the file cannot mean it.
    pub(super) fn kotlin_scope(&self, from: i64, s: &ResolverSymbol) -> Option<u8> {
        match s.qualified_name().rsplit_once_cc() {
            None => self.kotlin_name_scope(from, s.file_id, s.name()),
            Some((owner, _)) => {
                let package = self.kotlin_package.get(&s.file_id)?;
                let names = self.kotlin_named_imports.get(&(from, *package))?;
                let level = |n: &str| match n.rsplit_once_cc()? {
                    (class, _) if class != owner => None,
                    (_, "*") => Some(2),
                    (_, name) => (name == s.name()).then_some(0),
                };
                names.iter().filter_map(|n| level(n)).min()
            }
        }
    }

    /// The same for a name that file `id` declares outside of all types.
    pub(super) fn kotlin_name_scope(&self, from: i64, id: i64, name: &str) -> Option<u8> {
        let &Repo { kotlin_package, kotlin_star_pkgs, kotlin_named_imports, .. } = self;
        let package = kotlin_package.get(&id);
        let named = package.and_then(|p| kotlin_named_imports.get(&(from, *p)));
        if named.is_some_and(|names| names.iter().any(|n| &**n == name)) {
            Some(0)
        } else if id == from || package.is_some() && kotlin_package.get(&from) == package {
            Some(1)
        } else {
            kotlin_star_pkgs.get(&from)?.contains(package?).then_some(2)
        }
    }
}
