//! The types of receivers and results, and the members a type has.

use super::*;

/// True if a Rust function/method signature declares a `self` receiver as its first parameter
/// (`&self`, `&mut self`, `&'a self`, `self`, `mut self`, `self: Pin<&mut Self>`).
/// Used to ensure dot-method calls (`cx.new(...)`, `x.from_json(...)`) NEVER match Rust
/// associated functions that take no `self` parameter (`Workspace::new(cx: &mut Context<Self>)`).
pub(crate) fn rust_sig_has_self_param(sig: &str) -> bool {
    // Skip `pub(crate)` / `pub(super)` / `pub(in ...)` visibility parens before `fn `
    let after_fn = sig
        .find("fn ")
        .map(|i| &sig[i + 3..])
        .unwrap_or(sig);
    let Some(open) = after_fn.find('(') else {
        return false;
    };
    let rest = &after_fn[open + 1..];
    let first_param = rest
        .split([',', ')'])
        .next()
        .unwrap_or("")
        .trim();
    if first_param.is_empty() {
        return false;
    }
    // Strip leading `&`, optional lifetime `'a`, optional `mut`
    let mut s = first_param.trim_start_matches('&').trim_start();
    if s.starts_with('\'') {
        s = s
            .split_once(char::is_whitespace)
            .map(|(_, r)| r.trim_start())
            .unwrap_or("");
    }
    if let Some(after_mut) = s.strip_prefix("mut") {
        if after_mut
            .chars()
            .next()
            .map(|c| c.is_ascii_whitespace())
            .unwrap_or(false)
        {
            s = after_mut.trim_start();
        }
    }
    if let Some(after_self) = s.strip_prefix("self") {
        after_self
            .chars()
            .next()
            .map(|c| c.is_ascii_whitespace() || c == ':')
            .unwrap_or(true)
    } else {
        false
    }
}

/// The class a type name with an outer class means in a Java file (`ImmutableList.Builder`): the one
/// the file declares or imports, else the one of its package. Of two copies of a source tree, the
/// copy in the file's own.
pub(super) fn java_nested_class<'a>(
    outer: &str,
    inner: &str,
    file: &FileRecord,
    imports: Option<&HashSet<i64>>,
    syms_by_name: &SymsByName<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Option<&'a ResolverSymbol> {
    let nested = format!("{outer}::{inner}");
    let path_of = |s: &ResolverSymbol| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str());
    let mut found: Vec<&ResolverSymbol> = syms_by_name
        .get(inner)
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            java_class_kind(s.kind)
                && s.qualified_name().strip_suffix(nested.as_str()).is_some_and(|q| q.is_empty() || q.ends_with("::"))
                && path_of(s).ends_with(".java")
        })
        .collect();
    let package = java_package_dir(&file.path);
    for near in [
        &(|s: &ResolverSymbol| s.file_id == file.id) as &dyn Fn(&ResolverSymbol) -> bool,
        &|s| imports.is_some_and(|i| i.contains(&s.file_id)),
        &|s| java_package_dir(path_of(s)) == package,
    ] {
        if found.iter().any(|s| near(s)) {
            found.retain(|s| near(s));
            break;
        }
    }
    let paths: Vec<&str> = found.iter().map(|s| path_of(s)).collect();
    prefer_caller_tree(&mut found, &file.path, &paths);
    if let [only] = found.as_slice() { Some(*only) } else { None }
}

/// C++: of the classes with the name of a base, those that the name written there means: the
/// namespaces around `class` are searched first, from the inside out.
pub(super) fn keep_nearest_namespace(bases: &mut Vec<&ResolverSymbol>, written: &str, class: &str) {
    let mut around = class;
    while !around.is_empty() {
        around = around.rsplit_once_cc().map_or("", |(outer, _)| outer);
        let is_meant = |s: &&ResolverSymbol| {
            let outer = s.qualified_name().strip_suffix(written);
            outer.is_some_and(|outer| if around.is_empty() { outer.is_empty() } else { outer.strip_suffix("::") == Some(around) })
        };
        if bases.iter().any(is_meant) {
            return bases.retain(is_meant);
        }
    }
}

/// Ruby: the classes and modules that the constant `written` (`Base`, `Grape::API`) means in `scope`, from the innermost
/// namespace around it that has one. All parts of a class that is opened again are the same class.
pub(super) fn ruby_constant<'a>(
    scope: &str,
    written: &str,
    except: Option<i64>,
    syms_by_name: &SymsByName<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Vec<&'a ResolverSymbol> {
    let is_ruby = |s: &ResolverSymbol| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Ruby);
    let written = written.trim_start_lit("::");
    let leaf = written.rsplit_cc().next().unwrap_or(written);
    let mut scope = Some(scope).filter(|scope| !scope.is_empty());
    loop {
        let path = scope.map_or_else(|| written.to_string(), |scope| format!("{scope}::{written}"));
        // `class Rack::Builder` has its path as its name.
        let mut names = vec![leaf];
        names.extend([written, path.as_str()].into_iter().filter(|name| *name != leaf));
        names.dedup();
        let named = names.into_iter().flat_map(|name| syms_by_name.get(name).into_iter().flatten().copied());
        let hits: Vec<_> =
            named.filter(|s| Some(s.id) != except && s.qualified_name() == path && is_class_like(file_by_id, s) && is_ruby(s)).collect();
        if !hits.is_empty() {
            return hits;
        }
        let Some(inner) = scope else { return hits };
        scope = inner.rsplit_once_cc().map(|(outer, _)| outer);
    }
}

/// Whether the repo has the Ruby class or module `path` in some namespace.
pub(super) fn has_ruby_path(path: &str, syms_by_name: &SymsByName) -> bool {
    let leaf = path.rsplit_cc().next().unwrap_or(path);
    let ends = |name: &str| name.strip_suffix(path).is_some_and(|outer| outer.is_empty() || outer.ends_with("::"));
    [leaf, path].iter().any(|name| syms_by_name.get(*name).into_iter().flatten().any(|s| ends(s.qualified_name())))
}

/// The classes of Ruby that every file has without a `require`.
pub(super) fn is_ruby_class(name: &str) -> bool {
    matches!(
        name,
        "Array" | "BasicObject" | "Class" | "Complex" | "Data" | "Dir" | "Enumerator" | "Exception" | "File" | "Float" | "Hash" | "IO"
            | "Integer" | "Module" | "Mutex" | "Object" | "Proc" | "Queue" | "Random" | "Range" | "Rational" | "Regexp" | "Set" | "String"
            | "Struct" | "Symbol" | "Thread" | "Time" | "ArgumentError" | "IndexError" | "IOError" | "KeyError" | "NameError"
            | "NoMethodError" | "NotImplementedError" | "RangeError" | "RuntimeError" | "StandardError" | "TypeError"
    )
}

/// Java: the nested class a supertype name means when the usual lookups find none. A simple name is
/// a member type of an enclosing class or of one of that class's supertypes, innermost enclosing
/// class first, nearest supertype first.
#[allow(clippy::too_many_arguments)]
pub(super) fn java_nested_supertype<'a>(
    file_id: i64,
    sym_qname: &str,
    short_sup: &str,
    java_cands: &[&'a ResolverSymbol],
    java_supers_by_class: &HashMap<(i64, &str), Vec<&str>>,
    syms_by_name: &SymsByName<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
) -> Vec<&'a ResolverSymbol> {
    let pkg_of = |fid: i64| file_by_id.get(&fid).map_or("", |f| java_package_dir(&f.path));
    let caller_pkg = pkg_of(file_id);
    let pick = |hits: Vec<&'a ResolverSymbol>| -> Vec<&'a ResolverSymbol> {
        if hits.len() <= 1 {
            return hits;
        }
        let same_pkg: Vec<&'a ResolverSymbol> =
            hits.iter().copied().filter(|c| pkg_of(c.file_id) == caller_pkg).collect();
        if same_pkg.len() == 1 {
            same_pkg
        } else {
            Vec::new()
        }
    };
    // The class symbol a supertype name of class `(fid, q)` refers to, when it is unambiguous.
    let class_of = |fid: i64, name: &str| -> Option<&'a ResolverSymbol> {
        let short = name.split('<').next().unwrap_or(name).trim();
        let short = short.rsplit('.').next().unwrap_or(short);
        let cands: Vec<&'a ResolverSymbol> = syms_by_name
            .get(short)
            .into_iter()
            .flatten()
            .copied()
            .filter(|c| {
                java_class_kind(c.kind)
                    && file_by_id.get(&c.file_id).is_some_and(|f| f.language == Language::Java)
            })
            .collect();
        let same_file: Vec<&'a ResolverSymbol> = cands.iter().copied().filter(|c| c.file_id == fid).collect();
        if same_file.len() == 1 {
            return Some(same_file[0]);
        }
        let top: Vec<&'a ResolverSymbol> = cands.iter().copied().filter(|c| c.qualified_name() == c.name()).collect();
        if top.len() == 1 {
            return Some(top[0]);
        }
        let fpkg = pkg_of(fid);
        let same_pkg: Vec<&'a ResolverSymbol> = top.iter().copied().filter(|c| pkg_of(c.file_id) == fpkg).collect();
        (same_pkg.len() == 1).then(|| same_pkg[0])
    };
    let mut scope = sym_qname;
    while let Some((enc, _)) = scope.rsplit_once_cc() {
        let mut frontier: Vec<(i64, String)> = vec![(file_id, enc.to_string())];
        let mut seen: HashSet<(i64, String)> = HashSet::default();
        seen.extend(frontier.iter().cloned());
        for _ in 0..6 {
            let mut next: Vec<(i64, String)> = Vec::new();
            for (fid, q) in &frontier {
                for sup in java_supers_by_class.get(&(*fid, q.as_str())).into_iter().flatten() {
                    let Some(sc) = class_of(*fid, sup) else {
                        continue;
                    };
                    let want = format!("{}::{}", sc.qualified_name(), short_sup);
                    let hits: Vec<&'a ResolverSymbol> = java_cands
                        .iter()
                        .copied()
                        .filter(|c| c.file_id == sc.file_id && c.qualified_name() == want)
                        .collect();
                    if !hits.is_empty() {
                        return pick(hits);
                    }
                    let key = (sc.file_id, sc.qualified_name().to_string());
                    if seen.insert(key.clone()) {
                        next.push(key);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        scope = enc;
    }
    Vec::new()
}

pub(super) fn java_class_kind(k: SymbolKind) -> bool {
    matches!(
        k,
        SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Enum
    )
}

#[allow(clippy::too_many_arguments)]
/// Keeps the Swift candidates whose parameter labels fit the call's arguments (`call`, see
/// `ParsedCall::labels`); candidates without a known signature stay. Among overloads of one
/// owner, the most specific fit wins (`swift_args::fit_cost`), and under `await` the async
/// overload wins over a sync one (outside it, the sync one). Overloads that still tie are
/// marked `overload_ambiguous`, a name-level guess. Same-named types in two modules are not
/// overloads of each other (`module` maps a file to its Swift module).
pub(super) fn swift_pick_overloads<M: Eq + std::hash::Hash>(
    cands: &mut Vec<(&ResolverSymbol, f64, &'static str)>,
    call: &str,
    sigs: &crate::swift_args::SwiftSigs,
    module: &HashMap<i64, M>,
) {
    use crate::swift_args::{awaited, fit_cost, S_ASYNC, S_DISFAVORED};
    let want_async = awaited(call);
    // (candidate, (disfavored, cost, sync/async mismatch)), `None` without signature.
    let mut scored: Vec<((&ResolverSymbol, f64, &'static str), Option<(bool, u32, bool)>)> =
        Vec::with_capacity(cands.len());
    for c in cands.drain(..) {
        match sigs.get(&c.0.id) {
            None => scored.push((c, None)),
            Some(sig) => {
                if let Some(cost) = fit_cost(sig, call) {
                    let mismatch = (sig.bits & S_ASYNC != 0) != want_async;
                    let disfavored = sig.bits & S_DISFAVORED != 0;
                    scored.push((c, Some((disfavored, cost, mismatch))));
                }
            }
        }
    }
    // The best score of the overloads of each owner, and how many have it. A generated file has thousands of `init`.
    let mut best: HashMap<(&str, Option<&M>), ((bool, u32, bool), usize)> = HashMap::default();
    let twins = |s: &ResolverSymbol| module.get(&s.file_id);
    for ((s, ..), score) in &scored {
        let Some(score) = *score else { continue };
        let known = best.entry((s.qualified_name(), twins(s))).or_insert((score, 0));
        if score < known.0 {
            *known = (score, 0);
        }
        known.1 += (score == known.0) as usize;
    }
    for (mut c, score) in scored {
        if let Some(score) = score {
            let (best, tied) = best[&(c.0.qualified_name(), twins(c.0))];
            if score != best {
                continue;
            }
            if tied > 1 {
                c.2 = "overload_ambiguous";
            }
        }
        cands.push(c);
    }
}

/// The types of Swift literals.
pub(super) fn is_swift_library_type(name: &str) -> bool {
    matches!(name, "Array" | "Dictionary" | "String" | "Int" | "UInt" | "Bool" | "Double" | "Float" | "Character")
}

/// Where a receiver type came from. Only `Guess` (a name unique in the whole repo, but not
/// declared on the caller's class, its ancestors, its file or its imports) may be wrong, so a
/// guessed type never vetoes the later by-name rules when it lacks the called method.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TySource {
    Hierarchy,
    Scoped,
    Guess,
}

/// Field and method-return types for receivers (`$this->compiler`, `self.store()`), shared by
/// every typed-receiver rule. Each lookup tries the caller's class, then its ancestors, then a
/// name declared only once in the file and its imports, then a name unique in the repo.
pub(super) struct RecvTypes<'m, 'a> {
    pub(super) field_type_by_owner: &'m HashMap<(&'a str, &'a str), &'a str>,
    /// Keys of `field_type_by_owner` whose short owner name has more than one type.
    pub(super) field_owner_conflicts: &'m HashSet<(&'a str, &'a str)>,
    pub(super) field_types_by_name: &'m HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) fn_return_type_by_owner: &'m HashMap<(&'a str, &'a str), &'a str>,
    pub(super) fn_return_owner_conflicts: &'m HashSet<(&'a str, &'a str)>,
    pub(super) fn_return_types_by_name: &'m HashMap<&'a str, Vec<(i64, &'a str)>>,
    /// Kotlin: the names among them that are properties outside of all classes.
    pub(super) kotlin_properties: &'m HashSet<&'a str>,
    /// Supertypes per class definition, by short name: `(file, qualified name, bases)`.
    pub(super) class_bases: &'m HashMap<&'a str, Vec<(i64, &'a str, Vec<&'a str>)>>,
    pub(super) file_id: i64,
    pub(super) file_imports: Option<&'m HashSet<i64>>,
    /// A type found by name alone is only a guess: PHP receivers drop `$`, so a local `$table`
    /// reads like the property `$this->table`, and chained calls (`->from()->where()`) are not
    /// marked as calls.
    pub(super) names_are_guesses: bool,
    pub(super) language: Language,
    /// The files, in a repo with languages that can't call each other.
    pub(super) mixed_files: Option<&'m HashMap<i64, &'a FileRecord>>,
    /// For Kotlin code outside of tests, which sees nothing of the tests in its package.
    pub(super) test_files: Option<&'m HashMap<i64, &'a FileRecord>>,
    pub(super) anc_cache: std::cell::RefCell<HashMap<String, std::rc::Rc<[&'a str]>>>,
}

impl<'m, 'a> RecvTypes<'m, 'a> {
    /// Whether a declaration in `file_id` says nothing about names here: a Rust field `runner`
    /// is not the type of a TypeScript `x.runner`.
    pub(super) fn foreign(&self, file_id: i64) -> bool {
        self.mixed_files
            .and_then(|files| files.get(&file_id))
            .is_some_and(|f| !languages_compatible(self.language, f.language))
    }

    fn is_test_for_code(&self, file_id: i64) -> bool {
        self.test_files.and_then(|files| files.get(&file_id)).is_some_and(|f| f.is_test)
    }

    /// `owner.name` declared on `owner` (exact, then its short name) or its nearest ancestor.
    /// Owner keys are short names, which classes in different files can share (`AsList` nested
    /// in three files): the caller's class prefers the type declared in its own file, and an
    /// ancestor whose key has several types is skipped.
    pub(super) fn in_hierarchy(
        &self,
        by_owner: &HashMap<(&'a str, &'a str), &'a str>,
        conflicts: &HashSet<(&'a str, &'a str)>,
        by_name: Option<&Vec<(i64, &'a str)>>,
        owner: &str,
        name: &str,
    ) -> Option<(&'a str, TySource)> {
        let in_this_file = || {
            let mut types = by_name?.iter().filter(|(fid, _)| *fid == self.file_id).map(|(_, t)| *t);
            let first = types.next()?;
            types.all(|t| t == first).then_some(first)
        };
        let proven = |t: &'a str| (t, TySource::Hierarchy);
        if let Some(t) = by_owner.get(&(owner, name)) {
            // Two classes of one name that give it different types: only this file can tell which it is.
            if conflicts.contains(&(owner, name)) {
                return Some(in_this_file().map_or((*t, TySource::Scoped), proven));
            }
            return Some(proven(t));
        }
        let short = owner.rsplit_cc().next().unwrap_or(owner);
        let short = short.rsplit('.').next().unwrap_or(short);
        // A nested class (`Multimaps::AsMap::EntrySet`) is keyed by its short name, which other
        // files' classes share: take only a type declared in the caller's own file.
        if let Some(t) = by_owner.get(&(short, name)).filter(|_| short != owner) {
            // A C++ class stands in a namespace, and its methods in another file than its fields.
            // They cannot use a name that only another class declares.
            if self.language == Language::Cpp && !conflicts.contains(&(short, name)) {
                return Some(proven(t));
            }
            if let Some(t) = in_this_file() {
                return Some(proven(t));
            }
            // The only type that a class of this name gives it, and this file has it too.
            if !conflicts.contains(&(short, name)) && by_name.is_some_and(|all| all.contains(&(self.file_id, *t))) {
                return Some(proven(t));
            }
        }
        self.above(owner).iter().find_map(|b| by_owner.get(&(*b, name)).filter(|_| !conflicts.contains(&(*b, name))).copied()).map(proven)
    }

    /// The ancestors of `owner` in walk order. They depend only on it: computed once per owner per file.
    pub(super) fn above(&self, owner: &str) -> std::rc::Rc<[&'a str]> {
        if let Some(list) = self.anc_cache.borrow().get(owner) {
            return list.clone();
        }
        let short = owner.rsplit_cc().next().unwrap_or(owner);
        let short = short.rsplit('.').next().unwrap_or(short);
        let mut list: Vec<&'a str> = Vec::new();
        if self.bases(short, Some(owner)).is_some_and(|b| !b.is_empty()) {
            let mut q: std::collections::VecDeque<(&str, usize)> = std::collections::VecDeque::new();
            q.push_back((short, 0));
            while let Some((cur, depth)) = q.pop_front() {
                if depth >= 6 {
                    continue;
                }
                let qname = (depth == 0).then_some(owner);
                for b in self.bases(cur, qname).into_iter().flatten() {
                    if *b == short || list.contains(b) {
                        continue;
                    }
                    list.push(*b);
                    q.push_back((*b, depth + 1));
                }
            }
        }
        // Rust: a `Unit` has the members of the `UnitInner` that it points to.
        let mut pointer = short;
        while let Some(to) = self.points_to(pointer).filter(|to| !list.contains(to) && *to != short) {
            list.push(to);
            pointer = to;
        }
        let list: std::rc::Rc<[&'a str]> = list.into();
        self.anc_cache.borrow_mut().insert(owner.to_string(), list.clone());
        list
    }

    /// Rust: the `Target` of `impl Deref for Unit`.
    pub(super) fn points_to(&self, class: &str) -> Option<&'a str> {
        let key = (class, crate::parser::RUST_DEREF);
        if self.language != Language::Rust || self.field_owner_conflicts.contains(&key) {
            return None;
        }
        self.field_type_by_owner.get(&key).copied()
    }

    /// Supertypes of the class `short`, when it names one class: the caller's own (`qname` in
    /// this file, else the only `short` here), else the only `short` in this file and its
    /// imports, else the only one in the repo. Many classes share a short name (`EntrySet`).
    pub(super) fn bases(&self, short: &str, qname: Option<&str>) -> Option<&'m Vec<&'a str>> {
        let defs = self.class_bases.get(short)?;
        if let Some(q) = qname {
            if let Some(d) = defs.iter().find(|d| d.0 == self.file_id && d.1 == q) {
                return Some(&d.2);
            }
        }
        fn only<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
            match (it.next(), it.next()) {
                (Some(d), None) => Some(d),
                _ => None,
            }
        }
        only(defs.iter().filter(|d| d.0 == self.file_id))
            .or_else(|| {
                let imps = self.file_imports?;
                only(defs.iter().filter(|d| d.0 == self.file_id || imps.contains(&d.0)))
            })
            .or_else(|| only(defs.iter().filter(|d| !self.foreign(d.0))))
            .map(|d| &d.2)
    }

    /// A type for `name` from the by-name list: the only one declared in the file or its imports
    /// (`Scoped`), else the only one in the repo (`Guess`).
    pub(super) fn by_name(&self, cands: Option<&Vec<(i64, &'a str)>>) -> Option<(&'a str, TySource)> {
        let cands = cands?;
        let mut scoped: Option<&str> = None;
        let mut scoped_many = false;
        // A member that the wider type lacks can be one of the other type.
        let mut is_wider = false;
        let mut first: Option<&str> = None;
        let mut many = false;
        for (fid, ty) in cands {
            if self.foreign(*fid) || self.language == Language::Swift && is_swift_library_type(ty) {
                continue;
            }
            match first {
                None => first = Some(ty),
                Some(f) if f != *ty && !many => match self.wider(f, ty) {
                    Some(base) => first = Some(base),
                    None => many = true,
                },
                _ => {}
            }
            if *fid == self.file_id || self.file_imports.is_some_and(|imps| imps.contains(fid)) && !self.is_test_for_code(*fid) {
                match scoped {
                    None => scoped = Some(ty),
                    Some(s) if s != *ty && !scoped_many => match self.wider(s, ty) {
                        Some(base) => (scoped, is_wider) = (Some(base), true),
                        None => scoped_many = true,
                    },
                    _ => {}
                }
            }
        }
        match (scoped, scoped_many, first, many) {
            (Some(s), false, _, _) if self.names_are_guesses || is_wider => Some((s, TySource::Guess)),
            (Some(s), false, _, _) => Some((s, TySource::Scoped)),
            (_, _, Some(f), false) => Some((f, TySource::Guess)),
            _ => None,
        }
    }

    /// Java, Kotlin: the one of two types that the other one extends. Both have its members.
    fn wider<'t>(&self, one: &'t str, other: &'t str) -> Option<&'t str> {
        if !self.language.is_jvm() {
            None
        } else if self.is_below(other, one, 0) {
            Some(one)
        } else {
            self.is_below(one, other, 0).then_some(other)
        }
    }

    /// Whether every class of the name `class` is below a `base`: `expect` and `actual` ones share a name.
    fn is_below(&self, class: &str, base: &str, depth: usize) -> bool {
        let defs = self.class_bases.get(class).filter(|_| depth < 6);
        defs.is_some_and(|defs| defs.iter().all(|(_, _, bases)| bases.iter().any(|above| *above == base || self.is_below(above, base, depth + 1))))
    }

    /// What `find` gives for `owner`. Java, Kotlin: or for a class around it, whose members an inner
    /// class sees.
    fn in_scope(&self, owner: &str, is_own: impl Fn(&str) -> bool, find: impl Fn(&str) -> Option<(&'a str, TySource)>) -> Option<(&'a str, TySource)> {
        let mut class = owner;
        loop {
            if let Some(ty) = find(class) {
                return Some(ty);
            }
            // Its own member hides the ones around it.
            let (outer, _) = class.rsplit_once_cc().filter(|(_, name)| self.language.is_jvm() && !is_own(name))?;
            class = outer;
        }
    }

    pub(super) fn field(&self, owner: Option<&str>, name: &str) -> Option<(&'a str, TySource)> {
        let cands = self.field_types_by_name.get(name);
        let find = |o: &str| self.in_hierarchy(self.field_type_by_owner, self.field_owner_conflicts, cands, o, name);
        owner
            .and_then(|o| self.in_scope(o, |class| self.field_type_by_owner.contains_key(&(class, name)), find))
            .or_else(|| self.by_name(cands))
    }

    pub(super) fn ret(&self, owner: Option<&str>, name: &str) -> Option<(&'a str, TySource)> {
        let cands = self.fn_return_types_by_name.get(name);
        let find = |o: &str| self.in_hierarchy(self.fn_return_type_by_owner, self.fn_return_owner_conflicts, cands, o, name);
        owner
            .and_then(|o| self.in_scope(o, |class| self.fn_return_type_by_owner.contains_key(&(class, name)), find))
            .or_else(|| match self.language {
                // `root()` gives a `PathBuf` in most classes, and a `Shell` in the one that is of interest here.
                Language::Rust => {
                    let own: Vec<_> = cands?.iter().filter(|(_, ty)| !crate::rust_types::is_library_type(ty)).copied().collect();
                    self.by_name(Some(&own))
                }
                _ => self.by_name(cands),
            })
    }

    /// The type of a receiver named `name`: a property (`$this->compiler`) or a method's return
    /// value. A receiver marked as a call (`$this->compiler()`) is never a property; an unmarked
    /// one may still be a call (`$a->b()->c()`), but not in Kotlin. Types on the caller's class and its ancestors
    /// win over file-scoped names, which win over repo-wide guesses; at a tie the property wins.
    pub(super) fn receiver(&self, owner: Option<&str>, name: &str, is_call: bool) -> Option<(&'a str, TySource)> {
        let field = if is_call { None } else { self.field(owner, name) };
        let is_value = self.language == Language::Kotlin && !is_call && !self.kotlin_properties.contains(name);
        let ret = if is_value { None } else { self.ret(owner, name) };
        match (field, ret) {
            (Some(f), Some(r)) => Some(if r.1 == TySource::Hierarchy && f.1 != TySource::Hierarchy
                || r.1 == TySource::Scoped && f.1 == TySource::Guess
            {
                r
            } else {
                f
            }),
            (f, r) => f.or(r),
        }
    }
}

/// At most three different functions: with more, a call by name says too little. A Kotlin function
/// counts once, however many platforms have an `actual` one.
pub(super) fn few<S: AsRef<ResolverSymbol>>(hits: &[S]) -> bool {
    at_most(3, hits)
}

pub(super) fn at_most<S: AsRef<ResolverSymbol>>(max: usize, hits: &[S]) -> bool {
    let mut n = 0;
    for (i, hit) in hits.iter().map(AsRef::as_ref).enumerate() {
        let copy = hit.is_kt_actual()
            && hits.iter().map(AsRef::as_ref).enumerate().any(|(j, other)| {
                (j < i || !other.is_kt_actual()) && other.qualified_name() == hit.qualified_name()
            });
        n += !copy as usize;
        if n > max {
            return false;
        }
    }
    true
}

/// Walk class inheritance ancestors (`supertypes_by_class`) via BFS up to depth 6 to resolve
/// inherited `self.method()`, `cls.method()`, and `super().method()` calls without sibling cross-wiring.
pub(super) fn resolve_in_ancestors<'a>(
    owner: &str,
    callee_name: &str,
    src_file_id: i64,
    file_imports: Option<&HashSet<i64>>,
    supertypes_by_class: &HashMap<&str, Vec<&str>>,
    class_bases: &HashMap<&str, Vec<(i64, &str, Vec<&str>)>>,
    syms_by_type_method: &SymsByTypeMethod<'a>,
    file_by_id: &HashMap<i64, &FileRecord>,
    fits: impl Fn(&ResolverSymbol) -> bool,
) -> Vec<&'a ResolverSymbol> {
    let owner_short = owner
        .rsplit_cc()
        .next()
        .unwrap_or(owner)
        .rsplit('.')
        .next()
        .unwrap_or(owner);
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<(String, usize)> = std::collections::VecDeque::new();
    visited.insert(owner_short.to_string());
    // Start from the owner's own class when it can be pinned down: exact (file, qname), else the
    // only same-named class in the caller's file, else the only one among its imported files.
    let own_bases: Option<&Vec<&str>> = class_bases.get(owner_short).and_then(|defs| {
        if let Some(d) = defs.iter().find(|d| d.0 == src_file_id && d.1 == owner) {
            return Some(&d.2);
        }
        let mut in_src = defs.iter().filter(|d| d.0 == src_file_id);
        if let (Some(d), None) = (in_src.next(), in_src.next()) {
            return Some(&d.2);
        }
        let imps = file_imports?;
        let mut imported = defs.iter().filter(|d| imps.contains(&d.0));
        match (imported.next(), imported.next()) {
            (Some(d), None) => Some(&d.2),
            _ => None,
        }
    });
    if let Some(parents) = own_bases.or_else(|| supertypes_by_class.get(owner_short)) {
        for p in parents {
            if visited.insert(p.to_string()) {
                queue.push_back((p.to_string(), 1));
            }
        }
    }

    while let Some((anc, depth)) = queue.pop_front() {
        if let Some(list) = syms_by_type_method.get(&(anc.as_str(), callee_name)) {
            let list: Vec<&'a ResolverSymbol> = list.iter().copied().filter(|s| fits(s)).collect();
            let scoped: Vec<&'a ResolverSymbol> = list
                .iter()
                .copied()
                .filter(|s| {
                    s.file_id == src_file_id
                        || file_imports
                            .map(|imps| imps.contains(&s.file_id))
                            .unwrap_or(false)
                })
                .collect();
            if !scoped.is_empty() {
                return scoped;
            }
            let prod: Vec<&'a ResolverSymbol> = list
                .iter()
                .copied()
                .filter(|s| {
                    !s.is_test
                        && !file_by_id
                            .get(&s.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false)
                })
                .collect();
            if !prod.is_empty() && few(&prod) {
                return prod;
            }
            if !list.is_empty() && few(&list) {
                return list;
            }
        }
        if depth < 6 {
            if let Some(parents) = supertypes_by_class.get(anc.as_str()) {
                for p in parents {
                    if visited.insert(p.to_string()) {
                        queue.push_back((p.to_string(), depth + 1));
                    }
                }
            }
        }
    }
    Vec::new()
}

/// `GIVEN_TYPE` with the bound for `create<T extends App>(module: any): Promise<T>`, where `ty` is `T`.
fn given_type(sig: &str, ty: &str) -> Option<String> {
    let (head, params) = sig.split_once('(')?;
    let (_, types) = head.trim_end().strip_suffix('>')?.split_once('<')?;
    let name = |param: &str| param.split_whitespace().next().unwrap_or("").to_string();
    let types = crate::swift_args::top_level_split(types, b',');
    let find = |ty: &str| types.iter().position(|param| name(param) == ty);
    let mut at = find(ty)?;
    let default = |at: usize| types[at].split_once(" = ").map(|(_, default)| default.trim());
    // `get<TInput = any, TResult = TInput>(token: Type<TInput>): TResult`
    if let Some(same) = default(at).and_then(find) {
        at = same;
    }
    let bound = types[at].split_once(" extends ").map(|(_, bound)| bound).or(default(at)).unwrap_or("");
    let bound: String = bound.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    let is_class = bound.starts_with(|c: char| c.is_ascii_uppercase()) && bound != "Array" && find(&bound).is_none();
    let mut depth = 0i32;
    let end = params.find(|c: char| {
        depth += i32::from(matches!(c, '(' | '<' | '[' | '{')) - i32::from(matches!(c, ')' | '>' | ']' | '}'));
        depth < 0 || c == ',' && depth == 0
    });
    let first = &params[..end.unwrap_or(params.len())];
    let is_named = first.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == name(types[at]));
    // The type arguments of a call are taken as the first one only.
    (at == 0).then(|| format!("{}{}{}", crate::parser::GIVEN_TYPE, if is_named { '=' } else { ':' }, if is_class { &bound } else { "" }))
}

/// Extract the primary named return type from a Rust/Python/TS/Go function or method signature
/// (e.g. `pub fn record(&self) -> &ItemRecord` -> `Some("ItemRecord")`,
/// `func NewServer(cfg *Config) (*Server, error)` -> `Some("Server")`,
/// `public getRecord(): Promise<ItemRecord>` -> `Some("ItemRecord")`).
pub(crate) fn extract_signature_return_type(sig: &str) -> Option<String> {
    let trimmed_sig = sig.trim();
    if trimmed_sig.contains("fn ") && trimmed_sig.contains("->") {
        return crate::rust_types::returned_type(trimmed_sig);
    }
    let is_go_sig = trimmed_sig.starts_with("func ");
    let is_py_sig = trimmed_sig.starts_with("def ") || trimmed_sig.contains(" def ");
    let raw_ret = if let Some(after_func) = trimmed_sig.strip_prefix("func ") {
        // Go: skip optional receiver `(...)`, then skip parameter list `(...)` to reach return type
        let mut rest = after_func.trim_start();
        if rest.starts_with('(') {
            let mut depth = 0usize;
            let mut end_idx = None;
            for (i, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            end_idx = Some(i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            rest = rest[end_idx? + 1..].trim_start();
        }
        let param_open = rest.find('(')?;
        let mut depth = 0usize;
        let mut param_close = None;
        for (i, ch) in rest[param_open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        param_close = Some(param_open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let after_params = rest[param_close? + 1..].trim();
        let after_params = after_params.split('{').next().unwrap_or(after_params).trim();
        if after_params.is_empty() {
            return None;
        }
        // Multi-return tuple `(*Server, error)` or named `(srv *Server, err error)` -> take first return type `Server`
        let unwrapped_tuple = after_params
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(after_params);
        let first_ret = unwrapped_tuple
            .split(',')
            .next()
            .unwrap_or(unwrapped_tuple)
            .trim();
        let ret_ty = first_ret.split_whitespace().last().unwrap_or(first_ret);
        // `[]*Block` and `map[string]*Block`: a value of these is used by its elements.
        let named = crate::parser::go_variable_type(ret_ty);
        if !named.is_empty() {
            return Some(named);
        }
        ret_ty
            .trim_start_matches('*')
            .trim_start_lit("[]")
            .trim()
    } else if let Some(declared) = crate::store::interface::kotlin_declared_return(trimmed_sig) {
        declared
    } else if let Some(paren_end) = trimmed_sig.rfind(')') {
        let after = trimmed_sig[paren_end + 1..].trim();
        if let Some(rest) = after.strip_prefix("->") {
            rest.trim()
        } else if let Some(rest) = after.strip_prefix(':') {
            rest.trim()
        } else {
            return None;
        }
    } else {
        return None;
    };

    let cut = raw_ret
        .split(['{', ';'])
        .next()
        .unwrap_or(raw_ret)
        .split(" where ")
        .next()
        .unwrap_or(raw_ret)
        .trim()
        .trim_end_matches(':')
        .trim();

    let mut cur = cut;
    for _ in 0..5 {
        let trimmed = cur.trim();
        let trimmed = trimmed
            .trim_start_matches('&')
            .trim_start();
        let trimmed = if trimmed.starts_with('\'') {
            trimmed
                .split_once(char::is_whitespace)
                .map(|(_, r)| r.trim_start())
                .unwrap_or(trimmed)
        } else {
            trimmed
        };
        let trimmed = trimmed.strip_prefix("mut ").unwrap_or(trimmed).trim();

        // Unwrap generic containers: Result<T, E>, Option<T>, Arc<T>, Box<T>, Rc<T>, Promise<T>, Optional<T>, Cow<'a, T>
        let trimmed = if is_py_sig { trimmed.trim_matches(['"', '\'']) } else { trimmed };
        let (open, close) = if is_py_sig { ('[', ']') } else { ('<', '>') };
        if let Some(lt) = trimmed.find(open) {
            let outer = trimmed[..lt].trim().rsplit_cc().next().unwrap_or("");
            // `Ref<'_, T>`: other languages have a `Ref<T>` of their own.
            let has_lifetime = trimmed[lt + 1..].trim_start().starts_with('\'');
            // Python: a method is never called on the generator itself, but on what a fixture or
            // a context manager declared this way yields.
            let yields = is_py_sig && matches!(outer, "Generator" | "Iterator" | "AsyncGenerator" | "AsyncIterator");
            if yields || (outer == "Ref" && has_lifetime) || matches!(
                outer,
                "Result"
                    | "Option"
                    | "Arc"
                    | "Rc"
                    | "Box"
                    | "Pin"
                    | "MutexGuard"
                    | "RwLockReadGuard"
                    | "RwLockWriteGuard"
                    | "RefMut"
                    | "Promise"
                    | "Optional"
                    | "Cow"
            ) {
                if let Some(gt) = trimmed.rfind(close) {
                    let inner = &trimmed[lt + 1..gt];
                    // Split top-level comma (respecting nested `<...>`)
                    let mut depth = 0usize;
                    let mut comma_pos = None;
                    for (idx, ch) in inner.char_indices() {
                        match ch {
                            '<' | '(' | '[' => depth += 1,
                            '>' | ')' | ']' => depth = depth.saturating_sub(1),
                            ',' if depth == 0 => {
                                comma_pos = Some(idx);
                                break;
                            }
                            _ => {}
                        }
                    }
                    cur = if has_lifetime {
                        comma_pos
                            .map(|p| inner[p + 1..].trim())
                            .unwrap_or(inner.trim())
                    } else {
                        comma_pos
                            .map(|p| inner[..p].trim())
                            .unwrap_or(inner.trim())
                    };
                    continue;
                }
            }
        }
        cur = trimmed;
        break;
    }

    // Handle TS union `ItemRecord | undefined | null`
    let first_union = cur.split('|').next().unwrap_or(cur).trim();
    let no_generics = first_union
        .split(['<', '['])
        .next()
        .unwrap_or(first_union)
        .trim();
    let leaf = no_generics
        .rsplit_cc()
        .next()
        .unwrap_or(no_generics)
        .rsplit('.')
        .next()
        .unwrap_or(no_generics)
        .trim();

    if let Some(open) = if is_go_sig || is_py_sig { None } else { given_type(trimmed_sig, leaf) } {
        return Some(open);
    }
    let valid_first = leaf
        .chars()
        .next()
        .map(|c| {
            c.is_ascii_uppercase() || (is_go_sig && (c.is_ascii_lowercase() || c == '_'))
        })
        .unwrap_or(false);
    if leaf.len() < 2
        || !valid_first
        || !leaf.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    if is_go_sig
        && matches!(
            leaf,
            "any"
                | "bool"
                | "byte"
                | "comparable"
                | "complex64"
                | "complex128"
                | "error"
                | "float32"
                | "float64"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "rune"
                | "string"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
        )
    {
        return None;
    }
    if matches!(
        leaf,
        "String"
            | "Vec"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "Result"
            | "Option"
            | "Box"
            | "Arc"
            | "Rc"
            | "Path"
            | "PathBuf"
            | "Duration"
            | "Instant"
            | "Bool"
            | "Boolean"
            | "Number"
            | "Object"
            | "Promise"
            | "Array"
            | "Record"
            | "Any"
            | "Void"
            | "None"
            | "Unknown"
            | "Never"
            | "Error"
    ) {
        return None;
    }
    Some(leaf.to_string())
}

/// `true` unless the `@destr:` payload is an array element (`[]<name><-<fn>`) whose source hook the
/// current file does not declare (or that has no recorded hook).
pub(super) fn destr_value_ref_allowed(payload: &str, file_declares: impl Fn(&str) -> bool) -> bool {
    let (key, hint) = split_destr_tag(payload);
    if !key.starts_with(crate::parser::TS_ARRAY_ELEM_MARK) {
        return true;
    }
    hint.is_some_and(file_declares)
}

/// Declarations named by a key destructured from a SAME-FILE factory call. `names` is the key first,
/// then the local name (`{ wrapper: EditorWrapper } = createWrapper()` returns `EditorWrapper`).
/// - The factory `hint` is a function of this file: only declarations INSIDE its body count, so
///   `const { Example } = await setupForm()` picks the `Example` declared in `setupForm`, not one of
///   14 same-named helpers elsewhere in the file (at most 3 hits).
/// - The factory is called but is neither a symbol of this file nor imported (a parse error dropped
///   it): a single same-file top-level declaration of that name is what it returns.
pub(super) fn same_file_factory_hits<'a>(
    file_id: i64,
    names: &[&str],
    hint: Option<&str>,
    hint_known_elsewhere: bool,
    src_sym_id: Option<i64>,
    syms_by_file_name: &SymsByFileName<'a>,
    nested_by_file: &SymsByFile<'a>,
) -> Vec<&'a ResolverSymbol> {
    let Some(h) = hint else {
        return Vec::new();
    };
    // A test file indexes the factory's local `Wrapper` as the non-escaping `@nested`
    // `createWrapper::Wrapper`, which only this rule reaches.
    if let Some(nested) = nested_by_file.get(&file_id) {
        for name in names {
            let hits: Vec<&ResolverSymbol> = nested
                .iter()
                .copied()
                .filter(|s| {
                    s.name() == *name
                        && Some(s.id) != src_sym_id
                        && s.qualified_name().strip_suffix(*name).and_then(|o| o.strip_suffix("::")) == Some(h)
                })
                .collect();
            if hits.len() == 1 {
                return hits;
            }
        }
    }
    let decl = |s: &&ResolverSymbol| {
        matches!(s.kind, SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant)
            && Some(s.id) != src_sym_id
    };
    let factories: Vec<&ResolverSymbol> = syms_by_file_name
        .get(&(file_id, h))
        .map(|l| l.iter().copied().filter(|s| s.kind == SymbolKind::Function).collect())
        .unwrap_or_default();
    for name in names {
        if !factories.is_empty() {
            let hits: Vec<&ResolverSymbol> = syms_by_file_name
                .get(&(file_id, *name))
                .map(|l| {
                    l.iter()
                        .copied()
                        .filter(decl)
                        .filter(|s| {
                            factories.iter().any(|f| {
                                f.id != s.id && s.start_line > f.start_line && s.end_line <= f.end_line
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !hits.is_empty() && hits.len() <= 3 {
                return hits;
            }
        } else if !hint_known_elsewhere {
            let hits: Vec<&ResolverSymbol> = syms_by_file_name
                .get(&(file_id, *name))
                .map(|l| {
                    l.iter()
                        .copied()
                        .filter(decl)
                        .filter(|s| !s.qualified_name().contains("::"))
                        .collect()
                })
                .unwrap_or_default();
            if hits.len() == 1 {
                return hits;
            }
        }
    }
    Vec::new()
}

/// Split the payload of a `@destr:` binding tag into the destructured key and, when recorded, the
/// plain function the value came from (`mutate<-useSave` -> (`mutate`, Some(`useSave`))).
pub(super) fn split_destr_tag(payload: &str) -> (&str, Option<&str>) {
    match payload.split_once("<-") {
        Some((k, h)) => (k, Some(h)),
        None => (payload, None),
    }
}
