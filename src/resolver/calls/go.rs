//! Go: the type of a value, field by field and call by call.

use super::*;
use crate::parser::{go_type_leaf, GO_VALUE};

impl<'c, 'a> Call<'c, 'a> {
    /// The type of `tt.policy` or `routes[].handler` where the call is: from the variable, or from
    /// one of a package.
    pub(super) fn go_path_type(&self, path: &str, owner: Option<&str>) -> Option<(String, TySource)> {
        let &File { repo, file_id, .. } = self.file;
        let mut steps = path.split_inclusive('.').flat_map(|step| {
            let step = step.trim_end_matches('.');
            let list = step.strip_suffix("[]");
            [Some(list.unwrap_or(step)), list.map(|_| "[]")].into_iter().flatten()
        });
        let first = steps.next()?;
        let mut steps = steps.peekable();
        let ty = match self.lookup_recv_bind(first) {
            Some(bound) => {
                let next = steps.peek().copied().unwrap_or(self.callee_name.as_str());
                self.go_bound_type(bound, owner, next)?
            }
            None => {
                let files = repo.go_pkg_import_bindings.get(file_id)?.get(first)?;
                let var = steps.next()?;
                let ty = files.iter().find_map(|file| repo.module_bindings.get(file)?.get(var)).filter(|ty| !ty.starts_with('@'))?;
                (go_type_leaf(ty).to_string(), TySource::Hierarchy)
            }
        };
        self.go_walk(ty, steps, self.callee_name.as_str())
    }

    /// The type `caddyhttp/Handler` where the call is: its class, or `Err` when it is one of a library.
    /// Without a package, the one class of that name.
    pub(super) fn go_class(&self, ty: &str) -> Result<Option<&'a ResolverSymbol>, ()> {
        let &File { repo, file_id, .. } = self.file;
        let name = go_type_leaf(ty);
        let is_type = |s: &ResolverSymbol| repo.is_class_like(s) || s.kind == SymbolKind::TypeAlias;
        let is_go = |s: &&ResolverSymbol| is_type(s) && repo.file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Go);
        let mut classes: Vec<&ResolverSymbol> = repo.syms_by_name.get(name).into_iter().flatten().copied().filter(is_go).collect();
        if let Some((package, _)) = ty.split_once('/') {
            match repo.go_pkg_import_bindings.get(file_id).and_then(|m| m.get(package)) {
                Some(files) => classes.retain(|class| files.contains(&class.file_id)),
                None if !classes.is_empty() && repo.go_external_pkg_bindings.get(file_id).is_some_and(|m| m.contains(package)) => return Err(()),
                None => {}
            }
        }
        // One of another package's tests is not to be seen here.
        let folder = parent_dir(&self.file.src_file.path);
        classes.retain(|class| repo.file_by_id.get(&class.file_id).is_none_or(|f| !f.is_test || parent_dir(&f.path) == folder));
        // `type Kind uint8` has methods too, but no class symbol: the rules by name find them.
        Ok(if let [class] = classes.as_slice() { Some(*class).filter(|class| repo.is_class_like(class)) } else { None })
    }

    /// The type that the parser found for a variable, or the steps to it (`go_value`). `next` is the member
    /// that the code asks it for.
    pub(super) fn go_bound_type(&self, bound: &str, owner: Option<&str>, next: &str) -> Option<(String, TySource)> {
        let types = &self.file.recv_types;
        let own = |(ty, src): (&str, TySource)| (ty.to_string(), src);
        if let Some(name) = bound.strip_prefix("@ret:") {
            return self.go_result(name, owner);
        }
        if let Some(name) = bound.strip_prefix("@field:") {
            return types.field(owner, name).map(own);
        }
        let Some(value) = bound.strip_prefix(GO_VALUE) else {
            return (!bound.starts_with('@')).then(|| (bound.to_string(), TySource::Hierarchy));
        };
        // A step of which nothing is known, `iterator.Next()` of an interface: what a member of that name
        // gives elsewhere. Not after a start of which nothing is known: `time.Now().Add(..)`.
        let by_name = || {
            let last = value.rsplit('.').next()?;
            let ty = last.strip_suffix("()").map_or_else(|| types.field(None, last), |name| types.ret(None, name));
            ty.map(own)
        };
        let mut steps = value.split('.');
        let first = steps.next()?;
        let ty = match (first.strip_suffix("()"), first.strip_prefix('?')) {
            (Some(name), _) => self.go_result(name, owner),
            (_, Some(name)) => types.field(owner, name).map(own),
            _ => Some((first.to_string(), TySource::Hierarchy)),
        };
        let ty = ty?;
        self.go_walk(ty, steps, next).or_else(by_name)
    }

    /// What `Open()` gives, or `store.Open()` as `store/Open`.
    fn go_result(&self, name: &str, owner: Option<&str>) -> Option<(String, TySource)> {
        let (package, name) = name.split_once('/').map_or((None, name), |(package, name)| (Some(package), name));
        let of_package = self.go_result_of(self.file.repo.free_fn_return_types_by_name, package, name);
        // `*DB` of `tsdb.Open()` is `tsdb/DB`.
        let of_package = of_package.map(|ty| match package.map(|package| format!("{package}/{ty}")) {
            Some(full) if matches!(self.go_class(&full), Ok(Some(_))) => full,
            _ => ty,
        });
        of_package.map(|ty| (ty, TySource::Hierarchy))
            .or_else(|| self.file.recv_types.ret(owner, name).map(|(ty, src)| (ty.to_string(), src)))
    }

    /// The one type that the functions of that name in `package` give, or in the own package.
    fn go_result_of(&self, results: &HashMap<&str, Vec<(i64, &str)>>, package: Option<&str>, name: &str) -> Option<String> {
        let &File { repo, src_file, file_id, file_imports, .. } = self.file;
        let results = results.get(name)?;
        let folder = parent_dir(&src_file.path);
        let is_own = |file: &i64| {
            file == file_id
                || file_imports.is_some_and(|imports| imports.contains(file))
                    && repo.file_by_id.get(file).is_some_and(|file| parent_dir(&file.path) == folder)
        };
        let files = match package {
            Some(package) => Some(repo.go_pkg_import_bindings.get(file_id)?.get(package)?),
            None => None,
        };
        let mut types = results.iter().filter(|(file, _)| files.map_or_else(|| is_own(file), |files| files.contains(file))).map(|(_, ty)| *ty);
        let first = types.next()?;
        types.all(|ty| ty == first).then(|| first.to_string())
    }

    fn go_walk<'p>(&self, start: (String, TySource), steps: impl Iterator<Item = &'p str>, next: &str) -> Option<(String, TySource)> {
        let (mut ty, src) = start;
        let mut steps = steps.peekable();
        while let Some(step) = steps.next() {
            let class = go_type_leaf(&ty);
            ty = match step.strip_suffix("()") {
                _ if step == "[]" => self.go_element(class, steps.peek().copied().unwrap_or(next)).to_string(),
                Some(name) => {
                    if self.file.repo.fn_return_owner_conflicts.contains(&(class, name)) {
                        ty = self.go_result_of(self.file.repo.fn_return_types_by_name, None, name)?;
                        continue;
                    }
                    let given = self.file.recv_types.ret(Some(class), name);
                    given.filter(|(_, src)| *src == TySource::Hierarchy)?.0.to_string()
                }
                None => self.go_field(class, step, 0)?,
            };
        }
        Some((ty, src))
    }

    /// The type of a field, also of one without a name (`tt.Base`), or of one of its fields (`tt.Base.x`
    /// is `tt.x` too).
    fn go_field(&self, class: &str, name: &str, depth: usize) -> Option<String> {
        let &File { repo, src_file, file_imports, ref recv_types, .. } = self.file;
        let &Repo { file_by_id, syms_by_name, field_owner_conflicts, go_fields, .. } = repo;
        let supertypes_by_class = self.file.supertypes_by_class;
        let embedded = || {
            let short = |above: &&&str| above.rsplit('.').next().unwrap_or(above).to_string();
            let above = || supertypes_by_class.get(class).into_iter().flatten();
            let of_embedded = || above().filter(|_| depth < 4).find_map(|above| self.go_field(&short(&above), name, depth + 1));
            above().find(|above| short(above) == name).map(|above| above.to_string()).or_else(of_embedded)
        };
        if !field_owner_conflicts.contains(&(class, name)) {
            let field = recv_types.field(Some(class), name).filter(|(_, src)| *src == TySource::Hierarchy);
            return field.map(|(ty, _)| ty.to_string()).or_else(embedded);
        }
        // Several structs of that name: the one of this package, or of an imported one.
        let structs = || syms_by_name.get(class).into_iter().flatten().filter(|s| s.kind == SymbolKind::Struct);
        let folder = |file: &i64| file_by_id.get(file).map(|f| parent_dir(&f.path));
        let here = |s: &&&ResolverSymbol| folder(&s.file_id) == Some(parent_dir(&src_file.path));
        let seen = |s: &&&ResolverSymbol| file_imports.is_some_and(|imports| imports.contains(&s.file_id));
        let of = if structs().any(|s| here(&s)) { structs().filter(here).collect::<Vec<_>>() } else { structs().filter(seen).collect() };
        let types = go_fields.get(&(class, name)).into_iter().flatten().filter(|(file, _)| of.iter().any(|s| s.file_id == *file));
        let mut types: Vec<&str> = types.map(|(_, ty)| *ty).collect();
        types.dedup();
        match types.as_slice() {
            [ty] => Some(ty.to_string()),
            _ => None,
        }
    }

    /// The type of an element of `class`, a named slice, array or map (`type RouteList []Route`). A type
    /// with no element entry is already the element's: a `[]Segment` field or local is bound as
    /// `Segment`. So is a `[]labels.Labels` one (`type Labels []Label`): when the element is a repo
    /// struct that can't have the member `next` (it embeds nothing) and the bound type has it, the
    /// binding already named the element. An interface or library element may have it.
    pub(super) fn go_element<'t>(&self, class: &'t str, next: &str) -> &'t str
    where
        'a: 't,
    {
        let &Repo { field_type_by_owner, syms_by_type_method, syms_by_name, .. } = self.file.repo;
        let supertypes_by_class = self.file.supertypes_by_class;
        let member = next.trim_end_matches("()");
        let has = |ty: &str| syms_by_type_method.contains_key(&(ty, member)) || field_type_by_owner.contains_key(&(ty, member));
        let plain_struct = |ty: &str| {
            !supertypes_by_class.contains_key(ty)
                && syms_by_name.get(ty).is_some_and(|v| {
                    let mut types = v.iter().filter(|s| self.file.repo.is_class_like(s) || s.kind == SymbolKind::Interface).peekable();
                    types.peek().is_some() && types.all(|s| s.kind == SymbolKind::Struct)
                })
        };
        match field_type_by_owner.get(&(class, "[]")) {
            Some(element) if has(element) || !has(class) || !plain_struct(element) => element,
            _ => class,
        }
    }
}
