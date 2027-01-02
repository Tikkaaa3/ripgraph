//! What each call of a file refers to.

use super::*;

mod bare;
mod construct;
mod cpp;
mod csharp;
mod go;
mod go_interfaces;
use go::{on_go_name, on_go_value};
pub(super) use go::GoPackages;
use go_interfaces::add_go_targets;
pub(super) use go_interfaces::GoTargets;
pub(super) use csharp::csharp_either;
use csharp::{csharp_known_args, csharp_sure};
mod guesses;
mod kotlin;
mod members;
mod operators;
mod overrides;
mod paths;
mod receiver;
mod references;
mod typed;
mod values;
use bare::*;
use construct::*;
pub(super) use cpp::CppNames;
use cpp::*;
use guesses::*;
pub(super) use kotlin::{KotlinLambdaFn, KotlinScope};
use kotlin::{lambdas_from, on_kotlin_package, short_class};
use members::*;
use operators::*;
use overrides::*;
pub(super) use overrides::SubclassesBelow;
use paths::*;
use receiver::*;
use references::*;
use typed::*;

/// What the resolver knows about the whole repo before it looks at the calls of a file.
pub(super) struct Repo<'a> {
    pub(super) file_by_id: &'a HashMap<i64, &'a FileRecord>,
    pub(super) sym_by_id: &'a SymById<'a>,
    pub(super) sym_by_file_qname: &'a SymByFileQname<'a>,
    pub(super) syms_by_name: &'a SymsByName<'a>,
    pub(super) syms_by_file_name: &'a SymsByFileName<'a>,
    pub(super) py_locals: &'a PyLocals<'a>,
    pub(super) escaping_by_file_name: &'a SymsByFileName<'a>,
    pub(super) nested_by_file: &'a SymsByFile<'a>,
    pub(super) syms_by_type_method: &'a SymsByTypeMethod<'a>,
    /// TypeScript: `getFiles: App["getFiles"]` of a type and the function that it stands for, if it is one.
    pub(super) ts_path_members: &'a HashMap<(&'a str, &'a str), Option<&'a ResolverSymbol>>,
    pub(super) methods_by_class_id: &'a ClassMembers<'a>,
    /// C++: the class of a method that is defined outside it. `None` for a function that is written
    /// with its namespace: `std::string util::ThreadName() {..}`.
    pub(super) cpp_class_of: &'a HashMap<i64, Option<i64>>,
    pub(super) cpp_names: &'a CppNames<'a>,
    pub(super) path_to_id: &'a HashMap<&'a str, i64>,
    pub(super) path_rank: &'a crate::graph::IdMap<u32>,
    pub(super) stem_to_ids: &'a HashMap<&'a str, Vec<i64>>,
    pub(super) all_path_segments: &'a HashSet<&'a str>,
    pub(super) known_class_names: &'a ByFamily<HashSet<&'a str>>,
    pub(super) nested_name_counts: &'a HashMap<&'a str, usize>,
    pub(super) ignored_names: &'a HashMap<Language, HashSet<&'static str>>,
    // Classes
    pub(super) supertypes_by_class: &'a ByFamily<HashMap<&'a str, Vec<&'a str>>>,
    pub(super) subclasses_by_base: &'a HashMap<&'a str, Vec<&'a str>>,
    /// TypeScript: the functions that objects have for a member of their declared type, by the file and name of the type.
    /// `true`: only the file of the function calls it.
    pub(super) ts_members: &'a HashMap<(i64, &'a str, &'a str), Vec<(i64, bool)>>,
    /// Rust: the types that have a trait of this name, each with the file of its `impl`.
    pub(super) rust_impls: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) rust_traits: &'a HashSet<&'a str>,
    pub(super) subclasses_below: SubclassesBelow<'a>,
    pub(super) class_bases: &'a HashMap<&'a str, Vec<(i64, &'a str, Vec<&'a str>)>>,
    pub(super) resolved_bases_by_sym_id: &'a HashMap<i64, Vec<i64>>,
    pub(super) resolved_subs_by_sym_id: &'a HashMap<i64, Vec<i64>>,
    pub(super) library_types: LibraryTypes<'a>,
    pub(super) library_below: &'a HashSet<i64>,
    // Types of fields and results
    pub(super) field_type_by_owner: &'a HashMap<(&'a str, &'a str), &'a str>,
    pub(super) field_owner_conflicts: &'a HashSet<(&'a str, &'a str)>,
    pub(super) field_types_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) fn_return_type_by_owner: &'a HashMap<(&'a str, &'a str), &'a str>,
    /// JS, Python: the path to what a method returns, from its class on: `this.copy()`.
    pub(super) fn_return_paths: &'a HashMap<(&'a str, &'a str), &'a str>,
    /// The paths to the values of the Kotlin properties without a written type, by class and name.
    pub(super) kotlin_values: &'a HashMap<(&'a str, &'a str), Vec<(i64, &'a str)>>,
    /// What the overloads of a Kotlin method give, where that differs.
    pub(super) kotlin_overloads: &'a HashMap<(&'a str, &'a str), Vec<&'a str>>,
    /// Of the functions that share a name.
    pub(super) kotlin_params: &'a HashMap<i64, crate::kotlin_overload::KotlinParams>,
    pub(super) fn_return_owner_conflicts: &'a HashSet<(&'a str, &'a str)>,
    pub(super) fn_return_types_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) kotlin_properties: &'a HashSet<&'a str>,
    pub(super) free_fn_return_types_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) returns_receiver: &'a HashSet<(&'a str, &'a str)>,
    // Imports
    pub(super) imported_files: &'a HashMap<i64, HashSet<i64>>,
    /// C/C++: the headers a file includes itself.
    pub(super) includes: &'a HashMap<i64, Vec<i64>>,
    /// C/C++: `policy.cpp` defines what `policy.h` declares.
    pub(super) header_of_source: &'a crate::graph::IdMap<i64>,
    /// C++: the words in the parameters of the operators that are no members.
    pub(super) cpp_operator_params: &'a HashMap<i64, Vec<String>>,
    pub(super) star_imported_files: &'a HashMap<i64, Vec<i64>>,
    pub(super) import_bindings: &'a HashMap<i64, ImportBinds>,
    pub(super) module_bindings: &'a HashMap<i64, StrMap>,
    pub(super) member_bindings: &'a HashMap<i64, HashMap<String, StrMap>>,
    pub(super) unsure_bindings: &'a HashMap<i64, NameSet>,
    pub(super) barrel_star: &'a HashMap<i64, Vec<i64>>,
    pub(super) barrel_named: &'a BarrelNamed,
    pub(super) tsconfig: &'a TsConfigPaths,
    pub(super) ts_external_bindings: &'a HashMap<i64, NameSet>,
    // Go
    pub(super) go: &'a GoPackages<'a>,
    /// What each method takes and gives (`go_types::method_shape`).
    pub(super) go_shapes: &'a HashMap<i64, String>,
    pub(super) go_targets: GoTargets<'a>,
    pub(super) go_pkg_import_bindings: &'a HashMap<i64, HashMap<String, Vec<i64>>>,
    pub(super) go_external_pkg_bindings: &'a HashMap<i64, NameSet>,
    // Rust
    pub(super) rust_ws: &'a RustWorkspaceGraph,
    pub(super) rust_crates: &'a HashMap<String, String>,
    pub(super) rust_mod_reexports: &'a RustModReexports,
    pub(super) rust_external_bindings: &'a HashMap<i64, NameSet>,
    // Python
    pub(super) py_roots: &'a Vec<String>,
    pub(super) py_external_bindings: &'a HashMap<i64, NameSet>,
    pub(super) py_property_ids: &'a HashSet<i64>,
    pub(super) py_property_names: &'a HashSet<&'a str>,
    pub(super) py_setter_ids: &'a HashSet<i64>,
    pub(super) py_setter_names: &'a HashSet<&'a str>,
    pub(super) py_plain_attr_names: &'a HashSet<String>,
    // Java, Kotlin
    pub(super) java_overload_params: &'a HashMap<i64, crate::java_overload::JavaParams>,
    pub(super) kotlin_package: &'a HashMap<i64, usize>,
    pub(super) kotlin: KotlinScope<'a>,
    pub(super) kotlin_lambda_recv: &'a HashMap<&'a str, Vec<&'a str>>,
    pub(super) kotlin_lambda_recv_by_file: &'a HashMap<(i64, &'a str), Vec<&'a str>>,
    pub(super) kotlin_lambda_fns: &'a HashMap<&'a str, Vec<KotlinLambdaFn<'a>>>,
    pub(super) kotlin_aliases: &'a HashMap<&'a str, &'a str>,
    // C#, PHP
    pub(super) declared: &'a DeclaredPackages,
    pub(super) php_functions: &'a PhpFunctions,
    /// The files and classes of extension methods, with how many type arguments the type has that
    /// they extend.
    pub(super) csharp_ext_methods: &'a HashMap<(&'a str, &'a str), Vec<(i64, &'a str, u8)>>,
    pub(super) csharp_ext_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str, &'a str, u8)>>,
    /// What a method gives, with its type arguments.
    pub(super) csharp_returns: &'a HashMap<i64, String>,
    pub(super) php_classes: &'a HashMap<String, Option<i64>>,
    // Ruby
    pub(super) ruby_alias_names: &'a HashSet<&'a str>,
    /// Ruby: each `def self.new`.
    pub(super) ruby_own_new: &'a HashSet<i64>,
    pub(super) ruby_attrs: &'a HashMap<(i64, &'a str), &'a ResolverSymbol>,
    pub(super) ruby_classes_by_file: &'a HashMap<i64, Vec<&'a ResolverSymbol>>,
    // Swift
    pub(super) swift_targets: &'a HashMap<i64, (&'a str, bool, &'a str)>,
    pub(super) swift_modules: &'a HashMap<(i64, &'a str), (&'a str, bool, &'a str)>,
    pub(super) swift_aliases: &'a SwiftAliases<'a>,
    pub(super) swift_alias_names: &'a HashMap<&'a str, Vec<&'a str>>,
    pub(super) swift_cases: &'a HashSet<(&'a str, &'a str)>,
    /// Swift: the bases that extensions give a type from outside the repo.
    pub(super) swift_outside_bases: &'a HashMap<String, Vec<String>>,
    pub(super) swift_globals: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) swift_sigs: &'a crate::swift_args::SwiftSigs,
    pub(super) swift_props: &'a HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>>,
    pub(super) swift_enum_cases: &'a HashMap<&'a str, Vec<&'a ResolverSymbol>>,
    pub(super) swift_inits_by_label: &'a HashMap<&'a str, Vec<&'a ResolverSymbol>>,
    // Flags
    /// Some file's code can't call some other's (a Rust core with TypeScript bindings).
    pub(super) mixed_languages: bool,
    // What a file outside a partial sync imports, worked out when it is asked for
    pub(super) defining_scope: &'a (dyn Fn(&i64) -> Option<&'a FileLayer1Out> + Sync),
    pub(super) defining_imports: &'a (dyn Fn(&i64) -> Option<&'a HashSet<i64>> + Sync),
}

impl<'a> Repo<'a> {
    pub(super) fn is_class_like(&self, s: &ResolverSymbol) -> bool {
        is_class_like(self.file_by_id, s)
    }

    /// The class of that name in the file. A C# file can hold `Policy` and `Policy<T>`: then the one
    /// around the line.
    pub(super) fn class_at(&self, file: i64, name: &str, line: usize) -> Option<&'a ResolverSymbol> {
        let twin = self.methods_by_class_id.twin_at(file, name, line);
        twin.or_else(|| self.sym_by_file_qname.get(&(file, name)).copied())
    }

    /// The symbol of that name in the file. Of several, such as two tests whose long titles start alike, the one around
    /// the line.
    fn symbol_at(&self, file: i64, name: &str, line: usize) -> Option<&'a ResolverSymbol> {
        let found = self.sym_by_file_qname.get(&(file, name)).copied();
        if found.is_some_and(|s| s.spans(line)) {
            return found;
        }
        let short = name.rsplit_cc().next().unwrap_or(name);
        let mut same_name = self.syms_by_file_name.get(&(file, short)).into_iter().flatten().copied();
        let property = || self.swift_props.get(&(file, name))?.iter().copied().find(|s| s.spans(line));
        same_name.find(|s| s.qualified_name() == name && s.spans(line)).or_else(property).or(found)
    }

    /// Ruby: the `def self.new` that `X.new` calls, of the class itself or of one above it.
    pub(super) fn ruby_new_of(&self, class: &ResolverSymbol) -> Option<&'a ResolverSymbol> {
        if self.ruby_own_new.is_empty() {
            return None;
        }
        let is_own = |s: &ResolverSymbol| self.ruby_own_new.contains(&s.id);
        let parts = ruby_constant("", class.qualified_name(), Some(class.id), self.syms_by_name, self.file_by_id);
        let in_part = |id: i64| self.methods_by_class_id.get(&(id, "new")).into_iter().flatten().copied().find(|s| is_own(s));
        let own = std::iter::once(class.id).chain(parts.iter().map(|part| part.id)).find_map(in_part);
        own.or_else(|| self.ruby_new_above(class))
    }

    /// Ruby: the `initialize` of a class that is made by the `def self.new` of a class above it. No call in that `new` names it.
    pub(super) fn ruby_made_from_above(&self, class: &ResolverSymbol, new: &ResolverSymbol) -> Option<&'a ResolverSymbol> {
        let is_above = new.qualified_name().rsplit_once_cc().is_none_or(|(owner, _)| owner != class.qualified_name());
        self.methods_by_class_id.get(&(class.id, "initialize")).into_iter().flatten().copied().next().filter(|_| is_above)
    }

    /// Ruby: the `def self.new` of a class above this one. A module that is included gives none.
    pub(super) fn ruby_new_above(&self, class: &ResolverSymbol) -> Option<&'a ResolverSymbol> {
        let is_of_class = |s: &ResolverSymbol| {
            let owner = s.qualified_name().rsplit_once_cc().and_then(|(owner, _)| self.class_at(s.file_id, owner, s.start_line as usize));
            owner.is_some_and(|owner| owner.kind == SymbolKind::Class)
        };
        self.resolve_method_in_base_ids(class.id, "new", |s| self.ruby_own_new.contains(&s.id) && is_of_class(s)).first().copied()
    }

    /// Walk exact resolved base `sym_id`s (BFS up to depth 6, returning matches at first matching depth)
    /// among those that `fits` takes.
    pub(super) fn resolve_method_in_base_ids(
        &self,
        start_cls_id: i64,
        meth_name: &str,
        fits: impl Fn(&ResolverSymbol) -> bool,
    ) -> Vec<&'a ResolverSymbol> {
        let &Repo { methods_by_class_id, resolved_bases_by_sym_id, .. } = self;
        let mut found: Vec<&ResolverSymbol> = Vec::new();
        if !resolved_bases_by_sym_id.contains_key(&start_cls_id) {
            return found;
        }
        let mut classes: Vec<(i64, usize)> = vec![(start_cls_id, 0)];
        let mut at = 0;
        let mut found_depth: Option<usize> = None;
        while let Some(&(cur_id, depth)) = classes.get(at) {
            at += 1;
            if let Some(fd) = found_depth {
                if depth >= fd {
                    break;
                }
            }
            if depth >= 6 {
                continue;
            }
            if let Some(bases) = resolved_bases_by_sym_id.get(&cur_id) {
                for &base_id in bases {
                    if classes.iter().any(|(id, _)| *id == base_id) {
                        continue;
                    }
                    if let Some(mlist) =
                        methods_by_class_id.get(&(base_id, meth_name))
                    {
                        for m in mlist {
                            if fits(m) && !found.iter().any(|x| x.id == m.id) {
                                found.push(*m);
                                found_depth = Some(depth + 1);
                            }
                        }
                    }
                    classes.push((base_id, depth + 1));
                }
            }
        }
        found
    }

    pub(super) fn path_of(&self, m: &ResolverSymbol) -> &'a str {
        self.file_by_id.get(&m.file_id).map_or("", |f| f.path.as_str())
    }

    // ES-module visibility gate for the name-guessing tiers (1c `imported_file`, Priority-5 global):
    // a TS/TSX/JS caller cannot reach a non-exported, non-escaping top-level function / constant /
    // class of ANOTHER file that is an ES module. Script files, `.d.ts`, CommonJS, ambient
    // (`declare`) symbols and other languages are never gated.
    fn invisible_to_ts_caller(&self, src: &FileRecord, s: &ResolverSymbol) -> bool {
        src.language.is_js() && s.file_id != src.id
            && !s.exported
            && !s.is_export_default()
            && !s.is_nested_local()
            && !s.is_ambient()
            && matches!(
                s.kind,
                SymbolKind::Function | SymbolKind::Constant | SymbolKind::Class
            )
            && !s.qualified_name().contains("::")
            && self.file_by_id.get(&s.file_id).is_some_and(|f| f.is_module)
    }

    // What the bare-name global tiers (Priority-5, `global_type_ref`) never reach.
    fn hidden_from_global(&self, src: &FileRecord, s: &ResolverSymbol) -> bool {
        self.invisible_to_ts_caller(src, s)
            || (s.file_private && s.file_id != src.id)
            || self.py_locals.contains(s)
            || (src.language == Language::Ruby && s.file_id != src.id && self.in_ruby_test_block(s))
            // A Kotlin function or class outside of all types is in the package or imported.
            || (src.language == Language::Kotlin
                && self.kotlin_package.contains_key(&s.file_id)
                && matches!(s.kind, SymbolKind::Function | SymbolKind::Class)
                && s.qualified_name() == s.name()
                && self.kotlin.level(src.id, s).is_none())
    }

    /// Ruby: `describe 'x' do def output .. end end`. No other file sees such a method, and other
    /// files do not load a `_spec.rb` or `_test.rb` for one that stands outside a block.
    fn in_ruby_test_block(&self, s: &ResolverSymbol) -> bool {
        s.qualified_name().rsplit_once_cc().is_none()
            && matches!(s.kind, SymbolKind::Method | SymbolKind::Function)
            && self.file_by_id.get(&s.file_id).is_some_and(|f| f.path.ends_with("_spec.rb") || f.path.ends_with("_test.rb"))
    }

    /// Whether a C or C++ file defines a function `name` that other files can call.
    fn has_c_function(&self, name: &str) -> bool {
        self.syms_by_name.get(name).into_iter().flatten().any(|s| {
            s.kind == SymbolKind::Function
                && s.exported
                && self.file_by_id.get(&s.file_id).is_some_and(|f| f.language.is_c())
        })
    }

    /// Rust: a type with the traits of its type parameters that the repo has.
    pub(super) fn open_bounds(&self, ty: &str) -> String {
        crate::rust_types::open_bounds(ty, |name| self.rust_traits.contains(name))
    }

    /// Whether a class or one of its bases has a member `name`, a function in a field included.
    fn has_member(&self, class: i64, name: &str, lang: Language) -> bool {
        let has_it = |id: i64| {
            let Some(sym) = self.sym_by_id.get(&id) else { return false };
            self.methods_by_class_id.contains_key(&(id, name))
                || (lang != Language::Java
                    && (self.field_type_by_owner.contains_key(&(sym.name(), name))
                        || self.ts_path_members.contains_key(&(sym.qualified_name(), name))
                        || self.go.field(sym.file_id, sym.name(), name).is_some()
                        || self.syms_by_file_name.get(&(sym.file_id, name)).into_iter().flatten().any(|member| {
                            member.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| *owner == *sym.qualified_name())
                        })))
        };
        if !self.resolved_bases_by_sym_id.contains_key(&class) {
            return has_it(class);
        }
        let mut seen = vec![class];
        let mut at = 0;
        while let Some(&id) = seen.get(at) {
            at += 1;
            if has_it(id) {
                return true;
            }
            for &base in self.resolved_bases_by_sym_id.get(&id).into_iter().flatten() {
                if !seen.contains(&base) {
                    seen.push(base);
                }
            }
        }
        false
    }
}

/// The types each file imports from a library.
#[derive(Clone, Copy)]
pub(super) struct LibraryTypes<'a> {
    pub(super) library_names: &'a HashSet<(i64, &'a str)>,
    pub(super) syms_by_name: &'a SymsByName<'a>,
    pub(super) file_by_id: &'a HashMap<i64, &'a FileRecord>,
    pub(super) kotlin_package: &'a HashMap<i64, usize>,
}

/// The Swift files, full names and types of each `typealias`, by its last name.
type SwiftAliases<'a> = HashMap<&'a str, Vec<(i64, &'a str, &'a str)>>;

/// Swift: a type without the module in front of it: `Triple` for `Basics::Triple`. An owner that the
/// repo knows as a type stays.
pub(super) fn swift_plain<'t>(ty: &'t str, classes: &HashSet<&str>, aliases: &SwiftAliases) -> &'t str {
    match ty.split_once("::") {
        Some((outer, last)) if !classes.contains(outer) && !aliases.contains_key(outer) && !ty.starts_with('@') => last,
        _ => ty,
    }
}

pub(super) fn is_class_like(file_by_id: &HashMap<i64, &FileRecord>, s: &ResolverSymbol) -> bool {
    matches!(
        s.kind,
        SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Interface
            | SymbolKind::Trait
            | SymbolKind::Enum
    ) || (s.kind == SymbolKind::Module
        && file_by_id
            .get(&s.file_id)
            .is_some_and(|f| f.language == Language::Ruby))
}

impl<'a> LibraryTypes<'a> {
    // A type a file imports from a library. Not one the file declares itself, nor, in Kotlin, one of
    // its own package: there the import can be an annotation of the same name (JUnit's `Timeout` in
    // package `okio`).
    pub(super) fn contains(&self, file: &FileRecord, name: &str) -> bool {
        self.library_names.contains(&(file.id, name))
            && !self.syms_by_name.get(name).into_iter().flatten().any(|s| {
                is_class_like(self.file_by_id, s)
                    && (s.file_id == file.id
                        || (file.language == Language::Kotlin
                            && self.kotlin_package.get(&s.file_id) == self.kotlin_package.get(&file.id)))
            })
    }
}

/// A file whose calls are linked.
/// What is known of a class by its name alone. A Python class `Command` is not the `Command` of a Rust
/// file: each file has the classes of its own language and of the others that can use them.
#[derive(Default)]
pub(super) struct ByFamily<T> {
    families: HashMap<Language, T>,
    none: T,
}

impl<T: Default> ByFamily<T> {
    pub(super) fn of_mut(&mut self, language: Language) -> &mut T {
        self.families.entry(language.family()).or_default()
    }

    pub(super) fn of(&self, language: Language) -> &T {
        self.families.get(&language.family()).unwrap_or(&self.none)
    }

    pub(super) fn all(&self) -> impl Iterator<Item = &T> {
        self.families.values()
    }
}

pub(super) struct File<'c, 'a> {
    repo: &'c Repo<'a>,
    file_id: &'c i64,
    src_file: &'c FileRecord,
    known_class_names: &'a HashSet<&'a str>,
    supertypes_by_class: &'a HashMap<&'a str, Vec<&'a str>>,
    file_imports: Option<&'c HashSet<i64>>,
    file_imp_binds: Option<&'c ImportBinds>,
    /// The types of the names bound at module level.
    mod_local_binds: Option<&'c StrMap>,
    /// The types of local names, by function.
    file_fn_scopes: Option<&'c HashMap<&'c str, HashMap<&'c str, &'c str>>>,
    recv_types: RecvTypes<'c, 'c>,
    /// C++: the types of the variables found in headers so far.
    /// By whether the name is called.
    header_globals: std::cell::RefCell<HashMap<bool, HashMap<String, Option<String>>>>,
    /// C++: what the names for other types stand for here, as far as they were looked up.
    cpp_names: std::cell::RefCell<HashMap<&'a str, Option<&'a str>>>,
    /// C: the functions behind a header's `#if .. extern .. #else ..`, by the symbol of the header.
    conditional_defs: std::cell::RefCell<HashMap<i64, Vec<&'a ResolverSymbol>>>,
    /// Rust and C++, where the type of a receiver can be what another call of the file gives.
    calls: Option<crate::callblob::CallsByNumber<'c>>,
    /// The line and the number of each call, in that order.
    calls_by_line: std::cell::OnceCell<Vec<(u32, u32)>>,
    /// The types that calls give, by number. `None` for a call that is being looked at.
    call_types: std::cell::RefCell<HashMap<usize, Option<Option<String>>>>,
    /// What was found for them on the way: their links need it again.
    call_links: std::cell::RefCell<HashMap<usize, (Option<CallResult>, Found<'a>)>>,
    /// How many calls and variables wait for the type of another one.
    waiting: std::cell::Cell<u8>,
    /// A type was not looked up, because it waits for itself or too many others do.
    is_cut: std::cell::Cell<bool>,
    ignored_calls: &'c HashSet<&'static str>,
    // `file_imports` in path order, for the lookups that go through them: a set of file ids has
    // another order in every fresh index, and so would the matches.
    ordered_imports: std::cell::OnceCell<Vec<i64>>,
}

impl<'c, 'a> File<'c, 'a> {
    /// The numbers of the calls of `name` on `line`.
    fn calls_on_line(&self, line: usize, name: &str) -> Vec<usize> {
        let Some(calls) = self.calls.as_ref() else { return Vec::new() };
        let by_line = self.calls_by_line.get_or_init(|| {
            let line = |number: usize| calls.get(number).map_or(0, |call| call.3 as u32);
            let mut all: Vec<(u32, u32)> = (0..calls.len()).map(|number| (line(number), number as u32)).collect();
            all.sort_unstable();
            all
        });
        let from = by_line.partition_point(|&(at, _)| (at as usize) < line);
        let on_line = by_line[from..].iter().take_while(|&&(at, _)| at as usize == line);
        on_line.map(|&(_, number)| number as usize).filter(|&number| calls.get(number).is_some_and(|call| call.2 == name)).collect()
    }

    /// Whether a symbol is of a language that this file can use.
    pub(super) fn can_mean(&self, s: &ResolverSymbol) -> bool {
        self.repo.file_by_id.get(&s.file_id).is_some_and(|f| f.language.can_call(self.src_file.language))
    }

    pub(super) fn imports_by_path(&self) -> Option<&Vec<i64>> {
        let &File { repo, file_imports, ref ordered_imports, .. } = self;
        let &Repo { path_rank, .. } = repo;
        let set = file_imports?;
        Some(ordered_imports.get_or_init(|| {
            let mut ids: Vec<i64> = set.iter().copied().collect();
            ids.sort_unstable_by_key(|id| path_rank.get(id).copied());
            ids
        }))
    }

    /// Java, Kotlin: the return type of method `m` that `class` inherits, with `None` for the
    /// type it is called on. Nothing when the nearest class that has `m` leaves the type open.
    pub(super) fn inherited_return(&self, class: &ResolverSymbol, m: &str) -> Option<Option<&'a str>> {
        let &File { repo, .. } = self;
        let &Repo {
            sym_by_id, methods_by_class_id, resolved_bases_by_sym_id, fn_return_type_by_owner,
            fn_return_owner_conflicts, returns_receiver,
            ..
        } = repo;
        let mut seen = vec![class.id];
        let mut next = 0;
        while next < seen.len() && seen.len() < 64 {
            for &base in resolved_bases_by_sym_id.get(&seen[next]).into_iter().flatten() {
                if seen.contains(&base) {
                    continue;
                }
                seen.push(base);
                if methods_by_class_id.contains_key(&(base, m)) {
                    let key = (sym_by_id.get(&base)?.name(), m);
                    if fn_return_owner_conflicts.contains(&key) {
                        return None;
                    }
                    if returns_receiver.contains(&key) {
                        return Some(None);
                    }
                    return fn_return_type_by_owner.get(&key).map(|t| Some(*t));
                }
            }
            next += 1;
        }
        None
    }

    /// The class of that name, when there is one (of two copies of a source tree, the caller's).
    pub(super) fn only_class_named(&self, name: &str) -> Option<&'a ResolverSymbol> {
        let &File { repo, src_file, .. } = self;
        let &Repo { file_by_id, syms_by_name, .. } = repo;
        let path = |c: &ResolverSymbol| file_by_id.get(&c.file_id).map_or("", |f| f.path.as_str());
        let mut classes: Vec<&ResolverSymbol> =
            syms_by_name.get(name)?.iter().copied().filter(|c| repo.is_class_like(c)).collect();
        let paths: Vec<&str> = classes.iter().map(|c| path(c)).collect();
        prefer_caller_tree(&mut classes, &src_file.path, &paths);
        match classes.as_slice() {
            [class] => Some(*class),
            _ => None,
        }
    }

    /// A Kotlin top-level function of file `id` named `name` is in scope here: same file or
    /// package, or its package imported with `.*` or the name imported.
    pub(super) fn kotlin_fn_visible(&self, id: i64, name: &str) -> bool {
        self.repo.kotlin.level_of(*self.file_id, id, name).is_some()
    }

    /// The member can be used here. A private one of another file is not even a candidate: it
    /// would only keep the member that is meant from being the only one.
    pub(super) fn extension_visible(&self, member: &ResolverSymbol) -> bool {
        let &File { repo, src_file, file_id, file_imports, .. } = self;
        let &Repo { kotlin_package, swift_targets, .. } = repo;
        let id = member.file_id;
        id == *file_id
            || !member.file_private
                && (file_imports.is_some_and(|set| set.contains(&id))
                    || match src_file.language {
                        Language::Swift => swift_targets.get(file_id) == swift_targets.get(&id),
                        Language::Kotlin => {
                            kotlin_package.get(file_id) == kotlin_package.get(&id)
                                || self.kotlin_fn_visible(id, member.name())
                        }
                        _ => true,
                    })
                && (src_file.language != Language::Kotlin
                    || repo.kotlin.reaches(src_file.id, member))
    }

    /// Swift: the type that a name with an owner (`HTTPClient::Response`) or a `typealias` means here.
    /// `None` for any other name: the rules for all languages know those.
    pub(super) fn swift_type(&self, name: &str, owner_caller: &str) -> Option<&'a ResolverSymbol> {
        let &Repo { syms_by_name, swift_targets, swift_aliases, file_by_id, .. } = self.repo;
        let types = SwiftTypes { syms_by_name, swift_targets, swift_aliases, file_by_id };
        let (class, is_plain) = types.find(*self.file_id, self.file_imports, name, owner_caller)?;
        (!is_plain).then_some(class)
    }

    /// Swift: the type of a variable outside all types that the file sees.
    pub(super) fn swift_global(&self, name: &str) -> Option<&'a str> {
        let &Repo { swift_globals, swift_targets, .. } = self.repo;
        let module = swift_targets.get(self.file_id);
        let seen = |file: &i64| self.file_imports.is_some_and(|set| set.contains(file)) || swift_targets.get(file) == module;
        let mut types = swift_globals.get(name)?.iter().filter(|(file, _)| seen(file)).map(|(_, ty)| *ty);
        let ty = types.next()?;
        types.all(|other| other == ty).then_some(ty)
    }

    /// PHP: the file declaring class `name` in this file's namespace, unless a `use`
    /// brings in a different class under that name.
    pub(super) fn php_same_namespace_file(&self, name: &str) -> Option<i64> {
        let &File { repo, file_id, file_imp_binds, .. } = self;
        let &Repo { declared, php_classes, .. } = repo;
        if file_imp_binds.is_some_and(|b| b.contains_key(name)) {
            return None;
        }
        let ns = declared.get(file_id)?;
        php_classes
            .get(format!("{ns}/{name}").as_str())
            .copied()
            .flatten()
            .filter(|fid| fid != file_id)
    }

    /// The result for a call on a name imported from a module that was not found.
    pub(super) fn outside(&self, names: &[&str]) -> CallResult {
        if names.iter().any(|name| self.is_unsure(name)) { CallResult::OutsideGuess } else { CallResult::Outside }
    }

    /// Whether the file imports a name that may be one of the repo. `*`: a whole module.
    pub(super) fn is_unsure(&self, name: &str) -> bool {
        self.repo.unsure_bindings.get(self.file_id).is_some_and(|names| names.contains(name))
    }
}

/// Swift: what the names of types mean.
pub(super) struct SwiftTypes<'m, 'a> {
    pub(super) syms_by_name: &'m SymsByName<'a>,
    pub(super) swift_targets: &'m HashMap<i64, (&'a str, bool, &'a str)>,
    pub(super) swift_aliases: &'m HashMap<&'a str, Vec<(i64, &'a str, &'a str)>>,
    pub(super) file_by_id: &'m HashMap<i64, &'a FileRecord>,
}

impl<'a> SwiftTypes<'_, 'a> {
    /// The type that `name` means in a file, inside `owner_caller`, and whether it is the plain name
    /// of a class.
    pub(super) fn find(
        &self,
        file_id: i64,
        file_imports: Option<&HashSet<i64>>,
        name: &str,
        owner_caller: &str,
    ) -> Option<(&'a ResolverSymbol, bool)> {
        let &SwiftTypes { syms_by_name, swift_targets, swift_aliases, file_by_id } = self;
        let module = |file: i64| swift_targets.get(&file);
        let mut name = name.replace('.', "::");
        let mut is_alias = false;
        for _ in 0..4 {
            let (outer, last) = match name.rsplit_once_cc() {
                Some((outer, last)) => (outer.rsplit_cc().next(), last),
                None => (None, name.as_str()),
            };
            let own = module(file_id);
            let fits_outer = |file: i64, _: &str| {
                file == file_id || file_imports.is_some_and(|set| set.contains(&file)) || module(file) == own
            };
            let fits = |file: i64, full_name: &str| {
                let owner = full_name.rsplit_once_cc().map(|(owner, _)| owner);
                module(file).is_some()
                    && fits_outer(file, full_name)
                    && match (outer, owner) {
                        (Some(outer), Some(owner)) => owner.rsplit_cc().next() == Some(outer),
                        (Some(outer), None) => module(file).is_some_and(|module| module.2 == outer),
                        (None, Some(owner)) => owner_caller.strip_prefix(owner).is_some_and(|rest| rest.starts_with("::")),
                        (None, None) => true,
                    }
            };
            // The class, or what the alias stands for.
            let classes = syms_by_name.get(last).into_iter().flatten().filter(|s| is_class_like(file_by_id, s));
            let classes = classes.map(|s| (s.file_id, s.qualified_name(), Ok(*s)));
            let aliases = swift_aliases.get(last).into_iter().flatten().map(|(file, name, to)| (*file, *name, Err(*to)));
            let mut types: Vec<_> = classes.chain(aliases).filter(|(file, name, _)| fits(*file, name)).collect();
            if types.iter().any(|(file, ..)| module(*file) == own) {
                types.retain(|(file, ..)| module(*file) == own);
            }
            // Inside `Client` the name `Response` is `Client.Response` first.
            if outer.is_none() {
                let nearest = types.iter().map(|(_, name, _)| name.len()).max();
                types.retain(|(_, name, _)| Some(name.len()) == nearest);
            }
            // `Model.Search` with `typealias Model = PackageCollectionsModel`.
            if let (Some(outer), true) = (outer, types.is_empty()) {
                let own_name = |(file, full_name, _): &&(i64, &str, &str)| fits_outer(*file, full_name);
                let mut outers = swift_aliases.get(outer)?.iter().filter(own_name).map(|(_, _, to)| to.rsplit_cc().next().unwrap_or(to));
                let to = outers.next().filter(|to| *to != outer)?;
                if !outers.all(|other| other == to) {
                    return None;
                }
                name = format!("{to}::{last}");
                continue;
            }
            match types.as_slice() {
                &[(_, _, Ok(class))] => return Some((class, !is_alias && outer.is_none())),
                &[(_, _, Err(to))] => name = to.to_string(),
                _ => return None,
            }
            is_alias = true;
        }
        None
    }
}

/// A call that is linked, with what the parser says about its receiver.
pub(super) struct Call<'c, 'a> {
    file: &'c File<'c, 'a>,
    caller_qname: StrRef<'c>,
    /// The receiver without the marks of the parser, which are the fields below.
    receiver: Option<StrRef<'c>>,
    callee_name: StrRef<'c>,
    line: usize,
    arg_count: Option<u8>,
    call_labels: Option<&'c str>,
    /// The call means another function than the one around it, which has the same name (`parser::NOT_ITSELF`).
    not_itself: bool,
    /// C#: how many types the call names, for the method and for the class before it or made by it.
    type_args: (u8, u8),
    src_sym: Option<&'a ResolverSymbol>,
    src_sym_id: Option<i64>,
    src_is_test: bool,
    /// The caller without the functions nested in it: `Svc::run` for `Svc::run::helper`.
    owner_caller: &'c str,
    fn_local_binds: Option<&'c HashMap<&'c str, &'c str>>,
    rb_new_ns: Option<&'c str>,
    /// C++ `X() : rng(seed)`: what is known of `seed`.
    cpp_init: Option<&'c str>,
    recv_is_call: bool,
    /// The path to a receiver that is not just a name: `self.app.store`. Empty when a step has no name.
    path: Option<&'c str>,
    /// JS: the receiver is an element of it: `mixers[0].run()`.
    is_element: bool,
    /// Rust and C++: the number of the call whose result is the receiver.
    made_receiver: Option<usize>,
    number: usize,
    /// Swift: the path to the receiver when there is a call in it.
    swift_value: Option<&'c str>,
    /// C#: a receiver without a name, `(await a.Load()).Run()`.
    csharp_value: Option<&'c str>,
    /// C++ `outputs[i].Amount()`: how many `[i]` there are.
    recv_elements: usize,
    /// C++ `fmt::format()`: the receiver is a namespace or a type.
    recv_is_scope: bool,
    recv_new_obj: Option<&'c str>,
    recv_fn_call: Option<&'c str>,
    /// The receiver is the type of a literal: `"a".m()`.
    recv_literal: bool,
    kt_infix: bool,
    kt_lambdas: Option<&'c str>,
    /// Kotlin: a receiver that is just a name, with the lambdas around it: `{get,routing}call`.
    kt_value: Option<&'c str>,
    java_anon: Option<&'c str>,
    rb_self_only: bool,
    anon_super: Option<&'c str>,
    closure_ty: Option<(String, TySource)>,
}

impl<'c, 'a> Call<'c, 'a> {
    /// Call number `number` of the file.
    fn new(file: &'c File<'c, 'a>, raw: crate::callblob::BorrowedCall<'c>, number: usize) -> Self {
        let (caller_qname_s, receiver_s, callee_name_s, line_val, arg_count, call_labels) = raw;
        let (call_labels, is_marked) = crate::callblob::split_labels(call_labels);
        let (plain_receiver, path) = receiver_s.map(crate::callblob::split_receiver).unzip();
        let receiver_s = plain_receiver;
        let path = path.flatten();
        let &File { repo, src_file, file_id, file_fn_scopes, .. } = file;
        // `mixers[0].run()`: the path is the one of the list.
        let list = path.filter(|_| src_file.language.is_js()).and_then(|path| path.strip_suffix("[]"));
        let is_element = list.is_some();
        let path = match list.map(|list| list.trim_end_matches('.')) {
            Some(list) => Some(list).filter(|list| list.is_empty() || list.contains('.')),
            None => path,
        };
        let kt_value = path.filter(|path| path.starts_with('{') && !crate::parser::lambdas_and_path(path).1.contains(['.', '(']));
        let path = path.filter(|_| kt_value.is_none());
        let &Repo { sym_by_file_qname, syms_by_name, syms_by_file_name, swift_sigs, .. } = repo;
        let caller_qname = &StrRef(caller_qname_s);
        // PHP marks `$this->x()` receivers as `x()`: a call result, typed only by `x`'s
        // return type. Strip the marker so every other rule sees the plain name.
        // Other languages keep their receivers as parsed (`base()` in Rust).
        let is_php = src_file.language == Language::Php;
        // PHP marks `redirect()->m()` receivers as `@fncall:redirect`: a plain function's result.
        let recv_fn_call = receiver_s.filter(|_| is_php).and_then(|r| r.strip_prefix("@fncall:"));
        let receiver_s = recv_fn_call.or(receiver_s);
        let literal = receiver_s.and_then(|r| r.strip_prefix(crate::parser::LITERAL_RECEIVER));
        let receiver_s = literal.or(receiver_s);
        // Swift `self.provider.container().run()`: the last name for the rules by name.
        let swift_value = receiver_s.filter(|r| src_file.language == Language::Swift && r.contains("()"));
        let receiver_s = swift_value.and_then(|path| path.rsplit('.').next()).map(|last| last.trim_end_lit("()")).or(receiver_s);
        let csharp_value = receiver_s.filter(|_| src_file.language == Language::CSharp).and_then(|r| r.strip_prefix(crate::parser::CSHARP_VALUE));
        let receiver_s = if csharp_value.is_some() { Some(crate::parser::LOST_RECEIVER) } else { receiver_s };
        // Kotlin `a shr b`: an infix call whose receiver type the parser does not know.
        // Only the Kotlin extension tier below resolves it.
        let kt_infix =
            src_file.language == Language::Kotlin && receiver_s == Some("@infix");
        let receiver_s = if kt_infix { None } else { receiver_s };
        // Kotlin `@kl:param,routing`: a bare call inside the trailing lambdas of those
        // callees, whose lambda receivers are implicit receivers of the call.
        let kt_lambdas = receiver_s
            .filter(|_| src_file.language == Language::Kotlin)
            .and_then(|r| r.strip_prefix("@kl:"));
        let receiver_s = if kt_lambdas.is_some() { None } else { receiver_s };
        // Java `@anon:T`: a bare call inside `new T() { .. }`, resolved on `T` and its
        // ancestors first, then as any bare call.
        let java_anon = receiver_s
            .filter(|_| src_file.language == Language::Java)
            .and_then(|r| r.strip_prefix("@anon:"));
        let receiver_s = if java_anon.is_some() { None } else { receiver_s };
        // Ruby `@rbself`: a receiver name that is no local (`scope.x`), a call on `self`
        // resolved on the caller's class and its ancestors only.
        let rb_self_only =
            src_file.language == Language::Ruby && receiver_s == Some("@rbself");
        let receiver_s = if rb_self_only { None } else { receiver_s };
        // Ruby `@new:Gem` (`Gem::Version.new`), C# and Java `@new:Outer` (`new Outer.Inner()`):
        // a constructor call whose class sits under that namespace or class.
        let (receiver_s, rb_new_ns) = match receiver_s {
            Some(r)
                if (matches!(src_file.language, Language::Ruby | Language::CSharp | Language::Java) || src_file.language.is_js())
                    && r.starts_with("@new:") =>
            {
                (Some("@new"), Some(&r["@new:".len()..]))
            }
            other => (other, None),
        };
        let cpp_init = receiver_s
            .filter(|_| src_file.language == Language::Cpp)
            .and_then(|r| r.strip_prefix(crate::parser::CPP_INIT)?.split_once('.'))
            .map(|(_, given)| given);
        let receiver_s = if cpp_init.is_some() { Some("@new") } else { receiver_s };
        // `super@Base`: `super` in an anonymous class that extends `Base`.
        let anon_super = receiver_s.and_then(|r| r.strip_prefix("super@"));
        // Swift closure parameters (`{ result in result.check(..) }`): `@clt:<Type>:<name>`
        // or `@cl:<callee>:<i>:<name>`, typed by the closure `callee` takes.
        let (receiver_s, closure_ty): (Option<&str>, Option<(String, TySource)>) =
            match receiver_s.filter(|_| src_file.language == Language::Swift || anon_super.is_some()) {
                Some(_) if anon_super.is_some() => {
                    let base = anon_super.filter(|ty| !ty.is_empty());
                    (Some("@super"), base.map(|ty| (ty.to_string(), TySource::Hierarchy)))
                }
                Some(r) if r.starts_with("@clt:") => {
                    let (ty, name) = r["@clt:".len()..].split_once(':').unwrap_or(("", r));
                    (Some(name), (!ty.is_empty()).then(|| (ty.to_string(), TySource::Hierarchy)))
                }
                Some(r) if r.starts_with("@cl:") => {
                    let mut it = r["@cl:".len()..].splitn(3, ':');
                    let (callee, idx, name) = (it.next(), it.next(), it.next());
                    let ty = callee.zip(idx.and_then(|i| i.parse::<usize>().ok())).and_then(|(c, i)| {
                        let mut found: Option<&str> = None;
                        for d in syms_by_name.get(c).into_iter().flatten() {
                            let Some(t) = swift_sigs
                                .get(&d.id)
                                .and_then(|sig| crate::swift_args::closure_param_type(sig, i))
                            else {
                                continue;
                            };
                            match found {
                                None => found = Some(t),
                                Some(f) if f != t => return None,
                                _ => {}
                            }
                        }
                        found.map(|t| (t.to_string(), TySource::Scoped))
                    });
                    (name.or(Some(r)), ty)
                }
                _ => (receiver_s, None),
            };
        // Java marks `x.builder().m()` receivers the same way (`builder()`), and Rust does when
        // the function also has a variable of that name.
        let recv_is_call = recv_fn_call.is_some()
            || (is_php || matches!(src_file.language, Language::Java | Language::CSharp | Language::Kotlin | Language::Rust | Language::C | Language::Cpp))
                && receiver_s.is_some_and(|r| r.len() > 2 && r.ends_with("()"));
        let is_c = src_file.language.is_c();
        let recv_elements = receiver_s.filter(|_| is_c).map_or(0, |r| (r.len() - r.trim_end_matches("[]").len()) / 2);
        let recv_is_scope = is_c && receiver_s.is_some_and(|r| r.ends_with("::"));
        // PHP marks `(new X(...))->m()` receivers as `new X`: an instance of `X`, not `X::m()`.
        let recv_new_obj = receiver_s.filter(|_| is_php).and_then(|r| r.strip_prefix("new "));
        let receiver = receiver_s
            .map(|r| match recv_new_obj {
                Some(ty) => ty,
                None if (recv_is_call && recv_fn_call.is_none()) || recv_is_scope => &r[..r.len() - 2],
                None if recv_elements > 0 => &r[..r.len() - 2 * recv_elements],
                None => r,
            })
            .map(StrRef);
        let callee_name = &StrRef(callee_name_s);
        let line = &line_val;
        // JS: a `beforeAll(() => { .. })` in a function is run by it.
        let around = crate::parser::around_js_test(caller_qname_s).filter(|_| src_file.language.is_js());
        let src_sym = repo.symbol_at(*file_id, caller_qname, *line).or_else(|| repo.symbol_at(*file_id, around?, *line));
        let src_sym_id = src_sym.map(|s| s.id);
        let src_is_test = src_file.is_test || src_sym.map(|s| s.is_test).unwrap_or(false);
        // For `this`/`super`/class-owner inference, strip trailing `@nested` segments so
        // `Svc::run::helper` resolves class owner `Svc` just like `Svc::run`.
        let owner_caller: &str = {
            let mut cur = caller_qname.as_str();
            // JS: and that of a test in a function is that of the function.
            if let Some(around) = around.filter(|around| sym_by_file_qname.get(&(*file_id, *around)).is_some()) {
                cur = around;
            }
            while let Some(sym) = sym_by_file_qname.get(&(*file_id, cur)).copied() {
                // Python: the `self` of a function in a method is that of the method.
                let is_python_local = sym.kind == SymbolKind::Function && repo.py_locals.contains(sym);
                if !sym.is_nested_local() && !is_python_local {
                    break;
                }
                if let Some((parent, _)) = cur.rsplit_once_cc() {
                    cur = parent;
                } else {
                    break;
                }
            }
            cur
        };
        let has_blocks = matches!(src_file.language, Language::Cpp | Language::Go) || src_file.language.is_js();
        let scope = if has_blocks && caller_qname == "<module>" { crate::parser::CPP_LOOSE_BLOCK } else { caller_qname.as_str() };
        let fn_local_binds = file_fn_scopes.and_then(|m| m.get(scope));
        // The parser records `a.b().c()` as `c` and then `b`.
        let made_receiver = file.calls.as_ref().filter(|_| recv_is_call).and_then(|calls| {
            let (caller, _, callee, made_on, ..) = calls.get(number + 1)?;
            let mut made_by = plain_receiver?.strip_suffix("()")?;
            if src_file.language == Language::CSharp {
                made_by = made_by.rsplit('.').next().unwrap_or(made_by);
            }
            (caller == caller_qname_s && made_by == callee && made_on <= line_val).then_some(number + 1)
        });
        // Where one name has one function, `self.run()` in `run` is a call of itself that never ends.
        let on_itself = receiver.as_deref().is_none_or(|r| matches!(r, "this" | "self" | "Self"));
        // `children.forEach(this::walk)` hands the function over, and without children it is not called. It is this one,
        // unless the class has another.
        let hands_over = arg_count.is_none() && matches!(src_file.language, Language::Java | Language::Kotlin);
        let is_only_one = || {
            let class = caller_qname.rsplit_once_cc().map(|(class, _)| class);
            let is_other = |s: &&ResolverSymbol| Some(s.id) != src_sym_id && s.qualified_name() == caller_qname.as_str();
            (on_itself || class.is_some_and(|class| receiver.as_deref() == class.rsplit_cc().next()))
                && !syms_by_file_name.get(&(*file_id, callee_name.as_str())).is_some_and(|named| named.iter().any(is_other))
        };
        Call {
            file,
            caller_qname: *caller_qname,
            receiver,
            callee_name: *callee_name,
            line: line_val,
            arg_count,
            call_labels,
            not_itself: is_marked && if hands_over { !is_only_one() } else { has_overloads(src_file.language) || !on_itself },
            type_args: call_labels.filter(|_| src_file.language == Language::CSharp).map_or((0, 0), named_types),
            src_sym,
            src_sym_id,
            src_is_test,
            owner_caller,
            fn_local_binds,
            rb_new_ns,
            cpp_init,
            recv_is_call,
            path,
            is_element,
            made_receiver,
            number,
            swift_value,
            csharp_value,
            recv_elements,
            recv_is_scope,
            recv_new_obj,
            recv_fn_call,
            recv_literal: literal.is_some(),
            kt_infix,
            kt_lambdas,
            kt_value,
            java_anon,
            rb_self_only,
            anon_super,
            closure_ty,
        }
    }

    /// What call number `number` gives: what the function that it links to returns. A type by the
    /// name of the function alone may be that of another class.
    pub(super) fn type_of_call(&self, number: usize, barrel_cache: &mut BarrelCache) -> Option<String> {
        let file = self.file;
        if let Some(known) = file.call_types.borrow().get(&number) {
            file.is_cut.set(file.is_cut.get() || known.is_none());
            return known.clone().flatten();
        }
        let raw = file.calls.as_ref()?.get(number)?;
        let waiting = file.waiting.get();
        if waiting > 12 {
            file.is_cut.set(true);
            return None;
        }
        // `auto tx = tx.next()` waits for itself.
        file.call_types.borrow_mut().insert(number, None);
        file.waiting.set(waiting + 1);
        let was_cut = file.is_cut.replace(false);
        let call = Call::new(file, raw, number);
        let element = if file.src_file.language == Language::Cpp { call.cpp_held_element(barrel_cache) } else { None };
        let ty = element.or_else(|| {
            let mut found = Found::default();
            let ended = call.find(&mut found, barrel_cache);
            let ty = call.returned_type(&found);
            if !file.is_cut.get() {
                file.call_links.borrow_mut().insert(number, (ended, found));
            }
            ty
        });
        file.is_cut.set(was_cut || file.is_cut.get());
        file.waiting.set(waiting);
        file.call_types.borrow_mut().insert(number, Some(ty.clone()));
        ty
    }

    /// The declarations that the call can reach. The result when the search ends here.
    fn find(&self, found: &mut Found<'a>, barrel_cache: &mut BarrelCache) -> Option<CallResult> {
        let ended = match self.receiver {
            Some(recv) => on_receiver(self, recv, found, barrel_cache),
            None => without_receiver(self, found, barrel_cache),
        };
        found.resolved.retain(|(dst, ..)| !self.leaves_out(dst));
        ended
    }

    fn returned_type(&self, found: &Found<'a>) -> Option<String> {
        let &File { repo, src_file, .. } = self.file;
        if src_file.language == Language::CSharp {
            return self.csharp_result(found);
        }
        if src_file.language == Language::Cpp {
            if found.resolved.is_empty() {
                return self.cpp_library_result();
            }
            // `Params()`: the function of a header, not the struct `outer::Params`.
            if self.receiver.is_none() && found.resolved.iter().all(|(dst, _, _)| repo.is_class_like(dst)) {
                if let Some(declared) = self.cpp_header_global(&self.callee_name, true) {
                    return Some(declared);
                }
            }
        }
        let mut returned = found.resolved.iter().map(|(dst, _, _)| {
            if src_file.language == Language::Cpp {
                return repo.cpp_returns(dst);
            }
            let (owner, name) = dst.qualified_name().rsplit_once_cc()?;
            let key = (owner.rsplit_cc().next().unwrap_or(owner), name);
            if repo.fn_return_owner_conflicts.contains(&key) {
                return None;
            }
            repo.fn_return_type_by_owner.get(&key).copied()
        });
        let first = returned.next()??;
        returned.all(|ty| ty == Some(first)).then(|| first.to_string())
    }

    /// The Java overload the argument types prove, when the call shows them.
    pub(super) fn java_pick(&self, cands: &[&ResolverSymbol]) -> Option<usize> {
        let &Call { file, call_labels, .. } = self;
        let &Repo {
            java_overload_params, syms_by_name, fn_return_type_by_owner, ..
        } = file.repo;
        let supertypes_by_class = file.supertypes_by_class;
        let known_class_names = file.known_class_names;
        let hints = call_labels.as_deref()?.strip_prefix("@jargs:")?;
        // `~Duration:Duration`: not if the repo has a class `Duration`, `~toFile():File`: not if a
        // method `toFile` of the repo gives something else.
        let is_of_jdk = |name: &str, ty: &str| match name.strip_suffix("()") {
            None => file.repo.library_types.library_names.contains(&(*file.file_id, name)) || !known_class_names.contains(name),
            Some(method) => !syms_by_name.get(method).into_iter().flatten().any(|s| {
                let owner = s.qualified_name().rsplit_once_cc().map_or("", |(owner, _)| owner.rsplit_cc().next().unwrap_or(owner));
                fn_return_type_by_owner.get(&(owner, method)).is_some_and(|gives| *gives != ty)
            }),
        };
        let mut hints: Vec<&str> = hints.split(',').collect();
        // `FileTimes.toInstant(..)`: only when the class has one method of that name.
        let own = self.owner_caller.rsplit_once_cc().map_or("", |(class, _)| class.rsplit_cc().next().unwrap_or(class));
        let result = |call: &str| {
            let (class, name) = call.split_once('.')?;
            let key = (if class.is_empty() { own } else { class }, name);
            let is_only = file.repo.syms_by_type_method.get(&key).is_some_and(|methods| methods.len() == 1);
            let ty = fn_return_type_by_owner.get(&key).filter(|_| is_only)?;
            crate::java_overload::hint_of_type(ty, 0).map(|_| *ty)
        };
        for hint in &mut hints {
            if let Some(call) = hint.strip_prefix(crate::java_overload::RESULT_HINT) {
                *hint = result(call).unwrap_or("?");
            }
            if let Some((name, ty)) = hint.strip_prefix(crate::java_overload::JDK_HINT).and_then(|hint| hint.split_once(':')) {
                *hint = if is_of_jdk(name, ty) { ty } else { "?" };
            }
        }
        let types = crate::java_overload::JavaTypes {
            supertypes: &|c| supertypes_by_class.get(c),
            is_repo_class: &|c| known_class_names.contains(c),
        };
        let params: Vec<_> = cands.iter().map(|m| java_overload_params.get(&m.id)).collect();
        types.pick(&params, &hints)
    }

    /// The receiver is a member of another object than the caller's own: `a.store` or `self.app.store`,
    /// not `self.store`.
    pub(super) fn is_on_other_object(&self) -> bool {
        self.path.is_some_and(|path| match path.split_once('.') {
            Some(("self" | "this" | "cls", member)) => member.contains('.'),
            _ => true,
        })
    }

    /// The receiver names a type: `Type.m()`, `T::m()`.
    pub(super) fn names_type(&self) -> bool {
        self.recv_new_obj.is_none() && !self.recv_literal && self.receiver
        .as_deref()
        // Go: `web.Pool` is the type, `s.Pool` a field.
        .filter(|r| {
            let is_type = || self.path.is_none() && r.rsplit_once('.').is_none_or(|(of, _)| self.file.repo.go_package(of, *self.file.file_id).is_some());
            self.file.src_file.language != Language::Go || is_type()
        })
        .map(|r| {
            let tail = r
                .trim()
                .trim_end_lit("::")
                .rsplit_cc()
                .next()
                .unwrap_or("")
                .rsplit('.')
                .next()
                .unwrap_or("");
            tail.chars()
                .next()
                .map(|c| c.is_ascii_uppercase())
                .unwrap_or(false)
        })
        .unwrap_or(false)
    }

    /// Code that is no test does not call one.
    pub(super) fn sees(&self, dst: &ResolverSymbol) -> bool {
        self.src_is_test || !dst.is_test && self.file.repo.file_by_id.get(&dst.file_id).is_some_and(|file| !file.is_test)
    }

    /// Whether a function takes the arguments of the call, in a language that picks one of several
    /// functions by them.
    pub(super) fn takes(&self, dst: &ResolverSymbol) -> bool {
        !self.leaves_out(dst) && (!picks_by_arg_count(self.file.src_file.language) || self.fits_args(dst) && self.takes_types(dst))
    }

    /// Whether the call cannot mean this function: it is the one around the call, or in Go one of another build.
    pub(super) fn leaves_out(&self, dst: &ResolverSymbol) -> bool {
        let File { repo, file_id, .. } = self.file;
        self.not_itself && Some(dst.id) == self.src_sym_id || !repo.go.builds.has_both(**file_id, dst.file_id)
    }

    /// Whether each of these functions, which take the arguments, may be linked as a guess: there are at most three, with the
    /// one around the call, which the call cannot mean.
    pub(super) fn few_fit(&self, hits: &[&ResolverSymbol]) -> bool {
        let is_overload = |own: &ResolverSymbol| {
            self.arg_count.is_none_or(|k| own.matches_arity(k)) && hits.iter().any(|s| s.qualified_name() == own.qualified_name())
        };
        at_most(if self.not_itself && self.src_sym.is_some_and(is_overload) { 2 } else { 3 }, hits)
    }

    /// Whether the number of the arguments and, in Kotlin, what they show of their types fit the parameters.
    pub(super) fn fits_args(&self, dst: &ResolverSymbol) -> bool {
        !self.leaves_out(dst) && self.arg_count.is_none_or(|k| dst.matches_arity(k)) && self.kotlin_fit(dst).is_none_or(|fit| fit.is_some())
    }

    /// The same for a C# extension method, whose first parameter is the receiver.
    pub(super) fn extension_takes(&self, dst: &ResolverSymbol) -> bool {
        !self.leaves_out(dst) && self.arg_count.is_none_or(|k| dst.matches_arity(k.saturating_add(1))) && self.takes_types(dst)
    }

    /// C#: `NoOp()` is another method than `NoOp<T>()`.
    fn takes_types(&self, dst: &ResolverSymbol) -> bool {
        self.file.src_file.language != Language::CSharp
            || !matches!(dst.kind, SymbolKind::Method | SymbolKind::Function)
            || dst.takes_types(self.type_args.0)
    }

    /// C#: the call can mean the class: `new Box()` does not make a `Box<T>`.
    pub(super) fn names_class(&self, class: &ResolverSymbol) -> bool {
        self.file.src_file.language != Language::CSharp || class.type_param_count() == self.type_args.1
    }

    /// No file can use another file's private member, however the receiver was typed.
    pub(super) fn closed_here(&self, dst: &ResolverSymbol) -> bool {
        let &Call { file, .. } = self;
        let &File { file_id, .. } = file;
        dst.file_private && dst.file_id != *file_id
    }

    pub(super) fn lookup_local_bind(&self, var: &str) -> Option<&'c str> {
        // Kotlin: `val sink = files.sink()` does not hide a function `sink`.
        let is_kotlin = self.file.src_file.language == Language::Kotlin;
        self.nearest_local(var).filter(|ty| hides(var, ty) && !(is_kotlin && ty.starts_with(crate::parser::VALUE_PATH)))
    }

    fn nearest_local(&self, var: &str) -> Option<&'c str> {
        self.nearest_fn_local(var).or_else(|| self.file.mod_local_binds.and_then(|m| m.get(var)).and_then(|v| self.type_here(v)))
    }

    /// A local of the calling function, of one around it or of a loose block.
    fn nearest_fn_local(&self, var: &str) -> Option<&'c str> {
        if let Some(v) = self.fn_local_binds.and_then(|m| m.get(var)).and_then(|v| self.type_here(v)) {
            return Some(v);
        }
        if let Some(scopes) = self.file.file_fn_scopes {
            let mut cur: &str = self.caller_qname.as_str();
            while let Some((parent, _)) = cur.rsplit_once_cc() {
                if let Some(v) = scopes.get(parent).and_then(|m| m.get(var)).and_then(|v| self.type_here(v)) {
                    return Some(v);
                }
                cur = parent;
            }
        }
        self.js_block_bind(self.line, var)
    }

    /// Whether the call is where a local of that name holds, of which only the name is known.
    pub(super) fn is_untyped_local(&self, var: &str) -> bool {
        self.nearest_recv_local(self.line, var) == Some(crate::parser::UNTYPED_LOCAL)
    }

    /// `lookup_local_bind` without the variables of the whole file.
    pub(super) fn lookup_fn_local(&self, var: &str) -> Option<&'c str> {
        self.nearest_fn_local(var).filter(|ty| hides(var, ty))
    }

    /// JS, Kotlin: a variable of a closure or block that is in no indexed function, `describe('..', () => { .. })`.
    fn js_block_bind(&self, line: usize, var: &str) -> Option<&'c str> {
        let language = self.file.src_file.language;
        let scopes = self.file.file_fn_scopes.filter(|_| language.is_js() || language == Language::Kotlin)?;
        self.type_on(line, scopes.get(crate::parser::CPP_LOOSE_BLOCK)?.get(var)?)
    }

    /// Ruby: whether a class above one of the classes around the call has a class or module of the called name.
    fn ruby_inherits_constant(&self) -> bool {
        let &Repo { syms_by_name, .. } = self.file.repo;
        let supertypes_by_class = self.file.supertypes_by_class;
        let mut above: Vec<&str> = self.caller_qname.as_str().split("::").collect();
        let mut at = 0;
        while let Some(class) = above.get(at).copied() {
            at += 1;
            for base in supertypes_by_class.get(class).into_iter().flatten() {
                if !above.contains(base) {
                    above.push(base);
                }
            }
        }
        let owner = |s: &ResolverSymbol| s.qualified_name().rsplit_once_cc().map(|(outer, _)| outer.rsplit_cc().next().unwrap_or(outer).to_string());
        syms_by_name.get(self.callee_name.as_str()).into_iter().flatten().any(|s| owner(s).is_some_and(|owner| above.contains(&owner.as_str())))
    }

    /// JS and Ruby: the lines of the nearest block around `line`, in no indexed function, that declares the name. A class
    /// of JS also belongs to a block that is an indexed function.
    fn block_with(&self, name: &str, line: usize) -> Option<(usize, usize)> {
        let types = self.file.file_fn_scopes?.get(crate::parser::CPP_LOOSE_BLOCK)?.get(name)?;
        crate::parser::block_on_line(types, line).map(|(lines, _)| lines)
    }

    /// JS: of several classes of that name in the file, the one of the nearest block.
    pub(super) fn nearest_js_class(&self, name: &str) -> Option<&'a ResolverSymbol> {
        let &File { repo, file_id, src_file, .. } = self.file;
        let classes = repo.syms_by_file_name.get(&(*file_id, name)).filter(|same| same.len() > 1 && src_file.language.is_js())?;
        let here = self.block_with(name, self.line);
        let mut near = classes.iter().copied().filter(|s| repo.is_class_like(s) && self.block_with(name, s.start_line as usize) == here);
        // The methods of two classes with one full name, `it('a', () => { class Model {} })`, are not told apart.
        let has_twin = |class: &ResolverSymbol| classes.iter().any(|s| s.id != class.id && s.qualified_name() == class.qualified_name());
        near.next().filter(|class| near.next().is_none() && !has_twin(class))
    }

    /// JS: of the links in `edges[from..]` only those to the nearest class of a name. Two `describe` blocks can each have
    /// a `class Model`.
    fn keep_nearest_classes(&self, edges: &mut Vec<ResolvedEdge>, from: usize, results: &mut CallResults) {
        let &File { repo, file_id, src_file, .. } = self.file;
        if !src_file.language.is_js() || edges.len() == from {
            return;
        }
        let is_type = |s: &ResolverSymbol| matches!(s.kind, SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::TypeAlias);
        // The class that is linked, or that has the linked method.
        let class_of = |edge: &ResolvedEdge| {
            let to = *repo.sym_by_id.get(&edge.dst_symbol_id?)?;
            if to.file_id != *file_id || is_type(to) {
                return Some(to).filter(|to| to.file_id == *file_id);
            }
            let (owner, _) = to.qualified_name().rsplit_once_cc()?;
            let same_name = repo.syms_by_file_name.get(&(*file_id, owner.rsplit_cc().next()?))?;
            same_name.iter().copied().find(|class| is_type(class) && class.spans(to.start_line as usize))
        };
        let classes: Vec<Option<&ResolverSymbol>> = edges[from..].iter().map(class_of).collect();
        let is_near = |class: &ResolverSymbol| self.block_with(class.name(), class.start_line as usize) == self.block_with(class.name(), self.line);
        // `Model.make()` where another `Model` is declared around the call.
        let is_named = |class: &ResolverSymbol| [Some(&self.callee_name), self.receiver.as_ref()].into_iter().flatten().any(|name| name.as_str() == class.name());
        let is_hidden = |class: &ResolverSymbol| {
            let others = || classes.iter().flatten().any(|other| other.name() == class.name() && is_near(other));
            !is_near(class) && (others() || is_named(class) && self.block_with(class.name(), self.line).is_some())
        };
        let mut hidden = classes.iter().map(|class| class.is_some_and(is_hidden));
        let mut at = 0;
        edges.retain(|_| {
            at += 1;
            at <= from || !hidden.next().unwrap_or(false)
        });
        if edges.len() == from {
            results.set(CallResult::NotVisible);
        }
    }

    /// JS and Ruby: whether the nearest block that declares the called name declares this function of the file. Two tests have
    /// their own `function done() {}`.
    pub(super) fn is_of_nearest_block(&self, function: &ResolverSymbol) -> bool {
        let name = self.callee_name.as_str();
        self.block_with(name, function.start_line as usize) == self.block_with(name, self.line)
    }

    /// The type that another block of the function gives to a variable of this name, when nothing is
    /// known of the one here.
    pub(super) fn type_elsewhere(&self, var: &str) -> Option<&'c str> {
        let language = self.file.src_file.language;
        let untyped = if language == Language::Swift { "@local" } else { crate::parser::UNTYPED_LOCAL };
        // The path to a Kotlin value may lead nowhere.
        let is_open = |ty: &str| ty == untyped || language == Language::Kotlin && ty.starts_with(crate::parser::VALUE_PATH);
        if !language.is_js() && !self.nearest_recv_local(self.line, var).is_some_and(is_open) {
            return None;
        }
        let scopes = self.file.file_fn_scopes?;
        // Swift: `var name = name[...]` is no `String` any more.
        let fits = |ty: &&str| language != Language::Swift || self.file.known_class_names.contains(ty.rsplit('.').next().unwrap_or(ty));
        let of = |scope: &str| scopes.get(scope)?.get(var).and_then(|types| crate::parser::type_in_other_block(types)).filter(fits);
        let mut scope = self.caller_qname.as_str();
        loop {
            if let Some(ty) = of(scope) {
                return Some(ty);
            }
            match scope.rsplit_once_cc() {
                Some((outer, _)) => scope = outer,
                None => return of(crate::parser::CPP_LOOSE_BLOCK),
            }
        }
    }

    /// The type of a local variable on the line of the call.
    pub(super) fn type_here(&self, types: &'c str) -> Option<&'c str> {
        self.type_on(self.line, types)
    }

    fn type_on(&self, line: usize, types: &'c str) -> Option<&'c str> {
        if !self.file.src_file.language.types_on_lines() {
            return Some(types);
        }
        crate::parser::type_on_line(types, line)
    }

    /// Receiver / value-type lookups: like `lookup_local_bind`, but destructuring-pattern
    /// locals (`@destr:`, `@param:`, `@local:pattern`) are transparent (the walk continues
    /// to enclosing scopes), so
    /// `x.foo()` resolves exactly as it did before destructured names were recorded.
    pub(super) fn lookup_recv_bind(&self, var: &str) -> Option<&'c str> {
        Some(self.plain_bind(self.recv_bind_on(self.line, var)?))
    }

    /// JS: `setUp.call(this)` with a function `setUp`. Every function has this method.
    fn is_on_js_function(&self) -> bool {
        let &File { repo, file_id, file_imp_binds, src_file, .. } = self.file;
        let is_on_name = self.call_labels == Some(crate::parser::JS_ON_NAME) && src_file.language.is_js();
        let Some(on) = self.receiver.as_ref().map(StrRef::as_str).filter(|_| is_on_name) else { return false };
        if let Some(bound) = self.lookup_fn_local(on) {
            return bound.starts_with("@fn:");
        }
        let imported = file_imp_binds.and_then(|binds| binds.get(on));
        let (file, name) = imported.map_or((*file_id, on), |(file, name)| (file, name.unwrap_or(on)));
        repo.syms_by_file_name.get(&(file, name)).into_iter().flatten().any(|s| s.kind == SymbolKind::Function)
    }

    /// JS: `get` in `return { get: () => 1 }`.
    pub(super) fn is_in_js_object(&self, s: &ResolverSymbol) -> bool {
        self.file.src_file.language.is_js() && s.kind == SymbolKind::Method
    }

    /// JS: only the function `make` gives the object with the `get` of `make::get`. Whether `value` can be that object: it
    /// is what `make` gives, or `make` is imported from another file.
    pub(super) fn can_have_js_object_of(&self, method: &ResolverSymbol, value: &str) -> bool {
        let &File { repo, file_id, file_imp_binds, .. } = self.file;
        let Some((mut owner, _)) = method.qualified_name().rsplit_once_cc().filter(|_| self.is_in_js_object(method)) else { return true };
        let named = |name: &str| repo.sym_by_file_qname.get(&(method.file_id, name)).copied();
        let mut maker = None;
        loop {
            maker = named(owner).filter(|s| s.kind == SymbolKind::Function).or(maker);
            let Some((outer, _)) = owner.rsplit_once_cc() else { break };
            owner = outer;
        }
        let Some(maker) = maker else { return true };
        if method.file_id != *file_id {
            // `const make = require('./make')` has the name of no function there.
            let mut imports = file_imp_binds.into_iter().flat_map(|binds| binds.targets()).filter(|(file, _)| *file == method.file_id);
            return imports.any(|(_, name)| name == maker.name() || named(name).is_none());
        }
        let is_made = |ty: &str| ty.strip_prefix(crate::parser::VALUE_PATH).and_then(|path| path.strip_suffix("()")).unwrap_or(ty) == maker.name();
        self.lookup_recv_bind(value).is_some_and(is_made)
    }

    /// JS: whether `receiver.f()` can call the plain function `f` of this file. `controller` can have it for
    /// `const controller = useDrag()` when `f` stands in `useDrag`. A function outside of others is the member of a value
    /// only when the file puts it in one, `{ f }` or `exports.f = f`.
    pub(super) fn can_hold_js_function(&self, function: &ResolverSymbol, receiver: &str) -> bool {
        let &File { repo, file_id, src_file, mod_local_binds, .. } = self.file;
        if !src_file.language.is_js() || function.kind != SymbolKind::Function {
            return true;
        }
        let name_end = |text: &str| text.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$'))).unwrap_or(text.len());
        let root = &receiver[..name_end(receiver)];
        let mut holders = repo.syms_by_file_name.get(&(*file_id, root)).into_iter().flatten();
        if matches!(root, "exports" | "module" | "this" | "self") || holders.any(|holder| holder.spans(function.start_line as usize)) {
            return true;
        }
        let Some((makers, _)) = function.qualified_name().rsplit_once_cc() else {
            return mod_local_binds.is_some_and(|binds| binds.get(&format!(".{}", function.name())).is_some());
        };
        let is_made = |value: &str| value.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$'))).any(|word| !word.is_empty() && makers.split("::").any(|maker| maker == word));
        self.path.is_some_and(is_made) || self.lookup_recv_bind(root).is_some_and(is_made)
    }

    /// Kotlin: `lookup_recv_bind` for a name with lambdas around it, which is no local that is declared before.
    pub(super) fn lookup_file_bind(&self, var: &str) -> Option<&'c str> {
        let ty = self.file.mod_local_binds?.get(var).and_then(|ty| self.type_here(ty))?;
        crate::parser::says_type(ty).then(|| self.plain_bind(ty))
    }

    fn plain_bind(&self, ty: &'c str) -> &'c str {
        let &Repo { swift_aliases, kotlin_aliases, .. } = self.file.repo;
        match self.file.src_file.language {
            Language::Swift => swift_plain(ty, self.file.known_class_names, swift_aliases),
            Language::Kotlin => kotlin_aliases.get(ty).copied().unwrap_or(ty),
            Language::Rust => crate::rust_types::open_result(ty, |name| self.file.known_class_names.contains(name)),
            Language::TypeScript | Language::Tsx => ty.strip_prefix(crate::parser::TS_OBJECT).and_then(|object| object.split_once(':')).map_or(ty, |(ty, _)| ty),
            _ => ty,
        }
    }

    /// TypeScript: the called function in the object that the variable `var` of a declared type holds.
    pub(super) fn in_typed_object(&self, var: &str) -> Option<&'a ResolverSymbol> {
        let (_, object) = self.recv_bind_on(self.line, var)?.strip_prefix(crate::parser::TS_OBJECT)?.split_once(':')?;
        let name = format!("{object}::{}", self.callee_name);
        self.file.repo.sym_by_file_qname.get(&(*self.file.file_id, name.as_str())).copied()
    }

    /// `lookup_recv_bind` as if the call were on `line`.
    fn recv_bind_on(&self, line: usize, var: &str) -> Option<&'c str> {
        self.nearest_recv_local(line, var).filter(|ty| crate::parser::says_type(ty))
    }

    fn nearest_recv_local(&self, line: usize, var: &str) -> Option<&'c str> {
        let &Call { file, ref caller_qname, fn_local_binds, .. } = self;
        let &File { mod_local_binds, file_fn_scopes, .. } = file;
        let keep = |v: &str| {
            !v.starts_with("@destr:")
                && !v.starts_with("@param:")
                && v != crate::parser::TS_PATTERN_LOCAL_TAG
        };
        if let Some(v) = fn_local_binds
            .and_then(|m| m.get(var))
            .and_then(|v| self.type_on(line, v))
            .filter(|v| keep(v))
        {
            return Some(v);
        }
        if let Some(scopes) = file_fn_scopes {
            let mut cur: &str = caller_qname.as_str();
            while let Some((parent, _)) = cur.rsplit_once_cc() {
                if let Some(v) = scopes
                    .get(parent)
                    .and_then(|m| m.get(var))
                    .and_then(|v| self.type_on(line, v))
                    .filter(|v| keep(v))
                {
                    return Some(v);
                }
                cur = parent;
            }
        }
        if let Some(v) = self.js_block_bind(line, var).filter(|v| keep(v)) {
            return Some(v);
        }
        mod_local_binds
            .and_then(|m| m.get(var))
            .and_then(|v| self.type_on(line, v))
            .filter(|&v| keep(v))
            .filter(|_| {
                // C++: a member of the class hides a variable of the file.
                let class = self.owner_caller.rsplit_once_cc().filter(|_| file.src_file.language == Language::Cpp);
                class.is_none_or(|(class, _)| file.recv_types.field(Some(class), var).is_none_or(|(_, from)| from != TySource::Hierarchy))
            })
    }

    /// `true` when `var` is bound in the caller's function scope (or an enclosing one),
    /// i.e. NOT only at module level.
    pub(super) fn is_fn_scope_bound(&self, var: &str) -> bool {
        self.lookup_fn_local(var).is_some()
    }
}

/// Whether a local hides the function or class of its name. A JS parameter `Editor` is mostly that class itself.
fn hides(name: &str, bound: &str) -> bool {
    crate::parser::says_type(bound) && bound.strip_prefix(crate::parser::JS_LIKELY) != Some(name)
}

/// Links the calls of one file, and says for each call what the resolver found out about it.
pub(super) fn resolve_file<'a>(
    repo: &Repo<'a>,
    file_id: &i64,
    call_blob: &[u8],
    bind_blob: &[u8],
    barrel_cache: &mut BarrelCache,
) -> Option<ResolvedFile> {
    let &Repo {
        file_by_id, nested_by_file, ignored_names, class_bases,
        field_type_by_owner, field_owner_conflicts, field_types_by_name, fn_return_type_by_owner,
        fn_return_owner_conflicts, fn_return_types_by_name, imported_files, includes, import_bindings,
        module_bindings, mixed_languages,
        ..
    } = repo;
    let src_file = *file_by_id.get(file_id)?;
    let Ok(calls) = crate::callblob::calls_borrowed(call_blob) else {
        return None;
    };
    let opened: Vec<String>;
    let mut decoded_fn_scopes: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    if !bind_blob.is_empty() {
        let _ = crate::store::bindblob::decode_borrowed_into(
            bind_blob,
            &mut decoded_fn_scopes,
        );
    }
    if src_file.language == Language::Rust {
        let has_bound = |ty: &&str| ty.contains(crate::rust_types::BOUND);
        let types = decoded_fn_scopes.values().flat_map(|scope| scope.values().copied());
        opened = types.filter(has_bound).map(|ty| repo.open_bounds(ty)).collect();
        let types = decoded_fn_scopes.values_mut().flat_map(|scope| scope.values_mut());
        types.filter(|ty| has_bound(ty)).zip(&opened).for_each(|(ty, opened)| *ty = opened);
    }
    let file_fn_scopes = (!decoded_fn_scopes.is_empty()).then_some(&decoded_fn_scopes);
    // Grown as edges resolve: most calls resolve to nothing, so one slot per call would
    // hold ~100 bytes per call for every file in flight.
    let mut edges: Vec<ResolvedEdge> = Vec::new();
    let mut results = CallResults::new();
    let mut edges_before = 0;
    let headers = visible_headers(*file_id, includes);
    let file_imports = headers.as_ref().or_else(|| imported_files.get(file_id));
    let recv_types = || RecvTypes {
        field_type_by_owner: &field_type_by_owner,
        field_owner_conflicts: &field_owner_conflicts,
        field_types_by_name: &field_types_by_name,
        fn_return_type_by_owner: &fn_return_type_by_owner,
        fn_return_owner_conflicts: &fn_return_owner_conflicts,
        fn_return_types_by_name: &fn_return_types_by_name,
        kotlin_properties: &repo.kotlin_properties,
        class_bases: &class_bases,
        file_id: *file_id,
        file_imports,
        names_are_guesses: src_file.language == Language::Php,
        language: src_file.language,
        mixed_files: mixed_languages.then_some(file_by_id),
        test_files: (src_file.language == Language::Kotlin && !src_file.is_test).then_some(file_by_id),
        anc_cache: std::cell::RefCell::new(HashMap::new()),
    };
    let ignored_calls = ignored_names.get(&src_file.language)?;
    let file_with = |file_imp_binds| File {
        repo,
        file_id,
        src_file,
        known_class_names: repo.known_class_names.of(src_file.language),
        supertypes_by_class: repo.supertypes_by_class.of(src_file.language),
        file_imports,
        file_imp_binds,
        mod_local_binds: module_bindings.get(file_id),
        file_fn_scopes,
        recv_types: recv_types(),
        header_globals: Default::default(),
        cpp_names: Default::default(),
        conditional_defs: Default::default(),
        calls: matches!(src_file.language, Language::Rust | Language::Cpp | Language::CSharp).then(|| calls.by_number()),
        calls_by_line: Default::default(),
        call_types: Default::default(),
        call_links: Default::default(),
        waiting: Default::default(),
        is_cut: Default::default(),
        ignored_calls,
        ordered_imports: std::cell::OnceCell::new(),
    };
    let file_imp_binds = import_bindings.get(file_id);
    let file = file_with(file_imp_binds);
    let functions = file_imp_binds.map_or(&[][..], |binds| binds.functions());
    let functions: Vec<_> = functions.iter().map(|(lines, binds)| (lines, file_with(Some(binds)))).collect();

    // Kotlin: the declaring files of what each callee name last resolved to in this file,
    // for the receiver types of its trailing lambdas (`apiKey("k") { validate { } }`).
    let mut kt_last_resolved: HashMap<&str, Vec<i64>> = HashMap::new();
    // The calls that a function makes each time it runs, that it takes the arguments of and that lead only to an overload
    // beside it: their numbers and edges.
    let mut of_overload: Vec<(usize, usize)> = Vec::new();
    for (number, raw) in calls.enumerate() {
        settle_call(&mut results, &edges[edges_before..]);
        edges_before = edges.len();
        results.next();
        if raw.1.is_some_and(|receiver| receiver.starts_with("@macro") && InMacro::of(receiver).is_some()) {
            results.set(CallResult::InMacro);
            continue;
        }
        let around = functions.iter().filter(|((from, to), _)| (*from..=*to).contains(&raw.3));
        let file = around.min_by_key(|((from, to), _)| to - from).map_or(&file, |(_, file)| file);
        let call = Call::new(file, raw, number);
        // Set again below when this call resolves; a call that does not resolve (or leaves
        // by an early path) must not keep an earlier same-named call's targets.
        if src_file.language == Language::Kotlin {
            kt_last_resolved.remove(call.callee_name.as_str());
        }
        let kind = call.receiver.map_or("", |r| r.as_str());
        if kind == "@new" {
            link_new(&call, barrel_cache, &mut edges, &mut results);
        } else if let Some(operands) = kind.strip_prefix("@op:") {
            link_operator(&call, operands, barrel_cache, &mut edges, &mut results);
        } else if kind == "@super_ctor" {
            link_super_ctor(&call, &mut edges, &mut results);
        } else if let Some(hint) = kind.strip_prefix("@implicit") {
            link_implicit_member(&call, hint, &mut edges, &mut results);
        } else if kind == "@type" {
            link_type_ref(&call, &mut edges, &mut results);
        } else if let Some(of) = kind.strip_prefix("@prop:") {
            link_property_read(&call, of, &mut edges, &mut results);
        } else if let Some(of) = kind.strip_prefix("@prop_set:") {
            link_property_write(&call, of, &mut edges, &mut results);
        } else if kind == "@val" || kind.starts_with("@val:") {
            link_value(&call, barrel_cache, &mut edges, &mut results);
        } else if kind == "@py_task" || kind.starts_with("@py_task:") {
            link_task(&call, barrel_cache, &mut edges, &mut results);
        } else if call.is_on_js_function() {
            results.set(CallResult::LocalValue);
        } else {
            link_call(&call, &mut kt_last_resolved, barrel_cache, &mut edges, &mut results);
            let fits = |own: &&ResolverSymbol| {
                call.not_itself && has_overloads(src_file.language) && call.arg_count.is_none_or(|count| own.matches_arity(count))
            };
            let mut links = (edges_before..edges.len()).filter(|link| edges[*link].kind == EdgeKind::Calls);
            if let (Some(own), Some(link), None) = (call.src_sym.filter(fits), links.next(), links.next()) {
                let other = edges[link].dst_symbol_id.and_then(|id| repo.sym_by_id.get(&id));
                if other.is_some_and(|other| other.qualified_name() == own.qualified_name()) {
                    of_overload.push((number, link));
                }
            }
        }
        call.keep_nearest_classes(&mut edges, edges_before, &mut results);
    }
    settle_call(&mut results, &edges[edges_before..]);
    // Two overloads that call each other each time they run never end: one of these calls is of a third, which the repo may
    // not have. It is the one that is a guess by the name, if only one is.
    let is_sure = |link: usize| crate::graph::is_sure_call(&edges[link].detail, edges[link].weight, SymbolKind::Method);
    let returns = |link: usize, other: usize| {
        edges[link].src_symbol_id == edges[other].dst_symbol_id && edges[link].dst_symbol_id == edges[other].src_symbol_id
    };
    let is_unclear = |link: usize| of_overload.iter().any(|(_, other)| returns(link, *other) && (!is_sure(link) || is_sure(*other)));
    let unclear: Vec<(usize, usize)> = of_overload.iter().copied().filter(|(_, link)| is_unclear(*link)).collect();
    for (number, link) in unclear {
        (edges[link].weight, edges[link].detail) = (edges[link].weight.min(0.6), Cow::Borrowed("overload_ambiguous"));
        results.set_at(number, CallResult::Guessed);
    }
    // Guaranteed direct-owner edge for every `@nested` symbol in this file so
    // enclosing components/functions are always reachable at hop 2 even if a
    // reference form wasn't explicitly matched above.
    if let Some(nested_list) = nested_by_file.get(file_id) {
        let existing_pairs: HashSet<(i64, i64)> = edges
            .iter()
            .filter_map(|e| Some((e.src_symbol_id?, e.dst_symbol_id?)))
            .collect();
        // Not the getter in `Object.defineProperty(this, 'x', { get () {} })`, which only the engine calls.
        let is_called = |s: &&&ResolverSymbol| !(src_file.language.is_js() && s.kind == SymbolKind::Method);
        // The function that gives an object leads to those in it: who calls it has them. That is no use of them.
        for entry in nested_list.iter().filter(|s| !is_called(s) && (s.is_escaping_nested() || s.is_js_entry())) {
            let owners = std::iter::successors(entry.qualified_name().rsplit_once_cc(), |(owner, _)| owner.rsplit_once_cc());
            let mut owners = owners.filter_map(|(owner, _)| repo.symbol_at(*file_id, owner, entry.start_line as usize));
            let Some(maker) = owners.find(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method)) else { continue };
            edges.push(ResolvedEdge {
                src_file_id: *file_id,
                dst_file_id: *file_id,
                src_symbol_id: Some(maker.id),
                dst_symbol_id: Some(entry.id),
                kind: EdgeKind::References,
                weight: 0.78,
                line: Some(entry.start_line as usize),
                detail: Cow::Borrowed(crate::graph::OBJECT_ENTRY),
            });
        }
        for ns in nested_list.iter().filter(is_called) {
            if let Some((owner_q, _)) = ns.qualified_name().rsplit_once_cc() {
                if let Some(owner_sym) = repo.symbol_at(*file_id, owner_q, ns.start_line as usize) {
                    if !existing_pairs.contains(&(owner_sym.id, ns.id)) {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: *file_id,
                            src_symbol_id: Some(owner_sym.id),
                            dst_symbol_id: Some(ns.id),
                            kind: EdgeKind::References,
                            weight: 0.78,
                            line: Some(ns.start_line as usize),
                            detail: Cow::Borrowed(crate::graph::NESTED_DEF),
                        });
                    }
                }
            }
        }
    }
    let mut edges = dedup_resolved_edges(edges);
    // The links of several batches of files wait for the writer: without the spare room that the
    // list grew into and that the duplicates leave.
    edges.shrink_to_fit();
    Some(ResolvedFile {
        file_id: *file_id,
        edges,
        results: results.into_blob(),
    })
}

/// The two numbers of `parser::CSHARP_TYPE_ARGS`.
fn named_types(labels: &str) -> (u8, u8) {
    let numbers = labels.strip_prefix(crate::parser::CSHARP_TYPE_ARGS).and_then(|n| n.split(':').next()?.split_once(','));
    numbers.map_or((0, 0), |(method, class)| (method.parse().unwrap_or(0), class.parse().unwrap_or(0)))
}
