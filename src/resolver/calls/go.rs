//! Go: the type of a value, step by step. Several packages have a `Handler`, so a type is known by its file and its name,
//! and the text of a type is read with the imports of the file that holds it.

use super::*;
use crate::go_builds::GoBuilds;
use crate::go_programs::GoPrograms;
use crate::go_types::{bare, is_std_interface, nth, GO_VALUE, POINTER, TYPE_ARGS};

/// The type of a value.
#[derive(Clone, Copy, Debug)]
pub(super) enum GoType<'t> {
    /// A type of the repo, which `file` declares. `lists` stands around it: `[]` for a list, `<-` for a channel.
    Repo { file: i64, name: &'t str, lists: &'t str },
    /// A function, by the types that it gives: `Server,Client`.
    Function { file: i64, gives: &'t str, lists: &'t str },
    /// A type of a library. What one with type arguments gives may be of the repo: `atomic.Pointer[Config]`.
    /// `is_closed`: never an interface, which could hold a type of the repo.
    Library { has_args: bool, is_closed: bool },
}


/// Of something in a library, or of a file that is not indexed.
const LIBRARY: GoType = GoType::Library { has_args: false, is_closed: false };

/// A text with the file that it is from: the type of a field, or those that a function gives.
type Written<'a> = (i64, &'a str);

/// Package, type, member, file and text.
type Row<'a> = (u32, &'a str, &'a str, i64, &'a str);

/// What the Go packages of the repo declare.
#[derive(Default)]
pub(crate) struct GoPackages<'a> {
    /// The package of each file: the files of a folder, without the tests that have a package of their own.
    of_file: crate::graph::IdMap<u32>,
    /// In the order of package and name. A type has one for each build that it is declared for.
    types: Vec<(u32, &'a ResolverSymbol)>,
    /// In the order of package, type and name.
    fields: Vec<Row<'a>>,
    results: Vec<Row<'a>>,
    /// The other names of a type in its package: `type Config = Settings`.
    aliases: HashMap<(u32, &'a str), Vec<&'a str>>,
    /// The methods that interfaces declare, in the order of package and interface.
    declared: Vec<(u32, &'a str, &'a ResolverSymbol)>,
    pub(super) builds: GoBuilds,
    pub(super) programs: GoPrograms,
}

impl<'a> GoPackages<'a> {
    pub(crate) fn new(
        file_by_id: &HashMap<i64, &'a FileRecord>,
        symbols: &'a [ResolverSymbol],
        fields: &'a [(i64, String, String, String)],
        results: &'a [crate::store::FnReturn],
        outside_tests: &HashSet<i64>,
        programs: GoPrograms,
    ) -> Self {
        let mut go = GoPackages { programs, ..Self::default() };
        let mut numbers: HashMap<(&str, bool), u32> = HashMap::new();
        for (id, file) in file_by_id.iter().filter(|(_, file)| file.language == Language::Go) {
            let next = numbers.len() as u32;
            let package = *numbers.entry((parent_dir(&file.path), outside_tests.contains(id))).or_insert(next);
            go.of_file.insert(*id, package);
        }
        if go.of_file.is_empty() {
            return go;
        }
        let conditions: HashMap<i64, &str> = fields.iter().filter(|row| row.1 == crate::parser::GO_BUILD).map(|row| (row.0, row.3.as_str())).collect();
        go.builds = GoBuilds::new(go.of_file.keys().map(|id| (*id, file_by_id[id].path.as_str(), conditions.get(id).copied())));
        let declared = symbols.iter().filter(|s| !s.is_abstract).filter_map(|s| Some((*go.of_file.get(&s.file_id)?, s.qualified_name(), s.file_id)));
        go.builds.separate(declared);
        let is_type = |s: &&ResolverSymbol| matches!(s.kind, SymbolKind::Struct | SymbolKind::Interface | SymbolKind::TypeAlias);
        go.types = symbols.iter().filter(is_type).filter_map(|s| Some((go.package_of(s.file_id)?, s))).collect();
        go.types.sort_by(|a, b| (a.0, a.1.name()).cmp(&(b.0, b.1.name())));
        let rows = fields.iter().filter_map(|(file, owner, name, ty)| Some((*go.of_file.get(file)?, owner.as_str(), name.as_str(), *file, ty.as_str())));
        go.fields = rows.collect();
        go.fields.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        for &(package, alias, _, file, ty) in go.fields.iter().filter(|row| row.2 == "=") {
            let mut ty = bare(ty);
            for _ in 0..6 {
                let Some((_, stands_for)) = go.field(file, ty, "=") else { break };
                ty = bare(stands_for);
            }
            go.aliases.entry((package, ty)).or_default().push(alias);
        }
        let rows = results.iter().filter_map(|f| {
            let owner = f.qualified_name().rsplit_once_cc().map_or("", |(owner, _)| owner.rsplit_cc().next().unwrap_or(owner));
            Some((*go.of_file.get(&f.file_id)?, owner, f.name(), f.file_id, f.return_type()))
        });
        go.results = rows.collect();
        go.results.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        let declared = symbols.iter().filter(|s| s.is_abstract);
        go.declared = declared.filter_map(|s| Some((go.package_of(s.file_id)?, s.qualified_name().rsplit_once_cc()?.0, s))).collect();
        go.declared.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        go
    }

    pub(super) fn package_of(&self, file: i64) -> Option<u32> {
        self.of_file.get(&file).copied()
    }

    /// The types of that name in the package of `file`.
    pub(crate) fn types_named(&self, file: i64, name: &str) -> impl Iterator<Item = &'a ResolverSymbol> + Clone + '_ {
        let key = (self.package_of(file), name.to_string());
        let from = self.types.partition_point(|(package, ty)| (Some(*package), ty.name()) < (key.0, key.1.as_str()));
        self.types[from..].iter().take_while(move |(package, ty)| (Some(*package), ty.name()) == (key.0, key.1.as_str())).map(|(_, ty)| *ty)
    }

    /// The methods that an interface itself declares.
    pub(super) fn declared_in(&self, file: i64, interface: &str) -> impl Iterator<Item = &'a ResolverSymbol> + '_ {
        let key = (self.package_of(file), interface.to_string());
        let from = self.declared.partition_point(|(package, of, _)| (Some(*package), *of) < (key.0, key.1.as_str()));
        self.declared[from..].iter().take_while(move |(package, of, _)| (Some(*package), *of) == (key.0, key.1.as_str())).map(|(_, _, method)| *method)
    }

    /// The row for a member of the type in `file`. `None` when several say different things.
    fn row(&self, rows: &[Row<'a>], file: i64, of: &str, name: &str) -> Option<Written<'a>> {
        let key = (self.package_of(file)?, of, name);
        let from = rows.partition_point(|row| (row.0, row.1, row.2) < key);
        let rows = || rows[from..].iter().take_while(|row| (row.0, row.1, row.2) == key);
        let is_own = rows().any(|row| row.3 == file);
        let mut rows = rows().filter(|row| !is_own || row.3 == file);
        let first = rows.next()?;
        rows.all(|row| row.4 == first.4).then_some((first.3, first.4))
    }

    /// The type of a field as its file writes it.
    pub(super) fn field(&self, file: i64, of: &str, name: &str) -> Option<Written<'a>> {
        self.row(&self.fields, file, of, name)
    }

    /// The types without a name in a struct or interface that are of another package (`parser::GO_INSIDE`).
    fn inside(&self, file: i64, of: &str) -> impl Iterator<Item = Written<'a>> + '_ {
        let key = (self.package_of(file).unwrap_or(u32::MAX), of, crate::parser::GO_INSIDE);
        let from = self.fields.partition_point(|row| (row.0, row.1, row.2) < key);
        let to = self.fields.partition_point(|row| (row.0, row.1, row.2) <= key);
        self.fields[from..to].iter().map(|row| (row.3, row.4))
    }

    /// The types of what a method gives, or a function when `of` is empty.
    fn results(&self, file: i64, of: &str, name: &str) -> Option<Written<'a>> {
        self.row(&self.results, file, of, name)
    }
}

/// The type of result number `#1` in `Server,Client`.
fn place<'a>(types: &'a str, place: &str) -> &'a str {
    nth(types, place.strip_prefix('#').and_then(|at| at.parse().ok()).unwrap_or(0))
}

impl<'a> Repo<'a> {
    /// The packages of the repo that `file` imports, and the names of the others.
    fn go_imports(&self, file: i64) -> (Option<&HashMap<String, Vec<i64>>>, Option<&NameSet>) {
        let known = (self.go_pkg_import_bindings.get(&file), self.go_external_pkg_bindings.get(&file));
        if known.0.is_some() || known.1.is_some() {
            return known;
        }
        // A file that this sync leaves alone.
        (self.defining_scope)(&file).map_or(known, |scope| (Some(&scope.go_pkg_binds), Some(&scope.go_ext)))
    }

    /// A file of the package that `file` imports under that name. `Err` for one of a library.
    pub(super) fn go_package(&self, package: &str, file: i64) -> Option<Result<i64, ()>> {
        let (packages, outside) = self.go_imports(file);
        match packages.and_then(|packages| packages.get(package)?.first()) {
            Some(file) => Some(Ok(*file)),
            None => outside.filter(|names| names.contains(package)).map(|_| Err(())),
        }
    }

    /// The type of that name in the package of `file`. An alias is the type it stands for.
    fn go_type_named<'t>(&'t self, name: &'t str, file: i64, lists: &'t str, depth: usize) -> Option<GoType<'t>> {
        let types = self.go.types_named(file, name);
        let in_build = || types.clone().find(|ty| self.go.builds.has_both(ty.file_id, file));
        let Some(ty) = types.clone().find(|ty| ty.file_id == file).or_else(in_build) else {
            // A struct without a name is no symbol.
            return name.starts_with("struct_").then_some(GoType::Repo { file, name, lists });
        };
        let Some((file, stands_for)) = self.go.field(ty.file_id, name, "=") else {
            return Some(GoType::Repo { file: ty.file_id, name: ty.name(), lists });
        };
        match self.go_written(stands_for, file, depth + 1)? {
            GoType::Repo { file, name, lists: "" } => Some(GoType::Repo { file, name, lists }),
            ty @ GoType::Library { .. } => Some(ty),
            ty => lists.is_empty().then_some(ty),
        }
    }

    /// The type that a file writes as `[]caddyhttp/Handler` (`go_types::written_type`).
    fn go_written<'t>(&'t self, text: &'t str, file: i64, depth: usize) -> Option<GoType<'t>> {
        let name = text.trim_start_matches(['[', ']', '<', '-']);
        let (lists, _) = text.split_at(text.len() - name.len());
        let (name, is_pointer) = name.strip_suffix(POINTER).map_or((name, false), |name| (name, true));
        let (name, has_args) = name.strip_suffix(TYPE_ARGS).map_or((name, false), |name| (name, true));
        if name.is_empty() || depth > 6 {
            return None;
        }
        if let Some(gives) = name.strip_prefix('(').and_then(|types| types.strip_suffix(')')) {
            return Some(GoType::Function { file, gives, lists });
        }
        let ty = match name.split_once('/') {
            Some((package, name)) => match self.go_package(package, file)? {
                Ok(file) => self.go_type_named(name, file, lists, depth),
                Err(()) => {
                    let is_std = || !self.go_imports(file).1.is_some_and(|names| names.contains(&format!("{package}{NOT_STD}")));
                    let is_closed = is_pointer || is_std() && !is_std_interface(package, name);
                    return Some(GoType::Library { has_args, is_closed });
                }
            },
            None => self.go_type_named(name, file, lists, depth).or_else(|| {
                let taken_in = self.go_taken_in(file);
                taken_in.into_iter().find_map(|file| self.go_type_named(name, file, lists, depth))
            }),
        };
        ty.or(Some(LIBRARY))
    }

    /// The name of a type that is the same in every file: its package comes first, and an alias has that of the type.
    pub(super) fn go_name_of(&self, text: &str, file: i64) -> String {
        let (mut text, mut file) = (text, file);
        for _ in 0..6 {
            if let Some(GoType::Repo { file, name, lists }) = self.go_written(text, file, 0) {
                return format!("{lists}{}.{name}", self.go.package_of(file).unwrap_or(0));
            }
            // `type Context = context.Context`, `type Key = string`
            let (package, name) = text.split_once('/').map_or((None, text), |(package, name)| (Some(package), name));
            let alias = self.go_types(package, name, file).first().and_then(|ty| self.go.field(ty.file_id, name, "="));
            let Some(stands_for) = alias else { break };
            (file, text) = stands_for;
        }
        bare(text.rsplit('/').next().unwrap_or(text)).to_string()
    }

    /// The types that a file means by `Config`, or by `store.Config` with its package: several when each is for another build.
    pub(super) fn go_types(&self, package: Option<&str>, name: &str, file: i64) -> Vec<&'a ResolverSymbol> {
        let files = match package {
            Some(package) => self.go_package(package, file).and_then(Result::ok).into_iter().collect(),
            None => [vec![file], self.go_taken_in(file)].concat(),
        };
        let in_build = |ty: &&ResolverSymbol| self.go.builds.has_both(ty.file_id, file);
        let types = files.into_iter().map(|file| self.go.types_named(file, name).filter(in_build).collect::<Vec<_>>());
        types.into_iter().find(|types| !types.is_empty()).unwrap_or_default()
    }

    /// A file of each package that `file` takes in with `import . "store"`.
    fn go_taken_in(&self, file: i64) -> Vec<i64> {
        let mut files = self.go_imports(file).0.and_then(|packages| packages.get(".")).cloned().unwrap_or_default();
        files.dedup_by_key(|file| self.go.package_of(*file));
        files
    }

    /// The types without a name in a struct or interface, with the names that they have as its fields.
    pub(super) fn go_embedded<'t>(&'t self, file: i64, name: &str, depth: usize) -> Vec<(&'t str, GoType<'t>)> {
        let mut types: Vec<(&str, GoType)> = Vec::new();
        for class in self.go.types_named(file, name) {
            let bases = self.resolved_bases_by_sym_id.get(&class.id).into_iter().flatten().filter_map(|base| self.sym_by_id.get(base));
            for base in bases {
                let ty = self.go_type_named(base.name(), base.file_id, "", depth + 1);
                if let Some(ty) = ty.filter(|_| !types.iter().any(|(name, _)| *name == base.name())) {
                    types.push((base.name(), ty));
                }
            }
        }
        types
    }

    /// Whether a type has one of a library in it, whose members are not known.
    fn go_has_library(&self, file: i64, name: &str) -> bool {
        self.go.types_named(file, name).any(|class| self.library_below.contains(&class.id))
    }

    /// Whether a type has an interface of a library in it, which could hold a type of the repo: `struct { http.ResponseWriter }`.
    fn go_holds_any(&self, file: i64, name: &str, depth: usize) -> bool {
        self.go.inside(file, name).any(|(file, ty)| matches!(self.go_written(ty, file, 0), Some(GoType::Library { is_closed: false, .. })))
            || depth < 5
                && self.go_embedded(file, name, 0).iter().any(|(_, ty)| matches!(ty, GoType::Repo { file, name, lists: "" } if self.go_holds_any(*file, name, depth + 1)))
    }

    /// What one more step gives: the field `name`, the result of `name()` or of the function itself, `()`, an element `[]` or what a
    /// channel gives, `<-`.
    fn go_step<'t>(&'t self, ty: GoType<'t>, step: &str, depth: usize) -> Option<GoType<'t>> {
        let (file, name) = match ty {
            GoType::Library { has_args: true, .. } => return None,
            GoType::Library { .. } => return Some(if matches!(step, "[]" | "<-") { ty } else { LIBRARY }),
            GoType::Repo { file, name, lists: "" } => (file, name),
            GoType::Repo { file, name, lists } => return Some(GoType::Repo { file, name, lists: lists.strip_prefix(step)? }),
            // `newStore[Config]`
            GoType::Function { lists: "", .. } if step == "[]" => return Some(ty),
            GoType::Function { file, gives, lists: "" } => return self.go_written(place(gives, step.strip_prefix("()")?), file, depth + 1),
            GoType::Function { file, gives, lists } => return Some(GoType::Function { file, gives, lists: lists.strip_prefix(step)? }),
        };
        if depth > 6 {
            return None;
        }
        let method = step.split_once("()").filter(|(method, _)| !method.is_empty());
        let own = match method {
            Some((method, at)) => self.go.results(file, name, method).map(|(file, types)| (file, place(types, at))),
            None => self.go.field(file, name, step),
        };
        if let Some((file, text)) = own {
            return self.go_written(text, file, depth + 1);
        }
        match method {
            // It gives nothing with a name.
            Some((method, _)) if !self.go_own_methods(file, name, method).is_empty() => return None,
            // A function in a field.
            Some((field, _)) => if let Some((file, text)) = self.go.field(file, name, field) {
                return self.go_step(self.go_written(text, file, depth + 1)?, &step[field.len()..], depth + 1);
            },
            // `type Seconds time.Duration` has the fields and elements of the other type, and not its methods.
            None => if let Some((file, text)) = self.go.field(file, name, "~") {
                return self.go_step(self.go_written(text, file, depth + 1)?, step, depth + 1);
            },
        }
        // `d.Metric` is the `*Metric` in the struct, and not the field of the `*Family` beside it.
        let embedded = self.go_embedded(file, name, depth);
        let named = embedded.iter().find(|(field, _)| *field == step).map(|(_, ty)| *ty);
        if let Some(found) = named.or_else(|| embedded.into_iter().find_map(|(_, ty)| self.go_step(ty, step, depth + 1))) {
            return Some(found);
        }
        (!matches!(step, "[]" | "<-") && self.go_has_library(file, name)).then_some(LIBRARY)
    }

    /// What a function gives: `Open()`, `store/Open()` or its second result, `Open()#1`. Also the type of `Kind(1)`.
    fn go_call<'t>(&'t self, call: &'t str, file: i64, depth: usize) -> Option<GoType<'t>> {
        let (function, at) = call.split_once("()").unwrap_or((call, ""));
        let (of, name) = match function.split_once('/') {
            Some((package, name)) => match self.go_package(package, file) {
                Some(Ok(of)) => (of, name),
                Some(Err(())) => {
                    let has_args = matches!(package, "slices" | "maps" | "atomic" | "sync");
                    return Some(GoType::Library { has_args, is_closed: false });
                }
                // `store.Open()` with a variable of the package.
                None => return self.go_step(self.go_variable(package, file, depth + 1)?, &format!("{name}(){at}"), 0),
            },
            None => (file, function),
        };
        match self.go.results(of, "", name) {
            Some((file, types)) => self.go_written(place(types, at), file, depth + 1),
            None => match self.go_type_named(name, of, "", depth) {
                Some(ty) => Some(ty).filter(|_| at.is_empty()),
                // A function in a variable.
                None => self.go_step(self.go_variable(name, of, depth + 1)?, &format!("(){at}"), 0),
            },
        }
    }

    /// The type of a variable of the package that `file` belongs to, or of a function without a call: `var open = newStore`. A
    /// type is itself: `(*Store).Open(store)`.
    fn go_variable<'t>(&'t self, name: &'t str, file: i64, depth: usize) -> Option<GoType<'t>> {
        let package = self.go.package_of(file)?;
        let is_it = |s: &&&ResolverSymbol| {
            s.kind == SymbolKind::Constant && self.go.package_of(s.file_id) == Some(package) && self.go.builds.has_both(s.file_id, file)
        };
        let Some(declared) = self.syms_by_name.get(name)?.iter().find(is_it) else {
            let function = self.go.results(file, "", name).map(|(file, gives)| GoType::Function { file, gives, lists: "" });
            return function.or_else(|| self.go_type_named(name, file, "", depth));
        };
        self.go_value(self.module_bindings.get(&declared.file_id)?.get(name)?, declared.file_id, depth + 1)
    }

    /// The type of a value as its file writes it (`parser::go_value`).
    fn go_value<'t>(&'t self, value: &'t str, file: i64, depth: usize) -> Option<GoType<'t>> {
        if depth > 6 {
            return None;
        }
        if let Some(name) = value.strip_prefix("@ret:") {
            return self.go_call(name, file, depth);
        }
        if let Some(name) = value.strip_prefix("@field:") {
            return self.go_variable(name, file, depth);
        }
        let Some(path) = value.strip_prefix(GO_VALUE) else {
            return if value.starts_with('@') { None } else { self.go_written(value, file, depth) };
        };
        let mut steps = path.split('.');
        let first = steps.next()?;
        let mut ty = match first.strip_prefix('?') {
            Some(name) => match self.go_package(name, file) {
                Some(Ok(of)) => self.go_variable(steps.next()?, of, depth),
                Some(Err(())) => return Some(LIBRARY),
                None => self.go_variable(name, file, depth),
            },
            None if first.contains("()") => self.go_call(first, file, depth),
            None => self.go_written(first, file, depth),
        }?;
        for step in steps {
            ty = self.go_step(ty, step, 0)?;
        }
        Some(ty)
    }

    /// The methods that a type has itself, also those declared on another name of it: several when each is for another build.
    fn go_own_methods(&self, file: i64, name: &str, method: &str) -> Vec<&'a ResolverSymbol> {
        let Some(package) = self.go.package_of(file) else { return Vec::new() };
        let aliases = self.go.aliases.get(&(package, name)).into_iter().flatten().copied();
        let named = std::iter::once(name).chain(aliases).flat_map(|name| self.syms_by_type_method.get(&(name, method)).unwrap_or_default()).copied();
        named.filter(|s| s.kind == SymbolKind::Method && self.go.package_of(s.file_id) == Some(package)).collect()
    }

    /// The methods of a type, or else those of the types without a name in it.
    pub(super) fn go_methods(&self, file: i64, name: &str, method: &str) -> (Vec<&'a ResolverSymbol>, &'static str) {
        let own = self.go_own_methods(file, name, method);
        if !own.is_empty() {
            return (own, "typed_recv_scoped");
        }
        let mut types = self.go_embedded(file, name, 0);
        for _ in 0..5 {
            let named = types.iter().filter_map(|(_, ty)| if let GoType::Repo { file, name, lists: "" } = ty { Some((*file, *name)) } else { None });
            let named: Vec<(i64, &str)> = named.collect();
            let found: Vec<_> = named.iter().flat_map(|(file, name)| self.go_own_methods(*file, name, method)).collect();
            if let Some(method) = found.first() {
                // An interface has the methods of those in it as its own.
                let rule = if method.is_abstract { "typed_recv_scoped" } else { "typed_recv_inherited" };
                return (found, rule);
            }
            types = named.iter().flat_map(|(file, name)| self.go_embedded(*file, name, 0)).collect();
        }
        (Vec::new(), "")
    }
}

impl<'c, 'a> Call<'c, 'a> {
    /// The type of `tt.policy` or `routes[].handler` where the call is.
    fn go_receiver(&self, receiver: &Receiver<'c>) -> Option<GoType<'c>> {
        let &File { repo, file_id, .. } = self.file;
        if let Some(path) = self.path {
            return repo.go_value(path, *file_id, 0);
        }
        let elements = std::iter::repeat_n("[]", receiver.go_elements);
        let mut steps = receiver.recv_raw.0.split('.').flat_map(|step| {
            let name = step.trim_end_lit("[]");
            std::iter::once(name).chain(std::iter::repeat_n("[]", (step.len() - name.len()) / 2))
        });
        let first = steps.next()?;
        let mut ty = match self.lookup_recv_bind(first) {
            Some(bound) => repo.go_value(bound, *file_id, 0),
            None => match repo.go_package(first, *file_id) {
                Some(Ok(of)) => repo.go_variable(steps.next()?, of, 0),
                Some(Err(())) => return Some(LIBRARY),
                None => repo.go_variable(first, *file_id, 0),
            },
        }?;
        for step in steps.chain(elements) {
            ty = repo.go_step(ty, step, 0)?;
        }
        Some(ty)
    }
}

/// `Open()`: a function of the package, a type of it (`Kind(1)`), or what `import . "store"` brings. A method is never called like that.
pub(super) fn on_go_name<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) -> Option<CallResult> {
    let &File { repo, src_file, file_id, .. } = cx.file;
    if cx.call_labels == Some(crate::parser::UNTYPED_LOCAL) {
        return Some(CallResult::LocalValue);
    }
    let sees = |s: &ResolverSymbol| is_go_test(&src_file.path) || !is_go_test(repo.path_of(s));
    for file in std::iter::once(*file_id).chain(repo.go_taken_in(*file_id)) {
        let package = repo.go.package_of(file);
        let named = repo.syms_by_name.get(cx.callee_name.as_str()).into_iter().flatten().copied();
        let declared = named.filter(|s| s.kind != SymbolKind::Method && repo.go.package_of(s.file_id) == package && sees(s));
        // A file never has the same name as another one of its package in one build.
        let mut declared: Vec<&ResolverSymbol> = declared.collect();
        if declared.iter().any(|s| s.file_id == *file_id) {
            declared.retain(|s| s.file_id == *file_id);
        }
        found.resolved.extend(declared.into_iter().map(|s| match s.file_id {
            _ if Some(s.id) == cx.src_sym_id => (s, 0.95, "recursive"),
            id if id == *file_id => (s, 0.92, "same_file"),
            _ => (s, 0.92, "go_same_package"),
        }));
        if !found.resolved.is_empty() {
            return None;
        }
    }
    Some(CallResult::NotVisible)
}

/// A call on a value whose type is known. The result when the search ends here.
pub(super) fn on_go_value<'c, 'a>(cx: &Call<'c, 'a>, receiver: &Receiver<'c>, found: &mut Found<'a>) -> Option<CallResult> {
    let repo = cx.file.repo;
    let callee = cx.callee_name.as_str();
    let Some(ty) = cx.go_receiver(receiver) else {
        let first = receiver.recv_raw.0.split(['.', '[']).next().unwrap_or("");
        found.is_go_value = cx.path.is_some() || cx.lookup_recv_bind(first).is_some();
        // `err.Error()`
        return (callee == "Error").then_some(CallResult::OutsideGuess);
    };
    let (file, name) = match ty {
        GoType::Library { is_closed, .. } => return Some(if is_closed { CallResult::Outside } else { CallResult::OutsideGuess }),
        GoType::Repo { file, name, lists: "" } => (file, name),
        GoType::Repo { .. } | GoType::Function { .. } => return Some(CallResult::UnclearType),
    };
    found.dispatch_type = Some(name.to_string());
    found.dispatch_class_id = repo.go.types_named(file, name).next().map(|class| class.id);
    found.type_is_declared = true;
    let (methods, rule) = repo.go_methods(file, name, callee);
    found.resolved.extend(methods.into_iter().map(|method| (method, 0.96, rule)));
    if !found.resolved.is_empty() {
        return None;
    }
    // A function in a field: `h.next(w, r)`.
    let is_field = repo.go.field(file, name, callee).is_some() || repo.go_step(GoType::Repo { file, name, lists: "" }, callee, 0).is_some();
    Some(if repo.go_has_library(file, name) {
        if repo.go_holds_any(file, name, 0) { CallResult::OutsideGuess } else { CallResult::LibraryMember }
    } else if is_field {
        CallResult::MemberUnclear
    } else {
        CallResult::NoMember
    })
}
