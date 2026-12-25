//! JS, Python and Rust: the type of a value, step by step: `self.app.store()`.

use super::*;

impl<'c, 'a> Call<'c, 'a> {
    /// The type at the end of a path that the parser wrote down. Only when every step is proven.
    pub(super) fn path_type(&self, path: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        let &File { repo, src_file, .. } = self.file;
        let mut steps = path.split('.');
        let first = steps.next().filter(|first| !first.is_empty())?;
        let is_class = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase()) && repo.known_class_names.contains(name);
        let mut ty = match first.strip_suffix("()") {
            _ if first.starts_with('=') => first[1..].to_string(),
            None if matches!(first, "self" | "this" | "cls" | "Self") => owner?.to_string(),
            None => match self.lookup_recv_bind(first) {
                Some(bound) => self.bound_type(bound, owner, depth)?,
                None if is_class(first) => first.to_string(),
                None => self.imported_variable(first)?,
            },
            Some(name) => match name.rsplit_once("::") {
                Some((path, name)) => self.path_result(path, name, owner)?,
                // `Store()` in Python, `new Store()` in JS, `Id(4)` in Rust.
                None if is_class(name) => name.to_string(),
                // `let run = |x| -> Report { .. }`, not `let matcher = matcher("a").build();`
                None if src_file.language == Language::Rust => {
                    let closure = || self.bound_type(self.lookup_local_bind(name)?, owner, depth);
                    self.function_result(name).or_else(closure)?
                }
                // `Concrete = Model[int]` and `Concrete()`.
                None if name.starts_with(|c: char| c.is_ascii_uppercase()) && self.lookup_recv_bind(name).is_some_and(|ty| !ty.starts_with('@')) => {
                    self.lookup_recv_bind(name)?.to_string()
                }
                None if depth == 0 && self.lookup_local_bind(name).is_some() => return None,
                None => self.function_result(name)?,
            },
        };
        for step in steps {
            ty = self.step_type(&ty, step)?;
        }
        Some(ty)
    }

    /// `path_type`, or what the last step gives on any type that has it.
    pub(super) fn value_type(&self, path: &str, owner: Option<&str>) -> Option<(String, TySource)> {
        if let Some(ty) = self.path_type(path, owner, 1) {
            return Some((ty, TySource::Hierarchy));
        }
        let types = &self.file.recv_types;
        let is_rust = self.file.src_file.language == Language::Rust;
        let mut steps = path.rsplit('.').skip_while(|step| is_rust && step.strip_suffix("()").is_some_and(crate::parser::rust_step_keeps_type));
        let last = steps.next().filter(|_| steps.next().is_some())?;
        if is_rust && crate::rust_types::is_common_step(last.trim_end_matches("()")) || last.ends_with("(|)") {
            return None;
        }
        let given = last.strip_suffix("()").map_or_else(|| types.field(None, last), |name| types.ret(None, name));
        given.map(|(ty, src)| (ty.to_string(), src))
    }

    /// Rust: what `Shell::new()` or `shell::load()` gives.
    fn path_result(&self, path: &str, name: &str, owner: Option<&str>) -> Option<String> {
        let &File { repo, .. } = self.file;
        let last = path.rsplit("::").next()?;
        if last.starts_with(|c: char| c.is_ascii_lowercase()) {
            let in_module = |file: i64| {
                let path = repo.file_by_id.get(&file).map_or("", |file| file.path.as_str());
                let path = path.strip_suffix(".rs").unwrap_or(path);
                let path = path.strip_suffix("/mod").or_else(|| path.strip_suffix("/src/lib")).unwrap_or(path);
                path.rsplit('/').next().is_some_and(|name| name.replace('-', "_") == last)
            };
            return self.function_result_in(name, &in_module);
        }
        let class = if last == "Self" { owner? } else { last };
        let short = class.rsplit_cc().next().unwrap_or(class);
        // A function whose return type is not known makes one of its own type.
        self.step_type(class, &format!("{name}()"))
            .or_else(|| (!repo.fn_return_owner_conflicts.contains(&(short, name))).then(|| class.to_string()))
    }

    /// The type that the parser found for a variable, or the steps to it.
    fn bound_type(&self, bound: &'c str, owner: Option<&str>, depth: usize) -> Option<String> {
        let types = &self.file.recv_types;
        let sure = |found: Option<(&str, TySource)>| found.filter(|(_, src)| *src == TySource::Hierarchy).map(|(ty, _)| ty.to_string());
        if let Some(name) = bound.strip_prefix("@ret:") {
            return sure(types.ret(owner, name));
        }
        if let Some(name) = bound.strip_prefix("@field:") {
            return sure(types.field(owner, name));
        }
        if let Some(path) = bound.strip_prefix(crate::parser::VALUE_PATH) {
            return if depth < 4 { self.path_type(path, owner, depth + 1) } else { None };
        }
        (!bound.starts_with('@')).then(|| bound.to_string())
    }

    /// The type of a member of `class`: of the field `store`, or of what `store()` gives.
    fn step_type(&self, class: &str, step: &str) -> Option<String> {
        let &File { repo, src_file, ref recv_types, .. } = self.file;
        let &Repo { field_owner_conflicts, fn_return_owner_conflicts, .. } = repo;
        let short = class.rsplit_cc().next().unwrap_or(class);
        let sure = |(ty, src): (&str, TySource)| (src == TySource::Hierarchy).then(|| ty.to_string());
        let result = |name: &str| {
            let is_sure = !fn_return_owner_conflicts.contains(&(short, name));
            recv_types.ret(Some(class), name).filter(|_| is_sure).and_then(sure)
        };
        if let Some(name) = step.strip_suffix("(|)") {
            let items = self.items_of(class, name);
            let opened = crate::rust_types::given_to_closure(items.as_deref().unwrap_or(class), name);
            // `Option<Unit>` is a `Unit` here, unless a `Unit` has such a method itself.
            return opened.or_else(|| (!class.contains(['<', '(']) && !repo.syms_by_type_method.contains_key(&(short, name))).then(|| class.to_string()));
        }
        if class.contains('<') || class.starts_with('(') {
            return crate::rust_types::step(class, step.strip_suffix("()").unwrap_or(step));
        }
        // `impl Iterator for Parents { type Item = Ignore; }`
        if let Some(ty) = self.items_of(class, step.trim_end_matches("()")).and_then(|items| crate::rust_types::step(&items, step.trim_end_matches("()"))) {
            return Some(ty);
        }
        match step.strip_suffix("()") {
            Some(name) if src_file.language == Language::Rust && crate::parser::rust_step_keeps_type(name) => {
                let is_own = || repo.syms_by_type_method.contains_key(&(short, name)) && name != "clone";
                result(name).or_else(|| (!is_own()).then(|| class.to_string()))
            }
            Some(name) => result(name),
            // A property is a function to the parser.
            None if field_owner_conflicts.contains(&(short, step)) => None,
            None => recv_types.field(Some(class), step).and_then(sure).or_else(|| result(step)),
        }
    }

    /// Rust: what the iterator `class` gives, as `Iterator<Ignore`. `None` when `class` has its own `step()`.
    fn items_of(&self, class: &str, step: &str) -> Option<String> {
        let &File { repo, src_file, ref recv_types, .. } = self.file;
        if src_file.language != Language::Rust || class.contains(['<', '(']) || !repo.field_types_by_name.contains_key(crate::parser::RUST_ITEM) {
            return None;
        }
        let short = class.rsplit_cc().next().unwrap_or(class);
        let (item, src) = recv_types.field(Some(class), crate::parser::RUST_ITEM)?;
        let is_own = step != "next" && repo.syms_by_type_method.contains_key(&(short, step));
        (src == TySource::Hierarchy && !is_own).then(|| format!("Iterator<{item}"))
    }

    /// What a function gives that the file declares or imports.
    fn function_result(&self, name: &str) -> Option<String> {
        let &File { repo, file_id, file_imports, file_imp_binds, .. } = self.file;
        if repo.free_fn_return_types_by_name.get(name)?.iter().any(|(file, _)| file == file_id) {
            return self.function_result_in(name, &|file| file == *file_id);
        }
        let imported = file_imp_binds.and_then(|binds| binds.get(name)).map(|(file, _)| file);
        self.function_result_in(name, &|file| Some(file) == imported)
            .or_else(|| self.function_result_in(name, &|file| file_imports.is_some_and(|imports| imports.contains(&file))))
    }

    fn function_result_in(&self, name: &str, is_file: &dyn Fn(i64) -> bool) -> Option<String> {
        let returned = self.file.repo.free_fn_return_types_by_name.get(name)?;
        let mut types = returned.iter().filter(|(file, _)| is_file(*file)).map(|(_, ty)| *ty);
        let first = types.next()?;
        types.all(|ty| ty == first).then(|| first.to_string())
    }

    /// The type of a variable of another file: `import { app } from './app'`.
    fn imported_variable(&self, name: &str) -> Option<String> {
        let &File { repo, file_imp_binds, .. } = self.file;
        let (file, original) = file_imp_binds?.get(name)?;
        let ty = repo.module_bindings.get(&file)?.get(original?)?;
        (!ty.starts_with(['@', crate::parser::RECEIVER_PATH])).then(|| ty.to_string())
    }
}
