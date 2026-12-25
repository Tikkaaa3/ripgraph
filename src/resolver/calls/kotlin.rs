//! Kotlin: what a name without a receiver means.

use super::*;

impl<'a> Call<'_, 'a> {
    /// The functions and classes that the name of the call means, by the first of: declared in a class
    /// around the call, imported by name, in the package of the file, imported with `.*`. None when
    /// nothing there fits the arguments, or when the file has the name from a library.
    pub(super) fn kotlin_in_scope(&self) -> Vec<&'a ResolverSymbol> {
        if self.file.repo.syms_by_name.get(self.callee_name.as_str()).is_none() {
            return Vec::new();
        }
        let made = |s: &ResolverSymbol| {
            let (in_header, others) = self.kotlin_constructors(s);
            in_header || !others.is_empty()
        };
        let mut hits = self.kotlin_fitting(made);
        let is_actual = |s: &ResolverSymbol| s.kind == SymbolKind::Class && s.is_kt_actual();
        // `Listener(1)` can also be the `operator fun invoke` of its companion. An `expect class` does
        // not say which constructors the `actual` one has.
        if hits.is_empty() || hits.iter().any(|s| is_actual(s)) {
            let mut all = self.kotlin_fitting(|_| true);
            let ids: HashSet<i64> = hits.iter().map(|h| h.id).collect();
            all.retain(|s| ids.is_empty() || ids.contains(&s.id) || s.is_kt_expect() && hits.iter().any(|h| is_actual(h) && h.same_params(s)));
            hits = all;
        }
        hits
    }

    /// The constructors of a class that take the arguments: whether the one in its header does, and
    /// those with a `constructor(..)` of their own.
    pub(super) fn kotlin_constructors(&self, class: &ResolverSymbol) -> (bool, Vec<&'a ResolverSymbol>) {
        let repo = self.file.repo;
        let &Repo { methods_by_class_id, .. } = repo;
        let is_kotlin = repo.file_by_id.get(&class.file_id).is_some_and(|f| f.language == Language::Kotlin);
        let is_hidden = class.flags & crate::store::SYM_FLAG_KT_PRIVATE_CONSTRUCTOR != 0 && class.file_id != *self.file.file_id;
        let others = methods_by_class_id.get(&(class.id, class.name())).into_iter().flatten().copied();
        if !is_kotlin && others.clone().next().is_some() {
            return (false, others.filter(|s| self.arg_count.is_none_or(|k| s.takes(k))).collect());
        }
        let others = others.filter(|s| self.takes(s) && !self.closed_here(s) && Some(s.id) != self.src_sym_id).collect();
        (!is_hidden && self.arg_count.is_none_or(|k| class.takes(k)), others)
    }

    /// The links to those of the constructors that are symbols: certain when no other one fits.
    pub(super) fn kotlin_constructor_links(&self, class: &ResolverSymbol, rule: &'static str) -> Vec<(&'a ResolverSymbol, f64, &'static str)> {
        let (in_header, others) = self.kotlin_constructors(class);
        let is_sure = !in_header && at_most(1, &others);
        let (weight, rule) = if is_sure { (0.92, rule) } else { (0.6, "one_of_constructors") };
        others.into_iter().map(|s| (s, weight, rule)).collect()
    }

    fn kotlin_fitting(&self, class_fits: impl Fn(&ResolverSymbol) -> bool) -> Vec<&'a ResolverSymbol> {
        let &Call { file, ref callee_name, arg_count, owner_caller, .. } = self;
        let &File { repo, file_id, .. } = file;
        let &Repo { syms_by_file_name, .. } = repo;
        let name = callee_name.as_str();
        let can_be = |s: &ResolverSymbol| match s.kind {
            // `Listener { .. }` makes one of a `fun interface Listener`.
            SymbolKind::Interface => true,
            SymbolKind::Class | SymbolKind::Struct => class_fits(s),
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
        if hits.is_empty() {
            hits = self.kotlin_nearest(name, &can_be);
        }
        if hits.iter().any(|s| s.kind != SymbolKind::Interface) {
            hits.retain(|s| s.kind != SymbolKind::Interface);
        }
        self.kotlin_own_module(&mut hits);
        hits
    }

    /// The class that a type name means in the file: imported by name, of its package, or imported with
    /// `.*`. A class with a version for the platform of the file is that version.
    pub(super) fn kotlin_class_named(&self, name: &str) -> Option<&'a ResolverSymbol> {
        let mut hits = self.kotlin_nearest(name, |s| self.file.repo.is_class_like(s));
        self.kotlin_own_module(&mut hits);
        if hits.iter().any(|s| s.is_kt_actual()) {
            hits.retain(|s| !s.is_kt_expect());
        }
        match hits[..] {
            [class] => Some(class),
            _ => None,
        }
    }

    /// The extension functions of the nearest base of a class: `fun Source.skip()` for a `Buffer : Source`.
    pub(super) fn kotlin_extensions_of_bases(&self, class: &ResolverSymbol) -> Vec<&'a ResolverSymbol> {
        let &File { repo, .. } = self.file;
        let &Repo { resolved_bases_by_sym_id, .. } = repo;
        let mut seen = vec![class.id];
        let mut level = vec![class.id];
        while !level.is_empty() {
            let mut above: Vec<i64> = Vec::new();
            for base in level.iter().filter_map(|id| resolved_bases_by_sym_id.get(id)).flatten() {
                if !seen.contains(base) {
                    seen.push(*base);
                    above.push(*base);
                }
            }
            let hits = self.kotlin_extensions_of(&above);
            if !hits.is_empty() {
                return if few(&hits) { hits } else { Vec::new() };
            }
            level = above;
        }
        Vec::new()
    }

    /// The extension functions of these classes that the file sees and that take the arguments.
    fn kotlin_extensions_of(&self, classes: &[i64]) -> Vec<&'a ResolverSymbol> {
        let &Repo { sym_by_id, syms_by_type_method, .. } = self.file.repo;
        let mut hits: Vec<&ResolverSymbol> = Vec::new();
        for class in classes.iter().filter_map(|id| sym_by_id.get(id)) {
            let named = syms_by_type_method.get(&(class.name(), self.callee_name.as_str())).into_iter().flatten().copied();
            for s in named.filter(|s| s.is_kt_ext() && self.takes(s) && self.file.extension_visible(s)) {
                if !hits.iter().any(|h| h.id == s.id) {
                    hits.push(s);
                }
            }
        }
        hits
    }

    /// A member wins over an extension that takes the same arguments. One with as many parameters is
    /// there for another type (`fun url(block: Url.() -> Unit)` and `fun Request.url(text: String)`), so
    /// the call may be one of it.
    pub(super) fn kotlin_extensions_next_to(&self, found: &mut Found<'a>) {
        let &Repo { sym_by_id, sym_by_file_qname, .. } = self.file.repo;
        let Some((member, ..)) = found.resolved.first() else { return };
        if self.arg_count == Some(0) || found.resolved.iter().any(|(s, ..)| s.is_kt_ext() || s.kind != SymbolKind::Method) {
            return;
        }
        let owner = member.qualified_name().rsplit_once_cc().map_or("", |(owner, _)| owner);
        let class = found.dispatch_class_id.and_then(|id| sym_by_id.get(&id)).or_else(|| sym_by_file_qname.get(&(member.file_id, owner)));
        let Some(class) = class.copied() else { return };
        let mut extensions = self.kotlin_extensions_of(&[class.id]);
        if extensions.is_empty() {
            extensions = self.kotlin_extensions_of_bases(class);
        }
        if few(&extensions) {
            found.resolved.extend(extensions.into_iter().map(|s| (s, 0.4, "overload_ambiguous")));
        }
    }

    /// The declarations of a name outside of the classes around the call that are nearest to the file.
    fn kotlin_nearest(&self, name: &str, can_be: impl Fn(&ResolverSymbol) -> bool) -> Vec<&'a ResolverSymbol> {
        let &File { repo, src_file, file_id, .. } = self.file;
        let &Repo { syms_by_name, library_types, .. } = repo;
        if library_types.library_names.contains(&(*file_id, name)) {
            return Vec::new();
        }
        repo.kotlin.nearest(src_file, name, can_be, syms_by_name)
    }

    /// The type at the end of the path to a Kotlin value, when each step to it is known.
    pub(super) fn kotlin_path_type(&self, path: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        let &File { repo, ref recv_types, .. } = self.file;
        let &Repo { fn_return_type_by_owner, fn_return_owner_conflicts, field_type_by_owner, field_owner_conflicts, .. } = repo;
        let sure = |found: Option<(&str, TySource)>| found.filter(|(_, src)| *src == TySource::Hierarchy).map(|(ty, _)| ty.to_string());
        // `T` of `fun <T> read(): T` is what the call gives for it: `read<Page>()`.
        let filled = |ty: String, given: Option<&str>| if self.is_type_variable(&ty) { given.map(str::to_string) } else { Some(ty) };
        let mut steps = path.split('.');
        let first = steps.next()?;
        let mut ty = match call_step(first) {
            Some((name, given)) => filled(sure(recv_types.ret(owner, name)).or_else(|| self.kotlin_top_level_type(name))?, given)?,
            None if first.ends_with(')') => self.kotlin_lambda_type(None, owner, first)?.to_string(),
            None if first == "this" => owner?.to_string(),
            None if first.starts_with(|c: char| c.is_ascii_uppercase()) => first.to_string(),
            None => match self.lookup_recv_bind(first) {
                Some(bound) => match bound.strip_prefix(crate::parser::VALUE_PATH) {
                    // `val path = path.parent()`
                    Some(other) => (other != path && depth < 4).then(|| self.kotlin_path_type(other, owner, depth + 1))??,
                    None => Some(bound).filter(|bound| !bound.starts_with('@'))?.to_string(),
                },
                None => sure(recv_types.field(owner, first)).or_else(|| self.kotlin_top_level_type(first))?,
            },
        };
        for step in steps {
            let class = ty.split('<').next()?.rsplit(['.', ':']).next()?;
            let next = match call_step(step) {
                None if step.ends_with(')') => match self.kotlin_lambda_type(Some(class), None, step)? {
                    "^" => None,
                    handed => Some(handed.to_string()),
                },
                Some((name, given)) => {
                    let key = (class, name);
                    let own = fn_return_type_by_owner.get(&key).filter(|_| !fn_return_owner_conflicts.contains(&key));
                    let next = match own {
                        Some(ty) => Some(*ty),
                        None => self.file.inherited_return(self.file.only_class_named(class)?, name)?,
                    };
                    match next {
                        Some(next) => Some(filled(next.to_string(), given)?),
                        None => None,
                    }
                }
                None => {
                    let key = (class, step);
                    let own = field_type_by_owner.get(&key).filter(|_| !field_owner_conflicts.contains(&key)).copied();
                    let above = || sure(recv_types.field(Some(class), step));
                    Some(own.or_else(|| {
                        let ty = above()?;
                        repo.known_class_names.get(ty.as_str()).copied()
                    })?.to_string())
                }
            };
            if let Some(next) = next {
                ty = next;
            }
        }
        Some(ty)
    }

    /// What the lambda gets in `send(0)` or `send(it)`, where `send` is called on the type `on`.
    fn kotlin_lambda_type(&self, on: Option<&str>, owner: Option<&str>, step: &str) -> Option<&'a str> {
        let (name, index) = step.strip_suffix(')')?.split_once('(')?;
        let all = self.file.repo.kotlin_lambda_gets.get(name)?;
        let is_below = |class: &str, other: &str| class.rsplit([':', '.']).next() == Some(other) || self.file.recv_types.above(class).contains(&other);
        let fits = |of: &str, file: i64, is_member: bool| match on {
            Some(class) => is_below(class, of),
            None => owner.is_some_and(|owner| is_below(owner, of)) || !is_member && self.file.kotlin_fn_visible(file, name),
        };
        let fitting = all.iter().filter(|(file, of, _, is_member)| fits(of, *file, *is_member));
        let handed = handed_to_lambda(fitting.map(|(_, _, types, _)| *types), index);
        // `fun <T> T.use(block: (T) -> R)`
        let of_any = || handed_to_lambda(all.iter().filter(|(_, of, ..)| *of == "*").map(|(_, _, types, _)| *types), index);
        let ty = handed.or_else(|| on.and_then(|_| of_any())).filter(|ty| on.is_some() || *ty != "^")?;
        Some(self.file.repo.kotlin_aliases.get(ty).copied().unwrap_or(ty))
    }

    /// `kotlin_lambda_type` where nothing tells which function of the name is called.
    pub(super) fn kotlin_lambda_guess(&self, step: &str) -> Option<&'a str> {
        let (name, index) = step.strip_suffix(')')?.split_once('(')?;
        let all = self.file.repo.kotlin_lambda_gets.get(name)?;
        let ty = handed_to_lambda(all.iter().map(|(_, _, types, _)| *types), index).filter(|ty| *ty != "^")?;
        Some(self.file.repo.kotlin_aliases.get(ty).copied().unwrap_or(ty))
    }

    /// `Page` for a path that ends in `read<Page>()`, when no `read` says that it gives something else.
    pub(super) fn kotlin_given_type(&self, path: &str) -> Option<&'a str> {
        let (name, given) = call_step(path.rsplit('.').next()?)?;
        let repo = self.file.repo;
        let given = repo.known_class_names.get(given?).copied();
        let mut known = repo.fn_return_types_by_name.get(name).into_iter().flatten();
        given.filter(|_| known.all(|(_, ty)| self.is_type_variable(ty)))
    }

    fn is_type_variable(&self, ty: &str) -> bool {
        ty.len() <= 2 && ty.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) && !self.file.repo.known_class_names.contains(ty)
    }

    /// What a function or property outside of all classes gives that the file sees, when all of that name
    /// give the same.
    fn kotlin_top_level_type(&self, name: &str) -> Option<String> {
        let all = self.file.repo.free_fn_return_types_by_name.get(name)?;
        let mut seen = all.iter().filter(|(id, _)| self.file.kotlin_fn_visible(*id, name)).map(|(_, ty)| *ty);
        let first = seen.next()?;
        seen.all(|ty| ty == first).then(|| first.to_string())
    }

    /// Leaves out what only tests have, and what a declaration of the caller's own module hides.
    fn kotlin_own_module(&self, hits: &mut Vec<&ResolverSymbol>) {
        let &File { repo, src_file, .. } = self.file;
        if !self.src_is_test && hits.iter().any(|s| !s.is_test) {
            hits.retain(|s| !s.is_test);
        }
        if hits.len() < 2 {
            return;
        }
        // Modules that do not know each other can use the same names in the same package.
        let module = repo.kotlin.modules.get(&src_file.id);
        let is_near = |s: &ResolverSymbol| repo.kotlin.modules.get(&s.file_id) == module;
        let near: Vec<&ResolverSymbol> = hits.iter().copied().filter(|s| is_near(s)).collect();
        if !near.is_empty() {
            hits.retain(|s| is_near(s) || !near.iter().any(|n| n.same_params(s)));
        }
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

/// Kotlin: `io.ktor.util.start()`, where the receiver is a package, or a type with its package. `None` when
/// it is none of these, or a type of the repo, else what ends the search, if it found no link.
pub(super) fn on_kotlin_package<'a>(cx: &Call<'_, 'a>, written: &str, found: &mut Found<'a>) -> Option<Option<CallResult>> {
    let &File { repo, src_file, file_id, .. } = cx.file;
    if src_file.language != Language::Kotlin || !written.starts_with(|c: char| c.is_ascii_lowercase()) || written.contains(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_'))) {
        return None;
    }
    let mut parts = written.split('.');
    let root = parts.next()?;
    let is_field = repo.field_types_by_name.get(root).is_some_and(|all| all.iter().any(|(id, _)| id == file_id));
    if is_field || cx.nearest_recv_local(cx.line, root).is_some() {
        return None;
    }
    let is_type = |part: &str| part.starts_with(|c: char| c.is_ascii_uppercase());
    let callee = cx.callee_name.as_str();
    let ty = written.split('.').find(|part| is_type(part));
    if ty.is_none() {
        if let Some(package) = repo.kotlin.ids.get(written) {
            let is_in = |s: &ResolverSymbol| repo.kotlin.package.get(&s.file_id) == Some(package) && s.qualified_name() == callee;
            let is_seen = |s: &ResolverSymbol| !cx.closed_here(s) && Some(s.id) != cx.src_sym_id && repo.kotlin.reaches(*file_id, s);
            let mut hits: Vec<&ResolverSymbol> = repo.syms_by_name.get(callee).into_iter().flatten().copied().filter(|s| is_in(s) && is_seen(s)).collect();
            hits.retain(|s| match s.kind {
                SymbolKind::Function => !s.is_kt_ext() && cx.arg_count.is_none_or(|k| s.matches_arity(k)),
                _ => repo.is_class_like(s),
            });
            cx.kotlin_own_module(&mut hits);
            if hits.is_empty() || !few(&hits) {
                return None;
            }
            let (weight, rule) = if at_most(1, &hits) { (0.9, "kotlin_visible_fn") } else { (0.6, "overload_ambiguous") };
            found.resolved.extend(hits.into_iter().map(|s| (s, weight, rule)));
            return Some(None);
        }
    }
    // `X::class.java.name` ends in names that look like a package: `java.util.Timer()` has a type too.
    let ty = ty.or(Some(callee).filter(|name| is_type(name)));
    let is_library = match ty {
        Some(_) => matches!(root, "java" | "javax" | "kotlin" | "kotlinx" | "android" | "androidx" | "org" | "com" | "io" | "net") && parts.next().is_some_and(|part| !is_type(part)),
        None => matches!(root, "kotlin" | "kotlinx"),
    };
    let package = written.split('.').take_while(|part| !is_type(part)).collect::<Vec<_>>().join(".");
    let has_package = |s: &ResolverSymbol| {
        repo.kotlin.ids.get(package.as_str()).is_some_and(|id| repo.kotlin.package.get(&s.file_id) == Some(id))
            || repo.path_of(s).replace('/', ".").contains(&format!("{package}."))
    };
    let is_here = |name: &str| repo.syms_by_name.get(name).into_iter().flatten().any(|s| has_package(s));
    (is_library && !is_here(ty.unwrap_or(callee))).then_some(Some(CallResult::Outside))
}

/// Kotlin: the package of each file, and what the files import from the packages of the repo.
#[derive(Clone, Copy)]
pub(in crate::resolver) struct KotlinScope<'a> {
    pub(in crate::resolver) package: &'a HashMap<i64, usize>,
    /// The number of each package.
    pub(in crate::resolver) ids: &'a HashMap<Box<str>, usize>,
    /// The packages imported with `.*`.
    pub(in crate::resolver) star_packages: &'a HashMap<i64, Vec<usize>>,
    /// The names imported one by one, by file and package.
    pub(in crate::resolver) named: &'a HashMap<(i64, usize), Vec<Box<str>>>,
    /// The platforms of the files whose path says them, Java files too (`kotlin_platforms`).
    pub(in crate::resolver) platforms: &'a HashMap<i64, u8>,
    /// The number of the module of each Kotlin and Java file (`kotlin_module`).
    pub(in crate::resolver) modules: &'a HashMap<i64, u32>,
}

impl KotlinScope<'_> {
    /// File `from` can reach the declaration `s`: every platform of the file has it. One is enough for
    /// an `actual` declaration, reached through its `expect` one, and for a member, which may override
    /// one that the caller knows.
    pub(in crate::resolver) fn reaches(&self, from: i64, s: &ResolverSymbol) -> bool {
        let (Some(from), Some(decl)) = (self.platforms.get(&from), self.platforms.get(&s.file_id)) else {
            return true;
        };
        if s.is_kt_actual() || s.kind == SymbolKind::Method && !s.is_kt_ext() {
            from & decl != 0
        } else {
            from & !decl == 0
        }
    }

    /// The declarations of a name that are nearest to the names of the file.
    pub(in crate::resolver) fn nearest<'a>(
        &self,
        from: &FileRecord,
        name: &str,
        can_be: impl Fn(&ResolverSymbol) -> bool,
        syms_by_name: &SymsByName<'a>,
    ) -> Vec<&'a ResolverSymbol> {
        let mut hits: Vec<&ResolverSymbol> = Vec::new();
        let mut best = u8::MAX;
        for s in syms_by_name.get(name).into_iter().flatten().copied() {
            if !can_be(s) || s.file_private && s.file_id != from.id {
                continue;
            }
            let Some(level) = self.level(from.id, s).filter(|level| *level <= best) else {
                continue;
            };
            if !self.reaches(from.id, s) {
                continue;
            }
            if level < best {
                best = level;
                hits.clear();
            }
            hits.push(s);
        }
        hits
    }

    /// How near a Kotlin declaration is to the names of file `from`: 0 when the file imports it, 1 in
    /// the package of the file, 2 when it is imported with `.*`. `None`: the file cannot mean it.
    pub(super) fn level(&self, from: i64, s: &ResolverSymbol) -> Option<u8> {
        match s.qualified_name().rsplit_once_cc() {
            None => self.level_of(from, s.file_id, s.name()),
            Some((owner, _)) => {
                let package = self.package.get(&s.file_id)?;
                let names = self.named.get(&(from, *package))?;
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
    pub(super) fn level_of(&self, from: i64, id: i64, name: &str) -> Option<u8> {
        let package = self.package.get(&id);
        let named = package.and_then(|p| self.named.get(&(from, *p)));
        if named.is_some_and(|names| names.iter().any(|n| &**n == name)) {
            Some(0)
        } else if id == from || package.is_some() && self.package.get(&from) == package {
            Some(1)
        } else {
            self.star_packages.get(&from)?.contains(package?).then_some(2)
        }
    }
}

/// The type at `index` that all these functions hand to their lambda. `it` is the only one.
fn handed_to_lambda<'a>(all: impl Iterator<Item = &'a str>, index: &str) -> Option<&'a str> {
    let mut all = all.map(|types| match index.parse() {
        Ok(index) => types.split(',').nth(index),
        Err(_) => Some(types).filter(|types| !types.contains(',')),
    });
    let first = all.next()?.filter(|ty| *ty != "?")?;
    all.all(|ty| ty == Some(first)).then_some(first)
}

/// The name of a step that is a call, and its only type argument: `read` and `Page` of `read<Page>()`.
pub(super) fn call_step(step: &str) -> Option<(&str, Option<&str>)> {
    let step = step.strip_suffix("()")?;
    Some(step.split_once('<').map_or((step, None), |(name, given)| (name, given.strip_suffix('>'))))
}
