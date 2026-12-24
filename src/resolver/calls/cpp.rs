//! C and C++: what a file sees through its headers.

use super::*;

impl<'a> Call<'_, 'a> {
    /// The type whose member is called on a value of type `ty`. Follows `using` and `typedef`
    /// names and the `->` of a pointer class. No type for a member of the library, with whether it
    /// may be one of the repo after all.
    pub(super) fn cpp_object_type(&self, ty: String) -> Result<String, bool> {
        self.cpp_type_with(ty, self.callee_name.as_str(), self.recv_is_element)
    }

    /// The type of `block.header`, from the type of `block` and the fields it goes through.
    pub(super) fn cpp_chain_type(&self, chain: &str) -> Option<String> {
        let &File { repo, ref recv_types, .. } = self.file;
        let (first, fields) = chain.trim_start_lit("this.").split_once('.')?;
        let owner = self.owner_caller.rsplit_once_cc().map(|(class, _)| class);
        let mut ty = match self.lookup_recv_bind(first) {
            Some(bound) if bound.starts_with('@') => return None,
            Some(bound) => bound.to_string(),
            None => match recv_types.field(owner, first) {
                Some((ty, TySource::Hierarchy | TySource::Scoped)) => ty.to_string(),
                _ => self.cpp_header_global(first)?,
            },
        };
        for field in fields.split('.') {
            let class = self.cpp_type_with(ty, field, false).ok()?;
            let class = class.split('<').next()?.rsplit_cc().next()?;
            if repo.field_owner_conflicts.contains(&(class, field)) {
                return None;
            }
            ty = repo.field_type_by_owner.get(&(class, field))?.to_string();
        }
        Some(ty)
    }

    fn cpp_type_with(&self, mut ty: String, member: &str, element: bool) -> Result<String, bool> {
        let &Repo { field_type_by_owner, field_owner_conflicts, known_class_names, subclasses_by_base, .. } = self.file.repo;
        for _ in 0..4 {
            if let Some(standard) = ty.strip_prefix("std::") {
                let held = ty.split_once('<').and_then(|(_, t)| t.strip_suffix('>'));
                if let Some(held) = held.filter(|_| element) {
                    return Ok(held.to_string());
                }
                let standard = standard.split('<').next().unwrap_or(standard);
                // `e.what()` on a `std::exception` can run the one of a class of the repo.
                return Err(subclasses_by_base.contains_key(standard));
            }
            let outer = ty.split('<').next().unwrap_or(&ty);
            if is_cpp_pointer_class(outer) && !known_class_names.contains(outer) {
                // `ptr.reset()`, or a member of what `ptr` holds: the text does not say which.
                if is_cpp_pointer_member(member) {
                    return Err(true);
                }
                let held = ty.strip_prefix(outer).and_then(|t| t.strip_prefix('<')?.strip_suffix('>')).map(str::to_string);
                match held {
                    Some(held) => ty = held,
                    None => break,
                }
                continue;
            }
            let name = outer.rsplit_cc().next().unwrap_or(outer);
            if known_class_names.contains(name) || field_owner_conflicts.contains(&(name, "=")) {
                break;
            }
            match field_type_by_owner.get(&(name, "=")) {
                Some(&stands_for) => ty = stands_for.to_string(),
                None => break,
            }
        }
        Ok(ty)
    }

    /// The type of a variable that a header declares outside every function
    /// (`extern ArgsManager gArgs;`).
    pub(super) fn cpp_header_global(&self, name: &str) -> Option<String> {
        let &File { repo, header_globals, .. } = &self.file;
        if let Some(known) = header_globals.borrow().get(name) {
            return known.clone();
        }
        let ty = self.file.imports_by_path().into_iter().flatten().find_map(|header| {
            repo.module_bindings.get(header)?.get(name).filter(|ty| !ty.starts_with('@'))
        });
        let ty = ty.map(str::to_string);
        header_globals.borrow_mut().insert(name.to_string(), ty.clone());
        ty
    }

    /// The functions and types that the call can name: those the file declares or sees in its
    /// headers, and those a header declares and the source file of the same name defines
    /// (`policy.cpp` for `policy.h`). In path order.
    pub(super) fn cpp_visible(&self) -> Vec<&'a ResolverSymbol> {
        let &Call { file, ref callee_name, src_sym_id, .. } = self;
        let &File { repo, file_id, file_imports, .. } = file;
        let &Repo { file_by_id, syms_by_name, includes, path_rank, .. } = repo;
        let sees = |id: &i64| id == file_id || file_imports.is_some_and(|set| set.contains(id));
        let stem = |id: &i64| file_by_id.get(id).and_then(|f| Path::new(&f.path).file_stem());
        let mut hits: Vec<&ResolverSymbol> = syms_by_name
            .get(callee_name.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                matches!(s.kind, SymbolKind::Function | SymbolKind::Class | SymbolKind::Struct)
                    && !s.is_nested_local()
                    && Some(s.id) != src_sym_id
                    && file_by_id.get(&s.file_id).is_some_and(|f| f.language.is_c())
                    && (sees(&s.file_id)
                        || s.exported
                            && includes.get(&s.file_id).into_iter().flatten().any(|header| {
                                sees(header) && stem(header) == stem(&s.file_id)
                            }))
            })
            .collect();
        hits.sort_by_key(|s| path_rank.get(&s.file_id).copied());
        hits
    }

    /// C++ overloads: those that take as many arguments as the call has, else those with default
    /// arguments, which are not known where a function is defined apart from its header.
    pub(super) fn cpp_overloads(&self, hits: &mut Vec<&'a ResolverSymbol>) {
        let Some(count) = self.arg_count else { return };
        hits.retain(|s| s.matches_arity(count));
        if hits.iter().any(|s| s.takes_exactly(count)) {
            hits.retain(|s| s.takes_exactly(count));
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
            made.truncate(if made.len() > 3 { 0 } else { 3 });
            found.resolved.extend(made.into_iter().map(|m| (m, weight, reason)));
        }
    }
}

/// `fmt::format()`: a function of a namespace. `None` when the receiver is a type, else what ends
/// the search, if it found no link.
pub(super) fn on_cpp_namespace<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) -> Option<Option<CallResult>> {
    let &Repo { syms_by_name, file_by_id, known_class_names, field_type_by_owner, .. } = cx.file.repo;
    if !cx.recv_is_scope {
        return None;
    }
    let written = receiver.recv_raw.trim_start_lit("::");
    let tail = written.rsplit_cc().next().unwrap_or(written);
    // `namespace fs = std::filesystem;`
    let scope = field_type_by_owner.get(&(tail, "=")).copied().unwrap_or(written);
    if scope == "std" || scope.starts_with("std::") {
        return Some(Some(CallResult::Outside));
    }
    let last = scope.rsplit_cc().next().unwrap_or(scope);
    if known_class_names.contains(last) || !last.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
        return None;
    }
    let callee = cx.callee_name.as_str();
    let inside = |s: &ResolverSymbol| {
        s.qualified_name().strip_suffix(callee).and_then(|q| q.strip_suffix("::")).is_some_and(|ns| {
            ns.strip_suffix(scope).is_some_and(|outer| outer.is_empty() || outer.ends_with("::"))
        })
    };
    let seen = cx.cpp_visible();
    let mut hits: Vec<&ResolverSymbol> = seen.iter().copied().filter(|s| inside(s)).collect();
    if hits.is_empty() {
        // The namespace is opened by a macro (`FMT_BEGIN_NAMESPACE`), so the names lack it.
        hits = seen.into_iter().filter(|s| s.qualified_name() == callee).collect();
    }
    let mut how = (0.85, "imported_file");
    if hits.is_empty() {
        how = (0.55, "unique_global");
        hits = syms_by_name.get(callee).into_iter().flatten().copied().filter(|s| {
            s.kind == SymbolKind::Function && s.exported && inside(s)
                && file_by_id.get(&s.file_id).is_some_and(|f| f.language.is_c())
        }).collect();
    }
    if hits.is_empty() {
        return Some(Some(CallResult::OutsideGuess));
    }
    cx.cpp_overloads(&mut hits);
    if hits.is_empty() || hits.len() > 3 {
        return Some(Some(CallResult::UnclearType));
    }
    found.resolved.extend(hits.into_iter().map(|s| (s, how.0, how.1)));
    Some(None)
}
