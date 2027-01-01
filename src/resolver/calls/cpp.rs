//! C and C++: what a file sees through its headers.

use super::*;

/// More functions that the arguments leave open say nothing about the one that is called.
const MOST_OVERLOADS: usize = 16;
pub(super) const MOST_CONSTRUCTORS: usize = 6;

/// What `emplace` gives on a map or a set: `first` is an iterator, `second` no object.
const INSERTED: &str = "std::inserted<";

/// `CBlock` of `std::vector<CBlock>`.
fn cpp_held(ty: &str) -> Option<&str> {
    ty.split_once('<')?.1.strip_suffix('>')
}

impl<'a> Repo<'a> {
    /// C++: the class that has the member.
    pub(super) fn cpp_owner(&self, member: &ResolverSymbol) -> Option<i64> {
        let inside = || Some(self.sym_by_file_qname.get(&(member.file_id, member.qualified_name().rsplit_once_cc()?.0))?.id);
        self.cpp_class_of.get(&member.id).copied().flatten().or_else(inside)
    }

    /// C++: the members of one name without those that override another one of them. A name guess that
    /// means `Shape::area` finds `Circle::area` below it too.
    pub(super) fn without_cpp_overrides(&self, src_file: &FileRecord, members: &mut Vec<&'a ResolverSymbol>) {
        if !src_file.language.is_c() || !(2..=8).contains(&members.len()) {
            return;
        }
        let owners: Vec<Option<i64>> = members.iter().map(|member| self.cpp_owner(member)).collect();
        let is_below_another = |class: i64| {
            let mut above = vec![class];
            let mut at = 0;
            while let Some(class) = above.get(at) {
                at += 1;
                for &base in self.resolved_bases_by_sym_id.get(class).into_iter().flatten() {
                    if owners.contains(&Some(base)) {
                        return true;
                    }
                    if !above.contains(&base) {
                        above.push(base);
                    }
                }
            }
            false
        };
        let mut owner = owners.iter();
        members.retain(|_| !owner.next().copied().flatten().is_some_and(is_below_another));
    }
}

impl<'a> Call<'_, 'a> {
    /// The type whose member is called on a value of type `ty`. Follows `using` and `typedef`
    /// names and the `->` of a pointer class. No type for a member of the library, with whether it
    /// may be one of the repo after all, or `None` for an element of a list that does not say.
    pub(super) fn cpp_object_type(&self, ty: String) -> Result<String, Option<bool>> {
        self.cpp_type_with(ty, self.callee_name.as_str(), self.recv_elements)
    }

    /// The type of a variable, or of a field that it leads to: `block.header`.
    pub(super) fn cpp_type_of(&self, value: &str, barrel_cache: &mut BarrelCache) -> Option<String> {
        self.cpp_type_on(self.line, value, barrel_cache)
    }

    /// The same for a value on another line, with `[]` behind it for each `[i]`. Another variable of
    /// that name may be nearer to the call.
    fn cpp_type_on(&self, line: usize, value: &str, barrel_cache: &mut BarrelCache) -> Option<String> {
        if let Some(list) = value.strip_suffix("[]") {
            return self.cpp_type_on(line, list, barrel_cache).and_then(|ty| self.cpp_element_type(ty, false));
        }
        let &File { repo, ref recv_types, .. } = self.file;
        let mut names = value.trim_start_lit("this.").split('.');
        let first = names.next()?;
        let owner = self.owner_caller.rsplit_once_cc().map(|(class, _)| class);
        let mut ty = match self.recv_bind_on(line, first) {
            Some(bound) => self.cpp_bound_type(bound, barrel_cache)?,
            None => match (self.cpp_test_field(first), recv_types.field(owner, first)) {
                (Some(ty), _) => ty,
                (_, Some((ty, TySource::Hierarchy | TySource::Scoped))) => ty.to_string(),
                _ => self.cpp_header_global(first, false)?,
            },
        };
        for field in names {
            if field == "second" && ty.starts_with("std::pair<") || field == "first" && ty.starts_with(INSERTED) {
                ty = cpp_held(&ty)?.to_string();
                continue;
            }
            let class = self.cpp_type_with(ty, field, 0).ok()?;
            let class = class.split('<').next()?.rsplit_cc().next()?;
            if repo.field_owner_conflicts.contains(&(class, field)) {
                return None;
            }
            // One of a base counts too.
            ty = recv_types.in_hierarchy(repo.field_type_by_owner, repo.field_owner_conflicts, None, class, field)?.0.to_string();
        }
        Some(ty)
    }

    /// The type of a local variable, from what the parser wrote down for it (see `cpp_auto_type`).
    pub(super) fn cpp_bound_type(&self, bound: &str, barrel_cache: &mut BarrelCache) -> Option<String> {
        let Some(from) = bound.strip_prefix('@') else { return Some(bound.to_string()) };
        let waiting = &self.file.waiting;
        if waiting.get() > 12 {
            self.file.is_cut.set(true);
            return None;
        }
        waiting.set(waiting.get() + 1);
        let ty = if let Some(of) = from.strip_prefix("each:") {
            self.cpp_bound_type(of, barrel_cache).and_then(|ty| self.cpp_element_type(ty, true))
        } else if let Some(pair) = from.strip_prefix("second:") {
            let pair = self.cpp_bound_type(pair, barrel_cache).map(|ty| self.cpp_alias_end(&ty).to_string());
            pair.filter(|ty| ty.starts_with("std::pair<")).and_then(|ty| Some(cpp_held(&ty)?.to_string()))
        } else if let Some(made) = from.strip_prefix("first:") {
            let made = self.cpp_bound_type(made, barrel_cache).filter(|ty| ty.starts_with(INSERTED));
            made.and_then(|ty| Some(cpp_held(&ty)?.to_string()))
        } else if let Some((list, own)) = from.strip_prefix("in:").and_then(|list| list.split_once(':')) {
            // `Coins::iterator it`: an element when `Coins` is a list of the library.
            self.cpp_element_type(list.to_string(), true).or_else(|| Some(own.to_string()))
        } else if let Some(value) = from.strip_prefix("of:") {
            value.split_once(':').and_then(|(line, value)| self.cpp_type_on(line.parse().ok()?, value, barrel_cache))
        } else {
            let made = from.strip_prefix("made:").and_then(|made| made.split_once(':'));
            let calls = made.map_or(Vec::new(), |(line, name)| self.file.calls_on_line(line.parse().unwrap_or(0), name));
            // `auto a = x.make(); auto b = y.make();`: the type is known if both give the same.
            let mut types = calls.into_iter().map(|number| self.type_of_call(number, barrel_cache));
            let first = types.next().flatten();
            first.filter(|first| types.all(|ty| ty.as_ref() == Some(first)))
        };
        waiting.set(waiting.get() - 1);
        ty
    }

    /// What a `using` or `typedef` name stands for.
    fn cpp_alias_end<'t>(&'t self, mut ty: &'t str) -> &'t str {
        for _ in 0..4 {
            ty = self.file.cpp_name_for(ty).unwrap_or(ty);
        }
        ty
    }

    /// The type of the elements of a list of the standard library. What goes through a map gets pairs,
    /// `[]` and `at` the value.
    fn cpp_element_type(&self, ty: String, through: bool) -> Option<String> {
        let list = self.cpp_alias_end(&ty);
        let held = cpp_held(list.strip_prefix("std::")?)?;
        let is_map = through && list.split('<').next().is_some_and(|outer| outer.ends_with("map"));
        Some(if is_map { format!("std::pair<{held}>") } else { held.to_string() })
    }

    /// `blocks.back()`, `node.at(i)`, `rows.begin()`: what a list of the standard library holds. An
    /// iterator is what it stands on.
    pub(super) fn cpp_held_element(&self, barrel_cache: &mut BarrelCache) -> Option<String> {
        let callee = self.callee_name.as_str();
        let iterator = matches!(callee, "begin" | "cbegin" | "rbegin" | "end" | "find" | "lower_bound" | "upper_bound");
        let inserted = matches!(callee, "try_emplace" | "emplace" | "insert" | "insert_or_assign");
        if !(iterator || inserted || matches!(callee, "front" | "back" | "at" | "top")) || self.recv_is_scope || self.recv_elements > 0 {
            return None;
        }
        let list = match self.made_receiver {
            Some(made) => self.type_of_call(made, barrel_cache)?,
            None => self.cpp_type_of(self.receiver?.as_str(), barrel_cache)?,
        };
        if inserted {
            // An iterator and whether it is a new one. A vector gives the iterator alone.
            let outer = self.cpp_alias_end(&list).split('<').next()?;
            if !outer.ends_with("map") && !outer.ends_with("set") {
                return None;
            }
            return Some(format!("{INSERTED}{}>", self.cpp_element_type(list, true)?));
        }
        self.cpp_element_type(list, callee != "at")
    }

    /// The type of a library that the call makes: `QString("a")`, when the repo has nothing of that
    /// name.
    pub(super) fn cpp_library_result(&self) -> Option<String> {
        let name = self.callee_name.as_str();
        let free = self.receiver.is_none() || self.recv_is_scope;
        if let Some(given) = self.call_labels.and_then(|label| label.strip_prefix(crate::parser::CPP_GIVEN_TYPE)) {
            return Some(given.to_string());
        }
        // `memory_buffer()`, another name for a class, or a function that only a header declares.
        if free && self.file.cpp_name(name).is_some() {
            return Some(name.to_string());
        }
        if let Some(ty) = self.cpp_header_global(name, true).filter(|_| free) {
            return (ty != "std::function").then_some(ty);
        }
        (free && name.starts_with(|c: char| c.is_ascii_uppercase()) && !self.file.repo.syms_by_name.contains_key(name))
            .then(|| name.to_string())
    }

    /// The class of the method that makes the call, when the method is defined outside it.
    pub(super) fn cpp_class_outside(&self) -> Option<&'a ResolverSymbol> {
        let &Repo { sym_by_id, cpp_class_of, .. } = self.file.repo;
        sym_by_id.get(cpp_class_of.get(&self.src_sym_id?)?.as_ref()?).copied()
    }

    /// `DBTest` in `TEST_F(DBTest, Empty) {..}`: the code there is in a class below it.
    fn cpp_test_classes(&self) -> Vec<&'a ResolverSymbol> {
        let names = self.recv_bind_on(self.line, crate::parser::CPP_TEST_CLASSES).unwrap_or("");
        names.split(',').filter(|name| !name.is_empty()).filter_map(|name| self.cpp_class_named(name)).collect()
    }

    /// The type of a member that a test uses by its name.
    pub(super) fn cpp_test_field(&self, name: &str) -> Option<String> {
        let &File { repo, ref recv_types, .. } = self.file;
        let field = |class: &ResolverSymbol| {
            recv_types.in_hierarchy(repo.field_type_by_owner, repo.field_owner_conflicts, None, class.name(), name)
        };
        self.cpp_test_classes().into_iter().find_map(field).map(|(ty, _)| ty.to_string())
    }

    /// The class of the method that makes the call, and those around it.
    fn cpp_own_classes(&self) -> Vec<i64> {
        let &File { repo, file_id, .. } = self.file;
        let &Repo { sym_by_file_qname, .. } = repo;
        let mut classes: Vec<i64> = self.cpp_test_classes().iter().map(|class| class.id).collect();
        let (mut file, mut name) = (*file_id, self.owner_caller);
        if let Some(class) = self.cpp_class_outside() {
            classes.push(class.id);
            (file, name) = (class.file_id, class.qualified_name());
        }
        while let Some((outer, _)) = name.rsplit_once_cc() {
            classes.extend(sym_by_file_qname.get(&(file, outer)).filter(|c| repo.is_class_like(c)).map(|c| c.id));
            name = outer;
        }
        classes
    }

    /// `GetConsensus()` in a method: a member of its class, which hides a function of that name.
    pub(super) fn cpp_own_members(&self, found: &mut Found<'a>) {
        let &File { repo, .. } = self.file;
        let callee = self.callee_name.as_str();
        let mut classes = self.cpp_own_classes();
        // `Iterator(p + 1)` in the class `Iterator` builds one: that is a call of the class too.
        classes.retain(|id| repo.sym_by_id.get(id).is_none_or(|class| class.name() != callee));
        for &class in &classes {
            let own = repo.methods_by_class_id.get(&(class, callee)).cloned().unwrap_or_default();
            let rule = if own.is_empty() { (0.94, "inherited_self_method") } else { (0.96, "self_method") };
            let mut hits = if own.is_empty() { repo.resolve_method_in_base_ids(class, callee, |_| true) } else { own };
            self.cpp_overloads(&mut hits);
            hits.retain(|s| !self.leaves_out(s));
            if hits.iter().any(|s| Some(s.id) != self.src_sym_id) {
                hits.retain(|s| Some(s.id) != self.src_sym_id);
            } else if let Some(this) = hits.first() {
                return found.resolved.push((this, 0.95, "recursive"));
            }
            if !hits.is_empty() {
                hits.truncate(if hits.len() > MOST_OVERLOADS { 0 } else { MOST_OVERLOADS });
                return found.resolved.extend(hits.into_iter().map(|s| (s, rule.0, rule.1)));
            }
        }
        // A pure virtual member. A visible function of that name comes first: nothing says that the
        // class declares the member.
        if self.receiver.is_some() || self.cpp_visible().is_empty() {
            for class in classes.iter().filter_map(|id| repo.sym_by_id.get(id)) {
                in_implementations(self, class, found);
            }
        }
    }

    /// Whether a call without a receiver may name `s`, once the members of the class around the
    /// call were looked at: no member of another class, so `free(p)` is not `Arena::free`. The
    /// constructors of a class come with it.
    pub(super) fn cpp_names_bare(&self, s: &ResolverSymbol) -> bool {
        let caller = self.owner_caller.rsplit_cc().next().unwrap_or("");
        // `TEST_F(DBTest, Empty) { Put("a"); }` is in no class, but `Put` is one of `DBTest`.
        let in_test_macro = || caller.len() > 3 && caller.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_');
        // The value of a member, in the body of its class.
        let in_class_body = || self.caller_qname == "<module>" && s.file_id == *self.file.file_id;
        // The class of the call may be one that the index has not found.
        let same_class = || self.owner_caller.rsplit_once_cc().is_some_and(|(owner, _)| s.qualified_name().rsplit_once_cc().is_some_and(|(of, _)| of == owner));
        if is_cpp_constructor(s) {
            return false;
        }
        s.kind != SymbolKind::Method
            || self.file.repo.cpp_class_of.get(&s.id) == Some(&None)
            || in_test_macro()
            || in_class_body()
            || same_class()
    }

    fn cpp_type_with(&self, mut ty: String, member: &str, mut elements: usize) -> Result<String, Option<bool>> {
        let &Repo { subclasses_by_base, .. } = self.file.repo;
        let known_class_names = self.file.known_class_names;
        for _ in 0..5 {
            if let Some(standard) = ty.strip_prefix("std::") {
                let held = cpp_held(&ty);
                let name = standard.split('<').next().unwrap_or(standard);
                // `std::conditional_t<..>` and `std::remove_reference<..>::type` can be any type.
                if name == "type" || name.ends_with("_t") {
                    return Err(None);
                }
                if let Some(held) = held.filter(|_| elements > 0) {
                    // `std::vector<TxRef>`: what is called on one is a member of what it points to.
                    (ty, elements) = (held.to_string(), elements - 1);
                    continue;
                }
                // `e.what()` on a `std::exception` can run the one of a class of the repo.
                return Err((elements == 0).then(|| subclasses_by_base.contains_key(name)));
            }
            let outer = ty.split('<').next().unwrap_or(&ty);
            if is_cpp_pointer_class(outer) && !known_class_names.contains(outer) {
                // `ptr.reset()`, or a member of what `ptr` holds: the text does not say which.
                if is_cpp_pointer_member(member) {
                    return Err((elements == 0).then_some(true));
                }
                let held = ty.strip_prefix(outer).and_then(|t| t.strip_prefix('<')?.strip_suffix('>')).map(str::to_string);
                match held {
                    Some(held) => ty = held,
                    None => break,
                }
                continue;
            }
            let name = outer.rsplit_cc().next().unwrap_or(outer);
            match self.file.cpp_name_for(name) {
                Some(stands_for) => ty = stands_for.to_string(),
                None => break,
            }
        }
        Ok(ty)
    }

    /// The type of a variable that a header declares outside every function
    /// (`extern ArgsManager gArgs;`), or of what a function gives that a header or the file has.
    pub(super) fn cpp_header_global(&self, name: &str, called: bool) -> Option<String> {
        let &File { repo, header_globals, .. } = &self.file;
        if let Some(known) = header_globals.borrow().get(&called).and_then(|names| names.get(name)) {
            return known.clone();
        }
        let own = called.then(|| repo.cpp_global(*self.file.file_id, name, called)).flatten();
        let mut headers = self.file.imports_by_path().into_iter().flatten().filter_map(|file| repo.cpp_global(*file, name, called));
        // Two headers that say something else mean different ones of that name.
        let agreed = || headers.next().filter(|first| headers.all(|ty| ty == *first));
        let ty = own.or_else(agreed).filter(|ty| !ty.starts_with('@')).map(str::to_string);
        header_globals.borrow_mut().entry(called).or_default().insert(name.to_string(), ty.clone());
        ty
    }

    /// The functions and types that the call can name: those the file declares or sees in its
    /// headers, and those a header declares and the source file of the same name defines
    /// (`policy.cpp` for `policy.h`). In path order.
    pub(super) fn cpp_visible(&self) -> Vec<&'a ResolverSymbol> {
        self.cpp_visible_named(self.callee_name.as_str())
    }

    pub(super) fn cpp_visible_named(&self, name: &str) -> Vec<&'a ResolverSymbol> {
        let &Call { file, src_sym_id, .. } = self;
        let &File { repo, file_id, file_imports, .. } = file;
        let &Repo { file_by_id, syms_by_name, header_of_source, path_rank, cpp_class_of, .. } = repo;
        let sees = |id: &i64| id == file_id || file_imports.is_some_and(|set| set.contains(id));
        let mut hits: Vec<&ResolverSymbol> = syms_by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                (matches!(s.kind, SymbolKind::Function | SymbolKind::Class | SymbolKind::Struct) || cpp_class_of.get(&s.id) == Some(&None))
                    && !s.is_nested_local()
                    && Some(s.id) != src_sym_id
                    && file_by_id.get(&s.file_id).is_some_and(|f| f.language.is_c())
                    && (sees(&s.file_id)
                        || s.exported && header_of_source.get(&s.file_id).is_some_and(sees))
            })
            .collect();
        hits.sort_by_key(|s| path_rank.get(&s.file_id).copied());
        hits
    }

    /// The class of that name, from the headers of the file when there are several.
    pub(super) fn cpp_class_named(&self, name: &str) -> Option<&'a ResolverSymbol> {
        let &File { repo, file_imports, .. } = self.file;
        let of_name = repo.syms_by_name.get(name).into_iter().flatten().copied();
        let is_c = |c: &&ResolverSymbol| repo.file_by_id.get(&c.file_id).is_some_and(|f| f.language.is_c());
        let mut classes: Vec<&ResolverSymbol> = of_name.filter(|c| repo.is_class_like(c)).filter(is_c).collect();
        if classes.len() > 1 {
            classes.retain(|c| file_imports.is_some_and(|seen| seen.contains(&c.file_id)));
        }
        match classes.as_slice() {
            [class] => Some(*class),
            _ => None,
        }
    }

    /// C++ overloads: those that take as many arguments.
    pub(super) fn cpp_overloads(&self, hits: &mut Vec<&'a ResolverSymbol>) {
        let Some(count) = self.arg_count else { return };
        hits.retain(|s| s.matches_arity(count));
        // `Params()`: where a function has the name of a class, a call means the function.
        let is_class = |s: &&ResolverSymbol| matches!(s.kind, SymbolKind::Class | SymbolKind::Struct);
        if !hits.iter().all(is_class) {
            hits.retain(|s| !is_class(&s));
        }
    }

    /// `HexStr(bytes)` next to a `HexStr` of the file, or in one: a header may declare more of them.
    pub(super) fn cpp_other_overloads(&self, found: &mut Found<'a>) {
        let is_function = |s: &ResolverSymbol| s.kind == SymbolKind::Function || self.file.repo.cpp_class_of.get(&s.id) == Some(&None);
        let near = found.resolved.iter().find(|(s, _, rule)| matches!(*rule, "same_file" | "recursive") && is_function(s));
        let Some(&(near, _, rule)) = near.filter(|_| self.receiver.is_none()) else { return };
        let name = near.qualified_name();
        let mut others = self.cpp_visible();
        others.retain(|s| is_function(s) && s.qualified_name() == name && !found.resolved.iter().any(|(seen, ..)| seen.id == s.id));
        self.cpp_overloads(&mut others);
        // A `static` helper is there for the calls of its file. That is likely, not certain.
        let is_helper = rule == "same_file" && !near.exported;
        if !others.is_empty() && is_helper || found.resolved.len() + others.len() > MOST_OVERLOADS {
            found.overrides_left_out = true;
        } else {
            found.resolved.extend(others.into_iter().map(|s| (s, 0.85, "imported_file")));
        }
    }

    /// `CSHA1()` builds an object: the constructors of the classes that the call was linked to.
    pub(super) fn cpp_constructors(&self, found: &mut Found<'a>) {
        let &Repo { methods_by_class_id, .. } = self.file.repo;
        if self.receiver.is_some() && !self.recv_is_scope {
            return;
        }
        for i in 0..found.resolved.len() {
            let (class, weight, reason) = found.resolved[i];
            if !matches!(class.kind, SymbolKind::Class | SymbolKind::Struct) {
                continue;
            }
            let mut made: Vec<&ResolverSymbol> =
                methods_by_class_id.get(&(class.id, class.name())).cloned().unwrap_or_default();
            self.cpp_overloads(&mut made);
            if made.len() > MOST_CONSTRUCTORS {
                found.overrides_left_out = true;
                continue;
            }
            found.resolved.extend(made.into_iter().map(|m| (m, weight, reason)));
        }
    }
}

/// What `rng(seed)` in the list of a C++ constructor makes.
pub(super) enum CppInit {
    Base,
    /// A field that is an object. It is not sure when the value could be another object of the class,
    /// which is only copied.
    Object { class: String, is_sure: bool },
    /// A field that is a number, a pointer, a copy or of a type from outside.
    Value,
}

impl Call<'_, '_> {
    pub(super) fn cpp_init_class(&self, given: &str) -> CppInit {
        let &Repo { field_type_by_owner, .. } = self.file.repo;
        let supertypes_by_class = self.file.supertypes_by_class;
        let known_class_names = self.file.known_class_names;
        let name = self.callee_name.as_str();
        let class = self.owner_caller.rsplit_once_cc().map_or("", |(class, _)| class.rsplit_cc().next().unwrap_or(class));
        let mark = format!("{}{name}", crate::parser::CPP_CLASS_LIKE_FIELD);
        let mark = field_type_by_owner.get(&(class, mark.as_str())).copied();
        let ty = self.file.recv_types.field(Some(class), name).filter(|(_, from)| *from == TySource::Hierarchy);
        if mark.is_none() && ty.is_none() {
            // A base with a small letter looks like a field, whose type may be `int`.
            let is_base = |class: &str| supertypes_by_class.get(class).is_some_and(|bases| bases.contains(&name));
            let is_class_like = name.starts_with(|c: char| c.is_ascii_uppercase());
            return if is_class_like || is_base(class) { CppInit::Base } else { CppInit::Value };
        }
        let class_of = |ty: &str| {
            let known = |ty: &str| (known_class_names.contains(ty) && !ty.starts_with("std::")).then(|| ty.to_string());
            self.file.cpp_class_of_alias(ty).or_else(|| known(ty))
        };
        let made = ty.filter(|_| mark != Some(crate::parser::CPP_INIT_PLAIN)).and_then(|(ty, _)| class_of(ty));
        let Some(class) = made else { return CppInit::Value };
        match given.strip_prefix('=') {
            Some(ty) if ty.is_empty() || ty == class || class_of(ty).as_ref() == Some(&class) => CppInit::Value,
            other => CppInit::Object { class, is_sure: other.is_some() || !given.is_empty() },
        }
    }
}

pub(super) fn is_cpp_constructor(s: &ResolverSymbol) -> bool {
    let owner = s.qualified_name().rsplit_once_cc().map(|(owner, _)| owner.rsplit_cc().next().unwrap_or(owner));
    s.kind == SymbolKind::Method && owner == Some(s.name())
}

/// What the C++ `using`, `typedef` and `namespace` names of every file stand for.
#[derive(Default)]
pub(in crate::resolver) struct CppNames<'a>(HashMap<&'a str, Vec<(i64, &'a str)>>);

impl<'a> CppNames<'a> {
    pub(in crate::resolver) fn add(&mut self, file: i64, name: &'a str, ty: &'a str) {
        self.0.entry(name).or_default().push((file, ty));
    }

    /// What `name` stands for in a file: what the file itself says, else its headers, else any file.
    /// `Some(None)` when they do not agree. `using Conn = lib::Conn;` says only that the name is not
    /// from a file that this one does not see.
    pub(in crate::resolver) fn seen_from(&self, file: i64, headers: Option<&HashSet<i64>>, name: &str) -> Option<Option<&'a str>> {
        let all = self.0.get(name)?;
        let agreed = |is_near: &dyn Fn(i64) -> bool| {
            let near = || all.iter().filter(|(of, _)| is_near(*of)).map(|(_, ty)| *ty);
            let mut types = near().filter(|ty| *ty != name);
            let Some(first) = types.next() else { return near().next().map(Some) };
            let class = first.split('<').next().unwrap_or(first);
            // `Row<int>` and `Row<char>` are both a `Row`.
            Some(types.try_fold(first, |ty, other| {
                (ty == other).then_some(ty).or_else(|| (other.split('<').next() == Some(class)).then_some(class))
            }))
        };
        let own = agreed(&|of| of == file);
        if own.is_some_and(|ty| ty != Some(name)) {
            return own;
        }
        let in_header = agreed(&|of| headers.is_some_and(|seen| seen.contains(&of)));
        in_header.or(own).or_else(|| agreed(&|_| true))
    }
}

impl<'a> File<'_, 'a> {
    /// `Some(None)` for a name that stands for several types.
    pub(super) fn cpp_name(&self, name: &str) -> Option<Option<&'a str>> {
        let (&name, _) = self.repo.cpp_names.0.get_key_value(name)?;
        let look = || self.repo.cpp_names.seen_from(*self.file_id, self.file_imports, name).flatten();
        Some(*self.cpp_names.borrow_mut().entry(name).or_insert_with(look))
    }

    /// What a name stands for that is not the one of a class.
    fn cpp_name_for(&self, name: &str) -> Option<&'a str> {
        self.cpp_name(name)?.filter(|_| !self.known_class_names.contains(name))
    }
}

impl File<'_, '_> {
    /// `using Checker = SignatureChecker<Tx>;` for a class of the repo: `Checker checker(tx)` makes a
    /// `SignatureChecker`.
    pub(super) fn cpp_class_of_alias(&self, name: &str) -> Option<String> {
        if self.src_file.language != Language::Cpp {
            return None;
        }
        let mut ty = self.cpp_name_for(name)?;
        for _ in 0..4 {
            let class = ty.split('<').next().unwrap_or(ty);
            let class = class.rsplit_cc().next().unwrap_or(class);
            if self.known_class_names.contains(class) && !ty.starts_with("std::") {
                return Some(class.to_string());
            }
            ty = self.cpp_name_for(class)?;
        }
        None
    }
}

impl<'a> Repo<'a> {
    /// The type of a variable of a file, or of what a function gives when it is `called`. `@local`
    /// when the file has several of that name.
    fn cpp_global(&self, file: i64, name: &str, called: bool) -> Option<&'a str> {
        let names = self.module_bindings.get(&file)?;
        let defined = called.then(|| names.get(&format!("{name}()"))).flatten();
        defined.or_else(|| names.get(name))
    }

    /// The type that a call of `callee` gives.
    pub(super) fn cpp_returns(&self, callee: &'a ResolverSymbol) -> Option<&'a str> {
        let name = callee.name();
        if matches!(callee.kind, SymbolKind::Class | SymbolKind::Struct) {
            return Some(name);
        }
        let owner = callee.qualified_name().rsplit_once_cc().map(|(owner, _)| owner.rsplit_cc().next().unwrap_or(owner));
        if callee.kind != SymbolKind::Method || self.cpp_class_of.get(&callee.id) == Some(&None) {
            return self.cpp_global(callee.file_id, name, true).filter(|ty| !ty.starts_with('@'));
        }
        let owner = owner?;
        if owner == name {
            return Some(name);
        }
        let key = (owner, name);
        if self.field_owner_conflicts.contains(&key) {
            return None;
        }
        self.field_type_by_owner.get(&key).copied()
    }
}

/// `fmt::format()`: a function of a namespace. `None` when the receiver is a type, else what ends
/// the search, if it found no link.
pub(super) fn on_cpp_namespace<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) -> Option<Option<CallResult>> {
    if !cx.recv_is_scope {
        return None;
    }
    let written = receiver.recv_raw.trim_start_lit("::");
    let tail = written.rsplit_cc().next().unwrap_or(written);
    let &Repo { syms_by_name, file_by_id, cpp_class_of, .. } = cx.file.repo;
    let known_class_names = cx.file.known_class_names;
    let callee = cx.callee_name.as_str();
    let inside = |s: &ResolverSymbol, scope: &str| {
        s.qualified_name().strip_suffix(callee).and_then(|q| q.strip_suffix("::")).is_some_and(|ns| {
            // A macro may open the outer one: `fmt::detail::write()` is `detail::write` here.
            ns.strip_suffix(scope).or_else(|| scope.strip_suffix(ns)).is_some_and(|outer| outer.is_empty() || outer.ends_with("::"))
        })
    };
    let seen = cx.cpp_visible();
    // `namespace fs = std::filesystem;`. A namespace of that name comes first: `fs` may be another
    // name in a file that the call does not see.
    let is_namespace = seen.iter().any(|s| inside(s, written));
    if !is_namespace && cx.file.cpp_name(tail) == Some(None) {
        return None;
    }
    let alias = cx.file.cpp_name_for(tail).filter(|_| !is_namespace);
    let scope = alias.unwrap_or(written);
    if scope == "std" || scope.starts_with("std::") {
        // `namespace std { void swap(Row& a, Row& b); }`: a repo may add to the library.
        let mut added: Vec<&ResolverSymbol> = seen.into_iter().filter(|s| s.qualified_name().rsplit_once_cc() == Some((scope, callee))).collect();
        cx.cpp_overloads(&mut added);
        if added.is_empty() || added.len() > MOST_OVERLOADS {
            return Some(Some(CallResult::Outside));
        }
        found.resolved.extend(added.into_iter().map(|s| (s, 0.55, "unique_global")));
        return Some(None);
    }
    let last = scope.split('<').next().unwrap_or(scope).rsplit_cc().next().unwrap_or(scope);
    if known_class_names.contains(last) || !last.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
        return None;
    }
    let mut hits: Vec<&ResolverSymbol> = seen.iter().copied().filter(|s| inside(s, scope)).collect();
    if hits.is_empty() {
        // The namespace is opened by a macro (`FMT_BEGIN_NAMESPACE`), so the names lack it.
        hits = seen.into_iter().filter(|s| s.qualified_name() == callee).collect();
    }
    let mut how = (0.85, "imported_file");
    if hits.is_empty() {
        how = (0.55, "unique_global");
        hits = syms_by_name.get(callee).into_iter().flatten().copied().filter(|s| {
            (s.kind == SymbolKind::Function || cpp_class_of.get(&s.id) == Some(&None)) && s.exported && inside(s, scope)
                && file_by_id.get(&s.file_id).is_some_and(|f| f.language.is_c())
        }).collect();
    }
    if hits.is_empty() {
        return Some(Some(CallResult::OutsideGuess));
    }
    cx.cpp_overloads(&mut hits);
    if hits.is_empty() || hits.len() > MOST_OVERLOADS {
        return Some(Some(CallResult::UnclearType));
    }
    found.resolved.extend(hits.into_iter().map(|s| (s, how.0, how.1)));
    Some(None)
}
