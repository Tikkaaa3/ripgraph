//! JS, Python and Rust: the type of a value, step by step: `self.app.store()`.

use super::*;
use crate::parser::GIVEN_TYPE;

/// `App` for `create<T extends App>(): T` when the call does not name a type.
fn given_or_bound(ty: String) -> Option<String> {
    match ty.strip_prefix(GIVEN_TYPE) {
        Some(open) => open.get(1..).filter(|bound| !bound.is_empty()).map(str::to_string),
        None => Some(ty),
    }
}

impl<'c, 'a> Call<'c, 'a> {
    /// The type at the end of a path that the parser wrote down. Only when every step is proven.
    pub(super) fn path_type(&self, path: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        let &File { src_file, .. } = self.file;
        let mut steps = path.split('.').peekable();
        let first = steps.next().filter(|first| !first.is_empty())?;
        let is_class = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase()) && self.file.known_class_names.contains(name);
        let mut ty = match first.strip_suffix("()") {
            _ if first.starts_with('=') && src_file.language == Language::Rust => self.file.repo.open_bounds(&first[1..]),
            _ if first.starts_with('=') => first[1..].to_string(),
            None if matches!(first, "self" | "this" | "cls" | "Self") => owner?.to_string(),
            None => match self.lookup_recv_bind(first) {
                Some(bound) => self.bound_type(bound, owner, depth)?,
                None if is_class(first) => first.to_string(),
                None => match self.imported_module(first).or_else(|| self.imported_package(first, &mut steps)) {
                    Some(mut module) => {
                        while let Some(inner) = steps.peek().and_then(|step| self.inner_module(module, step)) {
                            module = inner;
                            steps.next();
                        }
                        self.module_member(module, steps.next()?)?
                    }
                    None => self.imported_variable(first)?,
                },
            },
            Some(name) => match name.rsplit_once("::") {
                Some((path, name)) => self.path_result(path, name, owner)?,
                // `Store()` in Python, `new Store()` in JS, `Id(4)` in Rust.
                None if is_class(name) => name.to_string(),
                // `let run = |x| -> Report { .. }`, not `let matcher = matcher("a").build();`
                None if src_file.language == Language::Rust => {
                    let closure = || self.bound_type(self.plain_bind(self.lookup_local_bind(name)?), owner, depth);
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
            ty = match (ty.strip_prefix(GIVEN_TYPE), step.strip_prefix('@')) {
                (Some(open), Some(given)) => match given.strip_prefix(':') {
                    None => given.to_string(),
                    Some(class) if open.starts_with('=') => class.to_string(),
                    Some(_) => ty,
                },
                (None, Some(_)) => ty,
                (_, None) => self.step_type(&given_or_bound(ty)?, step, depth)?,
            };
        }
        given_or_bound(ty)
    }

    /// JS: `mixers[0]` has the type written for `mixers: Mixer[]`. For `mixer[name]` it is one of a
    /// member, so this is not proven.
    pub(super) fn element_type(&self, (list, src): (String, TySource)) -> Option<(String, TySource)> {
        let is_list = list.ends_with("Array") || matches!(list.as_str(), "Map" | "Set" | "WeakMap" | "Object" | "Record" | "Promise");
        let is_repo = self.file.known_class_names.contains(list.as_str());
        (!is_list).then(|| (list, if is_repo && src == TySource::Hierarchy { TySource::Scoped } else { src }))
    }

    /// `path_type`, or what the last step gives on any type that has it.
    pub(super) fn value_type(&self, path: &str, owner: Option<&str>) -> Option<(String, TySource)> {
        if let Some(list) = path.strip_suffix(".[]").filter(|_| self.file.src_file.language.is_js()) {
            return self.element_type(self.value_type(list, owner)?);
        }
        let types = &self.file.recv_types;
        if self.file.src_file.language == Language::Kotlin {
            let proven = self.kotlin_path_type(path, owner, 0, Some(self.callee_name.as_str())).map(|ty| (ty, TySource::Hierarchy));
            let last = crate::parser::lambdas_and_path(path).1.rsplit('.').next()?;
            let by_name = || match super::kotlin::call_step(last) {
                _ if last.ends_with(')') && !last.ends_with("()") => self.kotlin_lambda_guess(last).map(|ty| (ty, TySource::Guess)),
                Some((name, _)) => self.kotlin_given_type(path).map(|ty| (ty, TySource::Guess)).or_else(|| types.ret(None, name)),
                None => types.receiver(None, last, false),
            };
            let likely = || self.kotlin_likely_type(last).map(|ty| (ty, TySource::Guess));
            return proven.or_else(|| by_name().map(|(ty, src)| (ty.to_string(), src))).or_else(likely);
        }
        if let Some(ty) = self.path_type(path, owner, 1) {
            return Some((ty, TySource::Hierarchy));
        }
        if let (Language::Python, Some(name)) = (self.file.src_file.language, path.strip_suffix("()").filter(|name| !name.contains('.'))) {
            return types.ret(None, name).map(|(ty, src)| (ty.to_string(), src));
        }
        let is_rust = self.file.src_file.language == Language::Rust;
        let is_js = self.file.src_file.language.is_js();
        // What a type of a library has is one of that library: `Koa["session"]`.
        if let Some((of, _)) = path.strip_prefix('=').filter(|_| is_js).and_then(|path| path.split_once('.')) {
            let File { repo, file_id, file_imp_binds, .. } = self.file;
            let is_outside = repo.ts_external_bindings.get(file_id).is_some_and(|names| names.contains(of));
            if is_outside && file_imp_binds.is_none_or(|binds| binds.get(of).is_none()) {
                return Some((of.to_string(), TySource::Hierarchy));
            }
        }
        let mut steps = path.rsplit('.').skip_while(|step| step.starts_with('@') || is_rust && step.strip_suffix("()").is_some_and(crate::parser::rust_step_keeps_type));
        let last = steps.next().filter(|_| steps.next().is_some())?;
        if is_rust && crate::rust_types::is_common_step(last.trim_end_matches("()")) || last.ends_with("(|)") {
            return None;
        }
        // `get()` is a method of a `Map` too.
        if is_js && last.strip_suffix("()").is_some_and(|name| self.file.repo.ignored_names.get(&self.file.src_file.language).is_some_and(|names| names.contains(name))) {
            return None;
        }
        // A property is a function to the parser.
        let given = last.strip_suffix("()").map_or_else(|| types.receiver(None, last, false), |name| types.ret(None, name));
        given.filter(|(ty, _)| !is_js || self.file.known_class_names.contains(ty)).map(|(ty, src)| (ty.to_string(), src))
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
        self.step_type(class, &format!("{name}()"), 0)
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
    fn step_type(&self, class: &str, step: &str, depth: usize) -> Option<String> {
        let &File { repo, src_file, ref recv_types, .. } = self.file;
        let &Repo { field_owner_conflicts, fn_return_owner_conflicts, .. } = repo;
        let short = class.rsplit_cc().next().unwrap_or(class);
        let sure = |(ty, src): (&str, TySource)| (src == TySource::Hierarchy).then(|| ty.to_string());
        let result = |name: &str| {
            // Rust: `fn arg_line(self, ..) -> Self` of a trait gives the type that has the trait.
            let is_own = || repo.fn_return_type_by_owner.contains_key(&(short, name));
            let of_trait = |class: &&str| repo.returns_receiver.contains(&(*class, name));
            if src_file.language == Language::Rust && !is_own() && recv_types.above(class).iter().any(of_trait) {
                return Some(class.to_string());
            }
            let is_sure = !fn_return_owner_conflicts.contains(&(short, name));
            let own = repo.fn_return_paths.get(&(short, name)).filter(|_| is_sure);
            if let Some(path) = own {
                return self.returned_by_path(path, class, depth);
            }
            let given = recv_types.ret(Some(class), name).filter(|_| is_sure).and_then(sure);
            given.or_else(|| {
                let above = recv_types.above(class);
                let is_sure = |class: &str| !fn_return_owner_conflicts.contains(&(class, name));
                let path = above.iter().filter(|class| is_sure(class)).find_map(|class| repo.fn_return_paths.get(&(*class, name)))?;
                self.returned_by_path(path, class, depth)
            })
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
            None if step == "[]" => None,
            None if step == "constructor" && src_file.language.is_js() => Some(class.to_string()),
            None if field_owner_conflicts.contains(&(short, step)) => None,
            None => recv_types.field(Some(class), step).and_then(sure).or_else(|| result(step)),
        }
    }

    /// What a method of `class` gives that returns `path`: `this.copy()`.
    fn returned_by_path(&self, path: &str, class: &str, depth: usize) -> Option<String> {
        if path.starts_with(GIVEN_TYPE) {
            return Some(path.to_string());
        }
        if depth < 4 { self.path_type(path, Some(class), depth + 1) } else { None }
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

    /// The file behind the name of a module: `import store`, `import * as store from './store'`.
    fn imported_module(&self, name: &str) -> Option<i64> {
        let (file, original) = self.file.file_imp_binds?.get(name)?;
        original.is_none().then_some(file)
    }

    /// Python: `import a.b` and `a.b.Store()`. The import is known by its last name.
    fn imported_package<'p>(&self, first: &str, steps: &mut std::iter::Peekable<impl Iterator<Item = &'p str>>) -> Option<i64> {
        let &File { repo, src_file, .. } = self.file;
        let name = steps.peek().filter(|_| src_file.language == Language::Python)?;
        let module = self.imported_module(name)?;
        let path = repo.file_by_id.get(&module)?.path.as_str();
        let path = path.strip_suffix("/__init__.py").or_else(|| path.strip_suffix(".py"))?;
        let above = path.strip_suffix(name)?.strip_suffix('/')?;
        steps.next().filter(|_| above.rsplit('/').next() == Some(first))?;
        Some(module)
    }

    /// Python: the file of `a.b` when `module` is that of the package `a`.
    fn inner_module(&self, module: i64, name: &str) -> Option<i64> {
        let &File { repo, .. } = self.file;
        let folder = repo.file_by_id.get(&module)?.path.strip_suffix("__init__.py")?;
        let file = |path: String| repo.path_to_id.get(path.as_str()).copied();
        file(format!("{folder}{name}/__init__.py")).or_else(|| file(format!("{folder}{name}.py")))
    }

    /// The type of `Store()`, `make()` or `app` in the file `module`, or in the one that it has the name
    /// from: `from .widgets import *` in a package, `export * from './store'`.
    fn module_member(&self, module: i64, step: &str) -> Option<String> {
        let &File { repo, .. } = self.file;
        let name = step.trim_end_matches("()");
        let member_in = |file: i64, name: &str| {
            let is_class = |s: &&ResolverSymbol| matches!(s.kind, SymbolKind::Class);
            if repo.syms_by_file_name.get(&(file, name)).is_some_and(|all| all.iter().any(|s| is_class(&s))) {
                return Some(name.to_string());
            }
            if step.ends_with("()") {
                return self.function_result_in(name, &|other| other == file);
            }
            repo.module_bindings.get(&file)?.get(name).filter(|ty| !ty.starts_with('@')).map(|ty| ty.to_string())
        };
        member_in(module, name).or_else(|| {
            let mut cache = BarrelCache::default();
            let (file, id) = resolve_through_barrels(module, name, repo.syms_by_file_name, repo.barrel_star, repo.barrel_named, &mut cache)?;
            member_in(file, repo.sym_by_id.get(&id)?.name()).filter(|_| file != module)
        })
    }

    /// The type of a variable of another file: `import { app } from './app'`.
    fn imported_variable(&self, name: &str) -> Option<String> {
        let &File { repo, file_imp_binds, .. } = self.file;
        let (file, original) = file_imp_binds?.get(name)?;
        let ty = repo.module_bindings.get(&file)?.get(original?)?;
        (!ty.starts_with(['@', crate::parser::RECEIVER_PATH])).then(|| ty.to_string())
    }
}
