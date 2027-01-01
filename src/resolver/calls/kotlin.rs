//! Kotlin: what a name without a receiver means.

use super::*;
use crate::kotlin_overload::TypeIs;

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
        let &Call { file, ref callee_name, owner_caller, .. } = self;
        let &File { repo, file_id, .. } = file;
        let &Repo { syms_by_file_name, .. } = repo;
        let name = callee_name.as_str();
        let can_be = |s: &ResolverSymbol| match s.kind {
            // `Listener { .. }` makes one of a `fun interface Listener`.
            SymbolKind::Interface => true,
            SymbolKind::Class | SymbolKind::Struct => class_fits(s),
            SymbolKind::Function => !s.is_kt_ext() && self.fits_args(s),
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
        self.kotlin_closest(&mut hits, |s| s);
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

    /// The class that says what a type inherits: of one that each platform has the `expect` one.
    pub(super) fn kotlin_class_with_bases(&self, name: &str) -> Option<&'a ResolverSymbol> {
        self.kotlin_class_named(name).or_else(|| {
            let all = self.kotlin_nearest(name, |s| self.file.repo.is_class_like(s));
            let expected = all.iter().copied().find(|s| s.is_kt_expect())?;
            all.iter().all(|s| s.is_kt_actual() || s.id == expected.id).then_some(expected)
        })
    }

    /// The extension functions of a class, or those of its nearest base: `fun Source.skip()` for a `Buffer : Source`.
    pub(super) fn kotlin_extensions_for(&self, class: &ResolverSymbol) -> Vec<&'a ResolverSymbol> {
        let own = self.kotlin_extensions_of(&[class.id]);
        match few(&own) {
            _ if own.is_empty() => self.kotlin_extensions_of_bases(class),
            true => own,
            false => Vec::new(),
        }
    }

    /// Those of the nearest base of a class.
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
        self.kotlin_closest(&mut hits, |s| s);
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

    /// How many arguments show the type that the parameter has: `Some(None)` when one cannot be given for it, and
    /// `None` when nothing is known.
    pub(super) fn kotlin_fit(&self, dst: &ResolverSymbol) -> Option<Option<(usize, bool)>> {
        let args = self.call_labels?.strip_prefix(crate::kotlin_overload::KOTLIN_ARGS)?;
        let &Repo { kotlin_params, syms_by_name, library_types, .. } = self.file.repo;
        let what = |ty: &str| {
            let named = || syms_by_name.get(ty).into_iter().flatten();
            // `E` of a `class Queue<E>` can be anything.
            if crate::java_overload::is_type_var(ty) || named().any(|s| s.kind == SymbolKind::TypeAlias) {
                TypeIs::Unknown
            } else if named().any(|s| s.kind == SymbolKind::Interface) || library_types.library_names.contains(&(dst.file_id, ty)) {
                TypeIs::Interface
            } else if named().any(|s| self.file.repo.is_class_like(s)) {
                TypeIs::Class
            } else {
                TypeIs::Unknown
            }
        };
        Some(kotlin_params.get(&dst.id)?.fitting(args, what))
    }

    /// Of overloads that all take the arguments, those that have the types which these show: `post(url: String)` and
    /// not `post(url: T)` for `post("/users")`. Of two with the same types Kotlin takes the one that needs no default value.
    pub(super) fn kotlin_closest<S>(&self, hits: &mut Vec<S>, symbol: impl Fn(&S) -> &ResolverSymbol) {
        if hits.len() < 2 || self.call_labels.is_none() {
            return;
        }
        let fits: Vec<Option<Option<(usize, bool)>>> = hits.iter().map(|hit| self.kotlin_fit(symbol(hit))).collect();
        let Some(best) = fits.iter().flatten().flatten().max().copied().filter(|best| best.0 > 0) else { return };
        let owner = |hit: &S| symbol(hit).qualified_name().rsplit_once_cc().map(|(owner, _)| owner.to_string());
        // An old function that is hidden from new code (`@Deprecated`) hands its arguments on to the one that replaces it.
        let calls_itself = hits.iter().zip(&fits).any(|(hit, fit)| Some(symbol(hit).id) == self.src_sym_id && fit.flatten() == Some(best));
        let by_defaults = hits.iter().all(|hit| owner(hit) == owner(&hits[0])) && !calls_itself;
        let mut fits = fits.into_iter();
        hits.retain(|_| {
            fits.next().flatten().is_none_or(|fit| fit.is_some_and(|fit| fit.0 == best.0 && (fit.1 == best.1 || !by_defaults)))
        });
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

    /// The type at the end of the path to a Kotlin value, when each step to it is known. `next` is the member that it
    /// is asked for.
    pub(super) fn kotlin_path_type(&self, path: &str, owner: Option<&str>, depth: usize, next: Option<&str>) -> Option<String> {
        let recv_types = &self.file.recv_types;
        let sure = |found: Option<(&str, TySource)>| found.filter(|(_, src)| *src == TySource::Hierarchy).map(|(ty, _)| ty.to_string());
        let (lambdas, steps) = crate::parser::lambdas_and_path(path);
        let mut steps = steps.split('.').peekable();
        let first = steps.next()?;
        let of_lambda = || self.kotlin_lambda_member(lambdas, first, owner, depth);
        let after = steps.peek().copied().or(next);
        let mut ty = match call_step(first) {
            Some((name, given)) => of_lambda().or_else(|| self.kotlin_filled(sure(recv_types.ret(owner, name)).or_else(|| self.kotlin_top_level_type(name))?, given))?,
            None if first.ends_with(')') => self.kotlin_lambda_type(None, owner, first)?.to_string(),
            None if first == "this" => self.kotlin_this(lambdas, owner, depth)?,
            None if first.starts_with(|c: char| c.is_ascii_uppercase()) => first.to_string(),
            None => of_lambda().or_else(|| self.kotlin_name_type(first, path, owner, depth, after))?,
        };
        while let Some(step) = steps.next() {
            if let Some(next) = self.kotlin_step(short_class(&ty), step, depth, steps.peek().copied().or(next))? {
                ty = next;
            }
        }
        Some(ty)
    }

    /// What `this` is in the lambdas around it: what the nearest one runs on that runs on something, or an object of the
    /// class `owner`.
    fn kotlin_this(&self, lambdas: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        let mut count = 0;
        for (lambda, around) in lambdas_from(lambdas) {
            if let Some(class) = self.kotlin_runs_on(lambda, around, owner, depth + 1) {
                return Some(short_class(&class).to_string());
            }
            // A function of a library, or the parser left out the lambdas further out.
            let all = self.file.repo.kotlin_lambda_fns.get(lambda.rsplit('/').next()?)?;
            count += 1;
            if count == 3 || !all.iter().all(|f| f.runs_on.is_empty()) {
                return None;
            }
        }
        owner.map(str::to_string)
    }

    /// The type of the property `name` of `class` by the path to its value. The names in it are those of its file.
    pub(super) fn kotlin_property_value(&self, class: &str, name: &str, depth: usize, next: Option<&str>) -> Option<String> {
        let values = self.file.repo.kotlin_values.get(&(short_class(class), name))?;
        let [(file, path)] = values.as_slice() else { return None };
        (file == self.file.file_id && depth < 4).then(|| self.kotlin_path_type(path, Some(class), depth + 1, next))?
    }

    /// The class around the call.
    pub(super) fn kotlin_owner(&self) -> Option<&str> {
        self.owner_caller.rsplit_once_cc().map(|(owner, _)| owner).or_else(|| self.kotlin_class_of_value())
    }

    /// The class around the value of a property and around an `init { .. }`, or the type that the property extends.
    fn kotlin_class_of_value(&self) -> Option<&str> {
        self.kotlin_class_around().filter(|_| self.owner_caller == "<module>")
    }

    /// What `this` is besides an object of the class in the name of the function: `fun Page.show()` in a `class Site`.
    pub(super) fn kotlin_class_around(&self) -> Option<&str> {
        self.kt_lambdas?.rsplit(',').next()?.strip_suffix("/this")
    }

    /// Whether `this` is in the lambda what it is around it: `all.forEach { .. }`.
    pub(super) fn kotlin_runs_on_nothing(&self, lambda: &str) -> bool {
        let name = lambda.rsplit('/').next().unwrap_or(lambda);
        matches!(name, "let" | "also" | "use" | "takeIf" | "takeUnless" | "forEach" | "map" | "repeat")
            || self.file.repo.kotlin_lambda_fns.get(name).is_some_and(|all| all.iter().all(|f| f.runs_on.is_empty()))
    }

    /// A lambda is around the call of which nobody knows what it runs on.
    pub(super) fn is_in_unknown_lambda(&self) -> bool {
        self.kt_lambdas.into_iter().flat_map(lambdas_from).any(|(lambda, around)| {
            let is_known = lambda.ends_with("/this") || self.kotlin_runs_on_nothing(lambda);
            !is_known && self.kotlin_runs_on(lambda, around, self.kotlin_owner(), 0).is_none()
        })
    }

    /// Whether the type has a member or an extension `name`.
    fn kotlin_has(&self, ty: &str, name: &str) -> bool {
        let &Repo { syms_by_type_method, field_type_by_owner, .. } = self.file.repo;
        let name = call_step(name).map_or(name, |(name, _)| name);
        let has_it = |class: &str| syms_by_type_method.contains_key(&(class, name)) || field_type_by_owner.contains_key(&(class, name));
        has_it(short_class(ty)) || self.file.recv_types.above(ty).iter().any(|class| has_it(class))
    }

    /// The only one of these types that has a member `name`.
    fn kotlin_one_with<'t>(&self, types: impl Iterator<Item = &'t str>, name: &str) -> Option<&'t str> {
        let mut types = types.filter(|ty| self.kotlin_has(ty, name));
        let first = types.next()?;
        types.all(|ty| ty == first).then_some(first)
    }

    /// The type that a value of the name `last` mostly has, which nothing proves: of all that a member of that name
    /// gives elsewhere the only one with the called member, or the type named like it (`outputStream.sink()`).
    pub(super) fn kotlin_likely_type(&self, last: &str) -> Option<String> {
        let &Repo { fn_return_types_by_name, field_types_by_name, syms_by_type_method, .. } = self.file.repo;
        let callee = self.callee_name.as_str();
        if self.file.ignored_calls.contains(callee) {
            return None;
        }
        // A type of a library may have any member.
        let one_of = |all: Option<&'a Vec<(i64, &'a str)>>| {
            let types = || all.into_iter().flatten().map(|(_, ty)| *ty);
            let is_known = types().all(|ty| self.file.known_class_names.contains(short_class(ty)) || self.kotlin_has(ty, callee));
            self.kotlin_one_with(types().filter(|_| is_known), callee).map(str::to_string)
        };
        if let Some((name, _)) = call_step(last) {
            return one_of(fn_return_types_by_name.get(name));
        }
        if let Some(ty) = one_of(field_types_by_name.get(last)) {
            return Some(ty);
        }
        let mut letters = last.chars();
        let named: String = letters.next()?.to_uppercase().chain(letters).collect();
        let hits = syms_by_type_method.get(&(named.as_str(), callee)).into_iter().flatten();
        let is_there = hits.into_iter().any(|s| self.takes(s) && (!s.is_kt_ext() || self.file.extension_visible(s)));
        is_there.then_some(named)
    }

    /// The type of a local, of a property of the class `owner` or of one outside of all classes.
    fn kotlin_name_type(&self, name: &str, path: &str, owner: Option<&str>, depth: usize, next: Option<&str>) -> Option<String> {
        let sure = |found: Option<(&str, TySource)>| found.filter(|(_, src)| *src == TySource::Hierarchy).map(|(ty, _)| ty.to_string());
        match if path.starts_with('{') { self.lookup_file_bind(name) } else { self.lookup_recv_bind(name) } {
            Some(bound) => match bound.strip_prefix(crate::parser::VALUE_PATH) {
                // `val path = path.parent()`
                Some(other) => (other != path && depth < 4).then(|| self.kotlin_path_type(other, owner, depth + 1, next))?,
                None => Some(bound).filter(|bound| !bound.starts_with('@')).map(str::to_string),
            },
            None => sure(self.file.recv_types.field(owner, name))
                .or_else(|| self.kotlin_property_value(owner?, name, depth, next))
                .or_else(|| self.kotlin_top_level_type(name)),
        }
    }

    /// `T` of `fun <T> read(): T` is what the call gives for it: `read<Page>()`.
    fn kotlin_filled(&self, ty: String, given: Option<&str>) -> Option<String> {
        if self.is_type_variable(&ty) { given.map(str::to_string) } else { Some(ty) }
    }

    /// What a member of the type `class` gives, by its step in the path. `Some(None)`: the type itself.
    fn kotlin_step(&self, class: &str, step: &str, depth: usize, next: Option<&str>) -> Option<Option<String>> {
        let &File { repo, ref recv_types, .. } = self.file;
        let &Repo { fn_return_type_by_owner, fn_return_owner_conflicts, field_type_by_owner, field_owner_conflicts, .. } = repo;
        match call_step(step) {
            None if step.ends_with(')') => match self.kotlin_lambda_type(Some(class), None, step)? {
                "^" => Some(None),
                handed => Some(Some(handed.to_string())),
            },
            Some((name, given)) => {
                let key = (class, name);
                // `Buffer().write(bytes)` gives a `Buffer`, `write(bytes, 0, 4)` a number.
                if let Some(types) = repo.kotlin_overloads.get(&key) {
                    return self.kotlin_one_with(types.iter().copied(), next?).map(|ty| Some(ty.to_string()));
                }
                let own = fn_return_type_by_owner.get(&key).filter(|_| !fn_return_owner_conflicts.contains(&key));
                let inherited = || self.file.inherited_return(self.file.only_class_named(class)?, name);
                let next = match own {
                    Some(ty) => Some(*ty),
                    None => inherited().or_else(|| self.kotlin_extension_return(class, name).map(Some))?,
                };
                match next {
                    Some(next) => Some(Some(self.kotlin_filled(next.to_string(), given)?)),
                    None => Some(None),
                }
            }
            None => {
                let key = (class, step);
                if let Some(own) = field_type_by_owner.get(&key).filter(|_| !field_owner_conflicts.contains(&key)) {
                    return Some(Some(own.to_string()));
                }
                // `class Pipe` is also a class in a test, with a `source` of another type.
                if let Some(ty) = self.kotlin_type_in_file(class, repo.field_types_by_name.get(step)) {
                    return Some(Some(ty.to_string()));
                }
                let Some((above, _)) = recv_types.field(Some(class), step).filter(|(_, src)| *src == TySource::Hierarchy) else {
                    return self.kotlin_property_value(class, step, depth, next).map(Some);
                };
                Some(Some(self.file.known_class_names.get(above)?.to_string()))
            }
        }
    }

    /// `Inflater` for `source.inflate()` on a class below `Source`, by `fun Source.inflate(): Inflater`. None when the
    /// name is a member of one of its types.
    fn kotlin_extension_return(&self, class: &str, name: &str) -> Option<&'a str> {
        let &Repo { fn_return_type_by_owner, fn_return_owner_conflicts, syms_by_type_method, .. } = self.file.repo;
        let mut nearest = None;
        for above in self.kotlin_above(class, short_class(class)) {
            let mut named = syms_by_type_method.get(&(above, name)).into_iter().flatten().peekable();
            if named.peek().is_some() && nearest.is_none() {
                nearest = Some(above);
            }
            if named.any(|s| !s.is_kt_ext()) {
                return None;
            }
        }
        let key = (nearest?, name);
        fn_return_type_by_owner.get(&key).filter(|_| !fn_return_owner_conflicts.contains(&key)).copied()
    }

    /// The only type that the file of the class gives a member, by all types that the member has. Several classes have the
    /// name, and here it means one of them.
    fn kotlin_type_in_file(&self, class: &str, types: Option<&'a Vec<(i64, &'a str)>>) -> Option<&'a str> {
        let mut classes = self.kotlin_nearest(class, |s| self.file.repo.is_class_like(s));
        if classes.len() > 1 {
            classes.retain(|class| !class.qualified_name().contains("::"));
        }
        let [class] = classes[..] else { return None };
        let mut types = types?.iter().filter(|(file, _)| *file == class.file_id).map(|(_, ty)| *ty);
        let first = types.next()?;
        types.all(|ty| ty == first).then_some(first)
    }

    /// What `call` or `call()` gives in the lambdas around it, when what one of them runs on has it and that is a type
    /// of the repo: `config: Settings` of a `Builder<Settings>` is of any type.
    pub(super) fn kotlin_lambda_member(&self, lambdas: &str, step: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        lambdas_from(lambdas).find_map(|(lambda, around)| {
            let class = self.kotlin_runs_on(lambda, around, owner, depth + 1)?;
            self.kotlin_step(short_class(&class), step, depth, None)?.filter(|ty| self.file.known_class_names.contains(short_class(ty)))
        })
    }

    /// The type that the lambda of `client/get` runs on, where the lambdas `around` are around the call.
    pub(super) fn kotlin_runs_on(&self, lambda: &str, around: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        if depth > 4 {
            return None;
        }
        let (on, name) = lambda.rsplit_once('/').map_or((None, lambda), |(on, name)| (Some(on), name));
        let all = self.file.repo.kotlin_lambda_fns.get(name).map_or(&[][..], |all| all.as_slice());
        let pick = |fitting: &[&KotlinLambdaFn], class: Option<&str>| {
            let first = fitting.first()?.runs_on;
            match first {
                _ if fitting.iter().any(|f| f.runs_on != first) => None,
                "" | "?" => None,
                "^" => class.map(str::to_string),
                ty => Some(ty.to_string()),
            }
        };
        let on_class = |class: &str| {
            let class = KotlinClass::of(class);
            all.iter().filter(|f| self.kotlin_is_below(&class, f.on)).collect::<Vec<_>>()
        };
        if let Some(on) = on {
            let mut path = on.replace('/', ".");
            // A local comes before what the lambdas around it run on.
            let first = path.split('.').next().unwrap_or("");
            if !around.is_empty() && (self.lookup_recv_bind(first).is_none() || self.lookup_file_bind(first).is_some()) {
                path = format!("{{{around}}}{path}");
            }
            let class = self.kotlin_path_type(&path, owner, depth + 1, None)?;
            if matches!(name, "apply" | "run" | "with" | "this") {
                return Some(class);
            }
            let mut fitting = on_class(short_class(&class));
            if fitting.is_empty() {
                fitting = all.iter().filter(|f| f.on == "*").collect();
            }
            return pick(&fitting, Some(&class));
        }
        for (lambda, around) in lambdas_from(around).filter(|_| !all.is_empty()) {
            let class = self.kotlin_runs_on(lambda, around, owner, depth + 1);
            let fitting = class.as_deref().map_or(Vec::new(), |class| on_class(short_class(class)));
            if !fitting.is_empty() {
                return pick(&fitting, class.as_deref());
            }
        }
        let own = owner.map_or(Vec::new(), on_class);
        if !own.is_empty() {
            return pick(&own, owner);
        }
        let seen: Vec<_> = all.iter().filter(|f| !f.is_member && self.file.kotlin_fn_visible(f.file, name)).collect();
        pick(&seen, None)
    }

    /// The members that the call can mean in the lambdas around it, by the first of them that runs on something, when that
    /// is known: `pipe.apply { flush() }`.
    pub(super) fn kotlin_members_in_lambda(&self) -> Vec<&'a ResolverSymbol> {
        let own_this = self.kt_lambdas.into_iter().flat_map(lambdas_from);
        let Some((lambda, around)) = own_this.filter(|(lambda, _)| !self.kotlin_runs_on_nothing(lambda)).next() else { return Vec::new() };
        let Some(class) = self.kotlin_runs_on(lambda, around, self.kotlin_owner(), 0) else { return Vec::new() };
        let mut members = self.kotlin_members_of(&class);
        if members.is_empty() {
            let class = self.kotlin_class_with_bases(short_class(&class));
            let above = class.map(|class| self.file.repo.resolve_method_in_base_ids(class.id, &self.callee_name, |s| self.fits_args(s)));
            members.extend(above.into_iter().flatten().filter(|s| self.fits_args(s)));
        }
        members.retain(|s| self.file.extension_visible(s));
        self.kotlin_closest(&mut members, |s| s);
        if few(&members) { members } else { Vec::new() }
    }

    /// The members that take the arguments of the type `ty`. All of `Parameters.Builder` has to fit the owner of one.
    pub(super) fn kotlin_members_of(&self, ty: &str) -> Vec<&'a ResolverSymbol> {
        let &Repo { file_by_id, syms_by_type_method, .. } = self.file.repo;
        let full = ty.split('<').next().unwrap_or(ty);
        let full = if full.contains('.') { std::borrow::Cow::Owned(full.replace('.', "::")) } else { full.into() };
        let is_of_it = |s: &ResolverSymbol| {
            let owner = s.qualified_name().rsplit_once_cc().map_or("", |(owner, _)| owner);
            !full.contains("::") || owner.strip_suffix(full.as_ref()).is_some_and(|around| around.is_empty() || around.ends_with("::"))
        };
        let is_kotlin = |s: &ResolverSymbol| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin);
        let named = syms_by_type_method.get(&(short_class(&full), self.callee_name.as_str())).into_iter().flatten().copied();
        named.filter(|s| !s.is_kt_ext() && Some(s.id) != self.src_sym_id && self.fits_args(s) && is_kotlin(s) && is_of_it(s)).collect()
    }

    fn kotlin_is_below<'s>(&'s self, class: &KotlinClass<'_, 's>, other: &str) -> bool {
        class.short == other || class.above.get_or_init(|| self.kotlin_above(class.name, class.short)).contains(&other)
    }

    fn kotlin_above(&self, class: &str, short: &str) -> Vec<&str> {
        let mut above = self.file.recv_types.above(class).to_vec();
        if !above.is_empty() {
            return above;
        }
        // One of several classes of that name.
        let &Repo { syms_by_name, resolved_bases_by_sym_id, sym_by_id, .. } = self.file.repo;
        let named = syms_by_name.get(short).into_iter().flatten();
        let mut open: Vec<i64> = named.filter(|s| self.file.repo.is_class_like(s)).map(|s| s.id).collect();
        let mut at = 0;
        while at < open.len() && open.len() < 32 {
            for base in resolved_bases_by_sym_id.get(&open[at]).into_iter().flatten().filter_map(|base| sym_by_id.get(base)) {
                above.push(base.name());
                if !open.contains(&base.id) {
                    open.push(base.id);
                }
            }
            at += 1;
        }
        above
    }

    /// What the lambda gets in `send(0)` or `send(it)`, where `send` is called on the type `on`.
    fn kotlin_lambda_type(&self, on: Option<&str>, owner: Option<&str>, step: &str) -> Option<&'a str> {
        let (name, index) = step.strip_suffix(')')?.split_once('(')?;
        let all = self.file.repo.kotlin_lambda_fns.get(name)?;
        let class = on.or(owner).map(KotlinClass::of);
        let is_below = |f: &KotlinLambdaFn| class.as_ref().is_some_and(|class| self.kotlin_is_below(class, f.on));
        let fits = |f: &&KotlinLambdaFn| is_below(f) || on.is_none() && !f.is_member && self.file.kotlin_fn_visible(f.file, name);
        let handed = handed_to_lambda(all.iter().filter(fits), index);
        // `fun <T> T.use(block: (T) -> R)`
        let of_any = || handed_to_lambda(all.iter().filter(|f| f.on == "*"), index);
        let ty = handed.or_else(|| on.and_then(|_| of_any())).filter(|ty| on.is_some() || *ty != "^")?;
        Some(self.file.repo.kotlin_aliases.get(ty).copied().unwrap_or(ty))
    }

    /// `kotlin_lambda_type` where nothing tells which function of the name is called.
    pub(super) fn kotlin_lambda_guess(&self, step: &str) -> Option<&'a str> {
        let (name, index) = step.strip_suffix(')')?.split_once('(')?;
        let all = self.file.repo.kotlin_lambda_fns.get(name)?;
        let ty = handed_to_lambda(all.iter(), index).filter(|ty| *ty != "^")?;
        Some(self.file.repo.kotlin_aliases.get(ty).copied().unwrap_or(ty))
    }

    /// `Page` for a path that ends in `read<Page>()`. A `read` that gives something else has no type parameters, or
    /// the called member shows it.
    pub(super) fn kotlin_given_type(&self, path: &str) -> Option<&'a str> {
        let (_, given) = call_step(crate::parser::lambdas_and_path(path).1.rsplit('.').next()?)?;
        self.file.known_class_names.get(given?).copied()
    }

    fn is_type_variable(&self, ty: &str) -> bool {
        ty.len() <= 2 && ty.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) && !self.file.known_class_names.contains(ty)
    }

    /// What a function or property outside of all classes gives that the file sees, when all of that name
    /// give the same.
    fn kotlin_top_level_type(&self, name: &str) -> Option<String> {
        let &File { repo, file_id, .. } = self.file;
        if let Some(all) = repo.free_fn_return_types_by_name.get(name) {
            let mut seen = all.iter().filter(|(id, _)| self.file.kotlin_fn_visible(*id, name)).map(|(_, ty)| *ty);
            if let Some(first) = seen.next() {
                return seen.all(|ty| ty == first).then(|| first.to_string());
            }
        }
        // `import okio.TestUtil.randomSource`
        let members = repo.syms_by_name.get(name).into_iter().flatten().filter(|s| s.kind == SymbolKind::Method && !s.is_kt_ext());
        let mut owners = members.filter(|s| repo.kotlin.level(*file_id, s).is_some()).filter_map(|s| s.qualified_name().rsplit_once_cc());
        let (owner, _) = owners.next()?;
        let key = (owner.rsplit_cc().next()?, name);
        let is_sure = owners.all(|(other, _)| other == owner) && !repo.fn_return_owner_conflicts.contains(&key);
        repo.fn_return_type_by_owner.get(&key).filter(|_| is_sure).map(|ty| ty.to_string())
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
        if !self.few_fit(&hits) {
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
                SymbolKind::Function => !s.is_kt_ext() && cx.fits_args(s),
                _ => repo.is_class_like(s),
            });
            cx.kotlin_own_module(&mut hits);
            if hits.is_empty() || !cx.few_fit(&hits) {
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
                    // `import okio.ByteString.Companion.of`
                    (class, _) if class != owner && class.strip_suffix("::Companion") != Some(owner) => None,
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
fn handed_to_lambda<'a>(all: impl Iterator<Item = &'a KotlinLambdaFn<'a>>, index: &str) -> Option<&'a str> {
    let mut all = all.filter(|f| !f.gets.is_empty()).map(|f| match index.parse() {
        Ok(index) => f.gets.split(',').nth(index),
        Err(_) => Some(f.gets).filter(|types| !types.contains(',')),
    });
    let first = all.next()?.filter(|ty| *ty != "?")?;
    all.all(|ty| ty == Some(first)).then_some(first)
}

/// A Kotlin function that takes a lambda last.
pub(in crate::resolver) struct KotlinLambdaFn<'a> {
    pub(in crate::resolver) file: i64,
    /// The type it is called on, `*` for any.
    pub(in crate::resolver) on: &'a str,
    /// It is declared in that type.
    pub(in crate::resolver) is_member: bool,
    /// What the lambda runs on, empty when that is nothing of its own. `^` is the type the function is called on.
    pub(in crate::resolver) runs_on: &'a str,
    /// What the lambda gets, `Reply,?`.
    pub(in crate::resolver) gets: &'a str,
}

/// Each of the lambdas, with those around it.
pub(super) fn lambdas_from(lambdas: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = lambdas;
    std::iter::from_fn(move || {
        let (lambda, around) = rest.split_once(',').unwrap_or((rest, ""));
        rest = around;
        (!lambda.is_empty()).then_some((lambda, around))
    })
}

/// A class with the names of all that it is below, which are looked up once.
struct KotlinClass<'c, 's> {
    name: &'c str,
    short: &'c str,
    above: std::cell::OnceCell<Vec<&'s str>>,
}

impl<'c> KotlinClass<'c, '_> {
    fn of(name: &'c str) -> Self {
        KotlinClass { name, short: short_class(name), above: Default::default() }
    }
}

/// `Page` for `site.Page<T>`.
pub(super) fn short_class(ty: &str) -> &str {
    let bytes = ty.as_bytes();
    let end = bytes.iter().position(|b| *b == b'<').unwrap_or(bytes.len());
    let start = bytes[..end].iter().rposition(|b| matches!(b, b'.' | b':')).map_or(0, |at| at + 1);
    &ty[start..end]
}

/// The name of a step that is a call, and its only type argument: `read` and `Page` of `read<Page>()`.
pub(super) fn call_step(step: &str) -> Option<(&str, Option<&str>)> {
    let step = step.strip_suffix("()")?;
    Some(step.split_once('<').map_or((step, None), |(name, given)| (name, given.strip_suffix('>'))))
}
